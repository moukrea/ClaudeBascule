//! The turns the API failed with no limit involved (`crate::resume::Cut`): which sessions they cut, and what
//! has them go on once it works again. The rest is as after a limit (`resume.rs`).

use super::resume::WRITTEN_MS;
use super::rules::SAME_RESET_MS;
use super::{Daemon, Entry, EntryState};
use crate::claude_mod::Session;
use crate::engine;
use crate::observe::now_ms;
use crate::resume::{self, Cut};
use crate::transcript::Failure;
use serde_json::json;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// A turn that failed longer ago than this, in a session open since before the service, is not taken: the
/// person has gone past it.
const LATE_MS: i64 = 3_600_000;
/// What was cut is tried again this long after what failed works again.
const BACK_MS: i64 = 5_000;
/// The sessions an outage cut fall due together: each is asked this long after the one before, or thirty of
/// them at once would be refused.
const NEXT_MS: i64 = 2_000;
/// Claude Code writes the end of a turn within this of a session's coming to rest.
const SOON_MS: i64 = 3_000;

/// A conversation that went on after a cut. Cut again in the turn its message started, it goes on counting:
/// the same step that fails each time would cost a night of quota.
struct Again {
    turn_ms: Option<i64>,
    tries: u32,
    cut_ms: Option<i64>,
}

/// The conversation a session shows, and its last turn.
type Shows = (String, Option<i64>);

#[derive(Default)]
pub(super) struct Cuts {
    /// What each session showed when the end of its conversation was looked at, and since when it is; None
    /// once that is settled.
    looked: HashMap<String, (Shows, Option<i64>)>,
    /// By conversation, until that turn ends.
    again: HashMap<String, Again>,
    /// No session that was cut is asked before.
    pub(super) next_ms: i64,
    /// The account in use and the end of its sign-in, as last seen.
    sign_in: Option<(String, Option<i64>)>,
    /// The sessions of older mods seen at work, and since when they rest.
    old: HashMap<String, Option<i64>>,
    /// The sessions whose usage figures were an account's of the list, and which ones (`limits_at_ms`).
    ours: HashMap<String, Option<i64>>,
}

impl Daemon {
    /// The sessions the API cut, once Claude Code gave up trying by itself: no limit stopped them, and
    /// their transcript says what did. Never a turn the person stopped, nor a session that had finished.
    /// One that opens a conversation cut before (`--resume`, `/resume`, a move to the background) too.
    /// Looked for once the list is up to date: the turn of a conversation it has is one of its tries.
    pub(super) fn new_cuts(&mut self) {
        self.whose_figures();
        let now = now_ms();
        let sessions = &self.sessions;
        self.cuts.again.retain(|c, a| {
            let runs = |s: &Session| {
                let over = matches!(s.turn_end.as_deref(), Some("answer" | "aborted"));
                s.conversation() == c && s.turn_at_ms == a.turn_ms && !over
            };
            sessions.values().any(runs)
        });
        let ends = |s: &&Session| {
            let failed = s.turn_end.as_deref() == Some("error");
            // Nobody waits for a `claude -p` run: only what it says of the account counts.
            let cut = failed || (s.opened() && s.interactive);
            cut && !s.older_mod() && !s.hit_limit()
        };
        let all: Vec<Session> = sessions.values().filter(ends).cloned().collect();
        let open = |id: &String| all.iter().any(|s| s.session == *id);
        self.cuts.looked.retain(|id, _| open(id));
        for s in all {
            let shows = (s.conversation().to_string(), s.turn_at_ms);
            let known = self.cuts.looked.get(&s.session);
            let known = known.filter(|(k, _)| *k == shows);
            let Some(since) = known.map_or(Some(now), |(_, since)| *since) else {
                continue;
            };
            let has = |e: &Entry| !e.dismissed() && e.state != EntryState::Resumed;
            let settled = self.resume.get(&shows.0).is_some_and(has) || self.look_at_end(&s);
            // Claude Code may write it a moment later.
            let waits = !settled && now - since < WRITTEN_MS;
            let since = waits.then_some(since);
            self.cuts.looked.insert(s.session.clone(), (shows, since));
        }
        self.old_plans(now);
    }

