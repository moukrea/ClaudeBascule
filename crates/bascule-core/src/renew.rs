//! Renewing a Claude Code sign-in with nothing asked of the user. A sign-in lasts 30 days
//! (docs/internals.md); a few days before it ends (`vault::renew_by`), or when the user asks to
//! sign an ended one in again, Claude Bascule signs the account in again by itself, the way it
//! moves Claude in Chrome (`cic.rs`):
//!
//! 1. claude.ai in the browser is put on the account's saved session (`web-session.json` in its
//!    vault entry; a session never leaves the browser that signed in);
//! 2. `claude auth login --email <email>` runs in the account's vault entry (`login.rs`), with its
//!    sign-in page handed over instead of opened (`login::Handover`);
//! 3. the page is opened in the browser and its consent is approved, only when it names the
//!    account, through Chrome's DevTools or the system's accessibility (`cic::Way`);
//! 4. claude.ai goes back to its account; the new sign-in is checked (`login::verify`) and, for
//!    the active account, moved into Claude Code's place by the daemon (`renew.done`, as
//!    `daemon::Cmd::AdoptLogin` does).
//!
//! What cannot run now waits and runs at the next chance; what failed is tried again later and
//! later (`cic::retry_in`), and at once when Chrome, its accessibility or DevTools comes back.
//! Only claude.ai's own sign-in (a password or a code) needs the user: asked once per account.

use crate::cic::{Cause, Means, Pending, Way};
use crate::config::Account;
use crate::paths::Paths;
use crate::sync::Mutex;
use crate::web::WebHub;
use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A renewal running or just ended (kept a moment so the window shows the outcome).
#[derive(Clone, Debug, Serialize)]
pub struct Flow {
    pub id: i64,
    pub account: String,
    /// "working", "done", "failed".
    pub stage: String,
    pub by_user: bool,
    pub started_ms: i64,
    pub ended_ms: Option<i64>,
    pub error: Option<String>,
    /// The account claude.ai was on when the renewal started (it goes back there).
    #[serde(skip)]
    pub restore: Option<String>,
    /// The account Claude Code switched to during the renewal, when claude.ai follows it: claude.ai
    /// goes there instead (`daemon::web_follow`).
    #[serde(skip)]
    pub follow: Option<String>,
}

pub fn running(f: &Flow) -> bool {
    f.stage == "working"
}

/// What the daemon knows when it decides for one account.
#[derive(Clone, Debug, Default)]
pub struct Situation<'a> {
    pub now_ms: i64,
    /// A renewal is owed: the sign-in ends within the days set, or it ended and the user asked.
    pub owed: bool,
    /// Something else drives the browser or signs in now: a renewal, a Claude in Chrome move, a
    /// sign-in by hand.
    pub busy: bool,
    pub means: Means,
    /// `a11y::state()`: "ready", "restart", "off", "permission", "unsupported".
    pub access: &'a str,
    /// A claude.ai session is saved for the account.
    pub has_session: bool,
    pub pending: Option<&'a Pending>,
}

/// What to do now for one account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Nothing owed, or something else runs.
    Idle,
    /// Renew now, trying these ways in order.
    Start(Vec<Way>),
    /// Owed, but it cannot run now; why, for the card: "browser" (neither the Connector nor
    /// DevTools), "prepare" (Linux: Chrome's launchers not prepared for its accessibility, which
    /// the service does by itself only while Claude in Chrome follows), "chrome" (Chrome not
    /// reachable through the accessibility until its next start), "permission" (macOS),
    /// "sign_in" (the user signs the account in to claude.ai once), "later" (the next try is
    /// scheduled).
    Hold(&'static str),
}

pub fn decide(s: &Situation) -> Decision {
    if !s.owed || s.busy {
        return Decision::Idle;
    }
    let ways = crate::cic::ways(s.means);
    if ways.is_empty() {
        return Decision::Hold(if !s.means.extension && !s.means.devtools {
            "browser"
        } else if s.access == "permission" {
            "permission"
        } else if s.access == "off" {
            "prepare"
        } else {
            "chrome"
        });
    }
    // Without a saved claude.ai session there is nothing to approve with: the user signs the
    // account in to claude.ai once (the Connector or DevTools saves it), then it runs.
    if !s.has_session {
        return Decision::Hold("sign_in");
    }
    if let Some(p) = s.pending {
        match p.next_ms {
            None => {
                let granted = p.cause == Some(Cause::Permission) && s.access == "ready";
                if !granted {
                    return Decision::Hold(if p.cause == Some(Cause::Permission) {
                        "permission"
                    } else {
                        "sign_in"
                    });
                }
            }
            Some(t) if s.now_ms < t => return Decision::Hold("later"),
            Some(_) => {}
        }
    }
    Decision::Start(ways)
}

