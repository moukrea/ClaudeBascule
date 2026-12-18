//! Self-update: the latest GitHub release, compared with this build's version.
//!
//! An update runs the release's own installer (`install.sh`, `install.ps1`), which checks the
//! archive against the release's `SHA256SUMS`, replaces the binaries and restarts the service and
//! the window. The « Update » button starts it from the window; the service starts it on its own
//! (automatic updates), from the installer of the exact version it found, which it first checks
//! against the same `SHA256SUMS`. Either way `update.json` in the state folder says which update
//! runs, and the next service says whether it installed.

use crate::paths::Paths;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub const REPO: &str = "moukrea/ClaudeBascule";

#[derive(Clone, Debug, Serialize, Default)]
pub struct UpdateState {
    pub current: String,
    pub latest: Option<String>,
    pub available: bool,
    pub notes: Option<String>,
    pub url: Option<String>,
    pub checked_at: Option<i64>,
    pub error: Option<String>,
    /// The version the service is installing on its own, while it does.
    pub installing: Option<String>,
    /// The last update this service started on: shown once by the app (« updated to X »).
    pub installed: Option<Attempt>,
}

impl UpdateState {
    /// A new check's result, keeping what this service knows of its own updates.
    pub fn refresh(&mut self, checked: UpdateState) {
        let (installing, installed) = (self.installing.take(), self.installed.take());
        *self = UpdateState {
            installing,
            installed,
            ..checked
        };
    }
}

/// `v1.2.3` / `1.2.3` → (1, 2, 3); pre-release suffixes are ignored.
pub fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let v = v.trim().trim_start_matches('v');
    let core = v.split(['-', '+']).next()?;
    let mut it = core.split('.').map(|x| x.parse::<u64>().ok());
    Some((
        it.next()??,
        it.next().flatten().unwrap_or(0),
        it.next().flatten().unwrap_or(0),
    ))
}

pub fn newer(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

pub fn check(current: &str) -> UpdateState {
    let mut st = UpdateState {
        current: current.to_string(),
        checked_at: Some(chrono::Utc::now().timestamp_millis()),
        ..Default::default()
    };
    match releases() {
        Ok(list) => {
            if let Some(latest) = list.first() {
                st.available = newer(&latest.tag, current);
                st.latest = Some(latest.tag.trim_start_matches('v').to_string());
                st.url = latest.url.clone();
                st.notes = Some(notes_since(&list, current));
            } else {
                st.error = Some("no release published yet".into());
            }
        }
        Err(e) => st.error = Some(format!("{e:#}")),
    }
    st
}

#[derive(Debug, Clone)]
pub struct Release {
    pub tag: String,
    pub body: String,
    pub url: Option<String>,
}

/// Published releases (no drafts, no pre-releases), newest version first.
fn releases() -> Result<Vec<Release>> {
    let resp = crate::net::agent()
        .get(&format!(
            "https://api.github.com/repos/{REPO}/releases?per_page=30"
        ))
        .set("Accept", "application/vnd.github+json")
        .set(
            "User-Agent",
            &format!("claude-bascule/{}", env!("CARGO_PKG_VERSION")),
        )
        .timeout(std::time::Duration::from_secs(20))
        .call();
    let v: Value = match resp {
        Ok(r) => r.into_json()?,
        Err(ureq::Error::Status(code, _)) => anyhow::bail!("GitHub answered HTTP {code}"),
        Err(e) => return Err(e).context("GitHub unreachable"),
    };
    let mut list: Vec<Release> = v
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| {
            !r.get("draft").and_then(Value::as_bool).unwrap_or(false)
                && !r
                    .get("prerelease")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
        })
        .filter_map(|r| {
            Some(Release {
                tag: r.get("tag_name")?.as_str()?.to_string(),
                body: r
                    .get("body")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                url: r
                    .get("html_url")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            })
        })
        .filter(|r| parse_version(&r.tag).is_some())
        .collect();
    list.sort_by_key(|r| std::cmp::Reverse(parse_version(&r.tag)));
    Ok(list)
}

/// What changed since `current`: each newer release's notes under `# <version>`, newest first.
pub fn notes_since(list: &[Release], current: &str) -> String {
    let mut out = String::new();
    for r in list.iter().filter(|r| newer(&r.tag, current)).take(15) {
        out.push_str(&format!("# {}\n", r.tag.trim_start_matches('v')));
        for line in r
            .body
            .lines()
            .filter(|l| !l.starts_with("Install or update"))
        {
            out.push_str(line);
            out.push('\n');
        }
        out.push('\n');
    }
    out
}

