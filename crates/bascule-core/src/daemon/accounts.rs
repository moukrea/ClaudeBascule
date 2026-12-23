//! The accounts: the switch itself, the models their sessions use, and Claude Code's leave for a
//! session to change account. `reads.rs` reads their quotas, `rules.rs` chooses among them.

use super::notices::Why;
use super::strings::tr;
use super::Daemon;
use crate::claude_locks::Busy;
use crate::credman::Credman;
use crate::engine::Trust;
use crate::observe::AccountView;
use crate::usage::Usage;
use crate::vault;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

impl Daemon {
    // ---- accounts -------------------------------------------------------------------------

    pub(super) fn usage_of(&self, name: &str) -> Option<&Usage> {
        self.accounts.get(name).and_then(|v| v.usage.as_ref())
    }

    /// The model a conversation last answered with, read from the end of its transcript
    /// (`<claude dir>/projects/*/<conversation>.jsonl`, assistant entries carry `message.model`).
    pub(super) fn session_model(&mut self, conversation: &str) -> Option<String> {
        let known = self.transcripts.get(conversation).filter(|p| p.is_file());
        let file = match known {
            Some(p) => p.clone(),
            None => {
                let p = transcript(&self.paths.main.dir, conversation)?;
                self.transcripts.insert(conversation.to_string(), p.clone());
                p
            }
        };
        let mtime = std::fs::metadata(&file).and_then(|m| m.modified()).ok()?;
        if let Some((t, m)) = self.models.get(conversation) {
            if *t == mtime {
                return Some(m.clone());
            }
        }
        let model = model_in(&file)?;
        self.models
            .insert(conversation.to_string(), (mtime, model.clone()));
        Some(model)
    }

    /// Claude Code for Windows may move its sign-in where Claude Bascule cannot change it: said once, not
    /// again after each restart, and nothing is switched until it is over.
    pub(super) fn look_at_credman(&mut self, how: Option<Credman>) {
        if self.credman == how {
            return;
        }
        let was = std::mem::replace(&mut self.credman, how);
        self.event("credential_manager", json!({"in_use": how}));
        if let (Some(how), None) = (how, was) {
            let lang = self.lang();
            let mut body = tr(&lang, "credman_body");
            if how == Credman::Person {
                body = format!("{body} {}", tr(&lang, "credman_chosen"));
            }
            self.notify_you(&tr(&lang, "credman_title"), &body, true);
        }
    }

    #[cfg(test)]
    pub(super) fn do_switch(&mut self, to: &str, _: &str, manual: bool) -> anyhow::Result<Value> {
        let why = if manual { Why::Manual } else { Why::Return };
        self.take(to, &why, manual, Trust::Fresh)
    }

