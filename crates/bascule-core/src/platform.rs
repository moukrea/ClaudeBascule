//! Everything that differs between Linux, macOS and Windows: local IPC, notifications, starting
//! the mini-app, the macOS keychain, finding `claude` and `bascule`, detached processes.

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// A local stream: a Unix socket, or on Windows a TCP connection to 127.0.0.1 with a key.
pub enum Stream {
    #[cfg(unix)]
    Unix(std::os::unix::net::UnixStream),
    Tcp(std::net::TcpStream),
}

impl Stream {
    pub fn try_clone(&self) -> std::io::Result<Stream> {
        Ok(match self {
            #[cfg(unix)]
            Stream::Unix(s) => Stream::Unix(s.try_clone()?),
            Stream::Tcp(s) => Stream::Tcp(s.try_clone()?),
        })
    }
    pub fn set_read_timeout(&self, d: Option<Duration>) -> std::io::Result<()> {
        match self {
            #[cfg(unix)]
            Stream::Unix(s) => s.set_read_timeout(d),
            Stream::Tcp(s) => s.set_read_timeout(d),
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            #[cfg(unix)]
            Stream::Unix(s) => s.read(buf),
            Stream::Tcp(s) => s.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            #[cfg(unix)]
            Stream::Unix(s) => s.write(buf),
            Stream::Tcp(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            #[cfg(unix)]
            Stream::Unix(s) => s.flush(),
            Stream::Tcp(s) => s.flush(),
        }
    }
}

/// An endpoint written as `{port, key}` in a JSON file (Windows), or a Unix socket path.
pub struct Endpoint {
    pub stream: Stream,
    /// On Windows, the key every request line must carry.
    pub key: Option<String>,
}

/// Connect to `socket` (Unix) or to the `{port, key}` in `json_file` (Windows, or when no socket).
pub fn connect(socket: &Path, json_file: &Path) -> Result<Endpoint> {
    #[cfg(not(unix))]
    let _ = socket;
    #[cfg(unix)]
    if socket.exists() {
        let s = std::os::unix::net::UnixStream::connect(socket)
            .with_context(|| format!("connect {}", socket.display()))?;
        return Ok(Endpoint {
            stream: Stream::Unix(s),
            key: None,
        });
    }
    let text = std::fs::read_to_string(json_file)
        .with_context(|| format!("read {}", json_file.display()))?;
    let v: Value = serde_json::from_str(&text)?;
    let port = v.get("port").and_then(Value::as_u64).context("no port")? as u16;
    let key = v.get("key").and_then(Value::as_str).map(str::to_string);
    let s = std::net::TcpStream::connect(("127.0.0.1", port)).context("connect 127.0.0.1")?;
    Ok(Endpoint {
        stream: Stream::Tcp(s),
        key,
    })
}

/// A random hex key from the OS-seeded hasher (enough for a local, per-user secret).
pub fn random_key() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    (0..4)
        .map(|i| {
            let mut h = RandomState::new().build_hasher();
            h.write_u64(i ^ std::process::id() as u64);
            format!("{:016x}", h.finish())
        })
        .collect()
}

/// Hide the console of a child on Windows and detach it from ours.
pub fn detach(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
}

