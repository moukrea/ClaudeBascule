//! One move of Claude in Chrome to an account, step by step. Nothing is touched before everything it needs is
//! known to be there, and whatever happens it is not left signed out when that can be helped:
//!
//! 1. Claude in Chrome's options page opens in the profile of the Connector in charge, in a window of its own
//!    (a tab behind the user's through DevTools), with a mark in its address; the Connector says that it is
//!    there, and the page says whom Claude in Chrome is signed in with. On the account already: done.
//! 2. The Connector puts claude.ai on the account, without loading the user's pages again, and claude.ai says
//!    that it takes that session. Else claude.ai goes back, and Claude in Chrome was not touched.
//! 3. Claude in Chrome follows by itself, or is signed out and in (`a11y_flow.rs`); the Connector presses
//!    claude.ai's consent.
//! 4. Its page names the account. Else, signed out for nothing, it is signed in again where it was.
//! 5. The pages opened close and claude.ai goes back to what it was (`Back`, as after a renewal), unless it
//!    follows Claude Code too.
//!
//! Where Claude in Chrome is (`cic::Kept`) and where claude.ai goes back (`renew::Back`) are written before
//! they change: a service that stops in the middle goes on from there.

use super::{ask, push, take_answer, Jar, WebHub};
use crate::a11y::{
    cic_options, Browser, Hand, How, Pages, Plan as Pace, Who, SIGNED_OUT, SIGNING_OUT,
};
use crate::cdp::{Cdp, APPROVE, CIC_ID};
use crate::cic::{cause, worst, Cause, Wait, Way};
use crate::config::Account;
use crate::paths::Paths;
use crate::place::{places, Place};
use crate::presence::Presence;
use crate::sync::Mutex;
use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

/// The Connector's word for the commands of a move (`web.hello`'s `can`).
pub const MOVE: &str = "move";

/// How long Claude in Chrome may take to follow claude.ai by itself, and the Connector to press the consent.
const PACE: Pace = Pace {
    follow: 6.0,
    patience: 8.0,
};
/// A window opens for a move once nobody has touched the keyboard or the mouse for this long.
const PAUSE_MS: i64 = 10_000;

/// A move running or just ended (kept a moment so that the window shows the outcome).
#[derive(Clone, Debug, Default, Serialize)]
pub struct CicFlow {
    pub id: i64,
    pub to: String,
    /// "working" (Claude Bascule does it), "waiting" (the user signs Claude in Chrome out and in), "done",
    /// "failed".
    pub stage: String,
    pub started_ms: i64,
    pub ended_ms: Option<i64>,
    pub error: Option<String>,
    /// "auto" or "guided".
    pub mode: String,
    /// The user asked for this move (the window shows it); else it runs without showing anything.
    pub by_user: bool,
}

pub fn moving(f: &CicFlow) -> bool {
    matches!(f.stage.as_str(), "waiting" | "working")
}

/// What a move is started with.
#[derive(Clone)]
pub(crate) struct Plan {
    pub to: Account,
    /// Empty: the user signs Claude in Chrome out and in themselves, on the page opened for it.
    pub ways: Vec<Way>,
    pub by_user: bool,
    /// claude.ai stays on the account afterwards.
    pub stay: bool,
    /// claude.ai is on an account of theirs outside the list: it goes back there, whatever is found.
    pub theirs: bool,
    /// Somebody is there: nothing changes under their hands.
    pub calm: bool,
    /// It has waited long enough for a pause in what they type.
    pub late: bool,
    pub hands: Hands,
}

type OpenFn = dyn Fn(&Ask) -> Result<Vec<Box<dyn Options>>> + Send + Sync;
type LookFn = dyn Fn() -> Presence + Send + Sync;

/// What a move asks of the system, replaced in tests.
#[derive(Clone)]
pub(crate) struct Hands {
    /// Claude in Chrome's options page, in each place it may be, the likeliest first.
    pub open: Arc<OpenFn>,
    /// The person at the computer.
    pub look: Arc<LookFn>,
}

impl Default for Hands {
    fn default() -> Self {
        Hands {
            open: Arc::new(options),
            look: Arc::new(crate::presence::look),
        }
    }
}

