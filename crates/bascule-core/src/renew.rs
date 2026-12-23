//! Renewing a Claude Code sign-in. It lasts about 30 days, and Anthropic gives a new one only to
//! somebody who signed in to claude.ai recently enough (docs/internals.md): about once a month the
//! user signs each account in to claude.ai, and Claude Bascule does everything else.
//!
//! - By itself (`by_itself`), without a word: right after the user signed an account in to claude.ai
//!   in their browser, for whatever reason; once more later on, quietly; and once when the sign-in is
//!   about to end or ended.
//! - With them (`sitting`): when it ends and only they can help, they are asked once (`asks`). One
//!   click opens one window, where they sign in to claude.ai for each account that ends within
//!   `SITTING_MS`, one after the other (`daemon/sitting.rs`). All of them then end the same day.
//!
//! Either way (`start`):
//! 1. claude.ai in the browser is put on the account's saved session (`web-session.json` in its vault
//!    entry; a session never leaves the browser that signed in);
//! 2. `claude auth login --email <email>` runs in a folder of its own (`login.rs`), with its sign-in
//!    page handed over instead of opened (`login::Handover`);
//! 3. the page is opened in the browser and its consent is approved, only when it names the account,
//!    by the Connector itself, through Chrome's DevTools or the system's accessibility (`Way`);
//! 4. the new sign-in takes the account's place once it has worked (`login::settle`, run by the daemon
//!    on `renew.done`), and claude.ai goes back to what it was once every renewal is done.
//!
//! The decisions are functions of what is known, tested on every system; the daemon applies them.

use crate::cic::{Cause, Pending};
use crate::config::Account;
use crate::paths::Paths;
use crate::sync::Mutex;
use crate::web::{SignIn, WebHub};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MIN: i64 = 60_000;
const HOUR: i64 = 60 * MIN;
const DAY: i64 = 24 * HOUR;

/// A number of days from the settings, whatever was written there.
fn days_ms(days: u64) -> i64 {
    days.min(365) as i64 * DAY
}

/// A sitting takes the accounts whose sign-in ends within this time.
pub const SITTING_MS: i64 = 10 * DAY;
/// Tries that failed in a row before the user is asked instead.
const KEEPS_FAILING: u32 = 3;
/// In the error of a try that had no network: it counts for nothing.
pub const OFFLINE: &str = "no network";
/// In the error of a try Anthropic answered with claude.ai's sign-in page (`Cause::Reauth`).
pub const REAUTH: &str = "Anthropic asks to sign in to claude.ai again";
/// In the error of a renewal that ended in another organization of the same address.
pub use crate::vault::OTHER_ORG;

// ---- what is kept -----------------------------------------------------------------------------

/// Where claude.ai goes back once the renewals are done: the account it was on when the first one
/// started, or the one a switch made active since (claude.ai following it). None: signed out, or on
/// an account outside the list; the Connector then puts back what it kept.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Back {
    pub account: Option<String>,
    /// The browser it is about (`WebHub::client`).
    pub client: Option<String>,
    /// Another one than the user's pages were loaded with: a switch changed it. They are loaded again.
    pub moved: bool,
}

/// A renewal that worked: when, and when the sign-in it gave ends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Done {
    pub at_ms: i64,
    pub ends_ms: Option<i64>,
}

/// How old a claude.ai sign-in may be for Claude Code to be let in, as this computer learned it from
/// its tries: Anthropic does not say.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Recent {
    /// The age of the oldest one accepted.
    pub accepted_ms: i64,
    /// The age of the youngest one Anthropic wanted made again (0: none yet).
    pub refused_ms: i64,
}

/// Four accounts of four were refused with sign-ins of 27 days and more (22 December 2026).
const TOO_OLD_MS: i64 = 27 * DAY;

impl Recent {
    /// A try with a sign-in of this age was accepted, or not. What contradicts it is forgotten: the
    /// rule changed.
    pub fn learn(&mut self, age_ms: i64, accepted: bool) {
        let age = age_ms.max(0);
        if accepted {
            self.accepted_ms = self.accepted_ms.max(age);
            if self.refused_ms <= age {
                self.refused_ms = 0;
            }
        } else {
            if self.refused_ms == 0 || age < self.refused_ms {
                self.refused_ms = age;
            }
            if self.accepted_ms >= age {
                self.accepted_ms = 0;
            }
        }
    }

    /// The age from which a claude.ai sign-in is known to be refused: a try is not worth making.
    pub fn too_old_ms(&self) -> i64 {
        if self.refused_ms > 0 {
            self.refused_ms
        } else {
            TOO_OLD_MS.max(self.accepted_ms + 1)
        }
    }

    /// The age at which the one quiet try is made: halfway between what is known to work and what is
    /// known not to, a day at least. Accepted, it gives that many days more before the next sign-in.
    pub fn quiet_ms(&self) -> i64 {
        ((self.accepted_ms + self.too_old_ms()) / 2).max(DAY)
    }
}

/// What the renewals keep in the state folder, for a service that restarts meanwhile (each update
/// restarts it): no address, token or cookie.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Kept {
    pub back: Option<Back>,
    /// The same for the other browsers (`WebHub::owed`).
    pub owed: Vec<Back>,
    /// What the user was asked, by account (`Stage::key`): never twice.
    pub told: BTreeMap<String, Vec<String>>,
    pub done: BTreeMap<String, Done>,
    /// The accounts whose sign-in a `/login` of another one replaced, until they have one again.
    pub replaced: BTreeSet<String>,
    pub recent: Recent,
    /// The last question put to the user.
    pub asked: Option<Asked>,
}

/// A question put to the user: when, how close the nearest end was, and the accounts it named.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Asked {
    pub at_ms: i64,
    pub stage: Stage,
    pub accounts: Vec<String>,
}

impl Asked {
    /// Whether it already said what there is to say of `names` at `stage`: accounts signed in one
    /// after the other end one after the other, and each would put the same question again.
    pub fn covers(&self, names: &[String], stage: Stage, now_ms: i64) -> bool {
        self.stage >= stage
            && (0..20 * HOUR).contains(&(now_ms - self.at_ms))
            && names.iter().all(|n| self.accounts.contains(n))
    }
}

fn kept_file(paths: &Paths) -> std::path::PathBuf {
    paths.state.join("renewals.json")
}

impl Kept {
    pub fn load(paths: &Paths) -> Kept {
        crate::kept::read(paths, &kept_file(paths)).unwrap_or_default()
    }

    pub fn save(&self, paths: &Paths) -> Result<()> {
        crate::store::atomic_write(&kept_file(paths), &serde_json::to_value(self)?)
    }

    pub fn was_told(&self, account: &str, key: &str) -> bool {
        self.told
            .get(account)
            .is_some_and(|k| k.iter().any(|k| k == key))
    }

    pub fn tell(&mut self, account: &str, key: &str) {
        if self.was_told(account, key) {
            return;
        }
        let told = self.told.entry(account.to_string()).or_default();
        told.push(key.to_string());
        let extra = told.len().saturating_sub(20);
        told.drain(..extra);
    }
}

// ---- where an account stands --------------------------------------------------------------------

/// What is known of one account's sign-ins.
#[derive(Clone, Copy, Debug, Default)]
pub struct Standing<'a> {
    pub now_ms: i64,
    /// The setting `auto_renew`: off, nothing runs without the user's click.
    pub auto: bool,
    /// The setting `refresh_days_before`.
    pub days: u64,
    /// When the Claude Code sign-in ends, for a usable one.
    pub ends_ms: Option<i64>,
    /// Why it ended (`store::sign_in_ended`, or `REPLACED`).
    pub ended: Option<&'a str>,
    /// The claude.ai sign-in of the session saved for it; None without a usable session.
    pub web: Option<SignIn>,
    /// The last renewal that worked.
    pub done: Option<Done>,
    /// A new sign-in waits to be checked, or was just put in place.
    pub checking: bool,
    pub recent: Recent,
}

/// How close the end of a sign-in is: each asks the user once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// Within the days set.
    Soon,
    LastDay,
    Ended,
}

