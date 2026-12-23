//! What the service shows: the state the app, the popup and `bascule state` read.

use super::Daemon;
use crate::engine;
use crate::observe::now_ms;
use crate::vault;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Instant;

impl Daemon {
    pub(super) fn publish(&self) {
        let active = self.active();
        // Where each owed renewal stands (`renew_drive`): running, or why it waits, and its last
        // failure.
        let renewals: HashMap<String, Value> = {
            let hub = self.web.lock().unwrap();
            let running = hub
                .renew_flow
                .as_ref()
                .filter(|f| crate::renew::running(f))
                .map(|f| f.account.clone());
            hub.renew_pending
                .iter()
                .map(|(n, p)| {
                    (n.clone(), json!({"running": running.as_deref() == Some(n.as_str()),
                        "hold": hub.renew_hold.get(n), "cause": p.cause, "error": p.error, "next_ms": p.next_ms}))
                })
                .collect()
        };
        let accounts: Vec<Value> = self
            .list
            .accounts
            .iter()
            .map(|a| {
                let v = self.accounts.get(&a.name);
                // In demo mode the email never leaves the daemon unmasked.
                let shown_email = if self.settings.hide_emails { crate::config::mask_email(&a.email) } else { a.email.clone() };
                let has_alias = self.settings.display_names.get(&a.name).map(|s| !s.trim().is_empty()).unwrap_or(false);
                json!({
                    "name": a.name, "email": shown_email, "label": self.settings.label_for(&a.name, &a.email), "has_alias": has_alias,
                    "place": v.map(|v| json!(v.state.place)).unwrap_or(json!("unknown")),
                    "token": v.and_then(|v| v.state.token.as_ref()).map(|t| json!({"expires_at": t.expires_at, "refresh_expires_at": t.refresh_expires_at})),
                    // Its sign-in ended (why), or must be renewed by this time (ms): the card offers
                    // a new sign-in.
                    "ended": v.and_then(|v| v.state.ended.clone()),
                    "renew_by": v.and_then(|v| vault::renew_by(&v.state, now_ms(), self.settings.refresh_days_before)),
                    // A renewal owed: Claude Bascule signs it in again by itself (`renew.rs`).
                    "renew": renewals.get(&a.name),
                    // Plan tier (e.g. default_claude_max_20x): the mini-app greys the 5 h row on Max 20x.
                    "tier": v.and_then(|v| v.state.token.as_ref()).and_then(|t| t.tier.clone()).or_else(|| self.tiers.get(&a.name).cloned()),
                    "subscription": v.and_then(|v| v.state.token.as_ref()).and_then(|t| t.subscription.clone()),
                    // A window whose reset has passed is empty, whenever it was read.
                    "usage": v.and_then(|v| v.usage.clone()).map(|mut u| { u.expire_resets(now_ms()); u }),
                    "usage_error": v.and_then(|v| v.usage_error.clone()),
                    "exhausted": self.exhausted.get(&a.name),
                    "in_rotation": engine::rotation(&self.settings, &self.list.accounts.iter().map(|x| x.name.clone()).collect::<Vec<_>>()).contains(&a.name),
                })
            })
            .collect();
        let models: HashMap<String, String> = self
            .models
            .iter()
            .map(|(k, (_, m))| (k.clone(), m.clone()))
            .collect();
        let sessions: Vec<Value> = self
            .sessions
            .values()
            .map(|s| {
                let model = models.get(&s.session).cloned();
                json!({"session": s.session, "title": s.title, "cwd": s.cwd, "status": s.status, "lastTurn": s.last_turn,
                    "dialog": s.waiting_for, "model": model, "interactive": s.interactive, "mod_version": s.mod_version})
            })
            .collect();
        let claude_mod = {
            let hub = self.mods.lock().unwrap();
            json!({"status": hub.status, "working": hub.working, "sessions": hub.sessions.len(),
                "version": env!("CARGO_PKG_VERSION"), "min_claude": crate::claude_mod::MIN_CLAUDE})
        };
        let mut v = json!({
            "at": now_ms(), "version": env!("CARGO_PKG_VERSION"), "pid": std::process::id(), "observe_only": self.observe_only,
            "language": self.lang(), "system_language": crate::config::system_language(), "default_message": self.settings.resume_text(),
            "settings": self.settings, "active": active, "last_switch": self.last_switch,
            // What only the file has (a sign-in, an account added) is news for the Log too.
            "journal": crate::journal::size(&self.paths),
            "waiting_return": self.waiting_return, "accounts": accounts, "sessions": sessions,
            "resume": self.resume.values().collect::<Vec<_>>(), "events": self.events, "claude_mod": claude_mod,
            "update": *self.updates.lock().unwrap(), "platform": std::env::consts::OS, "web": self.web_view(),
        });
        // In demo mode no address leaves the service, in whatever text it is (an error, a title);
        // the settings go as they are: the window sends them back.
        if self.settings.hide_emails {
            for (k, part) in v.as_object_mut().into_iter().flatten() {
                if k != "settings" {
                    crate::config::mask_value(part);
                }
            }
        }
        if let Ok(mut g) = self.shared.lock() {
            crate::live::put(&mut g, v.clone());
        }
        crate::live::wake();
        let _ = crate::store::atomic_write(&self.paths.snapshot_file(), &v);
    }

    /// How a re-read of every account went: the ones that could not be read and why, and the ones
    /// Anthropic refuses for now, with when they are tried again.
    pub(super) fn read_report(&self) -> Value {
        let (mut failed, mut held) = (vec![], vec![]);
        for a in &self.list.accounts {
            let until = self
                .backoff
                .get(&a.name)
                .map(|t| t.saturating_duration_since(Instant::now()).as_millis() as i64)
                .filter(|ms| *ms > 0);
            let error = self
                .accounts
                .get(&a.name)
                .and_then(|v| v.usage_error.clone())
                .filter(|e| e != "signed out");
            if let Some(ms) = until {
                held.push(json!({"account": a.name, "until_ms": now_ms() + ms}));
            } else if let Some(e) = error {
                failed.push(json!({"account": a.name, "error": e}));
            }
        }
        json!({"ok": true, "failed": failed, "held": held})
    }
}
