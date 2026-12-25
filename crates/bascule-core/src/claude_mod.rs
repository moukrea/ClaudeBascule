//! Claude Bascule's mod for Claude Code (`mod/` in the repository), and the sessions it connects.
//!
//! The mod's files are embedded in the binary. The service writes them as a local marketplace in
//! `<state>/claude-mod` and installs the plugin through Claude Code's own CLI
//! (`claude plugin marketplace add`, `claude plugin install --scope user`): Claude Bascule never
//! edits Claude Code's settings files itself. Claude Code loads a local marketplace's plugin in
//! place: when the app updates, the service rewrites the files, and the sessions already open read
//! them again when they are idle (`{"type": "reload"}`).
//!
//! In each session the mod registers itself (`mod.report`), keeps a `bascule mod link` child
//! polling `mod.next` for commands, and says where the session stands: its state, its turns, the
//! usage limit that stopped it, its answer to a resume request. It never reads credentials; no
//! token passes through it.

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
/// The oldest Claude Code that loads the mod: 2.1.332 has no `session.state` event, and refuses it
/// whole (`claude plugin validate`).
pub const MIN_CLAUDE: &str = "2.1.333";
/// A session whose link has not polled for this long is gone (the link polls every 20 s).
pub const SESSION_TTL_MS: i64 = 60_000;
/// What the mod's reports say (`protocol`, docs/internals.md). 1, up to 0.18.1 (nothing said): a
/// limit once, states, no turn. 2: every report says where the session stands, the stop included.
pub const PROTOCOL: u32 = 2;
/// A mod of protocol 1 does not say that a turn started: its session, busy later than this after a
/// limit, no longer shows it as stopped (Claude Code's own menu comes at once). Nothing is resumed
/// nor left on that word.
const TURN_MS: i64 = 3_000;
/// Claude Code's CLI has this long to answer: it can wait for a keychain or a slow disk.
const CLAUDE_LIMIT: Duration = Duration::from_secs(60);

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
        "bascule/hooks/pages.js",
        include_str!("../../../mod/bascule/hooks/pages.js"),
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

/// What the mod's code is, whatever version of the app wrote it: an open session loads it again
/// only when it changed.
pub fn code() -> String {
    let code = FILES.iter().filter(|(name, _)| name.contains("/hooks/"));
    crate::store::fp(&code.map(|(_, text)| *text).collect::<String>())
}

/// The files to write, with this app's version and this machine's `bascule`. `where.js` comes
/// first, `register.js` last: a session that starts in between finds what it reads from the others.
fn files(paths: &Paths, version: &str, cli: Option<&Path>) -> Vec<(String, String)> {
    let lit = |v: Option<String>| v.map(|s| json!(s).to_string()).unwrap_or("null".into());
    // The mod reaches the service that installed it, whatever folders the session's shell names
    // (XDG_STATE_HOME).
    let state = Some(paths.state.display().to_string());
    let mut out = vec![(
        "bascule/hooks/where.js".to_string(),
        format!(
            "// Written by the Claude Bascule service for this machine: do not edit.\n\
             export const BASCULE = {}\nexport const STATE = {}\nexport const VERSION = {}\n\
             export const CODE = {}\n",
            lit(cli.map(|p| p.display().to_string())),
            lit(state),
            json!(version),
            json!(code()),
        ),
    )];
    out.extend(FILES.iter().map(|(name, text)| {
        let text = if name.ends_with("plugin.json") {
            text.replace(
                "\"version\": \"0.0.0\"",
                &format!("\"version\": \"{version}\""),
            )
        } else {
            text.to_string()
        };
        (name.to_string(), text)
    }));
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
    // answer or not: a late one is lost, and the active account with it. One that started up to half a
    // second before a switch writes the previous account's name back into its config. With this it never
    // reads the sign-in, and the commands give the same answers.
    c.env("CLAUDE_CODE_SIMPLE", "1");
    paths.tell_claude(&mut c);
    if paths.files_only {
        c.env("HOME", &paths.home).env("USERPROFILE", &paths.home);
    }
    c.stdin(std::process::Stdio::null());
    c
}

/// Run `claude <args>`, stopped when it does not answer in time.
fn run(paths: &Paths, args: &[&str]) -> Result<std::process::Output> {
    let r = crate::platform::output_within(claude(paths).args(args), CLAUDE_LIMIT);
    r.with_context(|| format!("claude {}", args.join(" ")))
}

fn last_line(b: &[u8]) -> String {
    let text = String::from_utf8_lossy(b);
    let line = text.lines().rev().find(|l| !l.trim().is_empty());
    line.unwrap_or("no answer").trim().to_string()
}

