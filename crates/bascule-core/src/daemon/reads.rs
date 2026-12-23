//! The quota reads, away from the loop. Each runs on a thread of its own: Claude Code may have to
//! renew the token first, the network may be slow or gone. The loop takes what a read brought at its
//! next turn, and meanwhile hears the limits, the commands and the sessions.

use super::{Daemon, Reply};
use crate::alive;
use crate::config::AccountList;
use crate::observe::{now_ms, AccountView};
use crate::paths::Paths;
use crate::usage::{self, Usage};
use crate::vault::{self, AccountState, Where};
use serde_json::json;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long what needs an account's numbers now waits for them, before it goes on with those known.
const WAIT: Duration = Duration::from_secs(8);
/// Reads made at the same moment when nothing hurries.
const LANES: usize = 2;
/// A token that ends within this is renewed before it is used; in a hurry, one that still lasts a
/// minute is good enough.
const MARGIN_MS: i64 = 10 * 60 * 1000;
const HURRY_MS: i64 = 60 * 1000;
/// How long a switch waits for a read to be done with the token of an account it moves. Past it, Claude
/// Code's own locks decide (`claude_locks`), and the switch goes on at a later turn.
const RENEWAL: Duration = Duration::from_secs(3);

/// What a read needs, taken along: the loop goes on changing its own.
pub(super) struct Job {
    paths: Paths,
    list: AccountList,
    name: String,
    resets: bool,
    margin_ms: i64,
    /// Claude Code may be renewing the account's token at this moment.
    renewing: Arc<AtomicBool>,
}

/// What a read brought.
pub(super) struct Read {
    name: String,
    /// None: the vault could not be read.
    state: Option<AccountState>,
    usage: Option<Usage>,
    error: Option<String>,
}

struct Running {
    since: Instant,
    renewing: Arc<AtomicBool>,
}

type How = dyn Fn(&Job) -> Read + Send + Sync;

pub(super) struct Reader {
    tx: Sender<Read>,
    rx: Receiver<Read>,
    running: BTreeMap<String, Running>,
    /// Accounts whose turn comes when a lane is free.
    queue: VecDeque<String>,
    /// Taken while something else waited for them: still to be looked at.
    taken: Vec<String>,
    /// « Re-read quotas » waits for these accounts.
    pub(super) rereads: Vec<(Reply, Vec<String>)>,
    /// How a read is made, and how long one is waited for (replaced in tests).
    pub(super) how: Arc<How>,
    pub(super) patience: Duration,
}

impl Reader {
    /// Claude Code may be renewing this account's token now: its sign-in must not move meanwhile.
    fn renewing(&self, name: &str) -> bool {
        let r = self.running.get(name);
        r.is_some_and(|r| r.renewing.load(Ordering::SeqCst))
    }

    /// Nothing is read, and nothing waits to be.
    #[cfg(test)]
    pub(super) fn is_quiet(&self) -> bool {
        self.running.is_empty() && self.queue.is_empty()
    }
}

#[cfg(test)]
impl Job {
    pub(super) fn name(&self) -> &str {
        &self.name
    }

    pub(super) fn renewing(&self, on: bool) {
        self.renewing.store(on, Ordering::SeqCst);
    }
}

#[cfg(test)]
impl Read {
    /// What a read brings, without a network.
    pub(super) fn made(job: &Job, usage: Result<Usage, String>) -> Read {
        let all = vault::states(&job.paths, &job.list).unwrap();
        Read {
            name: job.name.clone(),
            state: all.into_iter().find(|s| s.name == job.name),
            error: usage.as_ref().err().cloned(),
            usage: usage.ok(),
        }
    }
}

impl Default for Reader {
    fn default() -> Self {
        let (tx, rx) = channel();
        Reader {
            tx,
            rx,
            running: BTreeMap::new(),
            queue: VecDeque::new(),
            taken: vec![],
            rereads: vec![],
            how: Arc::new(read),
            patience: WAIT,
        }
    }
}

