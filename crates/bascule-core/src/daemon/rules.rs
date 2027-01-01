//! Which account Claude Code works with: what the sessions need and what each account can do, given
//! to `crate::engine`, which decides; the switches that follow, and what happens when nobody has
//! room. Looked at again whenever something changes, and once a minute.

use super::notices::Why;
use super::plans::NO_PLAN;
use super::strings::tr;
use super::{Daemon, Entry, SwitchInfo};
use crate::engine::{self, Candidate, Cause, Need, Room, Situation, Stuck, Trust};
use crate::observe::{now_ms, AccountView};
use crate::store::sign_in_ended;
use crate::usage::Usage;
use crate::vault::Where;
use serde_json::json;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Numbers older than this are read again before a switch relies on them.
const NOW_MS: i64 = 120_000;
/// An account that could not be taken is left out for this long (minutes), the first time and the next
/// ones: the fault may pass, and be nobody's (a full disk).
const UNFIT: [u64; 3] = [1, 5, 30];
/// A model counts as used lately for this long after its last answer, and as at work after the refusal of
/// an agent.
const LATELY_MS: i64 = 3_600_000;
/// A service that starts waits this long for the first numbers of the account in use, before it decides
/// on the ones the last run left.
const FIRST: Duration = Duration::from_secs(10);
/// How many turns (seconds) somebody unknown is in use before it is said.
const UNLISTED: u32 = 60;
/// A session's figures are the account's when they name the same reset, give or take this.
pub(super) const SAME_RESET_MS: i64 = 10 * 60_000;

/// What the rules keep between two looks.
#[derive(Default)]
pub(super) struct Rules {
    /// Something changed since the last look: a read, a limit, a sign-in, a setting.
    pub look_again: bool,
    pub looked: Option<Instant>,
    /// The sessions nobody can take now.
    pub stuck: Option<Stuck>,
    /// The windows a report of another program named, until an account has room on them.
    named: Vec<String>,
    /// When a session was last seen at work.
    pub worked_ms: i64,
    /// The windows accounts nobody could read refused a session on: the reset they named, and when.
    pub unread: HashMap<(String, String), (i64, i64)>,
    /// The models agents were refused on, with their session, and when: nothing tells of the agents that
    /// are answered.
    agents: HashMap<(String, String), i64>,
    unfit: HashMap<String, Unfit>,
    /// The windows over their threshold when the person chose the account in use.
    accepted: Vec<String>,
    /// What the journal last said of windows over their threshold with nowhere to go, and of a full
    /// model nobody uses.
    near: String,
    idle: String,
    /// The account in use is over a threshold, and nobody else has room at all.
    pub alone: bool,
    /// That nobody can take over is not said now: a report that comes next has more to say.
    pub hushed: bool,
    /// How full a window of the account in use is by its sessions' own figures, past the last read.
    figures: f64,
    /// The account in use at the last turn, and for how many turns nobody has been.
    pub seen: Option<String>,
    nobody: u32,
    /// The one that was in use when another sign-in came in Claude Code's place, not by a switch: what
    /// became of its own is looked at (`the_one_left`).
    pub left: Option<String>,
    /// The accounts signed in or imported here since the last look (after the start).
    pub started: Option<Instant>,
    pub arrived: Vec<String>,
}

/// An account a switch could not take: until when it is left out, why, and how many times in a row.
struct Unfit {
    until: Instant,
    why: String,
    times: usize,
}

/// What came of looking for an account.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Moved {
    /// The one in use has room.
    Stays,
    To(String),
    /// Claude Code holds the switch up for a moment: it goes on by itself (`held_switch_tick`).
    Waits(String),
    /// Some have room and could not be taken: which ones, and why.
    Failed(Vec<(String, String)>),
    /// Nobody has room (`Rules::stuck`).
    Nowhere,
    /// A reset Anthropic offers this account is being used: the sessions wait for it.
    Refills(String),
}

impl Daemon {
    /// At the start, before any read: where each account stands, from the disk, and its last numbers,
    /// which the last run left in its state (the usage API may not answer for a while, and an account
    /// without numbers is the last one to be chosen).
    pub(super) fn start_accounts(&mut self) {
        self.restate();
        self.look_at_folder();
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
        self.rules.started = Some(Instant::now());
        // The person's own choice holds across an update.
        let by_hand = self.last_switch.as_ref().filter(|s| s.manual);
        let chosen = by_hand.map(|s| s.to.clone());
        if chosen.is_some() && chosen == self.active() {
            self.rules.accepted = self.over_threshold(&chosen.unwrap_or_default());
        }
    }

    /// The windows of an account over their threshold, by its last read.
    fn over_threshold(&self, name: &str) -> Vec<String> {
        let windows = self.usage_of(name).into_iter().flat_map(|u| &u.windows);
        windows
            .filter(|w| w.percent >= self.settings.threshold_for(engine::threshold_key(&w.name)))
            .map(|w| w.name.clone())
            .collect()
    }