    /// A mod up to 0.18.1 does not say how a turn ended: as its session comes to rest, the end of its
    /// transcript tells whether the account's plan was refused, which concerns the others too.
    fn old_plans(&mut self, now: i64) {
        let old = |s: &&Session| s.older_mod() && s.interactive;
        let all: Vec<Session> = self.sessions.values().filter(old).cloned().collect();
        let there = |id: &String| all.iter().any(|s| s.session == *id);
        self.cuts.old.retain(|id, _| there(id));
        for s in all {
            if s.status == "busy" {
                self.cuts.old.insert(s.session.clone(), None);
                continue;
            }
            let Some(rests) = self.cuts.old.get_mut(&s.session) else {
                continue;
            };
            let since = *rests.get_or_insert(now);
            let end = self.end_of(s.conversation()).and_then(|e| e.error);
            let refused = end.filter(|f| f.plan && now - f.at_ms < WRITTEN_MS);
            if let Some(f) = &refused {
                self.plan_refused(&s, false, f.at_ms);
            }
            if refused.is_some() || now - since >= SOON_MS {
                self.cuts.old.remove(&s.session);
            }
        }
    }

    /// Look at how the conversation a session shows ends; false when that may not be written yet.
    fn look_at_end(&mut self, s: &Session) -> bool {
        let opened = s.opened();
        if opened && self.moved_here(s).is_some() {
            return true;
        }
        // One that opens has nothing to wait for, but a move of a conversation of the list.
        let nothing = opened && self.resume.is_empty();
        let Some(end) = self.end_of(s.conversation()) else {
            return nothing;
        };
        let Some(f) = end.error else { return nothing };
        let past = |t: Option<i64>| t.is_some_and(|t| t > f.at_ms);
        let there = if opened {
            // A message of ours may have gone since, in the process that showed it before.
            s.shown_ms > f.at_ms
        } else {
            s.turn_at_ms.is_none_or(|t| f.at_ms >= t) && !past(end.prompt_ms)
        };
        if !there || past(end.touched_ms) {
            return nothing;
        }
        self.take_cut(s, f);
        true
    }

    /// Put a session the API cut on the list, unless no try can help, or the person dismissed it.
    fn take_cut(&mut self, s: &Session, f: Failure) {
        let now = now_ms();
        let (c, opened) = (s.conversation().to_string(), s.opened());
        // Said by a session at work: a conversation opened again ends on the refusal of another day.
        if f.plan && !opened {
            self.plan_refused(s, false, f.at_ms);
        }
        let Some(cut) = f.cut.filter(|_| s.interactive) else {
            return;
        };
        // Dismissed while a try was under way: Claude Code goes on trying for minutes, and the row comes
        // after. That row is what the conversation ends on from now on.
        let began = s.turn_at_ms.filter(|_| !opened).unwrap_or(f.at_ms);
        let over = |e: &&mut Entry| e.dismissed() && began <= e.updated_ms;
        if let Some(e) = self.resume.get_mut(&c).filter(over) {
            (e.stop_id, e.updated_ms) = (Some(f.id), now);
            return;
        }
        // The person opens it now, or it stands there since before this service.
        let now_open = opened && s.shown_ms >= self.started_ms;
        if !now_open && now - f.at_ms >= LATE_MS {
            return;
        }
        if cut == Cut::SignIn {
            self.look_into(cut);
            if !self.uses_ours(s, opened, f.plan) {
                return;
            }
        }
        let copy = opened && self.has_a_copy(&c, &f.id);
        let shown = resume::why_only_shown(f.at_ms, false, copy, now).filter(|_| opened);
        let before = self.cuts.again.remove(&c);
        let wait = self.settings.spontaneous_restart_seconds as i64 * 1000;
        let mut e = Entry {
            conversation: c.clone(),
            session: s.session.clone(),
            title: s.title.clone(),
            cwd: s.cwd.clone(),
            blocked_at_ms: f.at_ms,
            stop_id: Some(f.id).filter(|id| !id.is_empty()),
            account: self.active(),
            cut: Some(cut),
            cut_ms: before.as_ref().and_then(|b| b.cut_ms),
            tries: before.map_or(0, |b| b.tries),
            shown: shown.map(str::to_string),
            ready_at_ms: now + wait,
            updated_ms: now,
            ..Default::default()
        };
        let data =
            json!({"why": f.name, "cut": cut, "at_ms": f.at_ms, "before": opened, "shown": shown});
        self.session_event("resume.cut", &s.session, data);
        if opened {
            self.look_into(cut);
        } else {
            self.try_failed(&mut e, &f.name, Some(cut));
        }
        self.resume.insert(c, e);
    }

