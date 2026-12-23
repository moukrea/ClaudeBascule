//! The sessions the Claude Code mod registered, and the resume of the conversations a limit stopped, or
//! an outage or an ended sign-in cut: `crate::resume` decides, this applies it, the session's mod sends the
//! message.

use super::strings::{hhmm, limit_taken, tr};
use super::{app_running, launch_app, Daemon, Entry, EntryState};
use crate::alive;
use crate::claude_mod::Session;
use crate::engine::Room;
use crate::observe::{log, now_ms};
use crate::resume::{self, Cut, Look, Step};
use crate::transcript::{self, End, Failure, Stop};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// A dialog that holds a session is told to the person when it stays open for this long.
const HELD_TOLD_MS: i64 = 30_000;
/// The loop's turns are a second apart: a longer gap is a sleep of the computer (or a slow read).
const SLEPT_MS: i64 = 30_000;
/// How long a session has to come back to a service that restarted, before another one that shows
/// its conversation answers in its place.
const RETURN_MS: i64 = 15_000;
/// How long the transcript of a conversation that opens stopped is looked for.
const WRITTEN_MS: i64 = 10_000;
/// How often the transcript is read while an answer is waited for; and while the conversation waits,
/// for a mod up to 0.18.1, which does not say that it went on.
const LOOK_MS: i64 = 2_000;
const OLDER_LOOK_MS: i64 = 30_000;
/// A turn that failed longer ago than this is not taken: the service was away, or older, and the person has
/// gone past it.
const LATE_MS: i64 = 3_600_000;
/// A session cut again this soon after its message went came no further than the last time.
const SAME_CUT_MS: i64 = 600_000;
/// What an outage cut is tried again this long after the accounts can be read again; until then, whether
/// they can is looked at this often.
const BACK_MS: i64 = 5_000;
const OFFLINE_MS: i64 = 300_000;

impl Daemon {
    // ---- sessions ---------------------------------------------------------------------------

    /// The sessions the mod registered: take the hub's, log what changed, put the stopped ones on
    /// the list, apply the mod's answers to resume requests.
    pub(super) fn mod_tick(&mut self) {
        let now = now_ms();
        // A sleep is no silence: every link has a fresh minute to poll again.
        let slept = !(0..SLEPT_MS).contains(&(now - self.ticked_ms)) && self.ticked_ms > 0;
        self.ticked_ms = now;
        let (all, answers, notes) = {
            let mut hub = self.mods.lock().unwrap();
            if slept {
                // A read that failed as it fell asleep has not failed for all that time.
                self.reader.unread.clear();
                hub.sessions.values_mut().for_each(|s| s.seen_ms = now);
                let gone = self.resume.values_mut().filter(|e| e.gone_ms.is_some());
                gone.for_each(|e| e.gone_ms = Some(now));
            }
            hub.expire(now);
            let answers = std::mem::take(&mut hub.answers);
            (
                hub.sessions.clone(),
                answers,
                std::mem::take(&mut hub.notes),
            )
        };
        for (kind, data) in notes {
            self.mod_note(kind, data);
        }
        for s in all.values() {
            let d = format!("{}|{:?}|{:?}", s.status, s.waiting_for, s.last_turn);
            if self.seen.get(&s.session) != Some(&d) {
                log(
                    &self.paths,
                    "session",
                    json!({"session": s.session, "status": s.status, "lastTurn": s.last_turn, "interactive": s.interactive}),
                );
                self.seen.insert(s.session.clone(), d);
            }
        }
        self.seen.retain(|k, _| all.contains_key(k));
        self.handled_limits.retain(|k, _| all.contains_key(k));
        self.looked_at.retain(|k| all.contains_key(k));
        self.sessions = all;
        self.new_stops();
        let read = self.models_read.map(|t| t.elapsed());
        if read.is_none_or(|t| t >= Duration::from_secs(10)) {
            self.models_read = Some(Instant::now());
            let convs = self.conversations();
            for c in &convs {
                self.session_model(c);
            }
            self.models.retain(|k, _| convs.contains(k));
            self.transcripts.retain(|k, _| convs.contains(k));
        }
        for a in answers {
            self.resume_answer(&a);
        }
        self.reload_sessions();
    }

    /// The conversations the connected sessions show.
    pub(super) fn conversations(&self) -> Vec<String> {
        let all = self.sessions.values();
        all.map(|s| s.conversation().to_string()).collect()
    }

    /// The end of a conversation's transcript.
    fn end_of(&self, conversation: &str) -> Option<End> {
        let ours = [self.settings.resume_text(), self.settings.cut_text()];
        transcript::end_of(&self.paths.main.dir, conversation, &ours)
    }

    // ---- stops ------------------------------------------------------------------------------

