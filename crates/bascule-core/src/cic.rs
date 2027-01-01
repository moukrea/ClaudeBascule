//! Claude in Chrome and claude.ai follow Claude Code with nothing asked of the user. This module holds the
//! decisions and what is kept of them, apart from what acts, so that they are tested on every system: which
//! ways a move takes, what it waits for, what a failure means, when it is tried again, what the user is asked
//! (once). `web/moves.rs` runs a move; the daemon (`daemon/browser.rs`) applies these decisions.
//!
//! - A move begins once everything it needs is there. What is missing is not a failure: it waits for it, says
//!   so in the window (`Wait`), and runs when it comes (Chrome started again, claude.ai no longer in use, the
//!   user signed in to claude.ai).
//! - One that failed is tried again by itself, later and later (`retry_in`), and at once when something it
//!   may have missed comes back.
//! - Only what truly needs the user is asked, once: a claude.ai session, which is their password or code; on
//!   macOS, the Accessibility permission. The move then runs by itself.
//! - What is owed, what they chose and where everything is are written down (`Kept`): a service that restarts,
//!   as each update makes it do, goes on from there.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// What can drive the browser right now. A move needs both: the Connector for claude.ai, the system's
/// accessibility for Claude in Chrome's own page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Means {
    /// The Connector is connected and knows the commands of a move: it puts claude.ai on the account and
    /// presses the consent.
    pub extension: bool,
    /// The browser is reachable through the accessibility, and its windows are in view: the screen is not
    /// locked.
    pub access: bool,
}

/// How long after a session last used Claude in Chrome it still follows Claude Code by itself.
const USED_MS: i64 = 86_400_000;

/// What a move that has not begun waits for. Nothing was touched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Wait {
    /// No session needs it (`Kept::used`): moved, it may have to be signed out, which removes the shortcuts and
    /// scheduled tasks the person has in it.
    Unused,
    /// The Connector does not answer: the browser is closed.
    Browser,
    /// Chrome is not reachable through the accessibility before its next start.
    Chrome,
    /// macOS: the Accessibility permission.
    Permission,
    /// A claude.ai session of the account.
    SignIn,
    /// The person's answer to claude.ai's check that somebody is there.
    Check,
    /// Claude in Chrome is not in this browser.
    NotInstalled,
    /// The user is on claude.ai, or typing.
    InUse,
    /// claude.ai is on an account of theirs outside the list: it is left there.
    Theirs,
    /// The screen is locked: no window shows.
    Locked,
    /// Its options page cannot be read: the window is out of view.
    Hidden,
    /// claude.ai does not answer.
    Offline,
    /// The next try, after one that failed.
    Later,
    /// The person's word: it was signed out for nothing often enough.
    Tried,
}

impl Wait {
    /// As the window and the journal know it.
    pub fn word(self) -> &'static str {
        match self {
            Wait::Unused => "unused",
            Wait::Browser => "browser",
            Wait::Chrome => "chrome",
            Wait::Permission => "permission",
            Wait::SignIn => "sign_in",
            Wait::Check => "check",
            Wait::NotInstalled => "not_installed",
            Wait::InUse => "in_use",
            Wait::Theirs => "theirs",
            Wait::Locked => "locked",
            Wait::Hidden => "hidden",
            Wait::Offline => "offline",
            Wait::Later => "later",
            Wait::Tried => "tried",
        }
    }

    /// When to try again, unless something says before that it is there.
    fn again_ms(self) -> i64 {
        match self {
            Wait::InUse | Wait::Locked => 20_000,
            Wait::Offline => 120_000,
            Wait::Hidden => 600_000,
            _ => 60_000,
        }
    }
}

/// Why a move did not finish.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    /// Chrome cannot be reached through the accessibility: not on the desktop's accessibility bus
    /// (started without its accessibility, or the bus is gone), no window, its pages not exposed.
    Chrome,
    /// The accessibility or Chrome did not answer in time, or the connection to Chrome closed.
    Slow,
    /// claude.ai in the browser needs the user: its sign-in page showed, or the
    /// target's saved session is no longer accepted. Only their password or code helps.
    SignIn,
    /// The saved session works, but Anthropic wants a more recent sign-in before it lets Claude Code
    /// in (`renew.rs`). Only the user signs in again.
    Reauth,
    /// claude.ai asked, on its consent page, for a check that a person is there (a captcha): theirs to answer, and
    /// never tried again without them.
    Check,
    /// macOS: Claude Bascule is not allowed to use the accessibility. Only the user grants it.
    Permission,
    /// Anything else: Claude in Chrome's page did not do what was expected (a press lost, its
    /// layout changed).
    Other,
}

impl Cause {
    /// Whether only the user can solve it (then they are asked once, and the move waits).
    pub fn needs_user(self) -> bool {
        self.is_sign_in() || matches!(self, Cause::Check | Cause::Permission)
    }

    /// Whether a sign-in to claude.ai solves it.
    pub fn is_sign_in(self) -> bool {
        matches!(self, Cause::SignIn | Cause::Reauth)
    }

    /// The order in which causes decide what happens when several ways failed.
    fn weight(self) -> u8 {
        match self {
            Cause::Reauth => 6,
            Cause::SignIn => 5,
            Cause::Check => 4,
            Cause::Permission => 3,
            Cause::Chrome => 2,
            Cause::Slow => 1,
            Cause::Other => 0,
        }
    }
}

/// The cause of an error, from the messages of `a11y_flow.rs`, `a11y_bus.rs`, `a11y_linux.py`, `a11y.rs`,
/// `web.rs` and `web/` (tests check each of them).
pub fn cause(error: &str) -> Cause {
    let e = error.to_lowercase();
    let any = |words: &[&str]| words.iter().any(|w| e.contains(w));
    if any(&["asks to sign in to claude.ai again"]) {
        Cause::Reauth
    } else if any(&["asks for a check that a person is there"]) {
        Cause::Check
    } else if any(&["not allowed to use the accessibility"]) {
        Cause::Permission
    } else if any(&[
        "is not signed in with",
        "saved session has expired",
        "no claude.ai session saved",
    ]) {
        Cause::SignIn
    } else if any(&[
        "not on the desktop's accessibility bus",
        "no chrome window",
        "options are not visible",
        "no glib bindings",
        "python3 is needed",
    ]) {
        Cause::Chrome
    } else if any(&[
        "did not answer",
        "timeout",
        "timed out",
        "not connected to chrome",
        "no answer from the accessibility helper",
    ]) {
        Cause::Slow
    } else {
        Cause::Other
    }
}