/// Start renewing `account` in the background, trying `ways` in turn. The outcome comes as a
/// `renew.done` or `renew.failed` note (with its cause), and what is owed is updated at once.
pub fn start(
    web: &Arc<Mutex<WebHub>>,
    paths: &Paths,
    account: &Account,
    ways: &[Way],
    by_user: bool,
    now_ms: i64,
) -> Result<()> {
    {
        let mut hub = web.lock().unwrap();
        if hub.renew_flow.as_ref().is_some_and(running) {
            bail!("a sign-in is already being renewed");
        }
        if hub.cic_flow.as_ref().is_some_and(crate::web::moving) {
            bail!("Claude in Chrome is being moved");
        }
        let restore = hub.account.clone().filter(|a| *a != account.name);
        hub.renew_flow = Some(Flow {
            id: now_ms,
            account: account.name.clone(),
            stage: "working".into(),
            by_user,
            started_ms: now_ms,
            ended_ms: None,
            error: None,
            restore,
            follow: None,
        });
    }
    let (web, paths, account, ways) = (web.clone(), paths.clone(), account.clone(), ways.to_vec());
    let ends = RenewalEnds {
        web: web.clone(),
        account: account.name.clone(),
        id: now_ms,
    };
    crate::alive::spawn("renewal", move || {
        let _ends = ends;
        let mut errors = Vec::new();
        let mut causes = Vec::new();
        let mut ok = false;
        for way in &ways {
            let r = match way {
                Way::DevTools => devtools_renew(&web, &paths, &account),
                Way::Access => access_renew(&web, &paths, &account),
            };
            match r {
                Ok(()) => {
                    ok = true;
                    break;
                }
                Err(e) => {
                    let e = format!("{e:#}");
                    causes.push(crate::cic::cause(&e));
                    errors.push(match way {
                        Way::DevTools => format!("DevTools: {e}"),
                        Way::Access => e,
                    });
                }
            }
        }
        let error = (!ok).then(|| errors.join("; "));
        let cause = (!ok).then(|| crate::cic::worst(&causes));
        end(&web, &account.name, error, cause);
    })?;
    Ok(())
}

/// A renewal's thread: whatever stops it, the renewal ends with it, and is tried again later like
/// any other that failed.
struct RenewalEnds {
    web: Arc<Mutex<WebHub>>,
    account: String,
    id: i64,
}

impl Drop for RenewalEnds {
    fn drop(&mut self) {
        let left = {
            let hub = self.web.lock().unwrap();
            hub.renew_flow
                .as_ref()
                .is_some_and(|f| f.id == self.id && running(f))
        };
        if left {
            let error = "the renewal stopped on an error of its own (service.panic in the journal)";
            end(
                &self.web,
                &self.account,
                Some(error.into()),
                Some(Cause::Other),
            );
        }
    }
}

/// The renewal of `name` ended: what is owed is updated at once (the daemon must not start the
/// same renewal again before it reads the note), and a note tells the daemon.
fn end(web: &Arc<Mutex<WebHub>>, name: &str, error: Option<String>, cause: Option<Cause>) {
    let now = crate::observe::now_ms();
    let mut hub = web.lock().unwrap();
    let mut by_user = false;
    if let Some(f) = hub.renew_flow.as_mut().filter(|f| f.account == name) {
        f.stage = if error.is_none() { "done" } else { "failed" }.into();
        f.error = error.clone();
        f.ended_ms = Some(now);
        by_user = f.by_user;
    }
    match cause {
        None => {
            hub.renew_pending.remove(name);
            hub.renew_hold.remove(name);
        }
        Some(c) => {
            hub.renew_pending
                .entry(name.to_string())
                .or_insert_with(|| Pending::new(name, now))
                .failed(c, error.as_deref().unwrap_or(""), now);
        }
    }
    hub.notes.push_back((
        if cause.is_none() {
            "renew.done"
        } else {
            "renew.failed"
        }
        .into(),
        json!({"account": name, "error": error, "cause": cause, "by_user": by_user}),
    ));
}