/// Hide the console window of a short-lived child on Windows.
pub fn quiet(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

/// `claude`, found on PATH (on Windows also `claude.cmd` through cmd), else where Claude Code is
/// usually installed: the service keeps the PATH it was started with, which an install run from ssh,
/// or made before Claude Code's, leaves without it. It is told of the proxy the service found.
pub fn claude() -> Command {
    let names: &[&str] = if cfg!(windows) {
        &["claude.exe", "claude.cmd"]
    } else {
        &["claude"]
    };
    let elsewhere = if names.iter().any(|n| which(n).is_some()) {
        None
    } else {
        claude_folders()
            .into_iter()
            .find_map(|d| find_in(&d, names))
    };
    let script = |p: &Path| p.extension().is_some_and(|e| e == "cmd");
    let by_cmd = cfg!(windows)
        && match &elsewhere {
            Some(p) => script(p),
            None => which("claude.exe").is_none() && which("claude.cmd").is_some(),
        };
    let mut c = if by_cmd {
        let mut c = Command::new("cmd");
        c.args(["/D", "/C", "claude"]);
        c
    } else {
        Command::new("claude")
    };
    quiet(&mut c);
    // Its folder also holds the `node` some installs of it need.
    if let Some(dir) = elsewhere.as_deref().and_then(Path::parent) {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let all = std::iter::once(dir.to_path_buf()).chain(std::env::split_paths(&path));
        if let Ok(all) = std::env::join_paths(all) {
            c.env("PATH", all);
        }
    }
    c.envs(crate::proxy::for_claude());
    c
}

/// Whether Claude Code is on this computer, as far as the service can tell.
pub fn has_claude() -> bool {
    let names = ["claude", "claude.exe", "claude.cmd"];
    names.iter().any(|n| which(n).is_some())
        || claude_folders()
            .iter()
            .any(|d| find_in(d, &names).is_some())
}

fn find_in(dir: &Path, names: &[&str]) -> Option<PathBuf> {
    names.iter().map(|n| dir.join(n)).find(|p| p.is_file())
}

/// `claude`, in a process that outlives this program: in a group of its own (launchd ends a
/// service's group, a terminal's Ctrl-C its own), and out of the service's systemd unit, whose
/// processes a restart ends all together. What it has begun it finishes.
pub fn claude_apart() -> Command {
    #[cfg(target_os = "linux")]
    if std::env::var_os("INVOCATION_ID").is_some() && scopes() {
        use std::os::unix::process::CommandExt;
        // systemd-run becomes the program it starts: what `claude` is given in its environment comes too.
        let plain = claude();
        let mut c = Command::new("systemd-run");
        c.args(SCOPE)
            .arg(plain.get_program())
            .args(plain.get_args());
        c.envs(plain.get_envs().filter_map(|(k, v)| Some((k, v?))));
        c.process_group(0);
        return c;
    }
    #[allow(unused_mut)]
    let mut c = claude();
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    c
}

/// At a logout systemd stops the scope too: with a signal that does nothing, so that it has the time
/// to finish.
#[cfg(target_os = "linux")]
const SCOPE: [&str; 9] = [
    "--user",
    "--scope",
    "--quiet",
    "--collect",
    "-p",
    "KillSignal=SIGCONT",
    "-p",
    "TimeoutStopSec=90",
    "--",
];

/// Whether the user's systemd gives a program a scope of its own here (looked at once).
#[cfg(target_os = "linux")]
fn scopes() -> bool {
    static YES: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *YES.get_or_init(|| {
        let Ok(mut child) = detach(Command::new("systemd-run").args(SCOPE).arg("true")).spawn()
        else {
            return false;
        };
        for _ in 0..50 {
            if let Ok(Some(st)) = child.try_wait() {
                return st.success();
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = child.kill();
        let _ = child.wait();
        false
    })
}

/// Ask a process to end by itself (Unix: SIGTERM). Windows has no such request for a program
/// without a window: it is ended, with the ones it started.
pub fn ask_to_end(pid: u32) {
    #[cfg(unix)]
    let mut c = {
        let mut c = Command::new("kill");
        c.args(["-TERM", &pid.to_string()]);
        c
    };
    #[cfg(windows)]
    let mut c = {
        let mut c = Command::new("taskkill");
        c.args(["/PID", &pid.to_string(), "/T", "/F"]);
        c
    };
    let _ = detach(&mut c).status();
}

/// Where Claude Code's installers put it, and the folders npm, nvm, Volta, Bun and Homebrew use.
fn claude_folders() -> Vec<PathBuf> {
    let home = crate::paths::home_dir();
    let mut out = vec![home.join(".local").join("bin")];
    #[cfg(windows)]
    {
        if let Some(d) = std::env::var_os("APPDATA") {
            out.push(PathBuf::from(d).join("npm"));
        }
        // The PATH a program started now would get.
        for key in [
            r"HKCU\Environment",
            r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
        ] {
            let said = quiet(Command::new("reg").args(["query", key, "/v", "Path"])).output();
            let said = said.map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
            out.extend(registry_path(&said.unwrap_or_default(), |k| {
                std::env::var(k).ok()
            }));
        }
    }
    #[cfg(not(windows))]
    {
        out.push(home.join(".claude/local"));
        out.push(home.join(".npm-global/bin"));
        // Of nvm's versions of Node.js, the one Claude Code was last installed with.
        let nvm = std::fs::read_dir(home.join(".nvm/versions/node"));
        out.extend(
            nvm.into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path().join("bin"))
                .max_by_key(|d| {
                    let m = std::fs::metadata(d.join("claude"));
                    m.and_then(|m| m.modified()).ok()
                }),
        );
        out.push(home.join(".volta/bin"));
        out.push(home.join(".bun/bin"));
        out.push("/opt/homebrew/bin".into());
        out.push("/usr/local/bin".into());
    }
    out
}

/// The folders in `reg query … /v Path`'s answer, `%NAME%` filled in.
#[cfg_attr(not(windows), allow(dead_code))]
fn registry_path(said: &str, env: impl Fn(&str) -> Option<String>) -> Vec<PathBuf> {
    let value = said.lines().find_map(|l| {
        let (_, v) = l.split_once("REG_EXPAND_SZ").or(l.split_once("REG_SZ"))?;
        Some(v.trim())
    });
    value
        .unwrap_or_default()
        .split(';')
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(|d| {
            let mut parts = d.split('%');
            let mut out = parts.next().unwrap_or_default().to_string();
            while let (Some(name), Some(rest)) = (parts.next(), parts.next()) {
                out.push_str(&env(name).unwrap_or_default());
                out.push_str(rest);
            }
            PathBuf::from(out)
        })
        .collect()
}

pub fn which(file: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(file))
        .find(|p| p.is_file())
}

/// Whether a process with this pid is alive.
pub fn pid_alive(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        Path::new(&format!("/proc/{pid}")).exists()
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(windows)]
    {
        let mut c = Command::new("tasklist");
        c.args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"]);
        quiet(&mut c);
        c.output()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains(&format!("\"{pid}\"")))
            .unwrap_or(false)
    }
}

