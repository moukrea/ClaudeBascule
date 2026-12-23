//! Updates: release checks, automatic installs, and the Claude Code mod kept at this version.

use super::{app_running, Daemon, EntryState, UPDATE_HOLD_MS};
use crate::alive;
use crate::observe::{log, now_ms};
use crate::sync::{Mutex, Raised};
use crate::update::UpdateState;
use serde_json::json;
use std::sync::Arc;

/// The installer's thread ended by a panic: what waited for the update goes on.
struct InstallEnds(Arc<Mutex<UpdateState>>);

impl Drop for InstallEnds {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.lock().unwrap().installing = None;
        }
    }
}

impl Daemon {
    /// Releases: checked at start, then every hour of wall-clock time (a laptop that slept all
    /// night checks as soon as it wakes), in the background.
    pub(super) fn update_tick(&mut self) {
        if !self.settings.check_updates {
            return;
        }
        let now = now_ms();
        let last = self.updates.lock().unwrap().checked_at.unwrap_or(0);
        if now - last.max(self.update_tried_ms) < 3_600_000 {
            return;
        }
        let Some(busy) = Raised::take(&self.update_busy) else {
            return;
        };
        self.update_tried_ms = now;
        let updates = self.updates.clone();
        let _ = alive::spawn("release check", move || {
            let _busy = busy;
            let st = crate::update::check(env!("CARGO_PKG_VERSION"));
            updates.lock().unwrap().refresh(st);
        });
    }

    /// At start: the update that started this version (the service's own, or the « Update »
    /// button's) installed. The journal and the app say so.
    pub(super) fn update_start(&mut self) {
        self.update_start_on(env!("CARGO_PKG_VERSION"));
    }

    pub(super) fn update_start_on(&mut self, current: &str) {
        use crate::update::{self, Outcome};
        let Some(a) = update::load_attempt(&self.paths) else {
            return;
        };
        if update::outcome(&a, current, None, now_ms()) != Outcome::Installed {
            return;
        }
        let done = update::Attempt {
            to: current.into(),
            at_ms: now_ms(),
            failed: None,
            ..a
        };
        self.event(
            "update.installed",
            json!({"from": done.from, "to": done.to, "auto": done.auto}),
        );
        self.updates.lock().unwrap().installed = Some(done);
        let _ = std::fs::remove_file(update::attempt_file(&self.paths));
        let _ = std::fs::remove_file(update::exit_file(&self.paths));
    }

    /// Automatic updates: a newer release the check found is installed once nothing is under way
    /// (`update_blocker`), with the release's installer, as the « Update » button does. An update
    /// under way is followed until the service restarts on it, or reported failed.
    pub(super) fn auto_update_tick(&mut self) {
        use crate::update::{self, Outcome};
        let now = now_ms();
        if now - self.update_auto_ms < 15_000 {
            return;
        }
        self.update_auto_ms = now;
        let mut attempt = update::load_attempt(&self.paths);
        if let Some(a) = attempt.clone().filter(|a| a.failed.is_none()) {
            let exit = std::fs::read_to_string(update::exit_file(&self.paths)).ok();
            match update::outcome(&a, env!("CARGO_PKG_VERSION"), exit.as_deref(), now) {
                Outcome::Running => return,
                // An update from an older version than this one: done with.
                Outcome::Installed => {
                    let _ = std::fs::remove_file(update::attempt_file(&self.paths));
                    attempt = None;
                }
                Outcome::Failed(why) => {
                    self.event(
                        "update.failed",
                        json!({"to": a.to, "why": why, "auto": a.auto,
                            "log": update::log_file(&self.paths)}),
                    );
                    let failed = update::Attempt {
                        failed: Some(why),
                        ..a
                    };
                    let _ = update::save_attempt(&self.paths, &failed);
                    attempt = Some(failed);
                    self.updates.lock().unwrap().installing = None;
                    self.publish();
                }
            }
        }
        if !self.settings.check_updates
            || !self.settings.auto_update
            || self.observe_only
            || !update::installed_copy()
        {
            return;
        }
        let st = self.updates.lock().unwrap().clone();
        let Some(to) = update::due(&st, attempt.as_ref(), now) else {
            return;
        };
        if let Some(what) = self.update_blocker() {
            if self.update_waits != Some(what) {
                self.update_waits = Some(what);
                log(&self.paths, "update.waits", json!({"to": to, "for": what}));
            }
            return;
        }
        self.update_waits = None;
        self.withdraw_stale_resumes(&to);
        let a = match update::begin(&self.paths, &to, true) {
            Ok(a) => a,
            Err(e) => {
                log(
                    &self.paths,
                    "update.error",
                    json!({"to": to, "error": format!("{e:#}")}),
                );
                return;
            }
        };
        self.updates.lock().unwrap().installing = Some(a.to.clone());
        self.event("update.installing", json!({"from": a.from, "to": a.to}));
        // The window shows it before the installer closes it.
        self.publish();
        let (paths, open_window) = (self.paths.clone(), app_running(&self.paths));
        // Not started, or stopped by a panic: nothing is installing, and the version is due again
        // once the attempt counts as failed (`update::outcome`).
        let ends = InstallEnds(self.updates.clone());
        let started = alive::spawn("update", move || {
            let _ends = ends;
            update::install(&paths, &a.to, open_window);
        });
        if started.is_err() {
            self.updates.lock().unwrap().installing = None;
        }
    }

