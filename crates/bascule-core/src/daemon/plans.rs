//! The accounts whose plan Claude Code cannot use any more: it ended, a payment is late, or their seat in
//! the organization is gone. Anthropic refuses every request then (403, « OAuth authentication is currently
//! not allowed for this organization »; `oauth_org_not_allowed` for Claude Code), and no new sign-in helps.
//! Such an account is left like one that is signed out: another one takes over, the sessions it stopped go
//! on there, and nobody goes back to it by itself while its profile says that the plan is not active, or for
//! hours when that says nothing. Claude's first answer on it ends that, as a new sign-in does, or the person
//! who chooses it.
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
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 60 * MINUTE_MS;
/// For how long nobody goes there by itself, each time it is refused again after that.
const LEFT_MS: [i64; 3] = [6 * HOUR_MS, 12 * HOUR_MS, 24 * HOUR_MS];
/// The same when its profile says all along that the plan is active: an incident's refusal, or a payment that
/// has just come through.
const PASSES_MS: [i64; 4] = [15 * MINUTE_MS, HOUR_MS, 6 * HOUR_MS, 24 * HOUR_MS];
/// How often its profile is asked.
const LOOK_MS: i64 = 5 * MINUTE_MS;
/// A doubt nobody could settle is forgotten after this.
const DOUBT_MS: i64 = 11 * MINUTE_MS;
/// A request under way as Claude Code changed account is refused this long after, at most.
const LATE_MS: i64 = 10_000;
/// Numbers that came this lately speak for the account's plan. (The mod sees them a moment after the answer they
/// came with, in the next turn at times.)
const JUST_MS: i64 = 15_000;

/// Why such an account was left (`Why::SignedOut`).
pub(super) const NO_PLAN: &str = "no_plan";

/// By account: the plans that were refused, until one works again.
pub(super) type Plans = BTreeMap<String, Refusal>;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Refusal {
    /// When it was refused last.
    last_ms: i64,
    /// Nobody goes there by itself before; 0 once that is over.
    until_ms: i64,
    /// None: it is in doubt, and nobody leaves it for that.
    times: usize,
    /// The reads of its quotas are refused too: they say when it works again.
    by_read: bool,
    /// What its profile says of the plan, when that is not that it is active.
    state: Option<String>,
}

/// An account, and its profile's word on the plan, or why it has none.
type Answer = (String, Result<String, String>);

/// When each profile was last asked, and the answers that wait for the loop.
#[derive(Default)]
pub(super) struct Looks {
    asked: HashMap<String, i64>,
    said: Arc<Mutex<Vec<Answer>>>,
    /// Why an account's had no answer last time: in the journal once.
    errors: HashMap<String, String>,
}

/// Whether the biller waits for a payment, or the plan is over.
fn is_late(state: &str) -> bool {
    matches!(state, "past_due" | "unpaid" | "incomplete")
}

fn nth(all: &[i64], n: usize) -> i64 {
    all[n.min(all.len() - 1)]
}

impl Daemon {
    /// Whether nobody goes to this account by itself, and its sessions wait for another one: its plan was
    /// refused, and nothing says yet that it works again.
    pub(super) fn no_plan(&self, name: &str) -> bool {
        let known = self.plans.get(name);
        known.is_some_and(|r| r.state.is_some() || now_ms() < r.until_ms)
    }

    /// A session's request was refused at `at_ms`, in a turn begun at `turn_ms`, for the plan of its account:
    /// the one in use, unless a switch was too near to tell, or others have just been answered there (an
    /// incident's refusal, or a session with a sign-in of its own). Its profile says, then, or the next try.
    pub(super) fn plan_refused_in(&mut self, turn_ms: Option<i64>, at_ms: i64) {
        let Some(active) = self.active() else { return };
        let settled = self.settled_ms();
        let after = turn_ms.is_some_and(|t| t > settled) || at_ms > settled + LATE_MS;
        // An older mod does not say when they came.
        let just =
            |s: &Session| !s.older_mod() && s.limits_at_ms > Some(settled.max(at_ms - JUST_MS));
        if after && !self.sessions.values().any(just) {
            self.plan_refused(&active, at_ms, false);
        } else {
            self.plan_in_doubt(&active, at_ms);
        }
    }

    /// The reads of its quotas are refused for its plan. No session is moved on their word alone.
    pub(super) fn plan_refused_to_a_read(&mut self, name: &str, in_use: bool) {
        if in_use && !self.no_plan(name) {
            self.plan_in_doubt(name, now_ms());
        } else {
            self.plan_refused(name, now_ms(), true);
        }
    }

    fn plan_in_doubt(&mut self, name: &str, at_ms: i64) {
        let r = self.plans.entry(name.to_string()).or_default();
        r.last_ms = r.last_ms.max(at_ms);
        self.plan_looks.asked.remove(name);
    }

    /// Since when every request is the account's in use.
    fn settled_ms(&self) -> i64 {
        let switched = self.last_switch.as_ref().map_or(0, |ls| ls.at_ms);
        switched + self.paths.main.keeps_ms()
    }

    /// Whether Claude answered a session in a turn begun since. One on a subscription has numbers in its reports.
    fn answered_since(&self, ms: i64) -> bool {
        let answered = |s: &Session| {
            let there = !s.limits.is_empty() && s.turn_at_ms > Some(ms);
            there && s.turn_end.as_deref() == Some("answer")
        };
        self.sessions.values().any(answered)
    }