impl Stage {
    /// What makes a question about an account the same as one already asked: its stage, for this very
    /// sign-in.
    pub fn key(self, ends_ms: Option<i64>) -> String {
        format!("{self:?}@{}", ends_ms.unwrap_or(0))
    }
}

pub fn stage(s: &Standing) -> Option<Stage> {
    if s.checking {
        return None;
    }
    if s.ended.is_some() {
        return Some(Stage::Ended);
    }
    let left = s.ends_ms? - s.now_ms;
    // Not before half of what the last renewal gave is over: an organization may only allow sign-ins
    // shorter than the days set. It says nothing of another sign-in than the one it gave.
    let same = |d: &Done| {
        d.ends_ms
            .is_none_or(|e| (e - s.now_ms - left).abs() < 5 * MIN)
    };
    if let Some(d) = s.done.filter(same) {
        let half = d.ends_ms.map_or(DAY, |e| (e - d.at_ms).max(0) / 2);
        if (0..half).contains(&(s.now_ms - d.at_ms)) {
            return None;
        }
    }
    if left < DAY {
        Some(Stage::LastDay)
    } else if left < days_ms(s.days) {
        Some(Stage::Soon)
    } else {
        None
    }
}

/// Whether a sign-in that ended for `why` is renewed without a click: Claude Code's time limit, a
/// refresh token Anthropic no longer took, or a `/login` of another account in its place. Signing out
/// leaves no sign-in at all, and any other reason may be the user's doing.
fn ended_by_itself(why: &str) -> bool {
    matches!(why, "time_limit" | "no_refresh_token" | REPLACED)
}

/// Why a sign-in ended that a `/login` of another account replaced (`Kept::replaced`).
pub const REPLACED: &str = "replaced";

/// A renewal Claude Bascule starts by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Try {
    /// The user has just signed the account in to claude.ai, for whatever reason: 30 more days for
    /// nothing.
    Fresh,
    /// The one quiet try of a sign-in that is no longer fresh (`Recent::quiet_ms`).
    Quiet,
    /// It is about to end, or ended.
    Due,
}

/// What to try by itself for an account, from its state alone: a restart forgets nothing. Nothing once
/// Anthropic wanted a more recent claude.ai sign-in, until there is one.
pub fn by_itself(s: &Standing) -> Option<Try> {
    let web = s.web?;
    if !s.auto || s.checking || web.old_ms.is_some() {
        return None;
    }
    // Right after a renewal that « worked », an ended sign-in would come back at once for ever.
    let since = |ms: i64| {
        s.done
            .is_some_and(|d| (0..ms).contains(&(s.now_ms - d.at_ms)))
    };
    if since(HOUR) {
        return None;
    }
    // Known to be refused: nothing to gain, and claude.ai would change account for it.
    let age = web.at_ms.map(|at| s.now_ms - at);
    if age.is_some_and(|a| a >= s.recent.too_old_ms()) {
        return None;
    }
    let day_old = match s.ends_ms {
        Some(e) => e - s.now_ms < 29 * DAY,
        None => s.ended.is_some(),
    };
    if let (Some(at), Some(age), true) = (web.at_ms, age, day_old) {
        if s.done.is_none_or(|d| d.at_ms < at) {
            return Some(Try::Fresh);
        }
        if web.quiet_ms.is_none() && s.ends_ms.is_some() && age >= s.recent.quiet_ms() {
            return Some(Try::Quiet);
        }
    }
    match stage(s) {
        Some(Stage::Ended) => s.ended.is_some_and(ended_by_itself).then_some(Try::Due),
        Some(_) => Some(Try::Due),
        None => None,
    }
}

/// Whether the user is asked to sign the account in: its end is close, and nothing is about to renew
/// it. The claude.ai sign-in they have just made is (`ago`: how old it is), unless that keeps failing,
/// or did not get through within an hour: they closed the browser too soon, say.
pub fn asks(stage: Option<Stage>, own: Option<Try>, failures: u32, ago: Option<i64>) -> bool {
    let about_to =
        own == Some(Try::Fresh) && failures < KEEPS_FAILING && ago.is_some_and(|a| a.abs() < HOUR);
    stage.is_some() && !about_to
}

/// Whether the question may be put now. `here`: somebody is at the computer; the last ones do not wait
/// for them for ever, a notification stays in the desktop's list. `left`: ms before the end; `since`:
/// how long the question has waited.
pub fn may_ask(stage: Stage, here: bool, left: Option<i64>, since: i64) -> bool {
    here || match stage {
        Stage::Soon => false,
        Stage::LastDay => left.is_some_and(|l| l < 6 * HOUR),
        Stage::Ended => since > HOUR,
    }
}

// ---- how it runs ------------------------------------------------------------------------------

/// The ways to approve Claude Code's consent page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Way {
    /// The Connector opens the page in its own profile and presses it there: no accessibility, no
    /// window in view, no permission needed.
    Connector,
    /// Chrome's DevTools, through a connection Chrome already allowed (`cdp.rs`).
    DevTools,
    /// The system's accessibility, like a screen reader (`a11y.rs`).
    Access,
}

/// What can drive the browser right now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Means {
    /// The Connector is connected, and what it sees of claude.ai is known.
    pub extension: bool,
    /// It knows the sign-ins' commands (one from before does not).
    pub presses: bool,
    /// `a11y::state()` is "ready".
    pub access: bool,
    pub devtools: bool,
}

/// The ways to try, in order. The Connector's first: it needs nothing else. A page may only take
/// real presses: the others follow.
pub fn ways(m: Means) -> Vec<Way> {
    let mut out = Vec::new();
    if m.extension && m.presses {
        out.push(Way::Connector);
    }
    if m.devtools {
        out.push(Way::DevTools);
    }
    if m.extension && m.presses && m.access {
        out.push(Way::Access);
    }
    out
}

/// What the daemon knows when it decides for one account.
#[derive(Clone, Debug, Default)]
pub struct Situation<'a> {
    pub now_ms: i64,
    /// What there is to try (`by_itself`).
    pub own: Option<Try>,
    /// Something else drives the browser or signs in now: a renewal, a sitting, a Claude in Chrome
    /// move, a sign-in by hand.
    pub busy: bool,
    /// Nobody would notice claude.ai change account for a few seconds: nobody is at the computer, or
    /// it is on this account already.
    pub calm: bool,
    pub means: Means,
    pub pending: Option<&'a Pending>,
}

/// What to do now for one account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Nothing to try, or something else runs.
    Idle,
    /// Renew now, trying these ways in order.
    Start(Vec<Way>),
    /// Not now: "later" (the next try is scheduled), "browser" (nothing answers in the browser: it is
    /// closed), "calm" (somebody uses it).
    Hold(&'static str),
}

pub fn decide(s: &Situation) -> Decision {
    if s.own.is_none() || s.busy {
        return Decision::Idle;
    }
    if let Some(p) = s.pending {
        if p.next_ms.is_none_or(|t| s.now_ms < t) {
            return Decision::Hold("later");
        }
    }
    let ways = ways(s.means);
    if ways.is_empty() {
        return Decision::Hold("browser");
    }
    // Never taken away from the account somebody is using: right after they signed in, claude.ai is on
    // the very one.
    if !s.calm {
        return Decision::Hold("calm");
    }
    Decision::Start(ways)
}

/// The cause that decides once every way failed: claude.ai's sign-in when one of them met it. A
/// permission the last way lacks does not hold the others: they are tried again.
pub fn verdict(causes: &[Cause]) -> Cause {
    let first = |f: &dyn Fn(Cause) -> bool| causes.iter().copied().find(|c| f(*c));
    first(&Cause::is_sign_in)
        .or(first(&|c| !c.needs_user()))
        .or(causes.first().copied())
        .unwrap_or(Cause::Other)
}

// ---- whose turn it is ---------------------------------------------------------------------------

/// One account among the others.
#[derive(Clone, Debug)]
pub struct Turn<'a> {
    pub name: &'a str,
    /// Claude Code's account now.
    pub active: bool,
    /// When its sign-in ends; None once it ended, or without one.
    pub ends_ms: Option<i64>,
    /// It ended.
    pub ended: bool,
    /// The user keeps it out of the rotation: it is not asked for with the others.
    pub aside: bool,
    /// It could run now (`decide` is `Start`).
    pub ready: bool,
    pub failures: u32,
}

