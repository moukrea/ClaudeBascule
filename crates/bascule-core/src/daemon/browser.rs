//! The browser: claude.ai and Claude in Chrome follow each switch, and its notes are acted on.

use super::strings::tr;
use super::Daemon;
use crate::alive;
use crate::observe::now_ms;
use crate::sync::Raised;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

impl Daemon {
    /// After Claude Code switched: claude.ai in the browser follows, when the Connector is there,
    /// and Claude in Chrome follows (`cic_drive`): a switch is a new chance for the move it owes.
    pub(super) fn web_follow(&mut self, to: &str) {
        let (web, cic) = self
            .follow_override
            .unwrap_or((self.settings.web_follow, self.settings.cic_follow));
        // Asked without Claude in Chrome: it stays where it is until the next switch.
        let stays = self.follow_override.is_some_and(|(_, cic)| !cic);
        self.web.lock().unwrap().cic_by_hand = stays;
        if !web && !cic {
            return;
        }
        let now = now_ms();
        let mut hub = self.web.lock().unwrap();
        let mut missing = false;
        // The renewals have claude.ai on another account, or the user signs in by hand on its pages: it
        // follows once that is done.
        if web && hub.goes_back_to(to) {
            missing |= !crate::web::has_for(&self.paths, to, hub.client.as_deref());
        } else if web && hub.connected(now) && hub.account.as_deref() != Some(to) {
            missing |= hub.push_switch(&self.paths, to).is_err();
        }
        if cic {
            match hub.cic_pending.as_mut() {
                Some(p) if p.to == to => p.nudge(now),
                _ => hub.cic_pending = Some(crate::cic::Pending::new(to, now)),
            }
        }
        drop(hub);
        if cic {
            self.cic_drive();
        }
        if missing {
            self.event("web.no_session", json!({"account": to}));
        }
    }

    /// Chrome's accessibility state and whether a DevTools connection is already allowed, looked
    /// at in the background every 30 s. On Linux, when Claude in Chrome follows and Chrome's
    /// launchers are not prepared, they are prepared here (`a11y::prepare`: it only writes the
    /// user's own launcher overrides; Chrome is never restarted).
    pub(super) fn a11y_tick(&mut self) {
        let now = now_ms();
        if now - self.a11y_checked_ms < 30_000 {
            return;
        }
        let Some(busy) = Raised::take(&self.a11y_busy) else {
            return;
        };
        self.a11y_checked_ms = now;
        let (_, cic) = self
            .follow_override
            .unwrap_or((self.settings.web_follow, self.settings.cic_follow));
        let prepare = {
            let hub = self.web.lock().unwrap();
            cfg!(target_os = "linux")
                && cic
                && !self.access_prepared
                && hub.a11y_state == "off"
                && (hub.connected(now) || hub.browser.is_some())
                && crate::cdp::cic_installed() != Some(false)
        };
        self.access_prepared |= prepare;
        let (web, paths) = (self.web.clone(), self.paths.clone());
        let family = self
            .browser()
            .map(|(id, _)| id.trim_end_matches("-flatpak").to_string());
        let _ = alive::spawn("look at chrome", move || {
            let _busy = busy;
            if prepare {
                let r = crate::a11y::prepare();
                let mut hub = web.lock().unwrap();
                hub.notes.push_back((
                    "cic.prepared".into(),
                    json!({"launchers": r.as_ref().ok(), "error": r.err().map(|e| format!("{e:#}"))}),
                ));
            }
            let st = crate::a11y::state();
            let devtools = crate::web::devtools_ready(&web, &paths);
            let open = family.and_then(|f| crate::a11y::browser_open(&f)) == Some(true);
            let mut hub = web.lock().unwrap();
            hub.open_since_ms = open.then(|| hub.open_since_ms.unwrap_or_else(now_ms));
            // Chrome reachable again (started again with its accessibility, the bus back, the
            // permission granted) or DevTools allowed: the move it owes runs now.
            let newly = (st == "ready" && hub.a11y_state != "ready") || (devtools && !hub.devtools);
            hub.a11y_state = st;
            hub.devtools = devtools;
            if newly {
                let now = now_ms();
                if let Some(p) = hub.cic_pending.as_mut() {
                    p.nudge(now);
                }
                for p in hub.renew_pending.values_mut() {
                    p.nudge(now);
                }
            }
        });
    }