/// What the page is opened for.
pub(crate) struct Ask {
    pub way: Way,
    pub web: Arc<Mutex<WebHub>>,
    pub paths: Paths,
    /// Its address, with the move's mark.
    pub page: String,
    /// The Connector is there, and says whether the page is in its own profile.
    pub connector: bool,
}

/// Claude in Chrome's options page, as one way opens, reads and presses it.
pub(crate) trait Options {
    /// Ask the browser for it. It comes a moment later.
    fn ask(&mut self) -> Result<()>;
    /// Wait until it is in view. Nothing is pressed.
    fn show(&mut self) -> Result<()>;
    fn look(&mut self, email: &str) -> Result<Who>;
    fn resign(&mut self, email: &str, stage: &mut dyn FnMut(&str)) -> Result<How>;
    /// The place it is in (`Place::name`), for the next time.
    fn place(&self) -> Option<String> {
        None
    }
    /// claude.ai on the account's session where no Connector does it, and back.
    fn put(&mut self, _: &Account) -> Result<()> {
        bail!("not connected to Chrome")
    }
    fn back(&mut self, _stay: bool) {}
}

/// Why a move stopped, other than on an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stop {
    /// Something is missing: nothing was touched, or it is as it was.
    Waits(Wait),
    /// Another switch, or the user, ended it.
    Over,
}

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Stop::Waits(w) => write!(f, "waits: {}", w.word()),
            Stop::Over => f.write_str("ended by another switch"),
        }
    }
}

impl std::error::Error for Stop {}

fn waits<T>(w: Wait) -> Result<T> {
    Err(Stop::Waits(w).into())
}

/// How a move ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum End {
    There,
    Waits(Wait),
    Failed(Cause, String),
}

/// Start a move in the background. Its outcome comes as a `cic.switched` or `cic.failed` note, and what is owed
/// is updated at once (`WebHub::end_cic`).
pub(crate) fn start(
    web: &Arc<Mutex<WebHub>>,
    paths: &Paths,
    plan: Plan,
    now_ms: i64,
) -> Result<()> {
    {
        let mut hub = web.lock().unwrap();
        if hub.cic_flow.as_ref().is_some_and(moving) {
            bail!("Claude in Chrome is already being moved");
        }
        let guided = plan.ways.is_empty();
        hub.cic_flow = Some(CicFlow {
            id: now_ms,
            to: plan.to.name.clone(),
            stage: if guided { "waiting" } else { "working" }.into(),
            started_ms: now_ms,
            mode: if guided { "guided" } else { "auto" }.into(),
            by_user: plan.by_user,
            ..CicFlow::default()
        });
        // Where claude.ai goes back, written before anything changes; DevTools alone puts it back itself.
        if hub.connected(now_ms) {
            hub.goes_back();
        }
    }
    let job = Job {
        web: web.clone(),
        paths: paths.clone(),
        id: now_ms,
        plan,
    };
    let begun = crate::alive::spawn("claude in chrome", move || {
        // Whatever stops it, it is over: tried again later, like any other that failed.
        let run = std::panic::AssertUnwindSafe(|| job.run());
        let end = std::panic::catch_unwind(run).unwrap_or_else(|_| {
            let e = "the move stopped on an error of its own (service.panic in the journal)";
            Some(End::Failed(Cause::Other, e.into()))
        });
        let mut hub = job.web.lock().unwrap();
        if !hub.moves(job.id) {
            return;
        }
        match end {
            Some(end) => hub.end_cic(&job.paths, end),
            // Another switch: the next move starts from there.
            None => hub.cic_flow = None,
        }
    });
    if begun.is_err() {
        web.lock().unwrap().cic_flow = None;
    }
    Ok(begun?)
}

struct Job {
    web: Arc<Mutex<WebHub>>,
    paths: Paths,
    id: i64,
    plan: Plan,
}

