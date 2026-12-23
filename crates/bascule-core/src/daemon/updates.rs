//! Updates: release checks, automatic installs, and the Claude Code mod kept at this version.

use super::strings::tr;
use super::{app_running, Daemon, EntryState, UPDATE_HOLD_MS};
use crate::alive;
use crate::observe::{log, now_ms};
use crate::sync::{Mutex, Raised};
use crate::update::{self, Attempt, Cause, Ended, Outcome, Package, UpdateState, Waits};
use serde_json::{json, Value};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// How often the updates are looked at.
const TICK: Duration = Duration::from_secs(15);
/// What GitHub said longer ago than this is asked again before an install: a release that was
/// taken back since is not installed.
const FRESH_MS: i64 = 2 * 60_000;
/// An update waits for the window to be left alone for this long, and an hour at most.
const WINDOW_PAUSE: Duration = Duration::from_secs(5 * 60);
const WINDOW_HOLD_MS: i64 = 3600 * 1000;
/// Something that has been under way for a day is stuck, not under way.
const STUCK_MS: i64 = 24 * 3600 * 1000;

/// A moment, on both clocks: the computer's jumps when it is set, the other one stops while the
/// computer sleeps. A pause is over when either says so.
struct Since {
    wall_ms: i64,
    at: Instant,
}

impl Since {
    fn now() -> Since {
        Since {
            wall_ms: now_ms(),
            at: Instant::now(),
        }
    }
    fn past(&self, d: Duration) -> bool {
        self.at.elapsed() >= d || now_ms() - self.wall_ms >= d.as_millis() as i64
    }
}

/// A release being downloaded (`result` is None), or ready to install.
#[derive(Default)]
struct Download {
    version: String,
    result: Option<Result<Package, (String, Cause)>>,
}

/// What an update that is due does.
enum Wait {
    No,
    Yes,
    /// What it waits for has been there for too long to be under way.
    LongEnough(&'static str),
}

/// What the service follows of its own updates.
pub(super) struct Updates {
    started: Instant,
    /// A check of the releases is running; when the last one started.
    checking: Arc<AtomicBool>,
    checked: Option<Since>,
    ticked: Option<Instant>,
    download: Arc<Mutex<Option<Download>>>,
    /// The version someone asked for (the « Update » button).
    asked: Option<String>,
    /// What was done of the version's trial: this run counted (`update::proved`), the programs of
    /// the version before no longer kept.
    proved: bool,
    kept_no_more: bool,
    /// The last failure, when it could not be written (a full disk).
    unsaved: Option<Attempt>,
    /// This machine's part of the time releases are taken in (`update::share_ms`).
    key: Option<String>,
}

impl Default for Updates {
    fn default() -> Self {
        Updates {
            started: Instant::now(),
            checking: Default::default(),
            checked: None,
            ticked: None,
            download: Default::default(),
            asked: None,
            proved: false,
            kept_no_more: false,
            unsaved: None,
            key: None,
        }
    }
}

impl Updates {
    /// How long this service has run.
    pub(super) fn lived(&self) -> Duration {
        self.started.elapsed()
    }

    #[cfg(test)]
    pub(super) fn pretend_checking(&self) {
        self.checking
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The installer's thread ended by a panic: what waited for the update goes on.
struct InstallEnds(Arc<Mutex<UpdateState>>);

impl Drop for InstallEnds {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.lock().unwrap().installing = None;
        }
    }
}

/// The title and the text of what is said of an update (`update_failed`, `update_no_room`,
/// `update_behind`, `update_back`).
pub fn update_words(lang: &str, key: &str, a: &Attempt) -> (String, String) {
    let fill = |k: String| tr(lang, &k).replace("{v}", &a.to).replace("{p}", &a.from);
    (fill(format!("{key}_title")), fill(format!("{key}_body")))
}

impl Daemon {
    /// Releases: checked at start, then every hour (a laptop that slept all night checks as soon as
    /// it wakes), sooner when GitHub did not answer; in the background.
    pub(super) fn update_tick(&mut self) {
        let silent = self.updates.lock().unwrap().silent;
        let wait = update::next_check(silent);
        if self.settings.check_updates && self.upd.checked.as_ref().is_none_or(|c| c.past(wait)) {
            self.look_for_updates();
        }
    }

