//! Starting an installer so that it outlives the service and the window it stops and starts again.

use super::{exit_file, log_file, Package};
use crate::paths::Paths;
use anyhow::Result;
use std::path::Path;

/// What an installer is told in its environment. It is for one install: neither the service an
/// installer started nor the installers that service starts later may see it.
pub(super) const OPTIONS: [&str; 6] = [
    "CLAUDE_BASCULE_VERSION",
    "CLAUDE_BASCULE_ARCHIVE",
    "CLAUDE_BASCULE_NO_LAUNCH",
    "CLAUDE_BASCULE_RELAUNCH",
    "CLAUDE_BASCULE_ASKED",
    "CLAUDE_BASCULE_PUT_BACK",
];

/// Linux and macOS: the shell around the installer, which keeps its output and its exit code. A
/// file rather than `sh -c`: systemd expands `$` in a unit's command line.
const RUNNER: &str = "sh \"$1\" >\"$2\" 2>&1\necho $? >\"$3\"\n";

/// The command that runs a downloaded installer. On Linux and macOS its output goes to `log` and
/// its exit code to `exit` (through `RUNNER`, written next to it). On Windows the installer
/// writes `exit` itself, and is started as the install command starts it: where a group policy
/// asks for signed scripts, PowerShell runs no script file, whatever its options say.
pub fn installer_command(script: &Path, log: &Path, exit: &Path) -> Result<(String, Vec<String>)> {
    let s = |p: &Path| p.to_string_lossy().to_string();
    if cfg!(windows) {
        let file = s(script).replace('\'', "''");
        return Ok((
            "powershell".into(),
            vec![
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-Command".into(),
                format!(
                    "Get-Content -Raw -Encoding UTF8 -LiteralPath '{file}' | Invoke-Expression"
                ),
            ],
        ));
    }
    let runner = script.with_file_name("update-run.sh");
    crate::store::atomic_write_text(&runner, RUNNER, 0o600)?;
    Ok(("sh".into(), vec![s(&runner), s(script), s(log), s(exit)]))
}

/// The environment of what is started directly: this program's, without the options of the
/// installer that started it, nor, on Windows, PowerShell 7's module path (Windows PowerShell
/// then finds modules it cannot load; without it, it makes its own).
fn clean(cmd: &mut std::process::Command) {
    for k in OPTIONS {
        cmd.env_remove(k);
    }
    if cfg!(windows) {
        cmd.env_remove("PSModulePath");
    }
}