    /// The stops not handled yet in this run of the service. A mod up to 0.18.1 told its own once,
    /// to the service that was there then: the transcript still says it.
    fn new_stops(&mut self) {
        let new = |s: &&Session| {
            s.hit_limit()
                || (s.older_mod() && s.interactive && !self.looked_at.contains(&s.session))
        };
        let new: Vec<Session> = self.sessions.values().filter(new).cloned().collect();
        for s in new {
            if s.hit_limit() {
                self.take_stop(&s);
            } else if s.status != "busy" {
                self.looked_at.insert(s.session.clone());
                if !self.resume.contains_key(s.conversation()) {
                    self.opens_stopped(&s);
                }
            }
        }
    }

    /// Handle a session's stop, once.
    pub(super) fn take_stop(&mut self, s: &Session) -> Value {
        let at = s.last_turn.ended_at_ms.unwrap_or(0);
        if self.handled_limits.insert(s.session.clone(), at) == Some(at) {
            return json!({"switched": false, "reason": "duplicate"});
        }
        if !s.last_turn.before {
            return self.on_limit(s, false);
        }
        // Claude Code opens its menu for it again, unless the session goes on by itself.
        let goes = s.interactive && self.opens_stopped(s);
        let help = self.mods.lock().unwrap().help.clone();
        let menu = goes.then(|| limit_taken(&self.settings, false, &help).1);
        json!({"switched": false, "reason": "before", "menu": menu})
    }

    /// The sessions whose last turn the API failed, once Claude Code gave up trying by itself: no limit
    /// stopped them, and their transcript says what did (`Cut`). Never a turn the person stopped, nor a
    /// session that had finished. Looked for once the list is up to date: the turn of a conversation it
    /// has is one of its tries.
    fn new_cuts(&mut self) {
        let now = now_ms();
        let ends = |s: &&Session, how: &str| {
            s.interactive && !s.older_mod() && s.turn_end.as_deref() == Some(how)
        };
        for s in self.sessions.values().filter(|s| ends(s, "answer")) {
            self.cut_tries.remove(s.conversation());
        }
        self.cut_tries
            .retain(|_, (_, sent_ms)| now - *sent_ms < SAME_CUT_MS);
        let failed = |s: &&Session| ends(s, "error") && !s.hit_limit();
        let all: Vec<Session> = self.sessions.values().filter(failed).cloned().collect();
        self.cuts
            .retain(|id, _| all.iter().any(|s| s.session == *id));
        for s in all {
            let (c, turn) = (s.conversation().to_string(), s.turn_at_ms.unwrap_or(0));
            let has = |e: &Entry| !e.dismissed() && e.state != EntryState::Resumed;
            if self.resume.get(&c).is_some_and(has) {
                self.cuts.insert(s.session.clone(), (turn, None));
                continue;
            }
            let known = self.cuts.get(&s.session).filter(|(t, _)| *t == turn);
            let Some(since) = known.map_or(Some(now), |(_, since)| *since) else {
                continue;
            };
            let end = self.failed_turn(&c, turn);
            // Claude Code may write it a moment later.
            let waits = (end.is_none() && now - since < WRITTEN_MS).then_some(since);
            self.cuts.insert(s.session.clone(), (turn, waits));
            if let Some(f) = end {
                self.take_cut(&s, f);
            }
        }
    }

    /// How the API failed the turn that began then, when the conversation ends on it.
    fn failed_turn(&self, conversation: &str, began_ms: i64) -> Option<Failure> {
        let end = self.end_of(conversation)?;
        let f = end.error?;
        let past = |t: Option<i64>| t.is_some_and(|t| t > f.at_ms);
        (f.at_ms >= began_ms && !past(end.prompt_ms) && !past(end.touched_ms)).then_some(f)
    }

    /// Put a session the API cut on the list, unless no try can help, or the person dismissed it.
    fn take_cut(&mut self, s: &Session, f: Failure) {
        let now = now_ms();
        let c = s.conversation().to_string();
        let over = |e: &Entry| e.dismissed() && f.at_ms <= e.updated_ms;
        let Some(cut) = f.cut.filter(|_| now - f.at_ms < LATE_MS) else {
            return;
        };
        // With an API key or another provider, no sign-in made here changes anything.
        let not_ours = cut == Cut::SignIn && self.auth.other.lock().unwrap().is_some();
        if not_ours || self.resume.get(&c).is_some_and(over) {
            return;
        }
        let before = self.cut_tries.remove(&c);
        let mut e = Entry {
            conversation: c.clone(),
            session: s.session.clone(),
            title: s.title.clone(),
            cwd: s.cwd.clone(),
            blocked_at_ms: f.at_ms,
            stop_id: Some(f.id).filter(|id| !id.is_empty()),
            account: self.active(),
            tries: before.map_or(0, |(tries, _)| tries),
            ..Default::default()
        };
        let data = json!({"why": f.name, "cut": cut, "at_ms": f.at_ms});
        self.session_event("resume.cut", &s.session, data);
        self.try_failed(&mut e, &f.name, Some(cut));
        self.resume.insert(c, e);
    }

