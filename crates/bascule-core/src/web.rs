//! claude.ai in the browser: the "Claude Bascule Connector" extension reports the claude.ai session
//! of the browser (its cookies) and applies the one the service asks for, through the native
//! messaging host (`bascule` started by the browser). Each account's web session lives next to
//! its tokens in the vault (`web-session.json`, private), and is never logged or printed.

use crate::a11y::{Moved, Who};
use crate::cic::Cause;
use crate::config::AccountList;
use crate::kept::{stamp, Stamp};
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
    #[serde(default)]
    pub sign_in: SignIn,
    /// The browser it was signed in with, by the id its Connector has there: claude.ai refuses it in
    /// another one. None: nobody noted it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
}

/// What is known of the claude.ai sign-in a saved session comes from. Claude Code is only let in
/// with one Anthropic finds recent enough (`renew.rs`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SignIn {
    /// When the user made it; None when nobody noted it (before this was, or not seen).
    pub at_ms: Option<i64>,
    /// When Anthropic asked for a more recent one: only a new sign-in helps from then on. The session
    /// goes on working for claude.ai itself.
    pub old_ms: Option<i64>,
    /// When the one quiet renewal it allows was tried (`renew::Try::Quiet`).
    pub quiet_ms: Option<i64>,
}

fn file(paths: &Paths, name: &str) -> PathBuf {
    paths.vault.join(name).join("web-session.json")
}

pub fn load(paths: &Paths, name: &str) -> Option<WebSession> {
    crate::kept::read(paths, &file(paths, name))
}

/// The session saved for `name`, for the browser of the Connector `client`: none when it was signed in
/// with another one.
pub fn load_for(paths: &Paths, name: &str, client: Option<&str>) -> Option<WebSession> {
    load(paths, name).filter(|s| theirs(s.client.as_deref(), client))
}

fn theirs(saved: Option<&str>, client: Option<&str>) -> bool {
    saved.zip(client).is_none_or(|(a, b)| a == b)
}

/// What the service asks of a saved session at each of its turns: all but its cookies.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Saved {
    pub sign_in: SignIn,
    pub client: Option<String>,
    /// When the browser stops taking it; None for one that lasts as long as the browser runs.
    ends_ms: Option<i64>,
}

type Read<T> = Mutex<std::collections::BTreeMap<PathBuf, (Stamp, Option<T>)>>;

/// What `read` finds in `file`, read again only when the file changed.
fn once<T: Clone>(all: &Read<T>, file: PathBuf, read: impl Fn(&str) -> Option<T>) -> Option<T> {
    let mut all = all.lock().unwrap();
    let now = stamp(&file);
    if let Some((_, v)) = all.get(&file).filter(|(at, _)| *at == now) {
        return v.clone();
    }
    let v = std::fs::read_to_string(&file).ok().and_then(|t| read(&t));
    all.insert(file, (now, v.clone()));
    v
}

static SAVED: Read<Saved> = Mutex::new(std::collections::BTreeMap::new());

pub fn saved(paths: &Paths, name: &str) -> Option<Saved> {
    once(&SAVED, file(paths, name), |t| {
        let s: WebSession = serde_json::from_str(t).ok()?;
        let ends: Vec<Option<i64>> = s
            .cookies
            .iter()
            .filter(|c| is_key(c))
            .map(cookie_end)
            .collect();
        Some(Saved {
            sign_in: s.sign_in,
            client: s.client,
            // The last of its keys.
            ends_ms: ends
                .into_iter()
                .collect::<Option<Vec<i64>>>()
                .and_then(|all| all.into_iter().max()),
        })
    })
}

/// Whether a claude.ai session the browser would still take is saved for `name`.
pub fn has(paths: &Paths, name: &str) -> bool {
    has_for(paths, name, None)
}

/// The same, in the browser of the Connector `client`.
pub fn has_for(paths: &Paths, name: &str, client: Option<&str>) -> bool {
    let now = crate::observe::now_ms();
    saved(paths, name)
        .is_some_and(|s| theirs(s.client.as_deref(), client) && s.ends_ms.is_none_or(|t| t > now))
}

/// The cookies that carry the session itself.
fn is_key(c: &Value) -> bool {
    matches!(
        c.get("name").and_then(Value::as_str),
        Some("sessionKey") | Some("sessionKeyV3")
    )
}

/// The date a cookie ends at (Unix ms), None for one that lasts as long as the browser runs.
fn cookie_end(c: &Value) -> Option<i64> {
    (c.get("session").and_then(Value::as_bool) != Some(true))
        .then(|| c.get("expirationDate").and_then(Value::as_f64))
        .flatten()
        .map(|s| (s * 1000.0) as i64)
}

pub fn save(paths: &Paths, name: &str, s: &WebSession) -> Result<()> {
    crate::store::private_dir(&paths.vault.join(name))?;
    let file = file(paths, name);
    let done = atomic_write(&file, &serde_json::to_value(s)?);
    SAVED.lock().unwrap().remove(&file);
    done
}

/// One change of a saved session at a time: a note about the old sign-in must not write over the new
/// one the browser has just reported.
static CHANGES: Mutex<()> = Mutex::new(());