/// The renewal to run by itself now, if any. Resting accounts first, the active one last: a flaw shows
/// where less depends on it.
pub fn next<'a, 'b>(turns: &'b [Turn<'a>]) -> Option<&'b Turn<'a>> {
    turns
        .iter()
        .filter(|t| t.ready)
        .min_by_key(|t| (t.active, t.failures, t.ends_ms.unwrap_or(i64::MIN)))
}

/// The accounts of a sitting, in order: `first` (the card the user clicked), then those that ended or
/// end within `SITTING_MS` (or `days`, the setting, when it is longer), unless `only`; an account kept
/// out of the rotation only when its own card was clicked, or while it is the active one. The active
/// one goes last, or before the others when it has less than a day left: the user may stop at any time.
pub fn sitting(
    turns: &[Turn],
    first: Option<&str>,
    only: bool,
    days: u64,
    now_ms: i64,
) -> Vec<String> {
    let within = SITTING_MS.max(days_ms(days));
    let mut rest: Vec<&Turn> = turns
        .iter()
        .filter(|t| !only && Some(t.name) != first && (!t.aside || t.active))
        .filter(|t| t.ended || t.ends_ms.is_some_and(|e| e - now_ms < within))
        .collect();
    rest.sort_by_key(|t| {
        let left = t.ends_ms.map_or(i64::MIN, |e| e - now_ms);
        let rank = match (t.active, left < DAY) {
            (true, true) => 0,
            (false, _) => 1,
            (true, false) => 2,
        };
        (rank, left)
    });
    first
        .into_iter()
        .chain(rest.into_iter().map(|t| t.name))
        .map(str::to_string)
        .collect()
}

// ---- running one --------------------------------------------------------------------------------

/// A renewal running or just ended (kept a moment so the window shows the outcome).
#[derive(Clone, Debug, Serialize)]
pub struct Flow {
    pub id: i64,
    pub account: String,
    /// "working", "done", "failed".
    pub stage: String,
    /// With the user, in a sitting.
    pub sitting: bool,
    pub started_ms: i64,
    pub ended_ms: Option<i64>,
    pub error: Option<String>,
    /// The account Claude Code switched to during the renewal, when claude.ai follows it: the
    /// DevTools way, which puts claude.ai back itself, sends it there instead (`daemon::web_follow`).
    #[serde(skip)]
    pub follow: Option<String>,
}

pub fn running(f: &Flow) -> bool {
    f.stage == "working"
}

/// What the sitting's window says before claude.ai's page is there (`renew.js`).
#[derive(Clone, Debug, Default, Serialize)]
pub struct Show {
    /// The account's label, and its number among those of the sitting.
    pub label: String,
    pub n: usize,
    pub of: usize,
    /// The labels of the accounts signed in so far.
    pub done: Vec<String>,
    pub lang: String,
    /// Open the window: the first account does. Later on, a window that is gone was closed by the
    /// user, which ends the sitting.
    pub open: bool,
    pub bar: Option<Bar>,
}

/// The bar the Connector puts over claude.ai's sign-in page, in the sitting's window only.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Bar {
    /// Which account is asked for.
    pub who: String,
    /// What happens to their other pages.
    pub wait: String,
    /// Go on without this account; None when it is the only one.
    pub skip: Option<String>,
}

/// What a renewal is started with.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub ways: Vec<Way>,
    /// By itself, and why; None with the user (`show`).
    pub own: Option<Try>,
    pub show: Option<Show>,
    /// The organization to name in Claude Code's address, that of the account: a try ended in
    /// another one.
    pub org: Option<String>,
    /// The program that signs in (`claude`).
    pub program: crate::login::Program,
}

/// How an account's turn in a sitting ended, other than well: nothing went wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stop {
    /// The user closed the window.
    Closed,
    /// Nobody went on for a quarter of an hour.
    Late,
    /// They signed in to claude.ai with another account.
    Other,
    /// They want to go on without this account.
    Skipped,
}

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Stop::Closed => "the sign-in window was closed",
            Stop::Late => "nobody signed in",
            Stop::Other => "claude.ai was signed in to with another account",
            Stop::Skipped => "this account was skipped",
        })
    }
}

impl std::error::Error for Stop {}

/// Start renewing `account` in the background, trying the ways in turn. The outcome comes as a
/// `renew.done` or `renew.failed` note (with its cause), and what is tried again is updated at once.
pub fn start(
    web: &Arc<Mutex<WebHub>>,
    paths: &Paths,
    account: &Account,
    plan: Plan,
    now_ms: i64,
) -> Result<()> {
    let turn = {
        let mut hub = web.lock().unwrap();
        if hub.renew_flow.as_ref().is_some_and(running) {
            bail!("a sign-in is already being renewed");
        }
        if hub.cic_flow.as_ref().is_some_and(crate::web::moving) {
            bail!("Claude in Chrome is being moved");
        }
        // Held to the end: no sign-in by hand starts in the middle.
        let turn = hub.signing.take(&account.name)?;
        // Where claude.ai goes back: what the first renewal found in this browser. DevTools puts it
        // back itself.
        let here = |b: &Back| b.client.is_none() || b.client == hub.client;
        if !hub.renew_back.as_ref().is_some_and(here)
            && plan.ways.iter().any(|w| *w != Way::DevTools)
        {
            hub.renew_back = Some(Back {
                account: hub.account.clone(),
                client: hub.client.clone(),
                moved: false,
            });
        }
        hub.renew_flow = Some(Flow {
            id: now_ms,
            account: account.name.clone(),
            stage: "working".into(),
            sitting: plan.show.is_some(),
            started_ms: now_ms,
            ended_ms: None,
            error: None,
            follow: None,
        });
        turn
    };
    let (web, paths, account) = (web.clone(), paths.clone(), account.clone());
    let ends = Ends {
        web: web.clone(),
        account: account.name.clone(),
        plan: plan.clone(),
        started_ms: now_ms,
    };
    crate::alive::spawn("renewal", move || {
        let ends = ends;
        let mut errors = Vec::new();
        let mut causes = Vec::new();
        let mut done = None;
        let mut stop = None;
        for way in &plan.ways {
            let job = Job {
                web: &web,
                paths: &paths,
                account: &account,
                plan: &plan,
            };
            // A panic in a way must not leave the renewal « running ».
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match way {
                Way::Connector => job.connector(),
                Way::DevTools => job.devtools(),
                Way::Access => job.access(),
            }))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("an internal error")));
            match r {
                Ok(()) => {
                    done = Some(*way);
                    break;
                }
                Err(e) => {
                    stop = e.downcast_ref::<Stop>().copied();
                    let e = format!("{e:#}");
                    let cause = crate::cic::cause(&e);
                    causes.push(cause);
                    errors.push(match way {
                        Way::Connector => format!("Connector: {e}"),
                        Way::DevTools => format!("DevTools: {e}"),
                        Way::Access => format!("accessibility: {e}"),
                    });
                    // The other ways would meet the same.
                    if stop.is_some()
                        || cause.is_sign_in()
                        || e.contains(OFFLINE)
                        || e.contains(OTHER_ORG)
                    {
                        break;
                    }
                }
            }
        }
        if done.is_none() {
            // Whatever was left there halfway is no sign-in of theirs.
            crate::login::forget(&paths.signin_slot(&account.name));
        }
        drop(turn);
        let error = done.is_none().then(|| errors.join("; "));
        let cause = done.is_none().then(|| verdict(&causes));
        end(&ends, done, error, cause, stop);
    })?;
    Ok(())
}

/// A renewal's thread: whatever stops it, the renewal ends with it, and is tried again later like
/// any other that failed.
struct Ends {
    web: Arc<Mutex<WebHub>>,
    account: String,
    plan: Plan,
    started_ms: i64,
}

impl Drop for Ends {
    fn drop(&mut self) {
        let left = {
            let hub = self.web.lock().unwrap();
            hub.renew_flow
                .as_ref()
                .is_some_and(|f| f.id == self.started_ms && running(f))
        };
        if left {
            let error = "the renewal stopped on an error of its own (service.panic in the journal)";
            end(self, None, Some(error.into()), Some(Cause::Other), None);
        }
    }
}