/// The cause that decides, when several ways failed.
pub fn worst(causes: &[Cause]) -> Cause {
    causes
        .iter()
        .copied()
        .max_by_key(|c| c.weight())
        .unwrap_or(Cause::Other)
}

/// How long to wait before trying again after `failures` failed moves in a row (1 for the
/// first): one minute, then 5, 15, 60, then every 6 hours. A new switch, Chrome started again or
/// the accessibility back try at once.
pub fn retry_in(failures: u32) -> i64 {
    const MIN: i64 = 60_000;
    match failures {
        0 | 1 => MIN,
        2 => 5 * MIN,
        3 => 15 * MIN,
        4 => 60 * MIN,
        _ => 360 * MIN,
    }
}

/// A change still owed (Claude in Chrome's account, claude.ai's, a renewal), and what happened so far.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Pending {
    /// The account to be on, and since when.
    pub to: String,
    pub since_ms: i64,
    /// Failed tries in a row.
    pub failures: u32,
    pub cause: Option<Cause>,
    pub error: Option<String>,
    /// What it waited for when it was last tried, having touched nothing.
    pub wait: Option<Wait>,
    /// When to try again (ms since the epoch); None: when what it waits for happens (the user
    /// signed in to claude.ai, the permission granted).
    pub next_ms: Option<i64>,
    /// They have just asked for it.
    #[serde(skip)]
    pub asked: bool,
    /// When it was last tried.
    #[serde(skip)]
    tried_ms: Option<i64>,
    /// What the journal has already said it waits for.
    #[serde(skip)]
    said: Vec<Wait>,
}

impl Pending {
    pub fn new(to: &str, now_ms: i64) -> Pending {
        Pending {
            to: to.to_string(),
            since_ms: now_ms,
            next_ms: Some(now_ms),
            ..Pending::default()
        }
    }

    /// They have just asked for it.
    pub fn asked_for(to: &str, now_ms: i64) -> Pending {
        Pending {
            asked: true,
            ..Pending::new(to, now_ms)
        }
    }

    /// Record a failed try.
    pub fn failed(&mut self, cause: Cause, error: &str, now_ms: i64) {
        self.failures += 1;
        self.tried_ms = Some(now_ms);
        self.cause = Some(cause);
        self.error = Some(error.to_string());
        self.wait = None;
        self.next_ms = if cause.needs_user() {
            None
        } else {
            Some(now_ms + retry_in(self.failures))
        };
    }

    /// Whether the journal still has to say that it waits for this: once each, however often it is tried.
    pub fn says(&mut self, wait: Wait) -> bool {
        let new = !self.said.contains(&wait);
        if new {
            self.said.push(wait);
        }
        new
    }

    /// Nothing was done: what it needs is not there.
    pub fn waits(&mut self, wait: Wait, now_ms: i64) {
        self.wait = Some(wait);
        self.tried_ms = Some(now_ms);
        (self.cause, self.error) = (None, None);
        self.next_ms = Some(now_ms + wait.again_ms());
    }

    /// Not before its time, unless it waited for a session of claude.ai's, which is there now.
    fn held(&self, now_ms: i64) -> Option<Wait> {
        let early = self.next_ms.is_some_and(|t| now_ms < t);
        (early && self.wait != Some(Wait::SignIn)).then(|| self.wait.unwrap_or(Wait::Later))
    }

    /// Something changed that may let it run (a new switch to the same account, Chrome
    /// started again, the accessibility back): try at once, unless only the user can help.
    pub fn nudge(&mut self, now_ms: i64) {
        if !self.cause.is_some_and(Cause::needs_user) {
            self.next_ms = Some(now_ms);
        }
    }

    /// A session needs it now: what failed, or waits, is tried again without waiting for its turn, unless the last
    /// try was a moment ago (one that always fails would hold every call).
    pub fn called(&mut self, now_ms: i64) {
        if self.tried_ms.is_none_or(|t| now_ms - t > 300_000) {
            self.nudge(now_ms);
        }
    }

    /// A session waits for it, and it only waits for a pause in what somebody does: looked at again at once.
    pub fn hurry(&mut self, now_ms: i64) {
        if self.wait == Some(Wait::InUse) {
            self.next_ms = self.next_ms.map(|t| t.min(now_ms + 1_500));
        }
    }

    /// What the user had to do is done (claude.ai signed in with the account, the permission
    /// granted): try at once.
    pub fn solved(&mut self, now_ms: i64) {
        (self.wait, self.next_ms) = (None, Some(now_ms));
        // What they asked for goes on from there.
        if self.asked {
            self.failures = 0;
        }
    }
}

// ---- what is kept ------------------------------------------------------------------------------

/// Where Claude in Chrome is, and what it and claude.ai still owe, written in the state folder
/// (`claude-in-chrome.json`) as soon as it changes: no address, token or cookie.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Kept {
    /// The account Claude in Chrome is signed in with, as last read in its own page. None: signed out
    /// (`out`), on one that is not known (`other`), or nothing is known of it.
    pub account: Option<String>,
    pub out: bool,
    pub other: bool,
    /// `account` is where claude.ai took it, or what an older version thought: its page did not say so. It is
    /// shown, and looked at before anything counts on it.
    pub guessed: bool,
    /// The browser this is about (`WebHub::client`), and the profile it is (`place::Place::name`).
    pub client: Option<String>,
    pub place: Option<String>,
    /// The profiles where a page of a move was seen by the Connector of another one: not its own.
    pub elsewhere: BTreeSet<String>,
    /// Claude in Chrome goes by itself to the account claude.ai is on (seen; its version 1.0.121 does where
    /// Anthropic turned that on). The two cannot be apart then.
    pub follows_site: bool,
    /// When a session of Claude Code last called one of its tools.
    pub used_ms: Option<i64>,
    /// The user was told once what a move costs that they did not ask for.
    pub told: bool,
    /// What the user chose, for as long as Claude Code stays on the account.
    pub choice: Option<Choice>,
    /// The accounts they asked Claude in Chrome and claude.ai to be on, until they are.
    pub asked: Option<String>,
    pub web_asked: Option<String>,
    /// claude.ai has followed Claude Code to this account, or was put elsewhere by hand since.
    pub web_for: Option<String>,
    /// The accounts they were asked to sign in to claude.ai, and have not yet.
    pub sign_in_told: BTreeSet<String>,
    /// The account it was signed out from, until it is signed in again.
    pub was: Option<String>,
    /// How often it was signed out to go to this account, and is not there. At `TRIES`, it is not signed out again
    /// for it before they ask, sign in to claude.ai with it, or Claude Code goes to another one.
    pub lost: Option<(String, u32)>,
    /// The account claude.ai wanted to see a person for (`Cause::Check`), and nobody was there: going there is theirs
    /// to begin, and its consent theirs to press, until Claude Code goes to another one.
    pub check: Option<String>,
}