/// The command that installs the latest release over this one (and restarts everything).
pub fn install_command() -> (String, Vec<String>) {
    if cfg!(windows) {
        (
            "powershell".into(),
            vec![
                "-NoProfile".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-Command".into(),
                format!("irm https://github.com/{REPO}/releases/latest/download/install.ps1 | iex"),
            ],
        )
    } else {
        ("sh".into(), vec!["-c".into(), format!("curl -fsSL https://github.com/{REPO}/releases/latest/download/install.sh | CLAUDE_BASCULE_RELAUNCH=1 sh")])
    }
}

/// An update under way, or the last one that did not install (`update.json`, state folder).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Attempt {
    /// The version that was running.
    pub from: String,
    /// The version being installed (the one installed, once it is).
    pub to: String,
    pub at_ms: i64,
    /// Started by the service on its own, rather than by the « Update » button.
    #[serde(default)]
    pub auto: bool,
    /// Why it did not install, once known. The service does not try that version again on its
    /// own for a day.
    #[serde(default)]
    pub failed: Option<String>,
}

/// How long an installer may take before the update counts as failed: the next service starts
/// on the new version well within it.
pub const INSTALL_TIMEOUT_MS: i64 = 10 * 60 * 1000;
/// A version that did not install is tried again on its own after this.
pub const RETRY_MS: i64 = 24 * 3600 * 1000;

pub fn attempt_file(paths: &Paths) -> PathBuf {
    paths.state.join("update.json")
}

/// The installer's exit code (or why it could not start), written when it ends.
pub fn exit_file(paths: &Paths) -> PathBuf {
    paths.state.join("update.exit")
}

/// The installer's output, for when an update does not finish.
pub fn log_file(paths: &Paths) -> PathBuf {
    paths.state.join("update.log")
}

pub fn load_attempt(paths: &Paths) -> Option<Attempt> {
    let text = std::fs::read_to_string(attempt_file(paths)).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn save_attempt(paths: &Paths, a: &Attempt) -> Result<()> {
    crate::store::atomic_write(&attempt_file(paths), &serde_json::to_value(a)?)
}

/// Record an update about to start: the service then starts none of its own, and the next one
/// says whether it installed. The installer's last exit code is forgotten.
pub fn begin(paths: &Paths, to: &str, auto: bool) -> Result<Attempt> {
    let a = Attempt {
        from: env!("CARGO_PKG_VERSION").into(),
        to: to.trim_start_matches('v').into(),
        at_ms: chrono::Utc::now().timestamp_millis(),
        auto,
        failed: None,
    };
    let _ = std::fs::remove_file(exit_file(paths));
    save_attempt(paths, &a)?;
    Ok(a)
}

/// What became of an update, seen from the version running now.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// The version running is newer than the one the update started from.
    Installed,
    /// The installer still runs, or the service it restarts is not up yet.
    Running,
    Failed(String),
}

/// `exit`: the exit file's text, when the installer ended (a code, or why it could not start).
pub fn outcome(a: &Attempt, current: &str, exit: Option<&str>, now_ms: i64) -> Outcome {
    if newer(current, &a.from) {
        return Outcome::Installed;
    }
    if let Some(why) = &a.failed {
        return Outcome::Failed(why.clone());
    }
    match exit.map(str::trim) {
        Some("0") | None => {}
        Some(text) => {
            return Outcome::Failed(match text.parse::<i32>() {
                Ok(code) => format!("the installer stopped (exit code {code})"),
                Err(_) => text.to_string(),
            })
        }
    }
    if now_ms - a.at_ms > INSTALL_TIMEOUT_MS {
        return Outcome::Failed("the service did not restart on the new version".into());
    }
    Outcome::Running
}

/// The version to install on its own now, if any: a newer release was found, no update is under
/// way, and that version did not fail in the last day.
pub fn due(st: &UpdateState, attempt: Option<&Attempt>, now_ms: i64) -> Option<String> {
    let latest = st.latest.as_deref().filter(|_| st.available)?;
    if !newer(latest, &st.current) {
        return None;
    }
    match attempt {
        None => Some(latest.to_string()),
        Some(a) if a.failed.is_some() => {
            let other = parse_version(&a.to) != parse_version(latest);
            (other || now_ms - a.at_ms > RETRY_MS).then(|| latest.to_string())
        }
        Some(_) => None,
    }
}