    /// Whether a session whose sign-in was refused works with the account in use, and not with a key of its
    /// own (its shell's, which the service does not see): its answers came with usage windows, or that
    /// account is signed out here too. One that just `opened` had no answer yet. A `plan` is no key's, but it
    /// can be a token's of its own.
    fn uses_ours(&self, s: &Session, opened: bool, plan: bool) -> bool {
        let out = || self.active().is_none_or(|a| self.signed_out(&a));
        let ours = || plan || !s.limits.is_empty() || out();
        !self.on_a_key() && (opened || (ours() && !(plan && self.on_its_own(s))))
    }

    /// Whether a session has a sign-in of its own (a token in its shell): the usage windows it was told of end
    /// when no account's of the list do. In doubt it is one of ours: an account that is signed out has no
    /// numbers here to compare them with, and figures of another day may be of one taken off the list since.
    pub(super) fn on_its_own(&self, s: &Session) -> bool {
        let now = now_ms();
        let mut its = s.limits.iter().filter(|l| l.kind == "five_hour");
        let lately = its.any(|l| l.resets_at_ms > Some(now));
        let known = self.cuts.ours.get(&s.session) == Some(&s.limits_at_ms);
        lately && !known && self.told_of_ours(s) == Some(false)
    }

    /// Noted as they come: an account's windows can begin again since (a new plan, a reset that was used).
    fn whose_figures(&mut self) {
        let mut ours = std::mem::take(&mut self.cuts.ours);
        ours.retain(|id, at| self.sessions.get(id).is_some_and(|s| s.limits_at_ms == *at));
        let new = |s: &&Session| !s.limits.is_empty() && !ours.contains_key(&s.session);
        let new = self.sessions.values().filter(new);
        let new = new.filter(|s| self.told_of_ours(s) == Some(true));
        let new: Vec<_> = new.map(|s| (s.session.clone(), s.limits_at_ms)).collect();
        ours.extend(new);
        self.cuts.ours = ours;
    }

    /// Whether the usage windows a session was told of are an account's of the list: they end together. None
    /// when its numbers do not say: a window can have begun after they were read.
    fn told_of_ours(&self, s: &Session) -> Option<bool> {
        let now = now_ms();
        let told = s.limits_at_ms.unwrap_or(now);
        let mut sure = true;
        for l in s.limits.iter().filter(|l| l.resets_at_ms > Some(now)) {
            for u in self.accounts.values().map(|v| v.usage.as_ref()) {
                let Some(u) = u else {
                    sure = false;
                    continue;
                };
                let its = u.window(&l.kind).and_then(|w| w.resets_at.as_deref());
                let ends = its.and_then(engine::parse_ms);
                let same = |(a, b): (i64, i64)| (a - b).abs() < SAME_RESET_MS;
                if ends.zip(l.resets_at_ms).is_some_and(same) {
                    return Some(true);
                }
                sure &= u.fetched_at > told || ends > Some(told);
            }
        }
        sure.then_some(false)
    }