/// Run `claude <args> --json`; the result object is the last line of its output.
fn plugin_cmd(paths: &Paths, args: &[&str]) -> Result<Value> {
    let mut all = args.to_vec();
    all.push("--json");
    let out = run(paths, &all)?;
    let text = String::from_utf8_lossy(&out.stdout);
    let last = text.lines().rev().find(|l| l.trim_start().starts_with('{'));
    match last.and_then(|l| serde_json::from_str::<Value>(l).ok()) {
        Some(v) => Ok(v),
        None => bail!("claude {}: {}", args.join(" "), last_line(&out.stderr)),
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

/// `2.1.337` from `claude --version` (`2.1.337 (Claude Code)`); None when there is no `claude`, an
/// error when it does not answer.
fn read_version(paths: &Paths) -> Result<Option<String>> {
    let out = match run(paths, &["--version"]) {
        Ok(out) => out,
        Err(e) => {
            let missing = e
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound);
            return if missing { Ok(None) } else { Err(e) };
        }
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let v = text.split_whitespace().next().unwrap_or("").to_string();
    Ok(v.chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit())
        .then_some(v))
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
    /// Whether new sessions run this app's version of it.
    pub current: bool,
    pub checked_ms: i64,
    /// Claude Code did not answer, or cannot load the mod: why.
    pub error: Option<String>,
}

/// Read the mod's status from Claude Code: `claude plugin list --json`, and, once it is installed,
/// `claude plugin validate`, which reads the mod as a session does.
pub fn status(paths: &Paths) -> ModStatus {
    let mut st = ModStatus {
        checked_ms: now_ms(),
        ..Default::default()
    };
    match read_version(paths) {
        Ok(v) => st.claude = v,
        Err(e) => st.error = Some(format!("{e:#}")),
    }
    let Some(v) = &st.claude else { return st };
    st.supported = at_least(v, MIN_CLAUDE);
    match list_entry(paths) {
        Ok(Some(p)) => {
            read_entry(&mut st, &p, &dir(paths).join("bascule"));
            // A command that does not answer is no refusal.
            if st.current && st.enabled {
                if let Ok(Some(why)) = refusal(paths) {
                    st.current = false;
                    st.error = Some(why);
                }
            }
        }
        Ok(None) => {}
        Err(e) => st.error = Some(format!("{e:#}")),
    }
    st
}

/// What `claude plugin list --json` says of the mod. An entry with `errors` runs in no new session,
/// whatever its version and `enabled` say (its folder is gone, for one).
fn read_entry(st: &mut ModStatus, p: &Value, folder: &Path) {
    let version = p
        .get("folderVersion")
        .or_else(|| p.get("version"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let errors: Vec<&str> = p
        .get("errors")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| e.as_str().or_else(|| e.get("message")?.as_str()))
        .collect();
    st.enabled = p.get("enabled").and_then(Value::as_bool).unwrap_or(false);
    st.current = errors.is_empty()
        && version.as_deref() == Some(env!("CARGO_PKG_VERSION"))
        && p.get("readFromFolder")
            .and_then(Value::as_str)
            .is_none_or(|f| Path::new(f) == folder);
    if !errors.is_empty() {
        st.error = Some(errors.join("; "));
    }
    st.installed = version;
}

/// Why Claude Code would not load the mod's files, if so (`claude plugin validate` reads them as a
/// session does): one event name a release of Claude Code dropped, or a mistake in the module, and
/// it loads none of it, which only a session's debug log says.
fn refusal(paths: &Paths) -> Result<Option<String>> {
    let folder = dir(paths).join("bascule").display().to_string();
    let out = run(paths, &["plugin", "validate", &folder, "--json"])?;
    let report: Value = serde_json::from_slice(&out.stdout)?;
    Ok((report["success"] == false).then(|| errors_of(&report)))
}

/// The errors of a `claude plugin validate --json` report.
fn errors_of(report: &Value) -> String {
    let contents = report["contents"].as_array().into_iter().flatten();
    let parts = std::iter::once(&report["manifest"]).chain(contents);
    let errors = parts.filter_map(|p| p["errors"].as_array()).flatten();
    let all: Vec<&str> = errors.filter_map(|e| e["message"].as_str()).collect();
    all.join("; ")
}

fn list_entry(paths: &Paths) -> Result<Option<Value>> {
    let out = run(paths, &["plugin", "list", "--json"])?;
    let list: Value = serde_json::from_slice(&out.stdout)
        .with_context(|| format!("claude plugin list: {}", last_line(&out.stderr)))?;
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

/// Write the files and name their folder to Claude Code as a marketplace.
fn add_marketplace(paths: &Paths) -> Result<()> {
    write_files(paths)?;
    let root = dir(paths).display().to_string();
    let r = plugin_cmd(
        paths,
        &["plugin", "marketplace", "add", &root, "--scope", "user"],
    )?;
    if !ok(&r) {
        bail!("{}", failure(&r));
    }
    Ok(())
}

/// Install the mod, or bring it up to this app's version: write the files, add the local
/// marketplace, install (or update) and enable the plugin, all through Claude Code's CLI.
pub fn install(paths: &Paths) -> Result<ModStatus> {
    let v = read_version(paths)?.context("Claude Code (claude) was not found")?;
    if !at_least(&v, MIN_CLAUDE) {
        bail!("Claude Code {v} is too old for the mod: {MIN_CLAUDE} or later is needed");
    }
    let there = dir(paths).is_dir();
    let r = install_from_folder(paths);
    // Refused: nothing of it stays behind.
    if r.is_err() && !there {
        let _ = plugin_cmd(paths, &["plugin", "marketplace", "remove", MARKETPLACE]);
        let _ = std::fs::remove_dir_all(dir(paths));
    }
    r
}

fn install_from_folder(paths: &Paths) -> Result<ModStatus> {
    add_marketplace(paths)?;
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

/// Remove the mod: take it out of Claude Code, delete the files.
pub fn remove(paths: &Paths) -> Result<ModStatus> {
    take_out(paths)?;
    let _ = std::fs::remove_dir_all(dir(paths));
    Ok(status(paths))
}

/// Uninstall the plugin and remove the marketplace. The files stay: the Claude Code of another folder may
/// use them.
pub fn take_out(paths: &Paths) -> Result<()> {
    let r = plugin_cmd(paths, &["plugin", "uninstall", PLUGIN, "--scope", "user"])?;
    if !ok(&r) && r.get("failureCode").and_then(Value::as_str) != Some("not_installed") {
        bail!("{}", failure(&r));
    }
    let r = plugin_cmd(paths, &["plugin", "marketplace", "remove", MARKETPLACE])?;
    if !ok(&r) && r.get("failureCode").and_then(Value::as_str) != Some("not_configured") {
        bail!("{}", failure(&r));
    }
    Ok(())
}

/// An installed mod follows the app's version (the update path), and gets its files back when
/// they are gone (the state folder cleaned, a home restored without it).
pub fn sync(paths: &Paths) -> ModStatus {
    let there = dir(paths).join("bascule/hooks/register.js").is_file();
    if there {
        if let Ok(true) = write_files(paths) {
            let _ = plugin_cmd(paths, &["plugin", "update", PLUGIN, "--scope", "user"]);
        }
    } else if let Ok(Some(_)) = list_entry(paths) {
        if add_marketplace(paths).is_ok() {
            let _ = plugin_cmd(paths, &["plugin", "update", PLUGIN, "--scope", "user"]);
        }
    }
    status(paths)
}

// ---- looking after it -----------------------------------------------------------------------

/// Whether the service installs the mod by itself: it is not there, this Claude Code can run it,
/// and the setting says so. `refused`: this Claude Code already refused this version of it.
pub fn installs(st: &ModStatus, wanted: bool, refused: bool) -> bool {
    wanted && !refused && st.supported && st.error.is_none() && st.installed.is_none()
}

/// Bring the mod to where it should be: at this version, installed when it should be (`may`: this
/// copy of the app installs things by itself). Returns its status and what to say of it, `(kind,
/// data)`, for the journal and the notifications.
pub fn look_after(paths: &Paths, may: bool) -> (ModStatus, Option<(&'static str, Value)>) {
    let mut st = sync(paths);
    // What Claude Code last refused, with its version and this app's: said once, and not tried
    // again before one of them changes.
    let file = paths.state.join("mod-refused.json");
    let said = std::fs::read(&file).ok();
    let said: Option<Value> = said.and_then(|b| serde_json::from_slice(&b).ok());
    let refusal = |st: &ModStatus, why: &str| json!([st.claude, env!("CARGO_PKG_VERSION"), why]);
    let refused = said
        .as_ref()
        .is_some_and(|v| v[0] == json!(st.claude) && v[1] == env!("CARGO_PKG_VERSION"));
    let mut note = None;
    // « Remove » turns the setting off as it is pressed; pressed in a version up to 0.18.1, it is
    // in the journal. A list without the mod says nothing of the kind: it may have been lost.
    let last = crate::observe::last_event(paths, &["mod.install", "mod.remove"]);
    if last.is_some_and(|e| {
        e["kind"] == "mod.remove" && e["data"]["ok"] == true && e["data"]["kept"].is_null()
    }) {
        want(paths, false);
        note = Some(("mod.remove", json!({"ok": true, "kept": true})));
    }
    let wanted = crate::config::Settings::load(&paths.settings_file())
        .is_ok_and(|s| s.offer_claude_mod && may);
    if installs(&st, wanted, refused) {
        let r = install(paths);
        let error = r.as_ref().err().map(|e| format!("{e:#}"));
        let data = json!({"auto": true, "ok": r.is_ok(), "error": error, "claude": st.claude});
        note = Some(("mod.install", data));
        match r {
            Ok(now) => st = now,
            Err(e) => {
                let _ = crate::store::atomic_write(&file, &refusal(&st, &format!("{e:#}")));
            }
        }
    }
    if st.installed.is_some() {
        match &st.error {
            Some(why) if said.as_ref() != Some(&refusal(&st, why)) => {
                let _ = crate::store::atomic_write(&file, &refusal(&st, why));
                note = Some((
                    "claude_mod.broken",
                    json!({"claude": st.claude, "error": why}),
                ));
            }
            Some(_) => {}
            None => {
                let _ = std::fs::remove_file(&file);
            }
        }
    }
    (st, note)
}

/// Keep what the person chose (they installed the mod, or removed it) in « install it by itself ».
pub fn want(paths: &Paths, wanted: bool) {
    let _one = crate::config::editing();
    let file = paths.settings_file();
    let found = crate::kept::settings(paths, None);
    let mut s = found.value;
    if s.offer_claude_mod == wanted {
        return;
    }
    // What somebody wrote there by hand, with a mistake in it, is not lost.
    if let Some(why) = found.wrong.filter(|w| w != crate::kept::LOST) {
        crate::kept::set_aside(paths, &file, &why);
    }
    s.offer_claude_mod = wanted;
    let _ = s.save(&file);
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
    /// Claude Code ran its usage-limit menu: it does not continue the session by itself.
    pub menu: bool,
    /// Claude Code's words (« You've hit your weekly limit · resets … »).
    pub message: Option<String>,
    /// The model an agent asked for: it can be another one than its session's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The session started in a conversation stopped before.
    #[serde(skip)]
    pub before: bool,
    /// It is no limit: the account's plan was refused to an agent (`daemon/plans.rs`).
    #[serde(skip)]
    pub plan: bool,
}

impl LastTurn {
    pub fn limit(kind: Option<String>, resets_at_ms: Option<i64>, at: i64) -> LastTurn {
        LastTurn {
            reason: Some("limit".into()),
            limit_kind: kind,
            resets_at_ms,
            ended_at_ms: Some(at),
            ..Default::default()
        }
    }

    /// The `stop` of a report (protocol 2).
    fn read(stop: &Value) -> Option<LastTurn> {
        let at = stop.get("at_ms").and_then(Value::as_i64)?;
        let resets = stop.get("resets_at_ms").and_then(Value::as_i64);
        Some(LastTurn {
            menu: stop.get("menu").and_then(Value::as_bool) == Some(true),
            message: text(stop, "message", 200),
            before: stop.get("how").and_then(Value::as_str) == Some("start"),
            ..LastTurn::limit(text(stop, "claim", 40), resets, at)
        })
    }
}

/// A Claude Code session the mod registered.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Session {
    /// The session's own name: the conversation it started with and its process (protocol 2), or
    /// that conversation's id alone.
    pub session: String,
    /// The conversation it shows now (its transcript's file name): /clear and /resume change it.
    pub conversation: Option<String>,
    pub title: String,
    pub cwd: Option<String>,
    /// A terminal session (not `claude -p`): only those are offered for resume.
    pub interactive: bool,
    /// `busy`, `waiting` (a prompt waits on the person) or `idle`.
    pub status: String,
    pub waiting_for: Option<String>,
    /// The last time it became busy, and the last time a turn of its main loop started (the mod's
    /// clock). Only a turn ends a limit.
    pub busy_at_ms: Option<i64>,
    pub turn_at_ms: Option<i64>,
    /// How that turn ended (`answer`, `error`…); None while it runs.
    pub turn_end: Option<String>,
    pub claude_version: Option<String>,
    pub mod_version: Option<String>,
    /// The mod's code it runs (`code`).
    pub code: Option<String>,
    /// Its process, and when the mod started in it.
    pub pid: Option<u32>,
    pub started_ms: i64,
    /// Since when it shows its conversation: its start, or a `/clear` or `/resume` since. A mod that loads
    /// again in the same process changes nothing of it.
    #[serde(skip)]
    pub shown_ms: i64,
    /// What its mod's reports say (`PROTOCOL`).
    pub protocol: u32,
    #[serde(skip)]
    pub seen_ms: i64,
    /// Since when its status is what it is (this service's clock).
    #[serde(skip)]
    pub status_ms: i64,
    /// The last answer of its mod to a resume request.
    #[serde(skip)]
    pub answered: Option<Value>,
    pub last_turn: LastTurn,
    /// What its last answer said of the account's usage windows, and when it came (the mod's clock):
    /// of the account in use then, and only ever behind the account's own numbers.
    #[serde(skip)]
    pub limits: Vec<SessionLimit>,
    #[serde(skip)]
    pub limits_at_ms: Option<i64>,
}

/// A usage window as a session was last told: `five_hour` or `seven_day`.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionLimit {
    pub kind: String,
    pub percent: f64,
    pub resets_at_ms: Option<i64>,
}

/// The windows in a report (`limits`), when it has some.
fn limits_in(r: &Value) -> Option<Vec<SessionLimit>> {
    let all = r.get("limits")?.as_array()?;
    let read = |l: &Value| {
        Some(SessionLimit {
            kind: text(l, "kind", 40)?,
            percent: l.get("percent").and_then(Value::as_f64)?,
            resets_at_ms: l.get("resets_at_ms").and_then(Value::as_i64),
        })
    };
    Some(all.iter().take(10).filter_map(read).collect())
}

impl Session {
    pub fn conversation(&self) -> &str {
        self.conversation.as_deref().unwrap_or(&self.session)
    }

    /// Its mod is of a version that says less (up to 0.18.1): it does not take a newer one by
    /// itself, and forgets a limit once told.
    pub fn older_mod(&self) -> bool {
        self.protocol < PROTOCOL
    }

    /// Whether it opened the conversation it shows, and had no turn of its own there.
    pub fn opened(&self) -> bool {
        self.turn_at_ms.is_none_or(|t| t < self.shown_ms)
    }

    /// Whether its process still runs: a closed session stays in the hub for a minute.
    pub fn is_alive(&self) -> bool {
        self.pid.is_none_or(crate::platform::pid_alive)
    }

    /// A turn of the main loop started after `at`, as far as its mod says.
    fn turn_since(&self, at: i64) -> bool {
        let busy = self.busy_at_ms.filter(|_| self.older_mod());
        self.turn_at_ms.is_some_and(|t| t > at) || busy.is_some_and(|b| b > at + TURN_MS)
    }

    /// A usage limit stopped its last turn and no turn started since.
    pub fn hit_limit(&self) -> bool {
        self.stopped_at().is_some()
    }

    /// When the usage limit that still holds it stopped its turn.
    pub fn stopped_at(&self) -> Option<i64> {
        let at = self.last_turn.ended_at_ms?;
        (self.last_turn.reason.as_deref() == Some("limit") && !self.turn_since(at)).then_some(at)
    }

    /// A limit stopped its turn, unless one started since or a later limit is known.
    fn stopped(&mut self, by: LastTurn) {
        let at = by.ended_at_ms.unwrap_or(0);
        let known = self.last_turn.ended_at_ms.unwrap_or(i64::MIN);
        if self.turn_since(at) || known > at {
            return;
        }
        let menu = by.menu || (known == at && self.last_turn.menu);
        self.last_turn = LastTurn { menu, ..by };
    }

    /// A turn started since the limit: the session no longer shows it.
    fn settle(&mut self) {
        let ended = self.last_turn.ended_at_ms;
        if ended.is_some_and(|at| self.turn_since(at)) {
            self.last_turn = LastTurn::default();
        }
    }

    fn is(&mut self, status: Option<String>, waiting_for: Option<String>, now: i64) {
        let status = status.unwrap_or_else(|| "idle".into());
        if self.status != status || self.status_ms == 0 {
            self.status_ms = now;
        }
        self.status = status;
        self.waiting_for = waiting_for;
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
    /// An install, a removal or a look at the mod is under way (`working`).
    pub working: bool,
    /// From how many percent of a window a session's mod reports each point more, at once (0: not
    /// said yet). In the answers to its reports.
    pub watch: f64,
    /// What would get a stopped session going now, with no account left: a sign-in, an offered reset.
    pub help: String,
    /// What a look at the mod has to say, for the daemon's journal and notifications.
    pub notes: Vec<(&'static str, Value)>,
    /// The sessions that introduced themselves since the daemon last looked.
    pub hellos: Vec<String>,
    /// The sessions whose conversation Claude has read again on another account, and how many tokens that took.
    pub rereads: Vec<(String, u64)>,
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
    /// A report from the mod (`mod.report`). Returns false when it names a session the hub does
    /// not know (to introduce again).
    pub fn report(&mut self, r: &Value, now: i64) -> bool {
        let Some(id) = text(r, "session", 100).filter(|s| !s.is_empty()) else {
            return false;
        };
        let protocol = r.get("protocol").and_then(Value::as_u64).unwrap_or(1) as u32;
        let kind = r.get("kind").and_then(Value::as_str).unwrap_or("");
        if kind == "hello" && !self.hellos.contains(&id) {
            self.hellos.push(id.clone());
        }
        if kind == "reread" {
            let tokens = r.get("tokens").and_then(Value::as_u64).unwrap_or(0);
            self.rereads.push((id.clone(), tokens));
        }
        // Since protocol 2, every report says it all: none depends on one that was lost.
        if protocol >= 2 || kind == "hello" {
            self.stands(&id, r, protocol, now);
            if let (Some(s), Some(limits)) = (self.sessions.get_mut(&id), limits_in(r)) {
                s.limits = limits;
                s.limits_at_ms = r.get("limits_at_ms").and_then(Value::as_i64).or(Some(now));
            }
            return true;
        }
        let Some(s) = self.sessions.get_mut(&id) else {
            return false;
        };
        s.seen_ms = now;
        match kind {
            "state" => {
                let at = r.get("at_ms").and_then(Value::as_i64).unwrap_or(now);
                s.is(text(r, "status", 20), text(r, "waiting_for", 40), now);
                if s.status == "busy" {
                    s.busy_at_ms = Some(at.max(s.busy_at_ms.unwrap_or(0)));
                }
                s.settle();
            }
            "title" => {
                if let Some(t) = text(r, "title", 80).filter(|t| !t.is_empty()) {
                    s.title = t;
                }
            }
            "limit" => s.stopped(limit_of(r, now)),
            "resume" => self.answers.push(json!({
                "session": id, "id": text(r, "id", 80), "outcome": text(r, "outcome", 20),
                "note": text(r, "note", 200),
            })),
            _ => {}
        }
        true
    }

    /// Where a session stands: an introduction, or any report since protocol 2.
    fn stands(&mut self, id: &str, r: &Value, protocol: u32, now: i64) {
        let known = self.sessions.contains_key(id);
        let said = |key: &str| r.get(key).and_then(Value::as_i64);
        let pid = said("pid").and_then(|p| u32::try_from(p).ok());
        // Another conversation than the one its process started with, and its mod loads again: it takes
        // another name.
        let shown = |s: &&Session| {
            s.pid.is_some() && s.pid == pid && s.conversation() == conversation_of(r, id)
        };
        let before = self.sessions.values().find(shown).map(|s| s.shown_ms);
        let s = self.sessions.entry(id.to_string()).or_default();
        let conversation = text(r, "conversation", 100);
        let moved = known && conversation.is_some() && s.conversation() != conversation_of(r, id);
        if moved {
            s.shown_ms = now;
        } else if !known {
            s.shown_ms = before.or(said("started_ms")).unwrap_or(now);
        }
        s.session = id.to_string();
        s.conversation = conversation;
        // A mod that reloaded (or restarted) no longer knows the first prompt: it says so with
        // `titled: false`, and the title the session already had stays.
        let titled = r.get("titled").and_then(Value::as_bool) != Some(false);
        if titled || !known || moved || s.title.is_empty() {
            s.title = text(r, "title", 80).unwrap_or_default();
        }
        s.cwd = text(r, "cwd", 1000);
        s.interactive = r.get("interactive").and_then(Value::as_bool) == Some(true);
        s.protocol = protocol;
        s.claude_version = text(r, "claude_version", 40);
        s.mod_version = text(r, "mod_version", 40);
        s.code = text(r, "code", 40);
        s.is(text(r, "status", 20), text(r, "waiting_for", 40), now);
        s.seen_ms = now;
        s.started_ms = said("started_ms").unwrap_or(now);
        s.pid = pid;
        if protocol >= 2 {
            // All there is to know, whatever was said before: its clock can be set back.
            s.busy_at_ms = said("busy_at_ms");
            s.turn_at_ms = said("turn_at_ms");
            s.turn_end = text(r, "turn_end", 20);
            s.last_turn = r.get("stop").and_then(LastTurn::read).unwrap_or_default();
        } else {
            s.busy_at_ms = s.busy_at_ms.max(said("busy_at_ms"));
            s.settle();
        }
        let request = r.get("request").filter(|q| q.is_object());
        if let Some(q) = request.filter(|q| s.answered.as_ref() != Some(*q)) {
            s.answered = Some(q.clone());
            self.answers.push(json!({
                "session": id, "id": text(q, "id", 80), "outcome": text(q, "outcome", 20),
                "note": text(q, "note", 200),
            }));
        }
    }

    /// Give a session's link a command; one of the same type that still waits is replaced.
    pub fn give(&mut self, id: &str, command: Value) {
        let q = self.queue.entry(id.to_string()).or_default();
        q.retain(|c| c["type"] != command["type"]);
        q.push_back(command);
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

    /// A command the link did not get (it ended while its poll waited): first in line for the next.
    pub fn give_back(&mut self, id: &str, command: Value) {
        if self.sessions.contains_key(id) && command["type"] != "hello" {
            self.queue
                .entry(id.to_string())
                .or_default()
                .push_front(command);
        }
    }

    /// Forget sessions whose link stopped polling.
    pub fn expire(&mut self, now: i64) {
        self.sessions
            .retain(|_, s| now - s.seen_ms < SESSION_TTL_MS);
        let alive = &self.sessions;
        self.queue.retain(|k, _| alive.contains_key(k));
    }
}

fn conversation_of<'a>(r: &'a Value, id: &'a str) -> &'a str {
    r.get("conversation").and_then(Value::as_str).unwrap_or(id)
}

/// The limit a `limit` report names: the session's own, or its agent's, with Claude Code's words and the
/// agent's model (a mod up to 0.18.1 tells neither).
pub fn limit_of(r: &Value, now: i64) -> LastTurn {
    let by = LastTurn::limit(
        text(r, "claim", 40),
        r.get("resets_at_ms").and_then(Value::as_i64),
        r.get("at_ms").and_then(Value::as_i64).unwrap_or(now),
    );
    LastTurn {
        message: text(r, "message", 200),
        model: text(r, "model", 80),
        plan: r["plan"] == true,
        ..by
    }
}

/// A request refused in the middle of a turn (a `step` report): the mod asks whether it can be made again.
pub struct Step {
    /// An agent's, not the main loop's.
    pub agent: bool,
    /// When it went, and how many times it was made again already.
    pub sent_ms: i64,
    pub tries: usize,
    /// The model it names, and the full window by the session's figures, if any.
    pub by: LastTurn,
    /// These figures were so before it went: they can be of an account Claude Code has left.
    pub stale: bool,
    /// Claude Code tried it again by itself before it gave up.
    pub retried: bool,
}

pub fn step_of(r: &Value, now: i64) -> Step {
    let by = limit_of(r, now);
    Step {
        agent: r["agent"] == true,
        sent_ms: r["sent_ms"].as_i64().unwrap_or(now),
        tries: r["tries"].as_u64().unwrap_or(0) as usize,
        by,
        stale: r["stale"] == true,
        retried: r["retried"] == true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number() {
        assert!(at_least("2.1.337", MIN_CLAUDE));
        assert!(at_least("2.1.333", MIN_CLAUDE));
        assert!(!at_least("2.1.332", MIN_CLAUDE));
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
        // Written before the module that reads it: a session may start in between.
        assert!(f[0].0.ends_with("where.js"));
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
        let w = &f[0].1;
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
    fn an_older_mods_session_shows_its_limit_until_it_is_busy_again() {
        let t = now_ms() - 600_000;
        let mut h = ModHub::default();
        h.report(&hello("a"), t);
        let limit = |h: &mut ModHub, at: i64| {
            let r = json!({"kind": "limit", "session": "a", "claim": "five_hour", "at_ms": at});
            assert!(h.report(&r, at));
            h.sessions["a"].hit_limit()
        };
        let busy = |h: &mut ModHub, at: i64| {
            let r = json!({"kind": "state", "session": "a", "status": "busy", "at_ms": at});
            h.report(&r, at);
            h.sessions["a"].hit_limit()
        };
        assert!(limit(&mut h, t + 8_900));
        // Claude Code's own /rate-limit-options comes at once.
        assert!(busy(&mut h, t + 9_100));
        assert!(!busy(&mut h, t + 40_000));
        // A limit older than that is not one any more.
        assert!(!limit(&mut h, t + 30_000));
        assert!(limit(&mut h, t + 50_000));
    }

    /// Any report since protocol 2.
    fn stands(more: Value) -> Value {
        let mut r = json!({"kind": "state", "protocol": 2, "session": "c1.7", "conversation": "c1", "title": "Fix the login",
            "titled": true, "interactive": true, "status": "idle", "busy_at_ms": null, "turn_at_ms": null, "stop": null, "request": null});
        for (k, v) in more.as_object().unwrap() {
            r[k] = v.clone();
        }
        r
    }

    /// Whether a session opened the conversation it shows is known whatever its mod does.
    #[test]
    fn since_when_a_session_shows_its_conversation() {
        let mut h = ModHub::default();
        let start = json!({"kind": "hello", "pid": 7, "started_ms": 500});
        h.report(&stands(start), 1_000);
        assert!(h.sessions["c1.7"].opened() && h.sessions["c1.7"].shown_ms == 500);
        h.report(&stands(json!({"pid": 7, "turn_at_ms": 1_200})), 1_210);
        assert!(!h.sessions["c1.7"].opened());
        // Its mod loads again: it forgot its turns, not the conversation it shows.
        let again = json!({"kind": "hello", "pid": 7, "started_ms": 2_000});
        h.report(&stands(again.clone()), 2_010);
        assert_eq!(h.sessions["c1.7"].shown_ms, 500);
        // /resume: another conversation, whatever turn it had in the one before.
        let other = json!({"pid": 7, "conversation": "c2", "turn_at_ms": 2_500});
        h.report(&stands(other), 3_000);
        assert!(h.sessions["c1.7"].opened() && h.sessions["c1.7"].shown_ms == 3_000);
        // Its mod loads again there, and takes another name.
        let mut named = stands(again);
        (named["session"], named["conversation"]) = (json!("c2.7"), json!("c2"));
        h.report(&named, 4_000);
        assert_eq!(h.sessions["c2.7"].shown_ms, 3_000);
    }

    #[test]
    fn since_protocol_2_any_report_says_it_all() {
        let mut h = ModHub::default();
        let stop = json!({"at_ms": 1_000, "how": "stop_failure", "claim": "seven_day", "resets_at_ms": 9_000, "message": "You've hit your weekly limit", "menu": true});
        // The first thing the hub hears of the session is its limit.
        h.report(&stands(json!({"kind": "limit", "stop": stop})), 1_100);
        let s = &h.sessions["c1.7"];
        assert!(s.interactive && s.hit_limit() && !s.older_mod());
        assert_eq!(s.last_turn.limit_kind.as_deref(), Some("seven_day"));
        assert!(s.last_turn.menu && !s.last_turn.before);
        // Busy, for as long as it likes, with no turn: still stopped.
        let command = json!({"status": "busy", "busy_at_ms": 1_200, "stop": stop});
        h.report(&stands(command), 1_300);
        assert!(h.sessions["c1.7"].hit_limit());
        // A turn ends it; a stop told again from before does not bring it back.
        let turn = json!({"turn_at_ms": 3_000, "turn_end": "answer"});
        h.report(&stands(turn), 3_000);
        assert!(!h.sessions["c1.7"].hit_limit());
        assert_eq!(h.sessions["c1.7"].turn_end.as_deref(), Some("answer"));
        h.report(&stands(json!({"stop": stop, "turn_at_ms": 3_000})), 3_100);
        assert!(!h.sessions["c1.7"].hit_limit());
        // Its clock went back an hour: what it says now holds.
        let mut earlier = stop.clone();
        earlier["at_ms"] = json!(500);
        let back = json!({"stop": earlier, "turn_at_ms": 400});
        h.report(&stands(back), 3_200);
        assert_eq!(h.sessions["c1.7"].stopped_at(), Some(500));
        // /clear: another conversation, and its own title.
        let cleared = json!({"conversation": "c2", "title": "w", "titled": false});
        h.report(&stands(cleared), 5_000);
        let s = &h.sessions["c1.7"];
        assert_eq!((s.conversation(), s.title.as_str()), ("c2", "w"));
    }

    #[test]
    fn an_answer_said_again_with_every_report_counts_once() {
        let mut h = ModHub::default();
        for outcome in ["needs_you", "needs_you", "sent", "sent"] {
            let request = json!({"id": "1.1", "outcome": outcome, "note": null});
            h.report(&stands(json!({"request": request})), 1);
        }
        let outcomes: Vec<_> = h.answers.iter().map(|a| a["outcome"].clone()).collect();
        assert_eq!(outcomes, ["needs_you", "sent"]);
    }

    #[test]
    fn a_command_not_delivered_comes_first_again() {
        let mut h = ModHub::default();
        h.report(&hello("a"), 0);
        for (kind, id) in [("resume", 1), ("cancel", 1), ("resume", 2)] {
            h.give("a", json!({"type": kind, "id": id}));
        }
        // One resume at a time: the later one replaced the first.
        let c = h.next("a", 1).unwrap();
        assert_eq!(c, json!({"type": "cancel", "id": 1}));
        h.give_back("a", c.clone());
        h.give_back("a", json!({"type": "hello"}));
        assert_eq!(h.next("a", 1), Some(c));
        assert_eq!(h.next("a", 1).unwrap()["id"], 2);
    }

    #[test]
    fn working_ends_whatever_happens() {
        let hub: Arc<Mutex<ModHub>> = Default::default();
        let inside = hub.clone();
        let r = std::thread::spawn(move || {
            let _w = working(&inside, Duration::ZERO).unwrap();
            assert!(working(&inside, Duration::ZERO).is_none());
            panic!("claude printed something nobody expected");
        });
        assert!(r.join().is_err());
        assert!(working(&hub, Duration::ZERO).is_some());
    }

    // ---- looking after it -------------------------------------------------------------------

    #[test]
    fn installs_itself_when_it_should() {
        let absent = ModStatus {
            claude: Some("2.1.352".into()),
            supported: true,
            ..Default::default()
        };
        assert!(installs(&absent, true, false));
        // The setting off, or this Claude Code refused this version of it already.
        assert!(!installs(&absent, false, false));
        assert!(!installs(&absent, true, true));
        // A Claude Code too old, or one that did not answer; the mod there already.
        let with = |change: &dyn Fn(&mut ModStatus)| {
            let mut st = absent.clone();
            change(&mut st);
            installs(&st, true, false)
        };
        assert!(!with(&|st| st.supported = false));
        assert!(!with(&|st| st.error = Some("no answer after 60 s".into())));
        assert!(!with(&|st| st.installed = Some("1.0.0".into())));
    }

    #[test]
    fn the_mods_code_has_a_name_of_its_own() {
        let p = Paths::from_env();
        let where_js = |version: &str| files(&p, version, None)[0].1.clone();
        let line = format!("export const CODE = \"{}\"\n", code());
        assert!(!code().is_empty());
        assert!(where_js("1.0.0").contains(&line) && where_js("2.0.0").contains(&line));
    }

    #[test]
    fn a_plugin_claude_code_cannot_load_is_not_current() {
        let folder = Path::new("/state/claude-mod/bascule");
        let entry = |more: Value| {
            let mut p = json!({"id": PLUGIN, "scope": "user", "enabled": true, "version": env!("CARGO_PKG_VERSION")});
            for (k, v) in more.as_object().unwrap() {
                p[k] = v.clone();
            }
            let mut st = ModStatus::default();
            read_entry(&mut st, &p, folder);
            st
        };
        let st = entry(json!({"readFromFolder": "/state/claude-mod/bascule"}));
        assert!(st.current && st.enabled && st.error.is_none());
        // Its folder is gone (observed with 2.1.352): enabled, the right version, and an error.
        let st = entry(json!({"errors": ["Marketplace bascule failed to load: cache-miss"]}));
        assert!(!st.current);
        assert_eq!(
            st.error.as_deref(),
            Some("Marketplace bascule failed to load: cache-miss")
        );
        assert_eq!(st.installed.as_deref(), Some(env!("CARGO_PKG_VERSION")));
        assert!(!entry(json!({"readFromFolder": "/elsewhere"})).current);
        assert!(!entry(json!({"folderVersion": "0.0.1"})).current);
    }

    #[test]
    fn a_refused_module_says_why() {
        // The shape of `claude plugin validate --json` (2.1.352).
        let report = json!({"success": false, "manifest": {"errors": []}, "contents": [
            {"file": "hooks.json", "errors": [{"path": "modules../register.js", "message": "\"turn.begun\" is not an event", "code": null}]}]});
        assert_eq!(errors_of(&report), "\"turn.begun\" is not an event");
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
        match read_version(&p) {
            Ok(Some(v)) if at_least(&v, MIN_CLAUDE) => {}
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
        // Its folder is gone (a state folder cleaned): Claude Code still lists it, and loads
        // nothing. The next look brings it back.
        std::fs::remove_dir_all(dir(&p)).unwrap();
        let st = status(&p);
        assert!(st.installed.is_some() && !st.current, "{st:?}");
        assert!(st.error.is_some(), "{st:?}");
        let st = sync(&p);
        assert!(st.current && st.error.is_none(), "{st:?}");
        // A module this Claude Code refuses is said.
        let good = std::fs::read_to_string(&reg).unwrap();
        std::fs::write(&reg, good.replace("on('turn.start'", "on('turn.begun'")).unwrap();
        let st = status(&p);
        assert!(!st.current, "{st:?}");
        assert!(st.error.as_ref().unwrap().contains("turn.begun"), "{st:?}");
        std::fs::write(&reg, good).unwrap();
        // Removed: the plugin, its marketplace and its files.
        let st = remove(&p).unwrap();
        assert_eq!(st.installed, None);
        assert!(!dir(&p).exists());
        let settings = std::fs::read_to_string(root.join("claude/settings.json")).unwrap();
        assert!(!settings.contains(PLUGIN));
        // Removing again is not an error.
        assert_eq!(remove(&p).unwrap().installed, None);
        // The files an install left when Claude Code refused it: no removal, it is tried again.
        let kind = |note: &Option<(&'static str, Value)>| note.as_ref().map(|(k, _)| *k);
        let there = |what: &str| {
            let (st, note) = look_after(&p, true);
            assert!(st.current, "{what}: {st:?}");
            assert_eq!(kind(&note), Some("mod.install"), "{what}");
            assert_eq!(kind(&look_after(&p, true).1), None, "{what}");
        };
        write_files(&p).unwrap();
        there("files left there");
        // Nor is a list that lost it, or a Claude Code folder made anew.
        std::fs::write(root.join("claude/plugins/installed_plugins.json"), "").unwrap();
        there("an empty list");
        std::fs::remove_dir_all(root.join("claude")).unwrap();
        there("a folder made anew");
        // The person removed it with a version up to 0.18.1: it stays removed, until they say so.
        let wanted = || {
            let s = crate::config::Settings::load(&p.settings_file()).unwrap();
            s.offer_claude_mod
        };
        remove(&p).unwrap();
        let said = |data: Value| crate::observe::log(&p, "mod.remove", data);
        said(json!({"ok": false, "error": "busy"}));
        assert!(look_after(&p, true).0.installed.is_some() && wanted());
        remove(&p).unwrap();
        said(json!({"ok": true, "error": null}));
        let (st, note) = look_after(&p, true);
        assert_eq!((st.installed, wanted()), (None, false));
        let (kind, data) = note.unwrap();
        crate::observe::log(&p, kind, data);
        want(&p, true);
        assert!(look_after(&p, true).0.installed.is_some());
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