/// A trouble that passes does not last for three tries.
pub const TRIES: u32 = 3;

/// Made with a switch, or by hand after it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choice {
    /// Claude Code's account at the time: the choice goes with it.
    pub on: String,
    /// Whether claude.ai and Claude in Chrome follow, in place of the settings.
    pub follow: Option<(bool, bool)>,
    /// Claude in Chrome was put on another account by hand: it stays there.
    pub by_hand: bool,
}

impl Kept {
    fn file(paths: &crate::paths::Paths) -> std::path::PathBuf {
        paths.state.join("claude-in-chrome.json")
    }

    pub fn load(paths: &crate::paths::Paths) -> Kept {
        let kept: Option<serde_json::Value> = crate::kept::read(paths, &Self::file(paths));
        let Some(v) = kept else {
            return Kept::default();
        };
        // Up to 0.18.1, claude.ai went back after each move: where Claude in Chrome follows it, so did that.
        let sure = v.get("follows_site").is_some();
        let mut k: Kept = serde_json::from_value(v).unwrap_or_default();
        k.guessed |= !sure;
        k
    }

    /// Whether Claude Code needs it: a session used it in the last day.
    pub fn used(&self, now_ms: i64) -> bool {
        self.used_ms.is_some_and(|t| now_ms - t < USED_MS)
    }

    /// The account its own page said it is on.
    pub fn on(&self) -> Option<&str> {
        self.account.as_deref().filter(|_| !self.guessed)
    }

    pub fn save(&self, paths: &crate::paths::Paths) -> anyhow::Result<()> {
        crate::store::atomic_write(&Self::file(paths), &serde_json::to_value(self)?)
    }

    fn chosen(&self, active: Option<&str>) -> Option<&Choice> {
        (self.choice.as_ref()).filter(|c| Some(c.on.as_str()) == active)
    }

    /// Whether claude.ai and Claude in Chrome follow Claude Code, now on `active`: as the settings say, or
    /// as its last switch was asked for. Where Claude in Chrome goes with claude.ai, both do, for a session that
    /// needs it: else claude.ai is left where they have it.
    pub fn follow(&self, settings: (bool, bool), active: Option<&str>, now: i64) -> (bool, bool) {
        let c = self.chosen(active).and_then(|c| c.follow);
        let (web, cic) = c.unwrap_or(settings);
        (web || (cic && self.follows_site && self.used(now)), cic)
    }

    pub fn by_hand(&self, active: Option<&str>) -> bool {
        self.chosen(active).is_some_and(|c| c.by_hand)
    }

    /// Whether anything is known of where Claude in Chrome is.
    pub fn seen(&self) -> bool {
        self.account.is_some() || self.out || self.other
    }

    /// Its own page said whom it is signed in with, asked about the account `name`.
    pub fn looked(&mut self, who: crate::a11y::Who, name: &str) {
        use crate::a11y::Who;
        self.out = who == Who::Out;
        if who != Who::Unnamed {
            self.guessed = false;
        }
        if who != Who::Out {
            self.was = None;
        }
        match who {
            Who::Target => {
                self.account = Some(name.to_string());
                self.lost.take_if(|(to, _)| to == name);
                self.check.take_if(|to| to == name);
            }
            Who::Out => self.account = None,
            // Not where it was thought to be.
            Who::Other if self.account.as_deref() == Some(name) => self.account = None,
            Who::Other | Who::Unnamed => {}
        }
        self.other = self.account.is_none() && !self.out;
    }

    /// They signed `name` in to claude.ai: it was asked for, or may be tried again.
    pub fn signed_in(&mut self, name: &str) {
        self.sign_in_told.remove(name);
        self.lost.take_if(|(to, _)| to == name);
    }

    /// Its Log out is about to be pressed. A service that stops right after it does not show it where it no longer is.
    pub fn signs_out(&mut self) {
        self.was = self.account.take().or(self.was.take());
        (self.out, self.other) = (false, true);
    }

    /// It was signed out to go to `name`: what was saved in it is gone, however this ends.
    pub fn loses(&mut self, name: &str) {
        let before = self.lost.take().filter(|(to, _)| to == name);
        self.lost = Some((name.to_string(), before.map_or(0, |(_, n)| n) + 1));
    }

    /// claude.ai refused `name`: only they can help, and nothing is tried before.
    pub fn refused(&mut self, name: &str) {
        if let Some((_, n)) = self.lost.as_mut().filter(|(to, _)| to == name) {
            *n = TRIES;
        }
    }

    /// Whether it was signed out for `name` often enough: the next try is theirs to ask for.
    pub fn gave_up(&self, name: &str) -> bool {
        (self.lost.as_ref()).is_some_and(|(to, n)| to == name && *n >= TRIES)
    }

    /// Claude in Chrome was put on another account than Claude Code's (`active`) by hand: it stays there until
    /// the next switch.
    pub fn stays_by_hand(&mut self, active: &str) {
        let follow = self.chosen(Some(active)).and_then(|c| c.follow);
        self.choice = Some(Choice {
            on: active.to_string(),
            follow,
            by_hand: true,
        });
    }

    /// Another browser's Connector is in charge: what was known of Claude in Chrome was about the other one.
    pub fn in_browser(&mut self, client: Option<&str>) {
        if self.client.as_deref() == client {
            return;
        }
        // Nobody had noted it: it is this one.
        if self.client.is_some() {
            (self.account, self.place, self.was, self.lost) = (None, None, None, None);
            self.elsewhere.clear();
            (self.out, self.other, self.follows_site) = (false, false, false);
            self.guessed = false;
        }
        self.client = client.map(str::to_string);
    }
}

