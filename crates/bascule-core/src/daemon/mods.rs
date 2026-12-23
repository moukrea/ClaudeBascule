//! The Claude Code mod itself: installed by the service, kept at this version, loaded by the
//! sessions already open. `crate::claude_mod` decides and runs Claude Code's CLI.

use super::strings::tr;
use super::Daemon;
use crate::claude_mod::{self, Session};
use crate::observe::{log, now_ms};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

/// A session is idle for this long before it is asked to load a newer mod.
const RELOAD_IDLE_MS: i64 = 60_000;
/// One that did not is asked again after this.
const RELOAD_AGAIN_MS: i64 = 3_600_000;

/// Whether an open session is asked to load the mod's files again: their code is not the one it
/// runs, it does nothing, and nothing of its own waits (`entry`). `asked`: the code it was last
/// asked for, and when.
pub(super) fn should_reload(
    s: &Session,
    code: &str,
    entry: bool,
    asked: Option<&(String, i64)>,
    now: i64,
) -> bool {
    let asked = asked.is_some_and(|(c, at)| c == code && now - at < RELOAD_AGAIN_MS);
    s.interactive
        && !s.older_mod()
        && s.code.as_deref() != Some(code)
        && s.status == "idle"
        && now - s.status_ms >= RELOAD_IDLE_MS
        && !s.hit_limit()
        && !entry
        && !asked
}

/// The file behind `claude`, and its time.
type Claude = Option<(PathBuf, SystemTime)>;

/// Whether the mod is due for a look: after another `claude` than the last time, and once a day.
pub(super) fn look_is_due(seen: Option<&(i64, Claude)>, claude: &Claude, now: i64) -> bool {
    let day = 24 * 3_600_000;
    seen.is_none_or(|(at, file)| !(0..day).contains(&(now - at)) || file != claude)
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
        if !look_is_due(self.mod_looked.as_ref(), &claude, now) {
            return;
        }
        let Some(working) = claude_mod::working(&self.mods, Duration::ZERO) else {
            return;
        };
        self.mod_looked = Some((now, claude));
        let (paths, mods) = (self.paths.clone(), self.mods.clone());
        // Only a copy the installer put there installs things by itself, never a build under test.
        let may = crate::update::installed_copy();
        let former = self.former.take();
        let _ = crate::alive::spawn("mod", move || {
            let _working = working;
            if let Some(former) = former {
                let r = claude_mod::take_out(&former).map_err(|e| format!("{e:#}"));
                log(
                    &paths,
                    "mod.left",
                    json!({"ok": r.is_ok(), "error": r.err()}),
                );
                // The sessions still open there let go of it.
                let mut hub = mods.lock().unwrap();
                for id in hub.sessions.keys().cloned().collect::<Vec<_>>() {
                    hub.give(&id, json!({"type": "reload"}));
                }
            }
            let (st, note) = claude_mod::look_after(&paths, may);
            log(&paths, "claude_mod.status", json!(st));
            let mut hub = mods.lock().unwrap();
            hub.status = Some(st);
            hub.notes.extend(note);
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
        if title == "mod_installed_title" {
            self.notify(&tr(&lang, title), &body, true);
        } else {
            self.notify_you(&tr(&lang, title), &body, true);
        }
        self.event(kind, data);
    }

    /// The sessions already open take the mod's files once they are idle, when its code changed.
    /// After a removal they let go of it the same way (`control.rs`).
    pub(super) fn reload_sessions(&mut self) {
        let now = now_ms();
        let mut hub = self.mods.lock().unwrap();
        // Never files Claude Code would not load.
        let good = |s: &claude_mod::ModStatus| s.current && s.enabled && s.error.is_none();
        if self.observe_only || hub.working || !hub.status.as_ref().is_some_and(good) {
            return;
        }
        let code = claude_mod::code();
        let due: Vec<String> = self
            .sessions
            .values()
            .filter(|s| {
                let entry = self.resume.get(s.conversation());
                let entry = entry.is_some_and(|e| !e.dismissed());
                should_reload(s, &code, entry, self.mod_asked.get(&s.session), now)
            })
            .map(|s| s.session.clone())
            .collect();
        for id in due {
            log(&self.paths, "mod.reload", json!({"session": id}));
            hub.give(&id, json!({"type": "reload"}));
            self.mod_asked.insert(id, (code.clone(), now));
        }
        let all = &self.sessions;
        self.mod_asked.retain(|k, _| all.contains_key(k));
        drop(hub);
        // Said once it is so: with no mod, no session resumes.
        if std::mem::take(&mut self.say_auto_send) {
            let lang = self.lang();
            let title = tr(&lang, "auto_send_title");
            self.notify(&title, &tr(&lang, "auto_send_body"), true);
        }
    }
}