    /// The accounts' part of a turn of the service's loop.
    pub(super) fn accounts_tick(&mut self) {
        self.step("reads", |d| {
            d.take_reads();
            d.look_at_figures();
            let _ = d.read_due(false);
        });
        self.step("resets", |d| d.claims_tick());
        self.step("account in use", |d| d.who_is_in_use());
        self.step("sessions without the mod", |d| d.look_for_unseen());
        self.step("claude auth", |d| d.auth_tick());
        self.step("plans", |d| d.plans_tick());
        self.step("rules", |d| d.look_at_rules());
    }

    /// The choice is looked at when something changed, when an account comes back, and once a minute.
    fn look_at_rules(&mut self) {
        self.mods.lock().unwrap().watch = self.watch_from();
        let now = now_ms();
        if self.at_work() {
            self.rules.worked_ms = now;
        }
        // An account is back: read first, another computer may have used it since.
        let back = self.waiting_return.clone().filter(|(_, at)| now >= *at);
        let minute = Duration::from_secs(60);
        if let Some((name, _)) = back.as_ref().filter(|(n, _)| !self.read_held(n)) {
            if self.read_at.get(name).is_none_or(|t| t.elapsed() >= minute) {
                self.read_account(name);
            }
        }
        let old = self.rules.looked.is_none_or(|t| t.elapsed() >= minute);
        let first = self.rules.looked.is_none()
            && self.rules.started.is_some_and(|t| t.elapsed() < FIRST)
            && self.active().is_some_and(|a| self.reader.reading(&a));
        if (self.rules.look_again || back.is_some() || old) && !first {
            self.review();
            self.tell_unread();
            self.keep_help();
        }
    }

    /// What a session stopped now is told of what would get it going, when the loop cannot answer in time
    /// (`control::standing`): nothing while another account has room.
    fn keep_help(&self) {
        let help = match self.active() {
            Some(a) if !self.room_elsewhere(&a) => self.help_words(&self.lang(), true, false).0,
            _ => String::new(),
        };
        self.mods.lock().unwrap().help = help;
    }

    // ---- what is known ----------------------------------------------------------------------

    /// What the sessions ask of an account now. `named`: the windows a limit was just met on.
    pub(super) fn need(&self, named: &[String]) -> Need {
        let now = now_ms();
        let mut need = Need {
            windows: [named, &self.rules.named].concat(),
            working: self.unseen.models.clone(),
            ..Default::default()
        };
        for s in self.sessions.values() {
            let Some((at, model)) = self.models.get(s.conversation()) else {
                continue;
            };
            let at: chrono::DateTime<chrono::Utc> = (*at).into();
            if matches!(s.status.as_str(), "busy" | "waiting") {
                need.working.push(model.clone());
            } else if now - at.timestamp_millis() < LATELY_MS {
                need.lately.push(model.clone());
            }
        }
        for ((session, model), at) in &self.rules.agents {
            if now - at < LATELY_MS && self.sessions.contains_key(session) {
                need.working.push(model.clone());
            }
        }
        for e in self.resume.values().filter(|e| e.waits()) {
            need.waiting.extend(self.model_of(e));
        }
        for models in [&mut need.working, &mut need.waiting, &mut need.lately] {
            models.sort();
            models.dedup();
        }
        need
    }

    /// An agent of this session was refused, and asked for these models: they are at work.
    pub(super) fn agents_use(&mut self, session: &str, models: Vec<String>) {
        let now = now_ms();
        self.rules.agents.retain(|_, at| now - *at < LATELY_MS);
        let its = models.into_iter().map(|m| ((session.to_string(), m), now));
        self.rules.agents.extend(its);
    }

    /// The model's window a refusal's words name (« You've hit your Fable limit »), among those the
    /// accounts have.
    pub(super) fn window_in_words(&self, words: &str) -> Option<String> {
        let words = [words.to_string()];
        let named =
            |w: &&String| engine::window_model(w).is_some() && engine::window_in_use(w, &words);
        let usages = self.accounts.values().filter_map(|v| v.usage.as_ref());
        let mut windows = usages.flat_map(|u| &u.windows).map(|w| &w.name);
        windows.find(named).cloned()
    }

    /// The model a stopped session asks for, as `engine::window_in_use` reads it: the one its refusal
    /// names (the person may have taken another since its last answer), else that answer's.
    pub(super) fn model_of(&self, e: &Entry) -> Option<String> {
        let words = e.message.clone();
        let named = words.filter(|m| self.window_in_words(m).is_some());
        named.or_else(|| self.models.get(&e.conversation).map(|(_, m)| m.clone()))
    }

    /// Whether sessions work now, whatever their model.
    pub(super) fn at_work(&self) -> bool {
        let busy = |s: &crate::claude_mod::Session| s.status == "busy";
        self.sessions.values().any(busy) || self.unseen.count > 0
    }

    /// Whether somebody works with Claude Code here, waits for it, or did within the hour.
    pub(super) fn used_lately(&self) -> bool {
        let need = self.need(&[]);
        let asks = self.sessions.values().any(|s| s.status == "waiting");
        let waits = self.resume.values().any(|e| e.waits());
        let worked = !need.working.is_empty() || !need.lately.is_empty();
        asks || waits || worked || now_ms() - self.rules.worked_ms < LATELY_MS || self.at_work()
    }