    fn look_for_updates(&mut self) {
        let Some(raised) = Raised::take(&self.upd.checking) else {
            return;
        };
        self.upd.checked = Some(Since::now());
        let (updates, paths) = (self.updates.clone(), self.paths.clone());
        let _ = alive::spawn("release check", move || {
            let _raised = raised;
            let st = update::check(VERSION);
            let (before, after, error) = {
                let mut g = updates.lock().unwrap();
                let before = g.silent;
                g.refresh(st);
                (before, g.silent, g.error.clone())
            };
            // A network that comes back within minutes is not worth a line.
            const SAID: u32 = 4;
            if after == SAID {
                log(&paths, "update.check_failed", json!({"error": error}));
            } else if before >= SAID && after == 0 {
                log(&paths, "update.check_works", json!({}));
            }
        });
    }

    /// At start: what the last update that failed left to say. The one that started this version
    /// is followed until the installer has made sure of it (`auto_update_tick`).
    pub(super) fn update_start(&mut self) {
        self.updates.lock().unwrap().source = update::from_source(VERSION);
        self.update_start_on(VERSION);
    }

    pub(super) fn update_start_on(&mut self, current: &str) {
        let Some(a) = update::load_attempt(&self.paths).filter(|a| a.failed.is_some()) else {
            return;
        };
        if update::newer(&a.to, current) {
            self.show_failure(&a);
        } else if self.whole(current) {
            // Moot: this version or a newer one runs. (One whose install was cut is tried again,
            // `update::due`.)
            update::forget_attempt(&self.paths);
        }
    }

    /// Automatic updates: a newer release the check found is downloaded while the service works
    /// as usual, then installed once nothing is under way (`update_blocker`), by its installer.
    /// The « Update » button takes the same way, without the waits. An update under way is
    /// followed until the installer has made sure of the new version, or reported failed.
    pub(super) fn auto_update_tick(&mut self) {
        if self.upd.ticked.is_some_and(|t| t.elapsed() < TICK) {
            return;
        }
        self.upd.ticked = Some(Instant::now());
        self.follow_trial();
        if !self.follow_update(VERSION) {
            return;
        }
        let asked = self.upd.asked.clone();
        let alone = self.settings.check_updates && self.settings.auto_update;
        if self.observe_only || !(alone || asked.is_some()) || !update::installed_copy() {
            return;
        }
        let Some(to) = asked.clone().or_else(|| self.update_due()) else {
            return self.nothing_due();
        };
        let package = match self.package(&to) {
            None => return,
            Some(Ok(p)) => p,
            Some(Err((why, cause))) => {
                let a =
                    update::attempt(self.last_attempt().as_ref(), &to, asked.is_none(), now_ms());
                return self.update_failed(a, why, cause);
            }
        };
        let mut despite = None;
        if asked.is_none() {
            match self.update_goes(&to) {
                None => return,
                Some(what) => despite = what,
            }
        }
        self.withdraw_stale_resumes(&to);
        let a = match update::begin(&self.paths, &to, asked.is_none()) {
            Ok(a) => a,
            // Nothing can be written: the disk is full.
            Err(e) => {
                let a =
                    update::attempt(self.last_attempt().as_ref(), &to, asked.is_none(), now_ms());
                return self.update_failed(a, format!("{e:#}"), Cause::Room);
            }
        };
        self.upd.asked = None;
        self.upd.unsaved = None;
        {
            let mut g = self.updates.lock().unwrap();
            g.installing = Some(a.to.clone());
            g.waits = None;
        }
        let mut said = json!({"from": a.from, "to": a.to});
        if let Some(what) = despite {
            said["waited_enough_for"] = json!(what);
        }
        self.event("update.installing", said);
        // The window shows it before the installer closes it.
        self.publish();
        let (paths, open_window) = (self.paths.clone(), app_running(&self.paths));
        // Not started, or stopped by a panic: nothing is installing, and the version is due again
        // once the attempt counts as failed (`update::outcome`).
        let ends = InstallEnds(self.updates.clone());
        let started = alive::spawn("update", move || {
            let _ends = ends;
            update::install(&paths, &package, open_window, asked.is_some());
        });
        if started.is_err() {
            self.updates.lock().unwrap().installing = None;
        }
    }

    /// The update under way, or the last one that failed.
    fn last_attempt(&self) -> Option<Attempt> {
        let unsaved = self.upd.unsaved.clone();
        unsaved.or_else(|| update::load_attempt(&self.paths))
    }

    /// Nothing to install: what was being prepared is dropped, and so is the failure of a release
    /// that is no longer offered.
    fn nothing_due(&mut self) {
        *self.upd.download.lock().unwrap() = None;
        let mut g = self.updates.lock().unwrap();
        g.waits = None;
        if !g.available && g.error.is_none() && g.failed.as_ref().is_some_and(|a| !a.back) {
            g.failed = None;
            update::forget_attempt(&self.paths);
        }
    }

