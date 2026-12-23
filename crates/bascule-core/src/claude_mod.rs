//! Claude Bascule's mod for Claude Code (`mod/` in the repository), and the sessions it connects.
//!
//! The mod's files are embedded in the binary. The service writes them as a local marketplace in
//! `<state>/claude-mod` and installs the plugin through Claude Code's own CLI
//! (`claude plugin marketplace add`, `claude plugin install --scope user`): Claude Bascule never
//! edits Claude Code's settings files itself. Claude Code loads a local marketplace's plugin in
//! place, so when the app updates, the service rewrites the files and the next session start
//! (or `/reload-plugins`) runs the new mod.
//!
//! In each session the mod registers itself (`mod.report`, kind `hello`), keeps a `bascule mod
//! link` child polling `mod.next` for commands, and reports state changes, a usage limit and its
//! answer to a resume request. It never reads credentials; no token passes through it.

use crate::observe::now_ms;
use crate::paths::Paths;
use crate::sync::Mutex;
use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// The plugin's id in Claude Code: plugin `bascule` from marketplace `bascule`.
pub const PLUGIN: &str = "bascule@bascule";
pub const MARKETPLACE: &str = "bascule";
/// The oldest Claude Code that has every call the mod makes (`turn.start`'s `agentId` and the
/// handling of calls after an interruption came in 2.1.299 and 2.1.304).
pub const MIN_CLAUDE: &str = "2.1.304";
/// A session whose link has not polled for this long is gone (the link polls every 20 s).
pub const SESSION_TTL_MS: i64 = 60_000;

/// The mod's files, as in the repository; `where.js` is written for this machine.
const FILES: &[(&str, &str)] = &[
    (
        ".claude-plugin/marketplace.json",
        include_str!("../../../mod/.claude-plugin/marketplace.json"),
    ),
    (
        "bascule/.claude-plugin/plugin.json",
        include_str!("../../../mod/bascule/.claude-plugin/plugin.json"),
    ),
    (
        "bascule/hooks/hooks.json",
        include_str!("../../../mod/bascule/hooks/hooks.json"),
    ),
    (
        "bascule/hooks/register.js",
        include_str!("../../../mod/bascule/hooks/register.js"),
    ),
];

/// The local marketplace Claude Code loads the mod from.
pub fn dir(paths: &Paths) -> PathBuf {
    paths.state.join("claude-mod")
}

/// The files to write, with this app's version and this machine's `bascule`.
fn files(paths: &Paths, version: &str, cli: Option<&Path>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = FILES
        .iter()
        .map(|(name, text)| {
            let text = if name.ends_with("plugin.json") {
                text.replace(
                    "\"version\": \"0.0.0\"",
                    &format!("\"version\": \"{version}\""),
                )
            } else {
                text.to_string()
            };
            (name.to_string(), text)
        })
        .collect();
    let lit = |v: Option<String>| v.map(|s| json!(s).to_string()).unwrap_or("null".into());
    // The mod reaches the service that installed it, whatever folders the session's shell names
    // (XDG_STATE_HOME).
    let state = Some(paths.state.display().to_string());
    out.push((
        "bascule/hooks/where.js".into(),
        format!(
            "// Written by the Claude Bascule service for this machine: do not edit.\n\
             export const BASCULE = {}\nexport const STATE = {}\nexport const VERSION = {}\n",
            lit(cli.map(|p| p.display().to_string())),
            lit(state),
            json!(version)
        ),
    ));
    out
}

/// Write the mod's files where Claude Code loads them; returns whether anything changed.
pub fn write_files(paths: &Paths) -> Result<bool> {
    let root = dir(paths);
    let cli = crate::platform::cli_path();
    let mut changed = false;
    for (name, text) in files(paths, env!("CARGO_PKG_VERSION"), cli.as_deref()) {
        let path = root.join(&name);
        if std::fs::read_to_string(&path).ok().as_deref() == Some(text.as_str()) {
            continue;
        }
        crate::store::atomic_write_text(&path, &text, 0o644)?;
        changed = true;
    }
    Ok(changed)
}

