//! Everything that differs between Linux, macOS and Windows: local IPC, notifications, starting
//! the mini-app, finding `claude` and `bascule`, detached processes, the person's language (the macOS
//! keychain is in `keychain.rs`).

pub use crate::keychain::{
    keychain_account, keychain_delete, keychain_read, keychain_service, keychain_stamp,
    keychain_write,
};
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

/// `claude`, found on PATH (on Windows also npm's `claude.cmd`), else where Claude Code is usually
/// installed: the service keeps the PATH it was started with, which an install run from ssh, or made
/// before Claude Code's, leaves without it. It is told of the proxy the service found.
pub fn claude() -> Command {
    let names: &[&str] = if cfg!(windows) {
        &["claude.exe", "claude.cmd"]
    } else {
        &["claude"]
    };
    let there = names.iter().find_map(|n| which(n));
    let elsewhere = match there {
        Some(_) => None,
        None => claude_folders()
            .into_iter()
            .find_map(|d| find_in(&d, names)),
    };
    let script = there.as_ref().or(elsewhere.as_ref());
    let script = script.filter(|p| p.extension().is_some_and(|e| e == "cmd"));
    let mut c = script.map_or_else(|| Command::new("claude"), |s| npm_command(s));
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

/// A command npm installed as a script (`claude.cmd`): the program the script starts, started
/// directly. Started through `cmd`, giving up on it would end `cmd` alone, with Claude Code going on
/// behind. A script that starts something else is run by its full path: each argument is then
/// escaped for it (never `cmd /C claude …`, where an address with `&` in it runs a command).
fn npm_command(script: &Path) -> Command {
    let program = std::fs::read_to_string(script)
        .ok()
        .and_then(|text| npm_program(&text, script.parent()?))
        .filter(|p| p.is_file());
    Command::new(program.as_deref().unwrap_or(script))
}

/// The program the script of an npm command starts, `dir` being the script's folder: its last line is
/// `"%dp0%\node_modules\…\claude.exe"   %*`. None when it starts it through another one (`node`).
fn npm_program(script: &str, dir: &Path) -> Option<PathBuf> {
    let line = script.lines().rev().find(|l| l.contains("%*"))?;
    let named = line.split('"').nth(1)?;
    let inside = named
        .strip_prefix("%dp0%")
        .or_else(|| named.strip_prefix("%~dp0"))?;
    inside.ends_with(".exe").then(|| {
        inside
            .split('\\')
            .filter(|part| !part.is_empty())
            .fold(dir.to_path_buf(), |path, part| path.join(part))
    })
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

/// End a program this one started, and on Windows those it started in turn: behind a script (`claude.cmd`),
/// the program itself would go on.
pub fn end(child: &mut std::process::Child) {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    #[cfg(windows)]
    ask_to_end(child.id());
    let _ = child.kill();
    let _ = child.wait();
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

/// Start the mini-app on its own (it outlives the service).
pub fn launch_app() {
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
        let _ = detach(&mut c).spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let Some(app) = app_path() else { return };
        // Outside the service's cgroup, so restarting the service does not close the window.
        let unit = format!(
            "claude-bascule-app-{}",
            std::process::id() as u64 * 1000
                + (chrono::Utc::now().timestamp_millis() % 1000) as u64
        );
        let ok = detach(
            Command::new("systemd-run")
                .args(["--user", "--collect", "--quiet", "--unit", &unit])
                .arg(&app),
        )
        .spawn()
        .is_ok();
        if !ok {
            let _ = detach(&mut Command::new(app)).spawn();
        }
    }
    #[cfg(windows)]
    {
        if let Some(app) = app_path() {
            let _ = detach(&mut Command::new(app)).spawn();
        }
    }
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

/// A desktop notification. On Linux, with an action button: returns true when it was clicked.
pub fn notify(title: &str, body: &str, action: Option<&str>) -> bool {
    #[cfg(target_os = "linux")]
    {
        let mut cmd = Command::new("notify-send");
        cmd.args(["-a", "Claude Bascule", "-i", "system-switch-user"]);
        if let Some(label) = action {
            cmd.arg(format!("--action=open={label}")).arg("--wait");
        }
        cmd.arg(title).arg(body);
        return cmd
            .output()
            .map(|o| action.is_some() && String::from_utf8_lossy(&o.stdout).trim() == "open")
            .unwrap_or(false);
    }
    #[cfg(target_os = "macos")]
    {
        let _ = action;
        let script = "on run argv\ndisplay notification (item 2 of argv) with title (item 1 of argv)\nend run";
        let _ = Command::new("osascript")
            .arg("-e")
            .arg(script)
            .arg(title)
            .arg(body)
            .output();
        return false;
    }
    #[cfg(windows)]
    {
        let _ = action;
        // A toast through PowerShell's registered app id; texts pass through the environment.
        let script = r#"[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null
$x = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02)
$t = $x.GetElementsByTagName('text'); $t.Item(0).AppendChild($x.CreateTextNode($env:CB_TITLE)) > $null; $t.Item(1).AppendChild($x.CreateTextNode($env:CB_BODY)) > $null
$id = '{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe'
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($id).Show([Windows.UI.Notifications.ToastNotification]::new($x))"#;
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("CB_TITLE", title)
            .env("CB_BODY", body)
            // PowerShell 7's, when the service was started from it: this one cannot load them.
            .env_remove("PSModulePath");
        quiet(&mut c);
        let _ = c.output();
        return false;
    }
    #[allow(unreachable_code)]
    false
}

/// The languages the person chose for this computer (`fr-FR`), the preferred one first, as the system
/// itself knows them: Windows and launchd give a program none of the variables Linux does. They are
/// those a window's own `navigator.language` comes from. Empty on Linux.
pub fn languages() -> Vec<String> {
    #[cfg(target_os = "macos")]
    {
        use core_foundation::array::{CFArray, CFArrayRef};
        use core_foundation::base::TCFType;
        use core_foundation::string::CFString;
        #[link(name = "CoreFoundation", kind = "framework")]
        extern "C" {
            fn CFLocaleCopyPreferredLanguages() -> CFArrayRef;
        }
        let all = unsafe { CFLocaleCopyPreferredLanguages() };
        if all.is_null() {
            return vec![];
        }
        let all: CFArray<CFString> = unsafe { CFArray::wrap_under_create_rule(all) };
        all.iter().map(|l| l.to_string()).collect()
    }
    #[cfg(windows)]
    {
        use windows::core::PWSTR;
        use windows::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
        // A first call gives the length, a second the names, each ended by a zero.
        let (mut count, mut len) = (0u32, 0u32);
        let mut buf = vec![];
        for _ in 0..2 {
            buf.resize(len as usize, 0u16);
            let to = (len > 0).then_some(PWSTR(buf.as_mut_ptr()));
            let r =
                unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, to, &mut len) };
            if r.is_err() {
                return vec![];
            }
        }
        String::from_utf16_lossy(&buf)
            .split('\0')
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    vec![]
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
                });
            }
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

    #[test]
    fn the_program_behind_an_npm_script() {
        let dir = Path::new("npm");
        // As npm 11 writes it for Claude Code 2.1.352, whose package holds a program.
        let exe = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\"%dp0%\\node_modules\\@anthropic-ai\\claude-code\\bin\\claude.exe\"   %*\r\n";
        let inside = [
            "node_modules",
            "@anthropic-ai",
            "claude-code",
            "bin",
            "claude.exe",
        ];
        let want = inside.iter().fold(dir.to_path_buf(), |p, d| p.join(d));
        assert_eq!(npm_program(exe, dir), Some(want.clone()));
        assert_eq!(
            npm_program(&exe.replace("\"%dp0%\\", "\"%~dp0\\"), dir),
            Some(want)
        );
        // Older packages held a script for Node.js.
        let js = "endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\@anthropic-ai\\claude-code\\cli.js\" %*\r\n";
        assert_eq!(npm_program(js, dir), None);
        assert_eq!(npm_program("@echo off\r\nrem nothing\r\n", dir), None);
    }

    /// npm's folder, in a user's folder with an accent, with this `claude.cmd`.
    #[cfg(windows)]
    fn npm(tag: &str, script: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "bascule-npm-{tag}-Ren\u{e9}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("inside")).unwrap();
        std::fs::write(d.join("claude.cmd"), script).unwrap();
        d
    }

    #[cfg(windows)]
    #[test]
    fn an_address_given_to_claude_cmd_is_no_command() {
        // A script whose program is not found: it runs itself.
        let d = npm("args", "@echo off\r\necho %*>\"%~dp0got.txt\"\r\n");
        let address = "a&echo x>pwned.txt&b^c%PATH%@x.io";
        let st = npm_command(&d.join("claude.cmd"))
            .args(["auth", "login", "--email", address])
            .current_dir(&d)
            .status()
            .unwrap();
        assert!(st.success());
        assert!(!d.join("pwned.txt").exists());
        let got = std::fs::read_to_string(d.join("got.txt")).unwrap();
        assert!(got.contains(address), "{got}");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn giving_up_on_claude_cmd_leaves_nothing_behind() {
        let ping = Path::new(&std::env::var("SystemRoot").unwrap())
            .join("System32")
            .join("ping.exe");
        // The program npm's script names is started without the script.
        let d = npm("end", "@\"%~dp0\\inside\\claude.exe\"   %*\r\n");
        std::fs::copy(&ping, d.join("inside").join("claude.exe")).unwrap();
        let c = npm_command(&d.join("claude.cmd"));
        assert_eq!(
            Path::new(c.get_program()),
            d.join("inside").join("claude.exe")
        );
        // Behind a script whose program cannot be told, that program ends with it.
        let script = "@set P=%~dp0inside\\claude.exe\r\n@\"%P%\" %*\r\n";
        std::fs::write(d.join("claude.cmd"), script).unwrap();
        let mut child = npm_command(&d.join("claude.cmd"))
            .args(["-n", "60", "127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let theirs = || {
            let mut c = Command::new("powershell");
            c.args([
                "-NoProfile",
                "-Command",
                "(Get-Process claude -ErrorAction SilentlyContinue).Path",
            ]);
            let out = String::from_utf8_lossy(&c.output().unwrap().stdout).into_owned();
            out.contains("bascule-npm-end-")
        };
        assert!((0..40).any(|_| theirs()), "its program started");
        end(&mut child);
        assert!((0..10).any(|_| !theirs()), "its program ended with it");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn the_system_names_the_persons_languages() {
        let all = languages();
        if cfg!(any(windows, target_os = "macos")) {
            assert!(!all.is_empty());
        }
        for l in &all {
            let code = l.split('-').next().unwrap();
            assert!(
                (2..=3).contains(&code.len()) && code.chars().all(|c| c.is_ascii_lowercase()),
                "{all:?}"
            );
        }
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
}