/// Start an installer on its own, so that it outlives the service and the window it stops and
/// starts again. Linux: a systemd unit of its own (the service's and the window's units stop all
/// their processes), with the session's display to open the window again; otherwise, and on macOS, a
/// process group of its own (launchd stops the service's group); Windows: a process group of its
/// own, out of the window's job if allowed, with a hidden console (PowerShell runs nothing without
/// one). `env` is added to the environment. Its output goes to `log` (on Linux under systemd: to
/// the user journal). The child is returned when it was started directly.
pub fn spawn_detached(
    program: &str,
    args: &[String],
    env: &[(&str, String)],
    log: &Path,
) -> std::io::Result<Option<std::process::Child>> {
    #[cfg(target_os = "linux")]
    {
        let mut cmd = std::process::Command::new("systemd-run");
        clean(&mut cmd);
        cmd.args(["--user", "--collect", "--quiet", "--unit"])
            .arg(format!(
                "claude-bascule-update-{}-{}",
                std::process::id(),
                chrono::Utc::now().timestamp_millis()
            ));
        // The unit starts with the user manager's environment, not with this program's.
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
        clean(&mut cmd);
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

/// Whether an installer is at work now: dist/install.sh and dist/install.ps1 hold this folder, with
/// their process number, one at a time, and touch it before each step in which the service may be
/// stopped. An older one was left by an installer that was ended with the computer: its number may be
/// another program's since.
pub fn installer_runs(paths: &Paths) -> bool {
    const TOUCHED: std::time::Duration = std::time::Duration::from_secs(10 * 60);
    let lock = paths.state.join("update-lock");
    let touched = std::fs::metadata(&lock).and_then(|m| m.modified());
    let pid = std::fs::read_to_string(lock.join("pid")).unwrap_or_default();
    touched.is_ok_and(|t| t.elapsed().is_ok_and(|age| age < TOUCHED))
        && pid
            .trim()
            .parse()
            .ok()
            .is_none_or(crate::platform::pid_alive)
}

/// Install a release that was downloaded and checked (`fetch`). `open_window`: the installer opens
/// the window again (it was open); `asked`: someone clicked « Update », rather than the service
/// deciding it. What stops the installer from starting goes to the exit file.
pub fn install(paths: &Paths, p: &Package, open_window: bool, asked: bool) {
    let mut env = vec![
        ("CLAUDE_BASCULE_VERSION", p.version.clone()),
        (
            "CLAUDE_BASCULE_ARCHIVE",
            p.archive.to_string_lossy().to_string(),
        ),
        ("CLAUDE_BASCULE_RELAUNCH", "1".to_string()),
    ];
    if !open_window {
        env.push(("CLAUDE_BASCULE_NO_LAUNCH", "1".to_string()));
    }
    if asked {
        env.push(("CLAUDE_BASCULE_ASKED", "1".to_string()));
    }
    start(paths, &p.installer, &env);
}

/// Start the installer `script`; its output and its exit code go to `update.log` and `update.exit`.
pub(super) fn start(paths: &Paths, script: &Path, env: &[(&str, String)]) {
    let (log, exit) = (log_file(paths), exit_file(paths));
    let _ = std::fs::remove_file(&exit);
    let failed = |e: String| {
        let why = format!("the installer could not start: {e}");
        let _ = crate::store::atomic_write_text(&exit, &why, 0o600);
    };
    match installer_command(script, &log, &exit) {
        Err(e) => failed(format!("{e:#}")),
        Ok((program, args)) => {
            if let Err(e) = spawn_detached(&program, &args, env, &log) {
                failed(e.to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch folder removed at the end of the test.
    struct Tmp(std::path::PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn tmp(tag: &str) -> Tmp {
        let root = std::env::temp_dir().join(format!("bascule-run-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Tmp(root)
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

    /// Windows: the installer's exit code comes back through `Invoke-Expression`, and the options of
    /// the install that started this program do not reach the next one.
    #[test]
    fn an_installer_does_not_see_the_options_of_the_last_one() {
        let dir = tmp("env");
        let mut cmd = std::process::Command::new("x");
        clean(&mut cmd);
        for k in OPTIONS {
            assert!(cmd.get_envs().any(|(n, v)| n == k && v.is_none()), "{k}");
        }
        #[cfg(windows)]
        {
            let script = dir.0.join("in'stall.ps1");
            std::fs::write(
                &script,
                "\"version: $env:CLAUDE_BASCULE_VERSION, no launch: $env:CLAUDE_BASCULE_NO_LAUNCH\"\r\n\
                 (Get-FileHash -Algorithm SHA256 -LiteralPath $env:windir\\win.ini).Hash.Length\r\nexit 7\r\n",
            )
            .unwrap();
            let log = dir.0.join("log");
            let (program, args) = installer_command(&script, &log, &dir.0.join("exit")).unwrap();
            // A service started from PowerShell 7, by an installer that opened no window.
            std::env::set_var("PSModulePath", r"C:\Program Files\PowerShell\7\Modules");
            std::env::set_var("CLAUDE_BASCULE_NO_LAUNCH", "1");
            let env = [("CLAUDE_BASCULE_VERSION", "0.99.0".to_string())];
            let mut child = spawn_detached(&program, &args, &env, &log)
                .unwrap()
                .unwrap();
            assert_eq!(child.wait().unwrap().code(), Some(7));
            let said = std::fs::read_to_string(&log).unwrap();
            assert!(
                said.contains("version: 0.99.0, no launch: \r\n64"),
                "{said}"
            );
        }
        let _ = &dir;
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
}
