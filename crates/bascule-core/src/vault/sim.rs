//! The moves of sign-ins, against a model of everything that happens around them.
//!
//! Three accounts, a server where each refresh token serves once, and other programs that take their
//! turns between any two things the vault does to a file: sessions of Claude Code that renew the
//! token in their place, save an MCP sign-in or change `.claude.json` (with the account they knew
//! before, at times), a `claude` a former service left renewing a resting account's token, a
//! sign-in, a `/login`. They follow Claude Code's steps and locks as observed in 2.1.337 to 2.1.352
//! (docs/internals.md, « Claude Code's locks »), in code of their own, and are killed in the middle of
//! a renewal at times. The vault's program is killed at any step, its writes fail from any step on (a
//! full disk), it starts again, or not at once.
//!
//! Whatever the order: the server never refuses a token, each account's last one is in one place,
//! which is its own, and nobody's change of a file is lost.
//!
//! No time passes but what the model says: on a slow computer one order can last longer than Claude
//! Code leaves a lock untouched.
//!
//! `BASCULE_SIM_RUNS` sets how many orders are tried, `BASCULE_SIM_SEED` the first one (a failure
//! names its own, and tells its story).

use super::*;
use crate::claude_locks;
use crate::store::sim::{clock, died, kill, run, stop_the_clock};
use crate::store::Step;
use serde_json::json;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

const NAMES: [&str; 3] = ["a", "b", "c"];
const MINUTE: i64 = 60_000;

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u32) -> u32 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        ((self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 33) as u32) % n
    }

    fn chance(&mut self, percent: u32) -> bool {
        self.below(100) < percent
    }

    fn pick<T: Clone>(&mut self, of: &[T]) -> T {
        of[self.below(of.len() as u32) as usize].clone()
    }
}

// ---- the files, as the other programs read and write them ------------------------------------

fn load(path: &Path) -> Value {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| json!({}))
}

fn save(path: &Path, v: &Value) {
    let tmp = path.with_extension("cc.tmp");
    std::fs::write(&tmp, v.to_string()).unwrap();
    std::fs::rename(&tmp, path).unwrap();
}

fn set_time(lock: &Path, t: SystemTime) {
    let mut opts = std::fs::OpenOptions::new();
    #[cfg(not(windows))]
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.access_mode(0x0180).custom_flags(0x0200_0000);
    }
    if let Ok(f) = opts.open(lock) {
        f.set_modified(t).unwrap();
    }
}

/// So many seconds pass for this lock. The part of a second in its time stays: it says whose it is.
fn aged(lock: &Path, by: u64) {
    if let Some(t) = time_of(lock) {
        // Made since the clock stopped: that was just now.
        let since = t.duration_since(clock()).map_or(0, |d| d.as_secs() + 1);
        set_time(lock, t - Duration::from_secs(since + by));
    }
}

fn time_of(lock: &Path) -> Option<SystemTime> {
    std::fs::metadata(lock).and_then(|m| m.modified()).ok()
}

/// When it was made, whatever its time says since.
fn born(lock: &Path) -> Option<SystemTime> {
    std::fs::metadata(lock).and_then(|m| m.created()).ok()
}

/// Claude Code's lock library: make the folder, or take over one untouched for `stale` seconds.
/// `first`: of this process.
fn take(lock: &Path, stale: u64, first: bool) -> Option<(PathBuf, SystemTime)> {
    if std::fs::create_dir(lock).is_err() {
        let age = clock().duration_since(time_of(lock)?).ok()?;
        if age < Duration::from_secs(stale) {
            return None;
        }
        let _ = std::fs::remove_dir(lock);
        std::fs::create_dir(lock).ok()?;
    }
    // It gives the first one a time in whole milliseconds; the others keep the disk's until it touches
    // them.
    if first {
        set_time(lock, whole_now());
    }
    Some((lock.to_path_buf(), time_of(lock)?))
}

fn whole_now() -> SystemTime {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    SystemTime::UNIX_EPOCH + Duration::from_millis(now.unwrap().as_millis() as u64)
}

// ---- the other programs ----------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum Does {
    /// A session, or a `claude` run in a vault entry, renews the token.
    Renew,
    /// A session saves an MCP server's sign-in in the credentials.
    SaveMcp,
    /// A session changes `.claude.json`; `Older`: with the account it knew when it started.
    Config,
    ConfigOlder,
    /// A sign-in: `/login` in a session, or `claude auth login` in a folder of the vault.
    Login(&'static str),
}

struct Program {
    number: u32,
    does: Does,
    at: Slot,
    step: u32,
    /// Waits for an answer, or is not scheduled, for as many turns.
    away: u32,
    tries: u32,
    held: Vec<(PathBuf, SystemTime)>,
    /// Whether it took a lock already.
    locked: bool,
    /// What it read: the file, the access token it had, the refresh token it sent, the answer.
    file: Value,
    access: Value,
    sent: String,
    answer: Option<Value>,
    account: Value,
}

