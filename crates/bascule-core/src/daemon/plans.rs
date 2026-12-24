//! The accounts whose plan Claude Code cannot use any more: it ended, a payment is late, or their seat in
//! the organization is gone. Anthropic refuses every request then (403, « OAuth authentication is currently
//! not allowed for this organization »; `oauth_org_not_allowed` for Claude Code), and no new sign-in helps.
//! Such an account is left like one that is signed out: another one takes over, the sessions it stopped go
//! on there, and nobody goes back to it by itself as long as it lasts.
//!
//! A refusal alone does not say whose it is: a session can have a sign-in of its own, and Anthropic its
//! incidents. The account's profile does, with its biller's word on the plan. Against that word, or without
//! one, an account is left only when it refuses a session again and serves nobody meanwhile, for a while, and
//! not the next one after it: what is refused everywhere is the session itself.
//!
//! Seen for real on 1 and 8 December 2026: a switch to an account with a late payment, and every session of
//! the computer refused until its person came back.

use super::Daemon;
use crate::claude_mod::Session;
use crate::observe::now_ms;
use crate::resume::Cut;
use crate::store::{access_token, fp, TokenInfo};
use crate::sync::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 60 * MINUTE_MS;
/// How often the profile of an account left out, or in doubt, is asked; how long its word holds once it
/// gives none any more, and how much longer for it to be asked first when the computer was off meanwhile.
const LOOK_MS: i64 = 5 * MINUTE_MS;
const WORD_MS: i64 = 24 * HOUR_MS;
const ASK_MS: i64 = HOUR_MS;
/// Without that word, sessions are moved when they are refused once more this long after the first time.
const AGAIN_MS: i64 = 45_000;
/// Nobody goes back there by itself for so long, each time a little more; and no other account is left that
/// way within the hour.
const LEFT_MS: [i64; 4] = [15 * MINUTE_MS, HOUR_MS, 6 * HOUR_MS, 24 * HOUR_MS];
const ALONE_MS: i64 = HOUR_MS;
/// A doubt is forgotten when nothing is refused for this long; how often an account was left, after a week.
const DOUBT_MS: i64 = 11 * MINUTE_MS;
const TIMES_MS: i64 = 7 * 24 * HOUR_MS;
/// A request is refused this long after it went, at most.
const LATE_MS: i64 = 10_000;
/// A profile answers within this, or is not waited for; refused together, sessions have it asked once.
const ANSWER_MS: i64 = 10_000;
const TOGETHER_MS: i64 = 5_000;

/// Why such an account was left (`Why::SignedOut`).
pub(super) const NO_PLAN: &str = "no_plan";

/// By account: the plans that were refused, until one works again.
pub(super) type Plans = BTreeMap<String, Refusal>;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Refusal {
    /// When it was refused first, since anybody was served there, and last.
    first_ms: i64,
    last_ms: i64,
    /// Its biller's word on the plan, when that is not that it is active, and when its profile last gave it.
    state: Option<String>,
    state_ms: i64,
    /// Left without that word: when, until when (0 once that is over), and how many times.
    left_ms: i64,
    until_ms: i64,
    times: usize,
}

impl Refusal {
    fn out(&self, now: i64) -> bool {
        self.state.is_some() || now < self.until_ms
    }
}

/// Whose profile was asked, and when.
type Ask = (String, i64);

/// What a profile said: its biller's word, or why it has none.
type Said = Result<String, String>;

/// When each profile was last asked, and the answers that wait for the loop.
#[derive(Default)]
pub(super) struct Looks {
    asked: HashMap<String, i64>,
    said: Arc<Mutex<Vec<(Ask, Said)>>>,
    /// Those whose answer is waited for.
    out: Vec<Ask>,
    /// Why an account's had no answer last time: in the journal once.
    errors: HashMap<String, String>,
    /// Asked about once, with no refusal of a plan yet: something else was refused, nobody knows why.
    once: Vec<String>,
    /// What is told at the next turn, once it is known who takes over: whose plan, and whether a payment is late.
    news: Vec<(String, bool)>,
    /// Since when a word is known to be a day old.
    old: HashMap<String, i64>,
}

/// Whether the biller waits for a payment, or the plan is over.
fn is_late(state: &str) -> bool {
    matches!(state, "past_due" | "unpaid" | "incomplete")
}

impl Daemon {
    /// Whether nobody goes to this account by itself, and its sessions wait for another one.
    pub(super) fn no_plan(&self, name: &str) -> bool {
        self.plans.get(name).is_some_and(|r| r.out(now_ms()))
    }

    /// Whether its biller says that the plan is not active: no sign-in changes that.
    pub(super) fn plan_is_over(&self, name: &str) -> bool {
        self.plans.get(name).is_some_and(|r| r.state.is_some())
    }