/// `claude` for the plugin commands. With test paths, Claude Code's folder and home are the test's.
fn claude(paths: &Paths) -> std::process::Command {
    let mut c = crate::platform::claude();
    c.env("DISABLE_AUTOUPDATER", "1");
    // They run in Claude Code's own place, at each start of the service. With an ended token there,
    // Claude Code (2.1.341 to 2.1.352) sends the refresh token behind any of them and ends after 8 s,
    // answer or not: a late one is lost, and the active account with it. With this it never reads
    // the sign-in, and the commands give the same answers.
    c.env("CLAUDE_CODE_SIMPLE", "1");
    if let Some(dir) = &paths.claude_config {
        c.env("CLAUDE_CONFIG_DIR", dir);
    }
    if paths.files_only {
        c.env("HOME", &paths.home).env("USERPROFILE", &paths.home);
    }
    c.stdin(std::process::Stdio::null());
    c
}

/// Run `claude <args> --json`; the result object is the last line of its output.
fn plugin_cmd(paths: &Paths, args: &[&str]) -> Result<Value> {
    let out = claude(paths)
        .args(args)
        .arg("--json")
        .output()
        .context("run claude")?;
    let text = String::from_utf8_lossy(&out.stdout);
    let last = text.lines().rev().find(|l| l.trim_start().starts_with('{'));
    match last.and_then(|l| serde_json::from_str::<Value>(l).ok()) {
        Some(v) => Ok(v),
        None => bail!(
            "claude {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr)
                .lines()
                .last()
                .unwrap_or("no answer")
        ),
    }
}

fn ok(v: &Value) -> bool {
    v.get("outcome").and_then(Value::as_str) == Some("ok")
}

fn failure(v: &Value) -> String {
    v.get("message")
        .and_then(Value::as_str)
        .unwrap_or("Claude Code refused")
        .to_string()
}

/// `2.1.337` from `claude --version` (`2.1.337 (Claude Code)`).
pub fn claude_version(paths: &Paths) -> Option<String> {
    let out = claude(paths).arg("--version").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let v = text.split_whitespace().next()?.to_string();
    v.chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit())
        .then_some(v)
}

/// Whether `version` is at least `min` (dotted numbers).
pub fn at_least(version: &str, min: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> {
        s.split(['.', '-'])
            .map_while(|p| p.parse::<u64>().ok())
            .collect()
    };
    parse(version) >= parse(min)
}

/// What the app shows of the mod.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct ModStatus {
    /// Claude Code's version; None when `claude` is not found.
    pub claude: Option<String>,
    /// Whether that Claude Code can run the mod.
    pub supported: bool,
    /// The mod's version Claude Code loads; None when it is not installed.
    pub installed: Option<String>,
    pub enabled: bool,
    /// Whether the files Claude Code loads are this app's.
    pub current: bool,
    pub checked_ms: i64,
    pub error: Option<String>,
}

/// Read the mod's status from Claude Code (`claude plugin list --json`).
pub fn status(paths: &Paths) -> ModStatus {
    let mut st = ModStatus {
        checked_ms: now_ms(),
        ..Default::default()
    };
    st.claude = claude_version(paths);
    let Some(v) = &st.claude else { return st };
    st.supported = at_least(v, MIN_CLAUDE);
    match list_entry(paths) {
        Ok(Some(p)) => {
            let version = p
                .get("folderVersion")
                .or_else(|| p.get("version"))
                .and_then(Value::as_str)
                .map(str::to_string);
            st.enabled = p.get("enabled").and_then(Value::as_bool).unwrap_or(false);
            st.current = version.as_deref() == Some(env!("CARGO_PKG_VERSION"))
                && p.get("readFromFolder")
                    .and_then(Value::as_str)
                    .is_none_or(|f| Path::new(f) == dir(paths).join("bascule"));
            st.installed = version;
        }
        Ok(None) => {}
        Err(e) => st.error = Some(format!("{e:#}")),
    }
    st
}