/// A sign-in: the refresh tokens it had, of which the server takes the last.
struct Grant {
    tokens: Vec<String>,
    /// The user signed in to another account over it.
    over: bool,
}

struct Model {
    seed: u64,
    rng: Rng,
    p: Paths,
    list: AccountList,
    /// The sign-ins the server knows, and each account's last one.
    grants: Vec<Grant>,
    last: BTreeMap<&'static str, usize>,
    serial: i64,
    /// Whether the first sign-ins are of the time when Claude Code wrote the ids in the token blocks.
    /// Those made here have them.
    ids: bool,
    programs: Vec<Program>,
    /// How many there were, and the locks of those that were killed, with the time each has.
    started: u32,
    orphans: Vec<(PathBuf, SystemTime)>,
    saved: Vec<String>,
    /// What went wrong, and how it came to that.
    broken: Vec<String>,
    story: Vec<String>,
    // The operation under way.
    steps: u32,
    kill_at: Option<u32>,
    full_from: Option<u32>,
    count: Count,
}

#[derive(Default, Debug, Clone, Copy)]
struct Count {
    switches: u32,
    placed: u32,
    refused: u32,
    busy: u32,
    kills: u32,
    full: u32,
    renewed: u32,
    repairs: u32,
    killed_sessions: u32,
}

impl Model {
    fn say(&mut self, what: String) {
        self.story.push(what);
    }

    fn wrong(&mut self, what: String) {
        self.say(format!("!! {what}"));
        self.broken.push(what);
    }

    /// The refresh token of an account's last sign-in that the server takes now.
    fn live(&self, account: &str) -> Option<&str> {
        let g = &self.grants[self.last[account]];
        (!g.over).then(|| g.tokens.last().unwrap().as_str())
    }

    fn token(&mut self, account: &str, ends: i64) -> Value {
        self.serial += 1;
        let n = self.serial;
        json!({"accessToken": format!("access-{account}-{n}"), "refreshToken": format!("{account}-{n}"),
            "expiresAt": 4_000_000_000_000_i64 + n, "refreshTokenExpiresAt": ends})
    }

    fn object(account: &str) -> Value {
        json!({"emailAddress": format!("{account}@x.io"), "accountUuid": format!("id-{account}"),
            "organizationUuid": format!("org-{account}")})
    }

    /// Whether a sign-in is the last one of its account: another one replaces it otherwise.
    fn counts(&self, g: usize) -> bool {
        !self.grants[g].over && self.last.values().any(|l| *l == g)
    }

    fn grant(&self, token: &str) -> usize {
        let had = |g: &Grant| g.tokens.iter().any(|t| t == token);
        self.grants.iter().position(had).unwrap()
    }

    /// The token endpoint: a refresh token serves once, and the sign-in's end does not move.
    fn renew(&mut self, sent: &str, block: &Value) -> Option<Value> {
        let g = self.grant(sent);
        if self.grants[g].tokens.last().unwrap() != sent {
            if self.counts(g) {
                self.wrong(format!("the server refused {sent}: it has served"));
            }
            return None;
        }
        let new = self.token(&sent[..1], block["refreshTokenExpiresAt"].as_i64().unwrap());
        self.grants[g]
            .tokens
            .push(new["refreshToken"].as_str().unwrap().to_string());
        self.count.renewed += 1;
        self.say(format!(
            "   the server takes {sent}, gives {}",
            new["refreshToken"]
        ));
        Some(new)
    }

    fn sign_in(&mut self, account: &'static str, ids: bool) -> Value {
        // Each lasts as long: made ten minutes after another one, it ends ten minutes after it.
        let mut new = self.token(account, 5_000_000_000_000 + self.serial * 10 * MINUTE);
        if ids {
            new["accountUuid"] = json!(format!("id-{account}"));
            new["organizationUuid"] = json!(format!("org-{account}"));
        }
        self.grants.push(Grant {
            tokens: vec![new["refreshToken"].as_str().unwrap().to_string()],
            over: false,
        });
        self.last.insert(account, self.grants.len() - 1);
        new
    }

    fn start(&mut self, does: Does, at: Slot) {
        let account = at.conf_value()["oauthAccount"].clone();
        let access = at.creds_value()["claudeAiOauth"]["accessToken"].clone();
        self.say(format!("   {does:?} begins in {}", self.place(&at.dir)));
        self.started += 1;
        self.programs.push(Program {
            number: self.started,
            does,
            at,
            step: 0,
            away: 0,
            tries: 0,
            held: vec![],
            locked: false,
            file: Value::Null,
            access,
            sent: String::new(),
            answer: None,
            account,
        });
    }

    fn place(&self, dir: &Path) -> String {
        dir.file_name().unwrap().to_string_lossy().into_owned()
    }