    /// Claude Code works with an API key or another provider, by its settings: no account of the list, nor a
    /// sign-in made here, changes anything for a session.
    pub(super) fn on_a_key(&self) -> bool {
        self.auth.other.lock().unwrap().is_some()
    }

    /// What failed a turn is looked at now rather than at the next read: whether the sign-in ended (another
    /// account takes over, or the session waits for one), or whether anybody answers.
    pub(super) fn look_into(&mut self, cut: Cut) {
        if cut.is_outage() {
            return self.read_any_soon();
        }
        // Once for the sessions that stop together.
        let just = |t: Instant| t.elapsed() < Duration::from_secs(2);
        if !self.switched_at.is_some_and(just) {
            self.restate();
        }
        if let Some(active) = self.active() {
            self.read_soon(&active);
        }
    }

    /// The message of this conversation went, and Claude answered in this turn of the session's.
    pub(super) fn went_on_after(&mut self, e: &Entry) {
        let turn_ms = self.sessions.get(&e.session).and_then(|s| s.turn_at_ms);
        if e.cut.is_some() {
            let (tries, cut_ms) = (e.tries, e.cut_ms);
            let again = Again {
                turn_ms,
                tries,
                cut_ms,
            };
            self.cuts.again.insert(e.conversation.clone(), again);
        }
    }

    /// Whether a session an outage cut waits for its next try.
    pub(super) fn outage_waits(&self) -> bool {
        let waits = |e: &Entry| e.cut.is_some_and(Cut::is_outage) && e.state == EntryState::Pending;
        self.resume.values().any(waits)
    }

    /// What failed (`what`) works again: the network answers, the account in use can be read, it has a new
    /// sign-in. The sessions it cut do not wait for their next hour, and those given up go on too.
    pub(super) fn works_again(&mut self, what: impl Fn(Cut) -> bool) {
        let now = now_ms();
        let at = now + BACK_MS;
        for e in self.resume.values_mut() {
            if !e.cut.is_some_and(&what) {
                continue;
            }
            let given_up = e.state == EntryState::Failed && e.refused;
            // In an incident, the reads come and go: a try brought forward that failed all the same is
            // followed by one that waits its own time.
            let waits = e.state == EntryState::Pending
                && e.ready_at_ms > at
                && e.hurried.is_none_or(|n| e.tries > n + 1);
            if given_up {
                e.state = EntryState::Pending;
                e.starts_over();
                e.updated_ms = now;
            } else if !waits {
                continue;
            }
            e.hurried = Some(e.tries);
            e.ready_at_ms = at;
            e.note = None;
        }
    }

    /// Whether it is this session's turn to be asked; the person's own « Send » does not wait for one.
    pub(super) fn its_turn(&mut self, e: &mut Entry) -> bool {
        if e.cut.is_none() || e.go {
            return true;
        }
        let now = now_ms();
        if now < self.cuts.next_ms {
            e.ready_at_ms = self.cuts.next_ms;
            return false;
        }
        self.cuts.next_ms = now + NEXT_MS;
        true
    }

    /// The account in use was looked at. Using a sign-in does not move its end: one that ends at another
    /// time is new, and what the one before cut goes on.
    pub(super) fn look_for_a_new_sign_in(&mut self) {
        let Some(active) = self.active() else { return };
        let token = |v: &crate::observe::AccountView| v.state.token.as_ref()?.refresh_expires_at;
        let ends = self.accounts.get(&active).and_then(token);
        let seen = (active, ends);
        let before = self.cuts.sign_in.replace(seen.clone());
        if ends.is_some() && before.is_some_and(|b| b.0 == seen.0 && b.1 != seen.1) {
            self.works_again(|c| c == Cut::SignIn);
            self.plan_signed_in(&seen.0);
        }
    }
}