/// Rename a file or a folder to a name nobody has: an error of the kind `AlreadyExists` when it is taken,
/// even by an empty folder. Some disks have no such rename: another error.
pub fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::ffi::OsStrExt;
        let text = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes());
        let (from, to) = (text(from)?, text(to)?);
        let (from, to) = (from.as_ptr(), to.as_ptr());
        // SAFETY: two strings that end with a zero, only read.
        #[cfg(target_os = "linux")]
        let r = unsafe {
            let (here, new) = (libc::AT_FDCWD, libc::RENAME_NOREPLACE);
            libc::syscall(libc::SYS_renameat2, here, from, here, to, new)
        };
        #[cfg(target_os = "macos")]
        let r = unsafe { libc::renamex_np(from, to, libc::RENAME_EXCL) };
        if r == 0 {
            return Ok(());
        }
        Err(std::io::Error::last_os_error())
    }
    #[cfg(windows)]
    {
        use windows::core::HSTRING;
        use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVE_FILE_FLAGS};
        let (from, to) = (HSTRING::from(from), HSTRING::from(to));
        // SAFETY: both strings live for the call. No flag: it never replaces anything.
        unsafe { MoveFileExW(&from, &to, MOVE_FILE_FLAGS(0)) }
            // The code Windows gave, within the one of its components.
            .map_err(|e| std::io::Error::from_raw_os_error(e.code().0 & 0xffff))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = (from, to);
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

/// The mini-app's executable next to ours (all binaries are installed together).
pub fn app_path() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let name = if cfg!(windows) {
        "bascule-app.exe"
    } else {
        "bascule-app"
    };
    let p = dir.join(name);
    p.is_file().then_some(p)
}

/// The `bascule` command: ourselves, or the one installed next to us (the service may run as
/// `bascule-app --service`).
pub fn cli_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let name = if cfg!(windows) {
        "bascule.exe"
    } else {
        "bascule"
    };
    if exe.file_name().is_some_and(|n| n == name) {
        return Some(exe);
    }
    let p = exe.parent()?.join(name);
    p.is_file().then_some(p)
}

/// Start the mini-app on its own (it outlives the service). Whether it was started.
pub fn launch_app() -> bool {
    #[cfg(target_os = "macos")]
    {
        // Our binaries live in `Claude Bascule.app/Contents/MacOS/`.
        let bundle = std::env::current_exe()
            .ok()
            .and_then(|p| p.ancestors().nth(3).map(Path::to_path_buf))
            .filter(|p| p.extension().is_some_and(|e| e == "app"));
        let mut c = Command::new("open");
        match bundle {
            Some(b) => c.arg(b),
            None => c.args(["-a", "Claude Bascule"]),
        };
        detach(&mut c).spawn().is_ok()
    }
    #[cfg(target_os = "linux")]
    {
        let Some(app) = app_path() else { return false };
        // Outside the service's cgroup, so restarting the service does not close the window.
        let started = detach(window_unit().arg(&app)).status();
        started.is_ok_and(|s| s.success()) || detach(&mut Command::new(app)).spawn().is_ok()
    }
    #[cfg(windows)]
    {
        app_path().is_some_and(|app| detach(&mut Command::new(app)).spawn().is_ok())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    false
}

/// `systemd-run` for a window in a unit of its own. systemd ends a unit with everything it started,
/// but for `KillMode=process`: a browser that a link of the window opened stays when the window goes.
#[cfg(target_os = "linux")]
fn window_unit() -> Command {
    let unit = format!(
        "claude-bascule-app-{}",
        std::process::id() as u64 * 1000 + (chrono::Utc::now().timestamp_millis() % 1000) as u64
    );
    let mut c = Command::new("systemd-run");
    c.args(["--user", "--collect", "--quiet", "--unit", &unit])
        .args(["-p", "KillMode=process"]);
    c
}

/// The bytes free on the disk of `dir`, when the system says.
pub fn free_room(dir: &Path) -> Option<u64> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let name: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
        let mut free = 0u64;
        let name = windows::core::PCWSTR(name.as_ptr());
        unsafe { GetDiskFreeSpaceExW(name, Some(&mut free), None, None) }.ok()?;
        Some(free)
    }
    #[cfg(not(windows))]
    {
        let out = Command::new("df").arg("-Pk").arg(dir).output().ok()?;
        free_kb(&String::from_utf8_lossy(&out.stdout)).map(|kb| kb * 1024)
    }
}