    /// One turn of one of the programs.
    fn turn(&mut self) {
        if self.programs.is_empty() {
            return;
        }
        let i = self.rng.below(self.programs.len() as u32) as usize;
        let mut p = self.programs.swap_remove(i);
        if p.away > 0 {
            p.away -= 1;
            self.programs.push(p);
            return;
        }
        if p.does == Does::Renew && !p.held.is_empty() && self.rng.chance(3) {
            self.killed(p);
            return;
        }
        let more = match p.does {
            Does::Renew => self.renew_step(&mut p),
            Does::SaveMcp => self.save_step(&mut p),
            Does::Login(new) => self.login_step(&mut p, new),
            Does::Config | Does::ConfigOlder => self.config_step(&mut p),
        };
        p.step = p.step.wrapping_add(1);
        if self.rng.chance(10) {
            // Not scheduled for a while; a network that does not answer, now and then.
            let long = self.rng.chance(4);
            p.away = self.rng.below(if long { 3000 } else { 12 });
        }
        if more {
            self.programs.push(p);
        } else {
            for lock in std::mem::take(&mut p.held).iter().rev() {
                self.give_back(lock);
            }
            self.say(format!("   {:?} ends in {}", p.does, self.place(&p.at.dir)));
        }
    }

    /// The programs take their turns until it is so; minutes pass meanwhile for the locks of the killed.
    fn until(&mut self, it: impl Fn(&Model) -> bool) {
        for i in 0..200_000 {
            if i % 200 == 0 || self.programs.is_empty() {
                self.a_minute_later();
            }
            if it(self) {
                return;
            }
            self.turn();
        }
        self.wrong("a session waits for ever".into());
    }

    fn touch_held(&mut self) {
        for (lock, time) in self.programs.iter_mut().flat_map(|p| &mut p.held) {
            if time_of(lock) == Some(*time) {
                set_time(lock, whole_now());
                *time = time_of(lock).unwrap();
            }
        }
    }

    /// Somebody kills a session in the middle of its renewal: its locks stay, with its note.
    fn killed(&mut self, p: Program) {
        self.say(format!(
            "   {:?} is killed in {}",
            p.does,
            self.place(&p.at.dir)
        ));
        died(Some(p.number));
        self.count.killed_sessions += 1;
        if p.answer.is_some() {
            // The server's answer goes with it, and the token it sent has served: nobody can help it.
            let g = self.grant(&p.sent);
            self.grants[g].over = true;
        }
        // Just now, or a few seconds ago.
        let ago = if self.rng.chance(50) { 8 } else { 0 };
        for (lock, _) in p.held {
            aged(&lock, ago);
            self.orphans.extend(time_of(&lock).map(|t| (lock, t)));
        }
    }

    /// A minute passes for the locks of the killed: whoever wants one takes it over then.
    fn a_minute_later(&mut self) {
        // One made since has a time of its own, but not always a birth of its own: two made within half
        // a millisecond have the same one on Windows.
        self.orphans.retain(|(lock, t)| time_of(lock) == Some(*t));
        for lock in self.orphans.iter().map(|o| o.0.clone()).collect::<Vec<_>>() {
            self.left_alone(&lock, 61);
        }
    }

    /// So many seconds pass for a lock nobody holds: a killed session's stays the one it was.
    fn left_alone(&mut self, dir: &Path, by: u64) {
        // The same folder has two spellings where the temporary one is a link.
        let real = |d: &Path| std::fs::canonicalize(d).ok();
        let (before, there) = (time_of(dir), real(dir));
        aged(dir, by);
        for (lock, t) in &mut self.orphans {
            if Some(*t) == before && real(lock) == there {
                *t = time_of(lock).unwrap_or(*t);
            }
        }
    }

    /// Who holds the renewal locks, as Claude Code notes it (`ZC` in 2.1.337).
    fn note(&self, p: &Program) {
        let made = |lock: &Path| {
            let t = born(lock)?.duration_since(SystemTime::UNIX_EPOCH).ok()?;
            Some(t.as_secs_f64() * 1000.0)
        };
        if let (Some(new), Some(old)) = (made(&p.held[0].0), made(&p.held[1].0)) {
            save(
                &p.at.dir.join(".oauth_refresh.lock.owner"),
                &json!({"pid": p.number, "pidDomain": "", "pidSpace": "",
                    "lockBirthtimeMs": new, "legacyLockBirthtimeMs": old}),
            );
        }
    }

    fn give_back(&mut self, (lock, time): &(PathBuf, SystemTime)) {
        if time_of(lock) != Some(*time) || std::fs::remove_dir(lock).is_err() {
            self.wrong(format!("a lock held by Claude Code was taken: {lock:?}"));
        }
    }

    /// Take a lock or try again at the next turn; false: given up.
    fn lock(&mut self, p: &mut Program, lock: PathBuf, stale: u64, tries: u32) -> bool {
        if let Some(lock) = take(&lock, stale, !p.locked) {
            p.locked = true;
            p.held.push(lock);
            p.tries = 0;
            return true;
        }
        p.tries += 1;
        p.step = p.step.wrapping_sub(1);
        p.tries < tries
    }