/// A renewal ended: what is tried again is updated at once (the daemon must not start the same renewal
/// before it reads the note), and a note tells the daemon.
fn end(
    of: &Ends,
    way: Option<Way>,
    error: Option<String>,
    cause: Option<Cause>,
    stop: Option<Stop>,
) {
    let (name, plan) = (of.account.as_str(), &of.plan);
    let now = crate::observe::now_ms();
    let mut hub = of.web.lock().unwrap();
    if let Some(f) = hub.renew_flow.as_mut().filter(|f| f.account == name) {
        f.stage = if error.is_none() { "done" } else { "failed" }.into();
        f.error = error.clone();
        f.ended_ms = Some(now);
    }
    match cause {
        None => {
            hub.renew_pending.remove(name);
        }
        // In a sitting the user is there: nothing is scheduled.
        Some(_) if plan.show.is_some() => {}
        Some(c) => {
            let p = hub
                .renew_pending
                .entry(name.to_string())
                .or_insert_with(|| Pending::new(name, now));
            fail(p, c, error.as_deref().unwrap_or(""), now);
        }
    }
    hub.notes.push_back((
        if cause.is_none() {
            "renew.done"
        } else {
            "renew.failed"
        }
        .into(),
        json!({"account": name, "way": way, "why": plan.own, "sitting": plan.show.is_some(),
            "error": error, "cause": cause, "stop": stop, "started_ms": of.started_ms}),
    ));
}

/// Record a failed try on what is tried again.
pub fn fail(p: &mut Pending, cause: Cause, error: &str, now_ms: i64) {
    if error.contains(OFFLINE) {
        // Nothing was tried: soon again, whatever happened before.
        p.cause = Some(Cause::Slow);
        p.error = Some(error.to_string());
        p.next_ms = Some(now_ms + 5 * MIN);
        return;
    }
    p.failed(cause, error, now_ms);
}

/// One try of a renewal through one way.
struct Job<'a> {
    web: &'a Arc<Mutex<WebHub>>,
    paths: &'a Paths,
    account: &'a Account,
    plan: &'a Plan,
}

/// A `claude auth login` whose sign-in page was handed over.
struct Run {
    login: crate::login::Login,
    url: String,
    /// What it printed (never an address: Claude Code prints its sign-in page's).
    said: Vec<String>,
}

impl Run {
    fn listen(&mut self) {
        while let Ok(l) = self.login.lines.try_recv() {
            let l = l.trim().to_string();
            if !l.is_empty() && !l.contains("://") {
                self.said.push(l.chars().take(160).collect());
            }
        }
    }

    fn last(&self) -> String {
        self.said.last().cloned().unwrap_or_default()
    }

    /// Whether Claude Code ended, and how: Ok(true) once it signed in.
    fn ended(&mut self) -> Result<bool> {
        self.listen();
        match self.login.child.try_wait()? {
            None => Ok(false),
            Some(s) if s.success() => Ok(true),
            Some(_) => bail!(
                "claude auth login did not finish the sign-in ({})",
                self.last()
            ),
        }
    }
}

/// Claude Code's sign-in address with the account's organization named, as Claude Code writes it
/// itself when its settings force one (`forceLoginOrgUUID`, 2.1.352).
fn with_org(url: &str, org: &str) -> String {
    let plain = org.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    if org.is_empty() || !plain || url.contains("orgUUID=") {
        return url.to_string();
    }
    format!("{url}&orgUUID={org}")
}

/// How long the Connector may take to answer about a consent page: by itself, and with the user, who
/// signs in there (it gives up by itself after a quarter of an hour without a step).
const ALONE: Duration = Duration::from_secs(100);
const TOGETHER: Duration = Duration::from_secs(35 * 60);