    /// An account's numbers. For the one in use, what its sessions were told with their last answers
    /// counts too, when it is more: it is there before the next read, and only ever late.
    pub(super) fn numbers(&self, name: &str, in_use: bool) -> Option<Usage> {
        let mut u = self.usage_of(name)?.clone();
        if !in_use {
            return Some(u);
        }
        let since = self.last_switch.as_ref().map_or(0, |s| s.at_ms);
        for s in self.sessions.values() {
            if s.limits_at_ms
                .is_none_or(|t| t <= since || t <= u.fetched_at)
            {
                continue;
            }
            for l in &s.limits {
                let Some(w) = u.windows.iter_mut().find(|w| w.name == l.kind) else {
                    continue;
                };
                let reset = w.resets_at.as_deref().and_then(engine::parse_ms);
                let same = reset
                    .zip(l.resets_at_ms)
                    .is_some_and(|(a, b)| (a - b).abs() < SAME_RESET_MS);
                if same && l.percent > w.percent {
                    // Its wall is the limit's to tell, with the turn it stops.
                    w.percent = l.percent.min(99.0);
                }
            }
        }
        Some(u)
    }

    /// A session was told more of the account in use than its last read says, and near its limit: that
    /// is looked at now, and the account is read soon (once a minute at most).
    fn look_at_figures(&mut self) {
        let active = self.active().unwrap_or_default();
        let from = self.watch_from();
        let more = self.numbers(&active, true).zip(self.usage_of(&active));
        let figures = more.map_or(0.0, |(now, read)| {
            let past = |w: &&crate::usage::Window| {
                w.percent >= from && read.window(&w.name).is_some_and(|r| w.percent > r.percent)
            };
            let all = now.windows.iter().filter(past).map(|w| w.percent);
            all.fold(0.0, f64::max)
        });
        if figures > self.rules.figures {
            self.rules.look_again = true;
            let read = self.read_at.get(&active);
            if read.is_some_and(|t| t.elapsed() >= Duration::from_secs(60))
                && !self.reader.is_slow()
                && self.room_elsewhere(&active)
            {
                self.read_at.remove(&active);
            }
        }
        self.rules.figures = figures;
    }

    /// An account as the choice sees it: the one in use, or another one of the rotation.
    pub(super) fn candidate(&self, name: &str, in_use: bool) -> Candidate {
        let v = self.accounts.get(name);
        let token = v.and_then(|v| v.state.token.as_ref());
        let subscription = token.and_then(|t| t.subscription.as_deref());
        let tier = token
            .and_then(|t| t.tier.as_deref())
            .or(self.tiers.get(name).map(String::as_str));
        let usage = self.numbers(name, in_use);
        let fresh = (self.settings.reread_resting_minutes as i64 * 2 * 60_000).max(3_600_000);
        let doubtful = self
            .reader
            .unread
            .get(name)
            .is_some_and(|u| matches!(u.kind, "refresh" | "refused"));
        let at_rest = |v: &AccountView| v.state.place == Where::Resting && v.state.error.is_none();
        let resting = v.is_some_and(at_rest);
        Candidate {
            name: name.to_string(),
            available: !in_use && resting && !self.left_out(name),
            trust: engine::trust(usage.as_ref(), subscription, doubtful, now_ms(), fresh),
            size: engine::plan_size(tier, subscription),
            ends: token.and_then(|t| t.refresh_expires_at),
            usage,
        }
    }

    /// The windows another program's report named count until an account has room on them.
    pub(super) fn keep_named(&mut self, windows: &[String]) {
        self.rules.named = windows.to_vec();
    }

    /// Whether Claude Code can do nothing with this account: its sign-in ended, or Anthropic refuses it, or
    /// its plan.
    pub(super) fn signed_out(&self, name: &str) -> bool {
        let out = |v: &AccountView| v.state.place == Where::SignedOut;
        self.is_refused(name) || self.no_plan(name) || self.accounts.get(name).is_some_and(out)
    }

    /// Why Claude Code can do nothing with it.
    fn why_signed_out(&self, name: &str) -> Why {
        let ended = self.accounts.get(name).and_then(|v| v.state.ended.clone());
        let ended = ended.or(self.is_refused(name).then(|| "refused".into()));
        let ended = ended.or(self.no_plan(name).then(|| NO_PLAN.into()));
        Why::SignedOut(ended.unwrap_or_else(|| "no_sign_in".into()))
    }

    /// Whether an account cannot be taken now: a switch to it failed, Anthropic refuses its sign-in or its
    /// plan, or this computer's company does not accept its organization.
    fn left_out(&self, name: &str) -> bool {
        let unfit = self.rules.unfit.get(name);
        unfit.is_some_and(|u| Instant::now() < u.until)
            || self.is_refused(name)
            || self.no_plan(name)
            || self.auth.barred.contains(name)
    }

    /// The other accounts of the rotation, the next one after `active` first.
    fn others(&self, active: Option<&str>) -> Vec<Candidate> {
        let all: Vec<String> = self.list.accounts.iter().map(|a| a.name.clone()).collect();
        let mut names = engine::rotation(&self.settings, &all);
        if let Some(i) = names.iter().position(|n| Some(n.as_str()) == active) {
            names.rotate_left(i);
            names.remove(0);
        }
        names.iter().map(|n| self.candidate(n, false)).collect()
    }