    /// `Yl` and `Fxi` in 2.1.337: both locks, its note, look again, ask, save if the token is still the
    /// one sent.
    fn renew_step(&mut self, p: &mut Program) -> bool {
        let dir = p.at.dir.clone();
        match p.step {
            0 => p.access.is_string() && p.access != "",
            1 => self.lock(p, dir.join(".oauth_refresh.lock"), 60, 60),
            2 => {
                let mut old = dir.as_os_str().to_os_string();
                old.push(".lock");
                let Some(old) = take(Path::new(&old), 60, false) else {
                    let first = p.held.pop().unwrap();
                    self.give_back(&first);
                    p.step = 0;
                    p.tries += 1;
                    return p.tries < 60;
                };
                p.held.push(old);
                true
            }
            3 => {
                self.note(p);
                true
            }
            4 => {
                let block = p.at.creds_value()["claudeAiOauth"].clone();
                p.sent = block["refreshToken"].as_str().unwrap_or("").to_string();
                p.file = block.clone();
                // Signed out, or renewed or switched meanwhile: nothing to ask.
                !p.sent.is_empty() && block["accessToken"] == p.access
            }
            5 => {
                let (sent, block) = (p.sent.clone(), p.file.clone());
                p.answer = self.renew(&sent, &block);
                p.away = self.rng.below(25);
                true
            }
            6 => self.lock(p, dir.join(".storage-write.lock"), 15, u32::MAX),
            7 => {
                p.file = p.at.creds_value();
                let now = p.file["claudeAiOauth"]["refreshToken"].as_str();
                match (&p.answer, now) {
                    (Some(new), Some(now)) if now == p.sent || now.is_empty() => {
                        let mut new = new.clone();
                        for id in ["accountUuid", "organizationUuid"] {
                            new[id] = p.file["claudeAiOauth"][id].clone();
                        }
                        p.file["claudeAiOauth"] = new;
                    }
                    (Some(_), _) => {
                        let sent = &p.sent;
                        if self.counts(self.grant(sent)) {
                            self.wrong(format!("the token renewed from {sent} was dropped: it was no longer in its place"));
                        }
                        return false;
                    }
                    (None, Some(now)) if now == p.sent => {
                        p.file["claudeAiOauth"]["refreshToken"] = json!("");
                        p.file["claudeAiOauth"]["accessToken"] = json!("");
                    }
                    (None, _) => return false,
                }
                true
            }
            _ => {
                p.answer = None;
                save(&p.at.creds, &p.file);
                false
            }
        }
    }

    fn save_step(&mut self, p: &mut Program) -> bool {
        match p.step {
            0 => self.lock(p, p.at.dir.join(".storage-write.lock"), 15, 60),
            1 => {
                p.file = p.at.creds_value();
                true
            }
            _ => {
                self.serial += 1;
                let key = format!("mcp-{}", self.serial);
                p.file["mcpOAuth"][&key] = json!({"token": "x"});
                self.saved.push(key);
                save(&p.at.creds, &p.file);
                false
            }
        }
    }

    /// `Gkt` and `HVi` in 2.1.337: the former name goes, then the former tokens, then the new name
    /// comes, then the new tokens, each change under its file's lock.
    fn login_step(&mut self, p: &mut Program, new: &'static str) -> bool {
        match p.step {
            0 | 6 => self.lock(p, p.at.conf_path(".lock"), 10, u32::MAX),
            3 | 9 => self.lock(p, p.at.dir.join(".storage-write.lock"), 15, u32::MAX),
            1 | 7 => {
                let mut conf = p.at.conf_value();
                if p.answer.is_none() {
                    p.answer = Some(self.sign_in(new, true));
                    conf["oauthAccount"] = Value::Null;
                } else {
                    conf["oauthAccount"] = Self::object(new);
                }
                save(&p.at.conf, &conf);
                true
            }
            4 | 10 => {
                // The user asked for it: what is there is over.
                let mut creds = p.at.creds_value();
                let old = creds["claudeAiOauth"]["refreshToken"].as_str();
                if let Some(old) = old.filter(|t| !t.is_empty()) {
                    let g = self.grant(old);
                    self.grants[g].over = true;
                }
                creds["claudeAiOauth"] = match p.step {
                    4 => Value::Null,
                    _ => p.answer.take().unwrap(),
                };
                save(&p.at.creds, &creds);
                p.step != 10
            }
            _ => {
                let lock = p.held.pop().unwrap();
                self.give_back(&lock);
                true
            }
        }
    }