    /// Whether a session an outage cut waits for its next try.
    pub(super) fn outage_waits(&self) -> bool {
        let waits = |e: &Entry| e.cut == Some(Cut::Outage) && e.state == EntryState::Pending;
        self.resume.values().any(waits)
    }

    /// The account in use can be read again: what an outage cut does not wait for its next hour.
    pub(super) fn outage_over(&mut self) {
        let soon = now_ms() + BACK_MS;
        let waits = |e: &&mut Entry| {
            e.cut == Some(Cut::Outage) && e.state == EntryState::Pending && e.ready_at_ms > soon
        };
        for e in self.resume.values_mut().filter(waits) {
            e.ready_at_ms = soon;
            e.note = None;
        }
    }

    /// A session shows a conversation that may have stopped before: opened again (`--resume`,
    /// `/resume`), moved to the background, or there since before this service. Its transcript says
    /// so, and whether the person did something since. Returns whether it goes on by itself.
    fn opens_stopped(&mut self, s: &Session) -> bool {
        let c = s.conversation().to_string();
        let now = now_ms();
        // Moved here: the transcript it left says so, and what the list has of it goes along.
        let to_here = |k: &&String| {
            self.end_of(k)
                .is_some_and(|e| e.moved_to.as_ref() == Some(&c))
        };
        if let Some(from) = self.resume.keys().find(to_here).cloned() {
            let mut e = self.resume.remove(&from).unwrap();
            e.conversation = c.clone();
            if !e.dismissed() {
                self.answers_for(&mut e, s);
            }
            let goes = !e.dismissed() && e.shown.is_none();
            self.resume.insert(c, e);
            return goes;
        }
        let said = s.last_turn.ended_at_ms.unwrap_or(0);
        let end = self.end_of(&c);
        // A copy has no transcript before its first turn (`--fork-session`), and one that is moved
        // here is named by the one it left: at once, or a moment later.
        let unwritten = end.is_none() && s.last_turn.before;
        if unwritten && now - said < WRITTEN_MS {
            self.handled_limits.remove(&s.session);
            return false;
        }
        let end = end.unwrap_or_else(|| End {
            stop: unwritten.then(|| Stop {
                at_ms: said,
                message: s.last_turn.message.clone().unwrap_or_default(),
                ..Default::default()
            }),
            ..Default::default()
        });
        let Some(stop) = end.stop.filter(|_| end.touched_ms.is_none()) else {
            return false;
        };
        // The list has it, or the person dismissed it.
        if let Some(e) = self.resume.get(&c).filter(|e| e.is(&stop)) {
            return !e.dismissed() && e.shown.is_none();
        }
        let copy = unwritten || self.has_a_copy(&c, &stop);
        let cancelled = end.cancelled_ms.is_some();
        let shown = resume::why_only_shown(stop.at_ms, cancelled, copy, now);
        let data = json!({"limit_kind": stop.limit_kind, "at_ms": stop.at_ms, "before": true, "shown": shown});
        let opened = s.last_turn.before;
        let e = Entry {
            conversation: c.clone(),
            session: s.session.clone(),
            title: s.title.clone(),
            cwd: s.cwd.clone(),
            blocked_at_ms: stop.at_ms,
            stop_id: Some(stop.id).filter(|id| !id.is_empty()),
            limit_kind: stop.limit_kind,
            resets_at_ms: stop.resets_at_ms,
            message: Some(stop.message),
            // Claude Code may still continue one that stayed open; never one it closed.
            menu: opened,
            account: self.active().filter(|_| !opened),
            shown: shown.map(str::to_string),
            ready_at_ms: now + self.settings.spontaneous_restart_seconds as i64 * 1000,
            updated_ms: now,
            ..Default::default()
        };
        self.resume.insert(c, e);
        self.session_event("session.limit", &s.session, data);
        self.save_resume();
        shown.is_none()
    }

    /// Whether another conversation that is open stopped on this very answer: one is the other's
    /// copy (`--fork-session`), and only one goes on by itself.
    fn has_a_copy(&self, c: &str, stop: &Stop) -> bool {
        let others = self.resume.values().filter(|e| e.conversation != c);
        let mut open = others.filter(|e| self.sessions.contains_key(&e.session));
        open.any(|e| {
            let its = || Some(self.end_of(&e.conversation)?.stop?.id);
            e.stop_id.clone().or_else(its).as_ref() == Some(&stop.id)
        })
    }