    /// Whether the person has to choose another account for the sessions: one has room, and they turned
    /// the automatic switch off (not when nothing can be switched, `credman.rs`).
    pub(super) fn theirs_to_choose(&self, active: &str) -> bool {
        let by_itself = self.settings.auto_switch && self.settings.switch_on_limit;
        let may = !self.observe_only && self.credman.is_none();
        may && !by_itself && self.room_elsewhere(active)
    }

    /// Whether another account could take the sessions of `active`.
    pub(super) fn room_elsewhere(&self, active: &str) -> bool {
        let others = self.others(Some(active));
        others
            .iter()
            .any(|c| c.available && self.room(c, None, &[]) == Room::Yes)
    }

    fn room(&self, c: &Candidate, model: Option<&str>, windows: &[String]) -> Room {
        let margin = self.settings.reset_margin_seconds as i64 * 1000;
        let marks = self.exhausted.get(&c.name);
        engine::room_for(c, marks, model, windows, now_ms(), margin)
    }

    /// Whether `account` can take now a session that uses `model` and stopped on `windows`, else when
    /// it can.
    pub(super) fn room_for(&self, account: &str, model: Option<&str>, windows: &[String]) -> Room {
        let in_use = self.active().as_deref() == Some(account);
        self.room(&self.candidate(account, in_use), model, windows)
    }

    /// From how full a window the sessions' mods report each point more: a while before the first
    /// threshold.
    fn watch_from(&self) -> f64 {
        let s = &self.settings;
        let least = ["five_hour", "seven_day"].map(|w| s.threshold_for(w));
        (least[0].min(least[1]) - 10.0).max(1.0)
    }

    /// How long after a switch a session may still use the account it left: its request was under
    /// way, or Claude Code keeps its sign-in in memory for a while (`Slot::keeps_ms`).
    pub(super) fn settle_ms(&self) -> i64 {
        (self.settings.collect_seconds as i64 * 1000).max(self.paths.main.keeps_ms())
    }

    // ---- deciding ---------------------------------------------------------------------------

    /// Look at what the sessions need and at what each account can do, and act on it.
    pub(super) fn review(&mut self) -> Moved {
        self.settle(&[], None)
    }

