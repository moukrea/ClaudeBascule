//! Usage limits: what the Claude Code mod and other programs report, and what follows.

use super::strings::{hhmm, tr};
use super::{Daemon, EntryState};
use crate::claude_mod::{LastTurn, Session};
use crate::engine;
use crate::observe::now_ms;
use serde_json::{json, Value};

impl Daemon {
    /// The mod's report of a limit (`Cmd::ModLimit`), handled once per stop.
    pub(super) fn mod_limit(&mut self, session: &str, by: LastTurn, agent: bool) -> Value {
        let known = {
            let hub = self.mods.lock().unwrap();
            hub.sessions.get(session).cloned()
        };
        let Some(s) = known else {
            // A session the mod did not register (it started before the service): the account is
            // handled all the same; the session is once it introduced itself.
            return self.on_limit(&Session {
                session: session.to_string(),
                last_turn: by,
                ..Default::default()
            });
        };
        if agent {
            // A subagent met it: the main loop works on, or stops by itself. Claude Code opens its
            // menu for it too.
            let mut r = self.on_limit(&Session {
                interactive: false,
                last_turn: by,
                ..s.clone()
            });
            let message = r["message"].as_str().filter(|_| s.interactive);
            r["menu"] = json!(message.map(|m| self.menu_text(m)));
            return r;
        }
        // The same stop reported twice, or one a turn has ended since.
        if s.stopped_at() != by.ended_at_ms {
            return json!({"switched": false, "reason": "duplicate"});
        }
        self.sessions.insert(session.to_string(), s.clone());
        self.take_stop(&s)
    }

    /// A limit reported by another program (`Cmd::LimitReport`, docs/internals.md): the active
    /// account is marked exhausted on that window until its reset, and Claude Bascule switches as
    /// for a session's limit (setting `switch_on_limit`). A report about a request sent before the
    /// last switch changes nothing: it was the previous account's.
    pub(super) fn limit_report(
        &mut self,
        source: &str,
        claim: Option<String>,
        resets_at_ms: Option<i64>,
        request_at_ms: Option<i64>,
    ) -> anyhow::Result<Value> {
        let now = now_ms();
        let active = self
            .active()
            .ok_or_else(|| anyhow::anyhow!("no active account"))?;
        let source: String = source
            .chars()
            .filter(|c| !c.is_control())
            .take(40)
            .collect();
        let claim = claim.map(|c| {
            c.chars()
                .filter(|c| !c.is_control())
                .take(40)
                .collect::<String>()
        });
        if let (Some(ls), Some(at)) = (&self.last_switch, request_at_ms) {
            if at < ls.at_ms {
                return Ok(
                    json!({"switched": false, "reason": "already_switched", "active": active}),
                );
            }
        }
        self.event(
            "limit.reported",
            json!({"source": source, "account": active, "claim": claim, "resets_at": resets_at_ms}),
        );
        let windows: Vec<String> = match claim.as_deref() {
            Some(w @ ("five_hour" | "seven_day" | "seven_day_opus" | "seven_day_sonnet")) => {
                vec![w.to_string()]
            }
            _ => vec!["seven_day".to_string()],
        };
        let until = resets_at_ms
            .filter(|t| *t > now)
            .unwrap_or(now + 5 * 3600 * 1000);
        let reason = format!(
            "limit ({source}): {}",
            claim.as_deref().unwrap_or("unknown")
        );
        Ok(self.limit_hit(&active, windows, until, &reason))
    }

    /// The active account hit a usage limit on `windows` until `until`: it is marked exhausted,
    /// and Claude Bascule switches as the settings say (`switch_on_limit`). The answer is
    /// `limit.report`'s (docs/internals.md).
    fn limit_hit(&mut self, active: &str, windows: Vec<String>, until: i64, reason: &str) -> Value {
        self.mark_exhausted(active, windows.clone(), until);
        if !(self.can_auto() && self.settings.switch_on_limit) {
            self.publish();
            return json!({"switched": false, "reason": "auto_off", "active": active});
        }
        let switched = self.switch_away(active, &windows, &|_| 100.0, reason);
        self.publish();
        let now_active = self.active();
        if switched {
            return json!({"switched": true, "from": active, "to": now_active, "active": now_active});
        }
        let back = self
            .waiting_return
            .as_ref()
            .map(|(n, at)| json!({"account": n, "at_ms": at}));
        json!({"switched": false, "reason": "none_available", "active": active, "back": back})
    }