    /// Move Claude Code to `to`, and what follows; an error leaves everything as it was. `trust`: how
    /// good the numbers were it was chosen on.
    pub(super) fn take(
        &mut self,
        to: &str,
        why: &Why,
        manual: bool,
        trust: Trust,
    ) -> anyhow::Result<Value> {
        let from = self.active();
        let both: Vec<&str> = from.iter().map(String::as_str).chain([to]).collect();
        self.wait_for_renewals(&both);
        // Before the sign-in changes: no session is held by "belongs to another account". Where that
        // cannot be written (a link), every open one would be: nothing is touched. At a limit, or once
        // the sign-in ended, they are stopped already: a question in each is better than an account
        // that answers nobody.
        let stopped = !manual && !matches!(why, Why::Over(_));
        let mut asks = None;
        let approved = self.approve_moves(true).or_else(|e| {
            // Held just now; or empty, or cut short: the next session that saves anything writes it
            // whole again.
            let soon = crate::claude_locks::busy(&e) || crate::store::unreadable(&e);
            if soon && !(stopped && self.switch_held_for() > Duration::from_secs(10)) {
                return Err(Busy::of(self.paths.main.conf_lock()).into());
            }
            if stopped {
                asks = Some(format!("{e:#}"));
                return Ok(());
            }
            Err(e.context("open sessions would stop on \"This session belongs to another account\": nothing was changed"))
        });
        if approved.is_ok() {
            // No page goes to the next account in place of this one.
            self.pages_stop();
        }
        let numbers = match trust {
            Trust::Fresh => "read",
            Trust::Old => "old",
            Trust::Unknown => "none",
        };
        let reason = why.to_string();
        let patience = self.switch_patience();
        match approved.and_then(|()| vault::switch_within(&self.paths, &self.list, to, patience)) {
            Ok(report) => {
                // Those of an older switch are about an account Claude Code has left.
                self.rechecks.clear();
                self.rechecks
                    .push((Instant::now() + Duration::from_secs(3), to.to_string()));
                self.rechecks
                    .push((Instant::now() + Duration::from_secs(10), to.to_string()));
                let mut said = json!({"from": from, "to": to, "reason": reason, "manual": manual,
                    "numbers": numbers});
                if let Some(e) = &report.name_error {
                    said["name_error"] = json!(e);
                }
                if let Some(e) = &asks {
                    said["approvals_error"] = json!(e);
                }
                self.event("switch", said);
                self.after_switch(from.clone(), to, why, manual);
                // Asked for in the window, the popup or a terminal: it is said there.
                if !manual {
                    self.tell_switch(from.as_deref(), to, why, trust, asks.is_some());
                }
                let report = serde_json::to_value(report)?;
                let asked = self.switching_to().is_none_or(|n| n == to);
                self.end_held_switch(if asked {
                    Ok(report.clone())
                } else {
                    Err("another switch was made".into())
                });
                Ok(report)
            }
            // Nothing changed: it goes on as soon as Claude Code has finished.
            Err(e) if crate::claude_locks::busy(&e) => {
                self.hold_switch(to, why, manual, &format!("{e:#}"));
                Err(e)
            }
            Err(e) => {
                let error = format!("{e:#}");
                let disk = e.chain().any(|c| c.is::<std::io::Error>()) && self.cannot_save();
                // Before a limit, and nobody could be taken: tried again at each look, said once.
                let nobody = !disk && !manual && !stopped && self.moves_error.is_some();
                if !nobody || self.tell_no_switch(&error) {
                    self.event(
                        "switch.failed",
                        json!({"to": to, "reason": reason, "error": error}),
                    );
                }
                // It may have turned out that this account cannot be read just now: it is out until it
                // can. Else it is left out for a while.
                self.restate();
                let unread = |v: &AccountView| v.state.error.is_some();
                if !manual && !nobody && !disk && !self.accounts.get(to).is_some_and(unread) {
                    self.leave_out_for_now(to, &error);
                }
                Err(e)
            }
        }
    }

    /// Keep Claude Code's "Continue, and don't ask again" answer written for every pair of the
    /// listed accounts (`vault::approve_moves`): at once when `now`, else once a minute, since a
    /// session that rewrites `.claude.json` from an older copy, a new account or a new sign-in
    /// can each leave one missing.
    pub(super) fn approve_moves(&mut self, now: bool) -> anyhow::Result<()> {
        if !self.settings.continue_sessions || self.observe_only {
            return Ok(());
        }
        if !now
            && self
                .moves_at
                .is_some_and(|t| t.elapsed() < Duration::from_secs(60))
        {
            return Ok(());
        }
        self.moves_at = Some(Instant::now());
        let done = vault::approve_moves(&self.paths, &self.list);
        match &done {
            Ok(added) => {
                self.moves_error = None;
                if *added > 0 {
                    self.event("moves.approved", json!({"added": added}));
                }
            }
            // At the next look.
            Err(e) if crate::claude_locks::busy(e) => {}
            Err(e) => {
                let e = format!("{e:#}");
                if self.moves_error.as_deref() != Some(e.as_str()) {
                    self.event("error", json!({"where": "approve_moves", "error": e}));
                    self.moves_error = Some(e);
                }
            }
        }
        done.map(drop)
    }
}

/// The transcript of a conversation, in the folder of whatever project it was started in.
fn transcript(claude: &Path, conversation: &str) -> Option<PathBuf> {
    let named = !conversation.is_empty()
        && conversation
            .chars()
            .all(|c| c.is_ascii_hexdigit() || c == '-');
    if !named {
        return None;
    }
    std::fs::read_dir(claude.join("projects"))
        .ok()?
        .flatten()
        .map(|d| d.path().join(format!("{conversation}.jsonl")))
        .find(|p| p.is_file())
}

/// The model of the last answer in a transcript, from its end.
pub(super) fn model_in(file: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(file).ok()?;
    let len = f.metadata().ok()?.len();
    let from = len.saturating_sub(512 * 1024);
    f.seek(SeekFrom::Start(from)).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    text.lines()
        .rev()
        .filter(|l| l.contains("\"assistant\""))
        .find_map(|l| {
            let v: Value = serde_json::from_str(l).ok()?;
            let m = v.pointer("/message/model")?.as_str()?;
            (v.get("type").and_then(Value::as_str) == Some("assistant") && m.starts_with("claude"))
                .then(|| m.to_string())
        })
}
