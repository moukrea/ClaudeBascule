//! The sessions the Claude Code mod registered, and the resume of the ones a limit stopped.

use super::strings::tr;
use super::{app_running, launch_app, Daemon, Entry, EntryState, UPDATE_HOLD_MS};
use crate::alive;
use crate::claude_mod::Session;
use crate::observe::{log, now_ms};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// When the account a session stopped on comes back with no switch, Claude Code continues the
/// session by itself after the reset (its own automatic continue, after a random delay: 92 s in a
/// test with Claude Code 2.1.337), and a mod's prompt does not cancel it. Claude Bascule waits this
/// long for that turn before sending its own message, so the session is not continued twice.
/// After a switch Claude Code drops its own continue (the login changed): no wait then.
pub(super) const OWN_CONTINUE_WAIT_S: i64 = 300;

impl Daemon {
    // ---- sessions ---------------------------------------------------------------------------

    pub(super) fn add_entry(&mut self, s: &Session, ready_at: i64) {
        let now = now_ms();
        let blocked_at = s.last_turn.ended_at_ms.unwrap_or(now);
        let active = self.active();
        let waiting = active
            .clone()
            .map(|a| {
                self.exhausted
                    .get(&a)
                    .map(|e| e.until_ms > now)
                    .unwrap_or(false)
            })
            .unwrap_or(false);
        let entry = self.resume.entry(s.session.clone()).or_insert(Entry {
            session: s.session.clone(),
            title: s.title.clone(),
            cwd: s.cwd.clone(),
            blocked_at_ms: blocked_at,
            limit_kind: s.last_turn.limit_kind.clone(),
            state: EntryState::Pending,
            text: None,
            ready_at_ms: ready_at,
            updated_ms: now,
            note: None,
            sends: 0,
            request: None,
            account: active.clone(),
        });
        if matches!(entry.state, EntryState::Resumed | EntryState::Failed) {
            entry.state = EntryState::Pending;
            entry.note = None;
            entry.account = active;
        }
        entry.blocked_at_ms = blocked_at;
        entry.ready_at_ms = entry.ready_at_ms.max(ready_at);
        if waiting {
            entry.state = EntryState::Waiting;
        }
        entry.updated_ms = now;
    }

    /// The sessions the mod registered: take the hub's, log what changed, apply the mod's
    /// answers to resume requests.
    pub(super) fn mod_tick(&mut self) {
        let now = now_ms();
        let (all, answers) = {
            let mut hub = self.mods.lock().unwrap();
            hub.expire(now);
            (hub.sessions.clone(), std::mem::take(&mut hub.answers))
        };
        for s in all.values() {
            let d = format!(
                "{}|{}|{:?}|{:?}",
                s.status, s.title, s.waiting_for, s.last_turn
            );
            if self.seen.get(&s.session) != Some(&d) {
                log(
                    &self.paths,
                    "session",
                    json!({"session": s.session, "title": s.title, "status": s.status, "lastTurn": s.last_turn, "interactive": s.interactive}),
                );
                self.seen.insert(s.session.clone(), d);
            }
        }
        self.seen.retain(|k, _| all.contains_key(k));
        self.handled_limits.retain(|k, _| all.contains_key(k));
        self.resume.retain(|k, _| all.contains_key(k));
        self.sessions = all;
        let read = self.models_read.map(|t| t.elapsed());
        if read.is_none_or(|t| t >= Duration::from_secs(10)) {
            self.models_read = Some(Instant::now());
            let convs: Vec<String> = self.sessions.keys().cloned().collect();
            for c in &convs {
                self.session_model(c);
            }
            self.models.retain(|k, _| convs.contains(k));
            self.transcripts.retain(|k, _| convs.contains(k));
        }
        for a in answers {
            self.resume_answer(&a);
        }
    }

    /// The mod's answer to a resume request: `sent`, `busy` (the session went on by itself),
    /// `needs_you` (a prompt waits on the person), `refused` (Claude Code's reason) or `duplicate`.
    fn resume_answer(&mut self, a: &Value) {
        let session = a["session"].as_str().unwrap_or_default().to_string();
        let now = now_ms();
        let note = a["note"].as_str().map(str::to_string);
        let lang = self.lang();
        let Some(e) = self.resume.get_mut(&session) else {
            return;
        };
        if e.request.is_none() || a["id"].as_str() != e.request.as_deref() {
            return;
        }
        match a["outcome"].as_str().unwrap_or_default() {
            // Submitted, possibly after a dialog held it (`needs_you` before): the next turn
            // confirms it within `confirm_seconds`.
            "sent" => {
                if e.state == EntryState::NeedsYou {
                    e.state = EntryState::Sent;
                    e.note = None;
                }
                e.updated_ms = now;
            }
            "busy" => {
                e.state = EntryState::Resumed;
                e.updated_ms = now;
            }
            // The mod holds the request while a dialog is open and sends it once the session is
            // idle again (`limit_menu`: Claude Code's usage-limit menu).
            "needs_you" => {
                let note = match note.as_deref() {
                    Some("limit_menu") => Some(tr(&lang, "limit_menu_open")),
                    _ => note,
                };
                e.state = EntryState::NeedsYou;
                e.note = note.clone();
                e.updated_ms = now;
                self.event(
                    "resume.needs_you",
                    json!({"session": session, "dialog": note}),
                );
            }
            "refused" => {
                e.state = EntryState::Failed;
                e.note = note.clone();
                e.updated_ms = now;
                self.event("resume.failed", json!({"session": session, "error": note}));
            }
            _ => {}
        }
    }

    // ---- resume -----------------------------------------------------------------------------