    /// Put a conversation a limit just stopped on the list, or its new stop in the place of an
    /// earlier one. Returns whether that is news: not a stop the list has, nor a try the same limit
    /// refused.
    pub(super) fn list_stop(&mut self, s: &Session, account: Option<String>) -> bool {
        let now = now_ms();
        let at = s.last_turn.ended_at_ms.unwrap_or(now);
        let c = s.conversation().to_string();
        let before = self.resume.get(&c);
        if before.is_some_and(|e| at <= e.blocked_at_ms || (e.dismissed() && at <= e.updated_ms)) {
            return false;
        }
        let seconds = |n: u64| n as i64 * 1000;
        // Offered to the person with the others the last switch concerns.
        let asks = self.last_switch.as_ref();
        let asks = asks.filter(|_| !self.settings.auto_send);
        let gathered = asks.map_or(0, |ls| ls.at_ms + seconds(self.settings.collect_seconds));
        // Claude Code dropped its own continue when the login changed.
        let changed = self.last_switch.as_ref().filter(|ls| ls.at_ms >= at);
        let alone = match changed {
            Some(ls) => now.max(ls.at_ms + self.paths.main.keeps_ms()),
            None => now + seconds(self.settings.spontaneous_restart_seconds),
        };
        let mut e = Entry {
            conversation: c.clone(),
            session: s.session.clone(),
            title: s.title.clone(),
            cwd: s.cwd.clone(),
            blocked_at_ms: at,
            limit_kind: s.last_turn.limit_kind.clone(),
            resets_at_ms: s.last_turn.resets_at_ms,
            message: s.last_turn.message.clone(),
            menu: s.last_turn.menu,
            ready_at_ms: alone.max(gathered),
            updated_ms: now,
            account,
            ..Default::default()
        };
        // A try the same limit refused: ours counts, the person's own does not.
        let open = before.filter(|b| !b.dismissed() && b.state != EntryState::Resumed);
        let again = open.filter(|b| b.same_limit(&e));
        if let Some(b) = again {
            e.menu |= b.menu;
            e.cut = b.cut;
            // The API can refuse it before the mod says that it went.
            let went = b.state == EntryState::Sending && b.request.is_some() && !b.held;
            e.tries = b.tries + u32::from(b.taken || went);
        }
        let news = again.is_none();
        self.resume.insert(c, e);
        news
    }

    /// The account in use is not out, and the session was refused all the same: it is tried again,
    /// later each time.
    pub(super) fn refused_with_room(&mut self, s: &Session) {
        let Some(mut e) = self.resume.remove(s.conversation()) else {
            return;
        };
        e.tries = e.tries.saturating_sub(1);
        self.try_failed(&mut e, "limit", None);
        self.resume.insert(e.conversation.clone(), e);
    }

    // ---- the person -------------------------------------------------------------------------

    /// The conversation on the list the window names, by its session or by itself; None once it left.
    fn listed(&self, id: &str) -> Option<String> {
        let shown = self.sessions.get(id).map(|s| s.conversation());
        let open = |e: &&Entry| !e.dismissed();
        let one = self.resume.get(shown.unwrap_or(id)).filter(open);
        let is = |e: &&Entry| open(e) && (e.session == id || e.conversation == id);
        one.or_else(|| self.resume.values().find(is))
            .map(|e| e.conversation.clone())
    }

    /// The person puts a session on the list themselves.
    pub(super) fn offer_by_hand(&mut self, id: &str) -> bool {
        let Some(s) = self.sessions.get(id).filter(|s| s.interactive).cloned() else {
            return false;
        };
        let now = now_ms();
        let c = s.conversation().to_string();
        let stopped = self.resume.remove(&c).filter(|e| !e.dismissed());
        let mut e = stopped.unwrap_or_else(|| Entry {
            conversation: c.clone(),
            title: s.title.clone(),
            cwd: s.cwd.clone(),
            blocked_at_ms: now,
            by_hand: true,
            ..Default::default()
        });
        e.session = s.session;
        e.state = EntryState::Ready;
        e.updated_ms = now;
        e.told = true;
        self.resume.insert(c, e);
        true
    }

    /// « Send »: now, with this message, whatever the account's numbers say. False when it left the
    /// list since the page was drawn.
    pub(super) fn send_now(&mut self, id: &str, text: Option<String>) -> bool {
        let Some(c) = self.listed(id) else {
            return false;
        };
        let e = self.resume.get_mut(&c).unwrap();
        e.text = text.or(e.text.take());
        e.state = EntryState::Sending;
        e.go = true;
        e.request = None;
        e.tries = 0;
        e.told = false;
        true
    }

    /// « Dismiss »: that stop is over for good. The list keeps it, unseen, whatever starts again; the
    /// mod forgets it, and the message it may hold. False when it left the list already.
    pub(super) fn dismiss_resume(&mut self, id: &str) -> bool {
        let Some(c) = self.listed(id) else {
            return false;
        };
        let mut e = self.resume.remove(&c).unwrap();
        self.session_event("resume.dropped", &e.session, json!({"why": "dismissed"}));
        self.withdraw(&e, true);
        if e.by_hand {
            return true;
        }
        let row = self.end_of(&c).and_then(|end| end.stop);
        e.stop_id = row.filter(|r| e.is(r)).map(|r| r.id).or(e.stop_id);
        e.state = EntryState::Dismissed;
        e.request = None;
        e.text = None;
        e.updated_ms = now_ms();
        self.resume.insert(c, e);
        true
    }

