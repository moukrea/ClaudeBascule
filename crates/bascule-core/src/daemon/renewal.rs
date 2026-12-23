//! Claude Code sign-ins renewed before they end, and where a finished sign-in lands.

use super::Daemon;
use crate::observe::now_ms;
use crate::vault;
use serde_json::{json, Value};

impl Daemon {
    /// A sign-in finished in the vault entry of `account` (by hand or renewed): when it is the
    /// active account, its new tokens move into Claude Code's place.
    pub(super) fn adopt_login(&mut self, account: &str) -> anyhow::Result<Value> {
        let r = (|| -> anyhow::Result<Value> {
            // A switch may have run since the sign-in finished: the account then rests, and its
            // new sign-in stays in its vault entry.
            if self.active().as_deref() != Some(account) {
                return Ok(json!({"adopted": false}));
            }
            let entry = self.paths.account_slot(account);
            let placed = vault::place(&self.paths, &self.list, account, &entry, vault::PATIENCE)?;
            Ok(json!({"adopted": if placed.active { json!(account) } else { json!(false) }}))
        })();
        if r.as_ref().is_err_and(crate::claude_locks::busy) {
            // Claude Code is renewing the token there: the new sign-in waits in its entry, and is
            // taken at the next look (`custody_tick`).
            self.custody_at = Some(std::time::Instant::now());
        } else {
            let error = r.as_ref().err().map(|e| format!("{e:#}"));
            self.event(
                "login.adopted",
                json!({"account": account, "ok": r.is_ok(), "error": error}),
            );
        }
        self.read_at.remove(account);
        self.switched_at = Some(std::time::Instant::now());
        r
    }

    /// What can drive the browser now, as last looked at (`a11y_tick`).
    fn means(hub: &crate::web::WebHub, now: i64) -> crate::cic::Means {
        crate::cic::Means {
            extension: hub.connected(now),
            access: hub.a11y_state == "ready",
            devtools: hub.devtools,
        }
    }

    /// Whether something else drives the browser or signs in now.
    fn renew_busy(hub: &crate::web::WebHub) -> bool {
        hub.renew_flow.as_ref().is_some_and(crate::renew::running)
            || hub.cic_flow.as_ref().is_some_and(crate::web::moving)
            || crate::login::busy().is_some()
    }