/// The free KB `df -Pk` says: the column before the one in percents.
#[cfg_attr(windows, allow(dead_code))]
fn free_kb(said: &str) -> Option<u64> {
    let line: Vec<&str> = said.lines().nth(1)?.split_whitespace().collect();
    let percents = line.iter().position(|w| {
        w.strip_suffix('%')
            .is_some_and(|n| n.parse::<u32>().is_ok())
    })?;
    line.get(percents.checked_sub(1)?)?.parse().ok()
}

/// Swap two folders of one disk in a single step: at any moment each name has a whole one. (macOS:
/// the app and the one that replaces it. Elsewhere, programs are replaced file by file.)
pub fn swap_folders(a: &Path, b: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes());
        let (a, b) = (c(a)?, c(b)?);
        if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) } != 0 {
            return Err(std::io::Error::last_os_error()).context("swap the folders");
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (a, b);
        bail!("not on this system")
    }
}

/// A desktop notification.
pub struct Notice {
    pub title: String,
    pub body: String,
    /// The text of its button (Linux).
    pub action: Option<String>,
    /// It waits for the user: it stays until they close it.
    pub for_you: bool,
}

/// Show a notification. Whether its button was clicked; an error when it was not shown.
pub fn notify(n: &Notice) -> Result<bool> {
    notify_with("notify-send", n)
}

/// `linux`: what shows it there.
#[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
fn notify_with(linux: &str, n: &Notice) -> Result<bool> {
    let run = |c: &mut Command| -> Result<String> {
        let out = c.stdin(Stdio::null()).output()?;
        if !out.status.success() {
            let said = String::from_utf8_lossy(&out.stderr);
            let said: String = said.trim().chars().take(300).collect();
            bail!("the desktop did not show the notification ({said})");
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    #[cfg(target_os = "linux")]
    {
        let base = || {
            let mut c = Command::new(linux);
            c.args(["-a", "Claude Bascule", "-i", "system-switch-user"]);
            // GNOME shows no low one: it only files it under the clock.
            c.args(["-u", if n.for_you { "critical" } else { "normal" }]);
            c
        };
        if let Some(label) = &n.action {
            let mut c = base();
            c.arg(format!("--action=open={label}")).arg("--wait");
            // An older notify-send has no buttons and shows nothing when asked for one: without, then.
            if let Ok(said) = run(c.arg(&n.title).arg(&n.body)) {
                return Ok(said == "open");
            }
        }
        run(base().arg(&n.title).arg(&n.body)).map(|_| false)
    }
    #[cfg(target_os = "macos")]
    {
        let script = "on run argv\ndisplay notification (item 2 of argv) with title (item 1 of argv)\nend run";
        let mut c = Command::new("osascript");
        run(c.arg("-e").arg(script).arg(&n.title).arg(&n.body)).map(|_| false)
    }
    #[cfg(windows)]
    {
        // A toast through PowerShell's registered app id; texts pass through the environment.
        let script = r#"$ErrorActionPreference = 'Stop'
[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null
$x = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02)
$t = $x.GetElementsByTagName('text'); $t.Item(0).AppendChild($x.CreateTextNode($env:CB_TITLE)) > $null; $t.Item(1).AppendChild($x.CreateTextNode($env:CB_BODY)) > $null
$id = '{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe'
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($id).Show([Windows.UI.Notifications.ToastNotification]::new($x))"#;
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("CB_TITLE", &n.title)
            .env("CB_BODY", &n.body)
            // PowerShell 7's, when the service was started from it: this one cannot load them.
            .env_remove("PSModulePath");
        quiet(&mut c);
        run(&mut c).map(|_| false)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = (n, run);
        bail!("no notifications on this system")
    }
}

/// Start the service that is not running, the way this system does at login. For the window, when
/// nothing brought it back.
pub fn start_service() -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        let unit = Command::new("systemctl")
            .args(["--user", "start", "claude-bascule.service"])
            .stdin(Stdio::null())
            .output();
        if unit.is_ok_and(|o| o.status.success()) {
            return Ok(());
        }
        // No systemd session here (WSL, a container): the program itself, on its own.
        let cli = cli_path().context("the bascule command is not next to this program")?;
        detach(Command::new(cli).arg("daemon")).spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let id = "io.github.moukrea.claudebascule";
        let uid = Command::new("id").arg("-u").output()?;
        let gui = format!("gui/{}", String::from_utf8_lossy(&uid.stdout).trim());
        let launchctl = |args: &[&str]| {
            let r = Command::new("launchctl")
                .args(args)
                .stderr(Stdio::null())
                .status();
            r.is_ok_and(|s| s.success())
        };
        let plist = crate::paths::home_dir().join(format!("Library/LaunchAgents/{id}.plist"));
        if launchctl(&["kickstart", &format!("{gui}/{id}")])
            || launchctl(&["bootstrap", &gui, &plist.to_string_lossy()])
        {
            return Ok(());
        }
        bail!("launchd did not start the service")
    }
    #[cfg(windows)]
    {
        let app = app_path().context("Claude Bascule's program was not found")?;
        detach(Command::new(app).arg("--service")).spawn()?;
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    bail!("not on this system")
}

/// Open a URL in the default browser.
pub fn open_url(url: &str) -> Result<()> {
    if !url.starts_with("https://") {
        bail!("only https links");
    }
    #[cfg(target_os = "linux")]
    let mut c = Command::new("xdg-open");
    #[cfg(target_os = "macos")]
    let mut c = Command::new("open");
    #[cfg(windows)]
    let mut c = {
        let mut c = Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    };
    detach(c.arg(url))
        .spawn()
        .map(|_| ())
        .context("open the browser")
}

// ---- macOS keychain (where Claude Code keeps its credentials on a Mac) ----

/// Claude Code's keychain service for a config dir: `Claude Code-credentials`, plus
/// `-<first 8 hex of sha256(dir)>` when `CLAUDE_CONFIG_DIR` is set (read in its bundle).
pub fn keychain_service(config_dir: Option<&Path>) -> String {
    use sha2::{Digest, Sha256};
    match config_dir {
        None => "Claude Code-credentials".into(),
        Some(d) => {
            let h = Sha256::digest(d.to_string_lossy().as_bytes());
            let hex: String = h.iter().take(4).map(|b| format!("{b:02x}")).collect();
            format!("Claude Code-credentials-{hex}")
        }
    }
}

pub fn keychain_account() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "claude".into())
}