/// A read's thread always answers: what stopped it (a panic, no thread to start) is a failed read.
struct Answer {
    tx: Sender<Read>,
    read: Option<Read>,
}

impl Answer {
    fn give(mut self, read: Read) {
        self.read = Some(read);
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        if let Some(r) = self.read.take() {
            let _ = self.tx.send(r);
        }
    }
}

/// One account's place, token and quotas. Slow: Claude Code's command, then the network.
fn read(job: &Job) -> Read {
    let place = || vault::state_of(&job.paths, &job.list, &job.name);
    let done = |state, usage, error| Read {
        name: job.name.clone(),
        state,
        usage,
        error,
    };
    let st = match place() {
        // A locked keychain, a disk error: what was known of it holds, until the next read; but
        // nothing goes to it meanwhile.
        Ok(Some(st)) if st.error.is_some() => {
            let e = st.error.clone().unwrap_or_default();
            return done(Some(st), None, Some(format!("states: {e}")));
        }
        Ok(Some(st)) => st,
        // Taken off the list since.
        Ok(None) => return done(None, None, None),
        Err(e) => return done(None, None, Some(format!("states: {e:#}"))),
    };
    let mut renewed = false;
    let (usage, error) = match st.place {
        Where::SignedOut => (None, Some("signed out".to_string())),
        // Out of reach: its numbers cannot be read, which is no failure to try again.
        _ if st.credential_manager.is_some() => (None, None),
        ref place => {
            let is_main = *place == Where::Active;
            let slot = if is_main {
                job.paths.main.clone()
            } else {
                job.paths.account_slot(&job.name)
            };
            // A token to renew first: Claude Code sends the refresh token, which serves no more from
            // then on. Never where the answer may not come back.
            let due = vault::due(&slot, job.margin_ms);
            renewed = due.as_ref().is_ok_and(|d| *d);
            let token = match due {
                Ok(true) if !crate::net::answers() => {
                    Err(anyhow::anyhow!("network: Anthropic does not answer"))
                }
                _ => vault::fresh_access(&slot, is_main, job.margin_ms),
            };
            job.renewing.store(false, Ordering::SeqCst);
            match token.and_then(|t| match t {
                Some(t) => usage::fetch(&t, job.resets),
                None => anyhow::bail!("no token"),
            }) {
                Ok(u) => (Some(u), None),
                Err(e) => (None, Some(format!("{e:#}"))),
            }
        }
    };
    // Its token is another one only if it was renewed.
    let again = renewed.then(|| place().ok().flatten()).flatten();
    let state = again.filter(|s| s.error.is_none()).unwrap_or(st);
    done(Some(state), usage, error)
}

impl Daemon {
    /// Start reading `name` now, unless it is being read.
    fn start_read(&mut self, name: &str, margin_ms: i64) {
        self.reader.queue.retain(|n| n != name);
        // Asked to end: nothing more starts.
        if self.reader.running.contains_key(name) || crate::stop::asked() {
            return;
        }
        // Until its token is known to be good.
        let renewing = Arc::new(AtomicBool::new(true));
        let job = Job {
            paths: self.paths.clone(),
            list: self.list.clone(),
            name: name.to_string(),
            resets: self.settings.read_resets,
            margin_ms,
            renewing: renewing.clone(),
        };
        let answer = Answer {
            tx: self.reader.tx.clone(),
            read: Some(Read {
                name: name.to_string(),
                state: None,
                usage: None,
                error: Some("the read stopped on an error of its own".into()),
            }),
        };
        let since = Instant::now();
        self.reader
            .running
            .insert(name.to_string(), Running { since, renewing });
        let how = self.reader.how.clone();
        let _ = alive::spawn("read", move || {
            let read = how(&job);
            answer.give(read);
        });
    }

    /// Have `name` read when a lane is free.
    fn queue_read(&mut self, name: &str) {
        let r = &mut self.reader;
        if !r.running.contains_key(name) && !r.queue.iter().any(|n| n == name) {
            r.queue.push_back(name.to_string());
        }
    }

