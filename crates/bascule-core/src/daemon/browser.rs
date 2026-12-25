//! The browser: claude.ai and Claude in Chrome follow each switch, and its notes are acted on. What is
//! decided is in `cic.rs`; what is owed and where everything is, in `WebHub::cic`, written as it changes.

use super::renewal::JUST_MS;
use super::strings::tr;
use super::Daemon;
use crate::alive;
use crate::cic::{self, Choice, Decision, Kept, Means, Move, Pending, Site, Situation, Wait};
use crate::observe::now_ms;
use crate::question::{Asks, Question};
use crate::web::moves;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// A move does not wait longer than this for a pause in what they do, when a session's call waits for it (45 s at
/// most, `control::browser_ready`).
const MANNERS_MS: i64 = 20_000;

impl Daemon {
    /// The settings: whether claude.ai and Claude in Chrome follow Claude Code.
    pub(super) fn follows(&self) -> (bool, bool) {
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
            (k.asked, k.web_asked, k.lost) = (None, None, None);
        });
        let (web, cic) = hub.cic.follow(settings, Some(to), now);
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

    /// Whether the claude.ai session saved for an account serves in the browser `client` (None: any): there, and
    /// recent enough for claude.ai to let Claude in Chrome in with it.
    pub(super) fn has_web_session(&self, name: &str, client: Option<&str>) -> bool {
        crate::web::has_for(&self.paths, name, client)
            && crate::web::saved(&self.paths, name).is_some_and(|s| s.sign_in.old_ms.is_none())
    }

    /// An account they were asked to sign in to is not waited for once its session is there.
    fn sessions_found(&self, k: &mut Kept) {
        let client = k.client.clone();
        let has = |n: &String| self.has_web_session(n, client.as_deref());
        k.sign_in_told.retain(|n| !has(n));
    }

    /// An import may have brought back a claude.ai session the user was asked for.
    pub(super) fn sessions_restored(&mut self) {
        let mut hub = self.web.lock().unwrap();
        hub.keep_cic(&self.paths, |k| self.sessions_found(k));
    }

    /// A move the user makes in part waits for them at most 10 minutes (one Claude Bascule drives has
    /// deadlines of its own at each step), and half an hour once claude.ai asked for them (`WebHub::checks`); an
    /// outcome shows 30 s.
    pub(super) fn cic_tick(&mut self) {
        let mut hub = self.web.lock().unwrap();
        let now = now_ms();
        let Some(f) = hub.cic_flow.as_ref() else {
            return;
        };
        let limit = match f.mode.as_str() {
            _ if f.checked => 2_100_000,
            "auto" => 1_200_000,
            _ => 660_000,
        };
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
            if client.is_some() && client != hub.cic.client {
                hub.keep_cic(&self.paths, |k| {
                    k.in_browser(client.as_deref());
                    // Asked for in another browser, it may have its session in this one.
                    self.sessions_found(k);
                });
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

    /// Whether claude.ai, about to change, has to mind somebody who is at the computer; None: they may be back
    /// since the last look, and the next turn says.
    fn calm(&mut self, by_user: bool, now: i64) -> Option<bool> {
        if by_user {
            return Some(false);
        }
        self.somebody(now, JUST_MS)
    }

    /// Something else has the browser, or claude.ai goes back first.
    pub(super) fn browser_taken(&self, hub: &crate::web::WebHub, now: i64) -> bool {
        Self::browser_busy(hub)
            || (hub.renew_back.is_some() && hub.connected(now))
            || self.sitting.is_some()
            || self.opening.is_some()
    }

    /// claude.ai follows Claude Code (`cic::site`), or goes where the user asked.
    fn web_drive(&mut self, active: Option<&str>, now: i64) {
        let settings = self.follows();
        let folder = crate::web::folder_version();
        let mut hub = self.web.lock().unwrap();
        let (web, _) = hub.cic.follow(settings, active, now);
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
            reach: hub.settled(now, folder.as_deref()),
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
                        k.account = Some(to.clone());
                        (k.out, k.other, k.guessed) = (false, false, true);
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
                crate::web::go(&self.web, &self.paths, a, calm);
            }
        }
    }

    /// Claude in Chrome follows Claude Code's account with nothing asked of the user
    /// (`cic::decide`): a move runs as soon as everything is there, a failed one is tried again later
    /// and later. Only what needs the user is asked, once: the Accessibility permission on macOS, and a
    /// claude.ai session of the account.
    fn cic_drive(&mut self, active: Option<&str>, now: i64) {
        let settings = self.follows();
        let folder = crate::web::folder_version();
        let mut hub = self.web.lock().unwrap();
        let (web, cic) = hub.cic.follow(settings, active, now);
        let (kept, pending) = (hub.cic.clone(), hub.cic_pending.clone());
        let (access, seat) = (hub.a11y_state.clone(), hub.seat());
        let mut s = Situation {
            now_ms: now,
            follow: cic && !kept.by_hand(active),
            asked: kept.asked.as_deref(),
            active,
            // Where it follows claude.ai, a move costs nothing in it, but takes claude.ai along for good.
            wanted: kept.used(now) || (kept.follows_site && web),
            on: kept.on(),
            seen: kept.seen(),
            busy: self.browser_taken(&hub, now),
            means: Means {
                // It has said whose account claude.ai is on: theirs, outside the list, is never taken.
                extension: hub.settled(now, folder.as_deref()) && hub.can(crate::web::MOVE),
                access: access == "ready",
            },
            access: &access,
            installed: hub.cic_here,
            check: false,
            has_session: false,
            theirs: kept.follows_site && seat == cic::Seat::Other,
            tried: false,
            pending: pending.as_ref(),
        };
        let Some(to) = s.target().map(str::to_string) else {
            (hub.cic_pending, hub.cic_hold) = (None, None);
            // It does not follow any more: nobody is waited for.
            if active.is_some() && kept.check.is_some() {
                hub.keep_cic(&self.paths, |k| k.check = None);
            }
            return;
        };
        // Another switch begins afresh.
        if kept.check.as_ref().is_some_and(|c| *c != to) {
            hub.keep_cic(&self.paths, |k| k.check = None);
        }
        s.check = kept.check.as_ref() == Some(&to);
        // Left signed out, it has nothing more to lose.
        s.tried = !kept.out && kept.gave_up(&to);
        // One they were asked about waits for them, whatever is saved for it.
        s.has_session = !kept.sign_in_told.contains(&to)
            && crate::web::has_for(&self.paths, &to, hub.client.as_deref());
        let decision = cic::decide(&s);
        let by_user = kept.asked.is_some();
        if matches!(decision, Decision::Hold(_) | Decision::Start) {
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
            Decision::Start => None,
        };
        // That no session needs it is no news.
        let says =
            |w: &Wait| *w != Wait::Unused && hub.cic_pending.as_mut().is_some_and(|p| p.says(*w));
        let new = hold.filter(says);
        // What it waited for shows until the new try begins, or says better.
        if decision != Decision::Start {
            hub.cic_hold = hold;
        }
        let pressing = hub.pressing(now);
        drop(hub);
        if let Some(w) = new {
            self.event("cic.hold", json!({"account": to, "hold": w}));
        }
        match decision {
            Decision::Hold(Wait::SignIn) => self.ask_web_sign_in(&to),
            Decision::Hold(Wait::Permission) => self.ask_permission(),
            Decision::Hold(Wait::Unused) => self.look_for_use(&to),
            Decision::Start => {
                let Some(account) = self.list.by_name(&to).cloned() else {
                    return;
                };
                let plan = moves::Plan {
                    to: account,
                    guided: false,
                    by_user,
                    pressing: pressing.is_some(),
                    // Not where they put claude.ai since it followed.
                    stay: web
                        && Some(to.as_str()) == active
                        && seat != cic::Seat::Other
                        && (kept.web_for.as_deref() != active || seat == cic::Seat::On(to.clone())),
                    theirs: seat == cic::Seat::Other,
                    // A session that waits is given its turn after a moment, whatever they are at.
                    calm: !by_user && pressing.is_none_or(|ms| ms <= MANNERS_MS),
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
            // Its page is open, and waits for them: it comes to the front.
            if (hub.cic_flow.as_ref()).is_some_and(|f| f.stage == "check" && f.to == to) {
                hub.push(json!({"type": "move_show"}));
                return Ok(json!({"mode": "auto"}));
            }
            anyhow::ensure!(
                !hub.cic_flow.as_ref().is_some_and(crate::web::moving),
                "Claude in Chrome is already being moved"
            );
            // They may be asked about it again.
            hub.keep_cic(&self.paths, |k| {
                k.asked = Some(to.to_string());
                k.sign_in_told.remove(to);
                k.lost = None;
            });
            hub.cic_pending = Some(Pending::asked_for(to, now));
            let never = crate::a11y::is_missing(&hub.a11y_state) || hub.a11y_state == "unsupported";
            hub.connected(now) && never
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
            guided: true,
            by_user: true,
            pressing: false,
            stay: false,
            theirs: false,
            calm: false,
            hands: self.hands.moves.clone(),
        };
        moves::start(&self.web, &self.paths, plan, now)?;
        self.keep();
        Ok(json!({"mode": "guided"}))
    }

    /// Only the user grants it: asked once per version (not when Claude in Chrome is not installed), with
    /// macOS's own prompt; the move runs once it is granted (`reach_tick` sees it).
    fn ask_permission(&mut self) {
        let version = Some(env!("CARGO_PKG_VERSION").to_string());
        if self.permission_asked == version || !cfg!(target_os = "macos") {
            return;
        }
        self.permission_asked = version;
        if crate::pages::cic_installed() == Some(false) {
            return;
        }
        let lang = self.lang();
        self.notify_you(
            &tr(&lang, "cic_permission_title"),
            &tr(&lang, "cic_permission_body"),
            true,
        );
        let _ = alive::spawn("permission", || {
            let _ = crate::a11y::prepare(None);
        });
    }

    /// claude.ai needs the user to sign `name` in, for itself or for Claude in Chrome: asked once, with a
    /// button that opens the sign-in (`sitting.rs`). What waits for it goes on by itself then.
    pub(super) fn ask_web_sign_in(&mut self, name: &str) {
        let mut hub = self.web.lock().unwrap();
        if hub.cic.sign_in_told.contains(name) {
            return;
        }
        hub.keep_cic(&self.paths, |k| {
            k.sign_in_told.insert(name.to_string());
        });
        drop(hub);
        self.event("web.ask", json!({"account": name}));
        let lang = self.lang();
        let body = self.about_browser(&tr(&lang, "web_sign_in_body"), name);
        self.put_question(Question {
            title: tr(&lang, "cic_sign_in_title"),
            // Only Linux's notifications take a click here.
            body: if cfg!(target_os = "linux") {
                body
            } else {
                format!("{body} {}", tr(&lang, "web_ask_where"))
            },
            button: tr(&lang, "ask_action"),
            asks: Asks::OneSignIn {
                account: name.to_string(),
            },
        });
    }

    /// claude.ai asked for a check that a person is there, on the way to `to`. Its page is open, and the button brings
    /// it to the front; or nobody answered (`words`), and it opens it again, for them to press the consent.
    pub(super) fn ask_check(&mut self, to: &str, words: &str) {
        let lang = self.lang();
        let body = self.about_browser(&tr(&lang, words), to);
        self.put_question(Question {
            title: tr(&lang, "cic_check_title"),
            // Only Linux's notifications take a click here.
            body: if cfg!(target_os = "linux") {
                body
            } else {
                format!("{body} {}", tr(&lang, "cic_check_where"))
            },
            button: tr(&lang, "cic_check_go"),
            asks: Asks::Check {
                account: to.to_string(),
            },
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
            let at = crate::web::saved(&self.paths, &to).and_then(|s| s.sign_in.at_ms);
            crate::web::note(&self.paths, &to, at, |s| s.old_ms = Some(now_ms()));
        }
        if data["cause"] == "reauth" || data["cause"] == "sign_in" {
            self.ask_web_sign_in(&to);
            return;
        }
        // claude.ai's check that a person is there showed, and whatever ended the move then, it waits for them.
        let check = self.web.lock().unwrap().cic.check.clone();
        if check.as_ref() == Some(&to) {
            self.ask_check(&to, "cic_check_ask");
            return;
        }
        // It is not tried again by itself from now on: said as that begins.
        let kept = self.web.lock().unwrap().cic.clone();
        let Some(on) = kept.account.as_ref().filter(|_| kept.gave_up(&to)) else {
            return;
        };
        let lang = self.lang();
        self.notify_you(
            &self.about_browser(&tr(&lang, "cic_stayed_title"), on),
            &self.about_browser(&tr(&lang, "cic_stayed_body"), &to),
            true,
        );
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

    /// The browser Claude Bascule works with: its id and its name, for what is asked of the user.
    /// Looked up again now and then: installing one is rare.
    pub(super) fn browser(&self) -> Option<(String, String)> {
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
            "cic_account": hub.cic.account, "cic_follows_site": hub.cic.follows_site, "cic_out": hub.cic.out, "cic_flow": hub.cic_flow, "a11y": hub.a11y_state,
            "a11y_error": hub.a11y_error, "developer_off": hub.developer_off, "restarting": hub.restarting,
            "web_pending": hub.web_pending, "web_hold": hub.web_hold,
            "cic_pending": hub.cic_pending, "cic_hold": hub.cic_hold, "asked": hub.cic.sign_in_told,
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
            if kind == "cic.check" {
                let to = data["account"].as_str().unwrap_or_default().to_string();
                self.ask_check(&to, "cic_check_body");
            }
            if kind == "cic.signed_out" && data["by_user"] != true {
                self.tell_cost(data["account"].as_str().unwrap_or_default());
            }
            // The sign-ins an import had left aside are in place, or are no good (`imports_tick`).
            if kind == "accounts.settled" {
                let brought = data["accounts"].as_array().into_iter().flatten();
                let names: Vec<String> = brought
                    .filter(|i| i["cli"] != "retired" && i["cli"] != "not_theirs")
                    .filter_map(|i| i["name"].as_str().map(str::to_string))
                    .collect();
                self.imported(&names, Default::default());
            }
            if kind == "browser.restarted" {
                self.browser_restarted();
            }
            if kind == "browser.restart_failed" {
                self.restart_failed(&data);
            }
            if kind == "cic.switched" {
                self.reach_done("restart");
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
            self.event(&kind, data);
        }
    }
}