/// The keychain item's text, None when there is none.
pub fn keychain_read(service: &str, account: &str) -> Result<Option<String>> {
    let out = Command::new("security")
        .args(["find-generic-password", "-a", account, "-s", service, "-w"])
        .output()
        .context("run security")?;
    if out.status.code() == Some(44) {
        return Ok(None);
    }
    if !out.status.success() {
        bail!("security find-generic-password failed ({})", out.status);
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(Some(from_hex(text.trim_end_matches('\n'))))
}

/// An item that holds a character outside plain ASCII is printed in hexadecimal by `security`.
fn from_hex(text: &str) -> String {
    let bytes: Option<Vec<u8>> = (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect();
    match bytes.map(String::from_utf8) {
        Some(Ok(t)) if t.starts_with('{') => t,
        _ => text.to_string(),
    }
}

pub fn keychain_write(service: &str, account: &str, text: &str) -> Result<()> {
    let hex: String = text.as_bytes().iter().map(|b| format!("{b:02x}")).collect();
    let st = Command::new("security")
        .args([
            "add-generic-password",
            "-U",
            "-a",
            account,
            "-s",
            service,
            "-X",
            &hex,
        ])
        .status()
        .context("run security")?;
    if !st.success() {
        bail!("security add-generic-password failed ({st})");
    }
    Ok(())
}

pub fn keychain_delete(service: &str, account: &str) {
    let _ = Command::new("security")
        .args(["delete-generic-password", "-a", account, "-s", service])
        .output();
}

/// A JSON line with the endpoint's key added (Windows).
pub fn keyed(mut v: Value, key: &Option<String>) -> Value {
    if let Some(k) = key {
        v["key"] = json!(k);
    }
    v
}

/// Where the installer puts the browser extension (Claude Bascule Connector), to load unpacked.
pub fn extension_dir() -> Option<PathBuf> {
    let home = crate::paths::home_dir();
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let dir = if cfg!(windows) {
        env("LOCALAPPDATA")
            .unwrap_or_else(|| home.join("AppData").join("Local"))
            .join("Programs")
            .join("ClaudeBascule")
            .join("chrome-extension")
    } else if cfg!(target_os = "macos") {
        home.join("Library")
            .join("Application Support")
            .join("ClaudeBascule")
            .join("chrome-extension")
    } else {
        env("XDG_DATA_HOME")
            .unwrap_or_else(|| home.join(".local").join("share"))
            .join("claude-bascule")
            .join("chrome-extension")
    };
    dir.join("manifest.json").is_file().then_some(dir)
}

/// Open a folder in the file manager.
pub fn open_folder(path: &Path) -> Result<()> {
    #[cfg(target_os = "linux")]
    let mut c = Command::new("xdg-open");
    #[cfg(target_os = "macos")]
    let mut c = Command::new("open");
    #[cfg(windows)]
    let mut c = Command::new("explorer");
    detach(c.arg(path))
        .spawn()
        .map(|_| ())
        .context("open the folder")
}

/// This computer and user, as a short hash (the system's machine id and the home folder): account
/// backups put Claude Code sign-ins back only where they were made. Empty when unknown.
pub fn machine_key(home: &Path) -> String {
    let id = machine_id().unwrap_or_default();
    if id.trim().is_empty() {
        return String::new();
    }
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(format!("{}\n{}", id.trim(), home.display()).as_bytes());
    h.iter().take(12).map(|b| format!("{b:02x}")).collect()
}

fn machine_id() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        ["/etc/machine-id", "/var/lib/dbus/machine-id"]
            .iter()
            .find_map(|f| std::fs::read_to_string(f).ok())
    }
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("ioreg")
            .args(["-rd1", "-c", "IOPlatformExpertDevice"])
            .output()
            .ok()?;
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .find(|l| l.contains("IOPlatformUUID"))
            .and_then(|l| l.split('"').nth(3))
            .map(str::to_string)
    }
    #[cfg(windows)]
    {
        let out = quiet(Command::new("reg").args([
            "query",
            r"HKLM\SOFTWARE\Microsoft\Cryptography",
            "/v",
            "MachineGuid",
        ]))
        .output()
        .ok()?;
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .find(|l| l.contains("MachineGuid"))
            .and_then(|l| l.split_whitespace().last())
            .map(str::to_string)
    }
}

