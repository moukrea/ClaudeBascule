//! claude.ai in the browser: the "Claude Bascule Connector" extension reports the claude.ai session
//! of the browser (its cookies) and applies the one the service asks for, through the native
//! messaging host (`bascule` started by the browser). Each account's web session lives next to
//! its tokens in the vault (`web-session.json`, private), and is never logged or printed.

use crate::config::AccountList;
use crate::paths::Paths;
use crate::store::atomic_write;
use crate::sync::Mutex;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;

/// The cookies that make a claude.ai session (both `claude.ai` and `.claude.ai` hosts).
pub const SESSION_COOKIES: &[&str] = &[
    "sessionKey",
    "sessionKeyV3",
    "sessionKeyLC",
    "sessionKeyV3LC",
    "routingHint",
    "lastActiveOrg",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WebSession {
    pub email: String,
    /// Cookies as the extension's `chrome.cookies` API gives them.
    pub cookies: Vec<Value>,
    pub saved_at: i64,
}

fn file(paths: &Paths, name: &str) -> PathBuf {
    paths.vault.join(name).join("web-session.json")
}

pub fn load(paths: &Paths, name: &str) -> Option<WebSession> {
    crate::kept::read(paths, &file(paths, name))
}

pub fn has(paths: &Paths, name: &str) -> bool {
    file(paths, name).exists()
}

pub fn save(paths: &Paths, name: &str, s: &WebSession) -> Result<()> {
    crate::store::private_dir(&paths.vault.join(name))?;
    atomic_write(&file(paths, name), &serde_json::to_value(s)?)
}

pub fn forget(paths: &Paths, name: &str) {
    let _ = std::fs::remove_file(file(paths, name));
}

/// Keep only session cookies, whatever the extension sent.
pub fn session_cookies(cookies: &[Value]) -> Vec<Value> {
    cookies
        .iter()
        .filter(|c| {
            c.get("name")
                .and_then(Value::as_str)
                .is_some_and(|n| SESSION_COOKIES.contains(&n))
                && c.get("domain")
                    .and_then(Value::as_str)
                    .is_some_and(|d| d.trim_start_matches('.') == "claude.ai")
        })
        .cloned()
        .collect()
}

/// Whether two sets of cookies carry the same claude.ai session (the same session key).
pub fn same_session(a: &[Value], b: &[Value]) -> bool {
    let key = |c: &[Value]| {
        ["sessionKeyV3", "sessionKey"].iter().find_map(|k| {
            c.iter()
                .find(|x| x.get("name").and_then(Value::as_str) == Some(*k))
                .and_then(|x| x.get("value").and_then(Value::as_str))
                .map(str::to_string)
        })
    };
    key(a).is_some_and(|k| Some(k) == key(b))
}

/// Which listed account a browser session belongs to: by the email the extension read, else by
/// the `lastActiveOrg` cookie against each account's organisation (from its `.claude.json`).
pub fn account_for(
    paths: &Paths,
    list: &AccountList,
    email: Option<&str>,
    cookies: &[Value],
) -> Option<String> {
    if let Some(e) = email.filter(|e| !e.is_empty()) {
        return list.by_email(e).map(|a| a.name.clone());
    }
    let org = cookies.iter().find_map(|c| {
        (c.get("name").and_then(Value::as_str) == Some("lastActiveOrg"))
            .then(|| c.get("value").and_then(Value::as_str))
            .flatten()
    })?;
    for a in &list.accounts {
        let slot = if paths
            .main
            .email()
            .is_some_and(|e| e.eq_ignore_ascii_case(&a.email))
        {
            paths.main.clone()
        } else {
            paths.account_slot(&a.name)
        };
        let acct_org = slot.account().ok().flatten().and_then(|o| {
            o.get("organizationUuid")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
        if acct_org.as_deref() == Some(org) {
            return Some(a.name.clone());
        }
    }
    None
}

/// The version of the extension's folder the installer writes (`platform::extension_dir`; the
/// copies made for Flatpak browsers are refreshed from it when the service starts).
pub fn folder_version() -> Option<String> {
    let dir = crate::platform::extension_dir()?;
    let text = std::fs::read_to_string(dir.join("manifest.json")).ok()?;
    let manifest: Value = serde_json::from_str(&text).ok()?;
    manifest.get("version")?.as_str().map(str::to_string)
}

/// What the browser side knows and is asked, shared by the daemon and the control endpoint.
#[derive(Default)]
pub struct WebHub {
    /// Commands for the extension, taken by `web.next`.
    pub queue: VecDeque<Value>,
    /// Last time the extension asked for commands (it does so constantly while connected).
    pub seen_ms: i64,
    /// When the Connector was last there, and in which browser, as `web-seen.json` has it, once read.
    pub seen_before: Option<Option<Seen>>,
    /// Since when the browser Claude Bascule works with has been open, where that is looked at (Linux).
    pub open_since_ms: Option<i64>,
    pub browser: Option<String>,
    pub version: Option<String>,
    /// A reload was asked of an extension that polled without saying hello (once per service run).
    pub reload_asked: bool,
    /// The folder version an older Connector was asked to reload for (once per version).
    pub reload_for: Option<String>,
    /// When the browser first polled this service (a fresh extension says hello right away).
    pub first_poll_ms: i64,
    /// The account claude.ai is signed in with in that browser, None when signed out or unknown.
    pub account: Option<String>,
    /// claude.ai itself named `account` (its email), rather than a guess from the session cookies.
    pub account_checked: bool,
    /// The email of a session that is not one of the listed accounts.
    pub unknown_email: Option<String>,
    pub last_error: Option<String>,
    /// Events for the log, taken by the daemon.
    pub notes: VecDeque<(String, Value)>,
    /// The account the Claude in Chrome extension is signed in with, as last moved by Claude
    /// Bascule (it cannot be read from the extension), and a move in progress.
    pub cic_account: Option<String>,
    pub cic_flow: Option<CicFlow>,
    /// The user moved Claude in Chrome to an account other than Claude Code's since the last
    /// switch: it is left there.
    pub cic_by_hand: bool,
    /// When the browser last reported its claude.ai session (0: not since the service started).
    pub captured_ms: i64,
    /// The browser driven through its DevTools protocol (one connection kept open), and its state:
    /// "off" (remote debugging not allowed), "available", "connecting", "connected", or an error.
    pub cdp: Arc<Mutex<Option<crate::cdp::Cdp>>>,
    pub cdp_state: String,
    /// Chrome's accessibility for unattended moves (see a11y): "unsupported", "off", "restart",
    /// "permission", "ready".
    pub a11y_state: String,
    /// A DevTools connection Chrome already allowed is open (checked in the background).
    pub devtools: bool,
    /// The move Claude in Chrome still owes, and why it is not running now (`cic::Decision::Hold`):
    /// shown in the window, nothing is asked.
    pub cic_pending: Option<crate::cic::Pending>,
    pub cic_hold: Option<String>,
    /// A Claude Code sign-in renewal running or just ended (`renew.rs`), the renewals owed (by
    /// account), and why each one does not run now (`renew::Decision::Hold`).
    pub renew_flow: Option<crate::renew::Flow>,
    pub renew_pending: std::collections::BTreeMap<String, crate::cic::Pending>,
    pub renew_hold: std::collections::BTreeMap<String, String>,
}

/// Moving Claude in Chrome to `to`: claude.ai carries `to`'s session while the user signs the
/// extension out and in again; then claude.ai goes back to `restore` (unless it should stay).
#[derive(Clone, Debug, Serialize)]
pub struct CicFlow {
    pub id: i64,
    pub to: String,
    pub restore: Option<String>,
    pub started_ms: i64,
    /// "waiting" (the user signs out and in), "working" (Claude Bascule does it), "sign_in"
    /// (Claude Bascule waits for the user to sign in to claude.ai, then goes on), "done", "failed".
    pub stage: String,
    pub error: Option<String>,
    /// "auto" (Chrome driven by Claude Bascule) or "guided".
    pub mode: String,
    /// When it ended (done or failed).
    pub ended_ms: Option<i64>,
    /// The user asked for this move (the window shows it); else Claude Bascule moves Claude in
    /// Chrome on its own, without showing anything unless the user is needed.
    pub by_user: bool,
}

/// A move still in progress.
pub fn moving(f: &CicFlow) -> bool {
    matches!(f.stage.as_str(), "waiting" | "working" | "sign_in")
}

fn cic_file(paths: &Paths) -> PathBuf {
    paths.state.join("claude-in-chrome.json")
}

pub fn load_cic(paths: &Paths) -> Option<String> {
    let v: Value = crate::kept::read(paths, &cic_file(paths))?;
    v.get("account").and_then(Value::as_str).map(str::to_string)
}

pub fn save_cic(paths: &Paths, account: &str) {
    let _ = atomic_write(&cic_file(paths), &json!({"account": account}));
}

/// The Connector was there at this moment, in the browser of this id (`web-seen.json`): closed, that
/// browser is known to have it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    pub at_ms: i64,
    #[serde(default)]
    pub browser: Option<String>,
}

impl Seen {
    fn file(paths: &Paths) -> PathBuf {
        paths.state.join("web-seen.json")
    }

    pub fn save(&self, paths: &Paths) {
        let _ = crate::store::atomic_write(&Self::file(paths), &json!(self));
    }

    pub fn load(paths: &Paths) -> Option<Seen> {
        let text = std::fs::read_to_string(Self::file(paths)).ok()?;
        serde_json::from_str(&text).ok()
    }
}

/// How long an open browser may be without a word from the Connector: it starts with it, and asks for
/// its commands all the time.
const SILENT_MS: i64 = 180_000;

/// Where the browser stands when the Connector is not there, for the window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Absent {
    /// This browser had it: it is closed, or its extension is off.
    pub known: bool,
    /// It is open: the extension is off, or was removed.
    pub silent: bool,
    pub seen_ms: Option<i64>,
}

impl WebHub {
    /// The Connector is there, in the browser of this id. Kept on the disk for the next service.
    pub fn here(&mut self, paths: &Paths, browser: Option<String>, now_ms: i64) {
        let seen = Seen {
            at_ms: now_ms,
            browser,
        };
        seen.save(paths);
        self.seen_before = Some(Some(seen));
    }

    /// Where the browser of this id stands, the Connector gone. `sessions`: claude.ai sessions are
    /// saved, which a version that kept nothing else about the browser saved through it.
    pub fn absent(&mut self, paths: &Paths, id: Option<&str>, sessions: bool, now: i64) -> Absent {
        let mut last = self.seen_before.take().unwrap_or_else(|| Seen::load(paths));
        // It was there until this moment.
        if let Some(s) = last.as_mut().filter(|s| self.seen_ms > s.at_ms) {
            s.at_ms = self.seen_ms;
            s.save(paths);
        }
        self.seen_before = Some(last.clone());
        let theirs = |s: &Seen| s.browser.is_none() || s.browser.as_deref() == id;
        let known = last.as_ref().map_or(sessions, theirs);
        let seen_ms = last.filter(theirs).map(|s| s.at_ms);
        let since = self.open_since_ms.map(|t| t.max(seen_ms.unwrap_or(0)));
        Absent {
            known,
            silent: known && since.is_some_and(|t| now - t > SILENT_MS),
            seen_ms,
        }
    }

    pub fn connected(&self, now_ms: i64) -> bool {
        now_ms - self.seen_ms < 45_000
    }

    /// Ask the browser to use `name`'s session (it saves its current one first).
    pub fn push_switch(&mut self, paths: &Paths, name: &str) -> Result<()> {
        let s = load(paths, name).with_context(|| {
            format!("no claude.ai session saved for {name}: sign it in in the browser once")
        })?;
        self.queue
            .retain(|c| c.get("type").and_then(Value::as_str) != Some("switch"));
        self.queue.push_back(
            json!({"type": "switch", "to": name, "email": s.email, "cookies": s.cookies}),
        );
        Ok(())
    }

    /// Put claude.ai on `name`'s session for a move (the Connector saves its current one first),
    /// and have the Connector watch for Claude in Chrome's new sign-in. Without a saved session,
    /// claude.ai is signed out instead and the user signs in on the page the move opens. claude.ai
    /// goes back to its account when the move ends, unless `keep_web`.
    fn begin_cic(&mut self, paths: &Paths, name: &str, keep_web: bool, id: i64) {
        let cookies = load(paths, name).map(|s| s.cookies).unwrap_or_default();
        let restore = if keep_web {
            None
        } else {
            self.account.clone().filter(|a| a != name)
        };
        if let Some(f) = self.cic_flow.as_mut().filter(|f| f.id == id) {
            if f.restore.is_none() {
                f.restore = restore;
            }
        }
        self.queue
            .retain(|c| c.get("type").and_then(Value::as_str) != Some("switch"));
        self.queue
            .push_back(json!({"type": "cic_begin", "id": id, "to": name, "cookies": cookies}));
    }

    /// Start a guided move (the user signs Claude in Chrome out and in; only when they asked for
    /// it and nothing can do it unattended): claude.ai gets `name`'s session, the extension's
    /// options open, and the Connector watches for its new sign-in.
    pub fn push_cic(
        &mut self,
        paths: &Paths,
        name: &str,
        keep_web: bool,
        now_ms: i64,
        by_user: bool,
    ) -> Result<i64> {
        if load(paths, name).is_none() {
            anyhow::bail!("no claude.ai session saved for {name}: sign it in in the browser once");
        }
        let id = now_ms;
        self.cic_flow = Some(CicFlow {
            id,
            to: name.to_string(),
            restore: None,
            started_ms: now_ms,
            stage: "waiting".into(),
            error: None,
            mode: "guided".into(),
            ended_ms: None,
            by_user,
        });
        self.begin_cic(paths, name, keep_web, id);
        Ok(id)
    }

    /// The Claude in Chrome move ended (signed in again, cancelled or failed): put claude.ai back.
    /// A failure carries its cause (`cic::cause` of the error when not given).
    pub fn end_cic(
        &mut self,
        paths: &Paths,
        ok: bool,
        error: Option<String>,
        cause: Option<crate::cic::Cause>,
    ) {
        let Some(mut flow) = self.cic_flow.take() else {
            return;
        };
        if ok {
            self.cic_account = Some(flow.to.clone());
            save_cic(paths, &flow.to);
        }
        if let Some(back) = flow.restore.clone() {
            let _ = self.push_switch(paths, &back);
        }
        // The pages opened for the move go away.
        self.queue.push_back(json!({"type": "cic_cleanup"}));
        flow.stage = if ok { "done" } else { "failed" }.into();
        flow.error = error;
        flow.ended_ms = Some(crate::observe::now_ms());
        let cause = (!ok).then(|| {
            cause.unwrap_or_else(|| crate::cic::cause(flow.error.as_deref().unwrap_or("")))
        });
        // What Claude in Chrome still owes, updated with the outcome at once (the daemon must not
        // start the same move again before it reads the note).
        let now = crate::observe::now_ms();
        match (cause, self.cic_pending.as_mut()) {
            (None, Some(p)) if p.to == flow.to => {
                self.cic_pending = None;
                self.cic_hold = None;
            }
            (None, _) => {}
            (Some(c), Some(p)) if p.to == flow.to => {
                p.failed(c, flow.error.as_deref().unwrap_or(""), now)
            }
            // A move the user asked for, to another account, leaves what is owed alone.
            (Some(_), _) if flow.by_user => {}
            (Some(c), _) => {
                let mut p = crate::cic::Pending::new(&flow.to, now);
                p.failed(c, flow.error.as_deref().unwrap_or(""), now);
                self.cic_pending = Some(p);
            }
        }
        self.notes.push_back((
            if ok { "cic.switched" } else { "cic.failed" }.into(),
            json!({"account": flow.to, "error": flow.error, "cause": cause, "by_user": flow.by_user}),
        ));
        // Kept a moment so the window can show the outcome.
        self.cic_flow = Some(flow);
    }

    /// Ask the browser to sign out of claude.ai (keeping the current session) and open the
    /// sign-in page, so the user signs `email` in.
    pub fn push_login(&mut self, email: &str) {
        self.queue
            .push_back(json!({"type": "login", "email": email}));
    }
}

/// Connect to the browser's DevTools (Chrome asks the user to allow it), keeping the connection.
pub fn cdp_connect(web: &Arc<Mutex<WebHub>>) -> Result<()> {
    let handle = web.lock().unwrap().cdp.clone();
    let mut cdp = handle.lock().unwrap();
    if cdp.as_mut().is_some_and(|c| c.alive()) {
        web.lock().unwrap().cdp_state = "connected".into();
        return Ok(());
    }
    *cdp = None;
    web.lock().unwrap().cdp_state = "connecting".into();
    match crate::cdp::Cdp::connect() {
        Ok(c) => {
            *cdp = Some(c);
            web.lock().unwrap().cdp_state = "connected".into();
            Ok(())
        }
        Err(e) => {
            web.lock().unwrap().cdp_state = if crate::cdp::endpoint().is_some() {
                format!("{e:#}")
            } else {
                "off".into()
            };
            Err(e)
        }
    }
}

/// Save the browser's current claude.ai session for its account, read through Chrome's DevTools
/// (the same as a capture by the extension). Returns the account, when it is one of the list.
pub fn cdp_capture(
    cdp: &mut crate::cdp::Cdp,
    paths: &Paths,
    now_ms: i64,
) -> Result<Option<String>> {
    let cookies: Vec<Value> = cdp
        .session_cookies()?
        .iter()
        .map(crate::cdp::to_extension)
        .collect();
    if !cookies.iter().any(|c| {
        matches!(
            c["name"].as_str(),
            Some("sessionKey") | Some("sessionKeyV3")
        )
    }) {
        return Ok(None);
    }
    let list = crate::config::AccountList::load(&paths.accounts_file())?;
    let Some(name) = account_for(paths, &list, None, &cookies) else {
        return Ok(None);
    };
    let email = list
        .by_name(&name)
        .map(|a| a.email.clone())
        .unwrap_or_default();
    save(
        paths,
        &name,
        &WebSession {
            email,
            cookies,
            saved_at: now_ms,
        },
    )?;
    Ok(Some(name))
}

/// claude.ai to `name`'s saved session through Chrome's DevTools (when the extension is absent).
pub fn cdp_switch(web: &Arc<Mutex<WebHub>>, paths: &Paths, name: &str) -> Result<()> {
    let session = load(paths, name).with_context(|| {
        format!("no claude.ai session saved for {name}: sign it in in the browser once")
    })?;
    let (web, paths, name) = (web.clone(), paths.clone(), name.to_string());
    crate::alive::spawn("claude.ai", move || {
        let r = (|| -> Result<()> {
            cdp_connect(&web)?;
            let handle = web.lock().unwrap().cdp.clone();
            let mut guard = handle.lock().unwrap();
            let cdp = guard.as_mut().context("not connected to Chrome")?;
            let now = crate::observe::now_ms();
            let _ = cdp_capture(cdp, &paths, now);
            let target: Vec<Value> = session
                .cookies
                .iter()
                .map(crate::cdp::from_extension)
                .collect();
            cdp.set_session(&target)?;
            cdp.reload_claude_tabs()?;
            Ok(())
        })();
        let mut hub = web.lock().unwrap();
        match r {
            Ok(()) => {
                hub.account = Some(name.clone());
                hub.account_checked = false;
                hub.last_error = None;
                hub.notes
                    .push_back(("web.switched".into(), json!({"account": name})));
            }
            Err(e) => {
                let error = format!("{e:#}");
                hub.last_error = Some(error.clone());
                hub.notes.push_back((
                    "web.switch_failed".into(),
                    json!({"account": name, "error": error}),
                ));
            }
        }
    })?;
    Ok(())
}

/// Sign an account in to claude.ai in the browser through Chrome's DevTools: the current session
/// is kept, claude.ai signs out and opens its sign-in page; the new session is saved once the user
/// has signed in (within 10 minutes).
pub fn cdp_login(web: &Arc<Mutex<WebHub>>, paths: &Paths) {
    let (web, paths) = (web.clone(), paths.clone());
    let _ = crate::alive::spawn("claude.ai sign-in", move || {
        let r = (|| -> Result<Option<String>> {
            cdp_connect(&web)?;
            let handle = web.lock().unwrap().cdp.clone();
            let mut guard = handle.lock().unwrap();
            let cdp = guard.as_mut().context("not connected to Chrome")?;
            let _ = cdp_capture(cdp, &paths, crate::observe::now_ms());
            cdp.set_session(&[])?;
            cdp.open_login()?;
            let end = std::time::Instant::now() + std::time::Duration::from_secs(600);
            while std::time::Instant::now() < end {
                std::thread::sleep(std::time::Duration::from_secs(2));
                let signed = cdp.session_cookies()?.iter().any(|c| {
                    matches!(
                        c["name"].as_str(),
                        Some("sessionKey") | Some("sessionKeyV3")
                    )
                });
                if signed {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                    return cdp_capture(cdp, &paths, crate::observe::now_ms());
                }
            }
            Ok(None)
        })();
        let mut hub = web.lock().unwrap();
        if let Ok(Some(name)) = &r {
            hub.account = Some(name.clone());
            hub.account_checked = false;
            hub.notes
                .push_back(("web.account".into(), json!({"account": name})));
        }
    });
}

/// Whether Chrome's DevTools can drive the browser without asking anything: a connection Chrome
/// already allowed is open, here or in the keeper. Never opens a new one (Chrome would ask the
/// user to allow it).
pub fn devtools_ready(web: &Arc<Mutex<WebHub>>, paths: &Paths) -> bool {
    let handle = web.lock().unwrap().cdp.clone();
    let Ok(mut g) = handle.try_lock() else {
        // In use: by a move or a capture (connected), or a connection the user started and
        // Chrome has not allowed yet.
        return web.lock().unwrap().cdp_state == "connected";
    };
    if !g.as_mut().is_some_and(|c| c.alive()) {
        *g = crate::cdp::Cdp::existing(paths);
    }
    let ready = g.is_some();
    drop(g);
    let mut hub = web.lock().unwrap();
    if ready {
        hub.cdp_state = "connected".into();
    } else if hub.cdp_state == "connected" {
        // Chrome closed (the keeper ends with it).
        hub.cdp_state = String::new();
    }
    ready
}

/// The ways a move can take now (`cic::ways`).
pub fn ways_now(web: &Arc<Mutex<WebHub>>, paths: &Paths, now_ms: i64) -> Vec<crate::cic::Way> {
    let devtools = devtools_ready(web, paths);
    let hub = web.lock().unwrap();
    crate::cic::ways(crate::cic::Means {
        extension: hub.connected(now_ms),
        access: hub.a11y_state == "ready",
        devtools,
    })
}

/// Whether the move `id` is still the one in progress (not cancelled, not timed out).
fn current(web: &Arc<Mutex<WebHub>>, id: i64) -> bool {
    web.lock()
        .unwrap()
        .cic_flow
        .as_ref()
        .is_some_and(|f| f.id == id && moving(f))
}

/// Move Claude in Chrome to `name`, trying `ways` in turn until one works (DevTools through a
/// connection Chrome already allowed, then the system's accessibility). Without any way, and only
/// when the user asked (`by_user`), the move is guided: the user signs Claude in Chrome out and
/// in. claude.ai goes back to its account afterwards unless `keep_web`. Returns "auto" or
/// "guided"; the outcome comes as a `cic.switched` or `cic.failed` note (with its cause).
pub fn start_cic(
    web: &Arc<Mutex<WebHub>>,
    paths: &Paths,
    name: &str,
    keep_web: bool,
    now_ms: i64,
    ways: &[crate::cic::Way],
    by_user: bool,
) -> Result<String> {
    if web.lock().unwrap().cic_flow.as_ref().is_some_and(moving) {
        anyhow::bail!("Claude in Chrome is already being moved");
    }
    if ways.is_empty() {
        if !by_user {
            anyhow::bail!("no way to move Claude in Chrome now");
        }
        web.lock()
            .unwrap()
            .push_cic(paths, name, keep_web, now_ms, by_user)?;
        open_options(paths);
        return Ok("guided".into());
    }
    let email = crate::config::AccountList::load(&paths.accounts_file())?
        .by_name(name)
        .map(|a| a.email.clone())
        .context("unknown account")?;
    let id = now_ms;
    web.lock().unwrap().cic_flow = Some(CicFlow {
        id,
        to: name.to_string(),
        restore: None,
        started_ms: now_ms,
        stage: "working".into(),
        error: None,
        mode: "auto".into(),
        ended_ms: None,
        by_user,
    });
    let (web, paths, name, ways) = (web.clone(), paths.clone(), name.to_string(), ways.to_vec());
    let ends = MoveEnds {
        web: web.clone(),
        paths: paths.clone(),
        id,
    };
    crate::alive::spawn("claude in chrome", move || {
        let _ends = ends;
        let mut errors: Vec<String> = Vec::new();
        let mut causes = Vec::new();
        let mut ok = false;
        for way in &ways {
            if !current(&web, id) {
                return;
            }
            let r = match way {
                crate::cic::Way::DevTools => devtools_move(&web, &paths, &name, keep_web, now_ms),
                crate::cic::Way::Access => access_move(&web, &paths, id, &name, &email, keep_web),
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
                        crate::cic::Way::DevTools => format!("DevTools: {e}"),
                        crate::cic::Way::Access => e,
                    });
                }
            }
        }
        let mut hub = web.lock().unwrap();
        if hub
            .cic_flow
            .as_ref()
            .is_some_and(|f| f.id == id && moving(f))
        {
            hub.queue.push_back(json!({"type": "cic_stop"}));
            let error = (!ok).then(|| errors.join("; "));
            let cause = (!ok).then(|| crate::cic::worst(&causes));
            hub.end_cic(&paths, ok, error, cause);
        }
    })?;
    Ok("auto".into())
}