    fn update_due(&mut self) -> Option<String> {
        let home = self.paths.home.clone();
        let key = self.upd.key.get_or_insert_with(|| {
            let key = crate::platform::machine_key(&home);
            if key.is_empty() {
                crate::platform::random_key()
            } else {
                key
            }
        });
        let key = key.clone();
        let st = self.updates.lock().unwrap().clone();
        let last = self.last_attempt();
        update::due(
            &st,
            &update::Here {
                last: last.as_ref(),
                bad: &update::bad_versions(&self.paths),
                whole: self.whole(VERSION),
                share_ms: update::share_ms(&key, st.latest.as_deref().unwrap_or_default()),
                now_ms: now_ms(),
            },
        )
    }

    /// The files of version `to`, or why they could not be had; None while they are downloaded.
    fn package(&self, to: &str) -> Option<Result<Package, (String, Cause)>> {
        let mut g = self.upd.download.lock().unwrap();
        if let Some(d) = g.as_ref().filter(|d| d.version == to) {
            match &d.result {
                None => return None,
                Some(Ok(p)) if p.archive.is_file() && p.installer.is_file() => {
                    return Some(Ok(p.clone()))
                }
                Some(Ok(_)) => {}
                Some(Err(_)) => return g.take().and_then(|d| d.result),
            }
        }
        *g = Some(Download {
            version: to.to_string(),
            result: None,
        });
        let (download, paths, to) = (
            self.upd.download.clone(),
            self.paths.clone(),
            to.to_string(),
        );
        let started = alive::spawn("release download", move || {
            // A panic is a download that failed: the update would wait for it for ever.
            let r = std::panic::catch_unwind(|| update::fetch(&paths, &to)).unwrap_or_else(|_| {
                Err(("the download stopped on an error".into(), Cause::Install))
            });
            let mut g = download.lock().unwrap();
            // Nobody waits for it any more when another version came meanwhile.
            if let Some(d) = g.as_mut().filter(|d| d.version == to) {
                d.result = Some(r);
            }
        });
        if started.is_err() {
            *g = None;
        }
        None
    }

    /// Whether everything installed is of version `current` (nothing is known of the files around
    /// a program that runs from elsewhere: a build, a test).
    fn whole(&self, current: &str) -> bool {
        !update::installed_copy() || update::whole(current)
    }

    /// Whether the update that is due, downloaded, is installed now, and despite what, when what it
    /// waits for has been there for too long.
    pub(super) fn update_goes(&mut self, to: &str) -> Option<Option<&'static str>> {
        let despite = match self.update_waits(to) {
            Wait::Yes => return None,
            Wait::No => None,
            Wait::LongEnough(what) => Some(what),
        };
        // A release taken back since GitHub's last answer is not installed: asked once more.
        let answered = self.updates.lock().unwrap().answered_at.unwrap_or(0);
        if to != VERSION && !(0..FRESH_MS).contains(&(now_ms() - answered)) {
            if self.upd.checked.as_ref().is_none_or(|c| c.past(TICK * 4)) {
                self.look_for_updates();
            }
            return None;
        }
        Some(despite)
    }

    #[cfg(test)]
    pub(super) fn update_must_wait(&mut self, to: &str) -> bool {
        matches!(self.update_waits(to), Wait::Yes)
    }