/// When a session, or an agent of one, called one of Claude in Chrome's tools, as the transcripts Claude Code
/// writes in `projects` say: those written to here in the last day and since `since_ms`. The end of each is read:
/// older calls in a long one do not count.
pub fn last_use(projects: &std::path::Path, since_ms: i64, now_ms: i64) -> Option<i64> {
    use std::io::{Read, Seek, SeekFrom};
    const END: u64 = 8 << 20;
    const CALL: &str = "\"name\":\"mcp__claude-in-chrome__";
    let since = since_ms.max(now_ms - USED_MS);
    // The transcripts of a folder written to since then, with when they were.
    let lately = |dir: std::path::PathBuf| {
        let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
        files.filter_map(move |f| {
            let (p, file) = (f.path(), f.metadata().ok()?);
            let at = file.modified().ok()?;
            let at = at.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64;
            let lately = at >= since && crate::transcript::written_here(&file);
            (p.extension()? == "jsonl" && lately).then_some((at, p))
        })
    };
    let mut all: Vec<_> = (std::fs::read_dir(projects).ok()?.flatten())
        .flat_map(|d| lately(d.path()))
        .collect();
    let agents: Vec<_> = (all.iter())
        .flat_map(|(_, p)| lately(p.with_extension("").join("subagents")))
        .collect();
    all.extend(agents);
    all.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    let last = |path: std::path::PathBuf| -> Option<i64> {
        let mut f = std::fs::File::open(path).ok()?;
        let long = f.metadata().ok()?.len();
        f.seek(SeekFrom::Start(long.saturating_sub(END))).ok()?;
        let mut text = Vec::new();
        f.take(END).read_to_end(&mut text).ok()?;
        let text = String::from_utf8_lossy(&text);
        let line = text.lines().rev().find(|l| l.contains(CALL))?;
        let at = serde_json::from_str::<serde_json::Value>(line).ok()?;
        let at = chrono::DateTime::parse_from_rfc3339(at["timestamp"].as_str()?).ok()?;
        Some(at.timestamp_millis())
    };
    // One is enough: the newest that has a call says when.
    let used = |t: &i64| (0..USED_MS).contains(&(now_ms - t));
    all.into_iter()
        .take(40)
        .filter_map(|(_, p)| last(p))
        .find(used)
}

// ---- Claude in Chrome --------------------------------------------------------------------------

/// What the daemon knows when it decides.
#[derive(Clone, Debug, Default)]
pub struct Situation<'a> {
    pub now_ms: i64,
    /// Claude in Chrome follows Claude Code (`Kept::follow`), and was not put elsewhere by hand.
    pub follow: bool,
    /// The account the user asked for.
    pub asked: Option<&'a str>,
    /// Claude Code's account.
    pub active: Option<&'a str>,
    /// A session needs Claude in Chrome (`Kept::used`), or its move costs nothing.
    pub wanted: bool,
    /// The account Claude in Chrome is on, and whether anything is known of it.
    pub on: Option<&'a str>,
    pub seen: bool,
    /// Something else has the browser: a move, a renewal, a sign-in, claude.ai on its way back.
    pub busy: bool,
    pub means: Means,
    /// How the browser stands with it (`a11y::Access::state`).
    pub access: &'a str,
    /// Whether Claude in Chrome is in this browser; None: not known.
    pub installed: Option<bool>,
    /// claude.ai wants to see a person before it goes there (`Kept::check`).
    pub check: bool,
    /// A claude.ai session is saved for the account it goes to.
    pub has_session: bool,
    /// claude.ai would have to stay on that account, and is on one of the user's outside the list.
    pub theirs: bool,
    /// It was signed out for that account often enough, for nothing (`Kept::gave_up`).
    pub tried: bool,
    pub pending: Option<&'a Pending>,
}

impl<'a> Situation<'a> {
    /// The account Claude in Chrome should be on; None: it stays where it is.
    pub fn target(&self) -> Option<&'a str> {
        self.asked.or(self.active.filter(|_| self.follow))
    }
}

/// What to do now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Nothing is owed.
    Idle,
    /// It is where it should be.
    Done,
    /// Something else has the browser: later, without a word.
    Busy,
    /// Start a move.
    Start,
    /// A move is owed and cannot run now.
    Hold(Wait),
}

pub fn decide(s: &Situation) -> Decision {
    let Some(target) = s.target() else {
        return Decision::Idle;
    };
    // What is owed stays while a move runs: it may be going elsewhere, for the switch before.
    if s.busy {
        return Decision::Busy;
    }
    if s.on == Some(target) {
        return Decision::Done;
    }
    if !s.wanted && s.asked.is_none() {
        return Decision::Hold(Wait::Unused);
    }
    if s.installed == Some(false) {
        return Decision::Hold(Wait::NotInstalled);
    }
    if !s.means.extension || !s.means.access {
        return Decision::Hold(if !s.means.extension {
            Wait::Browser
        } else if s.access == "permission" {
            Wait::Permission
        } else {
            Wait::Chrome
        });
    }
    if s.theirs {
        return Decision::Hold(Wait::Theirs);
    }
    // Only its own page says where it is: nothing is asked before it was looked at.
    if !s.has_session && s.seen {
        return Decision::Hold(Wait::SignIn);
    }
    // claude.ai wants to see them there: only their asking begins it, once. Not what they asked a service before this
    // one, nor what failed since.
    let begins = |p: &&Pending| p.to == target && p.asked && p.failures == 0;
    if s.check && s.pending.filter(begins).is_none() {
        return Decision::Hold(Wait::Check);
    }
    if let Some(p) = s.pending.filter(|p| p.to == target) {
        match p.next_ms {
            // Waits for the user, unless what they had to do is visibly done.
            None if p.cause == Some(Cause::Permission) && s.access == "ready" => {}
            None if p.cause == Some(Cause::Permission) => {
                return Decision::Hold(Wait::Permission);
            }
            // Of another browser's, whose Connector was in charge.
            None if p.cause == Some(Cause::Check) => {}
            None => return Decision::Hold(Wait::SignIn),
            // Nothing is tried at that time.
            Some(_) if s.tried => {}
            Some(_) => {
                if let Some(w) = p.held(s.now_ms) {
                    return Decision::Hold(w);
                }
            }
        }
    }
    if s.tried {
        return Decision::Hold(Wait::Tried);
    }
    Decision::Start
}

// ---- claude.ai ---------------------------------------------------------------------------------

