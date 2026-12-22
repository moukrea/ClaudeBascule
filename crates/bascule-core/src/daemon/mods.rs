//! The Claude Code mod itself: installed by the service, kept at this version, loaded by the
//! sessions already open. `crate::claude_mod` decides and runs Claude Code's CLI.

use super::strings::tr;
use super::Daemon;
use crate::claude_mod::{self, Session};
use crate::observe::{log, now_ms};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// A session is idle for this long before it is asked to load a newer mod.
const RELOAD_IDLE_MS: i64 = 60_000;
/// One that did not is asked again after this.
const RELOAD_AGAIN_MS: i64 = 3_600_000;

/// Whether an open session is asked to load the mod's files again: they are of another version
/// than the one it runs, it does nothing, and nothing of its own waits (`entry`). `asked`: the
/// version it was last asked for, and when.
pub(super) fn should_reload(
    s: &Session,
    version: &str,
    entry: bool,
    asked: Option<&(String, i64)>,
    now: i64,
) -> bool {
    let asked = asked.is_some_and(|(v, at)| v == version && now - at < RELOAD_AGAIN_MS);
    s.interactive
        && !s.older_mod()
        && s.mod_version.as_deref() != Some(version)
        && s.status == "idle"
        && now - s.status_ms >= RELOAD_IDLE_MS
        && !s.hit_limit()
        && !entry
        && !asked
}

impl Daemon {
    /// Look at the mod in the background: at start, when Claude Code was installed or changed, and
    /// once a day.
    pub(super) fn look_after_mod(&mut self) {
        let minute = Duration::from_secs(60);
        if self.observe_only || self.claude_checked.is_some_and(|t| t.elapsed() < minute) {
            return;
        }
        self.claude_checked = Some(Instant::now());
        let (now, claude) = (now_ms(), crate::platform::claude_file());
        let day = 24 * 3_600_000;
        let seen = self.mod_looked.as_ref();
        if seen.is_some_and(|(at, file)| (0..day).contains(&(now - at)) && *file == claude) {
            return;
        }
        let Some(working) = claude_mod::working(&self.mods, Duration::ZERO) else {
            return;
        };
        self.mod_looked = Some((now, claude));
        let (paths, mods) = (self.paths.clone(), self.mods.clone());
        // Only a copy the installer put there installs things by itself, never a build under test.
        let may = crate::update::installed_copy();
        std::thread::spawn(move || {
            let _working = working;
            let (st, note) = claude_mod::look_after(&paths, may);
            log(&paths, "claude_mod.status", json!(st));
            if let Ok(mut hub) = mods.lock() {
                hub.status = Some(st);
                hub.notes.extend(note);
            }
        });
    }

    /// What a look at the mod has to say: in the journal, and to the person when it matters.
    pub(super) fn mod_note(&mut self, kind: &str, data: Value) {
        let (title, body) = match kind {
            "mod.install" if data["ok"] == true => ("mod_installed_title", "mod_installed_body"),
            "mod.install" => ("mod_refused_title", "mod_refused_body"),
            "claude_mod.broken" => ("mod_broken_title", "mod_broken_body"),
            _ => return self.event(kind, data),
        };
        let lang = self.lang();
        let why = data["error"].as_str().unwrap_or_default();
        let body = tr(&lang, body).replace("{e}", why);
        self.notify(&tr(&lang, title), &body, true);
        self.event(kind, data);
    }

    /// The sessions already open take the mod's files of this version once they are idle. After a
    /// removal they let go of it the same way (`control.rs`).
    pub(super) fn reload_sessions(&mut self) {
        let version = env!("CARGO_PKG_VERSION");
        let now = now_ms();
        let mut hub = self.mods.lock().unwrap();
        // Never files Claude Code would not load.
        let good = |s: &claude_mod::ModStatus| s.current && s.enabled && s.error.is_none();
        if self.observe_only || hub.working || !hub.status.as_ref().is_some_and(good) {
            return;
        }
        let due: Vec<String> = self
            .sessions
            .values()
            .filter(|s| {
                let entry = self.resume.contains_key(&s.session);
                should_reload(s, version, entry, self.mod_asked.get(&s.session), now)
            })
            .map(|s| s.session.clone())
            .collect();
        for id in due {
            log(&self.paths, "mod.reload", json!({"session": id}));
            hub.give(&id, json!({"type": "reload"}));
            self.mod_asked.insert(id, (version.to_string(), now));
        }
        let all = &self.sessions;
        self.mod_asked.retain(|k, _| all.contains_key(k));
    }
}