/// The folder the installer puts the binaries in.
fn install_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(|d| PathBuf::from(d).join("Programs").join("ClaudeBascule"))
    } else if cfg!(target_os = "macos") {
        Some(crate::paths::home_dir().join("Applications/Claude Bascule.app/Contents/MacOS"))
    } else {
        Some(crate::paths::home_dir().join(".local").join("bin"))
    }
}

/// This program runs from where the installer puts it: the service updates only that copy on its
/// own (never a build run from a source tree, which the installer would not replace).
pub fn installed_copy() -> bool {
    let (Some(dir), Ok(exe)) = (install_dir(), std::env::current_exe()) else {
        return false;
    };
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    exe.parent().map(canon) == Some(canon(&dir))
}

/// This platform's installer, as the release names it.
pub const INSTALLER: &str = if cfg!(windows) {
    "install.ps1"
} else {
    "install.sh"
};

/// `data` is the file `name` the release's `SHA256SUMS` (`sha256sum` output) lists.
pub fn checksum_ok(sums: &str, name: &str, data: &[u8]) -> bool {
    use sha2::{Digest, Sha256};
    let got = format!("{:x}", Sha256::digest(data));
    sums.lines().any(|line| {
        let mut it = line.split_whitespace();
        let (Some(want), Some(file)) = (it.next(), it.next()) else {
            return false;
        };
        file.trim_start_matches('*') == name && want.eq_ignore_ascii_case(&got)
    })
}

fn download(url: &str, cap: u64) -> Result<Vec<u8>> {
    use std::io::Read;
    let resp = crate::net::agent()
        .get(url)
        .set(
            "User-Agent",
            &format!("claude-bascule/{}", env!("CARGO_PKG_VERSION")),
        )
        .timeout(std::time::Duration::from_secs(60))
        .call();
    let r = match resp {
        Ok(r) => r,
        Err(ureq::Error::Status(code, _)) => anyhow::bail!("GitHub answered HTTP {code}"),
        Err(e) => return Err(e).context("GitHub unreachable"),
    };
    let mut data = vec![];
    r.into_reader().take(cap).read_to_end(&mut data)?;
    Ok(data)
}

/// Download `version`'s installer and check it against the release's `SHA256SUMS`; saved in the
/// state folder. An installer that does not match is not saved.
pub fn fetch_installer(paths: &Paths, version: &str) -> Result<PathBuf> {
    let base = format!(
        "https://github.com/{REPO}/releases/download/v{}",
        version.trim_start_matches('v')
    );
    let sums = download(&format!("{base}/SHA256SUMS"), 1 << 20)
        .context("the release's checksums could not be downloaded")?;
    let script = download(&format!("{base}/{INSTALLER}"), 4 << 20)
        .context("the installer could not be downloaded")?;
    if !checksum_ok(&String::from_utf8_lossy(&sums), INSTALLER, &script) {
        anyhow::bail!("the installer does not match the release's checksum: not run");
    }
    let text = String::from_utf8(script).context("the installer is not text")?;
    let path = paths.state.join(INSTALLER);
    crate::store::atomic_write_text(&path, &text, 0o600)?;
    Ok(path)
}

/// Linux and macOS: the shell around the installer, which keeps its output and its exit code. A
/// file rather than `sh -c`: systemd expands `$` in a unit's command line.
const RUNNER: &str = "sh \"$1\" >\"$2\" 2>&1\necho $? >\"$3\"\n";

/// The command that runs a downloaded installer. On Linux and macOS its output goes to `log` and
/// its exit code to `exit` (through `RUNNER`, written next to it); on Windows the caller waits for
/// it (`spawn_detached` gives the child).
pub fn installer_command(script: &Path, log: &Path, exit: &Path) -> Result<(String, Vec<String>)> {
    let s = |p: &Path| p.to_string_lossy().to_string();
    if cfg!(windows) {
        return Ok((
            "powershell".into(),
            vec![
                "-NoProfile".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-File".into(),
                s(script),
            ],
        ));
    }
    let runner = script.with_file_name("update-run.sh");
    crate::store::atomic_write_text(&runner, RUNNER, 0o600)?;
    Ok(("sh".into(), vec![s(&runner), s(script), s(log), s(exit)]))
}

