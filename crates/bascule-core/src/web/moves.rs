//! One move of Claude in Chrome to an account, step by step. Nothing is touched before everything it needs is
//! known to be there, and whatever happens it is not left signed out when that can be helped:
//!
//! 0. Nobody types, unless they asked for it or a session has waited long enough: the window it opens takes the
//!    keyboard.
//! 1. Claude in Chrome's options page opens in the profile of the Connector in charge, in a window of its own,
//!    with a mark in its address, one for each place it is tried in; the Connector says that it is there, and the
//!    page says whom Claude in Chrome is signed in with. On the account already: done.
//! 2. The Connector puts claude.ai on the account, without loading the user's pages again, and claude.ai says
//!    that it takes that session. Else claude.ai goes back, and Claude in Chrome was not touched.
//! 3. Claude in Chrome follows by itself, or is signed out and in (`a11y_flow.rs`), when the user asked or a session
//!    needs it (`cic::Kept::used`), and no other switch came; the Connector presses claude.ai's consent. When
//!    claude.ai asks there for a check that a person is there (a captcha), the page is theirs: nothing is pressed
//!    any more, they are told, and the next try leaves them the consent too (`Cause::Check`).
//! 4. Its page names the account. Else, signed out for nothing, it is signed in again where it was, and is not
//!    signed out again for that account by itself (`cic::Kept::tried`).
//! 5. The pages opened close and claude.ai goes back to what it was (`Back`, as after a renewal), unless it
//!    follows Claude Code too.
//!
//! Where Claude in Chrome is (`cic::Kept`) and where claude.ai goes back (`renew::Back`) are written before
//! they change: a service that stops in the middle goes on from there.

use super::{ask, push, take_answer, WebHub};
use crate::a11y::{
    cic_options, Browser, Hand, How, Pages, Plan as Pace, Who, Word, CHECK, CHECKING, LEFT,
    SIGNED_OUT, SIGNING_OUT, UNSEEN,
};
use crate::cic::{cause, Cause, Wait};
use crate::config::Account;
use crate::pages::APPROVE;
use crate::paths::Paths;
use crate::place::{places, with_cic, Place};
use crate::presence::Presence;
use crate::sync::Mutex;
use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

/// The Connector's word for the commands of a move (`web.hello`'s `can`).
pub const MOVE: &str = "move";

/// What a look at claude.ai may take: two of its addresses, each given up after fifteen seconds.
const LOOK_S: u64 = if cfg!(test) { 3 } else { 45 };
/// How long Claude in Chrome may take to follow claude.ai by itself, and the Connector to press the consent: it says so
/// then, and that press has its own time.
const PACE: Pace = Pace {
    follow: 6.0,
    patience: 8.0,
    person: false,
};
/// A window opens for a move once nobody has touched the keyboard or the mouse for this long; less when a session
/// waits for it.
const PAUSE_MS: i64 = 10_000;
const PRESSING_MS: i64 = 1_500;

/// A move running or just ended (kept a moment so that the window shows the outcome).
#[derive(Clone, Debug, Default, Serialize)]
pub struct CicFlow {
    pub id: i64,
    pub to: String,
    /// "working" (Claude Bascule does it), "waiting" (the user signs Claude in Chrome out and in), "check"
    /// (claude.ai's consent page waits for the user), "done", "failed".
    pub stage: String,
    pub started_ms: i64,
    pub ended_ms: Option<i64>,
    pub error: Option<String>,
    /// "auto" or "guided".
    pub mode: String,
    /// The user asked for this move (the window shows it); else it runs without showing anything.
    pub by_user: bool,
    /// claude.ai asked, on its consent page, for a check that a person is there (`WebHub::checks`).
    #[serde(skip)]
    pub checked: bool,
    /// Claude in Chrome goes back to the account it was on (`Job::sign_in_again`).
    #[serde(skip)]
    pub way_back: bool,
    /// The Connector's presses of that page, and what came of them, for the journal.
    #[serde(skip)]
    pub pressed: Option<Pressed>,
    #[serde(skip)]
    pub consent: Option<Value>,
}

#[derive(Clone, Copy, Debug)]
pub struct Pressed {
    pub times: u32,
    pub first_ms: i64,
    pub last_ms: i64,
}

impl CicFlow {
    /// The Connector has just pressed claude.ai's consent.
    pub(crate) fn presses(&mut self, now_ms: i64) {
        let p = self.pressed.get_or_insert(Pressed {
            times: 0,
            first_ms: now_ms,
            last_ms: now_ms,
        });
        (p.times, p.last_ms) = (p.times + 1, now_ms);
    }
}