    fn config_step(&mut self, p: &mut Program) -> bool {
        match p.step {
            0 => self.lock(p, p.at.conf_path(".lock"), 10, 60),
            1 => {
                p.file = p.at.conf_value();
                true
            }
            _ => {
                self.serial += 1;
                let key = format!("project-{}", self.serial);
                p.file["projects"][&key] = json!({"trusted": true});
                if p.does == Does::ConfigOlder {
                    p.file["oauthAccount"] = p.account.clone();
                }
                save(&p.at.conf, &p.file);
                self.saved.push(key);
                false
            }
        }
    }

    // ---- what is where ---------------------------------------------------------------------------

    fn where_is(&self) -> String {
        let mut out = vec![];
        for (n, s) in self.slots() {
            let b = s.creds_value()["claudeAiOauth"]["refreshToken"].clone();
            let name = s.conf_value()["oauthAccount"]["emailAddress"].clone();
            out.push(if n == "main" {
                format!("main {b} named {name}")
            } else {
                format!("{n} {b}")
            });
        }
        out.join(", ")
    }

    fn slots(&self) -> Vec<(String, Slot)> {
        let mut out = vec![("main".to_string(), self.p.main.clone())];
        for n in NAMES {
            out.push((n.into(), self.p.account_slot(n)));
            let aside = format!(".signin-{n}");
            out.push((aside.clone(), self.p.account_slot(&aside)));
        }
        out
    }

    /// Nothing is under way any more: each sign-in is in its own place.
    fn check(&mut self, when: &str) {
        let refresh = |s: &Slot| {
            let t = s.creds_value()["claudeAiOauth"]["refreshToken"].clone();
            t.as_str().unwrap_or("").to_string()
        };
        let slots = self.slots();
        let main = refresh(&slots[0].1);
        for n in NAMES {
            let Some(live) = self.live(n).map(str::to_string) else {
                continue;
            };
            let at: Vec<&str> = slots
                .iter()
                .filter(|(_, s)| refresh(s) == live)
                .map(|(n, _)| n.as_str())
                .collect();
            let own = if main.starts_with(n) { "main" } else { n };
            if at != [own] {
                self.wrong(format!(
                    "{when}: {live}, the last token of {n}, is in {at:?}, not in {own} alone"
                ));
            }
        }
        for (n, s) in &slots[1..] {
            let t = refresh(s);
            if !t.is_empty() && !t.starts_with(n.trim_start_matches(".signin-")) {
                self.wrong(format!("{when}: {t} is in the folder of {n}"));
            }
        }
        let listed = main.get(..1).filter(|n| NAMES.contains(n));
        let named = slots[0].1.conf_value()["oauthAccount"]["emailAddress"].clone();
        // Nobody here knows the name of an account that is in no list.
        if listed.is_some_and(|n| !named.as_str().unwrap_or("").starts_with(n)) {
            self.wrong(format!("{when}: .claude.json names {named}, over {main}"));
        }
        let active = active_account(&self.p, &self.list).map(|a| a.name.clone());
        if active.as_deref() != listed && !main.is_empty() {
            self.wrong(format!("{when}: {active:?} counts as active, over {main}"));
        }
        for st in states(&self.p, &self.list).unwrap() {
            let live = self.live(&st.name).is_some();
            if live && st.place == Where::SignedOut {
                self.wrong(format!("{when}: {} counts as signed out", st.name));
            }
        }
        let (creds, conf) = (self.p.main.creds_value(), self.p.main.conf_value());
        for key in &self.saved.clone() {
            if creds["mcpOAuth"][key].is_null() && conf["projects"][key].is_null() {
                self.wrong(format!("{when}: Claude Code's change {key} was lost"));
            }
        }
        for (n, s) in &slots {
            let left = [".oauth_refresh.lock", ".storage-write.lock"].map(|l| s.dir.join(l));
            let orphan = |l: &PathBuf| {
                let t = time_of(l);
                self.orphans.iter().any(|(o, at)| o == l && Some(*at) == t)
            };
            if left.iter().any(|l| l.exists() && !orphan(l)) {
                self.wrong(format!("{when}: a lock is left in {n}"));
            }
        }
    }
}

/// The same files, as another program sees them.
trait Seen {
    fn creds_value(&self) -> Value;
    fn conf_value(&self) -> Value;
    fn conf_path(&self, end: &str) -> PathBuf;
}

impl Seen for Slot {
    fn creds_value(&self) -> Value {
        load(&self.creds)
    }
    fn conf_value(&self) -> Value {
        load(&self.conf)
    }
    fn conf_path(&self, end: &str) -> PathBuf {
        let mut s = self.conf.as_os_str().to_os_string();
        s.push(end);
        s.into()
    }
}

// ---- one order of things ---------------------------------------------------------------------

type Shared = Rc<RefCell<Model>>;