/// A move's thread: whatever stops it, the move ends with it, and is tried again later like any
/// other that failed.
struct MoveEnds {
    web: Arc<Mutex<WebHub>>,
    paths: Paths,
    id: i64,
}

impl Drop for MoveEnds {
    fn drop(&mut self) {
        if current(&self.web, self.id) {
            let error = "the move stopped on an error of its own (service.panic in the journal)";
            let mut hub = self.web.lock().unwrap();
            hub.queue.push_back(json!({"type": "cic_stop"}));
            let cause = Some(crate::cic::Cause::Other);
            hub.end_cic(&self.paths, false, Some(error.into()), cause);
        }
    }
}

/// Open Claude in Chrome's options in the browser Claude Bascule works with. Chrome does not let
/// an extension open another extension's page: the service opens it itself, once claude.ai
/// carries the account.
fn open_options(paths: &Paths) {
    let browser_id =
        crate::platform::chosen_browser(paths).map_or("chrome".to_string(), |b| b.id.clone());
    let _ = crate::alive::spawn("options page", move || {
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let _ = crate::platform::open_in_browser(
            &browser_id,
            &format!("chrome-extension://{}/options.html", crate::cdp::CIC_ID),
        );
    });
}

/// A move through the system's accessibility. The Connector puts claude.ai on the account (or
/// signs it out, its session saved first, when none is saved for it); Claude in Chrome is only
/// touched once claude.ai is on that account, or signed out (the user then signs in on
/// claude.ai's page, and the move goes on): signing it out while claude.ai is on another account
/// would leave it signed out.
fn access_move(
    web: &Arc<Mutex<WebHub>>,
    paths: &Paths,
    id: i64,
    name: &str,
    email: &str,
    keep_web: bool,
) -> Result<()> {
    web.lock().unwrap().begin_cic(paths, name, keep_web, id);
    open_options(paths);
    let launcher = crate::platform::chosen_browser(paths).map(|b| b.exe);
    let started = std::time::Instant::now();
    std::thread::sleep(std::time::Duration::from_secs(2));
    let other = loop {
        let (here, now_on) = {
            let hub = web.lock().unwrap();
            (hub.account.as_deref() == Some(name), hub.account.clone())
        };
        if !current(web, id) {
            anyhow::bail!("cancelled");
        }
        if here {
            break None;
        }
        if started.elapsed() > std::time::Duration::from_secs(20) {
            break now_on;
        }
        std::thread::sleep(std::time::Duration::from_millis(400));
    };
    if let Some(other) = other {
        anyhow::bail!(
            "claude.ai stayed on {other} in the browser: {name}'s saved session has expired (sign {email} in to claude.ai once); Claude in Chrome was left as it was"
        );
    }
    // Claude in Chrome's options page has had time to open.
    std::thread::sleep(std::time::Duration::from_secs(1));
    crate::a11y::resign_cic(email, launcher.as_deref(), |stage| {
        let mut hub = web.lock().unwrap();
        if let Some(f) = hub.cic_flow.as_mut().filter(|f| f.id == id && moving(f)) {
            f.stage = if stage == "sign_in" {
                "sign_in"
            } else {
                "working"
            }
            .into();
            if stage == "sign_in" {
                let to = f.to.clone();
                hub.notes
                    .push_back(("cic.sign_in".into(), json!({"account": to})));
            }
        }
    })
}