/// Save the session the browser of the Connector `client` has for `name`. `fresh`: the user has just
/// signed in with it; else what is known of its sign-in stays.
pub fn keep(
    paths: &Paths,
    name: &str,
    email: String,
    cookies: Vec<Value>,
    client: Option<&str>,
    fresh: bool,
    now_ms: i64,
) -> Result<()> {
    let _one = CHANGES.lock().unwrap();
    let before = load(paths, name);
    // The DevTools do not say which browser it is: for the very same session, the one noted before.
    let same = before
        .as_ref()
        .filter(|s| same_session(&s.cookies, &cookies));
    let noted = same.and_then(|s| s.client.clone());
    let sign_in = if fresh {
        SignIn {
            at_ms: Some(now_ms),
            ..SignIn::default()
        }
    } else {
        before.map(|s| s.sign_in).unwrap_or_default()
    };
    save(
        paths,
        name,
        &WebSession {
            email,
            cookies,
            saved_at: now_ms,
            sign_in,
            client: client.map(str::to_string).or(noted),
        },
    )
}

/// Note something about the sign-in made at `at_ms` that `name`'s saved session comes from; nothing
/// when another one took its place meanwhile.
pub fn note(paths: &Paths, name: &str, at_ms: Option<i64>, change: impl FnOnce(&mut SignIn)) {
    let _one = CHANGES.lock().unwrap();
    let Some(mut s) = load(paths, name).filter(|s| s.sign_in.at_ms == at_ms) else {
        return;
    };
    let before = s.sign_in;
    change(&mut s.sign_in);
    if s.sign_in != before {
        let _ = save(paths, name, &s);
    }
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
    static SEEN: Read<String> = Mutex::new(std::collections::BTreeMap::new());
    let dir = crate::platform::extension_dir()?;
    once(&SEEN, dir.join("manifest.json"), |t| {
        let manifest: Value = serde_json::from_str(t).ok()?;
        manifest.get("version")?.as_str().map(str::to_string)
    })
}