    /// The same, a limit having just been met on `named`, which `why` tells.
    pub(super) fn settle(&mut self, named: &[String], why: Option<Why>) -> Moved {
        self.rules.look_again = false;
        self.rules.looked = Some(Instant::now());
        let now = now_ms();
        let margin = self.settings.reset_margin_seconds as i64 * 1000;
        self.exhausted.retain(|_, e| {
            e.keep(|_, m| (m.until_ms + margin > now).then_some(m.until_ms));
            !e.ends.is_empty()
        });
        let Some(active) = self.active() else {
            // Nobody is in use: nobody is waited for.
            self.waiting_return = None;
            self.rules.stuck = None;
            return Moved::Stays;
        };
        // Begun before a limit, and sessions have been stopped since, by that limit or as Claude Code can do
        // nothing more with the account: it is waited for as one of theirs.
        let out = self.signed_out(&active);
        let out = out.then(|| self.why_signed_out(&active));
        if let Some(h) = self.held_switch.as_mut() {
            if let (Why::Over(_), Some(why)) = (&h.why, why.or(out)) {
                h.why = why;
            }
            return Moved::Waits(h.to.clone());
        }
        if let Some(account) = self.refilling(&active) {
            return Moved::Refills(account);
        }
        // It was signed out at the last look, which may be over: /logout in Claude Code, then /login with
        // the same account.
        let known = self.accounts.get(&active).map(|v| &v.state.place);
        if known == Some(&Where::SignedOut) {
            self.restate();
        }
        let started = Instant::now();
        let mut checked: Vec<String> = vec![];
        let mut failed: Vec<(String, String)> = vec![];
        let mut all_read = false;
        loop {
            let need = self.need(named);
            let own = self.candidate(&active, true);
            let others = self.others(Some(&active));
            let signed_out = self.signed_out(&active);
            let gap = self.settings.min_switch_gap_seconds as i64 * 1000;
            // Sessions wait: an account that was full when the person chose it is theirs no more.
            let waits = self.resume.values().any(|e| e.waits());
            let full = |w: &str| own.usage.as_ref().and_then(|u| u.window(w));
            let full = |w: &&String| waits && full(w).is_some_and(|w| w.percent >= 100.0);
            let accepted: Vec<String> = self
                .rules
                .accepted
                .iter()
                .filter(|w| !full(w))
                .cloned()
                .collect();
            let needs = [&need.windows, &need.working, &need.waiting];
            let out = self.claims.kept.left_out(now_ms());
            let mut d = engine::decide(&Situation {
                now: now_ms(),
                settings: &self.settings,
                active: Some(&own),
                signed_out,
                others: &others,
                marks: &self.exhausted,
                need: &need,
                accepted: &accepted,
                automatic: self.can_auto(),
                just_switched: self
                    .last_switch
                    .as_ref()
                    .is_some_and(|s| now_ms() - s.at_ms < gap),
                refills: engine::Refills {
                    mode: self.use_mode(),
                    wanted: waits || self.at_work() || needs.iter().any(|n| !n.is_empty()),
                    out: &out,
                },
            });
            if let Some(r) = d.refill.take() {
                // Another computer of these accounts may have used a reset since they were read: nobody
                // has room on numbers of now, or none is used.
                let left = self.reader.patience.saturating_sub(started.elapsed());
                if r.why == engine::NONE_LEFT && !all_read && !left.is_zero() {
                    all_read = true;
                    let all = others.iter().filter(|c| c.available);
                    let mut all: Vec<String> = all.map(|c| c.name.clone()).collect();
                    all.push(active.clone());
                    if self.read_together(all, left) {
                        continue;
                    }
                }
                let begun = self.use_by_itself(&r);
                if r.why != engine::WOULD_BE_LOST {
                    // One that could not begin is left out: what else is there?
                    if !begun {
                        continue;
                    }
                    return Moved::Refills(r.account);
                }
            }
            let Some(pick) = d.go else {
                self.say_idle(&own, &need);
                let out = self.kept_out(&active, &need.windows);
                // Another account has more room when one was just tried.
                let near = if failed.is_empty() { d.near } else { vec![] };
                self.near(&active, &near);
                let Some(s) = d.stuck else {
                    self.at_ease(&active);
                    if !failed.is_empty() || !near.is_empty() {
                        self.tell_unfit(&out);
                    }
                    return if failed.is_empty() {
                        Moved::Stays
                    } else {
                        Moved::Failed(failed)
                    };
                };
                // One has room, and could not be taken: that is what there is to say.
                self.nowhere(&active, s, out.is_empty());
                self.tell_unfit(&out);
                return if out.is_empty() {
                    Moved::Nowhere
                } else {
                    Moved::Failed(out)
                };
            };
            // Numbers of a while ago: the ones of now decide, when they come within seconds.
            let left = self.reader.patience.saturating_sub(started.elapsed());
            // Before a limit, nobody can be moved while Claude Code's own file cannot be written.
            let no_use = matches!(pick.cause, Cause::Over(_)) && self.moves_error.is_some();
            if self.is_old(&pick.to) && !no_use && !checked.contains(&pick.to) && !left.is_zero() {
                self.read_within(&pick.to, left);
                checked.push(pick.to);
                continue;
            }
            let why = match (&why, &pick.cause) {
                (Some(w), Cause::Wall(_)) => w.clone(),
                (_, Cause::SignedOut) => self.why_signed_out(&active),
                (_, Cause::Wall(w)) => {
                    // The account waited for, and its time came.
                    let awaited = |(n, at): &(String, i64)| *n == pick.to && now_ms() >= *at;
                    if self.waiting_return.as_ref().is_some_and(awaited) {
                        Why::Return
                    } else {
                        Why::Wall(w.clone())
                    }
                }
                (_, Cause::Over(over)) => Why::Over(over.clone()),
            };
            match self.take(&pick.to, &why, false, pick.trust) {
                Ok(_) => {
                    let out = self.kept_out(&pick.to, &need.windows);
                    self.tell_unfit(&out);
                    return Moved::To(pick.to);
                }
                Err(e) if crate::claude_locks::busy(&e) => return Moved::Waits(pick.to),
                Err(e) => {
                    failed.push((pick.to, format!("{e:#}")));
                    // Nobody's fault: the others would fail too. Else another one is tried.
                    if matches!(why, Why::Over(_)) && self.moves_error.is_some() {
                        return Moved::Failed(failed);
                    }
                }
            }
        }
    }

    /// A switch could not take this account: the others are looked at.
    pub(super) fn leave_out_for_now(&mut self, name: &str, error: &str) {
        self.rules.look_again = true;
        let times = self.rules.unfit.get(name).map_or(0, |u| u.times);
        let minutes = UNFIT[times.min(UNFIT.len() - 1)];
        let unfit = Unfit {
            until: Instant::now() + Duration::from_secs(minutes * 60),
            why: error.into(),
            times: times + 1,
        };
        self.rules.unfit.insert(name.to_string(), unfit);
    }

