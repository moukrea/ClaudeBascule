//! Usage limits: what the Claude Code mod and other programs report, and what follows.

use super::strings::{hhmm, tr};
use super::{Daemon, EntryState};
use crate::claude_mod::{LastTurn, Session};
use crate::engine;
use crate::observe::now_ms;
use crate::usage::Usage;
use serde_json::{json, Value};

/// Numbers read this long before a refusal still say that the account is out.
const FRESH_MS: i64 = 60_000;
/// An account whose numbers cannot be had after a refusal is left for this long.
const UNREAD_MARK_MS: i64 = 10 * 60_000;
/// A limit met this soon after a switch can be the previous account's.
const LEFT_MS: i64 = 120_000;

/// What an account's own numbers say.
enum Out {
    /// These windows are full, until the last one resets.
    Until(Vec<String>, i64),
    No,
    Unknown,
}

/// What was refused, as far as it is known: the model of the session's last answer, and Claude Code's
/// words, which name the model when the person took another since (« You've hit your Fable limit »).
#[derive(Default)]
struct Refused {
    model: Option<String>,
    words: Option<String>,
}

/// The full windows that stop a session: the five hours, the week, else the model's that the refusal
/// names, else its own model's (any model's when it is not known).
fn walls(u: &Usage, what: &Refused) -> Out {
    let full = engine::at_wall(u);
    let (global, models): (Vec<_>, Vec<_>) = full
        .into_iter()
        .partition(|(w, _)| engine::GLOBAL_WINDOWS.contains(&w.as_str()));
    let of = |name: &Option<String>| -> Vec<_> {
        let used = name.as_slice();
        let its = models
            .iter()
            .filter(|(w, _)| engine::window_in_use(w, used));
        its.cloned().collect()
    };
    let named = of(&what.words);
    let full = if !global.is_empty() {
        global
    } else if !named.is_empty() {
        named
    } else if what.model.is_some() {
        of(&what.model)
    } else {
        models
    };
    if full.is_empty() {
        return Out::No;
    }
    let until = full.iter().filter_map(|(_, reset)| *reset).max();
    let until = until.unwrap_or(now_ms() + 5 * 3_600_000);
    Out::Until(full.into_iter().map(|(w, _)| w).collect(), until)
}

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
            let unknown = Session {
                session: session.to_string(),
                last_turn: by,
                ..Default::default()
            };
            return self.on_limit(&unknown, agent);
        };
        if agent {
            // A subagent met it: the main loop works on, or stops by itself. Claude Code opens its
            // menu for it too.
            let its = Session {
                interactive: false,
                last_turn: by,
                ..s.clone()
            };
            let mut r = self.on_limit(&its, true);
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

    /// A limit reported by another program (`Cmd::LimitReport`, docs/internals.md), handled as a
    /// session's. A report about a request sent before the last switch changes nothing: it was the
    /// previous account's.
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
        let reason = format!(
            "limit ({source}): {}",
            claim.as_deref().unwrap_or("unknown")
        );
        let what = Refused::default();
        Ok(self.refused(&active, claim.as_deref(), now, &what, &reason))
    }

    /// A usage limit refused a request of the account in use, and its own numbers decide. A
    /// session's word marks nobody: a refusal can pass (« not your usage limit »), be the previous
    /// account's, or be told late. An account that is not out is left as it is.
    fn refused(
        &mut self,
        active: &str,
        claim: Option<&str>,
        at_ms: i64,
        what: &Refused,
        reason: &str,
    ) -> Value {
        let (windows, until) = match self.is_out(active, at_ms, what) {
            Out::Until(windows, until) => (windows, until),
            Out::No => return json!({"switched": false, "reason": "room", "active": active}),
            Out::Unknown => (
                engine::windows_of_claim(claim, None),
                now_ms() + UNREAD_MARK_MS,
            ),
        };
        self.limit_hit(active, windows, until, reason)
    }

    /// Whether the account is out, as it says itself: by the numbers read since that moment, or a
    /// minute before when they show it already, else by new ones.
    fn is_out(&mut self, account: &str, since_ms: i64, what: &Refused) -> Out {
        let known = self.usage_of(account).cloned();
        if let Some(u) = known.filter(|u| u.fetched_at > since_ms - FRESH_MS) {
            match walls(&u, what) {
                Out::No if u.fetched_at < since_ms => {}
                says => return says,
            }
        }
        let now = now_ms();
        // Anthropic asked to wait before it is read again.
        if self
            .backoff
            .get(account)
            .is_some_and(|t| std::time::Instant::now() < *t)
        {
            return Out::Unknown;
        }
        self.read_account(account);
        match self.usage_of(account).filter(|u| u.fetched_at >= now) {
            Some(u) => walls(u, what),
            None => Out::Unknown,
        }
    }

    /// The active account is out on `windows` until `until`: it is marked exhausted,
    /// and Claude Bascule switches as the settings say (`switch_on_limit`). The answer is
    /// `limit.report`'s (docs/internals.md).
    fn limit_hit(&mut self, active: &str, windows: Vec<String>, until: i64, reason: &str) -> Value {
        self.mark_exhausted(active, windows.clone(), until);
        self.switch_error = None;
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
        // Claude Code holds the switch up for a moment: it goes on by itself (`held_switch_tick`).
        if let Some(to) = self.switching_to() {
            return json!({"switched": false, "reason": "switching", "active": active, "to": to});
        }
        // An account has room, and Claude Code could not be moved to it: its own menu shows.
        if let Some(e) = &self.switch_error {
            return json!({"switched": false, "reason": "failed", "active": active, "error": e});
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
        let to = if answer["switched"] == true || answer["reason"] == "switching" {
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
        if answer["reason"] == "room" {
            return Some(tr(&lang, "limit_with_room"));
        }
        None
    }

    /// What the mod answers Claude Code's usage-limit menu with.
    fn menu_text(&self, message: &str) -> String {
        format!("{message} {}", tr(&self.lang(), "limit_menu_hint"))
    }

    /// Whether this limit is the one of the account Claude Code has left: met before the switch, or
    /// just after it with the window and the reset that account has. A session goes on for a moment
    /// with the sign-in it had, and a report can wait its turn behind others.
    fn is_the_one_left(&self, by: &LastTurn) -> bool {
        let Some(ls) = &self.last_switch else {
            return false;
        };
        let at = by.ended_at_ms.unwrap_or(i64::MAX);
        let same = || {
            let window = self
                .usage_of(ls.from.as_deref()?)?
                .window(by.limit_kind.as_deref()?)?;
            let its = window.resets_at.as_deref().and_then(engine::parse_ms)?;
            Some((its - by.resets_at_ms?).abs() < 60_000)
        };
        at <= ls.at_ms || (at <= ls.at_ms + LEFT_MS && same() == Some(true))
    }

    /// A usage limit stopped a session's turn, or a request of its `agent` (the mod's report). A
    /// terminal session joins the resume list. Unless the limit is the previous account's, the
    /// active one is handled as `limit.report` does; the answer is `limit.report`'s, with the
    /// message the mod shows in the session.
    pub(super) fn on_limit(&mut self, s: &Session, agent: bool) -> Value {
        let now = now_ms();
        let by = &s.last_turn;
        let active = self.active();
        let mut of_left = self.is_the_one_left(by);
        let left = self.last_switch.as_ref().and_then(|ls| ls.from.clone());
        let stopped_on = if of_left { left } else { active.clone() };
        if !s.interactive || self.list_stop(s, stopped_on) {
            let data = json!({"lastTurn": by, "agent": agent});
            self.session_event("session.limit", &s.session, data);
        }
        // On disk before the reads and the switch, which can take long: a mod up to 0.18.1 does not
        // tell its stop again to a service that starts in the place of this one.
        self.save_resume();
        let Some(active) = active else {
            return json!({"switched": false, "reason": "no_account"});
        };
        let at = by.ended_at_ms.unwrap_or(now);
        let what = Refused {
            model: self.session_model(s.conversation()),
            words: by.message.clone(),
        };
        // Met since the switch, on an account whose window resets at the same minute as the last one's:
        // the account in use says whether it is out itself.
        if of_left && self.last_switch.as_ref().is_some_and(|ls| at > ls.at_ms) {
            if let (Out::Until(full, _), Some(kind)) =
                (self.is_out(&active, at, &what), &by.limit_kind)
            {
                of_left = !full.contains(kind);
            }
            let e = self.resume.get_mut(s.conversation());
            if let Some(e) = e.filter(|_| !of_left) {
                e.account = Some(active.clone());
            }
        }
        let mut answer = if of_left {
            json!({"switched": false, "reason": "already_switched", "active": active})
        } else if by.resets_at_ms.is_some_and(|t| t <= now) {
            // Told late (the service was away): that window has reset since. Claude Code may be
            // about to continue the session by itself.
            let e = self.resume.get_mut(s.conversation());
            if let Some(e) = e.filter(|e| e.state == EntryState::Pending) {
                e.state = EntryState::Waiting;
            }
            json!({"switched": false, "reason": "reset", "active": active})
        } else {
            let kind = by.limit_kind.as_deref();
            let reason = format!("limit: {}", kind.unwrap_or("unknown"));
            self.refused(&active, kind, at, &what, &reason)
        };
        // Refused with room, or once more with the previous sign-in: tried again, later each time.
        let listed = self.resume.get(s.conversation()).filter(|_| s.interactive);
        let again = match answer["reason"].as_str() {
            Some("room") => listed.is_some(),
            Some("already_switched") => listed.is_some_and(|e| e.tries > 0),
            _ => false,
        };
        if again {
            self.refused_with_room(s);
        }
        let message = self.limit_message(&answer);
        // Claude Bascule takes the session on (it switched, or resumes it when an account comes
        // back): the mod answers Claude Code's usage-limit menu with this text instead of letting
        // the menu hold the session (docs/internals.md, "The usage-limit menu").
        let takes_on =
            s.interactive && self.resume.contains_key(s.conversation()) && message.is_some();
        answer["menu"] = match (&message, takes_on) {
            (Some(m), true) => json!(self.menu_text(m)),
            _ => Value::Null,
        };
        answer["message"] = json!(message);
        answer
    }
}
