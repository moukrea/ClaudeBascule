//! A request refused in the middle of a turn, or of an agent's work. The mod holds that refusal (Claude Code's
//! `turn.step`) and asks whether the request can be made again: it can once Claude Code is on an account that
//! answers. The turn then goes on as if nothing had happened, and the agent too: Claude Code gives up an agent
//! whose request is refused, and a workflow goes on without its work.
//!
//! When nobody can take over, the refusal goes its way, and what follows is as without this (`limits.rs`,
//! `cuts.rs`, `plans.rs`).

use super::strings::tr;
use super::{Daemon, Reply};
use crate::claude_mod::{Session, Step};
use crate::engine::Room;
use crate::observe::now_ms;
use serde_json::json;
use std::time::{Duration, Instant};

/// Held for so long at most: a switch that Claude Code holds up can take as long (`custody.rs`). (Claude Code
/// 2.1.358 gives up an agent that shows nothing for ten minutes.)
const HELD: Duration = Duration::from_secs(110);
/// The account is read within this, or nobody knows what refused it.
const LOOK: Duration = Duration::from_secs(8);
/// That read serves for what is refused this long after it; twice as long after each one that found nothing,
/// five minutes at most: a workflow whose every request is wrong would have the account read all along.
const SERVES: Duration = Duration::from_secs(10);
const DOUBLED: u32 = 5;
/// Refused by an account that has room (Anthropic asks to slow down), it is made again after this, twice.
const SLOW_DOWN: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(15)];
/// Claude Code still had the sign-in of the account it left: once more after this, without a look.
const SOON: Duration = Duration::from_secs(2);
/// A refusal comes within this. What fails later, or was tried again by Claude Code itself, is an outage.
const QUICK_MS: i64 = 10_000;

/// Claude Code's sign-in: whose it is, and which token (its fingerprint).
type SignIn = (String, Option<String>);

/// A refused request that is held.
pub(super) struct Held {
    /// Its session, with what was refused as its last turn.
    its: Session,
    agent: bool,
    tries: usize,
    /// It was refused at once.
    quick: bool,
    /// What it was refused with, when that says anything: not once Claude Code has changed account.
    with: Option<SignIn>,
    /// The account at its limit, if that was it.
    out: Option<String>,
    /// Nothing says yet what refused it: the account is being read, since then, and is to be by `look_by`.
    looked: Option<(Instant, i64)>,
    look_by: Instant,
    /// Not made again before.
    after: Instant,
    since: Instant,
    reply: Reply,
}

impl Daemon {
    /// A request was refused (`Cmd::ModStep`): answered once it is known whether it can be made again.
    pub(super) fn step_refused(&mut self, session: &str, step: Step, reply: Reply) {
        let known = {
            let hub = self.mods.lock().unwrap();
            hub.sessions.get(session).cloned()
        };
        let off = std::env::var_os("BASCULE_NO_AGAIN").is_some();
        // The person wants to be asked before a session goes on. (Nobody is there for a script's.)
        let theirs = known.as_ref().is_some_and(|s| s.interactive) && !step.agent;
        let asks = theirs && !self.settings.auto_send;
        let may = self.can_auto() && self.settings.switch_on_limit && !self.on_a_key();
        let may = may && !asks && !off;
        let known = known.filter(|s| may && !self.on_its_own(s));
        let (Some(s), Some(with)) = (known, self.sign_in_now()) else {
            let _ = reply.send(Ok(json!({"again": false})));
            return;
        };
        let now = Instant::now();
        let account = with.0.clone();
        let took = step.by.ended_at_ms.map_or(0, |at| at - step.sent_ms);
        let mut held = Held {
            its: Session {
                interactive: false,
                last_turn: step.by,
                ..s
            },
            agent: step.agent,
            tries: step.tries,
            quick: took < QUICK_MS && !step.retried,
            with: Some(with),
            out: None,
            looked: None,
            look_by: now + LOOK,
            after: now,
            since: now,
            reply,
        };
        let by = &held.its.last_turn;
        let limit = by.limit_kind.is_some() && !step.stale;
        if step.sent_ms <= self.settled_ms() {
            // The former account's: the switch is made.
            held.with = None;
        } else if step.stale && step.tries < 2 && self.is_the_one_left(by) {
            held.with = None;
            held.after += SOON;
        } else if !limit {
            self.look_into_it(&mut held, &account);
        } else if !self.limit_takes(&mut held) {
            return self.step_ends(held, false);
        }
        self.steps.push(held);
    }

    /// A model's week, a sign-in or a plan that ended, an outage, a request that is wrong: the account says.
    fn look_into_it(&mut self, held: &mut Held, account: &str) {
        let by = &mut held.its.last_turn;
        (by.limit_kind, by.resets_at_ms) = (None, None);
        held.looked = Some(self.look_at_account(account, held.quick));
    }

    /// It is a limit: the account is handled as after any. Whether something may come of it.
    fn limit_takes(&mut self, held: &mut Held) -> bool {
        let said = self.on_held(&held.its, held.agent);
        let now = Instant::now();
        match said["reason"].as_str() {
            _ if said["switched"] == true => {}
            Some("switching") => {}
            // Of the account Claude Code left, by its window and its reset.
            Some("already_switched") if held.tries < 2 => {
                held.with = None;
                held.after = now + SOON;
                return true;
            }
            Some("room") if held.tries < SLOW_DOWN.len() => {
                held.with = None;
                held.after = now + SLOW_DOWN[held.tries];
                return true;
            }
            _ => return false,
        }
        held.out = held.with.as_ref().map(|(name, _)| name.clone());
        true
    }