    /// The switch to `held` waits for Claude Code, which renews its token there, and sessions are stopped:
    /// another account that can take them all, on numbers of now, is taken instead. Whether one was, or
    /// waits in its turn. Else `held` goes on being waited for: it has room, so nobody is told that no
    /// account is left, and no offered reset is used.
    pub(super) fn take_another(&mut self, held: &str, why: &Why) -> bool {
        // Nobody is in use (a first sign-in): there is nothing to take elsewhere.
        let Some(active) = self.active() else {
            return false;
        };
        let named = why.windows();
        let started = Instant::now();
        let mut checked: Vec<String> = vec![];
        let pick = loop {
            let need = self.need(named);
            let own = self.candidate(&active, true);
            let mut others = self.others(Some(&active));
            others.retain(|c| {
                let room = |model: Option<&str>| self.room(c, model, named) == Room::Yes;
                c.name != held && room(None) && need.waiting.iter().all(|m| room(Some(m)))
            });
            let known = self.accounts.get(&active).map(|v| &v.state.place);
            let d = engine::decide(&Situation {
                now: now_ms(),
                settings: &self.settings,
                active: Some(&own),
                signed_out: self.is_refused(&active)
                    || self.no_plan(&active)
                    || known == Some(&Where::SignedOut),
                others: &others,
                marks: &self.exhausted,
                need: &need,
                accepted: &[],
                automatic: self.can_auto(),
                just_switched: false,
                refills: Default::default(),
            });
            let Some(pick) = d.go else {
                return false;
            };
            let left = self.reader.patience.saturating_sub(started.elapsed());
            if checked.contains(&pick.to) || !self.is_old(&pick.to) || left.is_zero() {
                break pick;
            }
            self.read_within(&pick.to, left);
            checked.push(pick.to);
        };
        let waits = self.held_switch.take();
        match self.take(&pick.to, why, false, pick.trust) {
            Err(e) if !crate::claude_locks::busy(&e) => {
                // It could not be taken, and is left out for that: `held` still has room.
                self.held_switch = waits;
                false
            }
            _ => true,
        }
    }

    /// Whether an account's numbers are of a while ago, and can be read again now.
    fn is_old(&self, name: &str) -> bool {
        let read = self.usage_of(name).map_or(0, |u| u.fetched_at);
        now_ms() - read > NOW_MS && !self.read_held(name)
    }

    /// The accounts that have room on `windows` but could not be taken lately, or not be read: which
    /// ones, and why.
    fn kept_out(&self, active: &str, windows: &[String]) -> Vec<(String, String)> {
        let others = self.others(Some(active));
        let why = |name: &str| {
            let unread = self.accounts.get(name)?.state.error.clone();
            let unfit = self.rules.unfit.get(name);
            let unfit = unfit.filter(|u| u.until > Instant::now());
            unread.or_else(|| unfit.map(|u| u.why.clone()))
        };
        others
            .iter()
            .filter(|c| self.room(c, None, windows) == Room::Yes)
            .filter_map(|c| Some((c.name.clone(), why(&c.name)?)))
            .collect()
    }

    /// The account in use has room for everything.
    fn at_ease(&mut self, active: &str) {
        self.rules.named.clear();
        self.waiting_return = None;
        if self.rules.stuck.take().is_some() {
            self.event("all_exhausted.over", json!({"account": active}));
            // Said to be back later, it is.
            if self.said.has("nowhere all") {
                self.tell_back(active);
            }
        }
        self.said.forget_all(|k| k.starts_with("nowhere "));
    }

    /// Nobody can take some sessions: they wait for the first account back.
    fn nowhere(&mut self, active: &str, s: Stuck, told: bool) {
        let may = self.can_auto() && self.settings.switch_on_limit;
        let signed_out = s.cause == Cause::SignedOut;
        self.rules.stuck = Some(s.clone());
        // The other sessions go on again: that nobody had room is over.
        if s.partly {
            self.said.forget("nowhere all");
        }
        // With the automatic switch off, others may have room: the sessions wait for this account.
        if !may && !signed_out {
            self.waiting_return = None;
            if self.theirs_to_choose(active) {
                self.tell_choose(active, &s);
            }
            return;
        }
        self.waiting_return = s.back.clone();
        if told && !self.rules.hushed {
            self.tell_nowhere(active, &s);
        }
    }

    /// The account in use is over its threshold and nobody has clearly more room: in the journal when
    /// it starts and at each point more; the person is told once what would help.
    fn near(&mut self, active: &str, over: &[(String, f64)]) {
        let text = over
            .iter()
            .map(|(w, p)| format!("{w} {p:.0}%"))
            .collect::<Vec<_>>()
            .join(", ");
        let key = if text.is_empty() {
            String::new()
        } else {
            format!("{active} {text}")
        };
        if self.rules.near != key {
            self.rules.near = key;
            if !text.is_empty() {
                self.event(
                    "anticipate.no_room",
                    json!({"active": active, "over": text}),
                );
            }
        }
        // At the limit, another one may still do: with older numbers, none at all, or a few points.
        let windows: Vec<String> = over.iter().map(|(w, _)| w.clone()).collect();
        let full = |c: &Candidate| matches!(self.room(c, None, &windows), Room::Until(_));
        let others = self.others(Some(active));
        let alone = others.iter().filter(|c| c.available).all(full);
        self.rules.alone = alone && !over.is_empty();
        if alone {
            self.tell_near(active, over);
        }
    }

    /// A model's window is over its threshold and no session uses that model: said once.
    fn say_idle(&mut self, own: &Candidate, need: &Need) {
        let used = [&need.working[..], &need.waiting[..]].concat();
        let over: Vec<String> = own
            .usage
            .iter()
            .flat_map(|u| &u.windows)
            .filter(|w| engine::window_model(&w.name).is_some())
            .filter(|w| !engine::window_in_use(&w.name, &used))
            .filter(|w| w.percent >= self.settings.threshold_for("model"))
            .map(|w| format!("{} {:.0}%", w.name, w.percent))
            .collect();
        let on = self.can_auto()
            && self.settings.anticipate
            && self.settings.anticipate_model_windows
            && !over.is_empty();
        let text = if on {
            format!("{} {}", own.name, over.join(", "))
        } else {
            String::new()
        };
        if self.rules.idle == text {
            return;
        }
        self.rules.idle = text;
        if on {
            self.event(
                "anticipate.model_idle",
                json!({"active": own.name, "over": over.join(", "), "working_models": used,
                    "sessions": self.sessions.len(), "unseen": self.unseen.count}),
            );
        }
    }