    /// The reads that ended since the last turn, then what follows from them; the next ones start.
    pub(super) fn take_reads(&mut self) {
        while let Ok(r) = self.reader.rx.try_recv() {
            self.note_read(r);
        }
        for name in std::mem::take(&mut self.reader.taken) {
            self.after_read(&name);
        }
        while self.reader.running.len() < LANES {
            let Some(name) = self.reader.queue.pop_front() else {
                break;
            };
            self.start_read(&name, MARGIN_MS);
        }
        // « Re-read quotas »: answered once every read it asked for is over, and shown.
        let r = &mut self.reader;
        let (running, queue) = (&r.running, &r.queue);
        let left = |n: &String| running.contains_key(n) || queue.contains(n);
        let all = std::mem::take(&mut r.rereads).into_iter();
        let (wait, over): (Vec<_>, Vec<_>) = all.partition(|(_, names)| names.iter().any(left));
        r.rereads = wait;
        if !over.is_empty() {
            self.publish();
            for (reply, _) in over {
                let _ = reply.send(Ok(self.read_report()));
            }
        }
    }

    /// Read `names` now, all at once, and wait for them a few seconds; what comes later is taken
    /// at a later turn.
    pub(super) fn read_now(&mut self, names: &[String]) {
        for n in names {
            self.start_read(n, HURRY_MS);
        }
        let until = Instant::now() + self.reader.patience;
        while names.iter().any(|n| self.reader.running.contains_key(n)) {
            let left = until.saturating_duration_since(Instant::now());
            match self.reader.rx.recv_timeout(left) {
                Ok(r) => self.note_read(r),
                Err(_) => break,
            }
        }
    }

    /// Fresh numbers of an account, if they come within a few seconds.
    pub(super) fn read_account(&mut self, name: &str) {
        self.read_now(&[name.to_string()]);
    }

    /// Whether an account's numbers are older than `fresh`, and a read could give better ones: none
    /// is under way, and Anthropic does not refuse them for now.
    pub(super) fn is_old(&self, name: &str, fresh: Duration) -> bool {
        let held = self.backoff.get(name).is_some_and(|t| Instant::now() < *t);
        let old = self.read_at.get(name).is_none_or(|t| t.elapsed() > fresh);
        old && !held && !self.reader.running.contains_key(name)
    }

    /// A read ended: the account's numbers, or when to try again.
    fn note_read(&mut self, r: Read) {
        let Read {
            name,
            state,
            usage,
            error,
        } = r;
        let since = self.reader.running.remove(&name).map(|r| r.since);
        if self.list.by_name(&name).is_none() {
            return;
        }
        self.read_at.insert(name.clone(), Instant::now());
        self.plan_retry(&name, error.as_deref());
        // A switch since the read began: where the account is now counts, not where it was.
        let moved = since.is_none_or(|t| self.switched_at.is_some_and(|s| s >= t));
        let state = if moved || state.is_none() {
            let now = vault::state_of(&self.paths, &self.list, &name);
            now.ok().flatten().or(state)
        } else {
            state
        };
        let known = self.accounts.get(&name);
        // It cannot be read just now: what was known of it holds, but for that.
        let state = match (state, known) {
            (Some(s), Some(v)) if s.error.is_some() => AccountState {
                error: s.error,
                ..v.state.clone()
            },
            (Some(s), _) => s,
            (None, Some(v)) => v.state.clone(),
            (None, None) => return,
        };
        if let Some(t) = state.token.as_ref().and_then(|t| t.tier.clone()) {
            self.tiers.insert(name.clone(), t);
        }
        // Keep the last good numbers when a read fails, unless the account has no usable sign-in here
        // (none, one that ended, one out of reach): its numbers will not move.
        let usage = match state.place {
            Where::SignedOut => None,
            _ if state.credential_manager.is_some() => None,
            _ => usage.or_else(|| known.and_then(|v| v.usage.clone())),
        };
        self.accounts.insert(
            name.clone(),
            AccountView {
                state,
                usage,
                usage_error: error,
            },
        );
        self.reader.taken.push(name);
    }

