//! What the service shows: the state the app, the popup and `bascule state` read.

use super::Daemon;
use crate::engine::{self, Cause};
use crate::observe::now_ms;
use crate::vault;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::{Duration, Instant};

impl Daemon {
    /// The sessions no account can take now: their full windows (none: Claude Code is signed out, or can do
    /// nothing with the account's plan),
    /// whether the others go on, who comes back first, and whether another account has room, which is
    /// the person's to choose with the automatic switch off. None: the account in use has room.
    fn nowhere_view(&self, active: Option<&String>) -> Value {
        let Some(s) = &self.rules.stuck else {
            return Value::Null;
        };
        let windows = match &s.cause {
            Cause::Wall(w) => w.join(","),
            _ => String::new(),
        };
        let choose = active.is_some_and(|a| self.theirs_to_choose(a));
        json!({"windows": windows, "partly": s.partly, "back": s.back, "choose": choose})
    }

    pub(super) fn publish(&self) {
        let active = self.active();
        let now = now_ms();
        let to_sign_in = self.to_sign_in(now);
        let renewals: HashMap<String, Value> = self
            .list
            .accounts
            .iter()
            .filter_map(|a| Some((a.name.clone(), self.renew_view(&a.name, now)?)))
            .collect();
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
                    "ended": self.ended(&a.name),
                    // Windows' Credential Manager keeps it, out of our reach: who turned that on.
                    "credential_manager": v.and_then(|v| v.state.credential_manager),
                    "renew_by": v.and_then(|v| vault::renew_by(&v.state, now_ms(), self.settings.refresh_days_before)),
                    // Where its next sign-in stands (`renew_view`).
                    "renew": renewals.get(&a.name),
                    // Plan tier (e.g. default_claude_max_20x): the mini-app greys the 5 h row on Max 20x.
                    "tier": v.and_then(|v| v.state.token.as_ref()).and_then(|t| t.tier.clone()).or_else(|| self.tiers.get(&a.name).cloned()),
                    "subscription": v.and_then(|v| v.state.token.as_ref()).and_then(|t| t.subscription.clone()),
                    // A window whose reset has passed is empty, whenever it was read.
                    "usage": v.and_then(|v| v.usage.clone()).map(|mut u| { u.expire_resets(now_ms()); u }),
                    "usage_error": v.and_then(|v| v.usage_error.clone()),
                    // Anthropic refuses its sign-in: Claude Bascule leaves it out until a new one.
                    "refused": self.is_refused(&a.name),
                    // This computer's company does not accept its organization (`claude_auth.rs`).
                    "barred": self.auth.barred.contains(&a.name),
                    // Since when Anthropic refuses its plan, which leaves it out (`plans.rs`).
                    "no_plan": self.plans.get(&a.name).filter(|_| self.no_plan(&a.name)).map(|r| r.since_ms),
                    "exhausted": self.exhausted.get(&a.name),
                    // A reset Anthropic offers it, being used (`claim_view`).
                    "reset": self.claim_view(&a.name),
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
                let model = models.get(s.conversation()).cloned();
                json!({"session": s.session, "conversation": s.conversation(), "title": s.title, "cwd": s.cwd, "status": s.status,
                    "lastTurn": s.last_turn, "dialog": s.waiting_for, "model": model, "interactive": s.interactive,
                    "mod_version": s.mod_version, "old_mod": s.older_mod()})
            })
            .collect();
        let claude_mod = {
            let hub = self.mods.lock().unwrap();
            json!({"status": hub.status, "working": hub.working, "sessions": hub.sessions.len(),
                "version": env!("CARGO_PKG_VERSION"), "min_claude": crate::claude_mod::MIN_CLAUDE})
        };
        let resume = self.resume.values().filter(|e| !e.dismissed());
        let resume: Vec<Value> = resume
            .map(|e| {
                let mut v = e.view();
                v["usual"] = json!(self.usual_text(e));
                v
            })
            .collect();
        // Only a model is out: the rest goes on, and an older window would say that nothing does.
        let partly = self.rules.stuck.as_ref().is_some_and(|s| s.partly);
        let mut v = json!({
            "at": now_ms(), "version": env!("CARGO_PKG_VERSION"), "pid": std::process::id(), "observe_only": self.observe_only,
            "language": self.lang(), "system_language": crate::config::system_language(), "default_message": self.settings.resume_text(),
            "settings": self.settings, "active": active, "last_switch": self.last_switch,
            // What only the file has (a sign-in, an account added) is news for the Log too.
            "journal": crate::journal::size(&self.paths),
            // What one click signs in again, for the banner, and the sitting under way.
            "sign_in": to_sign_in.map(|all| {
                let (n, ended, before_ms) = self.asked(&all);
                json!({"accounts": all, "n": n, "ended": ended, "before_ms": before_ms})
            }),
            "sitting": self.sitting_view(),
            "waiting_return": self.waiting_return.as_ref().filter(|_| !partly), "nowhere": self.nowhere_view(active.as_ref()), "claude_auth": *self.auth.other.lock().unwrap(),
            "accounts": accounts, "sessions": sessions,
            "resume": resume, "events": self.events, "claude_mod": claude_mod,
            "update": *self.updates.lock().unwrap(), "platform": std::env::consts::OS, "web": self.web_view(),
            "pages": self.pages_view(),
            // Where the Claude Code it switches keeps its files, why nothing can be saved on this
            // computer, and the switch that waits for Claude Code.
            "claude_dir": self.paths.main.dir.display().to_string(),
            "obstacle": self.obstacle.as_ref().map(|o| json!({"full": o.full, "text": self.obstacle_words(o)})),
            "switching": self.held_switch_view(),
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
        crate::live::put(&mut self.shared.lock().unwrap(), v.clone());
        crate::live::wake();
        self.save_snapshot(v);
    }

    /// `snapshot.json`: what the next start remembers (`kept`), and a look from outside. The
    /// service itself answers from memory. Written when something changed, every 30 s at most (new
    /// settings at once, and at the end of the service), and not flushed to the disk.
    fn save_snapshot(&self, mut state: Value) {
        // What tells the time or a new line of the journal is no reason to write it.
        let (at, journal) = (state["at"].take(), state["journal"].take());
        let mut saved = self.saved.borrow_mut();
        let later = |t: &Instant, old: &Value| {
            t.elapsed() < Duration::from_secs(30) && old["settings"] == state["settings"]
        };
        if saved
            .as_ref()
            .is_some_and(|(t, old)| *old == state || later(t, old))
        {
            return;
        }
        *saved = Some((Instant::now(), state.clone()));
        (state["at"], state["journal"]) = (at, journal);
        // Settings nobody chose are not made again as if somebody had.
        state["settings_file"] = json!(self.paths.settings_file().exists());
        let _ = crate::kept::write_cache(&self.paths.snapshot_file(), &state);
    }

    /// The last state, before the service ends, and what its last turn learned.
    pub(super) fn publish_last(&mut self) {
        self.remember();
        *self.saved.borrow_mut() = None;
        self.publish();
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

    /// Where an account's next sign-in stands, for its card, the popup and `bascule status`: running
    /// (`sitting`: it is the user's turn in the window), being checked, tried again later, or left to
    /// the user (`asks`). None while its end is far and nothing runs.
    fn renew_view(&self, name: &str, now: i64) -> Option<Value> {
        let mut v = json!({"running": false, "sitting": false, "asks": false, "hold": null,
            "error": null, "next_ms": null});
        if self.on_its_way(name) {
            v["hold"] = json!("check");
            v["next_ms"] = json!(self.signins.get(name).map(|k| k.next_ms));
            return Some(v);
        }
        let (flow, pending) = {
            let hub = self.web.lock().unwrap();
            let flow = hub.renew_flow.as_ref().filter(|f| f.account == name);
            (
                flow.filter(|f| crate::renew::running(f)).cloned(),
                hub.renew_pending.get(name).cloned(),
            )
        };
        if let Some(f) = flow {
            (v["running"], v["sitting"]) = (json!(true), json!(f.sitting));
            return Some(v);
        }
        let super::renewal::Stood { own, asks, .. } = *self.stood.get(name)?;
        let later = pending.filter(|p| {
            p.next_ms.is_some_and(|t| t > now) && own == Some(crate::renew::Try::Fresh)
        });
        if !asks && later.is_none() {
            return None;
        }
        v["asks"] = json!(asks);
        if let Some(p) = later {
            v["hold"] = json!("later");
            (v["error"], v["next_ms"]) = (json!(p.error), json!(p.next_ms));
        }
        Some(v)
    }
}