    /// A limit was met on these windows of `name`, until `until_ms` (each has its own end at the next
    /// read, `unmark`).
    pub(super) fn mark_exhausted(&mut self, name: &str, windows: Vec<String>, until_ms: i64) {
        let e = self.exhausted.entry(name.to_string()).or_default();
        for w in &windows {
            e.mark(w, until_ms, now_ms());
        }
        self.rules.look_again = true;
    }

    // ---- who is in use ----------------------------------------------------------------------

    /// Claude Code changed account without Claude Bascule: a sign-in or a sign-out made in Claude
    /// Code itself, or nobody signed in yet.
    fn who_is_in_use(&mut self) {
        if self.observe_only {
            return;
        }
        if let Some(active) = self.active() {
            self.rules.nobody = 0;
            self.rules.arrived.clear();
            self.said.forget("unlisted");
            let before = self.rules.seen.replace(active.clone());
            if before.as_ref().is_some_and(|b| *b != active) {
                // The pages published from now on are its own (`artifacts::timeline`).
                self.event("account.changed", json!({"from": before, "to": active}));
                self.look_for(before.clone());
                self.after_switch(before, &active, &Why::InClaudeCode, true);
            }
            return;
        }
        // Not in the middle of a write: the same for two turns; then now and then (on macOS, a look
        // at the keychain runs a program), and at once when somebody was signed in here.
        self.rules.nobody += 1;
        if self.rules.nobody % 10 != 2 && self.rules.arrived.is_empty() {
            return;
        }
        // It cannot be read just now (a locked keychain): nothing is known of it.
        let Ok(oauth) = self.paths.main.oauth() else {
            return;
        };
        let signed_in = oauth.is_some_and(|o| sign_in_ended(&o, now_ms()).is_none());
        match self.paths.main.email() {
            Some(email) if signed_in => self.adopt_account(&email),
            _ if signed_in => {}
            _ => {
                if let Some(before) = self.rules.seen.take() {
                    self.restate();
                    self.event("claude.signed_out", json!({"account": before}));
                    self.said.first("logged_out", "", 0);
                    self.tell_signed_out(&before);
                }
                self.first_sign_in();
            }
        }
    }

    /// Claude Code is signed in to an account that is not in the list: it joins it, as at the first
    /// start. In a rotation the person made, it stays out until they add it.
    fn adopt_account(&mut self, email: &str) {
        // The tokens there are not that account's. For a minute, a name an older session wrote back.
        if let Some(name) = self.list.by_email(email).map(|a| a.name.clone()) {
            if self.rules.nobody > UNLISTED && self.said.first("unlisted", &name, 0) {
                self.event("claude.unlisted", json!({"name": name}));
                self.tell_unlisted(&name);
                self.look_for(self.rules.seen.clone());
            }
            return;
        }
        let added = {
            let _one = crate::config::editing();
            let file = self.paths.accounts_file();
            let name = self.list.add(email);
            name.and_then(|name| self.list.save(&file).map(|()| name))
        };
        match added {
            Ok(name) => {
                let out = !self.settings.rotation.is_empty();
                self.event(
                    "accounts.adopted",
                    json!({"name": name, "in_rotation": !out}),
                );
                self.tell_adopted(&name, out);
                let before = self.rules.seen.replace(name.clone());
                self.tell_sessions(before.as_deref(), &name, now_ms());
                self.look_for(before);
                self.restate();
                // The open sessions go on with it, at their next message.
                let _ = self.approve_moves(true);
            }
            // Tried again in a minute.
            Err(e) => {
                self.rules.nobody = 0;
                let e = format!("{e:#}");
                if self.said.first("adopt", &e, 0) {
                    self.event("error", json!({"where": "accounts.adopt", "error": e}));
                }
            }
        }
    }

    /// Nobody is signed in to Claude Code, and an account was just signed in or imported here: Claude
    /// Code uses it. The person has just asked for it, whatever the automatic switch says. After a
    /// sign-out made in Claude Code, a renewal that ends by itself is not the person's word.
    pub(super) fn first_sign_in(&mut self) {
        let mut arrived = std::mem::take(&mut self.rules.arrived);
        if self.said.has("logged_out") {
            let hub = self.web.lock().unwrap();
            let by_itself = hub.renew_flow.as_ref().filter(|f| !f.sitting);
            let renewed = by_itself.map(|f| &f.account);
            arrived.retain(|n| Some(n) != renewed);
        }
        if arrived.is_empty() {
            return;
        }
        let mut others: Vec<Candidate> = arrived.iter().map(|n| self.candidate(n, false)).collect();
        let need = self.need(&[]);
        while !others.is_empty() {
            let d = engine::decide(&Situation {
                now: now_ms(),
                settings: &self.settings,
                active: None,
                signed_out: true,
                others: &others,
                marks: &self.exhausted,
                need: &need,
                accepted: &[],
                automatic: true,
                just_switched: false,
                refills: Default::default(),
            });
            let to = d.go.map_or(others[0].name.clone(), |p| p.to);
            match self.take(&to, &Why::FirstSignIn, false, Trust::Fresh) {
                Ok(_) => return,
                // Held up for a moment, it goes on by itself.
                Err(e) if crate::claude_locks::busy(&e) => return,
                Err(_) => others.retain(|c| c.name != to),
            }
        }
    }