    /// The account in use is read now, and its profile asked when a plan can be what refused it, unless that was
    /// just done: since when.
    fn look_at_account(&mut self, account: &str, quick: bool) -> (Instant, i64) {
        let times = self.steps_vain.saturating_sub(1).min(DOUBLED);
        let serves = SERVES * 2u32.pow(times);
        let just =
            |(name, at, _): &&(String, Instant, i64)| name == account && at.elapsed() < serves;
        if let Some((_, at, at_ms)) = self.steps_looked.as_ref().filter(just) {
            return (*at, *at_ms);
        }
        let (at, at_ms) = (Instant::now(), now_ms());
        self.steps_looked = Some((account.to_string(), at, at_ms));
        self.steps_vain += 1;
        self.restate();
        self.read_at.remove(account);
        self.retry_at.remove(account);
        if quick {
            self.may_be_its_plan(account);
        }
        (at, at_ms)
    }

    /// Whose sign-in Claude Code has now.
    fn sign_in_now(&self) -> Option<SignIn> {
        let active = self.active()?;
        let its = self.accounts.get(&active);
        let token = its.and_then(|v| v.state.token.as_ref());
        Some((active, token.map(|t| t.access.clone())))
    }

    /// Those that wait hear it as soon as it is known.
    pub(super) fn steps_tick(&mut self) {
        for mut held in std::mem::take(&mut self.steps) {
            match self.goes_again(&mut held) {
                Some(again) => self.step_ends(held, again),
                None => self.steps.push(held),
            }
        }
    }

    fn step_ends(&mut self, held: Held, again: bool) {
        if again {
            self.steps_vain = 0;
        }
        let ms = held.since.elapsed().as_millis() as u64;
        let what = json!({"again": again, "agent": held.agent, "ms": ms});
        self.session_event("resume.in_turn", &held.its.session, what);
        // Where it goes, now that it is known.
        let to = self
            .active()
            .filter(|to| held.out.is_some_and(|out| out != *to));
        let message = to.filter(|_| again).map(|to| {
            let words = tr(&self.lang(), "limit_switched");
            words.replace("{a}", &self.label(&to))
        });
        let answer = json!({"again": again, "message": message});
        let _ = held.reply.send(Ok(answer));
    }

    /// Whether that request can be made again now; None while something that may change that is under way.
    fn goes_again(&mut self, held: &mut Held) -> Option<bool> {
        let over = held.since.elapsed();
        if over > HELD {
            return Some(false);
        }
        let Some(now) = self.sign_in_now() else {
            return Some(false);
        };
        let account = now.0.clone();
        let coming = self.held_switch.is_some()
            || self.asks_a_profile()
            || self.refilling(&account).is_some()
            || now_ms() <= self.settled_ms();
        if coming || Instant::now() < held.after {
            return None;
        }
        let moved = held.with.as_ref().is_none_or(|w| *w != now);
        if let Some((at, at_ms)) = held.looked.filter(|_| !moved) {
            // Refused too, it has its token renewed, then is read with the new one.
            if self.reader.renewing(&account) {
                held.look_by = Instant::now() + LOOK;
                return None;
            }
            let read = self.read_at.get(&account).is_some_and(|t| *t >= at);
            let read = read && !self.reader.reading(&account);
            // Anthropic wants no read for now.
            if !read && !self.read_held(&account) {
                return (Instant::now() > held.look_by).then_some(false);
            }
            return self.says_the_account(held, at_ms);
        }
        let what = &held.its.last_turn;
        let windows = what.limit_kind.as_slice();
        let room = match self.room_for(&account, what.model.as_deref(), windows) {
            Room::Yes => true,
            // Taken for want of a better one: the request says.
            Room::Unknown => moved,
            Room::Until(_) => false,
        };
        Some(room && !self.signed_out(&account))
    }

    /// It was read (at `at_ms` or since), and Claude Code is still there. Its numbers may say that it is out, for
    /// that model alone: they are of then, no others are read. With room, an agent that was refused at once is
    /// given another chance: nothing else brings it back, and a main loop is tried again as after any failure.
    fn says_the_account(&mut self, held: &mut Held, at_ms: i64) -> Option<bool> {
        held.looked = None;
        held.its.last_turn.ended_at_ms = Some(at_ms);
        let account = &held.with.as_ref()?.0;
        let fresh = self
            .usage_of(account)
            .is_some_and(|u| u.fetched_at >= at_ms);
        let takes = fresh && self.limit_takes(held);
        if takes && (held.out.is_some() || (held.agent && held.quick)) {
            return None;
        }
        Some(false)
    }
}

#[cfg(test)]
impl Daemon {
    /// Those that wait have waited for so long.
    pub fn steps_age(&mut self, ms: u64) {
        let by = Duration::from_millis(ms);
        if let Some((_, at, _)) = &mut self.steps_looked {
            *at = at.checked_sub(by).unwrap();
        }
        for held in &mut self.steps {
            held.since = held.since.checked_sub(by).unwrap();
            held.after = held.after.checked_sub(by).unwrap();
            held.look_by = held.look_by.checked_sub(by).unwrap();
        }
    }

    pub fn steps_waiting(&self) -> usize {
        self.steps.len()
    }
}
