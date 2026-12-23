//! The browser: claude.ai and Claude in Chrome follow each switch, and its notes are acted on. What is
//! decided is in `cic.rs`; what is owed and where everything is, in `WebHub::cic`, written as it changes.

use super::strings::tr;
use super::Daemon;
use crate::alive;
use crate::cic::{self, Choice, Decision, Means, Move, Pending, Site, Situation, Wait};
use crate::observe::now_ms;
use crate::question::Question;
use crate::sync::Raised;
use crate::web::moves;
use serde_json::{json, Value};

/// A move by itself does not wait longer than this for a pause in what somebody types.
const PATIENCE_MS: i64 = 300_000;

impl Daemon {
    /// The settings: whether claude.ai and Claude in Chrome follow Claude Code.
    fn follows(&self) -> (bool, bool) {
        (self.settings.web_follow, self.settings.cic_follow)
    }

    /// After Claude Code switched: claude.ai and Claude in Chrome follow, now or once the browser is
    /// there, as the settings say or as this switch was asked for. What was chosen before went with the
    /// account Claude Code was on.
    pub(super) fn web_follow(&mut self, to: &str) {
        let now = now_ms();
        let asked = self.follow_override;
        let settings = self.follows();
        let mut hub = self.web.lock().unwrap();
        hub.keep_cic(&self.paths, |k| {
            k.choice = asked.map(|f| Choice {
                on: to.to_string(),
                follow: Some(f),
                by_hand: false,
            });
            (k.asked, k.web_asked) = (None, None);
        });
        let (web, cic) = hub.cic.follow(settings, Some(to));
        // A switch supersedes what was owed for the last one.
        (hub.web_pending, hub.web_hold) = (None, None);
        if web {
            hub.web_pending = Some(Pending::new(to, now));
            // What has the browser now would put claude.ai back elsewhere: it follows once that is done.
            hub.goes_back_to(to);
        }
        match hub.cic_pending.as_mut() {
            Some(p) if cic && p.to == to => p.nudge(now),
            _ => hub.cic_pending = cic.then(|| Pending::new(to, now)),
        }
        drop(hub);
        self.cic_reconcile();
    }

    /// At the start: an older version did not note which switches claude.ai followed. Where it is then is where
    /// the user has it.
    pub(super) fn followed_so_far(&mut self) {
        let active = self.active();
        let mut hub = self.web.lock().unwrap();
        hub.keep_cic(&self.paths, |k| {
            if k.web_for.is_none() {
                k.web_for = active;
            }
        });
    }

    /// An import may have brought back a claude.ai session the user was asked for: one, or one recent enough.
    pub(super) fn sessions_restored(&mut self) {
        let serves = |n: &String| {
            crate::web::has(&self.paths, n)
                && crate::web::seen(&self.paths, n).is_some_and(|s| s.sign_in.old_ms.is_none())
        };
        let mut hub = self.web.lock().unwrap();
        hub.keep_cic(&self.paths, |k| k.told.retain(|n| !serves(n)));
    }