    /// What an automatic update waits for. Installing stops the service and the window, and with
    /// them a switch settling, a Claude in Chrome move, a resume (the sessions to resume, kept in
    /// memory), a sign-in (by hand or renewed), or the Claude Code mod's install.
    pub(super) fn update_blocker(&self) -> Option<&'static str> {
        let now = now_ms();
        let settle = (self.settings.collect_seconds as i64 + 60) * 1000;
        if self
            .last_switch
            .as_ref()
            .is_some_and(|s| now - s.at_ms < settle)
            || self.held_switch.is_some()
            || !self.rechecks.is_empty()
            || self.art.lock().unwrap().busy
        {
            return Some("switch");
        }
        // A resume under way holds the update; one waiting on the person or on an account, for
        // a day at most (`UPDATE_HOLD_MS`).
        if self.resume.values().any(|e| match e.state {
            EntryState::Resumed | EntryState::Failed => false,
            EntryState::Waiting | EntryState::Ready | EntryState::NeedsYou => {
                now - e.updated_ms < UPDATE_HOLD_MS
            }
            EntryState::Pending | EntryState::Sending | EntryState::Sent => true,
        }) {
            return Some("resume");
        }
        if self
            .web
            .lock()
            .unwrap()
            .cic_flow
            .as_ref()
            .is_some_and(crate::web::moving)
        {
            return Some("claude_in_chrome");
        }
        if self.mods.lock().unwrap().working {
            return Some("claude_mod");
        }
        // A sign-in by hand, or one Claude Bascule renews (`renew.rs`: its `claude auth login`
        // and claude.ai's account in the browser, put back when it ends).
        if self.login.lock().unwrap().is_some()
            || crate::login::busy().is_some()
            || self
                .web
                .lock()
                .unwrap()
                .renew_flow
                .as_ref()
                .is_some_and(crate::renew::running)
        {
            return Some("sign_in");
        }
        None
    }

    /// At start: an installed mod follows this version; then its status, for the app.
    pub(super) fn mod_start(&self) {
        let paths = self.paths.clone();
        let mods = self.mods.clone();
        let Some(working) = crate::claude_mod::working(&mods, std::time::Duration::ZERO) else {
            return;
        };
        let _ = alive::spawn("mod status", move || {
            let _working = working;
            let st = crate::claude_mod::sync(&paths);
            log(&paths, "claude_mod.status", json!(st));
            mods.lock().unwrap().status = Some(st);
        });
    }
}

#[cfg(test)]
mod guards {
    use super::*;

    /// A panic in the installer's thread: nothing is being installed any more, and what waited for it
    /// goes on. One that ends well leaves the word to the version it installed.
    #[test]
    fn an_install_that_stops_on_an_error_holds_nothing_back() {
        for (fails, left) in [(true, None), (false, Some("9.9.9".to_string()))] {
            let updates = Arc::new(Mutex::new(UpdateState::default()));
            updates.lock().unwrap().installing = Some("9.9.9".into());
            let ends = InstallEnds(updates.clone());
            let thread = std::thread::spawn(move || {
                let _ends = ends;
                assert!(!fails, "a bug");
            });
            assert_eq!(thread.join().is_err(), fails);
            assert_eq!(updates.lock().unwrap().installing, left);
        }
    }
}