impl Job {
    /// None: it was ended meanwhile.
    fn run(&self) -> Option<End> {
        if self.plan.ways.is_empty() {
            return self.end(vec![self.guided()]);
        }
        let mut all = vec![];
        for way in &self.plan.ways {
            let r = self.through(*way);
            let said = |e: &anyhow::Error| {
                let stop = e.downcast_ref::<Stop>().copied();
                // The other way would meet the same.
                !matches!(stop, None | Some(Stop::Waits(Wait::Hidden)))
                    || cause(&format!("{e:#}")).is_sign_in()
            };
            let over = r.as_ref().err().is_none_or(said);
            all.push(r);
            if over {
                break;
            }
        }
        self.end(all)
    }

    /// What came of the ways tried: the one that worked, else a failure rather than a wait.
    fn end(&self, all: Vec<Result<()>>) -> Option<End> {
        let (mut wait, mut errors, mut causes) = (None, vec![], vec![]);
        for r in all {
            let Err(e) = r else { return Some(End::There) };
            match e.downcast_ref::<Stop>() {
                Some(Stop::Over) => return None,
                Some(Stop::Waits(w)) => wait = wait.or(Some(*w)),
                None => {
                    let e = format!("{e:#}");
                    causes.push(cause(&e));
                    errors.push(e);
                }
            }
        }
        Some(match wait {
            Some(w) if errors.is_empty() => End::Waits(w),
            _ => End::Failed(worst(&causes), errors.join("; ")),
        })
    }

    /// Still the move to make: not ended, and no other account is owed since.
    fn still(&self) -> Result<()> {
        let hub = self.web.lock().unwrap();
        let other = |p: &crate::cic::Pending| p.to != self.plan.to.name;
        if !hub.moves(self.id) || hub.cic_pending.as_ref().is_some_and(other) {
            return Err(Stop::Over.into());
        }
        Ok(())
    }

    fn connector(&self) -> bool {
        let hub = self.web.lock().unwrap();
        hub.connected(crate::observe::now_ms()) && hub.can(MOVE)
    }

    fn command(&self, what: Value, secs: u64) -> Result<Value> {
        ask(&self.web, what, Duration::from_secs(secs))
    }

    /// The whole move through one way.
    fn through(&self, way: Way) -> Result<()> {
        if way == Way::Access {
            let person = (self.plan.hands.look)();
            if person.locked {
                return waits(Wait::Locked);
            }
            // The window it opens takes what they type.
            let typing = person.idle_ms.is_some_and(|i| i < PAUSE_MS);
            if self.plan.calm && !self.plan.late && typing {
                return waits(Wait::InUse);
            }
        }
        let connector = self.connector();
        // Seen before anything opens.
        if self.plan.calm && connector {
            let look = self.command(json!({"type": "move_look"}), 15)?;
            if look["in_use"] == true {
                return waits(Wait::InUse);
            }
        }
        let page = cic_options(self.id);
        let all = (self.plan.hands.open)(&Ask {
            way,
            web: self.web.clone(),
            paths: self.paths.clone(),
            page: page.clone(),
            connector,
        })?;
        for mut o in all {
            self.still()?;
            {
                // It begins: it waits for nothing any more.
                let mut hub = self.web.lock().unwrap();
                (hub.untouched, hub.cic_hold) = (false, None);
            }
            o.ask()?;
            // The page of another profile is not touched.
            if connector
                && self.command(json!({"type": "move_page", "page": page}), 15)?["ok"] != true
            {
                continue;
            }
            if let Err(e) = o.show() {
                let why = cause(&format!("{e:#}"));
                return if why == Cause::Permission {
                    Err(e)
                } else {
                    waits(Wait::Hidden)
                };
            }
            if let Some(p) = o.place() {
                self.note(|k| k.place = Some(p));
            }
            let r = self.steps(&mut *o, connector);
            let stays = matches!(r, Ok(true));
            if stays && connector {
                self.web.lock().unwrap().stays(&self.plan.to.name);
            }
            o.back(stays);
            return r.map(|_| ());
        }
        bail!("Claude in Chrome's options did not open where the Connector is (timed out)")
    }