    /// Take a request back from the session's mod; with `stop`, it forgets the stop too.
    fn withdraw(&self, e: &Entry, stop: bool) {
        let mut hub = self.mods.lock().unwrap();
        if let Some(q) = hub.queue.get_mut(&e.session) {
            q.retain(|c| c["type"] != "resume");
        }
        let at = stop.then_some(e.blocked_at_ms);
        if e.asked() || stop {
            let c = json!({"type": "cancel", "id": e.request, "at_ms": at});
            hub.give(&e.session, c);
        }
    }

    /// After a switch: the conversations that wait for an account go on this one, as soon as Claude
    /// Code has its sign-in. Offered to the person, they are gathered first: one notification for
    /// those a limit stops together.
    pub(super) fn collect_after_switch(&mut self, now: i64) {
        let (gathered, ready) = (now + self.settle_ms(), now + self.paths.main.keeps_ms());
        for e in self.resume.values_mut() {
            // Given up on the refusals of the account just left, too.
            let again = e.state == EntryState::Failed && e.refused;
            if again {
                e.note = None;
                e.updated_ms = now;
            }
            if again || matches!(e.state, EntryState::Waiting | EntryState::Pending) {
                e.state = EntryState::Pending;
                e.tries = 0;
                let by_itself = self.settings.auto_send || e.go;
                e.ready_at_ms = if by_itself { ready } else { gathered };
            }
        }
    }

    // ---- resume -----------------------------------------------------------------------------

    /// The mod's answer to a resume request (docs/internals.md, « The Claude Code mod »).
    fn resume_answer(&mut self, a: &Value) {
        let id = a["id"].as_str();
        let asked = |e: &&Entry| e.request.is_some() && e.request.as_deref() == id;
        let Some(mut e) = self.resume.values().find(asked).cloned() else {
            return;
        };
        let note = a["note"].as_str().map(str::to_string);
        let older = self.sessions.get(&e.session).is_none_or(|s| s.older_mod());
        let now = now_ms();
        let was = (e.state.clone(), e.note.clone());
        match a["outcome"].as_str().unwrap_or_default() {
            // Claude Code took it: Claude's answer ends the stop. What the person typed for this
            // stop is in the conversation: it goes once.
            "sent" => {
                if !e.taken {
                    self.session_event("resume.sent", &e.session, json!({}));
                }
                e.taken = true;
                e.text = None;
                e.held = false;
                if e.state != EntryState::Resumed {
                    e.state = EntryState::Sent;
                    e.note = None;
                    e.updated_ms = now;
                }
            }
            _ if e.state == EntryState::Resumed => {}
            // An older mod answers `busy` for a command or a background agent too.
            "busy" if older => {
                e.state = EntryState::Pending;
                e.request = None;
                e.ready_at_ms = now + 15_000;
            }
            "busy" => self.goes_on(&mut e),
            // Held by the mod, which sends it once the dialog is closed (`limit_menu`: Claude
            // Code's usage-limit menu), the turn over, or the person done typing.
            "needs_you" => {
                e.note = match note.as_deref() {
                    Some("limit_menu") => Some(tr(&self.lang(), "limit_menu_open")),
                    _ => note,
                };
                e.held = true;
                e.state = EntryState::NeedsYou;
            }
            "held" => {
                let typing = note.as_deref() == Some("typing");
                let why = if typing { "held_typing" } else { "held_busy" };
                e.note = Some(tr(&self.lang(), why));
                e.held = true;
                e.state = EntryState::Sending;
            }
            "refused" => self.try_failed(&mut e, note.as_deref().unwrap_or("refused"), None),
            // The conversation went on in another process: another session shows it, or none.
            "gone" => {
                e.session.clear();
                e.request = None;
                e.state = EntryState::Pending;
            }
            // An older mod had it already, and its answer was lost.
            "duplicate" if e.state == EntryState::Sending => {
                e.state = EntryState::Sent;
                e.updated_ms = now;
            }
            _ => {}
        }
        if e.state == EntryState::NeedsYou && (e.state.clone(), e.note.clone()) != was {
            e.updated_ms = now;
            e.told = false;
            self.session_event("resume.needs_you", &e.session, json!({"dialog": e.note}));
        }
        self.resume.insert(e.conversation.clone(), e);
    }

    /// The session that answers for a conversation: the one that told its stop, for as long as it
    /// lives and shows it, else the oldest of those that say it too. One the service has just lost
    /// (it restarted) has a moment to come back.
    fn holder(&self, e: &Entry) -> Option<Session> {
        let shows = |s: &&Session| s.interactive && s.conversation() == e.conversation;
        let first = self.sessions.get(&e.session);
        let lost = first.is_none() && !e.session.is_empty();
        if lost && e.gone_ms.is_none_or(|t| now_ms() - t < RETURN_MS) {
            return None;
        }
        let others = self.sessions.values().filter(shows);
        let others = others.filter(|s| s.session != e.session && s.hit_limit());
        let oldest = others.min_by_key(|s| s.started_ms);
        let first = first.filter(shows);
        first
            .filter(|s| oldest.is_none() || s.is_alive())
            .or(oldest)
            .cloned()
    }