impl Job<'_> {
    /// Start `claude auth login` with its page handed over (`login::Handover`): the address it
    /// gives, within 45 s (a busy machine starts it slowly).
    fn begin(&self) -> Result<Run> {
        let program = std::env::current_exe().context("Claude Bascule's own program")?;
        crate::store::private_dir(&self.paths.state)?;
        let file = self
            .paths
            .state
            .join(format!("login-url-{}", self.account.name));
        let handover = crate::login::Handover {
            program,
            file: file.clone(),
        };
        let mut run = Run {
            login: crate::login::Login::start(
                self.paths,
                self.account,
                Some(&handover),
                None,
                &self.plan.program,
            )?,
            url: String::new(),
            said: vec![],
        };
        let start = Instant::now();
        loop {
            run.listen();
            if let Ok(url) = std::fs::read_to_string(&file) {
                let _ = std::fs::remove_file(&file);
                let url = url.trim().to_string();
                if !url.contains("/oauth/authorize") || !url.contains(crate::cdp::CC_CLIENT) {
                    bail!("Claude Code handed over an unexpected sign-in address");
                }
                run.url = match &self.plan.org {
                    Some(org) => with_org(&url, org),
                    None => url,
                };
                return Ok(run);
            }
            if let Ok(Some(_)) = run.login.child.try_wait() {
                bail!(
                    "claude auth login stopped before its sign-in page ({})",
                    run.last()
                );
            }
            if start.elapsed() > Duration::from_secs(45) {
                bail!("Claude Code did not hand over its sign-in page (timed out)");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// After the consent: Claude Code finishes the sign-in by itself (its own address got the
    /// answer); its new sign-in is checked.
    fn finish(&self, mut run: Run) -> Result<()> {
        let start = Instant::now();
        while !run.ended()? {
            if start.elapsed() > Duration::from_secs(60) {
                bail!("claude auth login did not finish the sign-in (timed out)");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        crate::login::verify(self.paths, self.account)
    }

    /// Put claude.ai in the browser on the account, through the Connector. In a sitting its window
    /// opens first, and an account without a session claude.ai takes is signed in there.
    fn put(&self) -> Result<()> {
        let (name, show) = (&self.account.name, &self.plan.show);
        let client = self.web.lock().unwrap().client.clone();
        let session = crate::web::load_for(self.paths, name, client.as_deref());
        if session.is_none() && show.is_none() {
            bail!("no claude.ai session saved for {name}: sign it in in the browser once");
        }
        let cookies = session.map(|s| s.cookies).unwrap_or_default();
        let r = crate::web::ask(
            self.web,
            json!({"type": "renew_put", "to": name, "email": self.account.email,
                "cookies": cookies, "show": show}),
            Duration::from_secs(75),
        )
        .map_err(|e| self.gone(e))?;
        if r["ok"] == true {
            return Ok(());
        }
        if r["closed"] == true {
            return Err(Stop::Closed.into());
        }
        if r["refused"] == true {
            bail!(
                "claude.ai did not accept it: {}'s saved session has expired",
                self.account.email
            );
        }
        if r["offline"] == true {
            bail!("{OFFLINE}: claude.ai did not answer");
        }
        bail!(
            "claude.ai was not put on {name} ({})",
            r["error"].as_str().unwrap_or("?")
        )
    }

    /// The browser closed in the middle of a sitting: the user closed it.
    fn gone(&self, e: anyhow::Error) -> anyhow::Error {
        if self.plan.show.is_some() && format!("{e:#}").contains("the browser closed") {
            return Stop::Closed.into();
        }
        e
    }

    /// The Connector does it all in its own profile: claude.ai on the account, Claude Code's page
    /// opened (behind the user's by itself, in the sitting's window with them) and approved.
    fn connector(&self) -> Result<()> {
        let together = self.plan.show.is_some();
        let mut run = if together {
            // The user is waiting: Claude Code starts while the browser gets ready.
            let (put, run) = std::thread::scope(|s| {
                let run = s.spawn(|| self.begin());
                (self.put(), run.join())
            });
            put?;
            run.unwrap_or_else(|_| Err(anyhow::anyhow!("an internal error")))?
        } else {
            self.put()?;
            self.begin()?
        };
        let asked = crate::web::push(
            self.web,
            json!({"type": "renew_consent", "url": run.url, "to": self.account.name,
                "email": self.account.email, "labels": crate::cdp::APPROVE,
                "sitting": together, "press": true}),
        );
        let start = Instant::now();
        let r = loop {
            // Claude Code signed in: done, whatever the page shows.
            if run.ended()? {
                return self.finish(run);
            }
            if let Some(r) = crate::web::take_answer(self.web, asked).map_err(|e| self.gone(e))? {
                break r;
            }
            if start.elapsed() > if together { TOGETHER } else { ALONE } {
                if together {
                    return Err(Stop::Late.into());
                }
                bail!("the Connector did not answer in time");
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        if r["ok"] == true {
            return self.finish(run);
        }
        // The page went on by itself while the answer came.
        std::thread::sleep(Duration::from_millis(500));
        if run.ended()? {
            return self.finish(run);
        }
        for (what, stop) in [
            ("closed", Stop::Closed),
            ("late", Stop::Late),
            ("other", Stop::Other),
            ("skipped", Stop::Skipped),
        ] {
            if together && r[what] == true {
                return Err(stop.into());
            }
        }
        // claude.ai took the saved session a moment ago: it still works there.
        if r["again"] == true {
            bail!("{REAUTH}");
        }
        bail!(
            "{} ({})",
            r["error"].as_str().unwrap_or("?"),
            r["page"].as_str().unwrap_or("")
        )
    }

    /// Through Chrome's DevTools, on a connection Chrome already allowed (never a new one): the
    /// account's session is set and put back by the protocol itself.
    fn devtools(&self) -> Result<()> {
        let (web, paths, name) = (self.web, self.paths, &self.account.name);
        let handle = web.lock().unwrap().cdp.clone();
        let mut guard = handle.lock().unwrap();
        if !guard.as_mut().is_some_and(|c| c.alive()) {
            *guard = crate::cdp::Cdp::existing(paths);
        }
        let r = (|| -> Result<()> {
            let cdp = guard.as_mut().context("not connected to Chrome")?;
            // The browser's current session is kept for its account first.
            if let Ok(Some(current)) = crate::web::cdp_capture(cdp, paths, crate::observe::now_ms())
            {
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
                let run = self.begin()?;
                cdp.authorize_claude_code_at(
                    &crate::a11y::Pages::default(),
                    &run.url,
                    &self.account.email,
                )?;
                self.finish(run)
            })();
            // claude.ai back as it was, or to the account a switch made active meanwhile.
            let follow = web
                .lock()
                .unwrap()
                .renew_flow
                .as_ref()
                .and_then(|f| f.follow.clone())
                .filter(|f| f != name);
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

    /// Through the system's accessibility: the Connector puts claude.ai on the account and opens
    /// Claude Code's page in view, and the helper presses its Authorize.
    fn access(&self) -> Result<()> {
        self.put()?;
        let run = self.begin()?;
        let r = crate::web::ask(
            self.web,
            json!({"type": "renew_consent", "url": run.url, "email": self.account.email,
                "press": false}),
            Duration::from_secs(30),
        )?;
        if r["ok"] != true {
            bail!(
                "Claude Code's sign-in page did not open ({})",
                r["error"].as_str().unwrap_or("?")
            );
        }
        let browser = crate::platform::chosen_browser(self.paths);
        crate::a11y::authorize_code(
            &self.account.email,
            &run.url,
            browser.map(|b| b.exe).as_deref(),
        )?;
        self.finish(run)
    }
}

/// The Connector's word for the commands below (`web.hello`'s `can`).
pub const SIGN_IN: &str = "sign_in";

/// The organization an `oauthAccount` object names.
pub fn organization(account: &Value) -> Option<String> {
    account
        .get("organizationUuid")
        .and_then(Value::as_str)
        .filter(|o| !o.is_empty())
        .map(str::to_string)
}

/// claude.ai on its way back to what it was: what the Connector was asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Restoring {
    /// The command's id, and when it was sent.
    pub id: i64,
    pub since_ms: i64,
    pub back: Option<Back>,
}

/// The renewals are done, for now: claude.ai goes back to what it was (`renew_back`, forgotten once
/// the Connector says it did), and the pages opened for them close, the sitting's window included
/// (after it said who is signed in: `done`, their labels).
pub fn finish_batch(hub: &mut WebHub, paths: &Paths, done: Option<&Show>, now_ms: i64) {
    let back = hub.renew_back.clone();
    let account = back.as_ref().and_then(|b| b.account.clone());
    let cookies = account
        .as_deref()
        .and_then(|a| crate::web::load_for(paths, a, hub.client.as_deref()))
        .map(|s| s.cookies);
    // Without a saved session for it, the Connector puts back what it kept.
    let to = cookies.as_ref().and(account);
    let reload = to.is_some() && back.as_ref().is_some_and(|b| b.moved);
    let id = hub.push(json!({"type": "renew_end", "to": to, "cookies": cookies,
        "reload": reload, "show": done}));
    hub.restoring = Some(Restoring {
        id,
        since_ms: now_ms,
        back,
    });
    hub.restores += 1;
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000_000;

    // ---- where an account stands ----

    /// Signed in to both 20 days ago.
    fn standing<'a>() -> Standing<'a> {
        Standing {
            now_ms: NOW,
            auto: true,
            days: 3,
            ends_ms: Some(NOW + 10 * DAY),
            web: Some(web(20)),
            done: Some(Done {
                at_ms: NOW - 20 * DAY + MIN,
                ends_ms: Some(NOW + 10 * DAY),
            }),
            ..Standing::default()
        }
    }

    fn web(days: i64) -> SignIn {
        SignIn {
            at_ms: Some(NOW - days * DAY),
            ..SignIn::default()
        }
    }

    #[test]
    fn a_fresh_claude_ai_sign_in_renews_at_once_whatever_it_was_for() {
        let fresh = Standing {
            web: Some(web(0)),
            ..standing()
        };
        assert_eq!(by_itself(&fresh), Some(Try::Fresh));
        // An account that ended, for whatever reason: they have just signed in with it.
        for ended in ["time_limit", "revoked"] {
            let s = Standing {
                ends_ms: None,
                ended: Some(ended),
                ..fresh
            };
            assert_eq!(by_itself(&s), Some(Try::Fresh), "{ended}");
        }
        // Less than a day old: nothing to gain. More: 30 days again.
        let young = |ms: i64| Standing {
            ends_ms: Some(NOW + 30 * DAY - ms),
            done: None,
            ..fresh
        };
        assert_eq!(by_itself(&young(23 * HOUR)), None);
        assert_eq!(by_itself(&young(25 * HOUR)), Some(Try::Fresh));
        // Used already.
        let used = Standing {
            done: Some(Done {
                at_ms: NOW + MIN,
                ends_ms: Some(NOW + 30 * DAY),
            }),
            now_ms: NOW + 2 * DAY,
            ends_ms: Some(NOW + 28 * DAY),
            ..fresh
        };
        assert_eq!(by_itself(&used), None);
        // The setting is off, a new sign-in is on its way, or there is no session to use.
        for s in [
            Standing {
                auto: false,
                ..fresh
            },
            Standing {
                checking: true,
                ..fresh
            },
            Standing { web: None, ..fresh },
        ] {
            assert_eq!(by_itself(&s), None);
        }
        // Signed out by the user, or never signed in: their click.
        let none = Standing {
            ends_ms: None,
            ..fresh
        };
        assert_eq!(by_itself(&none), None);
    }

    #[test]
    fn one_quiet_try_for_each_claude_ai_sign_in() {
        // Halfway between now and 27 days, the only age known not to work.
        let s = Standing {
            web: Some(web(13)),
            done: Some(Done {
                at_ms: NOW - 13 * DAY + MIN,
                ends_ms: Some(NOW + 17 * DAY),
            }),
            ends_ms: Some(NOW + 17 * DAY),
            ..standing()
        };
        assert_eq!(by_itself(&s), None);
        let later = Standing {
            web: Some(web(14)),
            ..s
        };
        assert_eq!(by_itself(&later), Some(Try::Quiet));
        let tried = Standing {
            web: Some(SignIn {
                quiet_ms: Some(NOW),
                ..web(14)
            }),
            ..later
        };
        assert_eq!(by_itself(&tried), None);
        // An age known to be refused, or a rule so strict that a day is too old: nothing to try.
        for refused_ms in [14 * DAY, 20 * HOUR] {
            let recent = Recent {
                refused_ms,
                ..Recent::default()
            };
            let web = Some(web(15));
            let s = Standing {
                recent,
                web,
                ..later
            };
            assert_eq!(by_itself(&s), None, "{refused_ms}");
        }
        // When the sign-in was made is not known: nothing to learn from it.
        let unknown = Standing {
            web: Some(SignIn::default()),
            ..later
        };
        assert_eq!(by_itself(&unknown), None);
    }

    #[test]
    fn what_anthropic_wants_made_again_is_not_tried_again() {
        for ends_ms in [Some(NOW + 17 * DAY), Some(NOW + DAY), None] {
            let s = Standing {
                ends_ms,
                ended: ends_ms.is_none().then_some("time_limit"),
                web: Some(SignIn {
                    old_ms: Some(NOW - 5 * DAY),
                    ..web(27)
                }),
                ..standing()
            };
            assert_eq!(by_itself(&s), None);
            // The next sign-in is a new one (`web::keep`): at once.
            let signed_in = Standing {
                web: Some(web(0)),
                ..s
            };
            assert_eq!(by_itself(&signed_in), Some(Try::Fresh));
        }
    }

    #[test]
    fn a_sign_in_about_to_end_is_tried_once_by_itself() {
        let s = Standing {
            web: Some(SignIn {
                quiet_ms: Some(NOW - DAY),
                ..web(20)
            }),
            ends_ms: Some(NOW + 2 * DAY),
            done: None,
            ..standing()
        };
        // Its claude.ai sign-in was never used by this version.
        assert_eq!(by_itself(&s), Some(Try::Fresh));
        let s = Standing {
            done: Some(Done {
                at_ms: NOW - 20 * DAY + MIN,
                ends_ms: Some(NOW + 2 * DAY),
            }),
            ..s
        };
        assert_eq!(by_itself(&s), Some(Try::Due));
        // As old as those Anthropic refused: only the user can help. One nobody dated is tried once.
        let old = Standing {
            web: Some(web(27)),
            ..s
        };
        assert_eq!(by_itself(&old), None);
        let undated = Standing {
            web: Some(SignIn::default()),
            ..s
        };
        assert_eq!(by_itself(&undated), Some(Try::Due));
        let ended = |why| Standing {
            ends_ms: None,
            ended: Some(why),
            ..s
        };
        assert_eq!(by_itself(&ended("time_limit")), Some(Try::Due));
        assert_eq!(by_itself(&ended("no_refresh_token")), Some(Try::Due));
        assert_eq!(by_itself(&ended(REPLACED)), Some(Try::Due));
        assert_eq!(by_itself(&ended("revoked")), None, "maybe the user's doing");
        // It « worked » a moment ago and ended all the same: not in a loop.
        let again = Standing {
            done: Some(Done {
                at_ms: NOW - 10 * MIN,
                ends_ms: None,
            }),
            ..ended("time_limit")
        };
        assert_eq!(by_itself(&again), None);
    }

    #[test]
    fn a_sign_in_has_three_moments_to_ask() {
        let at = |left: i64| {
            stage(&Standing {
                ends_ms: Some(NOW + left),
                ..standing()
            })
        };
        assert_eq!(at(3 * DAY), None);
        assert_eq!(at(3 * DAY - 1), Some(Stage::Soon));
        assert_eq!(at(DAY), Some(Stage::Soon));
        assert_eq!(at(DAY - 1), Some(Stage::LastDay));
        let ended = Standing {
            ends_ms: None,
            ended: Some("time_limit"),
            ..standing()
        };
        assert_eq!(stage(&ended), Some(Stage::Ended));
        assert!(Stage::Soon < Stage::LastDay && Stage::LastDay < Stage::Ended);
        // Being checked, or signed out by the user: nothing to ask.
        assert_eq!(
            stage(&Standing {
                checking: true,
                ..ended
            }),
            None
        );
        assert_eq!(
            stage(&Standing {
                ends_ms: None,
                ..standing()
            }),
            None
        );
        // An organization that allows sign-ins of a day: once half of it is over.
        let short = |now_ms| {
            stage(&Standing {
                now_ms,
                ends_ms: Some(NOW + DAY),
                done: Some(Done {
                    at_ms: NOW,
                    ends_ms: Some(NOW + DAY),
                }),
                ..standing()
            })
        };
        assert_eq!(short(NOW + 11 * HOUR), None);
        assert_eq!(short(NOW + 13 * HOUR), Some(Stage::LastDay));
        // The sign-in a renewal gave was lost since: what is there now ends when it says.
        let another = Standing {
            ends_ms: Some(NOW + 2 * DAY),
            done: Some(Done {
                at_ms: NOW - HOUR,
                ends_ms: Some(NOW + 30 * DAY),
            }),
            ..standing()
        };
        assert_eq!(stage(&another), Some(Stage::Soon));
        // The same sign-in is asked for once at each; the next one again.
        assert_eq!(Stage::Soon.key(Some(5)), Stage::Soon.key(Some(5)));
        assert_ne!(Stage::Soon.key(Some(5)), Stage::LastDay.key(Some(5)));
        assert_ne!(Stage::Soon.key(Some(5)), Stage::Soon.key(Some(6)));
    }

    #[test]
    fn the_user_is_asked_when_there_and_not_what_is_about_to_be_done() {
        let soon = Some(Stage::Soon);
        let just = Some(MIN);
        assert!(asks(soon, None, 0, just));
        assert!(asks(soon, Some(Try::Due), 0, just));
        assert!(!asks(None, None, 0, just));
        // They have just signed in: it is being renewed, unless that keeps failing.
        assert!(!asks(soon, Some(Try::Fresh), 2, just));
        assert!(asks(soon, Some(Try::Fresh), 3, just));
        // Or did not get through: they closed the browser too soon, and it stays closed.
        assert!(asks(soon, Some(Try::Fresh), 0, Some(2 * HOUR)));
        // Somebody is there: now. Nobody: the last ones do not wait for ever.
        for st in [Stage::Soon, Stage::LastDay, Stage::Ended] {
            assert!(may_ask(st, true, Some(DAY), 0), "{st:?}");
            assert!(!may_ask(st, false, Some(20 * HOUR), 0), "{st:?}");
        }
        assert!(!may_ask(Stage::Soon, false, Some(2 * DAY), 9 * DAY));
        assert!(may_ask(Stage::LastDay, false, Some(5 * HOUR), 0));
        assert!(may_ask(Stage::Ended, false, None, 2 * HOUR));
    }

    #[test]
    fn how_old_a_sign_in_may_be_is_learned() {
        let mut r = Recent::default();
        assert_eq!(r.quiet_ms(), TOO_OLD_MS / 2);
        r.learn(20 * MIN, true);
        assert_eq!(r.quiet_ms() / DAY, 13);
        r.learn(13 * DAY, false);
        assert_eq!(r.quiet_ms() / DAY, 6);
        r.learn(6 * DAY, true);
        assert_eq!(r.quiet_ms() / HOUR, (6 + 13) * 12);
        r.learn(9 * DAY, false);
        r.learn(8 * DAY, false);
        assert_eq!((r.accepted_ms, r.refused_ms), (6 * DAY, 8 * DAY));
        // The rule changed: what it contradicts is forgotten.
        r.learn(26 * DAY, true);
        assert_eq!((r.accepted_ms, r.refused_ms), (26 * DAY, 0));
        r.learn(2 * DAY, false);
        assert_eq!((r.accepted_ms, r.refused_ms), (0, 2 * DAY));
        assert_eq!(r.quiet_ms(), DAY, "a day at least");
    }

    // ---- when it runs ----

    /// A panic in a renewal's thread: it failed, and the next one may start.
    #[test]
    fn a_renewal_that_stops_on_an_error_is_over() {
        let web: Arc<Mutex<WebHub>> = Default::default();
        web.lock().unwrap().renew_flow = Some(Flow {
            id: 7,
            account: "pro".into(),
            stage: "working".into(),
            sitting: false,
            started_ms: 7,
            ended_ms: None,
            error: None,
            follow: None,
        });
        let ends = Ends {
            web: web.clone(),
            account: "pro".into(),
            plan: Plan::default(),
            started_ms: 7,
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
        presses: true,
        access: true,
        devtools: false,
    };

    fn at(own: Try, pending: Option<&Pending>) -> Situation<'_> {
        Situation {
            now_ms: NOW,
            own: Some(own),
            means: READY,
            calm: true,
            pending,
            ..Situation::default()
        }
    }

    #[test]
    fn by_itself_it_runs_in_an_open_browser_at_a_quiet_moment() {
        let start = Decision::Start(vec![Way::Connector, Way::Access]);
        for own in [Try::Fresh, Try::Quiet, Try::Due] {
            assert_eq!(decide(&at(own, None)), start);
            // The browser is closed: it is not opened for that.
            let s = Situation {
                means: Means::default(),
                ..at(own, None)
            };
            assert_eq!(decide(&s), Decision::Hold("browser"));
            // Something else drives it.
            let s = Situation {
                busy: true,
                ..at(own, None)
            };
            assert_eq!(decide(&s), Decision::Idle);
            // Somebody uses claude.ai with another account: not under their hands, whatever it is.
            let s = Situation {
                calm: false,
                ..at(own, None)
            };
            assert_eq!(decide(&s), Decision::Hold("calm"));
        }
        assert_eq!(decide(&Situation::default()), Decision::Idle);
        let all = Means {
            devtools: true,
            ..READY
        };
        assert_eq!(
            ways(all),
            vec![Way::Connector, Way::DevTools, Way::Access],
            "the Connector needs nothing else"
        );
        // One from before does not know these commands.
        let old = Means {
            presses: false,
            ..READY
        };
        assert_eq!(ways(old), vec![]);
    }

    #[test]
    fn what_failed_is_tried_again_later_and_later() {
        let start = Decision::Start(vec![Way::Connector, Way::Access]);
        let mut p = Pending::new("b", NOW);
        fail(&mut p, Cause::Slow, "timed out", NOW);
        assert_eq!(decide(&at(Try::Fresh, Some(&p))), Decision::Hold("later"));
        let later = |now_ms, p: &Pending| {
            decide(&Situation {
                now_ms,
                ..at(Try::Fresh, Some(p))
            })
        };
        assert_eq!(later(NOW + crate::cic::retry_in(1), &p), start);
        // Only the user can help.
        fail(&mut p, Cause::SignIn, "saved session has expired", NOW);
        assert_eq!(later(NOW + 30 * DAY, &p), Decision::Hold("later"));
        // Without network nothing was tried.
        let mut p = Pending::new("b", NOW);
        for _ in 0..5 {
            let e = format!("Connector: {OFFLINE}: claude.ai did not answer");
            fail(&mut p, Cause::Other, &e, NOW);
        }
        assert_eq!((p.failures, p.next_ms), (0, Some(NOW + 5 * MIN)));
    }

    #[test]
    fn a_way_that_lacks_a_permission_does_not_hold_the_others() {
        use Cause::*;
        assert_eq!(verdict(&[Other, Permission]), Other);
        assert_eq!(verdict(&[Permission]), Permission);
        assert_eq!(verdict(&[Slow, Chrome]), Slow);
        assert_eq!(verdict(&[Other, SignIn]), SignIn);
        assert_eq!(verdict(&[Other, Reauth]), Reauth);
        assert_eq!(verdict(&[]), Other);
    }

    #[test]
    fn the_errors_of_a_renewal_have_their_cause() {
        for (e, c) in [
            (format!("Connector: {REAUTH}"), Cause::Reauth),
            (
                "claude.ai is signed out in this browser: b@x.io's saved session has expired".into(),
                Cause::SignIn,
            ),
            (
                "claude.ai did not accept it: b@x.io's saved session has expired".into(),
                Cause::SignIn,
            ),
            (
                "no claude.ai session saved for b: sign it in in the browser once".into(),
                Cause::SignIn,
            ),
            // None of these is the user's to solve.
            ("the Connector did not answer in time".into(), Cause::Slow),
            (
                "Claude Code did not hand over its sign-in page (timed out)".into(),
                Cause::Slow,
            ),
            (
                "not connected to Chrome: the browser closed".into(),
                Cause::Slow,
            ),
            (
                "claude.ai's page did not name its account (claude.ai/oauth/authorize [Authorize, Decline])".into(),
                Cause::Other,
            ),
            (
                "claude.ai's page names another account (claude.ai/oauth/authorize [Authorize])".into(),
                Cause::Other,
            ),
            (
                "Claude Code's sign-in page did not open (nothing)".into(),
                Cause::Other,
            ),
            (
                "claude auth login did not finish the sign-in (Couldn't log in: No authorization code received)".into(),
                Cause::Other,
            ),
            (OTHER_ORG.to_string(), Cause::Other),
            (Stop::Closed.to_string(), Cause::Other),
            (Stop::Late.to_string(), Cause::Other),
            (Stop::Other.to_string(), Cause::Other),
        ] {
            assert_eq!(crate::cic::cause(&e), c, "{e}");
        }
    }

    // ---- whose turn ----

    fn turn(name: &str, ends: Option<i64>) -> Turn<'_> {
        Turn {
            name,
            active: false,
            ends_ms: ends.map(|e| NOW + e),
            ended: ends.is_none(),
            aside: false,
            ready: true,
            failures: 0,
        }
    }

    fn active(ends: Option<i64>) -> Turn<'static> {
        Turn {
            active: true,
            ..turn("active", ends)
        }
    }

    #[test]
    fn by_itself_the_active_account_goes_last() {
        let mut all = vec![
            active(None),
            turn("later", Some(2 * DAY)),
            turn("ended", None),
            Turn {
                failures: 1,
                ..turn("failed", None)
            },
            Turn {
                ready: false,
                ..turn("held", None)
            },
        ];
        let mut order = vec![];
        while let Some(n) = next(&all).map(|t| t.name.to_string()) {
            all.retain(|t| t.name != n);
            order.push(n);
        }
        assert_eq!(order, ["ended", "later", "failed", "active"]);
    }

    #[test]
    fn a_sitting_takes_what_ends_within_ten_days() {
        let all = [
            active(Some(3 * DAY)),
            turn("far", Some(11 * DAY)),
            turn("near", Some(9 * DAY)),
            turn("ended", None),
            Turn {
                ended: false,
                ..turn("signed-out", None)
            },
            turn("soon", Some(DAY)),
        ];
        let sit = |first, only| sitting(&all, first, only, 3, NOW);
        assert_eq!(sit(None, false), ["ended", "soon", "near", "active"]);
        // The card they clicked first, whatever its state; alone for an account just added.
        assert_eq!(
            sit(Some("near"), false),
            ["near", "ended", "soon", "active"]
        );
        assert_eq!(sit(Some("far"), false)[0], "far");
        assert_eq!(sit(Some("signed-out"), true), ["signed-out"]);
        // The active account's last day: before the others, they may stop at any time.
        for ends in [Some(5 * HOUR), None] {
            let all = [turn("ended", None), active(ends)];
            assert_eq!(sitting(&all, None, false, 3, NOW), ["active", "ended"]);
        }
        // Kept out of the rotation: on its own card only, unless Claude Code is on it.
        let aside = |t| Turn { aside: true, ..t };
        let all = [
            aside(turn("aside", None)),
            aside(active(Some(2 * DAY))),
            turn("soon", Some(DAY)),
        ];
        assert_eq!(sitting(&all, None, false, 3, NOW), ["soon", "active"]);
        assert_eq!(sitting(&all, Some("aside"), false, 3, NOW)[0], "aside");
        let far = [turn("far", Some(20 * DAY))];
        assert!(sitting(&far, None, false, 3, NOW).is_empty());
        // Asked for earlier than that by the setting: it takes what it asks for.
        assert_eq!(sitting(&far, None, false, 21, NOW), ["far"]);
    }

    #[test]
    fn nothing_is_asked_twice_even_after_a_restart() {
        let mut k = Kept::default();
        let key = Stage::Soon.key(Some(NOW));
        assert!(!k.was_told("a", &key));
        k.tell("a", &key);
        k.tell("a", &key);
        assert!(k.was_told("a", &key) && !k.was_told("b", &key));
        let text = serde_json::to_string(&k).unwrap();
        let mut k: Kept = serde_json::from_str(&text).unwrap();
        assert!(k.was_told("a", &key));
        for i in 0..100 {
            k.tell("a", &Stage::Soon.key(Some(i)));
        }
        assert!(k.told["a"].len() <= 20, "never without end");
        // What another version kept beside is left out.
        let other = r#"{"open": {"at_ms": 5}, "openings": [1], "back": {"account": "a"}}"#;
        let k: Kept = serde_json::from_str(other).unwrap();
        assert_eq!(k.back.unwrap().account.as_deref(), Some("a"));
    }

    #[test]
    fn one_question_covers_the_accounts_it_named() {
        let names = |n: &[&str]| n.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let asked = Asked {
            at_ms: NOW,
            stage: Stage::LastDay,
            accounts: names(&["a", "b", "c"]),
        };
        // Signed in one after the other, they end one after the other.
        assert!(asked.covers(&names(&["b"]), Stage::LastDay, NOW + 40_000));
        assert!(asked.covers(&names(&["b", "c"]), Stage::Soon, NOW + 19 * HOUR));
        // Another account, a closer end, or another day: a new question.
        assert!(!asked.covers(&names(&["b", "d"]), Stage::LastDay, NOW));
        assert!(!asked.covers(&names(&["b"]), Stage::Ended, NOW));
        assert!(!asked.covers(&names(&["b"]), Stage::LastDay, NOW + 21 * HOUR));
    }

    #[test]
    fn the_organization_is_named_once_and_only_when_it_is_one() {
        let url = "https://claude.com/cai/oauth/authorize?code=true&client_id=c";
        let org = "0f8fad5b-d9cb-469f-a165-70867728950e";
        let named = with_org(url, org);
        assert_eq!(named, format!("{url}&orgUUID={org}"));
        assert_eq!(with_org(&named, org), named);
        assert_eq!(with_org(url, ""), url);
        assert_eq!(with_org(url, "x&state=y"), url);
        assert_eq!(
            organization(&json!({"organizationUuid": org})).as_deref(),
            Some(org)
        );
        assert_eq!(organization(&json!({"organizationUuid": ""})), None);
    }

    // ---- one run, with a stand-in for `claude auth login` ----

    #[cfg(unix)]
    struct Run {
        root: std::path::PathBuf,
        paths: Paths,
        account: Account,
        web: Arc<Mutex<WebHub>>,
    }

    #[cfg(unix)]
    impl Drop for Run {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// The account b, of the organization « max », with a claude.ai session saved.
    #[cfg(unix)]
    fn a_run(tag: &str) -> Run {
        let root = std::env::temp_dir().join(format!("bascule-renew-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut paths = Paths::from_env();
        paths.state = root.join("state");
        paths.vault = root.join("state/accounts");
        paths.files_only = true;
        paths.main = crate::store::Slot::config_dir(root.join("main")).files_only();
        let list: crate::config::AccountList =
            toml::from_str("[[account]]\nname=\"b\"\nemail=\"b@x.io\"\n").unwrap();
        let entry = paths.account_slot("b");
        crate::store::private_dir(&entry.dir).unwrap();
        let object =
            json!({"emailAddress": "b@x.io", "accountUuid": "ub", "organizationUuid": "max"});
        entry.set_account(Some(&object)).unwrap();
        let cookies = vec![json!({"name": "sessionKey", "value": "k", "session": true})];
        crate::web::keep(&paths, "b", "b@x.io".into(), cookies, None, true, 1).unwrap();
        let web = Arc::new(Mutex::new(WebHub::default()));
        web.lock().unwrap().seen(crate::observe::now_ms());
        Run {
            root,
            paths,
            account: list.accounts[0].clone(),
            web,
        }
    }

    #[cfg(unix)]
    impl Run {
        /// Claude Code, which hands `url` over and, once the page is approved, leaves a sign-in of the
        /// organization `org`.
        fn program(&self, url: &str, org: &str) -> crate::login::Program {
            use std::os::unix::fs::PermissionsExt;
            let at = |f: &str| self.root.join(f);
            let ends = crate::observe::now_ms() + 30 * DAY;
            let who = json!({"accountUuid": "ub", "organizationUuid": org});
            let mut block = json!({"accessToken": "A", "refreshToken": "R", "expiresAt": ends,
                "refreshTokenExpiresAt": ends});
            let mut object = json!({"emailAddress": "b@x.io"});
            for (k, v) in who.as_object().unwrap() {
                block[k] = v.clone();
                object[k] = v.clone();
            }
            std::fs::write(at("creds"), json!({"claudeAiOauth": block}).to_string()).unwrap();
            std::fs::write(at("conf"), json!({"oauthAccount": object}).to_string()).unwrap();
            let r = self.root.display();
            let script = format!(
                "#!/bin/sh\nt=\"${}\"\nprintf %s '{url}' > \"$t.new\" && mv \"$t.new\" \"$t\"\n\
                 while [ ! -e '{r}/approved' ]; do sleep 0.05; done\n\
                 cp '{r}/creds' \"$CLAUDE_CONFIG_DIR/.credentials.json\"\n\
                 cp '{r}/conf' \"$CLAUDE_CONFIG_DIR/.claude.json\"\n",
                crate::login::URL_TO
            );
            std::fs::write(at("claude"), script).unwrap();
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(at("claude"), mode).unwrap();
            crate::login::Program(Some(at("claude")))
        }

        /// Run it, the Connector doing what it is asked. The note it ends on, and the commands given.
        fn runs(&self, program: crate::login::Program) -> ((String, Value), Vec<String>) {
            let plan = Plan {
                ways: vec![Way::Connector, Way::Access],
                own: Some(Try::Fresh),
                program,
                ..Plan::default()
            };
            start(&self.web, &self.paths, &self.account, plan, NOW).unwrap();
            let mut given = vec![];
            for _ in 0..2_000 {
                std::thread::sleep(Duration::from_millis(10));
                let mut hub = self.web.lock().unwrap();
                hub.seen(crate::observe::now_ms());
                while let Some(c) = hub.queue.pop_front() {
                    let kind = c["type"].as_str().unwrap().to_string();
                    if kind == "renew_consent" {
                        assert_eq!(c["email"], "b@x.io");
                        std::fs::write(self.root.join("approved"), "").unwrap();
                    }
                    hub.answered(c["id"].as_i64().unwrap(), json!({"ok": true}));
                    given.push(kind);
                }
                if let Some(n) = hub.notes.pop_front() {
                    return (n, given);
                }
            }
            panic!("it never ended: {given:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_renewal_keeps_a_sign_in_of_this_account_only() {
        let url = format!(
            "https://claude.com/cai/oauth/authorize?code=true&client_id={}&state=s",
            crate::cdp::CC_CLIENT
        );
        let r = a_run("right");
        let ((kind, v), given) = r.runs(r.program(&url, "max"));
        assert_eq!(
            (kind.as_str(), &v["way"]),
            ("renew.done", &json!("connector"))
        );
        assert_eq!(given, ["renew_put", "renew_consent"]);
        assert_eq!(
            crate::login::which(&r.paths.signin_slot("b")),
            crate::store::fp("R")
        );
        // Another organization of the same person: not kept, and not made again another way.
        let r = a_run("team");
        let ((kind, v), given) = r.runs(r.program(&url, "team"));
        assert_eq!(kind, "renew.failed");
        assert!(v["error"].as_str().unwrap().contains(OTHER_ORG), "{v}");
        assert_eq!(given, ["renew_put", "renew_consent"]);
        assert!(!r.paths.signin_slot("b").dir.exists());
        // An address that is not Claude Code's is never opened.
        let r = a_run("address");
        let other = "https://claude.com/cai/oauth/authorize?client_id=another";
        let ((kind, v), given) = r.runs(r.program(other, "max"));
        assert_eq!(kind, "renew.failed");
        assert!(v["error"].as_str().unwrap().contains("unexpected"), "{v}");
        assert!(!given.contains(&"renew_consent".to_string()));
        assert!(!r.paths.signin_slot("b").dir.exists());
    }
}