    pub(super) fn plan_refused(&mut self, name: &str, at_ms: i64, by_read: bool) {
        let known = self.no_plan(name);
        let r = self.plans.entry(name.to_string()).or_default();
        r.last_ms = r.last_ms.max(at_ms);
        r.by_read |= by_read;
        // Every session at work is refused, one after the other: once is enough.
        if known {
            return;
        }
        r.until_ms = now_ms() + nth(&LEFT_MS, r.times);
        r.times += 1;
        self.event("plan.refused", json!({"account": name, "by_read": by_read}));
        self.plan_looks.asked.remove(name);
        self.rules.look_again = true;
    }

    /// Its plan works.
    fn plan_works(&mut self, name: &str) {
        if self.forget_plan(name) {
            self.event("plan.works", json!({"account": name}));
        }
    }

    /// Nothing is known of its plan any more: it can be another one. Whether it was refused.
    pub(super) fn forget_plan(&mut self, name: &str) -> bool {
        let refused = self.plans.remove(name).is_some_and(|r| r.times > 0);
        if refused {
            self.rules.look_again = true;
            self.works_again(|c| c == Cut::Plan);
        }
        refused
    }

    /// Why nobody can use this account's plan, for the window: a payment is late, it is over, or it is
    /// refused though its profile knows nothing of it.
    pub(super) fn why_no_plan(&self, name: &str) -> Option<&'static str> {
        let r = self.plans.get(name).filter(|_| self.no_plan(name))?;
        Some(match r.state.as_deref() {
            Some(state) if is_late(state) => "late",
            Some(_) => "over",
            None => "refused",
        })
    }

    /// A read of its quotas ended well.
    pub(super) fn plan_was_read(&mut self, name: &str) {
        if self.plans.get(name).is_some_and(|r| r.by_read) {
            self.plan_works(name);
        }
    }

    pub(super) fn plans_tick(&mut self) {
        if self.plans.is_empty() {
            return;
        }
        // Claude answers on the account in use, refused before: nobody else could take over.
        let active = self.active().unwrap_or_default();
        let last = self.plans.get(&active).map(|r| r.last_ms);
        if last.is_some_and(|t| self.answered_since(t.max(self.settled_ms()))) {
            self.plan_works(&active);
        }
        let said = std::mem::take(&mut *self.plan_looks.said.lock().unwrap());
        for (name, answer) in said {
            match answer {
                Ok(state) => {
                    self.plan_looks.errors.remove(&name);
                    self.plan_stands(&name, &state);
                }
                Err(e) if self.plan_looks.errors.get(&name) == Some(&e) => {}
                Err(e) => {
                    self.event("plan.state", json!({"account": name, "error": e}));
                    self.plan_looks.errors.insert(name, e);
                }
            }
        }
        let now = now_ms();
        self.plans
            .retain(|_, r| r.times > 0 || now - r.last_ms < DOUBT_MS);
        // Left out no more: shown, and gone to, from this turn on.
        let over = |r: &&mut Refusal| r.state.is_none() && (1..=now).contains(&r.until_ms);
        for r in self.plans.values_mut().filter(over) {
            r.until_ms = 0;
            self.rules.look_again = true;
        }
        self.look_at_plans();
    }

    /// Ask the profiles of the accounts left out that way, or in doubt, where their plan stands: nothing else
    /// says that it was paid. With the token its quotas are read with, which those reads keep fresh.
    fn look_at_plans(&mut self) {
        let now = now_ms();
        let asks = |(n, r): &(&String, &Refusal)| r.times == 0 || self.no_plan(n);
        let names = self.plans.iter().filter(asks).map(|(n, _)| n.clone());
        let names: Vec<String> = names.collect();
        self.plan_looks.asked.retain(|n, _| names.contains(n));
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
            let slot = match self.active() {
                Some(a) if a == name => self.paths.main.clone(),
                _ => self.paths.account_slot(&name),
            };
            let plan = self.reader.source.plan.clone();
            let said = self.plan_looks.said.clone();
            let _ = crate::alive::spawn("a plan", move || {
                let oauth = slot.oauth().ok().flatten().unwrap_or_default();
                // A switch may have put another account's there since.
                if let Some(token) = access_token(&oauth).filter(|t| fp(t) == known.access) {
                    let answer = plan(token).map_err(|e| format!("{e:#}"));
                    said.lock().unwrap().push((name, answer));
                }
            });
        }
    }

    /// The profile's word on a plan that was refused, or is in doubt.
    fn plan_stands(&mut self, name: &str, state: &str) {
        let works = matches!(state, "active" | "trialing");
        let doubt = |r: &Refusal| r.times == 0;
        if self.plans.get(name).is_some_and(doubt) {
            let last = self.plans.remove(name).map_or(0, |r| r.last_ms);
            if works {
                return;
            }
            self.plan_refused(name, last, false);
        }
        let Some(r) = self.plans.get_mut(name) else {
            return;
        };
        if !works {
            let state: String = state.chars().take(40).collect();
            if r.state.as_ref() != Some(&state) {
                let first = r.state.replace(state.clone()).is_none();
                self.event("plan.state", json!({"account": name, "state": state}));
                self.rules.look_again = true;
                if first {
                    self.tell_plan(name, is_late(&state));
                }
            }
        } else if r.state.is_some() {
            // It was not, and is again: paid.
            self.plan_works(name);
        } else {
            let soon = r.last_ms + nth(&PASSES_MS, r.times.saturating_sub(1));
            r.until_ms = r.until_ms.min(soon);
        }
    }
}

#[cfg(test)]
impl Daemon {
    /// Time passes for what was refused.
    pub fn plan_ages(&mut self, ms: i64) {
        for r in self.plans.values_mut() {
            r.last_ms -= ms;
            r.until_ms -= ms;
        }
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