/// The user's downloads folder (where account backups go), else the home folder.
pub fn downloads_dir(home: &Path) -> PathBuf {
    // Linux: the localized folder from xdg-user-dirs (`XDG_DOWNLOAD_DIR="$HOME/Téléchargements"`).
    #[cfg(target_os = "linux")]
    {
        let conf = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        if let Some(dir) = std::fs::read_to_string(conf.join("user-dirs.dirs"))
            .ok()
            .and_then(|t| xdg_download_dir(&t, home))
        {
            if dir.is_dir() {
                return dir;
            }
        }
    }
    let d = home.join("Downloads");
    if d.is_dir() {
        d
    } else {
        home.to_path_buf()
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn xdg_download_dir(text: &str, home: &Path) -> Option<PathBuf> {
    let line = text
        .lines()
        .find(|l| l.trim_start().starts_with("XDG_DOWNLOAD_DIR="))?;
    let v = line.split_once('=')?.1.trim().trim_matches('"');
    let v = v.strip_prefix("$HOME").map_or_else(
        || PathBuf::from(v),
        |rest| home.join(rest.trim_start_matches('/')),
    );
    (v != home).then_some(v)
}

/// A Chromium-based browser found on this machine.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Browser {
    /// `chrome`, `chromium`, `brave`, `edge`, `vivaldi`; with `-flatpak` for a Flatpak install.
    pub id: String,
    pub name: String,
    #[serde(skip)]
    pub exe: PathBuf,
    /// Its extensions page (`chrome://extensions`, `edge://extensions`...).
    pub page: String,
    /// The Connector's folder this browser loads (a Flatpak browser has its own copy).
    pub extension_dir: Option<PathBuf>,
    /// Its extensions can reach the service. A Snap's cannot: its sandbox starts no program outside.
    pub works: bool,
}

/// Whether this program is a Snap's: its launcher, a link to it, or Ubuntu's script that runs it.
#[cfg(target_os = "linux")]
fn is_snap(exe: &Path) -> bool {
    let real = std::fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
    let script = || {
        let mut start = [0u8; 4096];
        let n = std::fs::File::open(&real)
            .and_then(|mut f| f.read(&mut start))
            .unwrap_or(0);
        start.starts_with(b"#!") && String::from_utf8_lossy(&start[..n]).contains("/snap/bin/")
    };
    exe.starts_with("/snap") || real.starts_with("/snap") || real.ends_with("bin/snap") || script()
}

impl Browser {
    /// `chrome` for both `chrome` and `chrome-flatpak`.
    pub fn family(&self) -> &str {
        self.id.trim_end_matches("-flatpak")
    }
}

/// Chrome, Chromium, Brave, Edge and Vivaldi, when installed (Chrome first; on Linux, Flatpak
/// installs too).
pub fn browsers() -> Vec<Browser> {
    let mut out = Vec::new();
    let ext = extension_dir();
    let mut add = |id: &str, name: &str, page: &str, exe: Option<PathBuf>| {
        if let Some(exe) = exe {
            out.push(Browser {
                id: id.into(),
                name: name.into(),
                exe,
                page: page.into(),
                extension_dir: ext.clone(),
                works: true,
            });
        }
    };
    #[cfg(target_os = "linux")]
    {
        let find = |names: &[&str]| names.iter().find_map(|n| which(n));
        add(
            "chrome",
            "Google Chrome",
            "chrome://extensions/",
            find(&["google-chrome", "google-chrome-stable"]),
        );
        add(
            "chromium",
            "Chromium",
            "chrome://extensions/",
            find(&["chromium", "chromium-browser"]),
        );
        add(
            "brave",
            "Brave",
            "brave://extensions/",
            find(&["brave-browser", "brave"]),
        );
        add(
            "edge",
            "Microsoft Edge",
            "edge://extensions/",
            find(&["microsoft-edge", "microsoft-edge-stable"]),
        );
        add(
            "vivaldi",
            "Vivaldi",
            "vivaldi://extensions/",
            find(&["vivaldi", "vivaldi-stable"]),
        );
        let home = crate::paths::home_dir();
        for app in crate::flatpak::APPS {
            if let Some(exe) = crate::flatpak::launcher(&home, app) {
                let page = match app.family {
                    "brave" => "brave://extensions/",
                    "edge" => "edge://extensions/",
                    "vivaldi" => "vivaldi://extensions/",
                    _ => "chrome://extensions/",
                };
                let dir = crate::flatpak::extension_dir(&home, app);
                out.push(Browser {
                    id: format!("{}-flatpak", app.family),
                    name: format!("{} (Flatpak)", app.name),
                    exe,
                    page: page.into(),
                    extension_dir: dir.join("manifest.json").is_file().then_some(dir),
                    works: true,
                });
            }
        }
        for b in &mut out {
            b.works = !is_snap(&b.exe);
        }
        // Chrome first, whichever way it is installed.
        out.sort_by_key(|b| b.family() != "chrome");
    }
    #[cfg(target_os = "macos")]
    {
        let home = crate::paths::home_dir();
        let find = |app: &str, bin: &str| {
            [PathBuf::from("/Applications"), home.join("Applications")]
                .into_iter()
                .map(|d| {
                    d.join(format!("{app}.app"))
                        .join("Contents")
                        .join("MacOS")
                        .join(bin)
                })
                .find(|p| p.is_file())
        };
        add(
            "chrome",
            "Google Chrome",
            "chrome://extensions/",
            find("Google Chrome", "Google Chrome"),
        );
        add(
            "chromium",
            "Chromium",
            "chrome://extensions/",
            find("Chromium", "Chromium"),
        );
        add(
            "brave",
            "Brave",
            "brave://extensions/",
            find("Brave Browser", "Brave Browser"),
        );
        add(
            "edge",
            "Microsoft Edge",
            "edge://extensions/",
            find("Microsoft Edge", "Microsoft Edge"),
        );
        add(
            "vivaldi",
            "Vivaldi",
            "vivaldi://extensions/",
            find("Vivaldi", "Vivaldi"),
        );
    }
    #[cfg(windows)]
    {
        let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
        let roots: Vec<PathBuf> = ["LOCALAPPDATA", "ProgramFiles", "ProgramFiles(x86)"]
            .iter()
            .filter_map(|k| env(k))
            .collect();
        let find = |rel: &[&str]| {
            roots.iter().find_map(|r| {
                let p = rel.iter().fold(r.clone(), |p, s| p.join(s));
                p.is_file().then_some(p)
            })
        };
        add(
            "chrome",
            "Google Chrome",
            "chrome://extensions/",
            find(&["Google", "Chrome", "Application", "chrome.exe"]),
        );
        add(
            "brave",
            "Brave",
            "brave://extensions/",
            find(&["BraveSoftware", "Brave-Browser", "Application", "brave.exe"]),
        );
        add(
            "edge",
            "Microsoft Edge",
            "edge://extensions/",
            find(&["Microsoft", "Edge", "Application", "msedge.exe"]),
        );
        add(
            "vivaldi",
            "Vivaldi",
            "vivaldi://extensions/",
            find(&["Vivaldi", "Application", "vivaldi.exe"]),
        );
        add(
            "chromium",
            "Chromium",
            "chrome://extensions/",
            find(&["Chromium", "Application", "chrome.exe"]),
        );
    }
    out
}

/// Open a browser with its extensions page (the browser starts, or opens a tab if it runs).
/// Chrome ignores chrome://extensions on its command line and shows a new tab instead: the app
/// copies the address for that tab.
pub fn open_extensions_page(id: &str) -> Result<()> {
    let b = browsers()
        .into_iter()
        .find(|b| b.id == id)
        .context("browser not found")?;
    let page = b.page.clone();
    open_in_browser(id, &page)
}

/// The browser chosen in the settings (by id, else of the same family), else the first one found.
pub fn chosen_browser(paths: &crate::paths::Paths) -> Option<Browser> {
    let id = crate::config::Settings::load(&paths.settings_file())
        .map(|s| s.browser)
        .unwrap_or_default();
    let all = browsers();
    let family = id.trim_end_matches("-flatpak").to_string();
    all.iter()
        .find(|b| b.id == id)
        .or_else(|| all.iter().find(|b| !id.is_empty() && b.family() == family))
        .or(all.iter().find(|b| b.works))
        .or(all.first())
        .cloned()
}

/// Open a page (also chrome:// pages) in a given browser (by id, else of the same family), or the
/// first one found.
pub fn open_in_browser(id: &str, url: &str) -> Result<()> {
    let all = browsers();
    let family = id.trim_end_matches("-flatpak");
    let b = all
        .iter()
        .find(|b| b.id == id)
        .or_else(|| all.iter().find(|b| b.family() == family))
        .or(all.first())
        .context("no Chromium-based browser found")?;
    let url = if b.family() == "edge" {
        url.replacen("chrome://", "edge://", 1)
    } else if b.family() == "brave" {
        url.replacen("chrome://", "brave://", 1)
    } else {
        url.to_string()
    };
    let mut c = Command::new(&b.exe);
    detach(c.arg(url))
        .spawn()
        .map(|_| ())
        .context("start the browser")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn a_notice_shows_without_its_button_where_the_desktop_has_none() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("bascule-notice-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        // Stands in for notify-send: keeps what it was given, then runs `then`.
        let stub = |name: &str, then: &str| {
            let (file, said) = (d.join(name), d.join(format!("{name}.said")));
            let text = format!("#!/bin/sh\necho \"$*\" >>'{}'\n{then}\n", said.display());
            std::fs::write(&file, text).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            let said = move || std::fs::read_to_string(&said).unwrap_or_default();
            (file.display().to_string(), said)
        };
        let mut n = Notice {
            title: "Title".into(),
            body: "Body".into(),
            action: Some("Open".into()),
            for_you: false,
        };
        let (new, news) = stub("new", "echo open");
        assert!(notify_with(&new, &n).unwrap(), "clicked");
        // Never `low`: GNOME files such a one without showing it.
        assert!(news().contains("-u normal"), "{}", news());
        n.for_you = true;
        let (old, said) = stub("old", r#"case "$*" in *--action*) exit 1;; esac"#);
        assert!(!notify_with(&old, &n).unwrap());
        let said = said();
        let shown = said.lines().last().unwrap();
        assert!(
            shown.contains("-u critical") && shown.ends_with("Title Body"),
            "{said}"
        );
        let (none, _) = stub("none", "echo 'no notification service' >&2; exit 1");
        let why = notify_with(&none, &n).unwrap_err().to_string();
        assert!(why.contains("no notification service"), "{why}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_snap_is_known_by_its_launcher_or_by_the_script_that_runs_it() {
        let d = std::env::temp_dir().join(format!("bascule-snap-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let file = |name: &str, text: &str| {
            std::fs::write(d.join(name), text).unwrap();
            d.join(name)
        };
        assert!(is_snap(Path::new("/snap/bin/chromium")));
        let ubuntu = "#!/bin/sh\nif ! [ -x /snap/bin/chromium ]; then exit 10; fi\nexec /snap/bin/chromium \"$@\"\n";
        assert!(is_snap(&file("chromium-browser", ubuntu)));
        assert!(!is_snap(&file(
            "google-chrome",
            "#!/bin/bash\nexec /opt/google/chrome/chrome \"$@\"\n"
        )));
        assert!(!is_snap(&file("brave", "\u{7f}ELF … /snap/bin/")));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_room_a_disk_has() {
        let linux = "Filesystem     1024-blocks      Used Available Capacity Mounted on\n\
                     /dev/nvme0n1p3   498426880 301234567 195432100      61% /home\n";
        assert_eq!(free_kb(linux), Some(195_432_100));
        let mac = "Filesystem   1024-blocks      Used Available Capacity  Mounted on\n\
                   map auto_home 0 0 0   100%    /System/Volumes/Data/home\n";
        assert_eq!(free_kb(mac), Some(0));
        assert_eq!(free_kb("Filesystem\n"), None);
        assert_eq!(free_kb(""), None);
        assert!(free_room(&std::env::temp_dir()).is_some_and(|b| b > 0));
    }

    #[test]
    fn the_path_a_new_program_gets_on_windows() {
        let said = "\r\nHKEY_CURRENT_USER\\Environment\r\n    Path    REG_EXPAND_SZ    %USERPROFILE%\\.local\\bin;C:\\a b\\bin;;%NONE%x\r\n\r\n";
        let env = |k: &str| (k == "USERPROFILE").then(|| r"C:\Users\u".to_string());
        assert_eq!(
            registry_path(said, env),
            [r"C:\Users\u\.local\bin", r"C:\a b\bin", "x"].map(PathBuf::from)
        );
        assert!(registry_path("", env).is_empty());
    }

    #[test]
    fn xdg_downloads() {
        let home = Path::new("/home/u");
        let t = "# comment\nXDG_DESKTOP_DIR=\"$HOME/Bureau\"\nXDG_DOWNLOAD_DIR=\"$HOME/Téléchargements\"\n";
        assert_eq!(
            xdg_download_dir(t, home),
            Some(PathBuf::from("/home/u/Téléchargements"))
        );
        assert_eq!(xdg_download_dir("XDG_DOWNLOAD_DIR=\"$HOME/\"", home), None);
        assert_eq!(
            xdg_download_dir("XDG_DOWNLOAD_DIR=\"/data/dl\"", home),
            Some(PathBuf::from("/data/dl"))
        );
    }

    #[test]
    fn an_item_printed_in_hexadecimal_is_read_as_the_text_it_is() {
        assert_eq!(from_hex("7b22c3a9223a317d"), "{\"é\":1}");
        for text in ["{}", "{\"a\":1}", "", "abc", "7b2", "+1", "deadbeef"] {
            assert_eq!(from_hex(text), text);
        }
    }
}