    /// Why nobody can use this account's plan, for the window: a payment is late, it is over, or it is
    /// refused though its profile has nothing against it.
    pub(super) fn why_no_plan(&self, name: &str) -> Option<&'static str> {
        let r = self.plans.get(name).filter(|r| r.out(now_ms()))?;
        Some(match r.state.as_deref() {
            Some(state) if is_late(state) => "late",
            Some(_) => "over",
            None => "refused",
        })
    }

    /// A request of this session, or of an `agent` of its, was refused at `at_ms` for the plan of its account:
    /// the one in use, whose profile is asked at once.
    pub(super) fn plan_refused(&mut self, by: &Session, agent: bool, at_ms: i64) {
        // A key, or a token of the settings or of its own shell, is no account's.
        let Some(active) = self.active().filter(|_| !self.on_a_key()) else {
            return;
        };
        // Too near a switch, or from before this service, nobody knows whose it is: the next try says.
        let settled = self.settled_ms();
        let known = by.turn_at_ms > Some(settled) || at_ms > settled + LATE_MS;
        if !known || at_ms < self.started_ms || self.on_its_own(by) {
            return;
        }
        let now = now_ms();
        let first = self.plans.get(&active).map_or(0, |r| r.first_ms);
        // One in the middle of a turn is being served: its mod says more once that ends. Not one that asked a
        // moment ago, which may be refused in its turn.
        let runs = |s: &&Session| {
            let long = s.turn_at_ms.is_some_and(|t| t < at_ms - LATE_MS);
            long && s.status == "busy" && s.turn_end.is_none()
        };
        let mut others = self.sessions.values().filter(|s| s.session != by.session);
        let served = others.any(|s| runs(&s) && !self.on_its_own(s))
            || self.answered_since(first.max(settled));
        let alone = !self
            .plans
            .iter()
            .any(|(name, r)| *name != active && r.state.is_none() && now - r.left_ms < ALONE_MS);
        // Only the profile is asked for a script, which can have a token of its own that nothing tells, and for
        // an agent, whose neighbours may be served.
        let counts = by.interactive && !agent;
        let r = self.plans.entry(active.clone()).or_default();
        if first == 0 || served {
            r.first_ms = at_ms;
        }
        r.last_ms = r.last_ms.max(at_ms);
        if counts && at_ms - r.first_ms >= AGAIN_MS && alone && !r.out(now) {
            r.left_ms = now;
            r.until_ms = now + LEFT_MS[r.times.min(LEFT_MS.len() - 1)];
            r.times += 1;
            self.plan_is_left(&active, None);
        }
        let asked = self.plan_looks.asked.get(&active);
        if !asked.is_some_and(|t| (0..TOGETHER_MS).contains(&(now - t))) {
            self.plan_looks.asked.remove(&active);
        }
    }

    /// An agent of this session was refused so. Claude Code starts the next one without waiting for this
    /// answer: the profile is asked at the next turn, which comes at once, and there is no rest until it says.
    pub(super) fn agent_without_a_plan(&mut self, by: &Session, at_ms: i64) -> Value {
        self.plan_refused(by, true, at_ms);
        json!({"switched": false, "reason": NO_PLAN, "active": self.active()})
    }

    /// Something was refused on this account, nobody knows why: whether that is its plan is asked too.
    pub(super) fn may_be_its_plan(&mut self, name: &str) {
        let asked = self.plan_looks.asked.get(name);
        if !asked.is_some_and(|t| (0..TOGETHER_MS).contains(&(now_ms() - t))) {
            self.plan_looks.asked.remove(name);
            self.plan_looks.once.push(name.to_string());
        }
    }

    /// Whether a profile has still to answer: sessions may be refused until it does.
    pub(super) fn asks_a_profile(&self) -> bool {
        let now = now_ms();
        let waits = |(_, at): &Ask| (0..ANSWER_MS).contains(&(now - at));
        self.plan_looks.out.iter().any(waits)
    }

    /// The reads of its quotas are refused for its plan: its profile is asked at once.
    pub(super) fn plan_refused_to_a_read(&mut self, name: &str) {
        let now = now_ms();
        let r = self.plans.entry(name.to_string()).or_default();
        if r.first_ms == 0 {
            r.first_ms = now;
        }
        r.last_ms = now;
        self.plan_looks.asked.remove(name);
    }

    fn plan_is_left(&mut self, name: &str, state: Option<&str>) {
        self.event("plan.refused", json!({"account": name, "state": state}));
        self.rules.look_again = true;
    }

    /// Since when every request is the account's in use.
    pub(super) fn settled_ms(&self) -> i64 {
        let switched = self.last_switch.as_ref().map_or(0, |ls| ls.at_ms);
        switched + self.paths.main.keeps_ms()
    }

    /// Whether Claude answered a session on a subscription in a turn begun since. (The numbers of its reports
    /// say nothing of that: the mod sees them a while after the answer they came with.)
    fn answered_since(&self, ms: i64) -> bool {
        let answered = |s: &Session| {
            let began = !s.limits.is_empty() && s.turn_at_ms > Some(ms);
            began && s.turn_end.as_deref() == Some("answer") && !self.on_its_own(s)
        };
        self.sessions.values().any(answered)
    }

    /// The same of a turn that runs: a refusal ends one within seconds, no network within minutes.
    fn served_since(&self, ms: i64) -> bool {
        let long = now_ms() - 5 * MINUTE_MS;
        let runs = |s: &Session| {
            let began =
                !s.limits.is_empty() && s.turn_at_ms > Some(ms) && s.turn_at_ms < Some(long);
            began && s.status == "busy" && s.turn_end.is_none() && !self.on_its_own(s)
        };
        self.answered_since(ms) || self.sessions.values().any(runs)
    }

    /// Nothing is known of its plan any more. What its profile was asked before is no word on a later doubt.
    /// Whether it was left out.
    pub(super) fn plan_unknown(&mut self, name: &str) -> bool {
        self.plan_looks.out.retain(|(n, _)| n != name);
        self.plan_looks.asked.remove(name);
        self.plans.remove(name).is_some_and(|r| r.out(now_ms()))
    }

    /// The same, and nobody waits for it any more.
    pub(super) fn forget_plan(&mut self, name: &str) {
        if self.plan_unknown(name) {
            self.rules.look_again = true;
            self.works_again(|c| c == Cut::SignIn);
        }
    }

    /// It was signed in again. What its biller said stands until the profile says otherwise; it is asked with
    /// the new sign-in.
    pub(super) fn plan_signed_in(&mut self, name: &str) {
        match self.plan_is_over(name) {
            true => drop(self.plan_looks.asked.remove(name)),
            false => self.forget_plan(name),
        }
    }

    /// Its plan works again.
    fn plan_works(&mut self, name: &str) {
        if self.no_plan(name) {
            self.event("plan.works", json!({"account": name}));
        }
        self.forget_plan(name);
    }

    pub(super) fn plans_tick(&mut self) {
        for (name, late) in std::mem::take(&mut self.plan_looks.news) {
            if self.plan_is_over(&name) {
                self.tell_plan(&name, late);
            }
        }
        let mut said = std::mem::take(&mut *self.plan_looks.said.lock().unwrap());
        let out = &mut self.plan_looks.out;
        said.retain(|(ask, _)| out.contains(ask));
        out.retain(|ask| !said.iter().any(|(a, _)| a == ask));
        if self.plans.is_empty() && said.is_empty() && self.plan_looks.once.is_empty() {
            return;
        }
        // Claude answers on the account in use, refused before: nobody else could take over.
        let active = self.active().unwrap_or_default();
        let last = self.plans.get(&active).map(|r| r.last_ms);
        if last.is_some_and(|t| self.served_since(t.max(self.settled_ms()))) {
            self.plan_works(&active);
        }
        for ((name, _), its) in said {
            self.plan_stands(name, its);
        }
        let now = now_ms();
        let olds = &mut self.plan_looks.old;
        for (name, r) in &mut self.plans {
            // Left out no more: shown, and gone to, from this turn on.
            let over = (1..=now).contains(&r.until_ms);
            if over {
                r.until_ms = 0;
            }
            let old = r.state.is_some() && now - r.state_ms >= WORD_MS;
            let ends = old && now - *olds.entry(name.clone()).or_insert(now) >= ASK_MS;
            if ends {
                r.state = None;
            }
            if ends || !old {
                olds.remove(name);
            }
            self.rules.look_again |= over || ends;
        }
        let kept = |r: &Refusal| match r.times {
            0 => DOUBT_MS,
            _ => TIMES_MS,
        };
        self.plans
            .retain(|_, r| r.out(now) || now - r.last_ms < kept(r));
        self.look_at_plans();
    }

    /// Ask the profiles of the accounts left out that way, or in doubt, where their plan stands: nothing else
    /// says that it was paid. With the token its quotas are read with, which those reads keep fresh.
    fn look_at_plans(&mut self) {
        let now = now_ms();
        let asks = |r: &Refusal| r.out(now) || now - r.last_ms < DOUBT_MS;
        let names = self.plans.iter().filter(|(_, r)| asks(r));
        let mut names: Vec<String> = names.map(|(n, _)| n.clone()).collect();
        let once = std::mem::take(&mut self.plan_looks.once);
        names.extend(once);
        names.sort();
        names.dedup();
        let recent = |t: &i64| now - *t < TOGETHER_MS;
        self.plan_looks
            .asked
            .retain(|n, t| names.contains(n) || recent(t));
        for name in names {
            let asked = self.plan_looks.asked.get(&name);
            if asked.is_some_and(|t| (0..LOOK_MS).contains(&(now - t))) {
                continue;
            }
            let known = self.accounts.get(&name);
            let known = known.and_then(|v| v.state.token.clone());
            let lasts = |t: &TokenInfo| t.expires_at.is_none_or(|end| end > now + MINUTE_MS);
            let Some(known) = known.filter(lasts) else {
                continue;
            };
            self.plan_looks.asked.insert(name.clone(), now);
            let ask = (name.clone(), now);
            self.plan_looks.out.retain(|(n, _)| *n != name);
            self.plan_looks.out.push(ask.clone());
            let slot = match self.active() {
                Some(a) if a == name => self.paths.main.clone(),
                _ => self.paths.account_slot(&name),
            };
            let plan = self.reader.source.plan.clone();
            let said = self.plan_looks.said.clone();
            let _ = crate::alive::spawn("a plan", move || {
                let oauth = slot.oauth().ok().flatten().unwrap_or_default();
                // A switch may have put another account's there since.
                let its = access_token(&oauth).filter(|t| fp(t) == known.access);
                let said_now = match its {
                    Some(token) => plan(token).map_err(|e| format!("{e:#}")),
                    None => Err(String::new()),
                };
                said.lock().unwrap().push((ask, said_now));
            });
        }
    }

    /// What the profile of an account left out, or in doubt, says of its plan.
    fn plan_stands(&mut self, name: String, said: Said) {
        let now = now_ms();
        let works = matches!(said.as_deref(), Ok("active" | "trialing"));
        if !self.plans.contains_key(&name) {
            // Asked about for want of a better reason: only a word against it says something.
            if works || said.is_err() {
                return;
            }
            let new = Refusal {
                first_ms: now,
                last_ms: now,
                ..Default::default()
            };
            self.plans.insert(name.clone(), new);
        }
        let Some(r) = self.plans.get_mut(&name) else {
            return;
        };
        let state = match said {
            Ok(state) => state,
            Err(e) => {
                if !e.is_empty() && self.plan_looks.errors.get(&name) != Some(&e) {
                    self.event("plan.state", json!({"account": name, "error": e}));
                    self.plan_looks.errors.insert(name, e);
                }
                return;
            }
        };
        self.plan_looks.errors.remove(&name);
        if works {
            // It was not, and is again: paid. Else there is nothing against the plan: the next tries say.
            if r.state.is_some() {
                self.plan_works(&name);
            }
            return;
        }
        let state: String = state.chars().take(40).collect();
        let (left, before) = (r.out(now), r.state.replace(state.clone()));
        // Kept on the disk: not written at each look.
        if before.as_ref() != Some(&state) || now - r.state_ms > HOUR_MS {
            r.state_ms = now;
        }
        if !left {
            self.plan_is_left(&name, Some(&state));
        } else if before.as_ref() != Some(&state) {
            self.event("plan.state", json!({"account": name, "state": state}));
        }
        if before.is_none() {
            self.plan_looks.news.push((name, is_late(&state)));
        }
    }

    /// The computer's clock was set back by so much (`look_at_clock`).
    pub(super) fn plans_set_back(&mut self, now: i64, back: i64) {
        for r in self.plans.values_mut() {
            let noted = [&mut r.first_ms, &mut r.last_ms, &mut r.state_ms];
            if noted.iter().any(|t| **t > now) {
                noted.into_iter().for_each(|t| *t -= back);
            }
            if r.left_ms > now {
                r.left_ms -= back;
                r.until_ms -= back;
            }
        }
        self.plan_looks.asked.clear();
        self.plan_looks.old.clear();
    }
}

#[cfg(test)]
impl Daemon {
    /// Time passes for what was refused.
    pub fn plan_ages(&mut self, ms: i64) {
        for r in self.plans.values_mut() {
            for t in [
                &mut r.first_ms,
                &mut r.last_ms,
                &mut r.state_ms,
                &mut r.left_ms,
            ] {
                *t -= ms;
            }
            if r.until_ms > 0 {
                r.until_ms = (r.until_ms - ms).max(1);
            }
        }
        self.plan_looks.old.values_mut().for_each(|t| *t -= ms);
        self.plans_are_asked_now();
    }

    pub fn plans_are_asked_now(&mut self) {
        self.plan_looks.asked.clear();
    }

    /// The sessions that were cut go one after the other: each one's turn comes.
    pub fn cuts_wait_no_more(&mut self) {
        self.cuts.next_ms = 0;
    }
}

#[cfg(test)]
impl Refusal {
    /// Its account was left so many times, and is not any more.
    pub fn left_before(&mut self, times: usize) {
        (self.times, self.until_ms) = (times, 0);
    }
}