    /// When an account whose read ended this way is read again, sooner or later than the regular
    /// reads.
    fn plan_retry(&mut self, name: &str, error: Option<&str>) {
        // A network failure (no connection yet, a proxy, a certificate) is retried soon, with a
        // growing delay, rather than at the next regular read.
        match error {
            // Claude Code did not refresh the token: try again at the next regular read (each try
            // runs Claude Code), never with the expired token, which Anthropic answers with 429s.
            Some(e) if e.starts_with("refresh:") => {
                self.failures.remove(name);
                self.retry_at.remove(name);
            }
            Some(e) if usage::retry_after(e).is_none() && e != "signed out" => {
                let n = self.failures.entry(name.to_string()).or_insert(0);
                *n += 1;
                let delay = Duration::from_secs((30u64 << (*n - 1).min(4)).min(300));
                self.retry_at
                    .insert(name.to_string(), Instant::now() + delay);
                // The network is gone for every account: the others wait as long, one try is
                // enough to know.
                if e.contains(usage::NO_ANSWER) {
                    for other in std::mem::take(&mut self.reader.queue) {
                        self.read_at.insert(other.clone(), Instant::now());
                        self.retry_at.insert(other, Instant::now() + delay);
                    }
                }
                if let Some(e) = e.strip_prefix("states: ") {
                    if *self.failures.get(name).unwrap_or(&0) == 1 {
                        self.event("error", json!({"where": "states", "error": e}));
                    }
                }
            }
            _ => {
                self.failures.remove(name);
                self.retry_at.remove(name);
            }
        }
        if let Some(wait) = error.and_then(usage::retry_after) {
            // A day at most: a time past what a clock can hold would stop the service.
            let wait = wait.clamp(
                self.settings.rate_limit_backoff_minutes.max(1) * 60,
                24 * 3600,
            );
            self.backoff
                .insert(name.to_string(), Instant::now() + Duration::from_secs(wait));
            self.event(
                "usage.rate_limited",
                json!({"account": name, "retry_after_s": wait}),
            );
        }
    }

    /// What an account's new numbers lead to: for the one in use its walls and thresholds, for
    /// another one the switch that found nobody.
    fn after_read(&mut self, name: &str) {
        let active = self.active();
        if active.as_deref() == Some(name) {
            self.after_active_read(name);
            return;
        }
        let Some(w) = self.wanted.take() else { return };
        // Of the account that was left since, or of long ago: the next read of the one in use
        // decides again.
        if active.as_deref() != Some(w.from.as_str())
            || w.at.elapsed() > Duration::from_secs(300)
            || !self.can_auto()
        {
            return;
        }
        self.switch_away_again(w);
    }

    /// Start the reads that are due: the account in use first, then the resting ones. `all`: every
    /// account that may be read, whatever was read before. Returns which ones.
    pub(super) fn read_due(&mut self, all: bool) -> Vec<String> {
        let mut asked = vec![];
        // An update restarts the service in a moment: a token renewed then could be lost with it.
        if self.updating() && !all {
            return asked;
        }
        let active = self.active();
        let mut names: Vec<String> = self.list.accounts.iter().map(|a| a.name.clone()).collect();
        names.sort_by_key(|n| Some(n) != active.as_ref());
        // A sign-in runs in a resting account's vault entry: a read could refresh its tokens
        // there meanwhile; it is read once the sign-in ends.
        let signing = crate::login::busy().filter(|n| Some(n) != active.as_ref());
        for name in names {
            if signing.as_ref() == Some(&name) {
                continue;
            }
            let period = if Some(&name) == active.as_ref() {
                Duration::from_secs(self.settings.active_poll_seconds.max(15))
            } else {
                Duration::from_secs(self.settings.reread_resting_minutes.max(1) * 60)
            };
            let now = Instant::now();
            let held = self.backoff.get(&name).is_some_and(|t| now < *t);
            let again = self.retry_at.get(&name);
            let due = match again {
                Some(t) => now >= *t,
                None => self
                    .read_at
                    .get(&name)
                    .is_none_or(|t| t.elapsed() >= period),
            };
            if !held && (all || due) {
                self.queue_read(&name);
                asked.push(name);
            }
        }
        // They start at once, not a turn later.
        self.take_reads();
        asked
    }