fn list_entry(paths: &Paths) -> Result<Option<Value>> {
    let out = claude(paths)
        .args(["plugin", "list", "--json"])
        .output()
        .context("run claude")?;
    let list: Value = serde_json::from_slice(&out.stdout).with_context(|| {
        format!(
            "claude plugin list: {}",
            String::from_utf8_lossy(&out.stderr)
                .lines()
                .last()
                .unwrap_or("no answer")
        )
    })?;
    Ok(find_plugin(&list))
}

/// The mod's user-scope entry in `claude plugin list --json`.
fn find_plugin(list: &Value) -> Option<Value> {
    list.as_array()?
        .iter()
        .find(|p| {
            p.get("id").and_then(Value::as_str) == Some(PLUGIN)
                && p.get("scope").and_then(Value::as_str) == Some("user")
        })
        .cloned()
}

/// Install the mod, or bring it up to this app's version: write the files, add the local
/// marketplace, install (or update) and enable the plugin, all through Claude Code's CLI.
pub fn install(paths: &Paths) -> Result<ModStatus> {
    let v = claude_version(paths).context("Claude Code (claude) was not found")?;
    if !at_least(&v, MIN_CLAUDE) {
        bail!("Claude Code {v} is too old for the mod: {MIN_CLAUDE} or later is needed");
    }
    write_files(paths)?;
    let root = dir(paths).display().to_string();
    let r = plugin_cmd(
        paths,
        &["plugin", "marketplace", "add", &root, "--scope", "user"],
    )?;
    if !ok(&r) {
        bail!("{}", failure(&r));
    }
    let r = plugin_cmd(paths, &["plugin", "install", PLUGIN, "--scope", "user"])?;
    if !ok(&r) {
        bail!("{}", failure(&r));
    }
    // Already installed: bring its record to the files' version.
    let _ = plugin_cmd(paths, &["plugin", "update", PLUGIN, "--scope", "user"]);
    let st = status(paths);
    if st.installed.is_some() && !st.enabled {
        let _ = plugin_cmd(paths, &["plugin", "enable", PLUGIN, "--scope", "user"]);
        return Ok(status(paths));
    }
    Ok(st)
}

/// Remove the mod: uninstall the plugin, remove the marketplace, delete the files.
pub fn remove(paths: &Paths) -> Result<ModStatus> {
    let r = plugin_cmd(paths, &["plugin", "uninstall", PLUGIN, "--scope", "user"])?;
    if !ok(&r) && r.get("failureCode").and_then(Value::as_str) != Some("not_installed") {
        bail!("{}", failure(&r));
    }
    let r = plugin_cmd(paths, &["plugin", "marketplace", "remove", MARKETPLACE])?;
    if !ok(&r) && r.get("failureCode").and_then(Value::as_str) != Some("not_configured") {
        bail!("{}", failure(&r));
    }
    let _ = std::fs::remove_dir_all(dir(paths));
    Ok(status(paths))
}

/// At the service's start: an installed mod follows the app's version (the update path).
pub fn sync(paths: &Paths) -> ModStatus {
    if dir(paths).join("bascule").is_dir() {
        if let Ok(true) = write_files(paths) {
            let _ = plugin_cmd(paths, &["plugin", "update", PLUGIN, "--scope", "user"]);
        }
    }
    status(paths)
}

// ---- sessions -------------------------------------------------------------------------------

/// How the last turn the mod reported ended: only a usage limit is reported.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct LastTurn {
    /// `limit` when a usage limit stopped it.
    pub reason: Option<String>,
    /// The full window: `five_hour`, `seven_day`, or another kind Claude Code reports.
    pub limit_kind: Option<String>,
    pub resets_at_ms: Option<i64>,
    pub ended_at_ms: Option<i64>,
}