    /// A guided Claude in Chrome move waits for the user at most 10 minutes (one Claude Bascule
    /// drives ends with its helper, which has its own deadlines, 20 minutes at most); an outcome
    /// shows 30 s.
    pub(super) fn cic_tick(&mut self) {
        let mut hub = self.web.lock().unwrap();
        let now = now_ms();
        let Some(f) = hub.cic_flow.as_ref() else {
            return;
        };
        let limit = if f.mode == "auto" { 1_200_000 } else { 600_000 };
        if crate::web::moving(f) && now - f.started_ms > limit {
            hub.queue.push_back(json!({"type": "cic_stop"}));
            hub.end_cic(
                &self.paths,
                false,
                Some("timeout".into()),
                Some(crate::cic::Cause::Slow),
            );
        } else if f.ended_ms.is_some_and(|t| now - t > 30_000) {
            hub.cic_flow = None;
        }
    }

    /// An update is being installed: the service restarts in a moment, and nothing starts that it
    /// would cut halfway.
    pub(super) fn updating(&self) -> bool {
        self.updates.lock().unwrap().installing.is_some()
    }

    /// claude.ai signed out in the browser (a dead session, a browser just restarted) gets the
    /// active account's saved session, once per 30 minutes or per new sign-in; then Claude in
    /// Chrome follows Claude Code (`cic_drive`).
    pub(super) fn cic_reconcile(&mut self) {
        if self.updating() {
            return;
        }
        let (web, _) = self
            .follow_override
            .unwrap_or((self.settings.web_follow, self.settings.cic_follow));
        let Some(active) = self.active() else {
            return;
        };
        let now = now_ms();
        if web
            && !self
                .web_tried
                .as_ref()
                .is_some_and(|(a, t)| *a == active && now - t < 1_800_000)
        {
            let mut hub = self.web.lock().unwrap();
            if hub.connected(now)
                && hub.captured_ms > 0
                && hub.account.is_none()
                && !hub.cic_flow.as_ref().is_some_and(crate::web::moving)
                && !hub.renew_flow.as_ref().is_some_and(crate::renew::running)
                && hub.signing.busy().is_none()
                && hub.renew_back.is_none()
                && self.sitting.is_none()
                && crate::web::has_for(&self.paths, &active, hub.client.as_deref())
            {
                self.web_tried = Some((active.clone(), now));
                let _ = hub.push_switch(&self.paths, &active);
                return;
            }
        }
        self.cic_drive();
    }