    /// This session answers for the conversation from now on.
    fn answers_for(&mut self, e: &mut Entry, s: &Session) {
        let from = std::mem::replace(&mut e.session, s.session.clone());
        if e.asked() || e.state == EntryState::Sent {
            e.state = EntryState::Pending;
        }
        e.request = None;
        e.held = false;
        e.gone_ms = None;
        self.session_event("resume.moved", &e.session, json!({"from": from}));
    }

    fn look(&self, e: &mut Entry, s: Option<&Session>, active: &Option<String>) -> Look {
        let now = now_ms();
        let margin = self.settings.reset_margin_seconds as i64 * 1000;
        let out = match active {
            // Signed out, Claude Code answers nobody.
            Some(a) if self.signed_out(a) => true,
            Some(a) => {
                // The window that stopped it, its model's and those of every model.
                let named: Vec<String> = e.limit_kind.iter().cloned().collect();
                let model = self.model_of(e);
                matches!(self.room_for(a, model.as_deref(), &named), Room::Until(_))
            }
            None if e.cut.is_some() => e.cut == Some(Cut::SignIn),
            // An account that is not in the list: this limit is all that is known of it.
            None => {
                let hours = e.blocked_at_ms + 5 * 3_600_000;
                !e.by_hand && now < e.resets_at_ms.unwrap_or(hours) + margin
            }
        };
        let mut l = Look {
            now,
            connected: s.is_some(),
            out,
            reset: e.resets_at_ms.is_some_and(|t| now >= t + margin),
            offline: e.cut == Some(Cut::Outage)
                && active.as_deref().is_some_and(|a| self.offline(a)),
            same_account: active.as_ref().is_some_and(|a| {
                e.account.as_ref() == Some(a) && !self.refilled_since(a, e.blocked_at_ms)
            }),
            auto_send: self.settings.auto_send && !self.observe_only,
            spontaneous_ms: self.settings.spontaneous_restart_seconds as i64 * 1000,
            confirm_ms: self.settings.confirm_seconds as i64 * 1000,
            ..Default::default()
        };
        let Some(s) = s else { return l };
        let (older, since) = (s.older_mod(), e.since_ms());
        if older {
            l.busy = s.status == "busy";
        } else if s.turn_at_ms.is_some_and(|t| t > since) {
            l.went_on = true;
            match s.turn_end.as_deref() {
                Some("error") => l.error = Some("api error".into()),
                Some("aborted") => l.touched = true,
                Some(_) => l.answered = true,
                None => {}
            }
        }
        // Nothing goes out before the transcript was read: the person may have gone on, from another
        // session too.
        let goes = e.go || (l.auto_send && e.shown.is_none());
        let due = !out
            && match e.state {
                EntryState::Waiting => true,
                EntryState::Pending | EntryState::Ready => goes && now >= e.ready_at_ms,
                _ => false,
            };
        let every = match e.state {
            // Claude may have answered before the API failed.
            _ if due || l.error.is_some() => 0,
            _ if l.went_on || e.state == EntryState::Sent => LOOK_MS,
            _ if older => OLDER_LOOK_MS,
            _ => i64::MAX,
        };
        if now - e.looked_ms < every {
            return l;
        }
        e.looked_ms = now;
        let Some(end) = self.end_of(&e.conversation) else {
            l.unsure = older;
            return l;
        };
        // The mod tells a limit before Claude Code writes it: until then the transcript ends on the very
        // prompt that was refused, or on what followed an earlier stop.
        let at = e.blocked_at_ms;
        let since_it = |t: Option<i64>| t.is_some_and(|t| t > at);
        l.answered |= since_it(end.answered_ms);
        l.touched |= since_it(end.touched_ms) && !e.by_hand;
        l.cancelled = since_it(end.cancelled_ms);
        l.went_on |= older && end.prompt_ms.is_some_and(|t| t > since);
        if let Some(f) = end.error.filter(|f| f.at_ms > since) {
            (l.error, l.cut) = (Some(f.name), f.cut);
        }
        l
    }

