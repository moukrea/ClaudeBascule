//! claude.ai in the browser: the "Claude Bascule Connector" extension reports the claude.ai session
//! of the browser (its cookies) and applies the one the service asks for, through the native
//! messaging host (`bascule` started by the browser). Each account's web session lives next to
//! its tokens in the vault (`web-session.json`, private), and is never logged or printed.

use crate::config::AccountList;
use crate::kept::{stamp, Stamp};
use crate::paths::Paths;
use crate::store::atomic_write;
use crate::sync::Mutex;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;

pub(crate) mod moves;

pub use moves::{moving, CicFlow, MOVE};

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
    /// When claude.ai asked a renewal that ran by itself for a check that a person is there: the next one is theirs.
    pub check_ms: Option<i64>,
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

/// One nobody noted the browser of may be any one's, except a Flatpak browser's (`control::client`): it has
/// to show one of them first (`adopt`).
fn theirs(saved: Option<&str>, client: Option<&str>) -> bool {
    match (saved, client) {
        (Some(a), Some(b)) => a == b,
        (None, Some(b)) => !b.contains('/'),
        (_, None) => true,
    }
}

/// The browser of the Connector `client` has shown a saved session: those that were saved the same way, before
/// browsers had a name, are its own. So are, for a Flatpak browser's, those up to 0.20.0 saved under the id it
/// gives itself, without its app's name.
pub fn adopt(paths: &Paths, list: &AccountList, client: &str) {
    let bare = client.split_once('/').map(|(_, id)| id);
    let its = |s: &WebSession| s.client.is_none() || s.client.as_deref() == bare;
    let _one = CHANGES.lock().unwrap();
    for a in &list.accounts {
        if let Some(mut s) = load(paths, &a.name).filter(its) {
            s.client = Some(client.to_string());
            let _ = save(paths, &a.name, &s);
        }
    }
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
    // Which browser it is may not be known: for the very same session, the one noted before.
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

/// Whether `now` holds the session `saved`, with every key it has: half of one, left by a change that was cut
/// short, says nothing of the whole.
pub fn whole_session(saved: &[Value], now: &[Value]) -> bool {
    let mut keys = saved.iter().filter(|c| is_key(c)).peekable();
    keys.peek().is_some()
        && keys.all(|k| {
            let same = |c: &&Value| c["name"] == k["name"] && c["value"] == k["value"];
            now.iter().any(|c| same(&c))
        })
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
    /// When a Connector was first heard, whichever it was.
    first_heard_ms: Option<i64>,
    /// Commands for the extension, taken by `web.next`.
    pub queue: VecDeque<Value>,
    /// Last time the extension asked for commands (it does so constantly while connected).
    pub seen_ms: i64,
    /// When the Connector was last there, and in which browser, as `web-seen.json` has it, once read.
    pub seen_before: Option<Option<Seen>>,
    /// Since when the browser Claude Bascule works with has been open, where that is looked at (Linux).
    pub open_since_ms: Option<i64>,
    /// The browser's process the Connector in charge runs in (Linux).
    pub browser_pid: Option<u32>,
    pub browser: Option<String>,
    pub version: Option<String>,
    /// A reload was asked of an extension that polled without saying hello (once per service run).
    pub reload_asked: bool,
    /// The folder version an older Connector was asked to reload for (once per version).
    pub reload_for: Option<String>,
    /// When the browser first polled this service (a fresh extension says hello right away).
    pub first_poll_ms: i64,
    /// The account claude.ai is signed in with in that browser: None when it is signed out, or on an account
    /// outside the list or not known (`signed_in`).
    pub account: Option<String>,
    pub signed_in: bool,
    /// claude.ai itself named `account` (its email), rather than a guess from the session cookies.
    pub account_checked: bool,
    /// The email of a session that is not one of the listed accounts.
    pub unknown_email: Option<String>,
    pub last_error: Option<String>,
    /// Events for the log, taken by the daemon.
    pub notes: VecDeque<(String, Value)>,
    /// Where Claude in Chrome is, and what it and claude.ai owe across restarts (`keep_cic` changes it).
    pub cic: crate::cic::Kept,
    /// A move of Claude in Chrome in progress, or just ended.
    pub cic_flow: Option<CicFlow>,
    /// The account claude.ai let Claude in Chrome in with while that move ran (`let_in`).
    pub was_let_in: Option<String>,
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
    /// The browser's accessibility for unattended moves (`a11y::Access`), and what the system said when
    /// something is missing.
    pub a11y_state: String,
    pub a11y_error: Option<String>,
    /// Developer mode was turned off in the browser, which stopped the Connector
    /// (`opener::developer_off`).
    pub developer_off: bool,
    /// The user asked for the browser to start again (`daemon/reach.rs`).
    pub restarting: bool,
    /// The move Claude in Chrome still owes, and why it is not running now (`cic::Decision::Hold`):
    /// shown in the window, nothing is asked.
    pub cic_pending: Option<crate::cic::Pending>,
    pub cic_hold: Option<crate::cic::Wait>,
    /// Since when a session's call waits for it, and when it last said so.
    calls: Option<(i64, i64)>,
    /// Whether it is in this browser, when the browser's files say so (looked at in the background).
    pub cic_here: Option<bool>,
    /// The pages of the move under way that another Connector saw, in its own profile (`strays`).
    pub strayed: Vec<String>,
    /// The program that was in front when a page of a move opened (`a11y::front`), and when: it is there again once
    /// that page is closed.
    pub front: Option<(i32, i64)>,
    /// The same for claude.ai (`cic::site`), and whether it goes there now.
    pub web_pending: Option<crate::cic::Pending>,
    pub web_hold: Option<crate::cic::Wait>,
    pub web_goes: bool,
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
            // Right after a start, the one that was in charge has the first turn: it is about to be heard.
            let former = (self.cic.client.as_deref()).is_some_and(|c| c != client);
            let first = *self.first_heard_ms.get_or_insert(now_ms);
            let alone = match self.client {
                None => !former || (now_ms - first).abs() > 15_000,
                Some(_) => !self.connected(now_ms),
            };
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
        (self.account_checked, self.signed_in) = (false, false);
        self.browser_pid = None;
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
            ..Default::default()
        });
        self.renew_back = Some(crate::renew::Back {
            moved: back.moved || back.account.as_deref() != Some(to),
            account: Some(to.to_string()),
            client: back.client,
            untouched: false,
        });
        true
    }

    /// Its browser closed (the connection its native host waited on is gone). What it was asked is worked out
    /// again when it is back: Claude Code may be elsewhere by then.
    pub fn left(&mut self) {
        self.seen_ms = 0;
        self.browser_pid = None;
        self.queue.clear();
        self.left_ms = crate::observe::now_ms();
        self.stopped(self.left_ms);
        // It goes back before anything else starts there: an account outside the list has no other copy.
        self.restore_first |= self.renew_back.is_some();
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
        if self.restoring.as_ref().is_some_and(|r| r.id == id) {
            self.restores = 0;
            // claude.ai is on a session that could not be saved, and has no other copy: it stays on it, and
            // is asked again after a while (`Daemon::batch_tick`).
            if answer["ok"] == false {
                return;
            }
            // A switch may have sent it elsewhere meanwhile: it is asked again.
            if self
                .restoring
                .take()
                .is_some_and(|r| r.back == self.renew_back)
            {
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
        let waits = |p: &crate::cic::Pending| {
            p.wait == Some(crate::cic::Wait::SignIn)
                || p.cause.is_some_and(crate::cic::Cause::is_sign_in)
        };
        self.notes
            .push_back(("web.signed_in".into(), json!({"account": name})));
        let owed = (self.cic_pending.iter_mut()).chain(self.web_pending.iter_mut());
        let owed = owed.filter(|p| p.to == name);
        for p in owed.chain(self.renew_pending.get_mut(name)) {
            if waits(p) {
                p.solved(now_ms);
            }
        }
    }

    // ---- where claude.ai is ------------------------------------------------------------------

    /// Where claude.ai is in the browser, as last said.
    pub fn seat(&self) -> crate::cic::Seat {
        use crate::cic::Seat;
        match &self.account {
            _ if self.captured_ms == 0 => Seat::Unknown,
            Some(name) => Seat::On(name.clone()),
            None if self.signed_in => Seat::Other,
            None => Seat::Out,
        }
    }

    /// Something is about to put claude.ai on another account for a moment: where it goes back is what the
    /// first of them found, in this browser.
    pub fn goes_back(&mut self) {
        let here = |b: &crate::renew::Back| b.client.is_none() || b.client == self.client;
        if !self.renew_back.as_ref().is_some_and(here) {
            self.renew_back = Some(crate::renew::Back {
                account: self.account.clone(),
                client: self.client.clone(),
                moved: false,
                untouched: true,
            });
        }
    }

    /// A page opens, or claude.ai changes, from here on: it does go back.
    pub fn touches(&mut self) {
        if let Some(b) = self.renew_back.as_mut() {
            b.untouched = false;
        }
    }

    /// claude.ai stays on `name` once what has the browser is done, and the user's pages are loaded with it.
    fn stays(&mut self, name: &str) {
        self.goes_back();
        if let Some(b) = self.renew_back.as_mut() {
            b.moved |= b.account.as_deref() != Some(name);
            b.account = Some(name.to_string());
        }
    }

    /// The user put claude.ai on `name` themselves (None: outside the list), Claude Code being on `active`: it
    /// stays there until the next switch.
    pub fn put_by_hand(&mut self, paths: &Paths, active: Option<&str>) {
        (self.web_pending, self.web_hold) = (None, None);
        self.keep_cic(paths, |k| {
            k.web_asked = None;
            k.web_for = active.map(str::to_string);
        });
    }

    /// claude.ai is on `name` (None: signed out, or outside the list). Unless that is ours, a Claude in Chrome that
    /// follows it went along: like one moved by hand, it stays there until the next switch. `active` says Claude
    /// Code's account.
    pub fn went_along(
        &mut self,
        paths: &Paths,
        name: Option<&str>,
        active: impl Fn() -> Option<String>,
    ) {
        let ours = self.cic_flow.as_ref().is_some_and(moving)
            || self.renew_flow.as_ref().is_some_and(crate::renew::running)
            || self.renew_back.is_some()
            || self.restoring.is_some()
            || self.web_goes;
        if ours || !self.cic.follows_site || self.cic.account.as_deref() == name {
            return;
        }
        let active = active();
        self.keep_cic(paths, |k| {
            if name != active.as_deref() {
                k.stays_by_hand(active.as_deref().unwrap_or_default());
            }
            k.account = name.map(str::to_string);
            // Its own page did not say so.
            (k.out, k.other, k.guessed) = (false, name.is_none(), name.is_some());
        });
    }

    /// Something changed that may let what is owed go on.
    pub fn nudge(&mut self, now_ms: i64) {
        let owed = (self.cic_pending.iter_mut()).chain(self.web_pending.iter_mut());
        for p in owed.chain(self.renew_pending.values_mut()) {
            p.nudge(now_ms);
        }
    }

    // ---- Claude in Chrome ----------------------------------------------------------------------

    /// Change what is kept of Claude in Chrome, written at once when it did change.
    pub fn keep_cic(&mut self, paths: &Paths, change: impl FnOnce(&mut crate::cic::Kept)) {
        let before = self.cic.clone();
        change(&mut self.cic);
        if self.cic != before {
            if let Err(e) = self.cic.save(paths) {
                let e = json!({"where": "claude-in-chrome", "error": format!("{e:#}")});
                self.notes.push_back(("error".into(), e));
            }
        }
    }

    /// The Connector of another profile has a page of a move in front of it: it opened there for the one in charge.
    pub fn strays(&mut self, page: &str) {
        let its = |f: &CicFlow| moving(f) && page.contains(&format!("={}-", f.id));
        if self.cic_flow.as_ref().is_some_and(its) && self.strayed.len() < 20 {
            self.strayed.push(page.chars().take(200).collect());
        }
    }

    /// The move `id` is still the one in progress (not cancelled, not timed out).
    fn moves(&self, id: i64) -> bool {
        self.cic_flow
            .as_ref()
            .is_some_and(|f| f.id == id && moving(f))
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

    /// A call of a session waits for Claude in Chrome, now.
    pub fn call_waits(&mut self, now_ms: i64) {
        let since = self.pressing(now_ms).map_or(now_ms, |ms| now_ms - ms);
        self.calls = Some((since, now_ms));
        if let Some(p) = self.cic_pending.as_mut() {
            p.hurry(now_ms);
        }
    }

    /// For how long a session's call has waited for it, when one does.
    pub fn pressing(&self, now_ms: i64) -> Option<i64> {
        let (since, last) = self.calls?;
        ((now_ms - last).abs() < 3_000).then_some(now_ms - since)
    }

    /// claude.ai asks for a check that a person is there (a captcha), on the consent page of the move in progress: that
    /// page is theirs from now on, and they are told. Written down at once: whatever ends this move, the next one to
    /// that account waits for them. Not on the way back to the former account, which nobody asked for: it is given up.
    pub(crate) fn checks(&mut self, paths: &Paths) {
        let its = self.cic_flow.as_mut();
        let Some(f) = its.filter(|f| moves::moving(f) && !f.checked) else {
            return;
        };
        f.checked = true;
        if f.way_back {
            return;
        }
        let to = f.to.clone();
        // They have the page in front of them already, and what to press there.
        let guided = f.stage == "waiting";
        if !guided {
            f.stage = "check".into();
        }
        self.keep_cic(paths, |k| k.check = Some(to.clone()));
        if !guided {
            let note = json!({"account": to});
            self.notes.push_back(("cic.check".into(), note));
        }
    }

    /// The Connector has just pressed claude.ai's consent, in the move in progress.
    pub(crate) fn pressed(&mut self, now_ms: i64) {
        if let Some(f) = self.cic_flow.as_mut().filter(|f| moves::moving(f)) {
            f.presses(now_ms);
        }
    }

    /// Claude in Chrome was signed in, in the browser of the Connector `client`: with claude.ai's account. By the
    /// person themselves, where claude.ai had asked for them (`Kept::check`): its page is looked at again, which says
    /// so. While a move runs, once that one is over, if it does not see it.
    pub fn let_in(&mut self, paths: &Paths, client: Option<&str>, now_ms: i64) {
        if client.is_none() || client != self.client.as_deref() || self.account.is_none() {
            return;
        }
        if self.cic_flow.as_ref().is_some_and(moves::moving) {
            self.was_let_in = self.account.clone();
        } else if self.cic.check == self.account {
            self.keep_cic(paths, |k| k.check = None);
            if let Some(p) = &mut self.cic_pending {
                p.solved(now_ms);
            }
        }
    }

    /// The move in progress ended: what is owed is updated at once (the daemon must not start the same one
    /// again before it reads the note). claude.ai goes back by itself (`renew_back`).
    pub(crate) fn end_cic(&mut self, paths: &Paths, end: moves::End) {
        use moves::End;
        let Some(mut flow) = self.cic_flow.take() else {
            return;
        };
        let now = crate::observe::now_ms();
        let owed = |hub: &mut WebHub| {
            let p = hub.cic_pending.take().filter(|p| p.to == flow.to);
            p.unwrap_or_else(|| crate::cic::Pending::new(&flow.to, now))
        };
        let (error, cause) = match end {
            End::There => {
                self.keep_cic(paths, |k| k.looked(crate::a11y::Who::Target, &flow.to));
                (self.cic_pending, self.cic_hold) = (None, None);
                (None, None)
            }
            // Nothing was done: there is nothing to show but what it waits for.
            End::Waits(w) => {
                let mut p = owed(self);
                p.waits(w, now);
                if p.says(w) {
                    let e = json!({"account": flow.to, "hold": w});
                    self.notes.push_back(("cic.hold".into(), e));
                }
                self.cic_pending = Some(p);
                self.cic_hold = Some(w);
                if w == crate::cic::Wait::NotInstalled {
                    self.cic_here = Some(false);
                }
                return;
            }
            End::Failed(cause, error) => {
                let mut p = owed(self);
                p.failed(cause, &error, now);
                if cause == crate::cic::Cause::Check {
                    self.keep_cic(paths, |k| k.check = Some(flow.to.clone()));
                }
                let theirs = self.cic.check.as_ref() == Some(&flow.to);
                if theirs && self.was_let_in.take().as_ref() == Some(&flow.to) {
                    self.keep_cic(paths, |k| k.check = None);
                    p.solved(now);
                }
                self.cic_pending = Some(p);
                (Some(error), Some(cause))
            }
        };
        let ok = error.is_none();
        let mut note =
            json!({"account": flow.to, "error": error, "cause": cause, "by_user": flow.by_user});
        if let Some(c) = flow.consent.take() {
            note["consent"] = c;
        }
        self.notes
            .push_back((if ok { "cic.switched" } else { "cic.failed" }.into(), note));
        flow.stage = if ok { "done" } else { "failed" }.into();
        (flow.error, flow.ended_ms) = (error, Some(now));
        // Kept a moment so the window can show the outcome.
        self.cic_flow = Some(flow);
    }
}

/// Up to 0.20.0, a small program of ours kept a connection to Chrome's DevTools open, which nothing uses any more:
/// it is ended, and what it left goes. Whether there was one: the person had allowed it in their browser.
pub fn end_keeper(paths: &Paths) -> bool {
    use std::io::{BufRead, BufReader, Write};
    let (file, sock) = (paths.state.join("cdp.json"), paths.state.join("cdp.sock"));
    let read = std::fs::read(&file).ok();
    let kept: Option<Value> = read.and_then(|t| serde_json::from_slice(&t).ok());
    // A number may be another program's by now: ours still answers where it said.
    let answers = |v: &Value| -> Option<()> {
        #[cfg(unix)]
        if v["port"].is_null() {
            return std::os::unix::net::UnixStream::connect(&sock)
                .ok()
                .map(|_| ());
        }
        let wait = std::time::Duration::from_secs(5);
        let at = std::net::SocketAddr::from(([127, 0, 0, 1], v["port"].as_u64()? as u16));
        let mut s = std::net::TcpStream::connect_timeout(&at, wait).ok()?;
        s.set_read_timeout(Some(wait)).ok()?;
        let ask = json!({"id": 1, "key": v["key"], "method": "Browser.getVersion", "params": {}});
        writeln!(s, "{ask}").ok()?;
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).ok()?;
        let r: Value = serde_json::from_str(&line).ok()?;
        (r["id"] == 1 && r["error"] != "bad key").then_some(())
    };
    if let Some(v) = kept {
        if let (Some(()), Some(pid)) = (answers(&v), v["pid"].as_u64()) {
            crate::platform::end_process(pid as u32);
        }
    }
    let _ = std::fs::remove_file(sock);
    std::fs::remove_file(file).is_ok()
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

// ---- claude.ai for good -------------------------------------------------------------------------

/// Put claude.ai on `to`'s saved session for good, in the background. `calm`: not while the user is on it. What
/// came of it is noted at once (`web_moved`).
pub fn go(web: &Arc<Mutex<WebHub>>, paths: &Paths, to: &crate::config::Account, calm: bool) {
    web.lock().unwrap().web_goes = true;
    let (hub, paths, to) = (web.clone(), paths.clone(), to.clone());
    let begun = crate::alive::spawn("claude.ai", move || {
        let web = hub;
        let run = std::panic::AssertUnwindSafe(|| connector_goes(&web, &paths, &to, calm));
        let r = std::panic::catch_unwind(run)
            .unwrap_or_else(|_| Err(anyhow::anyhow!("an internal error")));
        let mut hub = web.lock().unwrap();
        if matches!(r, Ok(None)) {
            // It is there: Claude Code may have gone back meanwhile, and claude.ai follows again then.
            hub.keep_cic(&paths, |k| k.web_for = Some(to.name.clone()));
        }
        hub.web_moved(&to.name, r);
    });
    if begun.is_err() {
        web.lock().unwrap().web_goes = false;
    }
}

/// What it waits for, having changed nothing; None once claude.ai is on the account.
fn connector_goes(
    web: &Arc<Mutex<WebHub>>,
    paths: &Paths,
    to: &crate::config::Account,
    calm: bool,
) -> Result<Option<crate::cic::Wait>> {
    use crate::cic::Wait;
    let (client, knows) = {
        let hub = web.lock().unwrap();
        (hub.client.clone(), hub.can(MOVE))
    };
    let Some(s) = load_for(paths, &to.name, client.as_deref()) else {
        return Ok(Some(Wait::SignIn));
    };
    let command = json!({"type": "switch", "to": to.name, "email": s.email,
        "cookies": s.cookies, "calm": calm});
    if !knows {
        // A Connector from before does it, and says how it went without a number (`web.result`).
        push(web, command);
        return Ok(Some(Wait::Later));
    }
    let r = ask(web, command, std::time::Duration::from_secs(75))?;
    if r["ok"] == true {
        return Ok(None);
    }
    if r["in_use"] == true {
        return Ok(Some(Wait::InUse));
    }
    if r["offline"] == true {
        return Ok(Some(Wait::Offline));
    }
    if r["refused"] == true {
        anyhow::bail!(
            "claude.ai did not accept it: {}'s saved session has expired",
            to.email
        );
    }
    anyhow::bail!(
        "{}",
        r["error"].as_str().unwrap_or("claude.ai did not answer")
    )
}

impl WebHub {
    /// What came of putting claude.ai on `to`.
    fn web_moved(&mut self, to: &str, r: Result<Option<crate::cic::Wait>>) {
        self.web_goes = false;
        let now = crate::observe::now_ms();
        let owed = self.web_pending.take().filter(|p| p.to == to);
        let mut p = owed.unwrap_or_else(|| crate::cic::Pending::new(to, now));
        match r {
            // Over once claude.ai says so (`cic::site`).
            Ok(None) => {
                (self.web_hold, self.last_error) = (None, None);
                self.notes
                    .push_back(("web.switched".into(), json!({"account": to})));
            }
            Ok(Some(w)) => p.waits(w, now),
            Err(e) => {
                let e = format!("{e:#}");
                let cause = crate::cic::cause(&e);
                p.failed(cause, &e, now);
                self.last_error = Some(e.clone());
                self.notes.push_back((
                    "web.switch_failed".into(),
                    json!({"account": to, "error": e, "cause": cause}),
                ));
            }
        }
        self.web_pending = Some(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        // Half a session is not the session: it must not take the whole one with it.
        let key = |n: &str| json!({"name": n, "value": "k"});
        let whole = [key("sessionKey"), key("sessionKeyV3")];
        assert!(whole_session(&whole, &whole) && !whole_session(&whole, &whole[1..]));
        assert!(!whole_session(&[], &whole) && !whole_session(&a, &c));
    }

    #[test]
    fn an_older_versions_sessions_are_the_browsers_that_shows_one() {
        let root = std::env::temp_dir().join(format!("bascule-web-adopt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut p = Paths::from_env();
        p.vault = root.clone();
        let mut list = AccountList::default();
        for n in ["a", "b", "c"] {
            list.add(&format!("{n}@x.io")).unwrap();
            let key = vec![json!({"name": "sessionKey", "value": n, "session": true})];
            let client = (n == "c").then_some("another");
            keep(&p, n, format!("{n}@x.io"), key, client, false, 1).unwrap();
        }
        let flatpak = "org.chromium.Chromium/1234";
        assert!(has_for(&p, "a", Some("1234")) && !has_for(&p, "a", Some(flatpak)));
        adopt(&p, &list, flatpak);
        assert!(has_for(&p, "a", Some(flatpak)) && has_for(&p, "b", Some(flatpak)));
        assert!(!has_for(&p, "b", Some("1234")) && !has_for(&p, "c", Some(flatpak)));
        let _ = std::fs::remove_dir_all(root);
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
            ..Default::default()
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

    /// Two profiles have the Connector: an update restarts the service, and does not hand the work over.
    #[test]
    fn after_a_start_the_one_that_was_in_charge_comes_first() {
        let at = |s: i64| 1_000_000 + s * 1_000;
        let start = || {
            let mut hub = WebHub::default();
            hub.cic.client = Some("a".into());
            hub
        };
        let mut hub = start();
        assert!(!hub.heard("b", at(1)) && hub.heard("a", at(3)));
        assert!(!hub.heard("b", at(4)));
        // Its browser is closed.
        let mut hub = start();
        assert!(!hub.heard("b", at(1)) && !hub.heard("b", at(15)));
        assert!(hub.heard("b", at(17)) && !hub.heard("a", at(18)));
        // Nor for hours when the computer's clock is set back.
        let mut hub = start();
        assert!(!hub.heard("b", at(1)) && hub.heard("b", at(-3_600)));
        // Nobody was.
        assert!(WebHub::default().heard("b", at(1)));
    }

    /// The browser closes as claude.ai goes back: what it says it did may not be on its disk.
    #[test]
    fn a_way_back_done_as_the_browser_closes_is_done_again() {
        let back = crate::renew::Back {
            account: Some("x".into()),
            client: Some("a".into()),
            ..Default::default()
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

    /// They have just signed in, and the disk is full: put back now, claude.ai would lose that sign-in.
    #[test]
    fn claude_ai_stays_on_a_session_that_could_not_be_saved() {
        let mut hub = WebHub::default();
        let back = crate::renew::Back::default();
        hub.renew_back = Some(back.clone());
        hub.restoring = Some(crate::renew::Restoring {
            id: 7,
            since_ms: 0,
            back: Some(back),
        });
        // However often that is: it is still owed, and nothing starts meanwhile.
        for _ in 0..5 {
            hub.restores += 1;
            hub.answered(7, json!({"ok": false, "error": "x"}));
            assert!(hub.renew_back.is_some() && hub.restoring.is_some() && hub.restores == 0);
        }
        hub.answered(7, json!({"ok": true}));
        assert!(hub.renew_back.is_none() && hub.restoring.is_none());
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
        // Seen again by one that does not say which it is, it is still that browser's; another one may be this one's.
        keep(&p, "x", "x@x.io".into(), key("k"), None, false, 1).unwrap();
        assert!(!has_for(&p, "x", Some("b")));
        keep(&p, "x", "x@x.io".into(), key("k2"), None, false, 1).unwrap();
        assert!(has_for(&p, "x", Some("b")));
        let mut hub = WebHub::default();
        hub.heard("b", 1_000);
        keep(&p, "x", "x@x.io".into(), key("k3"), Some("a"), false, 1).unwrap();
        assert!(!has_for(&p, "x", hub.client.as_deref()));
        let _ = std::fs::remove_dir_all(root);
    }
}