    /// Claude in Chrome follows Claude Code's account with nothing asked of the user
    /// (`cic::decide`): a move runs as soon as a way is there, a failed one is tried again later
    /// and later, and one that cannot run waits for its chance (Chrome started again, the
    /// accessibility back). Only what needs the user is asked, once: the Accessibility permission
    /// on macOS here, claude.ai's sign-in when a move meets it (`cic.sign_in`, `cic.failed`).
    fn cic_drive(&mut self) {
        // What it owes stays owed: the service that starts after the update goes on with it.
        if self.updating() {
            return;
        }
        let (web, follow) = self
            .follow_override
            .unwrap_or((self.settings.web_follow, self.settings.cic_follow));
        let target = self.active();
        let now = now_ms();
        let mut hub = self.web.lock().unwrap();
        let has_session = target
            .as_deref()
            .is_some_and(|t| crate::web::has_for(&self.paths, t, hub.client.as_deref()));
        let connected = hub.connected(now);
        if connected && !self.was_connected {
            // The browser (re)connected: a chance for a move that waited.
            if let Some(p) = hub.cic_pending.as_mut() {
                p.nudge(now);
            }
        }
        self.was_connected = connected;
        let pending = hub.cic_pending.clone();
        let decision = crate::cic::decide(&crate::cic::Situation {
            now_ms: now,
            follow,
            by_hand: hub.cic_by_hand,
            target: target.as_deref(),
            cic_account: hub.cic.account.as_deref(),
            // Where it follows claude.ai, a move costs nothing in it, but takes claude.ai along for good.
            wanted: hub.cic.used(now) || (hub.cic.follows_site && web),
            // A sign-in renewal also changes claude.ai's account: the move waits for it, and for the
            // user while they sign in.
            moving: hub.cic_flow.as_ref().is_some_and(crate::web::moving)
                || hub.renew_flow.as_ref().is_some_and(crate::renew::running)
                || (hub.renew_back.is_some() && connected)
                || hub.restoring.is_some()
                || hub.signing.busy().is_some()
                || self.sitting.is_some(),
            means: crate::cic::Means {
                extension: connected,
                access: hub.a11y_state == "ready",
                devtools: hub.devtools,
            },
            access: &hub.a11y_state,
            has_session,
            pending: pending.as_ref(),
        });
        let Some(target) = target else {
            return;
        };
        // What it owes is for this account now.
        let owe = |hub: &mut crate::web::WebHub| {
            if hub.cic_pending.as_ref().is_none_or(|p| p.to != target) {
                hub.cic_pending = Some(crate::cic::Pending::new(&target, now));
            }
        };
        match decision {
            crate::cic::Decision::Idle => {
                if !follow || hub.cic_by_hand {
                    hub.cic_pending = None;
                    hub.cic_hold = None;
                }
            }
            crate::cic::Decision::Done => {
                hub.cic_pending = None;
                hub.cic_hold = None;
            }
            crate::cic::Decision::Hold(why) => {
                owe(&mut hub);
                hub.cic_hold = Some(why.into());
                drop(hub);
                if why == "unused" {
                    self.look_for_use(&target);
                }
                if why == "sign_in" {
                    self.ask_cic_sign_in(&target);
                }
                // Only the user grants it: asked once per version (not when Claude in Chrome is
                // not installed), with macOS's own prompt; the move runs once it is granted
                // (a11y_tick sees it).
                let version = Some(env!("CARGO_PKG_VERSION").to_string());
                if why == "permission"
                    && self.permission_asked != version
                    && cfg!(target_os = "macos")
                {
                    self.permission_asked = version;
                    if crate::cdp::cic_installed() == Some(false) {
                        return;
                    }
                    let lang = self.lang();
                    self.notify_you(
                        &tr(&lang, "cic_permission_title"),
                        &tr(&lang, "cic_permission_body"),
                        true,
                    );
                    let _ = alive::spawn("permission", || {
                        let _ = crate::a11y::prepare();
                    });
                }
            }
            crate::cic::Decision::Start(ways) => {
                owe(&mut hub);
                hub.cic_hold = None;
                drop(hub);
                if let Err(e) =
                    crate::web::start_cic(&self.web, &self.paths, &target, web, now, &ways, false)
                {
                    let e = format!("{e:#}");
                    if let Some(p) = self.web.lock().unwrap().cic_pending.as_mut() {
                        p.failed(crate::cic::Cause::Other, &e, now);
                    }
                }
            }
        }
    }

    /// A Claude in Chrome move failed (what it owes now was updated by `WebHub::end_cic`): what
    /// needs the user (claude.ai's sign-in: no saved session, or one claude.ai no longer accepts)
    /// is asked once per account.
    fn cic_failed(&mut self, data: &Value) {
        let Some(to) = data["account"].as_str().map(str::to_string) else {
            return;
        };
        let cause =
            serde_json::from_value(data["cause"].clone()).unwrap_or(crate::cic::Cause::Other);
        if cause == crate::cic::Cause::SignIn {
            self.ask_cic_sign_in(&to);
        }
    }

