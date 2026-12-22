//! The sessions the Claude Code mod registered, and the resume of the ones a limit stopped:
//! `crate::resume` decides, this applies it, the session's mod sends the message.

use super::strings::{hhmm, limit_taken, tr};
use super::{app_running, launch_app, Daemon, Entry, EntryState};
use crate::claude_mod::{LastTurn, Session};
use crate::observe::{log, now_ms};
use crate::resume::{self, Look, Step};
use serde_json::{json, Value};
use std::io::{Read, Seek, SeekFrom};
use std::time::{Duration, Instant};

/// A dialog that holds a session is told to the person when it stays open for this long.
const HELD_TOLD_MS: i64 = 30_000;
/// The loop's turns are a second apart: a longer gap is a sleep of the computer (or a slow read).
const SLEPT_MS: i64 = 30_000;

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
        let listed = &self.resume;
        self.handled_limits
            .retain(|k, _| all.contains_key(k) || listed.contains_key(k));
        self.sessions = all;
        self.new_stops();
        if self.models_read.elapsed() >= Duration::from_secs(10) {
            self.models_read = Instant::now();
            let convs = self.conversations();
            for c in &convs {
                self.session_model(c);
            }
            self.models.retain(|k, _| convs.contains(k));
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

    /// The stops not handled yet in this run of the service: what the mods say, and what only the
    /// list remembers (a mod up to 0.18.1 tells its stop once).
    fn new_stops(&mut self) {
        let told = self.sessions.values().filter(|s| s.hit_limit());
        let mut stops: Vec<Session> = told.cloned().collect();
        let active = self.active();
        for e in self.resume.values() {
            let s = self.sessions.get(&e.session).filter(|s| !s.hit_limit());
            let new = !self.handled_limits.contains_key(&e.session);
            // An account left since is not looked at again.
            if let Some(s) = s.filter(|_| new && !e.by_hand && e.account == active) {
                let kind = e.limit_kind.clone();
                stops.push(Session {
                    last_turn: LastTurn::limit(kind, e.resets_at_ms, e.blocked_at_ms),
                    ..s.clone()
                });
            }
        }
        for s in stops {
            self.take_stop(&s);
        }
    }

    /// Handle a session's stop, once.
    pub(super) fn take_stop(&mut self, s: &Session) -> Value {
        let at = s.last_turn.ended_at_ms.unwrap_or(0);
        if self.handled_limits.insert(s.session.clone(), at) == Some(at) {
            return json!({"switched": false, "reason": "duplicate"});
        }
        if s.last_turn.before {
            // A script that goes on from the conversation (`claude -p --resume`) takes nothing.
            let listed = s.interactive && self.stopped_before(s);
            let menu = listed.then(|| limit_taken(&self.settings).1);
            return json!({"switched": false, "reason": "before", "menu": menu});
        }
        self.on_limit(s)
    }

    /// A process that starts in a conversation a limit had stopped in another one: `--resume`, a
    /// conversation Claude Code moved to the background, a mod that was reloaded. It is resumed
    /// there when that stop is one of the list's: of the same conversation, or with the same words
    /// (they name the window and its reset; a move to the background changes the conversation's
    /// id). Else its transcript says which limit that was: one that runs, or ended less than a day
    /// ago, is taken as told now (the mod was just installed in a session that waits). An older
    /// one is left to the person who opens it. Returns whether the session is on the list.
    fn stopped_before(&mut self, s: &Session) -> bool {
        let now = now_ms();
        let same = |e: &&Entry| {
            let conversation = e.conversation.as_deref().unwrap_or(&e.session);
            e.session == s.session || conversation == s.conversation()
        };
        let words = &s.last_turn.message;
        let alike = |e: &&Entry| words.is_some() && e.message == *words;
        let stopped = || {
            let all = self.resume.values();
            all.filter(|e| e.state != EntryState::Resumed && !e.by_hand)
        };
        let its_own = stopped().find(same).cloned();
        let Some(from) = its_own.clone().or_else(|| stopped().find(alike).cloned()) else {
            let row = self.transcript_end(s.conversation());
            let row = row.and_then(|t| resume::last_stop(&t));
            let recent = |t: &LastTurn| t.resets_at_ms.is_some_and(|r| r > now - resume::DAY_MS);
            if let Some(stop) = row.filter(recent) {
                let last_turn = LastTurn {
                    limit_kind: stop.limit_kind,
                    resets_at_ms: stop.resets_at_ms,
                    ..s.last_turn.clone()
                };
                let s = Session {
                    last_turn,
                    ..s.clone()
                };
                self.list_stop(&s, None);
                let data = json!({"lastTurn": s.last_turn, "before": true});
                self.session_event("session.limit", &s.session, data);
            }
            return self.resume.contains_key(&s.session);
        };
        if let Some(e) = its_own {
            self.resume.remove(&e.session);
        }
        let state = match from.state {
            EntryState::Waiting | EntryState::Ready => from.state.clone(),
            _ => EntryState::Pending,
        };
        let e = Entry {
            session: s.session.clone(),
            conversation: s.conversation.clone(),
            cwd: s.cwd.clone(),
            blocked_at_ms: s.last_turn.ended_at_ms.unwrap_or(now),
            menu: true,
            state,
            ready_at_ms: now + self.settings.spontaneous_restart_seconds as i64 * 1000,
            request: None,
            held: false,
            gone_ms: None,
            closed: false,
            ..from.clone()
        };
        self.resume.insert(s.session.clone(), e);
        self.session_event("resume.moved", &s.session, json!({"from": from.session}));
        true
    }

    fn transcript_end(&self, conversation: &str) -> Option<String> {
        let id = [conversation.to_string()];
        let files = crate::artifacts::transcripts(&self.paths.main.dir, &id);
        let mut f = std::fs::File::open(files.first()?).ok()?;
        let len = f.metadata().ok()?.len();
        f.seek(SeekFrom::Start(len.saturating_sub(256 * 1024)))
            .ok()?;
        let mut end = vec![];
        f.read_to_end(&mut end).ok()?;
        Some(String::from_utf8_lossy(&end).into_owned())
    }

    // ---- the list ---------------------------------------------------------------------------

    /// Put a stopped session on the list, or its new stop in the place of an earlier one. Returns
    /// whether that is news: not a stop the list has, nor a try refused by the same limit.
    pub(super) fn list_stop(&mut self, s: &Session, account: Option<String>) -> bool {
        let now = now_ms();
        let at = s.last_turn.ended_at_ms.unwrap_or(now);
        let before = self.resume.get(&s.session);
        if before.is_some_and(|e| e.blocked_at_ms == at) {
            return false;
        }
        let seconds = |n: u64| n as i64 * 1000;
        // Offered to the person with the others the last switch concerns.
        let asks = self
            .last_switch
            .as_ref()
            .filter(|_| !self.settings.auto_send);
        let gathered = asks.map_or(0, |ls| ls.at_ms + seconds(self.settings.collect_seconds));
        // Claude Code dropped its own continue when the login changed.
        let changed = self.last_switch.as_ref().is_some_and(|ls| ls.at_ms >= at);
        let by_itself = seconds(self.settings.spontaneous_restart_seconds);
        let alone = if changed { now } else { now + by_itself };
        let mut e = Entry {
            session: s.session.clone(),
            conversation: s.conversation.clone(),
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
        // The try before it, ours or the person's, got no answer: the next one waits longer.
        let tried = before.filter(|b| !b.proven && !b.by_hand);
        let again = tried.is_some_and(|b| b.same_limit(&e));
        if let Some(b) = tried {
            e.tries = b.tries + 1;
            e.menu |= again && b.menu;
            let delay = resume::retry_in(e.tries).unwrap_or(3_600_000);
            e.ready_at_ms = e.ready_at_ms.max(now + delay);
        }
        self.resume.insert(s.session.clone(), e);
        !again
    }

    /// The person puts a session on the list themselves.
    pub(super) fn offer_by_hand(&mut self, id: &str) -> bool {
        let Some(s) = self.sessions.get(id).filter(|s| s.interactive).cloned() else {
            return false;
        };
        let now = now_ms();
        if !s.hit_limit() {
            self.resume.remove(id);
        }
        self.list_stop(&s, self.active());
        if let Some(e) = self.resume.get_mut(id) {
            e.by_hand = !s.hit_limit();
            if e.by_hand {
                e.blocked_at_ms = now;
            }
            e.state = EntryState::Ready;
            e.told = true;
        }
        true
    }

    /// « Send »: now, with this message, whatever the account's numbers say.
    pub(super) fn send_now(&mut self, id: &str, text: Option<String>) {
        if let Some(e) = self.resume.get_mut(id) {
            e.text = text.or(e.text.take());
            e.state = EntryState::Sending;
            e.go = true;
            e.request = None;
            e.tries = 0;
            e.told = false;
        }
    }

    /// « Dismiss »: the session leaves the list, and its mod forgets the stop and the message it
    /// may hold.
    pub(super) fn dismiss_resume(&mut self, id: &str) {
        if let Some(e) = self.resume.get(id).cloned() {
            self.session_event("resume.dropped", id, json!({"why": "dismissed"}));
            self.resume.remove(id);
            self.withdraw(&e, true);
        }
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

    /// After a switch: the sessions that wait for an account go on this one at once. Offered to
    /// the person, they are gathered first: one notification for those a limit stops together.
    pub(super) fn collect_after_switch(&mut self, now: i64) {
        let gathered = now + self.settings.collect_seconds as i64 * 1000;
        for e in self.resume.values_mut() {
            if matches!(e.state, EntryState::Waiting | EntryState::Pending) {
                e.state = EntryState::Pending;
                let at_once = self.settings.auto_send || e.go;
                e.ready_at_ms = if at_once { now } else { gathered };
            }
        }
    }

    // ---- resume -----------------------------------------------------------------------------

    /// The mod's answer to a resume request (docs/internals.md, « The Claude Code mod »).
    fn resume_answer(&mut self, a: &Value) {
        let session = a["session"].as_str().unwrap_or_default().to_string();
        let note = a["note"].as_str().map(str::to_string);
        let older = self.sessions.get(&session).is_none_or(|s| s.older_mod());
        let Some(mut e) = self.resume.get(&session).cloned() else {
            return;
        };
        if e.request.is_none() || a["id"].as_str() != e.request.as_deref() {
            return;
        }
        let now = now_ms();
        let was = (e.state.clone(), e.note.clone());
        match a["outcome"].as_str().unwrap_or_default() {
            // Claude Code took it: the turn confirms it.
            "sent" => {
                if !e.taken {
                    self.session_event("resume.sent", &session, json!({}));
                }
                e.taken = true;
                e.held = false;
                if e.state != EntryState::Resumed {
                    e.state = EntryState::Sent;
                    e.note = None;
                    e.updated_ms = now;
                }
            }
            _ if e.state == EntryState::Resumed => {}
            // An older mod answers `busy` for a command or a background agent too: asked again
            // later, unless a turn shows by then.
            "busy" if older => {
                e.state = EntryState::Pending;
                e.request = None;
                e.ready_at_ms = now + 15_000;
            }
            "busy" => self.goes_on(&session, &mut e),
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
            "refused" => self.try_failed(&session, &mut e, note.as_deref().unwrap_or("refused")),
            "gone" => {
                self.leaves(&session, "another process");
                self.resume.remove(&session);
                return;
            }
            // An older mod had it already, and its answer was lost: a turn shows, or it is told.
            "duplicate" if e.state == EntryState::Sending => {
                e.state = EntryState::Sent;
                e.updated_ms = now;
            }
            _ => {}
        }
        if e.state == EntryState::NeedsYou && (e.state.clone(), e.note.clone()) != was {
            e.updated_ms = now;
            e.told = false;
            self.session_event("resume.needs_you", &session, json!({"dialog": e.note}));
        }
        self.resume.insert(session, e);
    }

    fn look<'a>(&self, e: &Entry, s: Option<&'a Session>, now: i64) -> Look<'a> {
        let active = self.active();
        let margin = self.settings.reset_margin_seconds as i64 * 1000;
        let out = match &active {
            Some(a) => {
                let marked = self.exhausted.get(a).is_some_and(|x| x.until_ms > now);
                let back = self.waiting_return.as_ref();
                marked || back.is_some_and(|(n, at)| n == a && now < *at)
            }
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
            same_account: e.account.is_some() && e.account == active,
            auto_send: self.settings.auto_send && !self.observe_only,
            spontaneous_ms: self.settings.spontaneous_restart_seconds as i64 * 1000,
            confirm_ms: self.settings.confirm_seconds as i64 * 1000,
            ..Default::default()
        };
        let Some(s) = s else { return l };
        l.older_mod = s.older_mod();
        l.busy = s.status == "busy";
        l.turn_end = s.turn_end.as_deref();
        // An older mod reports no turn: a session that is busy once it took the message has one.
        let took = l.older_mod && e.state == EntryState::Sent;
        l.went_on = s.turn_since(e.blocked_at_ms, now)
            || (took && s.busy_at_ms.is_some_and(|b| b >= e.asked_ms));
        let listed = e.conversation.as_deref();
        l.elsewhere = listed.is_some_and(|c| c != s.conversation());
        l
    }

    pub(super) fn process_resume(&mut self) {
        let now = now_ms();
        let keys: Vec<String> = self.resume.keys().cloned().collect();
        for k in keys {
            let Some(mut e) = self.resume.get(&k).cloned() else {
                continue;
            };
            let s = self.sessions.get(&k).cloned();
            match &s {
                Some(s) => {
                    e.gone_ms = None;
                    e.closed = false;
                    // Told after the limit itself: Claude Code ran its menu.
                    e.menu |= Some(e.blocked_at_ms) == s.last_turn.ended_at_ms && s.last_turn.menu;
                }
                None => e.gone_ms = e.gone_ms.or(Some(now)),
            }
            let l = self.look(&e, s.as_ref(), now);
            match resume::next(&e, &l) {
                Step::Stay => {}
                Step::WentOn => self.goes_on(&k, &mut e),
                Step::Proven => {
                    e.proven = true;
                    e.note = None;
                    let by = if e.taken { "message" } else { "itself" };
                    self.session_event("resume.resumed", &k, json!({"by": by}));
                }
                Step::Leaves(why) => {
                    self.leaves(&k, why);
                    if why != "closed" {
                        self.resume.remove(&k);
                        continue;
                    }
                    e.closed = true;
                }
                Step::Wait => {
                    self.withdraw(&e, false);
                    e.state = EntryState::Waiting;
                    e.request = None;
                    e.held = false;
                    e.note = None;
                    e.updated_ms = now;
                }
                Step::At(t) => {
                    e.state = EntryState::Pending;
                    e.ready_at_ms = t;
                    e.updated_ms = now;
                }
                Step::Offer => {
                    e.state = EntryState::Ready;
                    e.told = false;
                    e.updated_ms = now;
                }
                Step::Ask => self.ask(&k, &mut e),
                Step::AskAgain => self.give(&mut e),
                Step::Failed(why) => self.try_failed(&k, &mut e, why),
                Step::GivesUp(why) => self.give_up(&k, &mut e, why),
                Step::Forget => {
                    self.resume.remove(&k);
                    continue;
                }
            }
            self.resume.insert(k, e);
        }
        self.tell_person(now);
        self.save_resume();
    }

    /// Ask the session's mod to submit the resume message. It sends one per stop, only while the
    /// session is idle, and answers (`resume_answer`); the turn it starts confirms it.
    fn ask(&mut self, k: &str, e: &mut Entry) {
        let now = now_ms();
        e.request = Some(format!("{}.{}.{now:x}", e.blocked_at_ms, e.tries));
        e.state = EntryState::Sending;
        e.held = false;
        e.taken = false;
        e.note = None;
        e.asked_ms = now;
        e.updated_ms = now;
        self.give(e);
        self.session_event("resume.asked", k, json!({"try": e.tries + 1}));
    }

    fn give(&self, e: &mut Entry) {
        e.given_ms = now_ms();
        let own = e.text.clone();
        let text = own.unwrap_or_else(|| self.settings.resume_text());
        let c = json!({"type": "resume", "id": e.request, "text": text, "at_ms": e.blocked_at_ms,
            "conversation": e.conversation});
        self.mods.lock().unwrap().give(&e.session, c);
    }

    /// A turn started since the stop; whether it goes anywhere shows a moment later.
    fn goes_on(&self, k: &str, e: &mut Entry) {
        if let Some(q) = self.mods.lock().unwrap().queue.get_mut(k) {
            q.retain(|c| c["type"] != "resume");
        }
        e.taken |= e.state == EntryState::Sent;
        // What the person typed for this stop goes once.
        e.text = e.text.take().filter(|_| !e.taken);
        e.state = EntryState::Resumed;
        e.held = false;
        e.note = None;
        e.updated_ms = now_ms();
    }

    fn leaves(&mut self, k: &str, why: &str) {
        self.session_event("resume.dropped", k, json!({"why": why}));
    }

    /// A try came to nothing: another one follows, later each time, then it is told.
    fn try_failed(&mut self, k: &str, e: &mut Entry, why: &str) {
        let Some(delay) = resume::retry_in(e.tries + 1) else {
            return self.give_up(k, e, why);
        };
        let now = now_ms();
        e.tries += 1;
        // Another turn than the one that failed is what ends the stop now.
        e.blocked_at_ms = match self.sessions.get(k).and_then(|s| s.turn_at_ms) {
            Some(t) if e.state == EntryState::Resumed => t.max(e.blocked_at_ms),
            _ => e.blocked_at_ms,
        };
        e.state = EntryState::Pending;
        e.ready_at_ms = now + delay;
        e.request = None;
        e.held = false;
        e.updated_ms = now;
        let again = tr(&self.lang(), "again_at").replace("{t}", &hhmm(e.ready_at_ms));
        e.note = Some(format!("{}, {again}", self.in_words(why)));
        let data = json!({"why": why, "tries": e.tries, "next_ms": e.ready_at_ms});
        self.session_event("resume.retry", k, data);
    }

    fn give_up(&mut self, k: &str, e: &mut Entry, why: &str) {
        e.state = EntryState::Failed;
        e.note = Some(self.in_words(why));
        e.request = None;
        e.held = false;
        e.told = false;
        e.updated_ms = now_ms();
        self.session_event(
            "resume.failed",
            k,
            json!({"why": why, "tries": e.tries + 1}),
        );
    }

    /// A reason as the person reads it; Claude Code's own (a refusal) stays as it is.
    fn in_words(&self, why: &str) -> String {
        match why {
            "no answer" => tr(&self.lang(), "no_answer"),
            "not restarted" => tr(&self.lang(), "not_restarted"),
            "api error" => tr(&self.lang(), "api_error"),
            other => other.to_string(),
        }
    }

    /// Tell the person, once each: the sessions ready to be sent, those a dialog holds, those
    /// given up.
    fn tell_person(&mut self, now: i64) {
        let (mut ready, mut stuck) = (false, vec![]);
        for e in self.resume.values_mut().filter(|e| !e.closed && !e.told) {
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
            self.notify("Claude Bascule", &body, true);
            if !app_running(&self.paths) {
                launch_app(&self.paths);
            }
        }
        if !stuck.is_empty() {
            let title = tr(&lang, "resume_stuck").replace("{n}", &stuck.len().to_string());
            stuck.truncate(3);
            self.notify(&title, &stuck.join("\n"), true);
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