/// A Claude Code session the mod registered.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Session {
    /// The conversation's id (its transcript's file name).
    pub session: String,
    pub title: String,
    pub cwd: Option<String>,
    /// A terminal session (not `claude -p`): only those are offered for resume.
    pub interactive: bool,
    /// `busy`, `waiting` (a prompt waits on the person) or `idle`.
    pub status: String,
    pub waiting_for: Option<String>,
    /// The last time it became busy (the mod's clock).
    pub busy_at_ms: Option<i64>,
    pub claude_version: Option<String>,
    pub mod_version: Option<String>,
    #[serde(skip)]
    pub seen_ms: i64,
    pub last_turn: LastTurn,
}

impl Session {
    /// A usage limit stopped its last turn and no turn started since.
    pub fn hit_limit(&self) -> bool {
        self.last_turn.reason.as_deref() == Some("limit")
            && self.busy_at_ms.unwrap_or(0) <= self.last_turn.ended_at_ms.unwrap_or(0)
    }
}

/// The sessions, shared by the control endpoint (which the mod's processes call) and the daemon.
#[derive(Default)]
pub struct ModHub {
    pub sessions: BTreeMap<String, Session>,
    /// Commands waiting for each session's link.
    pub queue: HashMap<String, VecDeque<Value>>,
    /// The mod's answers to resume requests, for the daemon: `{session, id, outcome, note}`.
    pub answers: Vec<Value>,
    pub status: Option<ModStatus>,
    /// An install or removal is under way.
    pub working: bool,
}

/// The mod is being installed, removed or looked at: one at a time, and over whatever happens.
pub struct Working(Arc<Mutex<ModHub>>);

impl Drop for Working {
    fn drop(&mut self) {
        self.0.lock().unwrap().working = false;
    }
}