/// Start an installer on its own, so that it outlives the service and the window it stops and
/// starts again. Linux: a systemd unit of its own (the service's and the window's units stop all
/// their processes), with the session's display to open the window again; otherwise, and on
/// macOS, a process group of its own (launchd stops the service's group); Windows: a process
/// group of its own, out of the window's job if allowed, with a hidden console (PowerShell runs
/// nothing without one). `env` is added to the environment. Its output goes to `log` (on Linux
/// under systemd: to the user journal). The child is returned when it was started directly.
pub fn spawn_detached(
    program: &str,
    args: &[String],
    env: &[(&str, String)],
    log: &Path,
) -> std::io::Result<Option<std::process::Child>> {
    #[cfg(target_os = "linux")]
    {
        let mut cmd = std::process::Command::new("systemd-run");
        cmd.args(["--user", "--collect", "--quiet", "--unit"])
            .arg(format!(
                "claude-bascule-update-{}-{}",
                std::process::id(),
                chrono::Utc::now().timestamp_millis()
            ));
        for k in [
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XDG_RUNTIME_DIR",
            "DBUS_SESSION_BUS_ADDRESS",
            "XDG_CURRENT_DESKTOP",
            "XDG_SESSION_TYPE",
            "PATH",
            "HOME",
        ] {
            if let Ok(v) = std::env::var(k) {
                cmd.arg(format!("--setenv={k}={v}"));
            }
        }
        for (k, v) in env {
            cmd.arg(format!("--setenv={k}={v}"));
        }
        cmd.arg(program).args(args);
        if crate::platform::detach(&mut cmd)
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
        {
            return Ok(None);
        }
    }
    let spawn = |extra_flags: u32| {
        let mut cmd = std::process::Command::new(program);
        cmd.args(args).stdin(std::process::Stdio::null());
        for (k, v) in env {
            cmd.env(k, v);
        }
        match std::fs::File::create(log) {
            Ok(f) => {
                if let Ok(f2) = f.try_clone() {
                    cmd.stdout(f2);
                }
                cmd.stderr(f);
            }
            Err(_) => {
                cmd.stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW | extra_flags);
        }
        #[cfg(not(windows))]
        let _ = extra_flags;
        cmd.spawn()
    };
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    spawn(if cfg!(windows) {
        CREATE_BREAKAWAY_FROM_JOB
    } else {
        0
    })
    .or_else(|_| spawn(0))
    .map(Some)
}