    pub(super) fn process_resume(&mut self) {
        let active = self.active();
        for k in self.resume.keys().cloned().collect::<Vec<_>>() {
            let Some(mut e) = self.resume.get(&k).cloned() else {
                continue;
            };
            if e.dismissed() || e.state == EntryState::Resumed {
                let l = Look {
                    now: now_ms(),
                    ..Default::default()
                };
                if resume::next(&e, &l) == Step::Forget {
                    self.resume.remove(&k);
                }
                continue;
            }
            let s = self.holder(&e);
            match &s {
                Some(s) => {
                    if s.session != e.session {
                        self.answers_for(&mut e, s);
                    }
                    e.gone_ms = None;
                    // Told after the limit itself: Claude Code ran its menu.
                    e.menu |= Some(e.blocked_at_ms) == s.last_turn.ended_at_ms && s.last_turn.menu;
                }
                None => e.gone_ms = e.gone_ms.or(Some(now_ms())),
            }
            let l = self.look(&mut e, s.as_ref(), &active);
            let now = l.now;
            // Its session shows another conversation now (/clear, /resume).
            let left = s.is_none() && self.sessions.contains_key(&e.session);
            let step = match resume::next(&e, &l) {
                Step::Stay if left => Step::Leaves("another conversation"),
                step => step,
            };
            match step {
                Step::Stay => {}
                Step::WentOn => self.goes_on(&mut e),
                Step::Proven => {
                    let by = if e.taken { "message" } else { "itself" };
                    self.session_event("resume.resumed", &e.session, json!({"by": by}));
                    self.withdraw(&e, false);
                    // Cut again before this turn ends, it is not a new one.
                    if e.cut.is_some() {
                        self.cut_tries.insert(k.clone(), (e.tries, e.asked_ms));
                    }
                    e.state = EntryState::Resumed;
                    e.request = None;
                    e.held = false;
                    e.note = None;
                    e.updated_ms = now;
                }
                Step::Leaves(why) => {
                    self.session_event("resume.dropped", &e.session, json!({"why": why}));
                    self.withdraw(&e, false);
                    self.resume.remove(&k);
                    continue;
                }
                Step::Wait => {
                    self.withdraw(&e, false);
                    e.state = EntryState::Waiting;
                    e.request = None;
                    e.held = false;
                    e.note = None;
                    e.updated_ms = now;
                }
                // Tries made while no account had room say nothing of this one.
                Step::At(t) => {
                    e.state = EntryState::Pending;
                    e.note = None;
                    e.tries = 0;
                    e.ready_at_ms = t;
                    e.updated_ms = now;
                }
                Step::Offer(why) => {
                    e.state = EntryState::Ready;
                    e.shown = why.map(str::to_string).or(e.shown);
                    let why = e.shown.as_ref().map(|w| format!("shown_{w}"));
                    e.note = why.map(|w| tr(&self.lang(), &w));
                    e.told = false;
                    e.updated_ms = now;
                }
                Step::Ask => self.ask(&mut e),
                Step::AskAgain => self.give(&mut e),
                Step::Offline => {
                    e.ready_at_ms = now + OFFLINE_MS;
                    e.note = Some(self.next_try("api error", e.ready_at_ms));
                    self.read_in_use_soon();
                }
                Step::Failed(why) => self.try_failed(&mut e, why, l.cut),
                Step::GivesUp(why) => self.give_up(&mut e, why),
                Step::Forget => {}
            }
            self.resume.insert(k, e);
        }
        self.new_cuts();
        self.tell_person(now_ms());
        self.save_resume();
    }

    /// Ask the session's mod to submit the resume message. It sends one per stop, only while the
    /// session is idle, and answers (`resume_answer`); Claude's answer confirms it.
    fn ask(&mut self, e: &mut Entry) {
        let now = now_ms();
        // A name of its own, even within a millisecond or once the clock was set back: the same answer
        // to two of one name would pass for one said again.
        self.last_asked = now.max(self.last_asked + 1);
        e.request = Some(format!("{}.{:x}", e.blocked_at_ms, self.last_asked));
        e.state = EntryState::Sending;
        e.held = false;
        e.taken = false;
        e.note = None;
        e.asked_ms = now;
        e.updated_ms = now;
        self.give(e);
        self.session_event("resume.asked", &e.session, json!({"try": e.tries + 1}));
    }

    fn give(&self, e: &mut Entry) {
        e.given_ms = now_ms();
        let own = e.text.clone();
        let text = own.unwrap_or_else(|| self.usual_text(e));
        // Said in the place of Claude Code's own continue, when that comes behind this message.
        let late = tr(&self.lang(), "late_continue");
        let c = json!({"type": "resume", "id": e.request, "text": text, "at_ms": e.since_ms(),
            "conversation": e.conversation, "late": late});
        self.mods.lock().unwrap().give(&e.session, c);
    }

    /// The message for a stop, when the person typed none: it says what happened.
    pub(super) fn usual_text(&self, e: &Entry) -> String {
        match e.cut {
            Some(_) => self.settings.cut_text(),
            None => self.settings.resume_text(),
        }
    }

    /// A turn started by itself; whether Claude answers in it shows later.
    fn goes_on(&self, e: &mut Entry) {
        if let Some(q) = self.mods.lock().unwrap().queue.get_mut(&e.session) {
            q.retain(|c| c["type"] != "resume");
        }
        e.state = EntryState::Sent;
        e.held = false;
        e.note = None;
        e.updated_ms = now_ms();
    }