    /// Whether an update that is due must wait: what for is said each time it changes.
    fn update_waits(&mut self, to: &str) -> Wait {
        let now = now_ms();
        let blocker = self.update_blocker();
        let known = self.updates.lock().unwrap().waits.clone();
        let since = known
            .as_ref()
            .filter(|w| Some(w.r#for) == blocker)
            .map_or(now, |w| w.since_ms);
        let limit = match blocker {
            Some("window") => WINDOW_HOLD_MS,
            // Those that end by themselves or with their own limit are waited for.
            Some("resume" | "sign_in") => i64::MAX,
            _ => STUCK_MS,
        };
        let Some(what) = blocker else {
            return Wait::No;
        };
        if now - since >= limit {
            return Wait::LongEnough(what);
        }
        if known.is_none_or(|w| w.r#for != what) {
            log(&self.paths, "update.waits", json!({"to": to, "for": what}));
        }
        self.updates.lock().unwrap().waits = Some(Waits {
            to: to.to_string(),
            r#for: what,
            since_ms: since,
        });
        Wait::Yes
    }

    /// The service has lasted: its version has passed one more test of its trial.
    fn follow_trial(&mut self) {
        if !self.upd.proved && self.upd.lived() >= update::PROVEN {
            self.upd.proved = true;
            if update::installed_copy() {
                update::proved(&self.paths);
            }
        }
        if !self.upd.kept_no_more && self.upd.lived() >= update::KEPT {
            self.upd.kept_no_more = true;
            if update::installed_copy() {
                update::end_trial(&self.paths);
            }
        }
    }

    /// The update under way, seen from version `current`: installed, failed, or still running
    /// (false).
    pub(super) fn follow_update(&mut self, current: &str) -> bool {
        let Some(a) = self.last_attempt().filter(|a| a.failed.is_none()) else {
            return true;
        };
        let ended = Ended::read(&self.paths);
        let (lived, whole) = (self.upd.lived(), self.whole(current));
        match update::outcome(&a, current, ended.as_ref(), lived, whole, now_ms()) {
            Outcome::Running => return false,
            Outcome::Installed => self.update_installed(a, current),
            Outcome::Failed(why, cause) => self.update_failed(a, why, cause),
        }
        true
    }

    fn update_installed(&mut self, a: Attempt, current: &str) {
        update::forget_attempt(&self.paths);
        update::clear(&self.paths);
        let again = a.repairs();
        let done = Attempt {
            to: current.into(),
            at_ms: now_ms(),
            ..a
        };
        self.event(
            if again {
                "update.repaired"
            } else {
                "update.installed"
            },
            json!({"from": done.from, "to": done.to, "auto": done.auto}),
        );
        let mut g = self.updates.lock().unwrap();
        g.installing = None;
        g.failed = None;
        if !again {
            g.installed = Some(done);
        }
    }

    fn update_failed(&mut self, mut a: Attempt, why: String, cause: Cause) {
        self.upd.asked = None;
        *self.upd.download.lock().unwrap() = None;
        update::clear(&self.paths);
        a.fail(why, cause, now_ms());
        let word = a.tell(now_ms());
        self.upd.unsaved = update::save_attempt(&self.paths, &a)
            .is_err()
            .then(|| a.clone());
        let said = json!({"to": a.to, "why": a.failed, "auto": a.auto, "again_ms": a.again_ms,
            "log": update::log_file(&self.paths)});
        self.updates.lock().unwrap().installing = None;
        if a.repairs() {
            // The version runs: nothing to say of it but in the file.
            log(&self.paths, "update.repair_failed", said);
        } else if cause == Cause::Network && a.auto && word.is_none() {
            // Tried again within minutes: a line in the file is enough.
            log(&self.paths, "update.cut", said);
        } else {
            self.event("update.failed", said);
            self.show_failure(&a);
        }
        if let Some(key) = word {
            let (title, body) = update_words(&self.lang(), key, &a);
            self.notify(&title, &body, true);
        }
        self.publish();
    }

    fn show_failure(&self, a: &Attempt) {
        self.updates.lock().unwrap().failed = Some(a.clone());
    }

    /// The « Update » button: install `version` (the latest when none is named) as an automatic
    /// update does, without its waits.
    pub(super) fn update_asked(&mut self, version: Option<String>) -> anyhow::Result<Value> {
        let latest = self.updates.lock().unwrap().latest.clone();
        let to = version
            .or(latest)
            .filter(|v| update::parse_version(v).is_some());
        let to = to.ok_or_else(|| anyhow::anyhow!("which version?"))?;
        anyhow::ensure!(
            update::installed_copy() && !self.observe_only,
            "this copy of Claude Bascule was not put here by its installer: it does not update itself"
        );
        let under_way = self.last_attempt().is_some_and(|a| a.failed.is_none());
        anyhow::ensure!(!under_way, "an update is already being installed");
        let to = to.trim_start_matches('v').to_string();
        self.updates.lock().unwrap().installing = Some(to.clone());
        self.upd.asked = Some(to);
        self.upd.ticked = None;
        self.publish();
        Ok(json!({"started": true}))
    }

    /// What an automatic update waits for. Installing stops the service and the window, and with
    /// them a switch settling, a Claude in Chrome move, a resume (the sessions to resume, kept in
    /// memory), a sign-in (by hand or renewed), the Claude Code mod's install, or someone using the
    /// window.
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
        // The browser closes, and this service starts it again.
        if self.web.lock().unwrap().restarting {
            return Some("browser");
        }
        if self.mods.lock().unwrap().working {
            return Some("claude_mod");
        }
        // A sign-in by hand, or one Claude Bascule renews (`renew.rs`: its `claude auth login`
        // and claude.ai's account in the browser, put back when it ends), or a sitting, from the
        // moment its browser opens.
        if self.sitting.is_some()
            || self.opening.is_some()
            || self.login.lock().unwrap().is_some()
            || self.web.lock().unwrap().signing.busy().is_some()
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
        // Someone is using the window, which the update closes and opens again.
        if self
            .updates
            .lock()
            .unwrap()
            .used
            .is_some_and(|t| t.elapsed() < WINDOW_PAUSE)
        {
            return Some("window");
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