/// Where claude.ai is in the browser, as its Connector last said.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Seat {
    /// It has not said.
    #[default]
    Unknown,
    /// Signed out.
    Out,
    /// On an account of the list.
    On(String),
    /// On an account outside the list: it is the user's, and its session is saved nowhere.
    Other,
}

/// What is known when claude.ai's place is decided.
#[derive(Clone, Debug, Default)]
pub struct Site<'a> {
    pub now_ms: i64,
    /// claude.ai follows Claude Code (`Kept::follow`).
    pub follow: bool,
    pub active: Option<&'a str>,
    pub seat: Seat,
    /// The account claude.ai has followed Claude Code to already (`Kept::web_for`).
    pub done_for: Option<&'a str>,
    /// The account the user asked for.
    pub asked: Option<&'a str>,
    /// What happened to what is owed so far.
    pub pending: Option<&'a Pending>,
    /// Something else has the browser.
    pub busy: bool,
    /// The Connector is there and has said what it sees.
    pub reach: bool,
    /// A session this browser takes is saved for the account it goes to (`target`).
    pub has_session: bool,
}

impl<'a> Site<'a> {
    /// The account claude.ai should go to: the one the user asked for, else Claude Code's, once for each
    /// switch however long the browser was closed, and when claude.ai is signed out. Where the user put it
    /// since, it stays: None.
    pub fn target(&self) -> Option<&'a str> {
        if self.asked.is_some() {
            return self.asked;
        }
        let active = self.active.filter(|_| self.follow)?;
        let owes = self.done_for != Some(active) || self.seat == Seat::Out;
        owes.then_some(active)
    }
}

/// What to do now with claude.ai.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Move {
    Idle,
    /// It is where it should be: what was owed is done.
    Done,
    Busy,
    Go,
    Hold(Wait),
}