    /// A try came to nothing (`cut`: the API failed the turn): another one follows, later each time, then it
    /// is told.
    fn try_failed(&mut self, e: &mut Entry, why: &str, cut: Option<Cut>) {
        e.cut = cut.or(e.cut);
        // Whether the sign-in ended, or the network is gone, is seen now rather than at the next read:
        // another account takes over, or the session waits for a sign-in, or for the network. Once for the
        // sessions that stop together.
        let just = |t: Instant| t.elapsed() < Duration::from_secs(2);
        if cut == Some(Cut::SignIn) && !self.switched_at.is_some_and(just) {
            self.restate();
        }
        if cut.is_some() {
            self.read_in_use_soon();
        }
        let outage = e.cut == Some(Cut::Outage);
        let Some(delay) = resume::retry_in(e.tries + 1, outage) else {
            return self.give_up(e, why);
        };
        let now = now_ms();
        e.tries += 1;
        e.failed_ms = Some(now);
        e.state = EntryState::Pending;
        e.ready_at_ms = now + delay;
        e.request = None;
        e.held = false;
        e.updated_ms = now;
        e.note = Some(self.next_try(why, e.ready_at_ms));
        let data = json!({"why": why, "tries": e.tries, "next_ms": e.ready_at_ms});
        self.session_event("resume.retry", &e.session, data);
    }

    fn give_up(&mut self, e: &mut Entry, why: &str) {
        e.state = EntryState::Failed;
        e.note = Some(self.in_words(why));
        e.refused = matches!(why, "limit" | "authentication_failed");
        e.request = None;
        e.held = false;
        e.told = false;
        e.updated_ms = now_ms();
        e.failed_ms = Some(e.updated_ms);
        // The mod does not say when a model's week starts again; the refusal's row does.
        if e.refused && e.resets_at_ms.is_none() {
            let row = self.end_of(&e.conversation).and_then(|end| end.stop);
            let reset = row.and_then(|r| r.resets_at_ms);
            e.resets_at_ms = reset.filter(|t| *t > e.updated_ms);
        }
        let data = json!({"why": why, "tries": e.tries + 1});
        self.session_event("resume.failed", &e.session, data);
    }

    /// Why the last try came to nothing, and when the next one comes.
    fn next_try(&self, why: &str, at_ms: i64) -> String {
        let again = tr(&self.lang(), "again_at").replace("{t}", &hhmm(at_ms));
        format!("{}, {again}", self.in_words(why))
    }

    /// A reason as the person reads it; Claude Code's own (a refusal) stays as it is.
    fn in_words(&self, why: &str) -> String {
        let key = match why {
            "no answer" => "no_answer",
            "not restarted" => "not_restarted",
            "limit" => "refused_with_room",
            "api error" | "server_error" | "unknown" | "authentication_failed" => "api_error",
            "invalid_request" | "billing_error" => "cannot_go_on",
            other => return other.to_string(),
        };
        tr(&self.lang(), key)
    }

    /// Tell the person, once each: the sessions ready to be sent, those a dialog holds, those
    /// given up.
    fn tell_person(&mut self, now: i64) {
        let (mut ready, mut stuck) = (false, vec![]);
        for e in self.resume.values_mut().filter(|e| !e.told) {
            let held = e.state == EntryState::NeedsYou && now - e.updated_ms >= HELD_TOLD_MS;
            ready |= e.state == EntryState::Ready;
            if held || e.state == EntryState::Failed {
                let note = e.note.as_deref().unwrap_or_default();
                stuck.push(format!("« {} »: {note}", e.title));
            }
            e.told = held || matches!(e.state, EntryState::Ready | EntryState::Failed);
        }
        let lang = self.lang();
        if ready {
            let all = self
                .resume
                .values()
                .filter(|e| e.state == EntryState::Ready);
            let body = match all.count() {
                1 => tr(&lang, "resume_one"),
                n => tr(&lang, "resume_other").replace("{n}", &n.to_string()),
            };
            self.notify_you("Claude Bascule", &body, true);
            if !app_running(&self.paths) {
                let paths = self.paths.clone();
                let _ = alive::spawn("window", move || {
                    launch_app(&paths);
                });
            }
        }
        if !stuck.is_empty() {
            let title = tr(&lang, "resume_stuck").replace("{n}", &stuck.len().to_string());
            stuck.truncate(3);
            self.notify_you(&title, &stuck.join("\n"), true);
        }
    }

    /// Write the list to disk when it changed.
    pub(super) fn save_resume(&mut self) {
        let v = resume::to_disk(&self.resume);
        if self.observe_only || v == self.resume_saved {
            return;
        }
        let r = crate::store::atomic_write(&resume::file(&self.paths), &v);
        // An error is said once: the mods still tell their stops again.
        self.resume_saved = v;
        if let Err(e) = r {
            let data = json!({"where": "resume.json", "error": format!("{e:#}")});
            self.event("error", data);
        }
    }
}