fn world(seed: u64, root: &Path) -> Shared {
    died(None);
    stop_the_clock();
    let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    for _ in 0..4 {
        rng.below(2);
    }
    let mut p = Paths::from_env();
    p.state = root.join("state");
    p.vault = root.join("state/accounts");
    p.config_dir = root.join("config");
    p.files_only = true;
    p.main = Slot::config_dir(root.join("main")).files_only();
    let mut list = AccountList::default();
    for n in NAMES {
        list.add(&format!("{n}@x.io")).unwrap();
        std::fs::create_dir_all(p.account_slot(n).dir).unwrap();
    }
    std::fs::create_dir_all(&p.main.dir).unwrap();
    let ids = rng.chance(75);
    let mut m = Model {
        seed,
        rng,
        p,
        list,
        grants: vec![],
        last: BTreeMap::new(),
        serial: 0,
        ids,
        programs: vec![],
        started: 0,
        orphans: vec![],
        saved: vec![],
        broken: vec![],
        story: vec![],
        steps: 0,
        kill_at: None,
        full_from: None,
        count: Count::default(),
    };
    for n in NAMES {
        let block = m.sign_in(n, ids);
        let slot = if n == "a" {
            m.p.main.clone()
        } else {
            m.p.account_slot(n)
        };
        let mut creds = json!({"claudeAiOauth": block});
        if n == "a" {
            creds["mcpOAuth"] = json!({});
        }
        save(&slot.creds, &creds);
        save(
            &slot.conf,
            &json!({"oauthAccount": Model::object(n), "projects": {}}),
        );
    }
    // An account Claude Bascule switched to before is known in its entry; the first one is not yet.
    if m.rng.chance(60) {
        let a = m.p.account_slot("a");
        save(&a.conf, &json!({"oauthAccount": Model::object("a")}));
    }
    Rc::new(RefCell::new(m))
}

/// Run something of the vault's while the others take their turns. None: it was killed.
fn doing<T>(
    m: &Shared,
    what: &str,
    f: impl FnOnce(&Paths, &AccountList) -> Result<T>,
) -> Option<Result<T>> {
    let (p, list) = {
        let mut m = m.borrow_mut();
        m.steps = 0;
        let place = m.where_is();
        let (k, full) = (m.kill_at, m.full_from);
        m.say(format!(
            "{what}{}{} | {place}",
            k.map_or(String::new(), |k| format!(", killed at step {k}")),
            full.map_or(String::new(), |k| format!(", no room from step {k}"))
        ));
        (m.p.clone(), m.list.clone())
    };
    let hook = {
        let m = m.clone();
        move |s: Step| -> io::Result<()> {
            let mut m = m.borrow_mut();
            let turns = match s {
                Step::Wait(_) => 1 + m.rng.below(6),
                _ => m.rng.pick(&[0, 0, 0, 1, 1, 2, 4]),
            };
            for _ in 0..turns {
                m.turn();
            }
            m.steps += 1;
            if m.kill_at == Some(m.steps) {
                m.count.kills += 1;
                m.say(format!("   killed before {s:?}"));
                drop(m);
                kill();
            }
            let full = m.full_from.is_some_and(|f| m.steps >= f);
            if full && matches!(s, Step::Write(_) | Step::Lock(_)) {
                m.count.full += 1;
                return Err(io::Error::from_raw_os_error(if cfg!(windows) {
                    112
                } else {
                    28
                }));
            }
            Ok(())
        }
    };
    let r = run(hook, || f(&p, &list)).ok();
    let mut m = m.borrow_mut();
    let said = match &r {
        None => "killed".into(),
        Some(Ok(_)) => "done".into(),
        Some(Err(e)) => format!("{e:#}"),
    };
    let place = m.where_is();
    m.say(format!("   -> {said} | {place}"));
    r
}

/// The service starts: what was cut short is finished or undone, in as many tries as it takes. Killed
/// again while it does, and with a full disk, at times; `calmly`: not this time.
fn start_again(m: &Shared, calmly: bool) {
    let mut tries = 0;
    // As long as Claude Code holds something: a session can be out of the processor for minutes.
    for i in 0..500 {
        if tries == 8 {
            break;
        }
        {
            let mut m = m.borrow_mut();
            let k = 1 + m.rng.below(60);
            m.kill_at = (!calmly && i < 2 && m.rng.chance(30)).then_some(k);
            let f = 1 + m.rng.below(40);
            m.full_from = (!calmly && i < 3 && m.rng.chance(15)).then_some(f);
            if i > 0 {
                // Seconds later: Claude Code touches the locks it holds.
                m.touch_held();
                for (_, s) in m.slots() {
                    let locks = s.renewal_locks().into_iter();
                    for (dir, _) in locks.chain([s.creds_lock(), s.conf_lock()]) {
                        // The same folder has two spellings where the temporary one is a link.
                        let real = |d: &Path| std::fs::canonicalize(d).ok();
                        let held = m
                            .programs
                            .iter()
                            .any(|p| p.held.iter().any(|(d, _)| real(d) == real(&dir)));
                        if dir.exists() && !held {
                            m.left_alone(&dir, 11);
                        }
                    }
                }
            }
        }
        let r = doing(m, "the service starts", |p, list| {
            let clean = clean(p);
            heal(p, list)?;
            // As the service does then: a sign-in made in the entry of the account in use.
            if let Some(n) = waiting(p, list) {
                place(p, list, &n, &p.account_slot(&n), PATIENCE, true)?;
            }
            anyhow::ensure!(clean, "a lock of a killed program is still there");
            Ok(())
        });
        match &r {
            Some(Ok(_)) => {
                let mut m = m.borrow_mut();
                m.count.repairs += 1;
                m.kill_at = None;
                m.full_from = None;
                return;
            }
            Some(Err(e)) if claude_locks::busy(e) => {}
            _ => tries += 1,
        }
    }
    let mut m = m.borrow_mut();
    m.wrong("the service could not put things right".into());
}

