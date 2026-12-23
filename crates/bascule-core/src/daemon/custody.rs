//! The sign-ins kept in their places: what the service puts right at its start and looks at now and
//! then (`vault::heal`), and a switch that waits for what Claude Code has under way.

use super::notices::Why;
use super::{Cmd, Daemon, Reply};
use crate::engine::Trust;
use crate::vault;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// A switch Claude Code holds up: it renews the token there, or saves its credentials.
pub(super) struct HeldSwitch {
    to: String,
    why: Why,
    manual: bool,
    /// What the user chose for it, and all who wait for its end.
    pub(super) follow: Option<(bool, bool)>,
    pub(super) replies: Vec<Reply>,
    /// The account in use when it was asked for.
    from: Option<String>,
    since: Instant,
}

/// How long a switch is tried again: a renewal somebody killed is given up by Claude Code's own rule
/// after a minute.
const HELD_FOR: Duration = Duration::from_secs(100);
/// How often every folder is looked at. On macOS each look runs a program (`security`).
const LOOK_EVERY: Duration = Duration::from_secs(if cfg!(target_os = "macos") { 600 } else { 60 });
/// How long `.claude.json` may name another account than the one in place before it is put right: a
/// `/login` writes the name first, and the tokens a moment later.
const MISNAMED_FOR: Duration = Duration::from_secs(5);

impl Daemon {
    /// How long a switch waits for Claude Code before the service goes on with the rest: it is tried
    /// again at each turn.
    pub(super) fn switch_patience(&self) -> Duration {
        Duration::from_secs(if self.held_switch.is_some() { 1 } else { 3 })
    }

    /// Claude Code holds the switch up: nothing changed, it goes on at the next turns.
    pub(super) fn hold_switch(&mut self, to: &str, why: &Why, manual: bool, error: &str) {
        if self.switching_to() == Some(to) {
            return;
        }
        self.end_held_switch(Err("another switch was asked for".into()));
        self.event(
            "switch.waits",
            json!({"to": to, "reason": why.to_string(), "error": error}),
        );
        self.held_switch = Some(HeldSwitch {
            to: to.to_string(),
            why: why.clone(),
            manual,
            follow: None,
            replies: vec![],
            from: self.active(),
            since: Instant::now(),
        });
    }

    /// Since how long a switch waits.
    pub(super) fn switch_held_for(&self) -> Duration {
        let held = self.held_switch.as_ref();
        held.map_or(Duration::ZERO, |h| h.since.elapsed())
    }

    /// The account of the switch that waits.
    pub(super) fn switching_to(&self) -> Option<&str> {
        self.held_switch.as_ref().map(|h| h.to.as_str())
    }

    /// It is over, one way or the other: all who asked for it hear it.
    pub(super) fn end_held_switch(&mut self, answer: Result<Value, String>) {
        let replies = self.held_switch.take().map_or(vec![], |h| h.replies);
        if !replies.is_empty() {
            // Who asked looks at the state as soon as it has the answer.
            self.publish();
        }
        for reply in replies {
            let _ = reply.send(answer.clone());
        }
    }

    /// The switch that waits, tried again.
    pub(super) fn held_switch_tick(&mut self) {
        let Some(h) = &self.held_switch else { return };
        if self.active() != h.from {
            self.end_held_switch(Err("Claude Code changed account meanwhile".into()));
            return;
        }
        let (to, why, manual) = (h.to.clone(), h.why.clone(), h.manual);
        let late = h.since.elapsed() > HELD_FOR;
        self.follow_override = h.follow;
        let r = self.take(&to, &why, manual, Trust::Fresh);
        self.follow_override = None;
        let Err(e) = r else { return };
        let held = crate::claude_locks::busy(&e);
        if held && !late {
            return;
        }
        let e = format!("{e:#}");
        if held {
            self.event(
                "switch.failed",
                json!({"to": to, "reason": why.to_string(), "error": e}),
            );
            if !manual {
                self.leave_out_for_now(&to, &e);
            }
        }
        self.end_held_switch(Err(e));
    }

    /// Put each sign-in in its place: at the start (what a service that was killed left), once a
    /// minute, and when `.claude.json` goes on naming another account than the one in place.
    pub(super) fn custody_tick(&mut self) {
        let now = Instant::now();
        if self.custody_at.is_some_and(|t| now < t) {
            // A session may have written an older name since.
            if !vault::misnamed(&self.paths, &self.list) {
                self.misnamed_at = None;
                return;
            }
            let since = *self.misnamed_at.get_or_insert(now);
            if now - since < MISNAMED_FOR || self.custody_error.is_some() {
                return;
            }
        }
        self.misnamed_at = None;
        self.custody_clean = self.custody_clean || vault::clean(&self.paths);
        let (mut healed, error) = match vault::heal(&self.paths, &self.list) {
            Ok(mut healed) => {
                let misnamed = healed.misnamed.take();
                (healed, misnamed)
            }
            // Held by Claude Code: in a moment.
            Err(e) if crate::claude_locks::busy(&e) => {
                self.custody_at = Some(now + Duration::from_secs(2));
                return;
            }
            Err(e) => (Default::default(), Some(format!("{e:#}"))),
        };
        // What is in the way is said once, and holds nothing of what comes next.
        if error != self.custody_error {
            if let Some(e) = &error {
                self.event("error", json!({"where": "custody", "error": e}));
            }
            self.custody_error = error;
        }
        let next = match &self.custody_error {
            _ if !self.custody_clean => Duration::from_secs(5),
            Some(_) => Duration::from_secs(60),
            None => LOOK_EVERY,
        };
        self.custody_at = Some(now + next);
        if !healed.is_empty() {
            if let Some(to) = healed.renamed.take() {
                self.event("switch.account_rewritten", json!({"to": to}));
            }
            if !healed.is_empty() {
                self.event("heal", json!(healed));
            }
            self.handle(Cmd::Restate);
        }
        self.adopt_waiting();
    }

    /// A new sign-in of the active account that waits in its vault entry (`bascule login`, or a move
    /// that could not be made then) goes in Claude Code's place.
    fn adopt_waiting(&mut self) {
        // Not while it is being made.
        if self.web.lock().unwrap().signing.busy().is_some() || self.login.lock().unwrap().is_some()
        {
            return;
        }
        if let Some(name) = vault::waiting(&self.paths, &self.list) {
            // One that could not be checked is tried again in its own time.
            if !self.on_its_way(&name) {
                self.take_in(&name, super::signin::Then::Nothing, None);
            }
        }
    }
}