    /// Chrome's accessibility state, whether a DevTools connection is already allowed and whether Claude in
    /// Chrome is there, looked at in the background every 30 s. On Linux, when Claude in Chrome follows and
    /// Chrome's launchers are not prepared, they are prepared here (`a11y::prepare`: it only writes the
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
        let (prepare, missing, last) = {
            let hub = self.web.lock().unwrap();
            let (_, cic) = hub.cic.follow(self.follows(), self.active().as_deref());
            let prepare = cfg!(target_os = "linux")
                && cic
                && !self.access_prepared
                && hub.a11y_state == "off"
                && (hub.connected(now) || hub.browser.is_some())
                && crate::cdp::cic_installed() != Some(false);
            (prepare, hub.cic_here == Some(false), hub.cic.place.clone())
        };
        self.access_prepared |= prepare;
        let (web, paths) = (self.web.clone(), self.paths.clone());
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
            let devtools = crate::web::devtools::ready(&web, &paths);
            // It was not in the browser when a move looked for it: it may be by now.
            let here = missing.then(|| {
                let there = crate::place::places(&paths, last.as_deref());
                there.iter().any(|p| p.has(crate::cdp::CIC_ID))
            });
            let mut hub = web.lock().unwrap();
            // Chrome reachable again (started again with its accessibility, the bus back, the
            // permission granted) or DevTools allowed: the move it owes runs now.
            let newly = (st == "ready" && hub.a11y_state != "ready") || (devtools && !hub.devtools);
            hub.a11y_state = st;
            hub.devtools = devtools;
            hub.cic_here = here.or(hub.cic_here);
            if newly {
                hub.nudge(now_ms());
            }
        });
    }

    /// A move the user makes in part waits for them at most 10 minutes (one Claude Bascule drives has
    /// deadlines of its own at each step); an outcome shows 30 s.
    pub(super) fn cic_tick(&mut self) {
        let mut hub = self.web.lock().unwrap();
        let now = now_ms();
        let Some(f) = hub.cic_flow.as_ref() else {
            return;
        };
        let limit = if f.mode == "auto" { 1_200_000 } else { 660_000 };
        if crate::web::moving(f) && (now - f.started_ms).abs() > limit {
            let end = moves::End::Failed(cic::Cause::Slow, "timeout".into());
            hub.end_cic(&self.paths, end);
        } else if f.ended_ms.is_some_and(|t| (now - t).abs() > 30_000) {
            hub.cic_flow = None;
        }
    }

    /// An update is being installed: the service restarts in a moment, and nothing starts that it
    /// would cut halfway.
    pub(super) fn updating(&self) -> bool {
        self.updates.lock().unwrap().installing.is_some()
    }

    /// claude.ai and Claude in Chrome go where they should be, when they may.
    pub(super) fn cic_reconcile(&mut self) {
        // What is owed stays owed: the service that starts after the update goes on with it.
        if self.observe_only || self.updating() {
            return;
        }
        let (now, active) = (now_ms(), self.active());
        {
            let mut hub = self.web.lock().unwrap();
            let client = hub.client.clone();
            if client.is_some() {
                hub.keep_cic(&self.paths, |k| k.in_browser(client.as_deref()));
            }
            let connected = hub.connected(now);
            if connected && !self.was_connected {
                // The browser is (back) there: a chance for what waited.
                hub.nudge(now);
            }
            self.was_connected = connected;
        }
        self.web_drive(active.as_deref(), now);
        self.cic_drive(active.as_deref(), now);
    }

    /// Whether what is about to begin has to mind somebody who is at the computer; None: not known yet, the
    /// next turn says.
    fn calm(&mut self, by_user: bool, now: i64) -> Option<bool> {
        if by_user {
            return Some(false);
        }
        self.somebody(now)
    }

    /// Something else has the browser, or claude.ai goes back first.
    fn browser_taken(&self, hub: &crate::web::WebHub, now: i64) -> bool {
        Self::browser_busy(hub)
            || (hub.renew_back.is_some() && hub.connected(now))
            || hub.web_goes
            || self.sitting.is_some()
            || self.opening.is_some()
    }

    /// claude.ai follows Claude Code (`cic::site`), or goes where the user asked.
    fn web_drive(&mut self, active: Option<&str>, now: i64) {
        let settings = self.follows();
        let folder = crate::web::folder_version();
        let mut hub = self.web.lock().unwrap();
        let (web, _) = hub.cic.follow(settings, active);
        let (pending, kept) = (hub.web_pending.clone(), hub.cic.clone());
        let mut s = Site {
            now_ms: now,
            follow: web,
            active,
            seat: hub.seat(),
            done_for: kept.web_for.as_deref(),
            asked: kept.web_asked.as_deref(),
            pending: pending.as_ref(),
            busy: self.browser_taken(&hub, now),
            reach: hub.settled(now, folder.as_deref()) || (hub.devtools && !hub.connected(now)),
            has_session: false,
        };
        let Some(to) = s.target().map(str::to_string) else {
            (hub.web_pending, hub.web_hold) = (None, None);
            return;
        };
        s.has_session = crate::web::has_for(&self.paths, &to, hub.client.as_deref());
        let decision = cic::site(&s);
        let by_user = kept.web_asked.is_some();
        let hold = match decision {
            Move::Busy => return,
            Move::Idle => None,
            Move::Done => {
                hub.web_pending = None;
                hub.keep_cic(&self.paths, |k| {
                    k.web_asked = None;
                    k.web_for = active.map(str::to_string);
                    if by_user && k.follows_site && active != Some(to.as_str()) {
                        // Claude in Chrome went along.
                        k.stays_by_hand(active.unwrap_or_default());
                        (k.account, k.out, k.other) = (None, false, true);
                    }
                });
                None
            }
            Move::Hold(w) => Some(w),
            Move::Go => None,
        };
        if hold.is_some() || decision == Move::Go {
            let owed = hub.web_pending.take().filter(|p| p.to == to);
            hub.web_pending = Some(owed.unwrap_or_else(|| Pending::new(&to, now)));
        }
        let says = |w: &Wait| hub.web_pending.as_mut().is_some_and(|p| p.says(*w));
        let new = hold.filter(says);
        // What it waited for shows until the new try says better.
        if decision != Move::Go {
            hub.web_hold = hold;
        }
        drop(hub);
        if let Some(w) = new {
            self.event("web.hold", json!({"account": to, "hold": w}));
        }
        if hold == Some(Wait::SignIn) {
            self.ask_web_sign_in(&to);
        }
        if decision == Move::Go {
            let calm = self.calm(by_user, now);
            if let (Some(calm), Some(a)) = (calm, self.list.by_name(&to)) {
                crate::web::go(&self.web, &self.paths, a, calm, now);
            }
        }
    }

    /// Claude in Chrome follows Claude Code's account with nothing asked of the user
    /// (`cic::decide`): a move runs as soon as everything is there, a failed one is tried again later
    /// and later. Only what needs the user is asked, once: the Accessibility permission on macOS, and a
    /// claude.ai session of the account.
    fn cic_drive(&mut self, active: Option<&str>, now: i64) {
        let settings = self.follows();
        let mut hub = self.web.lock().unwrap();
        let (web, cic) = hub.cic.follow(settings, active);
        let (kept, pending) = (hub.cic.clone(), hub.cic_pending.clone());
        let (access, seat) = (hub.a11y_state.clone(), hub.seat());
        let mut s = Situation {
            now_ms: now,
            follow: cic && !kept.by_hand(active),
            asked: kept.asked.as_deref(),
            active,
            on: kept.account.as_deref(),
            seen: kept.seen(),
            busy: self.browser_taken(&hub, now),
            means: Means {
                extension: hub.connected(now) && hub.can(crate::web::MOVE),
                access: access == "ready",
                devtools: hub.devtools,
            },
            access: &access,
            installed: hub.cic_here,
            has_session: false,
            theirs: kept.follows_site && seat == cic::Seat::Other,
            pending: pending.as_ref(),
        };
        let Some(to) = s.target().map(str::to_string) else {
            (hub.cic_pending, hub.cic_hold) = (None, None);
            return;
        };
        // One they were asked about waits for them, whatever is saved for it.
        s.has_session = !kept.told.contains(&to)
            && crate::web::has_for(&self.paths, &to, hub.client.as_deref());
        let decision = cic::decide(&s);
        let by_user = kept.asked.is_some();
        if matches!(decision, Decision::Hold(_) | Decision::Start(_)) {
            let owed = hub.cic_pending.take().filter(|p| p.to == to);
            hub.cic_pending = Some(owed.unwrap_or_else(|| Pending::new(&to, now)));
        }
        let hold = match &decision {
            Decision::Busy => return,
            Decision::Idle => None,
            Decision::Done => {
                hub.cic_pending = None;
                if by_user {
                    hub.keep_cic(&self.paths, |k| {
                        k.asked = None;
                        // On another account than Claude Code's: it stays there until the next switch.
                        if active != Some(to.as_str()) {
                            k.stays_by_hand(active.unwrap_or_default());
                        }
                    });
                }
                None
            }
            Decision::Hold(w) => Some(*w),
            Decision::Start(_) => None,
        };
        let says = |w: &Wait| hub.cic_pending.as_mut().is_some_and(|p| p.says(*w));
        let new = hold.filter(says);
        // What it waited for shows until the new try begins, or says better.
        if !matches!(decision, Decision::Start(_)) {
            hub.cic_hold = hold;
        }
        let owed_ms = hub.cic_pending.as_ref().map_or(now, |p| p.since_ms);
        drop(hub);
        if let Some(w) = new {
            self.event("cic.hold", json!({"account": to, "hold": w}));
        }
        match decision {
            Decision::Hold(Wait::SignIn) => self.ask_web_sign_in(&to),
            Decision::Hold(Wait::Permission) => self.ask_permission(),
            Decision::Start(ways) => {
                let calm = self.calm(by_user, now);
                let (Some(calm), Some(account)) = (calm, self.list.by_name(&to).cloned()) else {
                    return;
                };
                let plan = moves::Plan {
                    to: account,
                    ways,
                    by_user,
                    stay: web && Some(to.as_str()) == active && seat != cic::Seat::Other,
                    theirs: seat == cic::Seat::Other,
                    calm,
                    late: (now - owed_ms).abs() > PATIENCE_MS,
                    hands: self.hands.moves.clone(),
                };
                if moves::start(&self.web, &self.paths, plan, now).is_ok() {
                    // Written at once: a service that stops now puts claude.ai back at its next start.
                    self.keep();
                }
            }
            _ => {}
        }
    }

    /// The user asks for Claude in Chrome on `to`, wherever Claude Code is. The answer: {"mode": "auto"} when
    /// it goes there now, "guided" when they have to press in its page themselves (the accessibility cannot work
    /// on this computer), "waits" with why (`Wait`) otherwise: it goes there once that is there.
    pub(super) fn move_cic(&mut self, to: &str) -> anyhow::Result<Value> {
        anyhow::ensure!(self.list.by_name(to).is_some(), "unknown account");
        let (now, active) = (now_ms(), self.active());
        let guided = {
            let mut hub = self.web.lock().unwrap();
            anyhow::ensure!(
                !hub.cic_flow.as_ref().is_some_and(crate::web::moving),
                "Claude in Chrome is already being moved"
            );
            // They may be asked about it again.
            hub.keep_cic(&self.paths, |k| {
                k.asked = Some(to.to_string());
                k.told.remove(to);
            });
            hub.cic_pending = Some(Pending::new(to, now));
            hub.connected(now) && !hub.devtools && hub.a11y_state == "unsupported"
        };
        if guided {
            return self.guide_cic(to, now);
        }
        self.cic_drive(active.as_deref(), now);
        let hub = self.web.lock().unwrap();
        Ok(match (&hub.cic_flow, hub.cic_hold) {
            (Some(f), _) if crate::web::moving(f) => json!({"mode": "auto"}),
            (_, Some(w)) => json!({"mode": "waits", "why": w}),
            // On it already, or behind what has the browser now.
            _ => json!({"mode": "auto"}),
        })
    }

    fn guide_cic(&mut self, to: &str, now: i64) -> anyhow::Result<Value> {
        let account = self.list.by_name(to).cloned();
        let plan = moves::Plan {
            to: account.ok_or_else(|| anyhow::anyhow!("unknown account"))?,
            ways: vec![],
            by_user: true,
            stay: false,
            theirs: false,
            calm: false,
            late: true,
            hands: self.hands.moves.clone(),
        };
        moves::start(&self.web, &self.paths, plan, now)?;
        self.keep();
        Ok(json!({"mode": "guided"}))
    }

    /// Only the user grants it: asked once per version (not when Claude in Chrome is not installed), with
    /// macOS's own prompt; the move runs once it is granted (`a11y_tick` sees it).
    fn ask_permission(&mut self) {
        let version = Some(env!("CARGO_PKG_VERSION").to_string());
        if self.permission_asked == version || !cfg!(target_os = "macos") {
            return;
        }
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

    /// claude.ai needs the user to sign `name` in, for itself or for Claude in Chrome: asked once, with a
    /// button that opens the sign-in (`sitting.rs`). What waits for it goes on by itself then.
    fn ask_web_sign_in(&mut self, name: &str) {
        let mut hub = self.web.lock().unwrap();
        if hub.cic.told.contains(name) {
            return;
        }
        hub.keep_cic(&self.paths, |k| {
            k.told.insert(name.to_string());
        });
        drop(hub);
        self.event("web.ask", json!({"account": name}));
        let lang = self.lang();
        let body = tr(&lang, "web_sign_in_body").replace("{a}", &self.label(name));
        self.put_question(Question {
            title: tr(&lang, "cic_sign_in_title"),
            // Only Linux's notifications take a click here.
            body: if cfg!(target_os = "linux") {
                body
            } else {
                format!("{body} {}", tr(&lang, "ask_where"))
            },
            button: tr(&lang, "ask_action"),
            account: Some(name.to_string()),
        });
    }

    /// A move of Claude in Chrome failed (what it owes now was updated by `WebHub::end_cic`). claude.ai wants a
    /// more recent sign-in before it lets it in: the session stays, which works for claude.ai itself, and
    /// serves nothing here before there is a new one.
    fn cic_failed(&mut self, data: &Value) {
        let Some(to) = data["account"].as_str().map(str::to_string) else {
            return;
        };
        if data["cause"] == "reauth" {
            let at = crate::web::seen(&self.paths, &to).and_then(|s| s.sign_in.at_ms);
            crate::web::note(&self.paths, &to, at, |s| s.old_ms = Some(now_ms()));
        }
        if data["cause"] == "reauth" || data["cause"] == "sign_in" {
            self.ask_web_sign_in(&to);
        }
    }

    pub(super) fn web_view(&self) -> Value {
        let hub = self.web.lock().unwrap();
        let sessions: Vec<&str> = self
            .list
            .accounts
            .iter()
            .filter(|a| crate::web::has_for(&self.paths, &a.name, hub.client.as_deref()))
            .map(|a| a.name.as_str())
            .collect();
        json!({"connected": hub.connected(now_ms()), "browser": hub.browser, "version": hub.version,
            "cic_account": hub.cic.account, "cic_out": hub.cic.out, "cic_flow": hub.cic_flow, "cdp": cdp_state(&hub), "a11y": hub.a11y_state,
            "cic_pending": hub.cic_pending, "cic_hold": hub.cic_hold, "cic_follows_site": hub.cic.follows_site,
            "web_pending": hub.web_pending, "web_hold": hub.web_hold,
            "account": hub.account, "unknown_email": hub.unknown_email, "last_error": hub.last_error,
            "pending": !hub.queue.is_empty(), "sessions": sessions, "elsewhere": hub.elsewhere(now_ms()),
            "extension_dir": crate::platform::extension_dir().map(|p| p.display().to_string())})
    }

    /// What the browser side noted (the Connector, the Claude in Chrome moves, the sign-in
    /// renewals): acted on, then logged.
    pub(super) fn take_web_notes(&mut self) {
        let notes: Vec<(String, Value)> = self.web.lock().unwrap().notes.drain(..).collect();
        for (kind, data) in notes {
            if kind == "cic.failed" {
                self.cic_failed(&data);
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
                    (
                        tr(&lang, "art_title"),
                        tr(&lang, "art_body")
                            .replace("{n}", &n.to_string())
                            .replace("{a}", &self.label(&to)),
                    )
                };
                self.notify(&title, &body, false);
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