fn everybody_ends(m: &Shared) {
    m.borrow_mut().until(|m| m.programs.is_empty());
}

fn one(seed: u64, root: &Path) -> (Count, Vec<String>, Vec<String>) {
    let shared = world(seed, root);
    // An update from a version that kept no note of its own: the service starts first, and looks again
    // a minute later.
    start_again(&shared, false);
    start_again(&shared, true);
    let ops = 2 + shared.borrow_mut().rng.below(5);
    for _ in 0..ops {
        // The others: some begin now.
        {
            let mut m = shared.borrow_mut();
            for _ in 0..m.rng.below(4) {
                let does = m.rng.pick(&[
                    Does::Renew,
                    Does::Renew,
                    Does::Renew,
                    Does::SaveMcp,
                    Does::Config,
                    Does::ConfigOlder,
                ]);
                let main = m.p.main.clone();
                m.start(does, main);
            }
            if m.rng.chance(6) {
                // "z" is in no list.
                let new = m.rng.pick(&["a", "b", "c", "a", "b", "c", "z"]);
                let main = m.p.main.clone();
                m.start(Does::Login(new), main);
            }
            // Signed in again in its vault entry, whatever happens to the account meanwhile.
            if m.rng.chance(6) {
                let new = m.rng.pick(&NAMES);
                let entry = m.p.account_slot(new);
                m.start(Does::Login(new), entry);
            }
            // A `claude mcp get` in the entry of a resting account.
            if m.rng.chance(35) {
                let n = m.rng.pick(&NAMES);
                let resting = states(&m.p, &m.list)
                    .unwrap()
                    .iter()
                    .any(|s| s.name == n && s.place == Where::Resting);
                let slot = m.p.account_slot(n);
                if resting {
                    m.start(Does::Renew, slot);
                }
            }
            for _ in 0..m.rng.below(12) {
                m.turn();
            }
            if m.rng.chance(25) {
                m.a_minute_later();
            }
            let k = 1 + m.rng.below(120);
            m.kill_at = m.rng.chance(30).then_some(k);
            let f = 1 + m.rng.below(80);
            m.full_from = (m.kill_at.is_none() && m.rng.chance(20)).then_some(f);
        }
        let to = shared.borrow_mut().rng.pick(&NAMES);
        let what = shared.borrow_mut().rng.below(10);
        let killed = match what {
            0..=5 => {
                let r = doing(&shared, &format!("switch to {to}"), |p, l| switch(p, l, to));
                let mut m = shared.borrow_mut();
                match &r {
                    Some(Ok(_)) => m.count.switches += 1,
                    Some(Err(e)) if claude_locks::busy(e) => m.count.busy += 1,
                    Some(Err(_)) => m.count.refused += 1,
                    None => {}
                }
                r.is_none()
            }
            6 => {
                let aside = {
                    let mut m = shared.borrow_mut();
                    let folder = m.rng.pick(&[to.to_string(), format!(".signin-{to}")]);
                    let aside = m.p.account_slot(&folder);
                    std::fs::create_dir_all(&aside.dir).unwrap();
                    m.start(Does::Login(to), aside.clone());
                    let making =
                        |p: &Program| matches!(p.does, Does::Login(_)) && p.at.dir == aside.dir;
                    m.until(|m| !m.programs.iter().any(making));
                    aside
                };
                // Until it is in place: a sign-in just made is worth it.
                let mut killed = false;
                for i in 0..20 {
                    if aside.creds_value()["claudeAiOauth"].is_null() {
                        // Killed once it was done.
                        break;
                    }
                    let r = doing(&shared, &format!("place the sign-in of {to}"), |p, l| {
                        place(p, l, to, &aside, PATIENCE, true)
                    });
                    match r {
                        None => {
                            killed = true;
                            start_again(&shared, false);
                        }
                        Some(Ok(_)) => {
                            shared.borrow_mut().count.placed += 1;
                            break;
                        }
                        Some(Err(_)) if i == 19 => shared
                            .borrow_mut()
                            .wrong("the sign-in is never placed".into()),
                        Some(Err(_)) => {}
                    }
                    let mut m = shared.borrow_mut();
                    m.kill_at = None;
                    m.full_from = None;
                    m.a_minute_later();
                }
                killed
            }
            7 => doing(&shared, "recheck", |p, l| recheck_account(p, l, to)).is_none(),
            8 => doing(&shared, "approve moves", approve_moves).is_none(),
            _ => doing(&shared, "heal", heal).is_none(),
        };
        if killed {
            start_again(&shared, false);
        }
        let mut m = shared.borrow_mut();
        m.kill_at = None;
        m.full_from = None;
    }
    // Everybody finishes; the service looks once a minute, and there is room again.
    everybody_ends(&shared);
    start_again(&shared, false);
    start_again(&shared, true);
    everybody_ends(&shared);
    shared.borrow_mut().check("at the end");
    // And each account can still be used, one after the other.
    for n in NAMES {
        let mut m = shared.borrow_mut();
        // Away from an account in no list nothing goes: its tokens would be lost.
        let can = m.live(n).is_some() && !main_is(&m, n) && !main_is(&m, "z");
        if !can || !m.broken.is_empty() {
            continue;
        }
        m.kill_at = None;
        m.full_from = None;
        drop(m);
        let r = doing(&shared, &format!("at last, switch to {n}"), |p, l| {
            switch(p, l, n)
        });
        let mut m = shared.borrow_mut();
        if !matches!(r, Some(Ok(_))) {
            m.wrong(format!("{n} cannot be switched to any more"));
        }
        let main = m.p.main.clone();
        m.start(Does::Renew, main);
        drop(m);
        everybody_ends(&shared);
        shared.borrow_mut().check(&format!("with {n} in use"));
    }
    let m = shared.borrow();
    let mut story = vec![format!(
        "order {}, {}",
        m.seed,
        if m.ids { "ids in the tokens" } else { "no ids" }
    )];
    story.extend(m.story.iter().cloned());
    (m.count, m.broken.clone(), story)
}

