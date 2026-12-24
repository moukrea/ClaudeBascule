//! The quota reads, away from the loop. Each runs on a thread of its own: Claude Code may have to
//! renew the token first, the network may be slow or gone. The loop takes what a read brought at its
//! next turn, and meanwhile hears the limits, the commands and the sessions.

use super::{Daemon, Reply};
use crate::alive;
use crate::config::AccountList;
use crate::engine::{self, Fill};
use crate::observe::{now_ms, AccountView};
use crate::paths::Paths;
use crate::store::{fp, Slot};
use crate::usage::{self, Usage};
use crate::vault::{self, AccountState, Where};
use serde_json::json;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long what needs numbers now waits for them, before it goes on with those known: the account in
/// use after a limit, then the ones a switch looks at, all together. The mod waits 8 s for the answer.
const WAIT: Duration = Duration::from_secs(4);
/// Whatever the service is at, it does not read an account twice within this. A switch, a new sign-in,
/// the person's « Re-read quotas » and, once, a limit go before: `read_at` is then forgotten.
pub(super) const APART: Duration = Duration::from_secs(20);
/// Reads made at the same moment when nothing hurries.
const LANES: usize = 2;
/// A token that ends within this is renewed before it is used; in a hurry, one that still lasts a
/// minute is good enough.
const MARGIN_MS: i64 = 10 * 60 * 1000;
const HURRY_MS: i64 = 60 * 1000;
/// How long a switch waits for a read to be done with the token of an account it moves. Past it, Claude
/// Code's own locks decide (`claude_locks`), and the switch goes on at a later turn.
const RENEWAL: Duration = Duration::from_secs(3);
/// A pause after a refusal (429) lasts an hour at most, whatever the answer asks.
const PAUSE_MAX_S: u64 = 3600;
/// Read more often than the settings say, the account in use was refused: not again for this long.
const SLOW: Duration = Duration::from_secs(6 * 3600);
/// With nobody free, the resting accounts are read as often as the one in use.
const STUCK_EVERY: Duration = Duration::from_secs(300);
/// A network that fails for less than this is not worth a word.
const HICCUP_MS: i64 = 5 * 60_000;

type Token = dyn Fn(&Slot, bool, i64) -> anyhow::Result<Option<String>> + Send + Sync;
type Renew = dyn Fn(&Slot, bool) -> anyhow::Result<()> + Send + Sync;
type Fetch = dyn Fn(&str, bool) -> anyhow::Result<Usage> + Send + Sync;
type Plan = dyn Fn(&str) -> anyhow::Result<String> + Send + Sync;

/// Where the numbers come from: Claude Code keeps the token fresh, Anthropic's usage API answers.
/// The tests put their own.
#[derive(Clone)]
pub(super) struct Source {
    pub token: Arc<Token>,
    /// Have Claude Code renew a token Anthropic refuses, whatever its own date says.
    pub renew: Arc<Renew>,
    pub fetch: Arc<Fetch>,
    /// Where a token's plan stands (`plans.rs`).
    pub plan: Arc<Plan>,
}

impl Default for Source {
    fn default() -> Self {
        Source {
            // A token to renew first: Claude Code sends the refresh token, which serves no more from
            // then on. Never where the answer may not come back.
            token: Arc::new(|slot, is_main, margin| match vault::due(slot, margin) {
                Ok(true) if !crate::net::answers() => {
                    anyhow::bail!("network: Anthropic does not answer")
                }
                _ => vault::fresh_access(slot, is_main, margin),
            }),
            renew: Arc::new(|slot, is_main| {
                anyhow::ensure!(crate::net::answers(), "network: Anthropic does not answer");
                vault::renew_refused(slot, is_main)
            }),
            fetch: Arc::new(usage::fetch),
            plan: Arc::new(usage::plan_state),
        }
    }
}

/// What a read needs, taken along: the loop goes on changing its own.
pub(super) struct Job {
    paths: Paths,
    list: AccountList,
    name: String,
    resets: bool,
    margin_ms: i64,
    source: Source,
    /// The token Claude Code renews if it is refused once more (`renewable`).
    renew: Option<String>,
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
    /// The token it was made with (its fingerprint), and whether Claude Code was asked to renew it.
    token: Option<String>,
    renewed: bool,
}

/// The numbers of an account stopped coming.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Unread {
    pub kind: &'static str,
    pub since_ms: i64,
    /// The journal has it.
    pub logged: bool,
}