    /// A read may be having Claude Code renew the token of an account a switch moves: it is let
    /// finish, for a moment.
    pub(super) fn wait_for_renewals(&mut self, names: &[&str]) {
        let until = Instant::now() + RENEWAL;
        while names.iter().any(|n| self.reader.renewing(n)) && Instant::now() < until {
            if let Ok(r) = self.reader.rx.recv_timeout(Duration::from_millis(50)) {
                self.note_read(r);
            }
        }
    }

    /// At the start: where each account stands, from the disk, and the numbers read before the
    /// service started again (`snapshot.json`), with the time they were read, until its first
    /// read ends. The window, and a limit in the first seconds, find them at once.
    pub(super) fn start_accounts(&mut self) {
        self.restate();
        let last = crate::kept::last_state(&self.paths).unwrap_or_default();
        let now = now_ms();
        for a in last["accounts"].as_array().into_iter().flatten() {
            let Some(v) = a["name"].as_str().and_then(|n| self.accounts.get_mut(n)) else {
                continue;
            };
            let old = serde_json::from_value::<Usage>(a["usage"].clone()).ok();
            // The week's window is over for all of them after that.
            let old = old.filter(|u| (0..7 * 86_400_000).contains(&(now - u.fetched_at)));
            let gone = v.state.place == Where::SignedOut || v.state.credential_manager.is_some();
            if v.usage.is_none() && !gone {
                v.usage = old;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{sim, Slot, Step};
    use std::cell::RefCell;
    use std::rc::Rc;

    /// On a Mac each look at a sign-in runs a program: a read leaves the other accounts' alone.
    #[test]
    fn a_read_looks_at_its_own_account_only() {
        let root = std::env::temp_dir().join(format!("bascule-reads-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut paths = Paths::from_env();
        paths.state = root.join("state");
        paths.vault = root.join("state/accounts");
        paths.files_only = true;
        paths.main = Slot::config_dir(root.join("main")).files_only();
        let mut list = AccountList::default();
        for n in ["a", "b", "c"] {
            list.add(&format!("{n}@x.io")).unwrap();
            let object = json!({"emailAddress": format!("{n}@x.io"), "accountUuid": n});
            paths.account_slot(n).set_account(Some(&object)).unwrap();
        }
        for (slot, n) in [(&paths.main, "a"), (&paths.account_slot("b"), "b")] {
            crate::store::private_dir(&slot.dir).unwrap();
            let oauth = json!({"accessToken": n, "refreshToken": n, "accountUuid": n});
            slot.set_oauth(Some(&oauth)).unwrap();
        }
        // Signed out: nothing is asked of Anthropic.
        let job = Job {
            paths,
            list,
            name: "c".into(),
            resets: false,
            margin_ms: MARGIN_MS,
            renewing: Arc::new(AtomicBool::new(true)),
        };
        let looked = Rc::new(RefCell::new(vec![]));
        let into = looked.clone();
        let hook = move |s: Step| {
            if let Step::Read(f) = s {
                if f.ends_with(".credentials.json") {
                    let folder = f.parent().and_then(|d| d.file_name()).unwrap();
                    into.borrow_mut().push(folder.to_owned());
                }
            }
            Ok(())
        };
        let Ok(r) = sim::run(hook, || read(&job)) else {
            unreachable!()
        };
        assert_eq!(r.error.as_deref(), Some("signed out"));
        assert_eq!(*looked.borrow(), ["main", "c"]);
        std::fs::remove_dir_all(root).unwrap();
    }
}