fn main_is(m: &Model, n: &str) -> bool {
    m.p.main.creds_value()["claudeAiOauth"]["refreshToken"]
        .as_str()
        .is_some_and(|t| t.starts_with(n))
}

#[test]
fn no_order_of_things_loses_or_mixes_up_a_sign_in() {
    let env = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<u64>().ok());
    let runs =
        env("BASCULE_SIM_RUNS").unwrap_or(if cfg!(target_os = "linux") { 2000 } else { 400 });
    let first = env("BASCULE_SIM_SEED").unwrap_or(1);
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get() as u64);
    let root = std::env::temp_dir().join(format!("bascule-sim-{}", std::process::id()));
    let all: Vec<(Count, Vec<String>, Vec<String>)> = std::thread::scope(|s| {
        let work: Vec<_> = (0..threads)
            .map(|t| {
                let root = root.join(t.to_string());
                s.spawn(move || {
                    let mut out = vec![];
                    for seed in (first..first + runs).filter(|s| s % threads == t) {
                        let _ = std::fs::remove_dir_all(&root);
                        std::fs::create_dir_all(&root).unwrap();
                        let (count, broken, story) = one(seed, &root);
                        let bad = !broken.is_empty();
                        out.push((count, broken, if bad { story } else { vec![] }));
                        if out.iter().filter(|(_, b, _)| !b.is_empty()).count() >= 3 {
                            break;
                        }
                    }
                    out
                })
            })
            .collect();
        work.into_iter().flat_map(|w| w.join().unwrap()).collect()
    });
    let _ = std::fs::remove_dir_all(&root);
    let mut sum = Count::default();
    for (c, _, _) in &all {
        sum.switches += c.switches;
        sum.placed += c.placed;
        sum.refused += c.refused;
        sum.busy += c.busy;
        sum.kills += c.kills;
        sum.full += c.full;
        sum.renewed += c.renewed;
        sum.repairs += c.repairs;
        sum.killed_sessions += c.killed_sessions;
    }
    println!("{} orders: {sum:?}", all.len());
    let bad: Vec<&(Count, Vec<String>, Vec<String>)> =
        all.iter().filter(|(_, b, _)| !b.is_empty()).collect();
    if let Some((_, _, story)) = bad.iter().min_by_key(|(_, _, s)| s.len()) {
        let each = bad
            .iter()
            .map(|(_, b, s)| format!("{}: {}", s[0], b.join("; ")));
        panic!(
            "{} orders of {} went wrong:\n{}\n\nthe shortest:\n{}",
            bad.len(),
            all.len(),
            each.collect::<Vec<_>>().join("\n"),
            story.join("\n")
        );
    }
    // It did try what it is about.
    let n = all.len() as u32;
    assert!(
        sum.switches > n / 2 && sum.kills > n / 4 && sum.renewed > n && sum.killed_sessions > n / 8,
        "{sum:?}"
    );
}