    /// An account's sign-in is where it was not at the last look: one just signed in is read, and
    /// taken if somebody waits for it.
    pub(super) fn place_changed(&mut self, name: &str, before: Option<Where>, now: &Where) {
        if before.as_ref() == Some(now) {
            return;
        }
        // Read at the next turn rather than at the next regular read.
        self.read_at.remove(name);
        self.retry_at.remove(name);
        self.rules.unfit.remove(name);
        self.rules.look_again = true;
        let new = !matches!(before, Some(Where::Resting | Where::Active));
        // Signed in again: with another organization's plan, maybe.
        if new && self.rules.started.is_some() {
            self.plan_signed_in(name);
        }
        // What was asked for is there: refused in its turn, it is asked for again.
        let there = new && before.is_some();
        if let Some(asked) = self.kept.asked.as_mut().filter(|_| there) {
            asked.accounts.retain(|n| n != name);
        }
        if new && *now == Where::Resting && self.rules.started.is_some() {
            self.rules.arrived.push(name.to_string());
        }
    }

    /// Each session with the mod learns where Claude Code went: after its first answer there, it says that Claude has
    /// read the conversation again (`readAgain` in the mod), with what of it an account cannot read of another's. Not
    /// one with a key or a sign-in of its own: it stays where it is.
    fn tell_sessions(&self, from: Option<&str>, to: &str, now: i64) {
        if self.on_a_key() {
            return;
        }
        let (lang, to) = (self.lang(), self.label(to));
        let its = json!({"type": "account", "from": from.map(|f| self.label(f)), "to": to, "at_ms": now, "lang": lang,
            "keeps_ms": self.paths.main.keeps_ms(),
            "text": tr(&lang, "account_reread").replace("{a}", &to), "more": tr(&lang, "account_thinking")});
        let mut hub = self.mods.lock().unwrap();
        let all = hub.sessions.values();
        let all = all.filter(|s| !s.older_mod() && !self.on_its_own(s));
        let all: Vec<String> = all.map(|s| s.session.clone()).collect();
        for id in all {
            hub.give(&id, its.clone());
        }
    }

    /// What they said of it.
    pub(super) fn rereads_tick(&mut self) {
        let all = std::mem::take(&mut self.mods.lock().unwrap().rereads);
        for (session, tokens) in all {
            self.session_event("session.reread", &session, json!({"tokens": tokens}));
        }
    }

    /// What follows a switch, whoever made it.
    pub(super) fn after_switch(&mut self, from: Option<String>, to: &str, why: &Why, manual: bool) {
        let now = now_ms();
        // Where each one is now; both are read soon.
        self.restate();
        // Chosen by hand, whatever its numbers: only a limit makes Claude Code leave it for them.
        self.rules.accepted = if manual {
            self.over_threshold(to)
        } else {
            vec![]
        };
        self.rules.unfit.remove(to);
        if manual {
            self.exhausted.remove(to);
            // They may have just paid: the first request says.
            self.plan_unknown(to);
        }
        self.last_switch = Some(SwitchInfo {
            at_ms: now,
            from: from.clone(),
            to: to.to_string(),
            reason: why.to_string(),
            manual,
        });
        self.waiting_return = None;
        self.rules.stuck = None;
        self.rules.seen = Some(to.to_string());
        if !manual {
            self.said.forget("nowhere all");
            self.said.forget("nowhere signed_out");
            self.said.forget("nowhere no_plan");
        }
        self.said.forget("no switch");
        self.web_follow(to);
        self.account_is(to);
        self.tell_sessions(from.as_deref(), to, now);
        if self.settings.republish_artifacts {
            self.pages_owed(from, to, false);
        } else {
            self.pages_forget();
        }
        // The sessions that wait for an account go on this one.
        self.collect_after_switch(now);
    }
}

#[cfg(test)]
impl Daemon {
    pub fn left_out_for(&self, name: &str) -> Duration {
        self.rules.unfit[name].until - Instant::now()
    }

    /// The while an account nobody can read is left for is over.
    pub fn taken_back_unread(&mut self) {
        self.exhausted.clear();
        self.rules
            .unread
            .values_mut()
            .for_each(|(_, at)| *at -= 600_000);
    }

    pub fn an_hour_without_agents(&mut self) {
        self.rules
            .agents
            .values_mut()
            .for_each(|at| *at -= LATELY_MS);
    }

    pub fn left_out_no_more(&mut self, name: &str) {
        self.rules.unfit.get_mut(name).unwrap().until = Instant::now();
    }
}