/// What the browser side knows and is asked, shared by the daemon and the control endpoint.
#[derive(Default)]
pub struct WebHub {
    /// The Connector in charge, by the id it has in its browser: the one the commands go to, and
    /// whose claude.ai counts (`heard`). The other browsers where one is, with when each was last
    /// heard of: they are left alone.
    pub client: Option<String>,
    pub others: std::collections::BTreeMap<String, i64>,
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
    pub cic: crate::cic::Kept,
    pub cic_flow: Option<CicFlow>,
    /// The user moved Claude in Chrome to an account other than Claude Code's since the last
    /// switch: it is left there.
    pub cic_by_hand: bool,
    /// When the browser last reported its claude.ai session (0: not since the service started).
    pub captured_ms: i64,
    /// When the browser that is connected now first was (`seen`), and when one last closed.
    pub connected_ms: i64,
    pub left_ms: i64,
    /// Since when it is not heard of, as a wait for its answer found it.
    lost: Option<std::time::Instant>,
    /// When the Connector last said hello (its browser started, or the service did), and what it can
    /// do beyond the first ones' commands (`can`).
    pub hello_ms: i64,
    pub abilities: Vec<String>,
    /// The Connector's answers to the commands that carry an id, until they are taken.
    pub answers: std::collections::BTreeMap<i64, Value>,
    last_id: i64,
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
    /// A Claude Code sign-in renewal running or just ended (`renew.rs`), and the renewals to try again
    /// (by account).
    pub renew_flow: Option<crate::renew::Flow>,
    pub renew_pending: std::collections::BTreeMap<String, crate::cic::Pending>,
    /// Where claude.ai goes back, in the browser in charge, once the renewals under way are done, and the
    /// Connector asked to put it there (`renew::finish_batch`): kept until it says it did.
    pub renew_back: Option<crate::renew::Back>,
    /// What other browsers, closed in the middle, are still owed: put right when they are back. It holds
    /// nothing in the one in charge.
    pub owed: Vec<crate::renew::Back>,
    /// The way back the Connector says it has just done, and when (`WRITTEN_MS`).
    restored: Option<(i64, crate::renew::Back)>,
    pub restoring: Option<crate::renew::Restoring>,
    /// How many times it was asked.
    pub restores: u32,
    /// A service that stopped in the middle left it on another account: it goes back before anything
    /// else starts.
    pub restore_first: bool,
    /// The sign-in under way, by hand or renewed.
    pub signing: crate::login::Signing,
    /// The user signs accounts in, one after the other (`daemon/sitting.rs`).
    pub sitting: bool,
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

/// Chrome writes its cookies every 30 s, and as it ends; those changed while it ends can be lost (seen
/// with Chrome 158).
const WRITTEN_MS: i64 = 35_000;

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
        let until = self.seen_ms.max(self.left_ms);
        if let Some(s) = last.as_mut().filter(|s| until > s.at_ms) {
            s.at_ms = until;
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

    /// The Connector in charge asked or said something now.
    pub fn seen(&mut self, now_ms: i64) {
        // The computer's clock was set back: what was noted before is not ahead of now.
        for t in [
            &mut self.connected_ms,
            &mut self.hello_ms,
            &mut self.captured_ms,
        ] {
            *t = (*t).min(now_ms);
        }
        // A computer that slept is not a browser that closed: its Connector is the same.
        if !self.connected(now_ms) && self.left_ms >= self.hello_ms {
            self.connected_ms = now_ms;
        }
        self.seen_ms = now_ms;
    }

    /// Something came from the Connector `client`. Whether it is the one in charge: the first that
    /// comes is, and another one once it has left; one browser at a time, since a claude.ai session
    /// only works in the browser that signed in. The one where a renewal left claude.ai on another
    /// account takes its turn back, to put it right.
    pub fn heard(&mut self, client: &str, now_ms: i64) -> bool {
        if self.client.as_deref() != Some(client) {
            let alone = self.client.is_none() || !self.connected(now_ms);
            let owed = |b: &crate::renew::Back| b.client.as_deref() == Some(client);
            let due = self.owed.iter().any(owed) && self.free();
            if !(alone || due) {
                self.others.insert(client.to_string(), now_ms);
                return false;
            }
            self.take_charge(client, now_ms);
        }
        self.seen(now_ms);
        true
    }

    /// The Connector `client` is in charge from now on.
    pub fn take_charge(&mut self, client: &str, now_ms: i64) {
        self.others.remove(client);
        let owed = |b: &crate::renew::Back| b.client.as_deref() == Some(client);
        let theirs = |b: &mut crate::renew::Back| b.client.is_some() && !owed(b);
        self.owed.extend(self.renew_back.take_if(theirs));
        if self.renew_back.is_none() {
            let i = self.owed.iter().position(owed);
            self.renew_back = i.map(|i| self.owed.remove(i));
        }
        self.restore_first &= self.renew_back.is_some();
        // A Connector removed and added again has another id: what the former one was owed never comes.
        let extra = self.owed.len().saturating_sub(4);
        self.owed.drain(..extra);
        let Some(former) = self.client.replace(client.to_string()) else {
            return;
        };
        if former == client {
            return;
        }
        if self.connected(now_ms) {
            self.others.insert(former, self.seen_ms);
        }
        // What the former one was asked, and what is known of it, is not this one's.
        self.restores = 0;
        self.restored = None;
        self.queue.clear();
        self.answers.clear();
        self.abilities.clear();
        (self.browser, self.version, self.account, self.unknown_email) = (None, None, None, None);
        self.account_checked = false;
        (self.hello_ms, self.captured_ms) = (0, 0);
        self.restoring = None;
        // It is asked at once who it is.
        self.reload_asked = false;
        self.first_poll_ms = now_ms - 10_001;
        (self.connected_ms, self.seen_ms) = (now_ms, now_ms);
    }

    /// Whether the user's own sign-in to claude.ai in another browser may put it in charge: nothing is
    /// under way in this one.
    pub fn free(&self) -> bool {
        !self.sitting
            && self.renew_back.is_none()
            && self.restoring.is_none()
            && !self.renew_flow.as_ref().is_some_and(crate::renew::running)
            && !self.cic_flow.as_ref().is_some_and(moving)
            && self.signing.busy().is_none()
    }

    /// How many other browsers have a Connector connected now.
    pub fn elsewhere(&self, now_ms: i64) -> usize {
        let there = |t: &&i64| now_ms - **t < 45_000;
        self.others.values().filter(there).count()
    }

    /// claude.ai goes to `to` once what has the browser now is done: a renewal, which would put it back
    /// on the account it was on, or a sign-in by hand on its pages. False when nothing has it.
    pub fn goes_back_to(&mut self, to: &str) -> bool {
        if self.renew_back.is_none() && self.signing.busy().is_none() {
            return false;
        }
        let back = self.renew_back.take().unwrap_or(crate::renew::Back {
            account: self.account.clone(),
            client: self.client.clone(),
            moved: false,
        });
        self.renew_back = Some(crate::renew::Back {
            moved: back.moved || back.account.as_deref() != Some(to),
            account: Some(to.to_string()),
            client: back.client,
        });
        if let Some(f) = self
            .renew_flow
            .as_mut()
            .filter(|f| crate::renew::running(f))
        {
            f.follow = Some(to.to_string());
        }
        true
    }

    /// Its browser closed (the connection its native host waited on is gone).
    pub fn left(&mut self) {
        self.seen_ms = 0;
        self.left_ms = crate::observe::now_ms();
        self.stopped(self.left_ms);
    }

    /// The Connector was last there at `last_ms`. Its browser closed right after claude.ai went back? That
    /// may not have been written: it is looked at again once the browser is back, and nothing is left to do
    /// if it was.
    pub fn stopped(&mut self, last_ms: i64) {
        let soon = |(at, _): &mut (i64, _)| (last_ms - *at).abs() < WRITTEN_MS;
        let done = self.restored.take_if(soon);
        if let Some((_, back)) = done.filter(|_| self.renew_back.is_none()) {
            self.renew_back = Some(crate::renew::Back {
                moved: false,
                ..back
            });
        }
    }

    /// Whether the connected Connector knows a kind of commands (`web.hello`'s `can`).
    pub fn can(&self, what: &str) -> bool {
        self.abilities.iter().any(|a| a == what)
    }

    /// Whether a renewal may use the Connector now: it said who it is and what it sees of claude.ai
    /// (where claude.ai goes back afterwards), and does not reload itself for an update of its folder.
    /// One that stays silent about it is taken as it is after a minute.
    pub fn settled(&self, now_ms: i64, folder: Option<&str>) -> bool {
        if !self.connected(now_ms) {
            return false;
        }
        let current = folder.is_none() || self.version.as_deref() == folder;
        let said = self.hello_ms >= self.connected_ms && self.captured_ms >= self.hello_ms;
        (said && self.hello_ms > 0 && current) || now_ms - self.connected_ms > 60_000
    }

    /// Queue a command the Connector answers (`web.result` with its id).
    pub fn push(&mut self, mut command: Value) -> i64 {
        self.last_id = (self.last_id + 1).max(crate::observe::now_ms());
        command["id"] = json!(self.last_id);
        self.queue.push_back(command);
        self.last_id
    }

    #[cfg(test)]
    pub(crate) fn last_command(&self) -> i64 {
        self.last_id
    }

    /// The Connector's answer to a command, kept for whoever waits for it.
    pub fn answered(&mut self, id: i64, answer: Value) {
        if let Some(r) = self.restoring.take_if(|r| r.id == id) {
            // A switch may have sent it elsewhere meanwhile: it is asked again.
            self.restores = 0;
            if self.renew_back == r.back {
                let now = crate::observe::now_ms();
                self.restored = self.renew_back.take().map(|b| (now, b));
            }
            return;
        }
        self.answers.insert(id, answer);
        while self.answers.len() > 20 {
            self.answers.pop_first();
        }
    }

    /// The user has just signed `name` in to claude.ai: what waited for that may run at once, whatever
    /// else is under way and whichever account claude.ai was on before.
    pub fn signed_in(&mut self, name: &str, now_ms: i64) {
        let waits = |p: &crate::cic::Pending| p.cause.is_some_and(crate::cic::Cause::is_sign_in);
        self.notes
            .push_back(("web.signed_in".into(), json!({"account": name})));
        if let Some(p) = self
            .cic_pending
            .as_mut()
            .filter(|p| p.to == name && waits(p))
        {
            p.solved(now_ms);
        }
        if let Some(p) = self.renew_pending.get_mut(name).filter(|p| waits(p)) {
            p.solved(now_ms);
        }
    }

    /// Ask the browser to use `name`'s session (it saves its current one first).
    pub fn push_switch(&mut self, paths: &Paths, name: &str) -> Result<()> {
        let s = load_for(paths, name, self.client.as_deref()).with_context(|| {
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
        let session = load_for(paths, name, self.client.as_deref());
        let cookies = session.map(|s| s.cookies).unwrap_or_default();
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
        if load_for(paths, name, self.client.as_deref()).is_none() {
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

    /// Change what is kept of Claude in Chrome, written when it did change.
    pub fn keep_cic(&mut self, paths: &Paths, change: impl FnOnce(&mut crate::cic::Kept)) {
        let before = self.cic.clone();
        change(&mut self.cic);
        if self.cic != before {
            let _ = self.cic.save(paths);
        }
    }

    /// A session of Claude Code uses Claude in Chrome now, or did at that moment.
    pub fn cic_used(&mut self, paths: &Paths, at_ms: i64) {
        // Written every five minutes at most.
        if self.cic.used_ms.is_none_or(|t| at_ms - t > 300_000) {
            self.keep_cic(paths, |k| k.used_ms = Some(at_ms));
        }
        if let Some(p) = self.cic_pending.as_mut() {
            p.called(crate::observe::now_ms());
        }
    }

    /// claude.ai is on `name` (None: signed out, or on an account that is not in the list). Outside a move, a Claude
    /// in Chrome that follows it went along: like one moved by hand, it stays there until the next switch.
    pub fn went_along(&mut self, paths: &Paths, name: Option<&str>) {
        let ours = self.cic_flow.as_ref().is_some_and(moving)
            || self.renew_flow.as_ref().is_some_and(crate::renew::running)
            || self.renew_back.is_some()
            || self.restoring.is_some();
        if self.cic.follows_site && !ours && self.cic.account.as_deref() != name {
            self.keep_cic(paths, |k| k.account = name.map(str::to_string));
            self.cic_by_hand = true;
        }
    }

    /// Another switch came since a move to `name` began.
    fn goes_elsewhere(&self, name: &str) -> bool {
        self.cic_pending.as_ref().is_some_and(|p| p.to != name)
    }

    /// Another switch came before Claude in Chrome was signed out: its own move goes on from here.
    fn overtaken(&mut self, paths: &Paths) {
        if let Some(back) = self.cic_flow.take().and_then(|f| f.restore) {
            let _ = self.push_switch(paths, &back);
        }
        self.queue.push_back(json!({"type": "cic_cleanup"}));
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
            self.keep_cic(paths, |k| k.account = Some(flow.to.clone()));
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

/// Queue a command the Connector answers; its id.
pub fn push(web: &Arc<Mutex<WebHub>>, command: Value) -> i64 {
    web.lock().unwrap().push(command)
}

/// The answer to a command, when it has come. An error once the browser is gone, or closed since the
/// command was sent, even if it is back. A computer that slept is not a browser that closed: it has a
/// few seconds to be heard again.
pub fn take_answer(web: &Arc<Mutex<WebHub>>, id: i64) -> Result<Option<Value>> {
    let mut hub = web.lock().unwrap();
    if let Some(a) = hub.answers.remove(&id) {
        return Ok(Some(a));
    }
    // A command's id is when it was sent (`push`).
    let mut gone = hub.left_ms >= id || hub.seen_ms == 0;
    if hub.connected(crate::observe::now_ms()) {
        hub.lost = None;
    } else {
        let since = *hub.lost.get_or_insert_with(std::time::Instant::now);
        gone |= since.elapsed() > std::time::Duration::from_secs(5);
    }
    if gone {
        anyhow::bail!("not connected to Chrome: the browser closed");
    }
    Ok(None)
}

/// Send the Connector a command and wait for its answer.
pub fn ask(web: &Arc<Mutex<WebHub>>, command: Value, within: std::time::Duration) -> Result<Value> {
    let id = push(web, command);
    let start = std::time::Instant::now();
    loop {
        match take_answer(web, id) {
            Ok(Some(a)) => return Ok(a),
            Ok(None) if start.elapsed() < within => {}
            r => {
                // Not done later, once nobody waits for it.
                web.lock().unwrap().queue.retain(|c| c["id"] != id);
                r?;
                anyhow::bail!("the Connector did not answer in time");
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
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
    let fresh = !load(paths, &name).is_some_and(|s| same_session(&s.cookies, &cookies));
    keep(paths, &name, email, cookies, None, fresh, now_ms)?;
    Ok(Some(name))
}

/// The session in place is kept before the browser leaves it: one that could not be saved would be lost.
const KEPT_FIRST: &str = "claude.ai's session could not be saved: nothing was changed";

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
            cdp_capture(cdp, &paths, now).context(KEPT_FIRST)?;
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
            cdp_capture(cdp, &paths, crate::observe::now_ms()).context(KEPT_FIRST)?;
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
    let follows = {
        let hub = web.lock().unwrap();
        if hub.cic_flow.as_ref().is_some_and(moving) {
            anyhow::bail!("Claude in Chrome is already being moved");
        }
        hub.cic.follows_site
    };
    if ways.is_empty() {
        if !by_user {
            anyhow::bail!("no way to move Claude in Chrome now");
        }
        // Where Claude in Chrome follows claude.ai, putting claude.ai back would take it back too.
        web.lock()
            .unwrap()
            .push_cic(paths, name, keep_web || follows, now_ms, by_user)?;
        // Once claude.ai carries the account.
        open_options(paths, std::time::Duration::from_millis(1500));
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
        let mut moved = None;
        let to = (name.as_str(), email.as_str());
        let overtaken = || !by_user && web.lock().unwrap().goes_elsewhere(&name);
        // Its Log out is pressed for somebody who asked, or for a session that needs it.
        let used = || web.lock().unwrap().cic.used(crate::observe::now_ms());
        let sign_out = || by_user || (used() && !overtaken());
        for way in &ways {
            if !current(&web, id) {
                return;
            }
            let r = match way {
                crate::cic::Way::DevTools => {
                    devtools_move(&web, &paths, to, keep_web, &sign_out, now_ms)
                }
                crate::cic::Way::Access => access_move(&web, &paths, id, to, keep_web, &sign_out),
            };
            match r {
                Ok(how) => {
                    moved = Some(how);
                    break;
                }
                Err(e) => {
                    let e = format!("{e:#}");
                    causes.push(crate::cic::cause(&e));
                    if overtaken() {
                        web.lock().unwrap().overtaken(&paths);
                        return;
                    }
                    errors.push(match way {
                        crate::cic::Way::DevTools => format!("DevTools: {e}"),
                        crate::cic::Way::Access => e,
                    });
                }
            }
        }
        let ok = moved.is_some();
        let left = errors.iter().any(|e| e.contains(crate::a11y::LEFT));
        let mut cause = (!ok).then(|| crate::cic::worst(&causes));
        if matches!(cause, Some(Cause::Chrome | Cause::Other))
            && !left
            && crate::cdp::cic_installed() == Some(false)
        {
            cause = Some(Cause::Absent);
        }
        let mut hub = web.lock().unwrap();
        if hub
            .cic_flow
            .as_ref()
            .is_some_and(|f| f.id == id && moving(f))
        {
            hub.queue.push_back(json!({"type": "cic_stop"}));
            if left || matches!(moved, Some(Moved::Followed | Moved::SignedIn)) {
                let follows = moved == Some(Moved::Followed);
                hub.keep_cic(&paths, |k| k.follows_site = follows);
                if let Some(f) = hub.cic_flow.as_mut().filter(|_| follows) {
                    // Put back, it would take Claude in Chrome with it.
                    f.restore = None;
                }
            }
            let error = (!ok).then(|| errors.join("; "));
            hub.end_cic(&paths, ok, error, cause);
            if moved == Some(Moved::SignedIn) {
                let note = json!({"account": name, "by_user": by_user});
                hub.notes.push_back(("cic.signed_out".into(), note));
            }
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

/// What a Connector says it can do (`web.hello`) when it answers `cic_look`.
const LOOK: &str = "look";
/// Its options opened beside another claude.ai than the one the Connector is on.
const ELSEWHERE: &str = "Claude in Chrome's options opened in another profile of the browser";

/// Open Claude in Chrome's options in the browser Claude Bascule works with, after `wait`. Chrome does not let
/// an extension open another extension's page: the service opens it itself.
fn open_options(paths: &Paths, wait: std::time::Duration) {
    let browser_id =
        crate::platform::chosen_browser(paths).map_or("chrome".to_string(), |b| b.id.clone());
    let _ = crate::alive::spawn("options page", move || {
        std::thread::sleep(wait);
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
    (name, email): (&str, &str),
    keep_web: bool,
    sign_out: &dyn Fn() -> bool,
) -> Result<Moved> {
    // The Connector does one thing after the other: once it answers, the pages of the move before are closed (this
    // one's would have gone with them).
    let sees = |secs: u64| {
        let wait = std::time::Duration::from_secs(secs);
        ask(web, json!({"type": "cic_look"}), wait)
    };
    let knows = web.lock().unwrap().can(LOOK) && sees(8).is_ok();
    open_options(paths, std::time::Duration::ZERO);
    let launcher = crate::platform::chosen_browser(paths).map(|b| b.exe);
    // Its own page says first whom it is signed in with: on the account, nothing is touched.
    let who = crate::a11y::look_cic(email, launcher.as_deref())?;
    // In another profile of the browser, it is another Claude in Chrome.
    if knows && sees(8).is_ok_and(|a| a["ok"] == false) {
        anyhow::bail!(ELSEWHERE);
    }
    if who == Who::Target {
        return Ok(Moved::Already);
    }
    if !current(web, id) {
        anyhow::bail!("cancelled");
    }
    web.lock().unwrap().begin_cic(paths, name, keep_web, id);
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
    let moved = crate::a11y::resign_cic(email, launcher.as_deref(), sign_out, |stage| {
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
    })?;
    // It had not said where it was: it may have been there before claude.ai was.
    Ok(match moved {
        Moved::Followed if who == Who::Unnamed => Moved::Already,
        m => m,
    })
}

/// A move through Chrome's DevTools, on a connection Chrome already allowed (never a new one):
/// claude.ai's session is set and put back by the protocol itself, Claude in Chrome's buttons are
/// pressed in its pages.
fn devtools_move(
    web: &Arc<Mutex<WebHub>>,
    paths: &Paths,
    (name, email): (&str, &str),
    keep_web: bool,
    sign_out: &dyn Fn() -> bool,
    now_ms: i64,
) -> Result<Moved> {
    let handle = web.lock().unwrap().cdp.clone();
    let mut guard = handle.lock().unwrap();
    if !guard.as_mut().is_some_and(|c| c.alive()) {
        *guard = crate::cdp::Cdp::existing(paths);
    }
    let r = (|| -> Result<Moved> {
        let cdp = guard.as_mut().context("not connected to Chrome")?;
        // The browser's current session is kept for its account first.
        if let Some(current) = cdp_capture(cdp, paths, now_ms).context(KEPT_FIRST)? {
            let mut hub = web.lock().unwrap();
            hub.account = Some(current);
            hub.account_checked = false;
        }
        let before = cdp.session_cookies()?;
        let mut changed = false;
        // Only once Claude in Chrome's page said that it is on another account.
        let moved = cdp.resign_claude_in_chrome(email, sign_out, |cdp| {
            let session = load(paths, name).with_context(|| {
                format!("no claude.ai session saved for {name}: sign it in in the browser once")
            })?;
            let target: Vec<Value> = session
                .cookies
                .iter()
                .map(crate::cdp::from_extension)
                .collect();
            changed = true;
            cdp.set_session(&target)?;
            // Signed out, Claude in Chrome could not be signed in again without it.
            let who = cdp.claude_account()?;
            if !who.is_some_and(|w| w.eq_ignore_ascii_case(email)) {
                anyhow::bail!("claude.ai did not accept it: {email}'s saved session has expired");
            }
            Ok(())
        });
        let stays = match &moved {
            Ok(how) => keep_web || *how == Moved::Followed,
            Err(_) => false,
        };
        if changed && !stays {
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
    fn a_saved_session_ends_with_its_cookies() {
        let root = std::env::temp_dir().join(format!("bascule-web-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut p = Paths::from_env();
        p.vault = root.clone();
        let now = crate::observe::now_ms();
        let day = 86_400_000;
        let put = |name: &str, end: Option<i64>| {
            let key = match end {
                Some(e) => {
                    json!({"name": "sessionKey", "value": "k", "expirationDate": e as f64 / 1000.0})
                }
                None => json!({"name": "sessionKey", "value": "k", "session": true}),
            };
            let cookies = vec![key, json!({"name": "lastActiveOrg", "value": "o"})];
            keep(&p, name, String::new(), cookies, None, false, now).unwrap();
        };
        assert!(!has(&p, "none"));
        put("lasts", Some(now + 20 * day));
        assert!(has(&p, "lasts"));
        // Its cookie's date passed: the browser would refuse it.
        put("over", Some(now - day));
        assert!(!has(&p, "over"));
        put("session", None);
        assert!(has(&p, "session"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn what_is_known_of_a_sign_in_stays_until_the_next_one() {
        let root = std::env::temp_dir().join(format!("bascule-web-known-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut p = Paths::from_env();
        p.vault = root.clone();
        let cookies = |v: &str| vec![json!({"name": "sessionKey", "value": v, "session": true})];
        let known = || load(&p, "a").unwrap().sign_in;
        // Written before this was noted.
        crate::store::private_dir(&root.join("a")).unwrap();
        atomic_write(
            &root.join("a/web-session.json"),
            &json!({"email": "a@x.io", "cookies": cookies("k1"), "saved_at": 1}),
        )
        .unwrap();
        assert_eq!(known(), SignIn::default());
        note(&p, "a", None, |s| s.old_ms = Some(5));
        assert_eq!(known().old_ms, Some(5));
        // claude.ai changed the key on its own: nothing new is known.
        keep(&p, "a", "a@x.io".into(), cookies("k2"), None, false, 6).unwrap();
        assert_eq!(known().old_ms, Some(5));
        // The user signed in.
        keep(&p, "a", "a@x.io".into(), cookies("k3"), None, true, 7).unwrap();
        assert_eq!(
            known(),
            SignIn {
                at_ms: Some(7),
                ..SignIn::default()
            }
        );
        // What a try with the former sign-in found out says nothing of this one, whose cookies stay.
        note(&p, "a", None, |s| s.old_ms = Some(8));
        assert_eq!(known().old_ms, None);
        assert_eq!(load(&p, "a").unwrap().cookies, cookies("k3"));
        note(&p, "a", Some(7), |s| s.quiet_ms = Some(9));
        assert_eq!(known().quiet_ms, Some(9));
        note(&p, "nobody", None, |s| s.old_ms = Some(8));
        assert!(load(&p, "nobody").is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_connectors_answers_reach_who_asked() {
        let web: Arc<Mutex<WebHub>> = Default::default();
        web.lock().unwrap().seen_ms = crate::observe::now_ms();
        let there = web.clone();
        let connector = std::thread::spawn(move || {
            for _ in 0..100 {
                let next = there.lock().unwrap().queue.pop_front();
                if let Some(c) = next {
                    let id = c["id"].as_i64().unwrap();
                    there
                        .lock()
                        .unwrap()
                        .answered(id, json!({"ok": true, "for": c["type"]}));
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        });
        let secs = std::time::Duration::from_secs(5);
        let a = ask(&web, json!({"type": "x"}), secs).unwrap();
        assert_eq!(a["for"], "x");
        connector.join().unwrap();
        // Nobody answers: the command is taken back.
        let e = ask(&web, json!({"type": "y"}), std::time::Duration::ZERO).unwrap_err();
        assert_eq!(crate::cic::cause(&e.to_string()), crate::cic::Cause::Slow);
        assert!(web.lock().unwrap().queue.is_empty());
        // The browser closed: said at once, even when it is back before anybody looked.
        let closed = |e: anyhow::Error| e.to_string().contains("the browser closed");
        let id = push(&web, json!({"type": "z"}));
        {
            let mut hub = web.lock().unwrap();
            hub.left_ms = id;
            hub.seen(crate::observe::now_ms());
        }
        assert!(closed(take_answer(&web, id).unwrap_err()));
        web.lock().unwrap().left();
        assert!(closed(ask(&web, json!({"type": "z"}), secs).unwrap_err()));
        // The computer slept for an hour: the browser is still there, and says so in a moment.
        let id = {
            let mut hub = web.lock().unwrap();
            hub.seen_ms = crate::observe::now_ms() - 3_600_000;
            hub.left_ms = 0;
            hub.push(json!({"type": "z"}))
        };
        assert!(take_answer(&web, id).unwrap().is_none());
        web.lock().unwrap().seen(crate::observe::now_ms());
        assert!(take_answer(&web, id).unwrap().is_none());
        // Two commands in the same millisecond have two ids.
        let mut hub = web.lock().unwrap();
        assert_ne!(hub.push(json!({})), hub.push(json!({})));
    }

    #[test]
    fn a_renewal_waits_until_the_connector_said_what_it_sees() {
        let now = 1_000_000;
        let mut hub = WebHub::default();
        assert!(!hub.settled(now, None), "not connected");
        hub.seen(now - 2_000);
        hub.seen(now);
        assert_eq!(hub.connected_ms, now - 2_000);
        assert!(!hub.settled(now, Some("1.0")), "no hello yet");
        hub.hello_ms = now - 1_000;
        hub.version = Some("1.0".into());
        assert!(
            !hub.settled(now, Some("1.0")),
            "claude.ai's account not known"
        );
        hub.captured_ms = now - 500;
        assert!(hub.settled(now, Some("1.0")));
        assert!(!hub.settled(now, Some("1.1")), "about to reload itself");
        // It never says: taken as it is after a minute, while it is connected.
        hub.seen(now + 30_000);
        hub.seen(now + 61_000);
        assert!(hub.settled(now + 61_000, Some("1.1")));
        assert!(!hub.settled(now + 200_000, Some("1.1")));
        // The browser closed and opened again: what it said before counts no more.
        hub.left();
        assert!(!hub.settled(now + 61_000, Some("1.0")));
        hub.seen(now + 70_000);
        assert!(!hub.settled(now + 71_000, Some("1.0")));
        hub.hello_ms = now + 71_000;
        hub.captured_ms = now + 72_000;
        assert!(hub.settled(now + 72_000, Some("1.0")));
    }

    #[test]
    fn a_new_claude_ai_session_frees_what_waited_for_it() {
        let mut hub = WebHub::default();
        let mut p = crate::cic::Pending::new("a", 0);
        p.failed(crate::cic::Cause::SignIn, "x", 0);
        hub.cic_pending = Some(p.clone());
        p.failed(crate::cic::Cause::Reauth, "x", 0);
        hub.renew_pending.insert("a".into(), p);
        hub.signed_in("b", 5);
        assert_eq!(hub.renew_pending["a"].next_ms, None);
        hub.signed_in("a", 5);
        assert_eq!(hub.renew_pending["a"].next_ms, Some(5));
        assert_eq!(hub.cic_pending.unwrap().next_ms, Some(5));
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

    #[test]
    fn one_browser_is_in_charge_at_a_time() {
        let mut hub = WebHub::default();
        let at = |s: i64| 1_000_000 + s * 1_000;
        assert!(hub.heard("a", at(1)));
        hub.hello_ms = at(1);
        hub.account = Some("x".into());
        // The second one is known of, and left alone.
        assert!(!hub.heard("b", at(2)));
        assert_eq!(
            (hub.elsewhere(at(2)), hub.client.as_deref()),
            (1, Some("a"))
        );
        assert_eq!(hub.account.as_deref(), Some("x"));
        // The first one closes in the middle of a renewal: the second takes over. What was for the first
        // is not for it, and what the first is owed holds nothing there.
        let owed = crate::renew::Back {
            account: Some("x".into()),
            client: Some("a".into()),
            moved: false,
        };
        hub.renew_back = Some(owed.clone());
        hub.queue.push_back(json!({"type": "switch"}));
        hub.left();
        assert!(hub.heard("b", at(3)));
        assert!(hub.queue.is_empty() && hub.account.is_none() && hub.hello_ms == 0);
        assert!(hub.renew_back.is_none() && hub.free() && !hub.goes_back_to("y"));
        // The first one is back: not in the middle of what the second one does, then at once.
        hub.sitting = true;
        assert!(!hub.heard("a", at(4)));
        hub.sitting = false;
        assert!(hub.heard("a", at(5)));
        assert_eq!(hub.client.as_deref(), Some("a"));
        assert_eq!((hub.renew_back.clone(), hub.owed.len()), (Some(owed), 0));
        // The same browser again, after a sleep: nothing is asked of it anew.
        hub.left_ms = at(4);
        hub.hello_ms = at(6);
        hub.seen(at(9_000));
        assert_eq!(hub.connected_ms, at(5));
    }

    /// The browser closes as claude.ai goes back: what it says it did may not be on its disk.
    #[test]
    fn a_way_back_done_as_the_browser_closes_is_done_again() {
        let back = crate::renew::Back {
            account: Some("x".into()),
            client: Some("a".into()),
            moved: false,
        };
        for (later_ms, again) in [(1_000, true), (WRITTEN_MS + 1_000, false)] {
            let mut hub = WebHub::default();
            hub.heard("a", crate::observe::now_ms());
            hub.renew_back = Some(back.clone());
            hub.restoring = Some(crate::renew::Restoring {
                id: 7,
                since_ms: 0,
                back: Some(back.clone()),
            });
            hub.answered(7, json!({"ok": true}));
            assert!(hub.renew_back.is_none());
            hub.restored.as_mut().unwrap().0 -= later_ms;
            hub.left();
            assert_eq!(hub.renew_back.as_ref(), again.then_some(&back));
        }
    }

    /// The network puts the clock right by an hour: the Connector is as known as before.
    #[test]
    fn a_clock_set_back_does_not_hold_the_connector() {
        let mut hub = WebHub::default();
        let t = 1_800_000_000_000;
        hub.heard("a", t);
        (hub.hello_ms, hub.captured_ms) = (t + 100, t + 200);
        assert!(hub.settled(t + 1_000, None));
        let t = t - 3_600_000;
        hub.heard("a", t);
        hub.captured_ms = t + 10;
        assert!(hub.settled(t + 1_000, None));
    }

    #[test]
    fn a_session_serves_in_its_own_browser_only() {
        let root = std::env::temp_dir().join(format!("bascule-web-client-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut p = Paths::from_env();
        p.vault = root.clone();
        let key = |v: &str| vec![json!({"name": "sessionKey", "value": v, "session": true})];
        keep(&p, "x", "x@x.io".into(), key("k"), Some("a"), false, 1).unwrap();
        assert!(has_for(&p, "x", Some("a")) && has(&p, "x"));
        assert!(!has_for(&p, "x", Some("b")));
        assert!(load_for(&p, "x", Some("b")).is_none());
        // Seen again through the DevTools, it is still that browser's; another one may be this one's.
        keep(&p, "x", "x@x.io".into(), key("k"), None, false, 1).unwrap();
        assert!(!has_for(&p, "x", Some("b")));
        keep(&p, "x", "x@x.io".into(), key("k2"), None, false, 1).unwrap();
        assert!(has_for(&p, "x", Some("b")));
        let mut hub = WebHub::default();
        hub.heard("b", 1_000);
        keep(&p, "x", "x@x.io".into(), key("k3"), Some("a"), false, 1).unwrap();
        assert!(hub.push_switch(&p, "x").is_err() && hub.queue.is_empty());
        let _ = std::fs::remove_dir_all(root);
    }
}