    pub(super) fn process_resume(&mut self) {
        let now = now_ms();
        let active_exhausted = self
            .active()
            .and_then(|a| self.exhausted.get(&a).map(|e| e.until_ms > now))
            .unwrap_or(false);
        let keys: Vec<String> = self.resume.keys().cloned().collect();
        for k in keys {
            let s = self.sessions.get(&k).cloned();
            let Some(mut e) = self.resume.get(&k).cloned() else {
                continue;
            };
            if let Some(s) = &s {
                // A turn started after the one the limit stopped (by itself, or on our message).
                let restarted = s.busy_at_ms.unwrap_or(0) > e.blocked_at_ms;
                if restarted && e.state != EntryState::Resumed {
                    e.state = EntryState::Resumed;
                    e.updated_ms = now;
                    self.event("resume.resumed", json!({"session": k}));
                }
            }
            match e.state {
                EntryState::Resumed if now - e.updated_ms > 60_000 => {
                    self.resume.remove(&k);
                    continue;
                }
                EntryState::Waiting if !active_exhausted && self.waiting_return.is_none() => {
                    e.state = EntryState::Pending;
                    let mut wait = self.settings.spontaneous_restart_seconds as i64;
                    // The same account is back: Claude Code continues the session by itself.
                    if e.account.is_some() && e.account == self.active() {
                        wait = wait.max(OWN_CONTINUE_WAIT_S);
                    }
                    e.ready_at_ms = now + wait * 1000;
                }
                EntryState::Pending if now >= e.ready_at_ms && !active_exhausted => {
                    e.state = if self.settings.auto_send && !self.observe_only {
                        EntryState::Sending
                    } else {
                        EntryState::Ready
                    };
                    e.updated_ms = now;
                }
                EntryState::Sending => {
                    self.resume.insert(k.clone(), e.clone());
                    e = self.send_one(&k, e);
                }
                EntryState::Sent
                    if now - e.updated_ms > self.settings.confirm_seconds as i64 * 1000 =>
                {
                    e.state = EntryState::Failed;
                    e.note = Some(tr(&self.lang(), "not_restarted"));
                    self.event("resume.failed", json!({"session": k, "why": "no restart"}));
                }
                _ => {}
            }
            self.resume.insert(k, e);
        }
        let ready = self
            .resume
            .values()
            .filter(|e| e.state == EntryState::Ready)
            .count();
        if ready > self.notified_ready {
            let lang = self.lang();
            let body = if ready == 1 {
                tr(&lang, "resume_one")
            } else {
                tr(&lang, "resume_other").replace("{n}", &ready.to_string())
            };
            self.notify_you("Claude Bascule", &body, true);
            if !app_running(&self.paths) {
                let paths = self.paths.clone();
                let _ = alive::spawn("window", move || {
                    launch_app(&paths);
                });
            }
        }
        self.notified_ready = ready;
    }

    /// Ask the session's mod to submit the resume message. The mod sends it only while the
    /// session is idle, once per request, and answers (`resume_answer`); the turn it starts
    /// confirms it (`Sent`, then `Resumed`).
    fn send_one(&mut self, k: &str, mut e: Entry) -> Entry {
        let now = now_ms();
        e.updated_ms = now;
        let text = e
            .text
            .clone()
            .unwrap_or_else(|| self.settings.resume_text());
        let Some(s) = self.sessions.get(k) else {
            e.state = EntryState::Failed;
            e.note = Some(tr(&self.lang(), "not_connected"));
            self.event(
                "resume.failed",
                json!({"session": k, "why": "not connected"}),
            );
            return e;
        };
        if s.busy_at_ms.unwrap_or(0) > e.blocked_at_ms {
            e.state = EntryState::Resumed;
            return e;
        }
        e.sends += 1;
        let id = format!("{}.{}", e.blocked_at_ms, e.sends);
        {
            let mut hub = self.mods.lock().unwrap();
            let q = hub.queue.entry(k.to_string()).or_default();
            q.retain(|c| c["type"] != "resume");
            q.push_back(json!({"type": "resume", "id": id, "text": text}));
        }
        e.request = Some(id);
        e.state = EntryState::Sent;
        e.note = None;
        self.event("resume.sent", json!({"session": k, "text": text}));
        e
    }

    /// Remove a session from the list to resume; a request the mod may still hold (behind a
    /// dialog) is withdrawn from it.
    pub(super) fn withdraw_resume(&mut self, s: &str) -> Option<Entry> {
        let e = self.resume.remove(s)?;
        if let Some(id) = e.request.clone().filter(|_| e.state != EntryState::Resumed) {
            let mut hub = self.mods.lock().unwrap();
            let q = hub.queue.entry(s.to_string()).or_default();
            q.retain(|c| c["type"] != "resume");
            q.push_back(json!({"type": "cancel", "id": id}));
        }
        Some(e)
    }

    /// Before an automatic update: the sessions that waited longer than `UPDATE_HOLD_MS` on the
    /// person or on an account are withdrawn from the list to resume, as « Dismiss » does, and
    /// the journal says so (the update would end the list anyway).
    pub(super) fn withdraw_stale_resumes(&mut self, to: &str) {
        let now = now_ms();
        let stale: Vec<String> = self
            .resume
            .iter()
            .filter(|(_, e)| {
                matches!(
                    e.state,
                    EntryState::Waiting | EntryState::Ready | EntryState::NeedsYou
                ) && now - e.updated_ms >= UPDATE_HOLD_MS
            })
            .map(|(k, _)| k.clone())
            .collect();
        for k in stale {
            if let Some(e) = self.withdraw_resume(&k) {
                self.event(
                    "resume.withdrawn",
                    json!({"session": k, "title": e.title, "why": "update", "to": to}),
                );
            }
        }
    }
}