/// A move through Chrome's DevTools, on a connection Chrome already allowed (never a new one):
/// claude.ai's session is set and put back by the protocol itself, Claude in Chrome's buttons are
/// pressed in its pages.
fn devtools_move(
    web: &Arc<Mutex<WebHub>>,
    paths: &Paths,
    name: &str,
    keep_web: bool,
    now_ms: i64,
) -> Result<()> {
    let handle = web.lock().unwrap().cdp.clone();
    let mut guard = handle.lock().unwrap();
    if !guard.as_mut().is_some_and(|c| c.alive()) {
        *guard = crate::cdp::Cdp::existing(paths);
    }
    let r = (|| -> Result<()> {
        let cdp = guard.as_mut().context("not connected to Chrome")?;
        // The browser's current session is kept for its account first.
        if let Ok(Some(current)) = cdp_capture(cdp, paths, now_ms) {
            let mut hub = web.lock().unwrap();
            hub.account = Some(current);
            hub.account_checked = false;
        }
        let session = load(paths, name).with_context(|| {
            format!("no claude.ai session saved for {name}: sign it in in the browser once")
        })?;
        let before = cdp.session_cookies()?;
        let target: Vec<Value> = session
            .cookies
            .iter()
            .map(crate::cdp::from_extension)
            .collect();
        cdp.set_session(&target)?;
        let moved = cdp.resign_claude_in_chrome(&session.email);
        if !keep_web || moved.is_err() {
            let _ = cdp.set_session(&before);
        }
        moved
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A panic in a move's thread: it failed, and the next one may start.
    #[test]
    fn a_move_that_stops_on_an_error_is_over() {
        let web: Arc<Mutex<WebHub>> = Default::default();
        web.lock().unwrap().cic_flow = Some(CicFlow {
            id: 7,
            to: "pro".into(),
            restore: None,
            started_ms: 7,
            stage: "working".into(),
            error: None,
            mode: "auto".into(),
            ended_ms: None,
            by_user: false,
        });
        assert!(current(&web, 7));
        let mut paths = Paths::from_env();
        paths.state = std::env::temp_dir().join(format!("bascule-move-{}", std::process::id()));
        std::fs::create_dir_all(&paths.state).unwrap();
        let ends = MoveEnds {
            web: web.clone(),
            paths: paths.clone(),
            id: 7,
        };
        let thread = std::thread::spawn(move || {
            let _ends = ends;
            panic!("a bug");
        });
        assert!(thread.join().is_err());
        assert!(!current(&web, 7));
        assert!(web
            .lock()
            .unwrap()
            .cic_flow
            .as_ref()
            .unwrap()
            .error
            .is_some());
        let _ = std::fs::remove_dir_all(&paths.state);
    }

    #[test]
    fn keeps_session_cookies_only() {
        let c = vec![
            json!({"name": "sessionKey", "domain": ".claude.ai", "value": "x"}),
            json!({"name": "cf_clearance", "domain": ".claude.ai", "value": "y"}),
            json!({"name": "sessionKey", "domain": "evil.example", "value": "z"}),
            json!({"name": "lastActiveOrg", "domain": "claude.ai", "value": "o"}),
        ];
        let kept = session_cookies(&c);
        assert_eq!(kept.len(), 2);
        assert!(kept
            .iter()
            .all(|k| k["domain"].as_str().unwrap().ends_with("claude.ai")));
    }

    #[test]
    fn same_session_compares_the_session_key() {
        let a = vec![
            json!({"name": "sessionKey", "value": "k1"}),
            json!({"name": "lastActiveOrg", "value": "o"}),
        ];
        let b = vec![json!({"name": "sessionKey", "value": "k1"})];
        let c = vec![json!({"name": "sessionKey", "value": "k2"})];
        assert!(same_session(&a, &b));
        assert!(!same_session(&a, &c));
        assert!(!same_session(&[], &[]));
    }
}