    /// Whether claude.ai stays on the account.
    fn steps(&self, page: &mut dyn Options, connector: bool) -> Result<bool> {
        let to = &self.plan.to;
        let who = match page.look(&to.email) {
            Ok(who) => who,
            Err(e) if cause(&format!("{e:#}")) == Cause::Slow => return Err(e),
            // A page that cannot be read says nothing, and is not pressed.
            Err(_) => return waits(Wait::Hidden),
        };
        let before = self.web.lock().unwrap().cic.account.clone();
        self.note(|k| k.looked(who, &to.name));
        if who == Who::Target {
            // claude.ai was not touched: it follows by itself when it has to.
            return Ok(false);
        }
        self.still()?;
        self.put(page, to, connector, self.plan.calm)?;
        self.still()?;
        match self.resign(page, to, connector) {
            Ok(how) => {
                // Its page had not said where it was: it may not have followed, only been there already.
                let sure = who != Who::Unnamed;
                self.note(|k| {
                    k.looked(Who::Target, &to.name);
                    if sure || how == How::SignedIn {
                        k.follows_site = how == How::Followed;
                    }
                });
                if how == How::SignedIn || !sure {
                    return Ok(self.plan.stay);
                }
                // The two go together: claude.ai stays, or Claude in Chrome goes back with it.
                if self.plan.theirs {
                    self.note(|k| (k.account, k.other) = (None, true));
                    return waits(Wait::Theirs);
                }
                Ok(true)
            }
            Err(e) => {
                let out = self.web.lock().unwrap().cic.out;
                if let Some(was) = before.filter(|w| out && who != Who::Out && *w != to.name) {
                    self.sign_in_again(page, &was, connector);
                }
                Err(e)
            }
        }
    }

    /// claude.ai on the account's saved session, taken by claude.ai. Without one, nothing is touched.
    fn put(&self, page: &mut dyn Options, to: &Account, connector: bool, calm: bool) -> Result<()> {
        if connector {
            return self.connector_puts(to, calm);
        }
        if super::load(&self.paths, &to.name).is_none() {
            return waits(Wait::SignIn);
        }
        if calm && super::devtools::in_use(&self.web, &self.paths)? {
            return waits(Wait::InUse);
        }
        page.put(to)
    }

    fn connector_puts(&self, to: &Account, calm: bool) -> Result<()> {
        let client = self.web.lock().unwrap().client.clone();
        let Some(session) = super::load_for(&self.paths, &to.name, client.as_deref()) else {
            return waits(Wait::SignIn);
        };
        let put = json!({"type": "renew_put", "to": to.name, "email": to.email,
            "cookies": session.cookies, "calm": calm, "page": true});
        let r = self.command(put, 75)?;
        if r["in_use"] == true {
            return waits(Wait::InUse);
        }
        if r["offline"] == true {
            return waits(Wait::Offline);
        }
        if r["refused"] == true {
            bail!(
                "claude.ai did not accept it: {}'s saved session has expired",
                to.email
            );
        }
        // claude.ai itself names it: a guess from its cookies is not enough to sign anything out.
        if r["ok"] != true || r["checked"] == false {
            bail!("claude.ai did not answer");
        }
        Ok(())
    }

    fn resign(&self, page: &mut dyn Options, to: &Account, connector: bool) -> Result<How> {
        let consent = connector.then(|| self.consent(to, 150));
        let r = page.resign(&to.email, &mut |stage| {
            // Before the press: a service that stops right after it does not show it where it no longer is.
            if stage == SIGNING_OUT {
                self.note(|k| (k.account, k.out, k.other) = (None, false, true));
            }
            if stage == SIGNED_OUT {
                self.note(|k| k.looked(Who::Out, &to.name));
            }
        });
        let Err(e) = r else { return r };
        // The Connector saw the page itself: it knows better why.
        let said = consent.and_then(|id| take_answer(&self.web, id).ok().flatten());
        match said {
            Some(a) if a["ok"] != true => Err(refused(&a, to)),
            _ => Err(e),
        }
    }

    /// The Connector presses the next consent page Claude in Chrome opens, when it names the account.
    fn consent(&self, to: &Account, secs: u64) -> i64 {
        let what = json!({"type": "move_consent", "to": to.name, "email": to.email,
            "labels": APPROVE, "within": secs * 1000});
        push(&self.web, what)
    }