/// Where claude.ai goes after the renewal of `name`: (the account a switch made active meanwhile,
/// the account it was on).
fn back_to(web: &Arc<Mutex<WebHub>>, name: &str) -> (Option<String>, Option<String>) {
    web.lock()
        .unwrap()
        .renew_flow
        .as_ref()
        .filter(|f| f.account == name)
        .map(|f| (f.follow.clone(), f.restore.clone()))
        .unwrap_or_default()
}

/// A `claude auth login` whose sign-in page was handed over.
struct Run {
    login: crate::login::Login,
    url: String,
}

/// Start `claude auth login` for `account` with its page handed over (`login::Handover`): the
/// address it gives, within 20 s.
fn begin(paths: &Paths, account: &Account) -> Result<Run> {
    let program = std::env::current_exe().context("Claude Bascule's own program")?;
    crate::store::private_dir(&paths.state)?;
    let file = paths.state.join(format!("login-url-{}", account.name));
    let handover = crate::login::Handover {
        program,
        file: file.clone(),
    };
    let mut login = crate::login::Login::start_with(paths, account, Some(&handover))?;
    let start = Instant::now();
    let mut lines: Vec<String> = Vec::new();
    loop {
        while let Ok(l) = login.lines.try_recv() {
            lines.push(l);
        }
        if let Ok(url) = std::fs::read_to_string(&file) {
            let _ = std::fs::remove_file(&file);
            let url = url.trim().to_string();
            if !url.contains("/oauth/authorize") || !url.contains(crate::cdp::CC_CLIENT) {
                bail!("Claude Code handed over an unexpected sign-in address");
            }
            return Ok(Run { login, url });
        }
        if let Ok(Some(_)) = login.child.try_wait() {
            let said = lines.last().cloned().unwrap_or_default();
            bail!("claude auth login stopped before its sign-in page ({said})");
        }
        if start.elapsed() > Duration::from_secs(20) {
            bail!("Claude Code did not hand over its sign-in page (timed out)");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// After the consent: Claude Code finishes the sign-in by itself (its own address got the
/// answer); its new sign-in is checked.
fn finish(paths: &Paths, account: &Account, mut run: Run) -> Result<()> {
    let start = Instant::now();
    let status = loop {
        if let Some(st) = run.login.child.try_wait()? {
            break st;
        }
        if start.elapsed() > Duration::from_secs(60) {
            bail!("claude auth login did not finish the sign-in (timed out)");
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    if !status.success() {
        bail!("claude auth login did not finish the sign-in");
    }
    crate::login::verify(paths, account, &run.login.before)
}

/// Through Chrome's DevTools, on a connection Chrome already allowed (never a new one): the
/// account's session is set and put back by the protocol itself.
fn devtools_renew(web: &Arc<Mutex<WebHub>>, paths: &Paths, account: &Account) -> Result<()> {
    let name = &account.name;
    let handle = web.lock().unwrap().cdp.clone();
    let mut guard = handle.lock().unwrap();
    if !guard.as_mut().is_some_and(|c| c.alive()) {
        *guard = crate::cdp::Cdp::existing(paths);
    }
    let r = (|| -> Result<()> {
        let cdp = guard.as_mut().context("not connected to Chrome")?;
        // The browser's current session is kept for its account first.
        if let Ok(Some(current)) = crate::web::cdp_capture(cdp, paths, crate::observe::now_ms()) {
            let mut hub = web.lock().unwrap();
            hub.account = Some(current);
            hub.account_checked = false;
        }
        let session = crate::web::load(paths, name).with_context(|| {
            format!("no claude.ai session saved for {name}: sign it in in the browser once")
        })?;
        let before = cdp.session_cookies()?;
        let target: Vec<Value> = session
            .cookies
            .iter()
            .map(crate::cdp::from_extension)
            .collect();
        cdp.set_session(&target)?;
        let done = (|| -> Result<()> {
            let run = begin(paths, account)?;
            cdp.authorize_claude_code_at(&crate::a11y::Pages::default(), &run.url, &account.email)?;
            finish(paths, account, run)
        })();
        // claude.ai back as it was, or to the account a switch made active meanwhile.
        let follow = back_to(web, name).0.filter(|f| f != name);
        match follow.and_then(|f| crate::web::load(paths, &f)) {
            Some(s) => {
                let cookies: Vec<Value> =
                    s.cookies.iter().map(crate::cdp::from_extension).collect();
                let _ = cdp.set_session(&cookies);
            }
            None => {
                let _ = cdp.set_session(&before);
            }
        }
        done
    })();
    // A connection that failed midway is dropped; the keeper's is found again next time.
    if r.is_err() && !guard.as_mut().is_some_and(|c| c.alive()) {
        *guard = None;
        drop(guard);
        let mut hub = web.lock().unwrap();
        hub.devtools = false;
        hub.cdp_state = "available".into();
    }
    r
}

/// Through the system's accessibility: the Connector puts claude.ai on the account (its current
/// session saved first), Claude Bascule opens Claude Code's page in the browser, and the helper
/// presses its Authorize; the Connector then puts claude.ai back and closes the pages it left.
fn access_renew(web: &Arc<Mutex<WebHub>>, paths: &Paths, account: &Account) -> Result<()> {
    let name = &account.name;
    {
        let mut hub = web.lock().unwrap();
        if hub.account.as_deref() != Some(name.as_str()) {
            hub.push_switch(paths, name)?;
        }
    }
    let started = Instant::now();
    let other = loop {
        let now_on = web.lock().unwrap().account.clone();
        if now_on.as_deref() == Some(name.as_str()) {
            break None;
        }
        if started.elapsed() > Duration::from_secs(20) {
            break Some(now_on.unwrap_or_else(|| "no account".into()));
        }
        std::thread::sleep(Duration::from_millis(400));
    };
    let r = match other {
        Some(other) => Err(anyhow::anyhow!(
            "claude.ai stayed on {other} in the browser: {name}'s saved session has expired (sign {} in to claude.ai once)",
            account.email
        )),
        None => (|| -> Result<()> {
            let run = begin(paths, account)?;
            let browser = crate::platform::chosen_browser(paths);
            let id = browser.as_ref().map_or("chrome".to_string(), |b| b.id.clone());
            crate::platform::open_in_browser(&id, &run.url)?;
            crate::a11y::authorize_code(&account.email, browser.map(|b| b.exe).as_deref())?;
            finish(paths, account, run)
        })(),
    };
    // claude.ai back where it was, or to the account a switch made active meanwhile.
    let (follow, restore) = back_to(web, name);
    let mut hub = web.lock().unwrap();
    if let Some(back) = follow.or(restore).filter(|b| b != name) {
        let _ = hub.push_switch(paths, &back);
    }
    // The pages the renewal left (its consent and Claude Code's success page) go away.
    hub.queue.push_back(json!({"type": "renew_cleanup"}));
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A panic in a renewal's thread: it failed, and the next one may start.
    #[test]
    fn a_renewal_that_stops_on_an_error_is_over() {
        let web: Arc<Mutex<WebHub>> = Default::default();
        web.lock().unwrap().renew_flow = Some(Flow {
            id: 7,
            account: "pro".into(),
            stage: "working".into(),
            by_user: false,
            started_ms: 7,
            ended_ms: None,
            error: None,
            restore: None,
            follow: None,
        });
        let ends = RenewalEnds {
            web: web.clone(),
            account: "pro".into(),
            id: 7,
        };
        let thread = std::thread::spawn(move || {
            let _ends = ends;
            panic!("a bug");
        });
        assert!(thread.join().is_err());
        let hub = web.lock().unwrap();
        let f = hub.renew_flow.as_ref().unwrap();
        assert!(!running(f) && f.ended_ms.is_some() && f.error.is_some());
        assert!(hub.notes.iter().any(|(kind, _)| kind == "renew.failed"));
    }

    const READY: Means = Means {
        extension: true,
        access: true,
        devtools: false,
    };

    fn at(pending: Option<&Pending>) -> Situation<'_> {
        Situation {
            now_ms: 1_000_000,
            owed: true,
            means: READY,
            access: "ready",
            has_session: true,
            pending,
            ..Situation::default()
        }
    }

    #[test]
    fn a_renewal_runs_as_soon_as_a_way_is_there() {
        assert_eq!(decide(&at(None)), Decision::Start(vec![Way::Access]));
        let all = Means {
            devtools: true,
            ..READY
        };
        assert_eq!(
            decide(&Situation {
                means: all,
                ..at(None)
            }),
            Decision::Start(vec![Way::DevTools, Way::Access])
        );
        // Not owed, or something else drives the browser or signs in.
        assert_eq!(
            decide(&Situation {
                owed: false,
                ..at(None)
            }),
            Decision::Idle
        );
        assert_eq!(
            decide(&Situation {
                busy: true,
                ..at(None)
            }),
            Decision::Idle
        );
    }

    #[test]
    fn what_cannot_run_waits_with_what_is_missing() {
        let none = Means::default();
        assert_eq!(
            decide(&Situation {
                means: none,
                ..at(None)
            }),
            Decision::Hold("browser")
        );
        // The Connector is there, Chrome is not reachable through the accessibility.
        let ext = Means {
            extension: true,
            ..Means::default()
        };
        assert_eq!(
            decide(&Situation {
                means: ext,
                access: "restart",
                ..at(None)
            }),
            Decision::Hold("chrome")
        );
        assert_eq!(
            decide(&Situation {
                means: ext,
                access: "permission",
                ..at(None)
            }),
            Decision::Hold("permission")
        );
        assert_eq!(
            decide(&Situation {
                means: ext,
                access: "off",
                ..at(None)
            }),
            Decision::Hold("prepare")
        );
        // No saved claude.ai session: the user signs the account in to claude.ai once.
        assert_eq!(
            decide(&Situation {
                has_session: false,
                ..at(None)
            }),
            Decision::Hold("sign_in")
        );
    }

    #[test]
    fn a_failed_renewal_is_tried_again_later_and_what_needs_the_user_waits_for_them() {
        let now = 1_000_000;
        let mut p = Pending::new("b", now);
        p.failed(
            Cause::Slow,
            "the desktop's accessibility did not answer in time",
            now,
        );
        assert_eq!(decide(&at(Some(&p))), Decision::Hold("later"));
        let later = Situation {
            now_ms: now + crate::cic::retry_in(1),
            ..at(Some(&p))
        };
        assert_eq!(decide(&later), Decision::Start(vec![Way::Access]));
        // Chrome back: at once.
        p.nudge(now + 1);
        assert_eq!(
            decide(&Situation {
                now_ms: now + 1,
                ..at(Some(&p))
            }),
            Decision::Start(vec![Way::Access])
        );
        // The saved session expired: only the user signs in, never asked again by retries.
        let mut s = Pending::new("b", now);
        s.failed(Cause::SignIn, "saved session has expired", now);
        assert_eq!(
            decide(&Situation {
                now_ms: now + 86_400_000,
                ..at(Some(&s))
            }),
            Decision::Hold("sign_in")
        );
        s.nudge(now + 2);
        assert_eq!(decide(&at(Some(&s))), Decision::Hold("sign_in"));
        // They signed in to claude.ai with it.
        s.solved(now + 3);
        assert_eq!(
            decide(&Situation {
                now_ms: now + 3,
                ..at(Some(&s))
            }),
            Decision::Start(vec![Way::Access])
        );
    }

    #[test]
    fn the_errors_of_a_renewal_have_their_cause() {
        for (e, c) in [
            (
                "claude.ai is signed out in this browser: b@x.io's saved session has expired",
                Cause::SignIn,
            ),
            (
                "claude.ai stayed on a in the browser: b's saved session has expired (sign b@x.io in to claude.ai once)",
                Cause::SignIn,
            ),
            (
                "claude.ai is not signed in with b@x.io in this browser",
                Cause::SignIn,
            ),
            (
                "no claude.ai session saved for b: sign it in in the browser once",
                Cause::SignIn,
            ),
            (
                "Claude Code did not hand over its sign-in page (timed out)",
                Cause::Slow,
            ),
            ("Claude Code's sign-in page did not open", Cause::Other),
            ("claude auth login did not finish the sign-in", Cause::Other),
            ("not connected to Chrome", Cause::Slow),
        ] {
            assert_eq!(crate::cic::cause(e), c, "{e}");
        }
    }
}