pub fn site(s: &Site) -> Move {
    let Some(to) = s.target() else {
        return Move::Idle;
    };
    match &s.seat {
        // For a renewal or a move, it is there for a moment only.
        Seat::On(name) if name == to => return if s.busy { Move::Busy } else { Move::Done },
        // Never taken from an account outside the list, except on the user's word.
        Seat::Other if s.asked.is_none() => return Move::Hold(Wait::Theirs),
        _ => {}
    }
    if !s.reach {
        return Move::Hold(Wait::Browser);
    }
    if !s.has_session {
        return Move::Hold(Wait::SignIn);
    }
    if let Some(p) = s.pending.filter(|p| p.to == to) {
        if p.next_ms.is_none() {
            return Move::Hold(Wait::SignIn);
        }
        if let Some(w) = p.held(s.now_ms) {
            return Move::Hold(w);
        }
    }
    if s.busy {
        return Move::Busy;
    }
    Move::Go
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_000_000;
    const READY: Means = Means {
        extension: true,
        access: true,
    };

    /// Claude Code went from a to b; Claude in Chrome is on a, and everything is there.
    fn at(pending: Option<&Pending>) -> Situation<'_> {
        Situation {
            now_ms: NOW,
            follow: true,
            active: Some("b"),
            wanted: true,
            on: Some("a"),
            seen: true,
            means: READY,
            access: "ready",
            installed: Some(true),
            has_session: true,
            pending,
            ..Situation::default()
        }
    }

    fn start() -> Decision {
        Decision::Start
    }

    /// claude.ai wanted to see a person, and nobody was there.
    #[test]
    fn a_check_that_a_person_is_there_is_never_tried_without_them() {
        let mut p = Pending::new("b", NOW);
        p.failed(Cause::Check, "x", NOW);
        assert_eq!(p.next_ms, None);
        // A session calls its tools, a switch comes back to the account, the service started again: it waits.
        p.called(NOW + 1_000_000);
        p.nudge(NOW + 1_000_000);
        for pending in [Some(&p), None] {
            let s = Situation {
                check: true,
                ..at(pending)
            };
            assert_eq!(decide(&s), Decision::Hold(Wait::Check));
        }
        // They ask for it: at once, and once.
        fn asked(pending: Option<&Pending>) -> Situation<'_> {
            Situation {
                check: true,
                asked: Some("b"),
                ..at(pending)
            }
        }
        let mut new = Pending::asked_for("b", NOW);
        assert_eq!(decide(&asked(Some(&new))), start());
        // It ended otherwise: that was the one time. Nor does the next service begin it for them.
        new.failed(Cause::Slow, "x", NOW);
        new.nudge(NOW);
        let since = Pending::new("b", NOW);
        for pending in [Some(&p), Some(&new), Some(&since), None] {
            assert_eq!(decide(&asked(pending)), Decision::Hold(Wait::Check));
        }
        // What another browser was asked does not hold this one, which never met it.
        assert_eq!(decide(&at(Some(&p))), start());
        // They did what else was asked of them: what they asked for goes on.
        let mut told = Pending::asked_for("b", NOW);
        told.failed(Cause::SignIn, "x", NOW);
        assert_eq!(decide(&asked(Some(&told))), Decision::Hold(Wait::Check));
        told.solved(NOW);
        assert_eq!(decide(&asked(Some(&told))), start());
        // On the account: it is over. Another browser: claude.ai may ask there too.
        let mut k = Kept {
            client: Some("x".into()),
            check: Some("b".into()),
            ..Kept::default()
        };
        k.looked(crate::a11y::Who::Target, "a");
        assert_eq!(k.check.as_deref(), Some("b"));
        let mut other = k.clone();
        other.in_browser(Some("y"));
        assert_eq!(other.check.as_deref(), Some("b"));
        k.looked(crate::a11y::Who::Target, "b");
        assert_eq!(k.check, None);
    }

    /// They go on in another browser, whose Claude in Chrome was never signed out.
    #[test]
    fn what_it_lost_stays_with_its_browser() {
        let mut k = Kept {
            client: Some("x".into()),
            was: Some("a".into()),
            lost: Some(("b".into(), TRIES)),
            ..Kept::default()
        };
        k.in_browser(Some("x"));
        assert!(k.gave_up("b") && !k.gave_up("a"));
        k.in_browser(Some("z"));
        assert_eq!((k.was, k.lost), (None, None));
    }

    #[test]
    fn a_move_nobody_needs_waits() {
        let with = |change: &dyn Fn(&mut Situation)| {
            let mut s = at(None);
            s.wanted = false;
            change(&mut s);
            decide(&s)
        };
        let unused = Decision::Hold(Wait::Unused);
        // Whatever else is missing, and where it is not known: at the first start too.
        assert_eq!(with(&|_| ()), unused);
        assert_eq!(with(&|s| (s.on, s.seen) = (None, false)), unused);
        assert_eq!(with(&|s| s.means = Means::default()), unused);
        assert_eq!(with(&|s| s.has_session = false), unused);
        assert_eq!(with(&|s| s.on = Some("b")), Decision::Done);
        // The user asked for it.
        assert_eq!(with(&|s| s.asked = Some("b")), start());
    }

    #[test]
    fn a_session_needs_it_for_a_day_and_does_not_wait_for_the_next_try() {
        const MIN: i64 = 60_000;
        let k = |t: Option<i64>| Kept {
            used_ms: t,
            ..Kept::default()
        };
        assert!(!k(None).used(USED_MS));
        assert!(k(Some(5)).used(5) && k(Some(5)).used(USED_MS));
        assert!(!k(Some(5)).used(USED_MS + 5));
        let mut p = Pending::new("b", 0);
        for _ in 0..5 {
            p.failed(Cause::Other, "x", 0);
        }
        // Tried a moment ago: one that always fails would hold every call.
        p.called(4 * MIN);
        assert_eq!(p.next_ms, Some(360 * MIN));
        p.called(6 * MIN);
        assert_eq!(p.next_ms, Some(6 * MIN));
        // It waits for a pause in what somebody does: a call has it look again at once.
        p.waits(Wait::InUse, 6 * MIN);
        p.hurry(6 * MIN + 1000);
        assert_eq!(p.next_ms, Some(6 * MIN + 2500));
        p.waits(Wait::Locked, 6 * MIN);
        p.hurry(6 * MIN + 1000);
        assert_eq!(p.next_ms, Some(6 * MIN + 20_000));
        // Only the user can help.
        p.failed(Cause::SignIn, "x", 6 * MIN);
        p.called(600 * MIN);
        assert_eq!(p.next_ms, None);
    }

    #[test]
    fn transcripts_say_when_a_session_used_it() {
        let root = std::env::temp_dir().join(format!("bascule-use-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("-work")).unwrap();
        let now = crate::observe::now_ms();
        let at = |ms: i64| {
            let t = chrono::DateTime::from_timestamp_millis(now - ms).unwrap();
            t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        };
        let call = |ms: i64, tool: &str| {
            let content =
                serde_json::json!([{"type": "tool_use", "id": "t", "name": tool, "input": {}}]);
            let line = serde_json::json!({"type": "assistant", "timestamp": at(ms),
                "message": {"role": "assistant", "content": content}});
            format!("{line}\n")
        };
        let write =
            |name: &str, text: String| std::fs::write(root.join("-work").join(name), text).unwrap();
        const HOUR: i64 = 3_600_000;
        let day = now - 24 * HOUR;
        assert_eq!(last_use(&root, day, now), None);
        // Another tool, a text that only names it, a call of two days ago.
        let said = "{\"type\": \"user\", \"text\": \"mcp__claude-in-chrome__navigate\"}\n";
        write("a.jsonl", call(HOUR, "mcp__other__navigate") + said);
        write(
            "b.jsonl",
            call(48 * HOUR, "mcp__claude-in-chrome__navigate"),
        );
        assert_eq!(last_use(&root, day, now), None);
        // The last call of a session counts, not the first one.
        let two = call(30 * HOUR, "mcp__claude-in-chrome__computer")
            + &call(2 * HOUR, "mcp__claude-in-chrome__find");
        write("c.jsonl", two + &call(HOUR, "Bash"));
        let last = last_use(&root, day, now).unwrap();
        assert!((now - last - 2 * HOUR).abs() < 1000);
        // Nothing was written since the last look.
        assert_eq!(last_use(&root, now + HOUR, now), None);
        // A synchronized folder brought it: it is used on another computer.
        let there = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        let brought = std::fs::File::options()
            .append(true)
            .open(root.join("-work/c.jsonl"));
        brought.unwrap().set_modified(there).unwrap();
        assert_eq!(last_use(&root, day, now), None);
        // An agent's own transcript, next to its session's.
        std::fs::remove_file(root.join("-work/c.jsonl")).unwrap();
        assert_eq!(last_use(&root, day, now), None);
        std::fs::create_dir_all(root.join("-work/a/subagents")).unwrap();
        write(
            "a/subagents/agent-1.jsonl",
            call(HOUR, "mcp__claude-in-chrome__computer"),
        );
        assert!(last_use(&root, day, now).is_some());
        assert_eq!(last_use(&root.join("nowhere"), day, now), None);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_move_starts_when_owed() {
        assert_eq!(decide(&at(None)), start());
        let with = |change: &dyn Fn(&mut Situation)| {
            let mut s = at(None);
            change(&mut s);
            decide(&s)
        };
        assert_eq!(with(&|s| s.on = Some("b")), Decision::Done);
        assert_eq!(with(&|s| s.follow = false), Decision::Idle);
        assert_eq!(with(&|s| s.busy = true), Decision::Busy);
        // Back to where it was while it goes elsewhere: that is not done yet.
        let back = with(&|s| (s.busy, s.active) = (true, Some("a")));
        assert_eq!(back, Decision::Busy);
        // The user asked for an account: wherever Claude Code is, and whatever the setting.
        assert_eq!(with(&|s| (s.follow, s.asked) = (false, Some("c"))), start());
        assert_eq!(
            with(&|s| (s.asked, s.on) = (Some("a"), Some("a"))),
            Decision::Done
        );
    }

    #[test]
    fn what_is_missing_is_waited_for() {
        let hold = |change: &dyn Fn(&mut Situation)| {
            let mut s = at(None);
            change(&mut s);
            decide(&s)
        };
        let off = Means {
            access: false,
            ..READY
        };
        for (access, why) in [
            ("restart", Wait::Chrome),
            ("off", Wait::Chrome),
            ("permission", Wait::Permission),
        ] {
            let d = hold(&|s| (s.access, s.means) = (access, off));
            assert_eq!(d, Decision::Hold(why), "{access}");
        }
        assert_eq!(
            hold(&|s| s.means = Means::default()),
            Decision::Hold(Wait::Browser)
        );
        assert_eq!(
            hold(&|s| s.installed = Some(false)),
            Decision::Hold(Wait::NotInstalled)
        );
        assert_eq!(hold(&|s| s.installed = None), start());
        assert_eq!(hold(&|s| s.theirs = true), Decision::Hold(Wait::Theirs));
    }

    #[test]
    fn without_a_session_nothing_is_touched() {
        let mut s = at(None);
        s.has_session = false;
        assert_eq!(decide(&s), Decision::Hold(Wait::SignIn));
        // Where it is was never read: it may be on the account, and is looked at first.
        (s.on, s.seen) = (None, false);
        assert_eq!(decide(&s), start());
        // Signed out: only a session helps.
        s.seen = true;
        assert_eq!(decide(&s), Decision::Hold(Wait::SignIn));
    }

    #[test]
    fn retries_later_and_later() {
        let mut p = Pending::new("b", NOW);
        assert_eq!(decide(&at(Some(&p))), start());
        p.failed(Cause::Slow, "timeout", NOW);
        assert_eq!(p.next_ms, Some(NOW + 60_000));
        assert_eq!(decide(&at(Some(&p))), Decision::Hold(Wait::Later));
        let mut s = at(Some(&p));
        s.now_ms = NOW + 60_000;
        assert_eq!(decide(&s), start());
        let waits: Vec<i64> = (1..=7).map(retry_in).collect();
        assert_eq!(
            waits,
            [60_000, 300_000, 900_000, 3_600_000, 21_600_000, 21_600_000, 21_600_000]
        );
        // A new chance (the same account switched to again, Chrome started) tries at once.
        p.nudge(NOW + 500);
        assert_eq!(p.next_ms, Some(NOW + 500));
        // What another account waits for does not hold this one.
        let mut other = Pending::new("c", NOW);
        other.failed(Cause::SignIn, "x", NOW);
        assert_eq!(decide(&at(Some(&other))), start());
    }

    #[test]
    fn a_move_that_did_not_begin_has_not_failed() {
        let mut p = Pending::new("b", NOW);
        p.failed(Cause::Slow, "timeout", NOW);
        p.waits(Wait::InUse, NOW);
        assert_eq!((p.failures, p.cause, &p.error), (1, None, &None));
        assert_eq!(decide(&at(Some(&p))), Decision::Hold(Wait::InUse));
        let mut s = at(Some(&p));
        s.now_ms = NOW + 20_000;
        assert_eq!(decide(&s), start());
        // Something says that it is there: at once.
        p.waits(Wait::Hidden, NOW);
        p.nudge(NOW);
        assert_eq!(decide(&at(Some(&p))), start());
        // It waited for a session, which they signed in to since.
        p.waits(Wait::SignIn, NOW);
        assert_eq!(decide(&at(Some(&p))), start());
        let mut s = at(Some(&p));
        s.has_session = false;
        assert_eq!(decide(&s), Decision::Hold(Wait::SignIn));
    }

    #[test]
    fn what_needs_the_user_waits_for_them() {
        for cause in [Cause::SignIn, Cause::Reauth] {
            let mut p = Pending::new("b", 0);
            p.failed(cause, "x", 0);
            assert_eq!(decide(&at(Some(&p))), Decision::Hold(Wait::SignIn));
            // A switch back to the same account does not try again.
            p.nudge(5);
            assert_eq!(p.next_ms, None);
            // The user signed in: at once.
            p.solved(7);
            assert_eq!(decide(&at(Some(&p))), start());
        }
        let mut p = Pending::new("b", 0);
        p.failed(Cause::Permission, "x", 0);
        let mut s = at(Some(&p));
        (s.access, s.means.access) = ("permission", false);
        assert_eq!(decide(&s), Decision::Hold(Wait::Permission));
        // Granted: the next look sees it and moves.
        (s.access, s.means.access) = ("ready", true);
        assert_eq!(decide(&s), start());
    }

    #[test]
    fn a_choice_holds_until_the_next_switch() {
        let mut k = Kept {
            choice: Some(Choice {
                on: "b".into(),
                follow: Some((false, false)),
                by_hand: false,
            }),
            ..Kept::default()
        };
        assert_eq!(k.follow((true, true), Some("b"), 9), (false, false));
        assert_eq!(k.follow((true, true), Some("a"), 9), (true, true));
        k.choice = Some(Choice {
            on: "b".into(),
            follow: None,
            by_hand: true,
        });
        assert!(k.by_hand(Some("b")) && !k.by_hand(Some("a")) && !k.by_hand(None));
        // Claude in Chrome goes with claude.ai: so does claude.ai with it, for a session that needs it.
        k.follows_site = true;
        assert_eq!(k.follow((false, true), Some("a"), 9), (false, true));
        k.used_ms = Some(5);
        assert_eq!(k.follow((false, true), Some("a"), 9), (true, true));
        assert_eq!(k.follow((false, false), Some("a"), 9), (false, false));
    }

    #[test]
    fn what_is_kept_is_read_back_and_so_is_an_older_versions() {
        let root = std::env::temp_dir().join(format!("bascule-cic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let mut p = crate::paths::Paths::from_env();
        p.state = root.clone();
        assert_eq!(Kept::load(&p), Kept::default());
        // Up to 0.18.1.
        std::fs::write(Kept::file(&p), r#"{"account": "a"}"#).unwrap();
        let old = Kept::load(&p);
        // claude.ai went back after each move, and Claude in Chrome with it where it follows: it is shown there, and
        // looked at before anything counts on it.
        assert_eq!((old.account.as_deref(), old.on()), (Some("a"), None));
        assert!(old.seen());
        // 0.19.0's.
        let its = r#"{"account": "a", "follows_site": false, "used_ms": 5, "told": true}"#;
        std::fs::write(Kept::file(&p), its).unwrap();
        let k = Kept::load(&p);
        assert_eq!((k.on(), k.used_ms, k.told), (Some("a"), Some(5), true));
        let k = Kept {
            out: true,
            asked: Some("b".into()),
            sign_in_told: ["c".to_string()].into(),
            choice: Some(Choice::default()),
            ..Kept::default()
        };
        k.save(&p).unwrap();
        assert_eq!(Kept::load(&p), k);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn where_it_is_is_what_its_page_said() {
        use crate::a11y::Who;
        let after = |before: Option<&str>, who: Who| {
            let mut k = Kept {
                account: before.map(str::to_string),
                ..Kept::default()
            };
            k.looked(who, "b");
            assert!(k.seen());
            (k.account, k.out, k.other)
        };
        let a = Some("a".to_string());
        let b = Some("b".to_string());
        assert_eq!(after(None, Who::Target), (b, false, false));
        assert_eq!(after(Some("a"), Who::Out), (None, true, false));
        assert_eq!(after(Some("a"), Who::Other), (a, false, false));
        // It was thought to be there, and is not.
        assert_eq!(after(Some("b"), Who::Other), (None, false, true));
        assert_eq!(after(None, Who::Unnamed), (None, false, true));
    }

    #[test]
    fn what_is_known_is_known_of_one_browser() {
        let mut k = Kept {
            account: Some("a".into()),
            follows_site: true,
            ..Kept::default()
        };
        // Noted before browsers had a name: it is the first one that comes.
        k.in_browser(Some("one"));
        assert_eq!((k.account.as_deref(), k.follows_site), (Some("a"), true));
        k.in_browser(Some("two"));
        assert_eq!(
            (k.account.as_deref(), k.seen(), k.follows_site),
            (None, false, false)
        );
    }

    /// claude.ai on a, Claude Code gone to b, claude.ai following it.
    fn on(seat: Seat) -> Site<'static> {
        Site {
            now_ms: NOW,
            follow: true,
            active: Some("b"),
            seat,
            done_for: Some("a"),
            reach: true,
            has_session: true,
            ..Site::default()
        }
    }

    #[test]
    fn claude_ai_follows_each_switch_once() {
        let a = Seat::On("a".into());
        assert_eq!(site(&on(a.clone())), Move::Go);
        // The browser is closed, or has just opened: it follows then.
        let closed = Site {
            reach: false,
            ..on(a.clone())
        };
        assert_eq!(site(&closed), Move::Hold(Wait::Browser));
        assert_eq!(site(&on(Seat::On("b".into()))), Move::Done);
        // It followed already, and the user put it on a since: theirs to choose.
        let since = Site {
            done_for: Some("b"),
            ..on(a.clone())
        };
        assert_eq!(site(&since), Move::Idle);
        let off = Site {
            follow: false,
            ..on(a.clone())
        };
        assert_eq!(site(&off), Move::Idle);
        // On b for a renewal, which puts it back on a afterwards: it has not followed.
        for seat in [a, Seat::On("b".into())] {
            let busy = Site {
                busy: true,
                ..on(seat)
            };
            assert_eq!(site(&busy), Move::Busy);
        }
    }

    #[test]
    fn claude_ai_is_never_taken_from_an_account_outside_the_list() {
        assert_eq!(site(&on(Seat::Other)), Move::Hold(Wait::Theirs));
        // Unless they ask for it.
        let asked = Site {
            asked: Some("a"),
            ..on(Seat::Other)
        };
        assert_eq!((asked.target(), site(&asked)), (Some("a"), Move::Go));
    }

    #[test]
    fn claude_ai_signed_out_comes_back_and_a_dead_session_is_not_tried_again() {
        let out = Site {
            done_for: Some("b"),
            ..on(Seat::Out)
        };
        assert_eq!((out.target(), site(&out)), (Some("b"), Move::Go));
        let none = Site {
            has_session: false,
            ..out.clone()
        };
        assert_eq!(site(&none), Move::Hold(Wait::SignIn));
        let mut p = Pending::new("b", NOW);
        p.waits(Wait::InUse, NOW);
        let used = Site {
            pending: Some(&p),
            ..out.clone()
        };
        assert_eq!(site(&used), Move::Hold(Wait::InUse));
        p.failed(Cause::Slow, "x", NOW);
        let later = Site {
            pending: Some(&p),
            ..out
        };
        assert_eq!(site(&later), Move::Hold(Wait::Later));
    }

    /// Every message has its cause, and is still said: one renamed would lose it.
    #[test]
    fn each_error_has_its_cause() {
        let flow = include_str!("a11y_flow.rs");
        let bus = concat!(include_str!("a11y_bus.rs"), include_str!("a11y_linux.py"));
        let system = include_str!("a11y.rs");
        let moves = concat!(include_str!("web.rs"), include_str!("web/moves.rs"));
        let cases: &[(&str, &str, Cause)] = &[
            (
                flow,
                "no Chrome window is on the accessibility tree",
                Cause::Chrome,
            ),
            (
                flow,
                "Claude in Chrome's options are not visible",
                Cause::Chrome,
            ),
            (
                flow,
                "Claude in Chrome's options did not load",
                Cause::Other,
            ),
            (
                flow,
                "Claude in Chrome's options do not show a page that is known",
                Cause::Other,
            ),
            (flow, "Claude in Chrome did not sign out", Cause::Other),
            (flow, crate::a11y::LEFT, Cause::Other),
            (flow, crate::a11y::UNNAMED, Cause::Other),
            (
                flow,
                "Claude in Chrome did not offer to sign in",
                Cause::Other,
            ),
            (flow, "claude.ai's sign-in page did not open", Cause::Other),
            (flow, "the sign-in did not finish", Cause::Other),
            (flow, "claude.ai is not signed in with", Cause::SignIn),
            (flow, "saved session has expired", Cause::SignIn),
            (
                flow,
                "claude.ai's page did not name its account",
                Cause::Other,
            ),
            (flow, "claude.ai's consent was not accepted", Cause::Other),
            (flow, crate::a11y::CHECK, Cause::Check),
            (
                system,
                "the desktop's accessibility did not answer in time",
                Cause::Slow,
            ),
            (bus, "no answer from the accessibility helper", Cause::Slow),
            (bus, "no GLib bindings for Python", Cause::Chrome),
            (system, "python3 is needed", Cause::Chrome),
            (
                system,
                "not allowed to use the accessibility",
                Cause::Permission,
            ),
            (moves, "not connected to Chrome", Cause::Slow),
            (moves, "the Connector did not answer in time", Cause::Slow),
            (moves, "claude.ai did not answer", Cause::Slow),
            (
                include_str!("control.rs"),
                "no claude.ai session saved for",
                Cause::SignIn,
            ),
        ];
        for (source, e, c) in cases {
            assert_eq!(cause(e), *c, "{e}");
            assert!(source.contains(e), "no longer said: {e:?}");
        }
        assert_eq!(cause(crate::renew::REAUTH), Cause::Reauth);
    }
}