pub fn moving(f: &CicFlow) -> bool {
    matches!(f.stage.as_str(), "waiting" | "working" | "check")
}

/// What a move is started with.
#[derive(Clone)]
pub(crate) struct Plan {
    pub to: Account,
    /// The user signs Claude in Chrome out and in themselves, on the page opened for it.
    pub guided: bool,
    pub by_user: bool,
    /// A session has just called one of its tools, and waits.
    pub pressing: bool,
    /// claude.ai stays on the account afterwards.
    pub stay: bool,
    /// claude.ai is on an account of theirs outside the list: it goes back there, whatever is found.
    pub theirs: bool,
    /// Neither did they ask for it, nor has a session waited long: nothing opens while somebody types, however late
    /// it is, nor changes under their hands.
    pub calm: bool,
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
    pub web: Arc<Mutex<WebHub>>,
    pub paths: Paths,
    /// The move's id.
    pub id: i64,
}

/// Claude in Chrome's options page, opened, read and pressed.
pub(crate) trait Options {
    /// Its address. Each place has its own: the profiles of one browser are read together, and a page that opened in
    /// another one is not the one to press.
    fn page(&self) -> String;
    /// Ask the browser for it. It comes a moment later.
    fn ask(&mut self) -> Result<()>;
    /// Wait until it is in view. Nothing is pressed.
    fn show(&mut self) -> Result<()>;
    fn look(&mut self, email: &str) -> Result<Who>;
    /// `person`: they press the consent themselves. `may`: whether it may be signed out, asked right before. `word`:
    /// what is known of the consent beside its page.
    fn resign(
        &mut self,
        email: &str,
        person: bool,
        may: &dyn Fn() -> bool,
        word: &dyn Fn() -> Word,
        stage: &mut dyn FnMut(&str),
    ) -> Result<How>;
    /// The place it is in (`Place::name`), for the next time.
    fn place(&self) -> Option<String> {
        None
    }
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
        let guided = plan.guided;
        hub.cic_flow = Some(CicFlow {
            id: now_ms,
            to: plan.to.name.clone(),
            stage: if guided { "waiting" } else { "working" }.into(),
            started_ms: now_ms,
            mode: if guided { "guided" } else { "auto" }.into(),
            by_user: plan.by_user,
            ..CicFlow::default()
        });
        hub.strayed.clear();
        hub.was_let_in = None;
        // Where claude.ai goes back, written before anything changes.
        hub.goes_back();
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
        let r = if self.plan.guided {
            self.guided()
        } else {
            self.alone()
        };
        let Err(e) = r else { return Some(End::There) };
        Some(match e.downcast_ref::<Stop>() {
            Some(Stop::Over) => return None,
            Some(Stop::Waits(w)) => End::Waits(*w),
            None => {
                let e = format!("{e:#}");
                End::Failed(cause(&e), e)
            }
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

    /// Claude in Chrome's Log out is pressed for somebody who asked, or for a session that needs it, not for ever in
    /// vain, and while this is still the move to make. Else, what it waits for.
    fn may_sign_out(&self) -> Result<()> {
        self.still()?;
        let kept = self.web.lock().unwrap().cic.clone();
        if !self.plan.by_user && !kept.used(crate::observe::now_ms()) {
            return waits(Wait::Unused);
        }
        if kept.gave_up(&self.plan.to.name) {
            return waits(Wait::Tried);
        }
        // Anthropic has already found its sign-in too old for a consent: they sign in again first.
        let known = super::saved(&self.paths, &self.plan.to.name);
        if !self.plan.by_user && known.is_some_and(|s| s.sign_in.old_ms.is_some()) {
            bail!(crate::renew::REAUTH);
        }
        Ok(())
    }

    fn command(&self, what: Value, secs: u64) -> Result<Value> {
        ask(&self.web, what, Duration::from_secs(secs))
    }

    /// The whole move, with nobody's help.
    fn alone(&self) -> Result<()> {
        let person = (self.plan.hands.look)();
        if person.locked {
            return waits(Wait::Locked);
        }
        // The window it opens takes what they type.
        let pause = if self.plan.pressing {
            PRESSING_MS
        } else {
            PAUSE_MS
        };
        if self.plan.calm && person.idle_ms.is_some_and(|i| i < pause) {
            return waits(Wait::InUse);
        }
        // claude.ai in front of an empty chair is in nobody's use.
        let calm = self.plan.calm && person.here();
        // Seen before anything opens. A browser that does not answer is stuck, and left alone.
        let look = self.command(json!({"type": "move_look", "calm": calm}), LOOK_S)?;
        if calm && look["in_use"] == true {
            return waits(Wait::InUse);
        }
        if look["offline"] == true {
            return waits(Wait::Offline);
        }
        let mut page = self.opened()?;
        match page.show() {
            // Anything else is a try that failed: a Chrome too busy to answer, say.
            Err(e) if e.to_string() == UNSEEN => return waits(Wait::Hidden),
            r => r?,
        }
        if self.steps(&mut *page, calm)? {
            self.web.lock().unwrap().stays(&self.plan.to.name);
        }
        Ok(())
    }

    /// Claude in Chrome's options page, opened where the Connector in charge is. It sees its own profile only: the
    /// page opens in each place until it says that it has it. Where another one had it, none opens again.
    fn opened(&self) -> Result<Box<dyn Options>> {
        let all = (self.plan.hands.open)(&Ask {
            web: self.web.clone(),
            paths: self.paths.clone(),
            id: self.id,
        })?;
        // Not where they press its buttons themselves: that page is where they are.
        let front = (!self.plan.guided).then(crate::a11y::front).flatten();
        let front = front.map(|pid| (pid, crate::observe::now_ms()));
        let mut left = all.len();
        for mut o in all {
            self.still()?;
            {
                // It begins: it waits for nothing any more.
                let mut hub = self.web.lock().unwrap();
                hub.touches();
                hub.cic_hold = None;
                hub.front = hub.front.or(front);
            }
            o.ask()?;
            let look = json!({"type": "move_page", "page": o.page()});
            if self.command(look, 15)?["ok"] == true {
                if let Some(p) = o.place() {
                    self.note(|k| k.place = Some(p));
                }
                return Ok(o);
            }
            let page = o.page();
            let strayed = |p: &String| p.starts_with(&page);
            if self.web.lock().unwrap().strayed.iter().any(strayed) {
                left -= 1;
                self.note(|k| k.elsewhere.extend(o.place()));
            }
        }
        if left == 0 {
            return waits(Wait::NotInstalled);
        }
        bail!("Claude in Chrome's options did not open where the Connector is (timed out)")
    }

    /// Whether claude.ai stays on the account.
    fn steps(&self, page: &mut dyn Options, calm: bool) -> Result<bool> {
        let to = &self.plan.to;
        // A page that is not understood is not pressed: it may have changed for good.
        let who = page.look(&to.email)?;
        self.note(|k| k.looked(who, &to.name));
        if who == Who::Target {
            // claude.ai was not touched: it follows by itself when it has to.
            return Ok(false);
        }
        self.still()?;
        self.puts(to, calm)?;
        self.still()?;
        match self.resign(page, to, &|| self.may_sign_out().is_ok()) {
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
            // It was left as it is.
            Err(e) if e.to_string() == LEFT => {
                self.still()?;
                self.note(|k| k.follows_site = false);
                self.may_sign_out()?;
                waits(Wait::Unused)
            }
            Err(e) if e.is::<Stop>() => Err(e),
            Err(e) => {
                let why = cause(&format!("{e:#}"));
                if why.is_sign_in() {
                    self.note(|k| k.refused(&to.name));
                }
                let kept = self.web.lock().unwrap().cic.clone();
                // Once claude.ai wanted to see them, another consent would ask the same.
                let back = kept.check.as_ref() != Some(&to.name);
                if let Some(was) = kept.was.filter(|w| back && kept.out && *w != to.name) {
                    self.sign_in_again(page, &was);
                }
                Err(e)
            }
        }
    }

    /// The Connector puts claude.ai on the account's saved session, and claude.ai says that it takes it. Without
    /// one, nothing is touched.
    fn puts(&self, to: &Account, calm: bool) -> Result<()> {
        let client = self.web.lock().unwrap().client.clone();
        let Some(session) = super::load_for(&self.paths, &to.name, client.as_deref()) else {
            return waits(Wait::SignIn);
        };
        let put = json!({"type": "renew_put", "to": to.name, "email": to.email,
            "cookies": session.cookies, "calm": calm, "page": true});
        self.web.lock().unwrap().touches();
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

    fn resign(&self, page: &mut dyn Options, to: &Account, may: &dyn Fn() -> bool) -> Result<How> {
        let (consent, person) = (self.consent(to, 150), self.person(to));
        let answer = std::cell::RefCell::new(None);
        let word = || self.word(to, consent, &answer);
        let mut pressed = false;
        let r = page.resign(&to.email, person, may, &word, &mut |stage| {
            if stage == CHECKING {
                self.web.lock().unwrap().checks(&self.paths);
            }
            if stage == SIGNING_OUT {
                pressed = true;
                self.note(|k| k.signs_out());
            }
            if stage == SIGNED_OUT {
                self.note(|k| k.looked(Who::Out, &to.name));
                // What was saved in it is gone, however this ends. By itself, it would have kept it.
                if std::mem::take(&mut pressed) {
                    self.note(|k| k.loses(&to.name));
                    let note = json!({"account": to.name, "by_user": self.plan.by_user});
                    let mut hub = self.web.lock().unwrap();
                    hub.notes.push_back(("cic.signed_out".into(), note));
                }
            }
        });
        let late = || take_answer(&self.web, consent).ok().flatten();
        let answer = answer.take().or_else(late);
        self.tells(answer.as_ref());
        let Err(e) = r else { return r };
        if e.to_string() == Stop::Over.to_string() {
            return Err(Stop::Over.into());
        }
        if e.to_string() == CHECK {
            return Err(e);
        }
        // The Connector saw the page itself: it knows better why.
        match answer {
            Some(a) if a["ok"] != true => Err(refused(&a, to)),
            _ => Err(e),
        }
    }

    /// For the journal: how long claude.ai took to answer the press of its consent, or what its page showed at the end.
    fn tells(&self, answer: Option<&Value>) {
        let mut hub = self.web.lock().unwrap();
        let its = hub.cic_flow.as_mut();
        let Some(f) = its.filter(|f| f.id == self.id && !f.way_back) else {
            return;
        };
        let mut told = json!({});
        if let Some(p) = f.pressed {
            told["presses"] = json!(p.times);
            told["ms"] = json!(crate::observe::now_ms() - p.first_ms);
        }
        for k in ["page", "said"] {
            let its = answer.filter(|a| a["ok"] != true);
            if let Some(s) = its.and_then(|a| a[k].as_str()).filter(|s| !s.is_empty()) {
                told[k] = json!(crate::config::page_said(s));
            }
        }
        f.consent = Some(told).filter(|t| *t != json!({}));
    }

    /// The Connector presses the next consent page Claude in Chrome opens, when it names the account.
    fn consent(&self, to: &Account, secs: u64) -> i64 {
        let what = json!({"type": "move_consent", "to": to.name, "email": to.email,
            "labels": APPROVE, "within": secs * 1000,
            "person": self.person(to), "front": self.plan.by_user});
        push(&self.web, what)
    }

    /// claude.ai asked last time for a check that a person is there: they press its consent themselves.
    fn person(&self, to: &Account) -> bool {
        self.web.lock().unwrap().cic.check.as_ref() == Some(&to.name)
    }

    /// What is known of the consent the Connector was asked about, beside what its page shows; `answer` is the
    /// Connector's, once it has one: when it pressed, and that claude.ai asks to sign in instead. Then, once claude.ai
    /// asks for a check that a person is there, where that is. It can last: another switch ends it. So does, at once,
    /// one on the way back to the former account: nobody asked for that.
    fn word(&self, to: &Account, consent: i64, answer: &std::cell::RefCell<Option<Value>>) -> Word {
        let over = || Word::Over(Stop::Over.to_string());
        let flow = |hub: &WebHub| {
            let its = hub.cic_flow.as_ref().filter(|f| f.id == self.id);
            // Kept for as long as it is wanted: not once nothing follows Claude Code there any more.
            let wanted = hub.cic.check.as_ref() == Some(&self.plan.to.name);
            its.map(|f| (f.checked, f.way_back, wanted, f.pressed))
        };
        let Some((checked, way_back, wanted, pressed)) = flow(&self.web.lock().unwrap()) else {
            return over();
        };
        if !checked {
            let mut answer = answer.borrow_mut();
            if answer.is_none() {
                *answer = take_answer(&self.web, consent).ok().flatten();
            }
            // claude.ai's sign-in page took its place, behind the page in view maybe.
            if let Some(a) = answer.as_ref().filter(|a| a["again"] == true) {
                return Word::Over(refused(a, to).to_string());
            }
            let ago = |p: Pressed| (crate::observe::now_ms() - p.last_ms) as f64 / 1000.0;
            return pressed.map_or(Word::Nothing, |p| Word::Pressed(ago(p)));
        }
        if self.still().is_err() || !(wanted || way_back) {
            return over();
        }
        if way_back {
            return Word::Over(CHECK.into());
        }
        if answer.borrow().is_none() {
            match take_answer(&self.web, consent) {
                Ok(a) => *answer.borrow_mut() = a,
                // The browser closed, and the page with it.
                Err(e) => return Word::Over(format!("{e:#}")),
            }
        }
        match &*answer.borrow() {
            None => Word::Theirs,
            // They closed the page, or left it alone for too long.
            Some(a) if a["check"] == true => Word::Over(CHECK.into()),
            // It is through, or the Connector had given up before it saw the check.
            Some(_) => Word::Nothing,
        }
    }

    /// Signed out for nothing: Claude in Chrome goes back to the account it was on. The Connector has closed what its
    /// sign-in left in front of its page. Signed in meanwhile, it is left there.
    fn sign_in_again(&self, page: &mut dyn Options, name: &str) {
        // Ended meanwhile (the computer slept): claude.ai is back where it was.
        if !self.web.lock().unwrap().moves(self.id) {
            return;
        }
        let list = crate::config::AccountList::load(&self.paths.accounts_file());
        let Some(was) = list.ok().and_then(|l| l.by_name(name).cloned()) else {
            return;
        };
        let turns = |way_back| {
            if let Some(f) = self.web.lock().unwrap().cic_flow.as_mut() {
                (f.way_back, f.checked, f.pressed) = (way_back, false, None);
            }
        };
        turns(true);
        let back = (self.puts(&was, false))
            .and_then(|_| page.show())
            .and_then(|_| self.resign(page, &was, &|| false));
        turns(false);
        if back.is_ok() {
            self.note(|k| k.looked(Who::Target, &was.name));
        }
    }

    /// The accessibility cannot work here and the user asked: they press Log out and Log in, the Connector the rest.
    fn guided(&self) -> Result<()> {
        let to = &self.plan.to;
        self.puts(to, false)?;
        self.opened()?;
        let id = self.consent(to, 600);
        let end = std::time::Instant::now() + Duration::from_secs(610);
        let checked = || {
            let hub = self.web.lock().unwrap();
            hub.cic_flow.as_ref().is_some_and(|f| f.checked)
        };
        // The Connector says when a check that a person is there is over.
        while std::time::Instant::now() < end || checked() {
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
    if a["check"] == true {
        return anyhow::anyhow!("{CHECK}");
    }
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

// ---- its page ------------------------------------------------------------------------------------

fn options(a: &Ask) -> Result<Vec<Box<dyn Options>>> {
    let kept = a.web.lock().unwrap().cic.clone();
    let there = places(&a.paths, kept.place.as_deref());
    if there.is_empty() {
        return waits(Wait::Browser);
    }
    let with: Vec<Box<dyn Options>> = with_cic(there, &kept)
        .enumerate()
        .map(|(n, place)| -> Box<dyn Options> {
            Box::new(ByAccess {
                web: a.web.clone(),
                place,
                pages: Pages {
                    options: cic_options(a.id, n),
                    ..Pages::default()
                },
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
    web: Arc<Mutex<WebHub>>,
    place: Place,
    pages: Pages,
    hand: Option<Hand>,
}

impl ByAccess {
    fn hand(&mut self) -> Result<&mut Hand> {
        self.hand.as_mut().context("the page was not opened")
    }

    /// Has the Connector load its page again.
    fn reload(&self) -> impl Fn() {
        let (web, page) = (self.web.clone(), self.pages.options.clone());
        move || {
            push(&web, json!({"type": "move_reload", "page": page}));
        }
    }
}

impl Options for ByAccess {
    fn page(&self) -> String {
        self.pages.options.clone()
    }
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
        let reload = self.reload();
        self.hand()?.look(email, reload)
    }
    fn resign(
        &mut self,
        email: &str,
        person: bool,
        may: &dyn Fn() -> bool,
        word: &dyn Fn() -> Word,
        stage: &mut dyn FnMut(&str),
    ) -> Result<How> {
        let pace = Pace { person, ..PACE };
        let (place, page) = (self.place.clone(), self.pages.options.clone());
        let (again, reload) = (|| place.show(&page).is_ok(), self.reload());
        self.hand()?
            .resign(email, &pace, may, word, again, reload, stage)
    }
    fn place(&self) -> Option<String> {
        Some(self.place.name())
    }
}

#[cfg(test)]
#[path = "moves_tests.rs"]
mod tests;