    /// Signed out for nothing: Claude in Chrome goes back to the account it was on.
    fn sign_in_again(&self, page: &mut dyn Options, name: &str, connector: bool) {
        let list = crate::config::AccountList::load(&self.paths.accounts_file());
        let Some(was) = list.ok().and_then(|l| l.by_name(name).cloned()) else {
            return;
        };
        let back = self
            .put(page, &was, connector, false)
            .and_then(|_| self.resign(page, &was, connector));
        if back.is_ok() {
            self.note(|k| k.looked(Who::Target, &was.name));
        }
    }

    /// The accessibility cannot work here and the user asked: they press Log out and Log in, the Connector the rest.
    fn guided(&self) -> Result<()> {
        let to = &self.plan.to;
        let page = cic_options(self.id);
        let last = self.web.lock().unwrap().cic.place.clone();
        self.connector_puts(to, false)?;
        let id = self.consent(to, 600);
        let there = places(&self.paths, last.as_deref()).into_iter();
        let Some(place) = there.into_iter().find(|p| p.has(CIC_ID)) else {
            return waits(Wait::NotInstalled);
        };
        place.show(&page)?;
        let _ = self.command(json!({"type": "move_page", "page": page}), 15);
        let end = std::time::Instant::now() + Duration::from_secs(610);
        while std::time::Instant::now() < end {
            self.still()?;
            if let Some(a) = take_answer(&self.web, id)? {
                if a["ok"] != true {
                    return Err(refused(&a, to));
                }
                self.note(|k| k.looked(Who::Target, &to.name));
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        bail!("nobody signed Claude in Chrome in (timed out)")
    }

    fn note(&self, change: impl FnOnce(&mut crate::cic::Kept)) {
        let mut hub = self.web.lock().unwrap();
        hub.keep_cic(&self.paths, change);
    }
}

/// What the Connector says of a consent page it did not press.
fn refused(a: &Value, to: &Account) -> anyhow::Error {
    let email = &to.email;
    if a["again"] == true && a["reauth"] == true {
        return anyhow::anyhow!("{}", crate::renew::REAUTH);
    }
    if a["again"] == true {
        return anyhow::anyhow!(
            "claude.ai is signed out in this browser: {email}'s saved session has expired"
        );
    }
    if a["other"] == true {
        return anyhow::anyhow!("claude.ai is not signed in with {email} in this browser");
    }
    anyhow::anyhow!(
        "{}",
        a["error"].as_str().unwrap_or("the sign-in did not finish")
    )
}

// ---- the two ways ------------------------------------------------------------------------------

fn options(a: &Ask) -> Result<Vec<Box<dyn Options>>> {
    let pages = Pages {
        options: a.page.clone(),
        ..Pages::default()
    };
    let last = a.web.lock().unwrap().cic.place.clone();
    let there = places(&a.paths, last.as_deref());
    if a.way == Way::DevTools {
        let by = |place: Option<Place>| -> Box<dyn Options> {
            Box::new(ByDevTools {
                web: a.web.clone(),
                paths: a.paths.clone(),
                pages: pages.clone(),
                place,
                tab: None,
                jar: None,
            })
        };
        // A tab opens in the profile whose window was used last: with several, the Connector's gets a window.
        let one = super::devtools::with(&a.web, &a.paths, |c| c.profiles())? < 2;
        let with = there.into_iter().filter(|p| p.has(CIC_ID));
        let all: Vec<_> = with.map(|p| by(Some(p))).collect();
        let tab = one || !a.connector || all.is_empty();
        return Ok(if tab { vec![by(None)] } else { all });
    }
    if there.is_empty() {
        return waits(Wait::Browser);
    }
    let with: Vec<Box<dyn Options>> = there
        .into_iter()
        .filter(|p| p.has(CIC_ID))
        .map(|place| -> Box<dyn Options> {
            Box::new(ByAccess {
                place,
                pages: pages.clone(),
                hand: None,
            })
        })
        .collect();
    if with.is_empty() {
        return waits(Wait::NotInstalled);
    }
    Ok(with)
}

/// Through the system's accessibility, in a window of its own: the page in front of a window is the only one
/// it shows.
struct ByAccess {
    place: Place,
    pages: Pages,
    hand: Option<Hand>,
}

impl ByAccess {
    fn hand(&mut self) -> Result<&mut Hand> {
        self.hand.as_mut().context("the page was not opened")
    }
}

impl Options for ByAccess {
    fn ask(&mut self) -> Result<()> {
        self.place.show(&self.pages.options)
    }
    fn show(&mut self) -> Result<()> {
        let browser = Browser {
            exe: Some(self.place.browser.exe.clone()),
            pids: self.place.pid().into_iter().collect(),
        };
        self.hand = Some(Hand::new(self.pages.clone(), &browser)?);
        self.hand()?.show()
    }
    fn look(&mut self, email: &str) -> Result<Who> {
        self.hand()?.look(email)
    }
    fn resign(&mut self, email: &str, stage: &mut dyn FnMut(&str)) -> Result<How> {
        let (place, page) = (self.place.clone(), self.pages.options.clone());
        let again = || place.show(&page).is_ok();
        self.hand()?.resign(email, &PACE, again, stage)
    }
    fn place(&self) -> Option<String> {
        Some(self.place.name())
    }
}

/// Through Chrome's DevTools, in a tab behind the user's or in a window of its own in `place`, on a connection
/// Chrome already allowed.
struct ByDevTools {
    web: Arc<Mutex<WebHub>>,
    paths: Paths,
    pages: Pages,
    place: Option<Place>,
    tab: Option<String>,
    /// claude.ai's session in the browser, and what it was, without the Connector.
    jar: Option<(Jar, Vec<Value>)>,
}

impl ByDevTools {
    fn with<T>(&self, run: impl FnOnce(&mut Cdp) -> Result<T>) -> Result<T> {
        super::devtools::with(&self.web, &self.paths, run)
    }
}

impl Options for ByDevTools {
    fn ask(&mut self) -> Result<()> {
        let page = self.pages.options.clone();
        if let Some(place) = &self.place {
            return place.show(&page);
        }
        self.tab = Some(self.with(|c| c.open_tab(&page))?);
        Ok(())
    }
    fn show(&mut self) -> Result<()> {
        Ok(())
    }
    fn look(&mut self, email: &str) -> Result<Who> {
        let pages = self.pages.clone();
        self.with(|c| c.cic_look(&pages, email))
    }
    fn place(&self) -> Option<String> {
        self.place.as_ref().map(Place::name)
    }
    fn resign(&mut self, email: &str, stage: &mut dyn FnMut(&str)) -> Result<How> {
        let pages = self.pages.clone();
        let mut pace = PACE;
        if self.jar.is_some() {
            // There is no Connector to press the consent.
            pace.patience = 0.0;
        }
        self.with(|c| c.cic_resign(&pages, email, &pace, stage))
    }
    fn put(&mut self, to: &Account) -> Result<()> {
        if self.jar.is_none() {
            self.jar = Some(super::devtools::jar(&self.web, &self.paths)?);
        }
        let jar = &self.jar.as_ref().context("no page")?.0;
        super::devtools::put(&self.web, &self.paths, jar, to)
    }
    fn back(&mut self, stay: bool) {
        let Some((jar, before)) = self.jar.take() else {
            return;
        };
        let _ = self.with(|c| {
            if stay {
                c.reload_claude_tabs(&jar)?;
            } else {
                c.set_session(&jar, &before)?;
            }
            // Where claude.ai is now.
            let _ = super::devtools::capture(&self.web, &self.paths, c, &jar);
            c.close_jar(jar);
            Ok(())
        });
    }
}

impl Drop for ByDevTools {
    fn drop(&mut self) {
        if let Some(tab) = self.tab.take() {
            let _ = self.with(|c| {
                c.close_tab(&tab);
                Ok(())
            });
        }
    }
}

#[cfg(test)]
#[path = "moves_tests.rs"]
mod tests;