    /// Claude Code sign-ins renew with nothing asked of the user (`renew::decide`): each one that
    /// ends within the days set (`refresh_days_before`) is owed a renewal, which runs as soon as a
    /// way is there, one at a time; a failed one is tried again later and later, and one that
    /// cannot run waits for its chance. An ended sign-in stays owed only when it already was (it
    /// ended before it could be renewed) or the user asked (`renew_now`). Only claude.ai's own
    /// sign-in needs the user: asked once per account.
    pub(super) fn renew_drive(&mut self) {
        // An update installing stops the service soon: nothing starts that it would cut halfway.
        if self.observe_only || self.updating() {
            return;
        }
        let now = now_ms();
        let days = self.settings.refresh_days_before;
        let mut hub = self.web.lock().unwrap();
        // A renewal ended a while ago (its outcome shown); one stuck past every deadline of its
        // steps counts as failed.
        if let Some(f) = hub.renew_flow.clone() {
            if f.ended_ms.is_some_and(|t| now - t > 30_000) {
                hub.renew_flow = None;
            } else if crate::renew::running(&f) && now - f.started_ms > 900_000 {
                if let Some(rf) = hub.renew_flow.as_mut() {
                    rf.stage = "failed".into();
                    rf.ended_ms = Some(now);
                }
                hub.renew_pending
                    .entry(f.account.clone())
                    .or_insert_with(|| crate::cic::Pending::new(&f.account, now))
                    .failed(crate::cic::Cause::Slow, "timeout", now);
            }
        }
        for a in &self.list.accounts {
            let st = self.accounts.get(&a.name).map(|v| &v.state);
            let soon = st.and_then(|s| vault::renew_by(s, now, days)).is_some();
            let ended = st.is_some_and(|s| s.ended.is_some());
            // Renewed a moment ago: owed nothing until its new sign-in is read.
            let renewed = hub
                .renew_flow
                .as_ref()
                .is_some_and(|f| f.account == a.name && f.stage == "done");
            if soon && !renewed && !hub.renew_pending.contains_key(&a.name) {
                hub.renew_pending
                    .insert(a.name.clone(), crate::cic::Pending::new(&a.name, now));
            }
            if (!soon && !ended) || renewed {
                hub.renew_pending.remove(&a.name);
            }
        }
        let names: Vec<String> = self.list.accounts.iter().map(|a| a.name.clone()).collect();
        hub.renew_pending.retain(|k, _| names.contains(k));
        let owed: Vec<String> = names
            .into_iter()
            .filter(|n| hub.renew_pending.contains_key(n))
            .collect();
        let pending = hub.renew_pending.clone();
        hub.renew_hold.retain(|k, _| pending.contains_key(k));
        let means = Self::means(&hub, now);
        let access = hub.a11y_state.clone();
        let mut busy = Self::renew_busy(&hub);
        let mut start = None;
        let mut ask = Vec::new();
        for name in owed {
            let decision = crate::renew::decide(&crate::renew::Situation {
                now_ms: now,
                owed: true,
                busy,
                means,
                access: &access,
                has_session: crate::web::has(&self.paths, &name),
                pending: pending.get(&name),
            });
            match decision {
                crate::renew::Decision::Idle => {}
                crate::renew::Decision::Hold(why) => {
                    if why == "sign_in" {
                        ask.push(name.clone());
                    }
                    hub.renew_hold.insert(name, why.into());
                }
                crate::renew::Decision::Start(ways) => {
                    hub.renew_hold.remove(&name);
                    busy = true;
                    start = Some((name, ways));
                }
            }
        }
        drop(hub);
        for name in ask {
            self.ask_web_sign_in(&name);
        }
        let Some((name, ways)) = start else {
            return;
        };
        let Some(account) = self.list.by_name(&name).cloned() else {
            return;
        };
        if let Err(e) = crate::renew::start(&self.web, &self.paths, &account, &ways, false, now) {
            if let Some(p) = self.web.lock().unwrap().renew_pending.get_mut(&name) {
                p.failed(crate::cic::Cause::Other, &format!("{e:#}"), now);
            }
        }
    }

    /// The user asks to sign `name` in again: it is owed a renewal from now on, tried at once
    /// when a way is there ({"mode": "auto"}); else they sign in by hand ({"mode": "manual"},
    /// with why it could not run unattended).
    pub(super) fn renew_now(&mut self, name: &str) -> anyhow::Result<Value> {
        let account = self
            .list
            .by_name(name)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("unknown account '{name}'"))?;
        if self.updating() {
            anyhow::bail!("an update is being installed: try again in a minute");
        }
        let now = now_ms();
        let mut hub = self.web.lock().unwrap();
        if hub
            .renew_flow
            .as_ref()
            .is_some_and(|f| f.account == name && crate::renew::running(f))
        {
            return Ok(json!({"mode": "auto"}));
        }
        hub.renew_pending
            .entry(name.to_string())
            .or_insert_with(|| crate::cic::Pending::new(name, now))
            .nudge(now);
        let decision = if self.observe_only {
            crate::renew::Decision::Hold("later")
        } else {
            crate::renew::decide(&crate::renew::Situation {
                now_ms: now,
                owed: true,
                busy: Self::renew_busy(&hub),
                means: Self::means(&hub, now),
                access: &hub.a11y_state,
                has_session: crate::web::has(&self.paths, name),
                pending: hub.renew_pending.get(name),
            })
        };
        match decision {
            crate::renew::Decision::Start(ways) => {
                hub.renew_hold.remove(name);
                drop(hub);
                crate::renew::start(&self.web, &self.paths, &account, &ways, true, now)?;
                Ok(json!({"mode": "auto"}))
            }
            crate::renew::Decision::Hold(why) => {
                hub.renew_hold.insert(name.to_string(), why.into());
                Ok(json!({"mode": "manual", "hold": why}))
            }
            crate::renew::Decision::Idle => Ok(json!({"mode": "manual", "hold": "busy"})),
        }
    }
}