/// Install `version` on its own (the service's automatic updates): download its installer, check
/// it, and start it. `open_window`: the installer opens the window again at the end (it was
/// open). Errors (and, on Windows, the installer's exit code) go to the exit file.
pub fn install(paths: &Paths, version: &str, open_window: bool) {
    let exit = exit_file(paths);
    let log = log_file(paths);
    let ended = |what: String| {
        let _ = crate::store::atomic_write_text(&exit, &what, 0o600);
    };
    let script = match fetch_installer(paths, version) {
        Ok(p) => p,
        Err(e) => return ended(format!("{e:#}")),
    };
    let (program, args) = match installer_command(&script, &log, &exit) {
        Ok(c) => c,
        Err(e) => return ended(format!("the installer could not start: {e:#}")),
    };
    let mut env = vec![
        (
            "CLAUDE_BASCULE_VERSION",
            version.trim_start_matches('v').to_string(),
        ),
        ("CLAUDE_BASCULE_RELAUNCH", "1".to_string()),
    ];
    if !open_window {
        env.push(("CLAUDE_BASCULE_NO_LAUNCH", "1".to_string()));
    }
    match spawn_detached(&program, &args, &env, &log) {
        Err(e) => ended(format!("the installer could not start: {e}")),
        // Linux and macOS: the shell around the installer writes its exit code.
        Ok(Some(mut child)) if cfg!(windows) => {
            if let Ok(status) = child.wait() {
                ended(status.code().unwrap_or(-1).to_string());
            }
        }
        Ok(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch folder removed at the end of the test.
    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn tmp(tag: &str) -> Tmp {
        let root =
            std::env::temp_dir().join(format!("bascule-update-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Tmp(root)
    }

    #[test]
    fn notes_of_every_missed_version() {
        let r = |t: &str, b: &str| Release {
            tag: t.into(),
            body: b.into(),
            url: None,
        };
        let list = vec![
            r(
                "v0.4.0",
                "## New\n- browser\n- the README screenshots\nInstall or update: see the README",
            ),
            r("v0.3.0", "## New\n- waits"),
            r("v0.2.2", "## Fixes\n- x"),
        ];
        let n = notes_since(&list, "0.2.2");
        assert!(n.starts_with("# 0.4.0\n## New\n- browser\n- the README screenshots\n"));
        assert!(n.contains("# 0.3.0\n## New\n- waits"));
        assert!(!n.contains("0.2.2") && !n.contains("Install or update"));
    }

    #[test]
    fn an_installer_runs_only_if_the_release_lists_its_checksum() {
        let script = b"#!/bin/sh\necho hi\n";
        let sums = "0d5c4c4b6c1e4e2a7d0c1c0e5d0f8b6f5b4b3c2a1f0e9d8c7b6a5f4e3d2c1b0a  claude-bascule-linux-x86_64.tar.gz\n\
                    82c0dc9c3f4d4d1bf8b0bd4b9e2aeb0d3b3f1e6f0eb2ef4c5b3a2f8b9e6c1d7a  install.ps1\n";
        use sha2::{Digest, Sha256};
        let good = format!("{:x}", Sha256::digest(script));
        let listed = format!("{sums}{good}  install.sh\n");
        assert!(checksum_ok(&listed, "install.sh", script));
        // `sha256sum -b` marks binary files with '*'; uppercase hex is the same digest.
        assert!(checksum_ok(
            &format!("{} *install.sh", good.to_uppercase()),
            "install.sh",
            script
        ));
        // Another file's line, a changed script, no line: refused.
        assert!(!checksum_ok(&listed, "install.ps1", script));
        assert!(!checksum_ok(
            &listed,
            "install.sh",
            b"#!/bin/sh\necho changed\n"
        ));
        assert!(!checksum_ok(sums, "install.sh", script));
        assert!(!checksum_ok("", "install.sh", script));
    }

    fn state(current: &str, latest: &str) -> UpdateState {
        UpdateState {
            current: current.into(),
            latest: Some(latest.into()),
            available: newer(latest, current),
            ..Default::default()
        }
    }

    #[test]
    fn a_newer_release_is_installed_once_and_a_failed_one_a_day_later() {
        let now = 1_000_000_000_000;
        assert_eq!(
            due(&state("0.16.1", "0.17.0"), None, now).as_deref(),
            Some("0.17.0")
        );
        assert_eq!(due(&state("0.17.0", "0.17.0"), None, now), None);
        // A failed check reports no version.
        let mut st = state("0.16.1", "0.17.0");
        st.available = false;
        assert_eq!(due(&st, None, now), None);
        // An update under way (the service's or the button's): none of its own.
        let running = Attempt {
            from: "0.16.1".into(),
            to: "0.17.0".into(),
            at_ms: now - 1000,
            ..Default::default()
        };
        assert_eq!(due(&state("0.16.1", "0.17.0"), Some(&running), now), None);
        let failed = Attempt {
            failed: Some("exit 1".into()),
            ..running.clone()
        };
        assert_eq!(due(&state("0.16.1", "0.17.0"), Some(&failed), now), None);
        assert_eq!(
            due(&state("0.16.1", "0.17.0"), Some(&failed), now + RETRY_MS).as_deref(),
            Some("0.17.0")
        );
        // A newer release than the one that failed goes at once.
        assert_eq!(
            due(&state("0.16.1", "0.17.1"), Some(&failed), now).as_deref(),
            Some("0.17.1")
        );
    }

    #[test]
    fn an_update_is_installed_running_or_failed() {
        let at = 1_000_000_000_000;
        let a = Attempt {
            from: "0.16.1".into(),
            to: "0.17.0".into(),
            at_ms: at,
            auto: true,
            failed: None,
        };
        assert_eq!(outcome(&a, "0.17.0", None, at + 5000), Outcome::Installed);
        // The button installs the latest release, which may be newer than the one it offered.
        assert_eq!(
            outcome(&a, "0.17.1", Some("0"), at + 5000),
            Outcome::Installed
        );
        assert_eq!(outcome(&a, "0.16.1", None, at + 5000), Outcome::Running);
        // Installed, the service restarting: still running until the timeout.
        assert_eq!(
            outcome(&a, "0.16.1", Some("0\n"), at + 5000),
            Outcome::Running
        );
        assert_eq!(
            outcome(&a, "0.16.1", Some("1\n"), at + 5000),
            Outcome::Failed("the installer stopped (exit code 1)".into())
        );
        assert_eq!(
            outcome(
                &a,
                "0.16.1",
                Some("the installer does not match"),
                at + 5000
            ),
            Outcome::Failed("the installer does not match".into())
        );
        assert!(matches!(
            outcome(&a, "0.16.1", None, at + INSTALL_TIMEOUT_MS + 1),
            Outcome::Failed(_)
        ));
    }

    #[test]
    fn a_check_keeps_what_the_service_knows_of_its_updates() {
        let mut st = state("0.16.1", "0.17.0");
        st.installing = Some("0.17.0".into());
        st.installed = Some(Attempt {
            from: "0.16.0".into(),
            to: "0.16.1".into(),
            ..Default::default()
        });
        st.refresh(state("0.16.1", "0.17.1"));
        assert_eq!(st.latest.as_deref(), Some("0.17.1"));
        assert_eq!(st.installing.as_deref(), Some("0.17.0"));
        assert_eq!(st.installed.as_ref().unwrap().to, "0.16.1");
    }

    #[test]
    fn an_attempt_survives_the_restart() {
        let dir = tmp("attempt");
        let mut paths = Paths::from_env();
        paths.state = dir.0.join("state");
        assert!(load_attempt(&paths).is_none());
        std::fs::create_dir_all(&paths.state).unwrap();
        std::fs::write(exit_file(&paths), "1").unwrap();
        let a = begin(&paths, "v0.99.0", true).unwrap();
        assert_eq!(a.to, "0.99.0");
        assert_eq!(a.from, env!("CARGO_PKG_VERSION"));
        assert!(
            !exit_file(&paths).exists(),
            "the last exit code is forgotten"
        );
        assert_eq!(load_attempt(&paths), Some(a));
    }

    /// The shell around the installer (Linux, macOS) keeps its output and its exit code.
    #[cfg(unix)]
    #[test]
    fn the_installer_shell_writes_the_exit_code() {
        let dir = tmp("shell");
        let script = dir.0.join("install.sh");
        std::fs::write(
            &script,
            "set -eu\necho \"version $CLAUDE_BASCULE_VERSION\"\nexit 3\n",
        )
        .unwrap();
        let (log, exit) = (dir.0.join("update.log"), dir.0.join("update.exit"));
        let (program, args) = installer_command(&script, &log, &exit).unwrap();
        // No `$` reaches the command line (systemd would expand it).
        assert!(!args.iter().any(|a| a.contains('$')), "{args:?}");
        let status = std::process::Command::new(program)
            .args(&args)
            .env("CLAUDE_BASCULE_VERSION", "0.99.0")
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(std::fs::read_to_string(&exit).unwrap().trim(), "3");
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "version 0.99.0\n");
    }

    /// The installer started the way the service starts it (Linux: a systemd user unit of its own,
    /// with the environment given; macOS: a process group of its own). Ignored: it starts a unit
    /// in the user session of the machine it runs on.
    #[cfg(unix)]
    #[test]
    #[ignore]
    fn an_installer_started_on_its_own_reports_its_exit_code() {
        let dir = tmp("detached");
        let script = dir.0.join("install.sh");
        std::fs::write(
            &script,
            "echo \"version $CLAUDE_BASCULE_VERSION\"\nexit 4\n",
        )
        .unwrap();
        let (log, exit) = (dir.0.join("update.log"), dir.0.join("update.exit"));
        let (program, args) = installer_command(&script, &log, &exit).unwrap();
        spawn_detached(
            &program,
            &args,
            &[("CLAUDE_BASCULE_VERSION", "0.99.0".into())],
            &log,
        )
        .unwrap();
        let ended = || {
            std::fs::read_to_string(&exit)
                .map(|t| !t.trim().is_empty())
                .unwrap_or(false)
        };
        for _ in 0..100 {
            if ended() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert_eq!(std::fs::read_to_string(&exit).unwrap().trim(), "4");
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "version 0.99.0\n");
    }

    #[test]
    fn versions() {
        assert_eq!(parse_version("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_version("0.4.0-rc.1"), Some((0, 4, 0)));
        assert!(newer("v0.2.0", "0.1.9"));
        assert!(!newer("v0.1.0", "0.1.0"));
        assert!(newer("1.0.0", "0.9.12"));
    }
}