/// An account refused at its last reads, since then.
struct Denied {
    token: String,
    since_ms: i64,
    /// Claude Code was asked to renew its token: once.
    renewed: bool,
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
    /// The token each pause (`Daemon::backoff`) was earned with: another one is read at once.
    paused: HashMap<String, String>,
    /// The accounts Anthropic refuses (401, 403), since their last good read.
    denied: HashMap<String, Denied>,
    /// How fast the windows of the account in use fill, in points a minute, and how soon it is read
    /// again.
    speeds: HashMap<String, f64>,
    active_every: Option<Duration>,
    pub(super) slow_until: Option<Instant>,
    /// Why the numbers of an account stopped coming, and since when.
    pub(super) unread: HashMap<String, Unread>,
    pub(super) source: Source,
    /// « Re-read quotas » waits for these accounts.
    pub(super) rereads: Vec<(Reply, Vec<String>)>,
    /// How a read is made, and how long one is waited for (replaced in tests).
    pub(super) how: Arc<How>,
    pub(super) patience: Duration,
    pub(super) apart: Duration,
    /// The last account read for a limit, and when.
    for_limit: Option<(String, Instant)>,
    /// Since when no read gets an answer of Anthropic's, of whatever account; None while they do.
    pub(super) silent_ms: Option<i64>,
}

impl Reader {
    /// Claude Code may be renewing this account's token now: its sign-in must not move meanwhile.
    pub(super) fn renewing(&self, name: &str) -> bool {
        let r = self.running.get(name);
        r.is_some_and(|r| r.renewing.load(Ordering::SeqCst))
    }

    /// Whether an account is being read, or will be in a moment.
    pub(super) fn reading(&self, name: &str) -> bool {
        self.running.contains_key(name) || self.queue.iter().any(|n| n == name)
    }

    /// Reading the account in use more often than the settings say was refused lately.
    pub(super) fn is_slow(&self) -> bool {
        self.slow_until.is_some_and(|t| Instant::now() < t)
    }

    /// A read ended so. Whether Anthropic answers again, after a silence.
    fn hears(&mut self, error: Option<&str>, now: i64) -> bool {
        match answered(error) {
            Some(true) => self.silent_ms.take().is_some(),
            Some(false) => {
                self.silent_ms.get_or_insert(now);
                false
            }
            None => false,
        }
    }