/// Start working on the mod; None while something else does, after waiting for it `patience`.
pub fn working(hub: &Arc<Mutex<ModHub>>, patience: Duration) -> Option<Working> {
    let until = std::time::Instant::now() + patience;
    loop {
        {
            let mut h = hub.lock().unwrap();
            if !h.working {
                h.working = true;
                return Some(Working(hub.clone()));
            }
        }
        if std::time::Instant::now() >= until {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn text(v: &Value, key: &str, max: usize) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(|s| {
        s.chars()
            .filter(|c| !c.is_control())
            .take(max)
            .collect::<String>()
    })
}

impl ModHub {
    /// A report from the mod (`mod.report`), except `limit`, which goes to the daemon.
    /// Returns false when it names a session the hub does not know (to introduce again).
    pub fn report(&mut self, r: &Value, now: i64) -> bool {
        let Some(id) = text(r, "session", 100).filter(|s| !s.is_empty()) else {
            return false;
        };
        let kind = r.get("kind").and_then(Value::as_str).unwrap_or("");
        if kind == "hello" {
            let known = self.sessions.contains_key(&id);
            let s = self.sessions.entry(id.clone()).or_default();
            s.session = id;
            // A mod that reloaded (or restarted) no longer knows the first prompt: it says so
            // with `titled: false`, and the title the session already had stays.
            let titled = r.get("titled").and_then(Value::as_bool) != Some(false);
            if titled || !known || s.title.is_empty() {
                s.title = text(r, "title", 80).unwrap_or_default();
            }
            s.cwd = text(r, "cwd", 1000);
            s.interactive = r.get("interactive").and_then(Value::as_bool) == Some(true);
            s.status = text(r, "status", 20).unwrap_or_else(|| "idle".into());
            s.waiting_for = text(r, "waiting_for", 40);
            if let Some(b) = r.get("busy_at_ms").and_then(Value::as_i64) {
                s.busy_at_ms = Some(b.max(s.busy_at_ms.unwrap_or(0)));
            }
            s.claude_version = text(r, "claude_version", 40);
            s.mod_version = text(r, "mod_version", 40);
            s.seen_ms = now;
            return true;
        }
        let Some(s) = self.sessions.get_mut(&id) else {
            return false;
        };
        s.seen_ms = now;
        match kind {
            "state" => {
                s.status = text(r, "status", 20).unwrap_or_else(|| "idle".into());
                s.waiting_for = text(r, "waiting_for", 40);
                if s.status == "busy" {
                    let at = r.get("at_ms").and_then(Value::as_i64).unwrap_or(now);
                    s.busy_at_ms = Some(at.max(s.busy_at_ms.unwrap_or(0)));
                    // A turn after the limit: the session no longer shows it.
                    if s.last_turn.ended_at_ms.is_some_and(|ended| at > ended) {
                        s.last_turn = LastTurn::default();
                    }
                }
            }
            "title" => {
                if let Some(t) = text(r, "title", 80).filter(|t| !t.is_empty()) {
                    s.title = t;
                }
            }
            "resume" => self.answers.push(json!({
                "session": id, "id": text(r, "id", 80), "outcome": text(r, "outcome", 20),
                "note": text(r, "note", 200),
            })),
            _ => {}
        }
        true
    }

    /// A usage limit the mod reported: recorded on its session.
    pub fn limit(&mut self, id: &str, kind: Option<String>, resets_at_ms: Option<i64>, at: i64) {
        if let Some(s) = self.sessions.get_mut(id) {
            s.last_turn = LastTurn {
                reason: Some("limit".into()),
                limit_kind: kind,
                resets_at_ms,
                ended_at_ms: Some(at),
            };
        }
    }

    /// The link's poll: the session's next command, `{"type": "hello"}` for a session the hub
    /// does not know, or None.
    pub fn next(&mut self, id: &str, now: i64) -> Option<Value> {
        let Some(s) = self.sessions.get_mut(id) else {
            return Some(json!({"type": "hello"}));
        };
        s.seen_ms = now;
        self.queue.get_mut(id).and_then(VecDeque::pop_front)
    }

    /// Forget sessions whose link stopped polling.
    pub fn expire(&mut self, now: i64) {
        self.sessions
            .retain(|_, s| now - s.seen_ms < SESSION_TTL_MS);
        let alive = &self.sessions;
        self.queue.retain(|k, _| alive.contains_key(k));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number() {
        assert!(at_least("2.1.337", MIN_CLAUDE));
        assert!(at_least("2.1.304", "2.1.304"));
        assert!(at_least("2.10.0", "2.9.9"));
        assert!(!at_least("2.1.299", MIN_CLAUDE));
        assert!(!at_least("1.0.0", MIN_CLAUDE));
        assert!(at_least("2.1.304-dev", "2.1.304"));
    }

    #[test]
    fn files_carry_the_version_and_this_machine() {
        let p = Paths::from_env();
        let f = files(&p, "1.2.3", Some(Path::new("/opt/bascule/bascule")));
        let get = |n: &str| f.iter().find(|(k, _)| k == n).unwrap().1.clone();
        let manifest: Value =
            serde_json::from_str(&get("bascule/.claude-plugin/plugin.json")).unwrap();
        assert_eq!(manifest["name"], "bascule");
        assert_eq!(manifest["version"], "1.2.3");
        let market: Value = serde_json::from_str(&get(".claude-plugin/marketplace.json")).unwrap();
        assert_eq!(market["name"], MARKETPLACE);
        assert_eq!(market["plugins"][0]["source"], "./bascule");
        let w = get("bascule/hooks/where.js");
        assert!(w.contains("export const BASCULE = \"/opt/bascule/bascule\"\n"));
        assert!(w.contains("export const VERSION = \"1.2.3\"\n"));
        // Always the service's own folder: a session's shell may name another one.
        let state = json!(p.state.display().to_string());
        assert!(
            w.contains(&format!("export const STATE = {state}\n")),
            "{w}"
        );
        // The tests and the repository's own where.js are not shipped.
        assert!(!f.iter().any(|(k, _)| k.contains("test")));
        assert_eq!(f.iter().filter(|(k, _)| k.ends_with("where.js")).count(), 1);
        // Every file the hooks list names is there.
        assert!(get("bascule/hooks/hooks.json").contains("./register.js"));
        assert!(get("bascule/hooks/register.js").contains("from './where.js'"));
    }

    #[test]
    fn a_windows_path_is_a_valid_string() {
        let p = Paths::from_env();
        let f = files(
            &p,
            "1.0.0",
            Some(Path::new(r"C:\Program Files\Claude Bascule\bascule.exe")),
        );
        let w = &f.last().unwrap().1;
        assert!(w.contains(
            r#"export const BASCULE = "C:\\Program Files\\Claude Bascule\\bascule.exe""#
        ));
    }

    #[test]
    fn finds_the_user_scope_entry() {
        let list = json!([
            {"id": "other@x", "scope": "user"},
            {"id": PLUGIN, "scope": "project", "version": "9"},
            {"id": PLUGIN, "scope": "user", "version": "1.0.0", "folderVersion": "1.1.0", "enabled": true}
        ]);
        assert_eq!(find_plugin(&list).unwrap()["folderVersion"], "1.1.0");
        assert!(find_plugin(&json!([])).is_none());
    }

    fn hello(id: &str) -> Value {
        json!({"kind": "hello", "session": id, "title": "Fix the login", "cwd": "/w", "interactive": true,
            "status": "idle", "claude_version": "2.1.337", "mod_version": "1.0.0"})
    }

    #[test]
    fn hub_registers_updates_and_expires_sessions() {
        let mut h = ModHub::default();
        assert!(!h.report(
            &json!({"kind": "state", "session": "a", "status": "busy"}),
            1
        ));
        assert!(h.report(&hello("a"), 1_000));
        assert_eq!(h.sessions["a"].title, "Fix the login");
        assert!(h.sessions["a"].interactive);
        h.report(
            &json!({"kind": "state", "session": "a", "status": "busy", "at_ms": 5_000}),
            5_000,
        );
        assert_eq!(h.sessions["a"].busy_at_ms, Some(5_000));
        h.report(
            &json!({"kind": "title", "session": "a", "title": "Other\u{7}"}),
            6_000,
        );
        assert_eq!(h.sessions["a"].title, "Other");
        // The mod reloaded: its hello no longer knows the first prompt, the title stays.
        let mut again = hello("a");
        again["title"] = json!("w");
        again["titled"] = json!(false);
        h.report(&again, 7_000);
        assert_eq!(h.sessions["a"].title, "Other");
        // Polling keeps it; silence past the TTL drops it and its queue.
        h.queue
            .entry("a".into())
            .or_default()
            .push_back(json!({"type": "resume"}));
        assert_eq!(h.next("a", 50_000).unwrap()["type"], "resume");
        assert_eq!(h.next("a", 50_000), None);
        h.expire(50_000 + SESSION_TTL_MS - 1);
        assert!(h.sessions.contains_key("a"));
        h.expire(50_000 + SESSION_TTL_MS);
        assert!(h.sessions.is_empty());
        // An unknown session is asked to introduce itself.
        assert_eq!(h.next("a", 1).unwrap()["type"], "hello");
    }

    #[test]
    fn a_limit_holds_until_the_next_turn() {
        let mut h = ModHub::default();
        h.report(&hello("a"), 0);
        h.report(
            &json!({"kind": "state", "session": "a", "status": "busy", "at_ms": 100}),
            100,
        );
        h.limit("a", Some("five_hour".into()), Some(9_000), 200);
        assert!(h.sessions["a"].hit_limit());
        // The idle that follows the limit does not end it; a new turn does.
        h.report(
            &json!({"kind": "state", "session": "a", "status": "idle", "at_ms": 210}),
            210,
        );
        assert!(h.sessions["a"].hit_limit());
        h.report(
            &json!({"kind": "state", "session": "a", "status": "busy", "at_ms": 300}),
            300,
        );
        assert!(!h.sessions["a"].hit_limit());
        assert_eq!(h.sessions["a"].last_turn, LastTurn::default());
        // A hello again (the service restarted) keeps what it knew.
        h.limit("a", None, None, 400);
        h.report(&hello("a"), 500);
        assert!(h.sessions["a"].hit_limit());
    }

    /// Install, update and remove through the real `claude` CLI, in a throwaway Claude Code
    /// folder and home (`CLAUDE_CONFIG_DIR`, `HOME`). Skipped where Claude Code is missing or too
    /// old (CI runners).
    #[test]
    fn installs_updates_and_removes_through_claude_code() {
        let root = std::env::temp_dir().join(format!("bascule-mod-cli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut p = Paths::from_env();
        p.home = root.join("home");
        p.state = root.join("state");
        p.vault = root.join("state/accounts");
        p.config_dir = root.join("config");
        p.files_only = true;
        p.claude_config = Some(root.join("claude"));
        p.main = crate::store::Slot::config_dir(root.join("claude")).files_only();
        std::fs::create_dir_all(&p.home).unwrap();
        match claude_version(&p) {
            Some(v) if at_least(&v, MIN_CLAUDE) => {}
            other => {
                eprintln!("skipped: Claude Code {other:?} cannot run the mod here");
                let _ = std::fs::remove_dir_all(&root);
                return;
            }
        }
        let before = status(&p);
        assert_eq!(before.installed, None);
        let st = install(&p).unwrap();
        assert_eq!(st.installed.as_deref(), Some(env!("CARGO_PKG_VERSION")));
        assert!(st.enabled && st.current, "{st:?}");
        // Claude Code wrote its own settings, in the throwaway folder only.
        let settings = std::fs::read_to_string(root.join("claude/settings.json")).unwrap();
        assert!(settings.contains(PLUGIN));
        assert!(
            std::fs::read_dir(&p.home).unwrap().next().is_none(),
            "home touched"
        );
        // Installing again changes nothing.
        assert_eq!(install(&p).unwrap().installed, st.installed);
        // An app update: other files on disk; the service's start brings them back.
        let reg = dir(&p).join("bascule/hooks/register.js");
        std::fs::write(&reg, "// an older mod\nexport function register() {}\n").unwrap();
        let st = sync(&p);
        assert!(st.current, "{st:?}");
        assert!(std::fs::read_to_string(&reg)
            .unwrap()
            .contains("bascule mod link"));
        // Removed: the plugin, its marketplace and its files.
        let st = remove(&p).unwrap();
        assert_eq!(st.installed, None);
        assert!(!dir(&p).exists());
        let settings = std::fs::read_to_string(root.join("claude/settings.json")).unwrap();
        assert!(!settings.contains(PLUGIN));
        // Removing again is not an error.
        assert_eq!(remove(&p).unwrap().installed, None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resume_answers_go_to_the_daemon() {
        let mut h = ModHub::default();
        h.report(&hello("a"), 0);
        h.report(
            &json!({"kind": "resume", "session": "a", "id": "1.1", "outcome": "sent"}),
            1,
        );
        assert_eq!(
            h.answers,
            vec![json!({"session": "a", "id": "1.1", "outcome": "sent", "note": null})]
        );
    }

    #[test]
    fn plugin_commands_leave_the_sign_in_alone() {
        let c = claude(&Paths::from_env());
        let simple = c.get_envs().find(|(k, _)| *k == "CLAUDE_CODE_SIMPLE");
        let simple = simple.and_then(|(_, v)| v.map(|v| v.to_os_string()));
        assert_eq!(simple.as_deref(), Some(std::ffi::OsStr::new("1")));
    }
}