    /// Claude in Chrome was signed out to go to `to`, which they did not ask for: what that costs is said once.
    fn tell_cost(&mut self, to: &str) {
        let mut hub = self.web.lock().unwrap();
        if std::mem::replace(&mut hub.cic.told, true) {
            return;
        }
        let _ = hub.cic.save(&self.paths);
        drop(hub);
        let lang = self.lang();
        let body = self.about_browser(&tr(&lang, "cic_signed_out_body"), to);
        self.notify(&tr(&lang, "cic_signed_out_title"), &body, false);
    }

    /// Claude in Chrome needs a claude.ai session of `to`: the user is asked for it once, and it follows then.
    fn ask_cic_sign_in(&mut self, to: &str) {
        if self.sign_in_asked.insert(to.to_string()) {
            let lang = self.lang();
            self.notify_you(
                &tr(&lang, "cic_sign_in_title"),
                &self.about_browser(&tr(&lang, "cic_sign_in_once_body"), to),
                false,
            );
        }
    }

    /// Whether a session used Claude in Chrome lately, as the transcripts say: the mod tells of the calls from
    /// now on, not of the ones before, nor in the sessions where it is older or absent. Those of the last day once
    /// for each account Claude Code goes to, then every five minutes what was written since.
    fn look_for_use(&mut self, active: &str) {
        let now = now_ms();
        let since = match &self.use_looked {
            Some((a, at)) if a == active => *at,
            _ => 0,
        };
        if (0..300_000).contains(&(now - since)) {
            return;
        }
        self.use_looked = Some((active.to_string(), now));
        let (web, paths) = (self.web.clone(), self.paths.clone());
        let _ = alive::spawn("claude in chrome's use", move || {
            let projects = paths.main.dir.join("projects");
            if let Some(at) = crate::cic::last_use(&projects, since, now) {
                web.lock().unwrap().cic_used(&paths, at);
            }
        });
    }

    /// The browser Claude Bascule works with: its id and its name, for what is asked of the user.
    /// Looked up again now and then: installing one is rare.
    fn browser(&self) -> Option<(String, String)> {
        type Found = (Instant, String, Option<(String, String)>);
        static LAST: std::sync::Mutex<Option<Found>> = std::sync::Mutex::new(None);
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let chosen = &self.settings.browser;
        let fresh = last
            .as_ref()
            .filter(|(at, id, _)| id == chosen && at.elapsed() < Duration::from_secs(60));
        if let Some((_, _, b)) = fresh {
            return b.clone();
        }
        let b = crate::platform::chosen_browser(&self.paths).map(|b| (b.id, b.name));
        *last = Some((Instant::now(), chosen.clone(), b.clone()));
        b
    }

    /// A text about an account (`{a}`) in the browser Claude Bascule works with (`{b}`).
    pub(super) fn about_browser(&self, text: &str, account: &str) -> String {
        let name = self.browser().map_or("Chrome".into(), |(_, name)| name);
        let short = ["Google ", "Microsoft "]
            .iter()
            .find_map(|maker| name.strip_prefix(maker))
            .unwrap_or(&name);
        text.replace("{b}", short)
            .replace("{a}", &self.label(account))
    }

    pub(super) fn web_view(&self) -> Value {
        let mut hub = self.web.lock().unwrap();
        let sessions: Vec<&str> = self
            .list
            .accounts
            .iter()
            .filter(|a| crate::web::has_for(&self.paths, &a.name, hub.client.as_deref()))
            .map(|a| a.name.as_str())
            .collect();
        // A browser that is closed is not one that never had the Connector.
        let connected = hub.connected(now_ms());
        let (id, name) = self.browser().unzip();
        let away = if connected {
            Default::default()
        } else {
            hub.absent(&self.paths, id.as_deref(), !sessions.is_empty(), now_ms())
        };
        json!({"connected": connected, "browser": hub.browser, "version": hub.version,
            "known": connected || away.known, "silent": away.silent, "seen_ms": away.seen_ms,
            "browser_name": name,
            "cic_account": hub.cic.account, "cic_follows_site": hub.cic.follows_site, "cic_flow": hub.cic_flow, "cdp": cdp_state(&hub), "a11y": hub.a11y_state,
            "cic_pending": hub.cic_pending, "cic_hold": hub.cic_hold,
            "account": hub.account, "unknown_email": hub.unknown_email, "last_error": hub.last_error,
            "pending": !hub.queue.is_empty(), "sessions": sessions, "elsewhere": hub.elsewhere(now_ms()),
            "extension_dir": crate::platform::extension_dir().map(|p| p.display().to_string())})
    }