    /// An account was removed from the list: nothing of it is kept for another of the same name.
    pub(super) fn forget(&mut self, kept: &[String]) {
        self.paused.retain(|n, _| kept.contains(n));
        self.denied.retain(|n, _| kept.contains(n));
        self.unread.retain(|n, _| kept.contains(n));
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
            token: None,
            renewed: false,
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
            paused: HashMap::new(),
            denied: HashMap::new(),
            speeds: HashMap::new(),
            active_every: None,
            slow_until: None,
            unread: HashMap::new(),
            source: Source::default(),
            rereads: vec![],
            how: Arc::new(read),
            patience: WAIT,
            apart: APART,
            for_limit: None,
            silent_ms: None,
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
    let mut done = Read {
        name: job.name.clone(),
        state: None,
        usage: None,
        error: None,
        token: None,
        renewed: false,
    };
    let st = match place() {
        Ok(Some(st)) => st,
        // Taken off the list since.
        Ok(None) => return done,
        Err(e) => {
            done.error = Some(format!("states: {e:#}"));
            return done;
        }
    };
    if let Some(e) = &st.error {
        // A locked keychain, a disk error: what was known of it holds, until the next read; but
        // nothing goes to it meanwhile.
        done.error = Some(format!("states: {e}"));
        done.state = Some(st);
        return done;
    }
    // Out of reach: its numbers cannot be read, which is no failure to try again.
    if st.credential_manager.is_some() {
        done.state = Some(st);
        return done;
    }
    let numbers = match st.place {
        Where::SignedOut => Err("signed out".to_string()),
        ref place => {
            let is_main = *place == Where::Active;
            let slot = if is_main {
                job.paths.main.clone()
            } else {
                job.paths.account_slot(&job.name)
            };
            numbers(job, &slot, is_main, &mut done)
        }
    };
    match numbers {
        Ok(u) => done.usage = Some(u),
        Err(e) => done.error = Some(e),
    }
    // Its token is another one only if it was renewed: on a Mac, each look runs a program.
    let seen = st.token.as_ref().map(|t| &t.access);
    let changed = st.place != Where::SignedOut && (done.renewed || done.token.as_ref() != seen);
    let again = changed.then(|| place().ok().flatten()).flatten();
    done.state = again.filter(|s| s.error.is_none()).or(Some(st));
    done
}

/// The token, and Anthropic's answer to it. A second refusal has Claude Code renew it: it comes back
/// good, or the sign-in is known to be over (Claude Code empties it).
fn numbers(job: &Job, slot: &Slot, is_main: bool, done: &mut Read) -> Result<Usage, String> {
    let text = |e: anyhow::Error| format!("{e:#}");
    let token = |margin| match (job.source.token)(slot, is_main, margin) {
        Ok(Some(t)) => Ok(t),
        Ok(None) => Err("no token".to_string()),
        Err(e) => Err(text(e)),
    };
    let first = token(job.margin_ms)?;
    job.renewing.store(false, Ordering::SeqCst);
    done.token = Some(fp(&first));
    let answer = (job.source.fetch)(&first, job.resets).map_err(text);
    let refused = matches!(&answer, Err(e) if usage::error_kind(e) == "refused");
    if !refused || done.token != job.renew {
        return answer;
    }
    job.renewing.store(true, Ordering::SeqCst);
    let error = (job.source.renew)(slot, is_main).err().map(text);
    job.renewing.store(false, Ordering::SeqCst);
    match error {
        // Nothing to run it with: that is what there is to say.
        Some(e) if usage::error_kind(&e) == "claude_missing" => return Err(e),
        Some(e) if e.starts_with("network:") => return answer,
        _ => done.renewed = true,
    }
    match token(0) {
        Ok(new) if new != first => {
            done.token = Some(fp(&new));
            (job.source.fetch)(&new, job.resets).map_err(text)
        }
        // The same, none any more, or moved meanwhile (a switch).
        _ => answer,
    }
}

/// Nobody answered at all, as a read's error says it: no connection, no name found. Not a server's error.
fn no_answer(error: &str) -> bool {
    error.contains(usage::NO_ANSWER) || error.starts_with("network:")
}

/// Whether a read got an answer of Anthropic's: its numbers, a refusal (a 429 too), a server's error. False:
/// nobody's, or a page of the network's in its place. None when it asked nothing.
fn answered(error: Option<&str>) -> Option<bool> {
    let Some(e) = error else { return Some(true) };
    match usage::error_kind(e) {
        "rate_limited" | "refused" | "no_plan" | "unknown_answer" => Some(true),
        "blocked" => Some(false),
        "network" if no_answer(e) => Some(false),
        "network" if e.starts_with("usage: HTTP") => Some(true),
        _ => None,
    }
}

impl Daemon {
    /// Start reading `name` now, unless it is being read, or just was.
    fn start_read(&mut self, name: &str, margin_ms: i64) {
        self.reader.queue.retain(|n| n != name);
        // Asked to end: nothing more starts.
        let just = (self.read_at.get(name)).is_some_and(|t| t.elapsed() < self.reader.apart);
        if just || self.reader.running.contains_key(name) || crate::stop::asked() {
            return;
        }
        // Until its token is known to be good.
        let renewing = Arc::new(AtomicBool::new(true));
        let job = Job {
            paths: self.paths.clone(),
            list: self.list.clone(),
            name: name.to_string(),
            resets: self.settings.reads_resets(),
            margin_ms,
            source: self.reader.source.clone(),
            renew: self.renewable(name),
            renewing: renewing.clone(),
        };
        let answer = Answer {
            tx: self.reader.tx.clone(),
            read: Some(Read {
                name: name.to_string(),
                state: None,
                usage: None,
                error: Some("the read stopped on an error of its own".into()),
                token: None,
                renewed: false,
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

    /// Read an account now and wait for its numbers, a few seconds at most (`patience`); what comes
    /// later is taken at a later turn.
    pub(super) fn read_account(&mut self, name: &str) {
        self.read_within(name, self.reader.patience);
    }

    /// The numbers of an account a limit was met on. What a read said just before says nothing of it:
    /// the account is read again at once, but once in ten seconds: a session refused although there was
    /// room is tried again after fifteen, and what it is told then may be news.
    pub(super) fn read_for_limit(&mut self, name: &str) -> Option<&Usage> {
        let mut since = now_ms();
        // One that has ended since the last turn is of before the limit: once taken, it is no read under
        // way that this one would wait for.
        while let Ok(r) = self.reader.rx.try_recv() {
            self.note_read(r);
        }
        let last = self.reader.for_limit.as_ref();
        if last.is_some_and(|(n, t)| n == name && t.elapsed() < self.reader.apart / 2) {
            since -= self.reader.apart.as_millis() as i64;
        } else {
            self.reader.for_limit = Some((name.to_string(), Instant::now()));
            self.read_at.remove(name);
        }
        self.read_account(name);
        self.usage_of(name).filter(|u| u.fetched_at >= since)
    }

    /// Read these accounts now, all together, unless that was done a moment ago, and wait for their
    /// numbers like `read_within`. Whether there was one to read.
    pub(super) fn read_together(&mut self, mut names: Vec<String>, wait: Duration) -> bool {
        let since = now_ms() - crate::resets::JUST_MS;
        let old = |u: Option<&Usage>| u.is_none_or(|u| u.fetched_at < since);
        names.retain(|n| old(self.usage_of(n)) && !self.read_held(n));
        for name in &names {
            self.read_at.remove(name);
            self.start_read(name, HURRY_MS);
        }
        let until = Instant::now() + wait;
        for name in &names {
            self.wait_for(name, until);
        }
        !names.is_empty()
    }

    pub(super) fn read_within(&mut self, name: &str, wait: Duration) {
        self.start_read(name, HURRY_MS);
        self.wait_for(name, Instant::now() + wait);
    }

    fn wait_for(&mut self, name: &str, until: Instant) {
        while self.reader.running.contains_key(name) {
            let left = until.saturating_duration_since(Instant::now());
            match self.reader.rx.recv_timeout(left) {
                Ok(r) => self.note_read(r),
                Err(_) => break,
            }
        }
    }

    /// Anthropic refuses this account's reads for now (429): not before its pause is over, unless it
    /// has another token by then (a new sign-in, or a refresh).
    pub(super) fn read_held(&self, name: &str) -> bool {
        let paused = self.backoff.get(name).is_some_and(|t| Instant::now() < *t);
        let token = self
            .accounts
            .get(name)
            .and_then(|v| v.state.token.as_ref())
            .map(|t| &t.access);
        paused
            && match (self.reader.paused.get(name), token) {
                (Some(refused), Some(now)) => refused == now,
                _ => true,
            }
    }

    /// Whether Anthropic refuses this account's sign-in for good: its token was renewed, or could not
    /// be, and that changed nothing.
    pub(super) fn is_refused(&self, name: &str) -> bool {
        self.reader.denied.get(name).is_some_and(|d| d.renewed)
    }

    /// The token of an account Anthropic refused at its last read: refused again, it is to be renewed,
    /// that once. Only when it took another account's since: else the fault may be an incident's, and
    /// a renewal could then only lose a good sign-in.
    fn renewable(&self, name: &str) -> Option<String> {
        let d = self.reader.denied.get(name).filter(|d| !d.renewed)?;
        let taken = |v: &AccountView| v.usage.as_ref().is_some_and(|u| u.fetched_at >= d.since_ms);
        self.accounts.values().any(taken).then(|| d.token.clone())
    }

    /// The numbers a new sign-in was checked with (`signin.rs`).
    pub(super) fn numbers_came(&mut self, name: &str, usage: Usage) {
        self.note_read(Read {
            name: name.to_string(),
            state: None,
            usage: Some(usage),
            error: None,
            token: None,
            renewed: false,
        });
    }

    /// A read ended: the account's numbers, or when to try again.
    fn note_read(&mut self, r: Read) {
        let name = r.name;
        let since = self.reader.running.remove(&name).map(|r| r.since);
        if self.list.by_name(&name).is_none() {
            return;
        }
        // A switch since the read began, or a sign-in made in Claude Code meanwhile, which nobody has
        // noticed yet: where the account is now counts, not where it was.
        let in_use = self.active().as_deref() == Some(name.as_str());
        let moved = since.is_none_or(|t| self.switched_at.is_some_and(|s| s >= t))
            || (r.state.as_ref()).is_some_and(|s| (s.place == Where::Active) != in_use);
        let state = if moved || r.state.is_none() {
            let now = vault::state_of(&self.paths, &self.list, &name);
            now.ok().flatten().or(r.state)
        } else {
            r.state
        };
        let known = self.accounts.get(&name);
        // It cannot be read just now: what was known of it holds, but for that, and nothing goes to it
        // until it can.
        let state = match (state, known) {
            (Some(s), Some(v)) if s.error.is_some() => AccountState {
                error: s.error,
                ..v.state.clone()
            },
            (Some(s), _) => s,
            (None, Some(v)) => v.state.clone(),
            (None, None) => {
                self.read_at.insert(name, Instant::now());
                return;
            }
        };
        let now = now_ms();
        let kept = known.and_then(|v| v.usage.clone());
        // What the sessions the API cut wait for (`cuts.rs`).
        let back = self.reader.hears(r.error.as_deref(), now);
        let good = r.error.is_none() && in_use && self.reader.unread.contains_key(&name);
        // Of before its reset was used: what is known of it is truer.
        let late = r.usage.as_ref().is_some_and(|u| self.of_before(&name, u));
        let usage = r.usage.filter(|_| !late);
        let kind = r.error.as_deref().map(usage::error_kind);
        // Whatever the words, on an account whose plan is over: neither a new token nor a sign-in helps.
        let kind = match kind {
            Some("refused") if self.plan_is_over(&name) => Some("no_plan"),
            kind => kind,
        };
        self.plan_retry(&name, kind, r.error.as_deref(), r.token, r.renewed);
        if kind == Some("no_plan") {
            self.plan_refused_to_a_read(&name);
        }
        if let Some(u) = &usage {
            if in_use {
                self.learn_speed(kept.as_ref(), u);
            }
            self.unmark(&name, u);
            self.rules.unread.retain(|(n, _), _| *n != name);
        }
        if let Some(t) = state.token.as_ref().and_then(|t| t.tier.clone()) {
            self.tiers.insert(name.clone(), t);
        }
        // Without a usable sign-in here (none, one that ended, one out of reach), nothing could switch
        // to it and its numbers will not move.
        let out = state.place == Where::SignedOut || state.credential_manager.is_some();
        self.accounts.insert(
            name.clone(),
            AccountView {
                state,
                // The last good numbers stay when a read fails.
                usage: usage.or(kept).filter(|_| !out),
                usage_error: r.error,
            },
        );
        self.read_at.insert(name.clone(), Instant::now());
        if late {
            let soon = Instant::now() + Duration::from_secs(10);
            self.retry_at.insert(name.clone(), soon);
        }
        if in_use {
            self.look_at_credman(crate::credman::took(&self.paths.main));
            self.reader.active_every = Some(self.active_period(&name));
        }
        if out {
            self.reader.unread.remove(&name);
        } else {
            self.reading_changed(&name, kind, now);
        }
        self.rules.look_again = true;
        if kind == Some("disk") {
            self.cannot_save();
        }
        if in_use {
            self.look_for_a_new_sign_in();
        }
        if good {
            self.works_again(|_| true);
        } else if back {
            self.works_again(crate::resume::Cut::is_outage);
        }
    }

    /// When an account whose read ended this way is read again, sooner or later than the regular
    /// reads. A network failure (no connection yet, a proxy, a certificate) is tried again soon,
    /// with a growing delay.
    fn plan_retry(
        &mut self,
        name: &str,
        kind: Option<&str>,
        error: Option<&str>,
        token: Option<String>,
        renewed: bool,
    ) {
        if kind != Some("refused") {
            self.reader.denied.remove(name);
        }
        match kind {
            None => {
                self.backoff.remove(name);
                self.reader.paused.remove(name);
            }
            Some("rate_limited") => {
                let asked = error.and_then(usage::retry_after).unwrap_or(600);
                let least = self.settings.rate_limit_backoff_minutes.max(1) * 60;
                let wait = asked.min(PAUSE_MAX_S).max(least);
                let until = Instant::now() + Duration::from_secs(wait);
                self.backoff.insert(name.to_string(), until);
                if let Some(t) = token {
                    self.reader.paused.insert(name.to_string(), t);
                }
                self.reader.slow_until = Some(Instant::now() + SLOW);
                self.event(
                    "usage.rate_limited",
                    json!({"account": name, "retry_after_s": wait}),
                );
            }
            // Refused: at the regular pace, with the same token it would be refused again.
            Some("refused") => {
                let denied = self.reader.denied.entry(name.to_string());
                let d = denied.or_insert_with(|| Denied {
                    token: String::new(),
                    since_ms: now_ms(),
                    renewed: false,
                });
                d.token = token.unwrap_or_default();
                d.renewed |= renewed;
            }
            // Claude Code did not refresh the token: at the next regular read (each try runs Claude
            // Code), never with the expired token, which Anthropic answers with 429s.
            Some("refresh" | "signed_out") => {}
            // At the regular pace: another token would be refused too.
            Some("no_plan") => {}
            Some(_) => return self.retry_soon(name, error.unwrap_or_default()),
        }
        self.failures.remove(name);
        self.retry_at.remove(name);
    }

    fn retry_soon(&mut self, name: &str, error: &str) {
        let n = self.failures.get(name).copied().unwrap_or(0) + 1;
        self.failures.insert(name.to_string(), n);
        // A session an outage cut goes on when this works again.
        let most = if self.outage_waits() { 60 } else { 300 };
        let delay = Duration::from_secs((30u64 << (n - 1).min(4)).min(most));
        self.retry_at
            .insert(name.to_string(), Instant::now() + delay);
        // The network is gone for every account: the others wait as long, one try is enough to know.
        if no_answer(error) {
            for other in std::mem::take(&mut self.reader.queue) {
                self.read_at.insert(other.clone(), Instant::now());
                self.retry_at.insert(other, Instant::now() + delay);
            }
        }
        if let Some(e) = error.strip_prefix("states: ").filter(|_| n == 1) {
            self.event(
                "error",
                json!({"where": "states", "account": name, "error": e}),
            );
        }
    }

    /// An account is read at the next turn, whatever its last read said (but for a pause Anthropic asked);
    /// one that was just read, once `apart` is over: sessions are cut one after the other.
    pub(super) fn read_soon(&mut self, name: &str) {
        let last = self.read_at.get(name).copied();
        if let Some(t) = last.filter(|t| t.elapsed() < self.reader.apart) {
            self.retry_at.insert(name.into(), t + self.reader.apart);
            return;
        }
        self.read_at.remove(name);
        self.retry_at.remove(name);
    }

    /// An account is read soon, to know whether Anthropic answers: the one in use, else one it does not hold
    /// back (a 429).
    pub(super) fn read_any_soon(&mut self) {
        let active = self.active();
        let all = self.list.accounts.iter().map(|a| a.name.clone());
        let can = |n: &String| {
            let there = |v: &AccountView| v.state.place != Where::SignedOut;
            !self.read_held(n) && self.accounts.get(n).is_some_and(there)
        };
        let name = active.into_iter().chain(all).find(can);
        if let Some(name) = name {
            self.read_soon(&name);
        }
    }

    /// Whether nothing of Anthropic's answers this computer any more: the reads worked, and get no answer
    /// since. Claude Code can have a way out the service has not (a proxy): a session answered since says so.
    pub(super) fn offline(&self) -> bool {
        let Some(since) = self.reader.silent_ms else {
            return false;
        };
        let answered = |s: &crate::claude_mod::Session| {
            s.turn_end.as_deref() == Some("answer") && s.turn_at_ms > Some(since)
        };
        self.accounts.values().any(|v| v.usage.is_some()) && !self.sessions.values().any(answered)
    }

    /// How fast each window of the account in use fills, between its last two reads. (One that began
    /// again in between shows less: nothing is known of it.) Two reads a few seconds apart say nothing.
    fn learn_speed(&mut self, before: Option<&Usage>, now: &Usage) {
        let Some(b) = before else {
            self.reader.speeds.clear();
            return;
        };
        let minutes = (now.fetched_at - b.fetched_at) as f64 / 60_000.0;
        if minutes < 0.4 {
            return;
        }
        let speed = |w: &usage::Window| {
            let old = b.window(&w.name)?.percent;
            Some((w.name.clone(), (w.percent - old).max(0.0) / minutes))
        };
        self.reader.speeds = now.windows.iter().filter_map(speed).collect();
    }

    /// How soon the account in use is read again (`engine::next_read_in`).
    fn active_period(&mut self, name: &str) -> Duration {
        let every = self.settings.active_poll_seconds.max(15);
        // Nothing new comes of asking a refused token, or a dead network, more often.
        let failed = self
            .accounts
            .get(name)
            .is_none_or(|v| v.usage_error.is_some());
        let slow = failed || self.reader.is_slow();
        let Some(u) = self.usage_of(name).filter(|_| !slow).cloned() else {
            return Duration::from_secs(every);
        };
        let need = self.need(&[]);
        let fills: Vec<Fill> = u
            .windows
            .iter()
            .filter(|w| {
                engine::window_model(&w.name).is_none()
                    || engine::window_in_use(&w.name, &need.working)
            })
            .map(|w| Fill {
                window: w.name.clone(),
                percent: w.percent,
                threshold: self.settings.threshold_for(engine::threshold_key(&w.name)),
                speed: self.reader.speeds.get(&w.name).copied(),
            })
            .collect();
        let size = self.candidate(name, true).size;
        let working = !need.working.is_empty() || self.at_work();
        let next = engine::next_read_in(&fills, size, every, working, self.room_elsewhere(name));
        Duration::from_secs(next)
    }

    /// The numbers just read, later than a mark by a minute or more, are truer than it: a window
    /// with room again (an offered reset, a new plan, a week begun early, a mark that was wrong) is
    /// closed no more, and the others come back when the read says. Before that minute, and over the
    /// threshold, the usage API can still say 99 % of a window a session found full. A window it does
    /// not list keeps its mark, unless it is one of every model: those are listed while they run.
    fn unmark(&mut self, name: &str, read: &Usage) {
        let Some(e) = self.exhausted.get_mut(name) else {
            return;
        };
        let at = read.fetched_at;
        let mut u = read.clone();
        u.expire_resets(at);
        let settings = &self.settings;
        e.keep(|w, m| {
            if at - m.at_ms < 60_000 {
                return Some(m.until_ms);
            }
            let model = engine::window_model(w);
            let same =
                |x: &&usage::Window| model.is_some() && engine::window_model(&x.name) == model;
            match u.window(w).or_else(|| u.windows.iter().find(same)) {
                Some(w) => {
                    let full = w.percent >= settings.threshold_for(engine::threshold_key(&w.name));
                    let reset = w.resets_at.as_deref().and_then(engine::parse_ms);
                    full.then(|| reset.filter(|t| *t > at).unwrap_or(m.until_ms))
                }
                None => (model.is_some() && m.until_ms > at).then_some(m.until_ms),
            }
        });
        if e.ends.is_empty() {
            self.exhausted.remove(name);
        }
    }

    /// The numbers of an account stopped coming, or come again: in the journal, once each time (a
    /// pause after a 429 has its own line).
    fn reading_changed(&mut self, name: &str, kind: Option<&'static str>, now: i64) {
        let before = self.reader.unread.remove(name);
        let Some(kind) = kind else {
            if let Some(b) = before.filter(|b| b.logged || b.kind == "rate_limited") {
                self.event(
                    "usage.readable",
                    json!({"account": name, "after_s": (now - b.since_ms) / 1000}),
                );
            }
            return;
        };
        let since_ms = before.as_ref().map_or(now, |b| b.since_ms);
        let said = before.is_some_and(|b| b.logged && b.kind == kind);
        let new =
            !said && kind != "rate_limited" && (kind != "network" || now - since_ms >= HICCUP_MS);
        if new {
            let error = self.accounts.get(name).and_then(|v| v.usage_error.clone());
            self.event(
                "usage.unreadable",
                json!({"account": name, "kind": kind, "error": error}),
            );
        }
        self.reader.unread.insert(
            name.to_string(),
            Unread {
                kind,
                since_ms,
                logged: said || new,
            },
        );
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
        let mut resting = Duration::from_secs(self.settings.reread_resting_minutes.max(1) * 60);
        if self.rules.stuck.is_some() {
            resting = resting.min(STUCK_EVERY);
        }
        let every = Duration::from_secs(self.settings.active_poll_seconds.max(15));
        for name in names {
            let period = if Some(&name) == active.as_ref() {
                self.reader.active_every.unwrap_or(every)
            } else {
                resting
            };
            let now = Instant::now();
            let held = self.read_held(&name);
            let again = self.retry_at.get(&name);
            let due = match again {
                Some(t) => now >= *t,
                None => self
                    .read_at
                    .get(&name)
                    .is_none_or(|t| t.elapsed() >= period),
            };
            if !held && (all || due) {
                if all {
                    self.read_at.remove(&name);
                }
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
}

#[cfg(test)]
impl Daemon {
    pub fn active_every(&self) -> Duration {
        self.reader.active_every.unwrap_or_default()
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
            source: Source::default(),
            renew: None,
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