    /// What the mod shows in the session after a limit: where Claude Bascule went, and how the
    /// session goes on.
    fn limit_message(&self, answer: &Value) -> Option<String> {
        let lang = self.lang();
        // A straggler of the account Claude Bascule just left: the session is on the new one.
        let to = if answer["switched"] == true {
            answer["to"].as_str()
        } else if answer["reason"] == "already_switched" {
            answer["active"].as_str()
        } else {
            None
        };
        if let Some(to) = to {
            let next = if self.settings.auto_send && !self.observe_only {
                "limit_resume_auto"
            } else {
                "limit_resume_app"
            };
            return Some(format!(
                "{} {}",
                tr(&lang, "limit_switched").replace("{a}", &self.label(to)),
                tr(&lang, next)
            ));
        }
        if answer["reason"] == "none_available" {
            return Some(match self.waiting_return.as_ref() {
                Some((n, at)) => format!(
                    "{} {}",
                    tr(&lang, "all_out"),
                    tr(&lang, "back_at")
                        .replace("{a}", &self.label(n))
                        .replace("{t}", &hhmm(*at))
                ),
                None => tr(&lang, "all_out"),
            });
        }
        None
    }

    /// What the mod answers Claude Code's usage-limit menu with.
    fn menu_text(&self, message: &str) -> String {
        format!("{message} {}", tr(&self.lang(), "limit_menu_hint"))
    }

    /// A usage limit stopped a session's turn (the mod's report). A terminal session joins the
    /// resume list. Unless the turn is a straggler from before the last switch, the active
    /// account is handled as `limit.report` does; the answer is `limit.report`'s, with the
    /// message the mod shows in the session.
    pub(super) fn on_limit(&mut self, s: &Session) -> Value {
        let now = now_ms();
        let kind = s.last_turn.limit_kind.clone();
        let ended = s.last_turn.ended_at_ms.unwrap_or(now);
        let collect_ms = self.settings.collect_seconds as i64 * 1000;
        // A turn that began after the switch stopped on the new account.
        let straggler = self.last_switch.as_ref().is_some_and(|ls| {
            let began_after = s.turn_at_ms.is_some_and(|t| t > ls.at_ms);
            ended <= ls.at_ms + collect_ms && !began_after
        });
        let active = self.active();
        let left = self.last_switch.as_ref().and_then(|ls| ls.from.clone());
        let stopped_on = if straggler { left } else { active.clone() };
        if !s.interactive || self.list_stop(s, stopped_on) {
            let data = json!({"lastTurn": s.last_turn});
            self.session_event("session.limit", &s.session, data);
        }
        // On disk before the reads and the switch, which can take long: a mod up to 0.18.1 does not
        // tell its stop again to a service that starts in the place of this one.
        self.save_resume();
        let Some(active) = active else {
            return json!({"switched": false, "reason": "no_account"});
        };
        let mut answer = if straggler {
            json!({"switched": false, "reason": "already_switched", "active": active})
        } else if s.last_turn.resets_at_ms.is_some_and(|t| t <= now) {
            // Told late (the service was away): that window has reset since. Claude Code may be
            // about to continue the session by itself.
            let e = self.resume.get_mut(&s.session);
            if let Some(e) = e.filter(|e| e.state == EntryState::Pending) {
                e.state = EntryState::Waiting;
            }
            json!({"switched": false, "reason": "reset", "active": active})
        } else {
            // The session named the full window and its reset: no read needed to act on it.
            let named = matches!(kind.as_deref(), Some("five_hour" | "seven_day"))
                && s.last_turn.resets_at_ms.is_some_and(|t| t > now);
            if !named {
                self.read_account(&active);
            }
            let u = self.usage_of(&active).cloned();
            let windows = engine::windows_of_claim(kind.as_deref(), u.as_ref());
            let until = s
                .last_turn
                .resets_at_ms
                .filter(|t| *t > now)
                .or_else(|| {
                    u.as_ref().and_then(|u| {
                        windows
                            .iter()
                            .filter_map(|w| u.window(w))
                            .filter_map(|w| w.resets_at.as_deref())
                            .filter_map(engine::parse_ms)
                            .max()
                    })
                })
                .unwrap_or(now + 5 * 3600 * 1000);
            let reason = format!("limit: {}", kind.as_deref().unwrap_or("unknown"));
            self.limit_hit(&active, windows, until, &reason)
        };
        let message = self.limit_message(&answer);
        // Claude Bascule takes the session on (it switched, or resumes it when an account comes
        // back): the mod answers Claude Code's usage-limit menu with this text instead of letting
        // the menu hold the session (docs/internals.md, "The usage-limit menu").
        let takes_on = s.interactive
            && self.resume.contains_key(&s.session)
            && (answer["switched"] == true
                || answer["reason"] == "already_switched"
                || answer["reason"] == "none_available");
        answer["menu"] = match (&message, takes_on) {
            (Some(m), true) => json!(self.menu_text(m)),
            _ => Value::Null,
        };
        answer["message"] = json!(message);
        answer
    }
}