    /// What the browser side noted (the Connector, the Claude in Chrome moves, the sign-in
    /// renewals): acted on, then logged.
    pub(super) fn take_web_notes(&mut self) {
        let notes: Vec<(String, Value)> = self.web.lock().unwrap().notes.drain(..).collect();
        for (kind, data) in notes {
            // claude.ai newly signed in with an account: the sign-in a Claude in Chrome move
            // waited for is done, it may follow at once. Not when the move itself put claude.ai
            // on it (that would start a failed move again at once).
            if kind == "web.account" {
                self.web_tried = None;
                let by_move = data["cic_move"].as_bool().unwrap_or(false);
                if let Some(a) = data["account"].as_str().filter(|_| !by_move) {
                    self.sign_in_asked.remove(a);
                    let mut hub = self.web.lock().unwrap();
                    if let Some(p) = hub
                        .cic_pending
                        .as_mut()
                        .filter(|p| p.to == a && p.cause == Some(crate::cic::Cause::SignIn))
                    {
                        p.solved(now_ms());
                    }
                }
            }
            if kind == "cic.failed" {
                self.cic_failed(&data);
            }
            if kind == "cic.signed_out" && data["by_user"] != true {
                self.tell_cost(data["account"].as_str().unwrap_or_default());
            }
            // A renewal ended (its new sign-in takes the account's place once it has worked), or the
            // user clicked « Sign in » in the notification: each writes its own lines.
            match kind.as_str() {
                "web.signed_in" => {
                    // Reported a moment after the renewal that used it: no newer than that one.
                    let now = now_ms();
                    let done = data["account"].as_str().map(|a| self.kept.done.get_mut(a));
                    if let Some(d) = done.flatten() {
                        if (0..600_000).contains(&(now - d.at_ms)) {
                            d.at_ms = now;
                        }
                    }
                }
                "renew.done" => {
                    self.renewal_done(&data);
                    continue;
                }
                "renew.failed" => {
                    self.renewal_failed(&data);
                    continue;
                }
                _ => {}
            }
            if kind == "artifacts.republished" || kind == "artifacts.failed" {
                let lang = self.lang();
                let to = data["to"].as_str().unwrap_or_default().to_string();
                let (title, body) = if kind == "artifacts.failed" {
                    (
                        tr(&lang, "art_failed"),
                        data["error"].as_str().unwrap_or_default().to_string(),
                    )
                } else {
                    let n = data["items"].as_array().map(Vec::len).unwrap_or(0);
                    let pages = if n == 1 {
                        "art_body_one"
                    } else {
                        "art_body_other"
                    };
                    (
                        tr(&lang, "art_title"),
                        tr(&lang, pages)
                            .replace("{n}", &n.to_string())
                            .replace("{a}", &self.label(&to)),
                    )
                };
                self.notify(&title, &body, false);
            }
            if kind == "cic.sign_in" {
                let to = data["account"].as_str().unwrap_or_default().to_string();
                self.sign_in_asked.insert(to.clone());
                let lang = self.lang();
                self.notify_you(
                    &tr(&lang, "cic_sign_in_title"),
                    &self.about_browser(&tr(&lang, "cic_sign_in_body"), &to),
                    false,
                );
            }
            self.event(&kind, data);
        }
    }
}

/// The browser's remote debugging as the app shows it.
fn cdp_state(hub: &crate::web::WebHub) -> String {
    match hub.cdp_state.as_str() {
        "connected" | "connecting" => hub.cdp_state.clone(),
        _ if crate::cdp::endpoint().is_none() => "off".into(),
        "" | "off" => "available".into(),
        other => other.into(),
    }
}
