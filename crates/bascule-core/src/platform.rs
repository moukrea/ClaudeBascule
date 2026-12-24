//! Everything that differs between Linux, macOS and Windows: local IPC, notifications, starting
//! the mini-app, finding `claude` and `bascule`, detached processes, the person's language (the macOS
//! keychain is in `keychain.rs`).

pub use crate::keychain::{
    keychain_account, keychain_delete, keychain_locked, keychain_read, keychain_service,
    keychain_stamp, keychain_write, KeychainLocked,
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
    /// Whether the other side closed the connection. For a side that waits for its answer and sends
    /// nothing meanwhile: something read here would be lost.
    pub fn gone(&self) -> bool {
        let look = |r: std::io::Result<usize>| match r {
            Ok(n) => n == 0,
            Err(e) => !matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock
                    | std::io::ErrorKind::TimedOut
                    | std::io::ErrorKind::Interrupted
            ),
        };
        let mut byte = [0u8; 1];
        match self {
            #[cfg(unix)]
            Stream::Unix(s) => {
                let _ = s.set_nonblocking(true);
                let gone = look((&*s).read(&mut byte));
                let _ = s.set_nonblocking(false);
                gone
            }
            Stream::Tcp(s) => {
                let _ = s.set_nonblocking(true);
                let gone = look(s.peek(&mut byte));
                let _ = s.set_nonblocking(false);
                gone
            }
        }
    }

    /// The process that started the one at the other end (Linux): the browser, for its native messaging
    /// host.
    pub fn parent_of_peer(&self) -> Option<u32> {
        #[cfg(target_os = "linux")]
        if let Stream::Unix(s) = self {
            use std::os::fd::AsRawFd;
            let mut c = libc::ucred {
                pid: 0,
                uid: 0,
                gid: 0,
            };
            let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
            // SAFETY: a socket that is open, and room for what is asked, of the size given.
            let r = unsafe {
                libc::getsockopt(
                    s.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_PEERCRED,
                    (&raw mut c).cast(),
                    &mut len,
                )
            };
            return parent(c.pid as u32).filter(|_| r == 0);
        }
        None
    }

    pub fn set_read_timeout(&self, d: Option<Duration>) -> std::io::Result<()> {
        or_closed(match self {
            #[cfg(unix)]
            Stream::Unix(s) => s.set_read_timeout(d),
            Stream::Tcp(s) => s.set_read_timeout(d),
        })
    }
    pub fn set_write_timeout(&self, d: Option<Duration>) -> std::io::Result<()> {
        or_closed(match self {
            #[cfg(unix)]
            Stream::Unix(s) => s.set_write_timeout(d),
            Stream::Tcp(s) => s.set_write_timeout(d),
        })
    }
}

/// macOS refuses an option (EINVAL) on a connection the other end has closed. What that end sent
/// before is still there to be read, then its end: there is no wait left to bound.
fn or_closed(set: std::io::Result<()>) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    if matches!(&set, Err(e) if e.raw_os_error() == Some(libc::EINVAL)) {
        return Ok(());
    }
    set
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
    // Windows takes two seconds to say that nobody listens: a service that does answers at once.
    let at = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let s = std::net::TcpStream::connect_timeout(&at, Duration::from_secs(1))
        .context("connect 127.0.0.1")?;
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

/// The process that started `pid`.
#[cfg(target_os = "linux")]
pub(crate) fn parent(pid: u32) -> Option<u32> {
    // `<pid> (<name>) <state> <parent>`: the name can hold anything.
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(')')?.1.split(' ').nth(2)?.parse().ok()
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

/// Whether a variable is of one session of Claude Code, or of whoever runs this program: which
/// session, which sign-in, which folders. The service is of none.
fn of_a_session(variable: &std::ffi::OsStr) -> bool {
    let name = variable.to_string_lossy().to_ascii_uppercase();
    // The computer's: where Git Bash is on Windows (Claude Code needs it wherever it runs), and where
    // Claude Code keeps every sign-in there (`credman.rs`). And the tests' server.
    let not = [
        "CLAUDE_CODE_GIT_BASH_PATH",
        "CLAUDE_CODE_FORCE_WINDOWS_CREDMAN",
        "BASCULE_TEST_",
    ];
    ["CLAUDE", "ANTHROPIC_", "BASCULE_", "AI_AGENT"]
        .iter()
        .any(|p| name.starts_with(p))
        && !not.iter().any(|p| name.starts_with(p))
}

/// Start a program that goes on after this one ends, and after the terminal or the session it runs in.
///
/// It holds nothing of theirs. A child keeps what its parent was given: whoever reads this program's
/// output, or waits for a lock it was handed, would wait for as long as that other one lives; a
/// service started from a session would keep its folder, and run every `claude` with its variables.
///
/// On Unix it is nobody's child either: when a session ends, Claude Code ends what its programs
/// started, from parent to child. (Windows has no such way: `revive` goes through a program that
/// ends at once.)
pub fn start_apart(cmd: &mut Command) -> std::io::Result<std::process::Child> {
    for (k, _) in std::env::vars_os().filter(|(k, _)| of_a_session(k)) {
        cmd.env_remove(k);
    }
    detach(cmd);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.current_dir("/");
        // SAFETY: only calls a child of a program with threads may make.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                match libc::fork() {
                    0 => {}
                    -1 => return Err(std::io::Error::last_os_error()),
                    // The child this program knows ends here: the other one has no parent left.
                    _ => libc::_exit(0),
                }
                // All but the three `detach` sets, closed as the program starts (Linux 5.11).
                #[cfg(target_os = "linux")]
                libc::syscall(
                    libc::SYS_close_range,
                    3 as libc::c_uint,
                    libc::c_uint::MAX,
                    libc::CLOSE_RANGE_CLOEXEC,
                );
                Ok(())
            });
        }
        let mut child = cmd.spawn()?;
        child.wait()?;
        Ok(child)
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use std::os::windows::process::CommandExt;
        use windows::Win32::Foundation::{
            SetHandleInformation, HANDLE, HANDLE_FLAGS, HANDLE_FLAG_INHERIT,
        };
        // Those this program was given are marked to be handed on. One given on purpose
        // (`Stdio::inherit`) is a copy, marked when it is given.
        for h in [
            std::io::stdin().as_raw_handle(),
            std::io::stdout().as_raw_handle(),
            std::io::stderr().as_raw_handle(),
        ] {
            if !h.is_null() {
                unsafe {
                    let _ = SetHandleInformation(HANDLE(h), HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0));
                }
            }
        }
        // A folder a program stands in can be neither renamed nor removed.
        let home = crate::paths::home_dir();
        if home.is_dir() {
            cmd.current_dir(home);
        }
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        let flags = CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW;
        // A session's job ends all it holds when the session ends: out of it when it may.
        cmd.creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB)
            .spawn()
            .or_else(|_| cmd.creation_flags(flags).spawn())
    }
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

/// What tells Claude Code to work with something else than the sign-in in its folder. With one of
/// them in the service's own environment (a desktop session hands it the person's), its runs would
/// end well and renew nothing (2.1.352).
pub const OTHER_SIGN_INS: [&str; 5] = [
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
    "CLAUDE_CODE_SIMPLE",
];

/// `claude`, found on PATH (on Windows also npm's `claude.cmd`), else where Claude Code is usually
/// installed: the service keeps the PATH it was started with, which an install run from ssh, or made
/// before Claude Code's, leaves without it. It is told of the proxy the service found.
/// It works with the sign-in in its folder and nothing else.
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
    for name in OTHER_SIGN_INS {
        c.env_remove(name);
    }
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

/// Whether a process with this pid is alive. No process is started to know it: a session's link
/// asks all day long.
pub fn pid_alive(pid: u32) -> bool {
    Process::open(pid).alive()
}

/// A process followed until it ends. On Windows it is held open: its number, given to another
/// program since, is not taken for it.
pub struct Process {
    #[cfg(not(windows))]
    pid: u32,
    /// None: it had already ended.
    #[cfg(windows)]
    handle: Option<windows::Win32::Foundation::HANDLE>,
    /// It exists, and is not ours to open (it runs as an administrator).
    #[cfg(windows)]
    closed_to_us: bool,
}

impl Process {
    pub fn open(pid: u32) -> Process {
        #[cfg(windows)]
        {
            use windows::Win32::Foundation::E_ACCESSDENIED;
            use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};
            let r = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) };
            Process {
                closed_to_us: r.as_ref().is_err_and(|e| e.code() == E_ACCESSDENIED),
                handle: r.ok(),
            }
        }
        #[cfg(not(windows))]
        Process { pid }
    }

    pub fn alive(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            Path::new(&format!("/proc/{}", self.pid)).exists()
        }
        #[cfg(target_os = "macos")]
        {
            // Signal 0 only asks; a process of another user answers EPERM.
            let r = unsafe { libc::kill(self.pid as libc::pid_t, 0) };
            r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
        }
        #[cfg(windows)]
        {
            use windows::Win32::Foundation::WAIT_TIMEOUT;
            use windows::Win32::System::Threading::WaitForSingleObject;
            match self.handle {
                Some(h) => unsafe { WaitForSingleObject(h, 0) == WAIT_TIMEOUT },
                None => self.closed_to_us,
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        true
    }
}

#[cfg(windows)]
impl Drop for Process {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            let _ = unsafe { windows::Win32::Foundation::CloseHandle(h) };
        }
    }
}

/// A program that did not end in time, and was stopped (`output_within`).
#[derive(Clone, Copy, Debug)]
pub struct TooLong(Duration);

impl std::fmt::Display for TooLong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "no answer after {} s", self.0.as_secs())
    }
}

impl std::error::Error for TooLong {}

/// Run `cmd` and return what it printed. One that does not end within `limit` is stopped, and is
/// an error: a command that waits for the network, a keychain or an answer holds nothing for ever.
pub fn output_within(cmd: &mut Command, limit: Duration) -> Result<std::process::Output> {
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    answer_within(child, limit)
}

/// `output_within`, for a program already started, with its outputs piped.
pub(crate) fn answer_within(
    mut child: std::process::Child,
    limit: Duration,
) -> Result<std::process::Output> {
    let out = child.stdout.take().map(collect);
    let err = child.stderr.take().map(collect);
    let since = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        let waited = since.elapsed();
        if waited >= limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err(TooLong(limit).into());
        }
        // Most answer in a few hundredths of a second.
        let soon = waited < Duration::from_millis(200);
        std::thread::sleep(Duration::from_millis(if soon { 5 } else { 50 }));
    };
    // A program it left behind may keep the pipes open: what was printed is there all the same.
    let text = |r: Option<Printed>| {
        r.map(|(done, text)| {
            let _ = done.recv_timeout(Duration::from_secs(2));
            let text = text.lock().map(|t| t.clone());
            text.unwrap_or_default()
        })
        .unwrap_or_default()
    };
    Ok(std::process::Output {
        status,
        stdout: text(out),
        stderr: text(err),
    })
}

/// What a child prints, read in its own thread: the end, and the text so far.
type Printed = (
    std::sync::mpsc::Receiver<()>,
    std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
);

fn collect(mut from: impl Read + Send + 'static) -> Printed {
    let (tx, rx) = std::sync::mpsc::channel();
    let text = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let into = text.clone();
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        while let Ok(n) = from.read(&mut buf) {
            if n == 0 {
                break;
            }
            if let Ok(mut t) = into.lock() {
                t.extend_from_slice(&buf[..n]);
            }
        }
        let _ = tx.send(());
    });
    (rx, text)
}

/// End a process at once: one that is stuck hears nothing else.
pub fn end_process(pid: u32) {
    #[cfg(unix)]
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                let _ = TerminateProcess(h, 1);
                let _ = CloseHandle(h);
            }
        }
    }
}

/// Which `claude` runs: the file behind PATH's entry and its time. It changes when Claude Code is
/// installed or updates itself; None when there is none.
pub fn claude_file() -> Option<(PathBuf, std::time::SystemTime)> {
    let names = ["claude", "claude.exe", "claude.cmd"];
    let file = names.iter().find_map(|n| which(n))?;
    let file = std::fs::canonicalize(&file).unwrap_or(file);
    let time = std::fs::metadata(&file).ok()?.modified().ok()?;
    Some((file, time))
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

/// Whether this process is known to have ended: none has its number, or the one that has it started at
/// another time (`start`, as Claude Code notes it: Linux's own count). In doubt it has not.
pub fn process_ended(pid: u32, start: Option<&str>) -> bool {
    #[cfg(unix)]
    {
        let Some(p) = i32::try_from(pid).ok().filter(|p| *p > 1) else {
            return false;
        };
        // SAFETY: signal 0 is not sent, it only asks whether the process is there.
        let there = unsafe { libc::kill(p, 0) } == 0
            // Another user's.
            || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH);
        if !there {
            return true;
        }
        if cfg!(target_os = "linux") {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            // After the program's name, in parentheses: its state, then numbers, its start the 20th.
            let mut rest = stat
                .rsplit_once(')')
                .map_or("", |(_, r)| r)
                .split_whitespace();
            let dead = matches!(rest.next(), Some("Z" | "X"));
            // Written in another way than today's, it says nothing.
            let known = start.filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
            let another = |t: &str| known.is_some_and(|s| s != t);
            return dead || rest.nth(18).is_some_and(another);
        }
        false
    }
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0};
        use windows::Win32::System::Threading::{
            OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
        };
        let _ = start;
        // SAFETY: the handle is this function's own, closed once.
        unsafe {
            match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
                Ok(h) => {
                    let ended = WaitForSingleObject(h, 0) == WAIT_OBJECT_0;
                    let _ = CloseHandle(h);
                    ended
                }
                Err(e) => pid != 0 && e.code() == ERROR_INVALID_PARAMETER.to_hresult(),
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (pid, start);
        false
    }
}

/// The names Claude Code gives this computer and its view of the processes (`pidDomain`, `pidSpace`):
/// a process number noted under them counts here. A container has its own.
pub fn pid_space() -> Option<(String, String)> {
    let host = hostname()?;
    #[cfg(target_os = "linux")]
    {
        let ns = std::fs::read_link("/proc/self/ns/pid").ok()?;
        let ns = ns.to_string_lossy();
        let id = std::fs::read_to_string("/etc/machine-id").unwrap_or_default();
        Some((format!("linux:{}:{ns}", id.trim()), format!("{host}#{ns}")))
    }
    #[cfg(target_os = "macos")]
    return Some(("darwin".into(), host));
    #[cfg(windows)]
    return Some((format!("win32:{host}"), host));
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = host;
        None
    }
}

/// Whether this computer's processes show here. Where few do, or another view's, one that does not
/// may be alive (a sandbox): Claude Code's own rule.
pub fn processes_show() -> bool {
    if !cfg!(target_os = "linux") {
        return true;
    }
    let number = |e: &std::fs::DirEntry| {
        let name = e.file_name();
        name.to_string_lossy().bytes().all(|b| b.is_ascii_digit())
    };
    let me = PathBuf::from(std::process::id().to_string());
    std::fs::read_link("/proc/self").is_ok_and(|p| p == me)
        && std::fs::read_dir("/proc").is_ok_and(|d| d.flatten().filter(number).count() >= 16)
}

/// This computer's name, as Claude Code reads it.
fn hostname() -> Option<String> {
    #[cfg(unix)]
    {
        let mut name = [0u8; 256];
        // SAFETY: at most the array's length is written.
        if unsafe { libc::gethostname(name.as_mut_ptr().cast(), name.len()) } != 0 {
            return None;
        }
        let end = name.iter().position(|b| *b == 0)?;
        Some(String::from_utf8_lossy(&name[..end]).into_owned())
    }
    #[cfg(not(unix))]
    std::env::var("COMPUTERNAME").ok()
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
    if not_in_a_test().is_err() {
        return false;
    }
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
        // Its answer says whether there is a systemd session to start it (not on every machine that
        // has the program: a container, WSL).
        let ok = output_within(window_unit().arg(&app), Duration::from_secs(20));
        ok.is_ok_and(|o| o.status.success())
            || with_desktop(detach(&mut Command::new(app))).spawn().is_ok()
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
#[derive(Debug)]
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
    not_in_a_test()?;
    notify_with("notify-send", n)
}

/// `linux`: what shows it there.
#[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
fn notify_with(linux: &str, n: &Notice) -> Result<bool> {
    let run = |c: &mut Command| -> Result<String> {
        let out = c.stdin(Stdio::null()).output()?;
        // Taken off the screen (`question::close`): it was shown.
        #[cfg(unix)]
        if std::os::unix::process::ExitStatusExt::signal(&out.status) == Some(libc::SIGINT) {
            return Ok(String::new());
        }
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

/// `program`, in a process that has nothing to do with this one's life. The service's systemd unit, and
/// the window's, end with everything they started: a browser opened from there would close with
/// all its tabs at the next update. In a scope of its own it stays (not a unit: that one would end
/// with the opener, which only hands the page over); elsewhere, in a process group of its own.
pub fn apart(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[cfg(target_os = "linux")]
    let mut c = {
        let unit = std::env::var_os("INVOCATION_ID").is_some() && scopes();
        apart_from(program.as_ref(), unit)
    };
    #[cfg(not(target_os = "linux"))]
    let mut c = Command::new(program);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    #[cfg(windows)]
    let _ = &mut c;
    c
}

#[cfg(target_os = "linux")]
fn apart_from(program: &std::ffi::OsStr, unit: bool) -> Command {
    if !unit {
        return Command::new(program);
    }
    let mut c = Command::new("systemd-run");
    c.args(["--user", "--scope", "--quiet", "--collect", "--"])
        .arg(program);
    c
}

/// `claude`, for a command that opens a page. The browser it starts is the person's: started by the
/// service, it does not end with it (`apart`). In a terminal (`bascule login`), it stays with the
/// program that waits for it, and Ctrl-C ends both.
pub fn claude_that_opens() -> Command {
    let plain = claude();
    if cfg!(windows) || !crate::stop::listens() {
        return plain;
    }
    // Where it is, the proxy it goes through and what it must not see (`claude`) come too.
    let mut c = apart(plain.get_program());
    c.args(plain.get_args());
    for (k, v) in plain.get_envs() {
        match v {
            Some(v) => c.env(k, v),
            None => c.env_remove(k),
        };
    }
    c
}

/// The variables that say where the desktop is.
#[cfg(target_os = "linux")]
pub(crate) const DESKTOP: [&str; 9] = [
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_TYPE",
    "XDG_SESSION_DESKTOP",
    "DESKTOP_SESSION",
    "XDG_DATA_DIRS",
    "DBUS_SESSION_BUS_ADDRESS",
];

/// Where the desktop is now (Linux): systemd starts the service with the user's session, before the
/// desktop says where it is, and the service then keeps the environment of that moment. The
/// session's own is asked each time something is to open there. Empty elsewhere, or without
/// systemd: the service's own environment is all there is.
pub fn desktop_env() -> Vec<(String, String)> {
    #[cfg(target_os = "linux")]
    {
        let mut c = Command::new("systemctl");
        c.args(["--user", "show-environment"]);
        let out = output_within(&mut c, Duration::from_secs(5));
        let text = out.ok().filter(|o| o.status.success());
        let text = text.map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
        shell_vars(&text.unwrap_or_default())
            .into_iter()
            .filter(|(k, _)| DESKTOP.contains(&k.as_str()))
            .collect()
    }
    #[cfg(not(target_os = "linux"))]
    vec![]
}

/// `cmd` with the desktop's variables of now (`desktop_env`).
pub fn with_desktop(cmd: &mut Command) -> &mut Command {
    cmd.envs(desktop_env())
}

/// `KEY=value` lines as `systemctl show-environment` prints them: a value with anything special in
/// it comes as `$'...'`, with C's escapes.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn shell_vars(text: &str) -> Vec<(String, String)> {
    let value = |v: &str| -> Option<String> {
        let Some(inner) = v.strip_prefix("$'").and_then(|v| v.strip_suffix('\'')) else {
            return Some(v.to_string());
        };
        let (mut out, mut chars) = (vec![], inner.chars().peekable());
        let mut put = |c: char| out.extend_from_slice(c.to_string().as_bytes());
        while let Some(c) = chars.next() {
            if c != '\\' {
                put(c);
                continue;
            }
            match chars.next()? {
                'n' => put('\n'),
                't' => put('\t'),
                'r' => put('\r'),
                'e' => put('\u{1b}'),
                // Anything it cannot print (a form this does not know loses its variable only).
                'x' | '0'..='7' | 'u' | 'U' => return None,
                other => put(other),
            }
        }
        String::from_utf8(out).ok()
    };
    text.lines()
        .filter_map(|l| l.split_once('='))
        .filter_map(|(k, v)| Some((k.to_string(), value(v)?)))
        .collect()
}

/// A unit test reaches neither the desktop nor the browser of whoever runs it: one had opened a page in theirs
/// (December 2026). Each way there begins with this.
pub(crate) fn not_in_a_test() -> Result<()> {
    anyhow::ensure!(!cfg!(test), "nothing is opened in a test");
    Ok(())
}

/// The person has just clicked in this program, in front, for something the service will have the browser show. Windows
/// lets no other program come to the front unless this one allows it: the browser's window opened behind.
pub fn others_may_come_in_front() {
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};
        // SAFETY: a number.
        let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    }
}

/// Open a URL in the default browser.
pub fn open_url(url: &str) -> Result<()> {
    not_in_a_test()?;
    if !url.starts_with("https://") {
        bail!("only https links");
    }
    #[cfg(target_os = "linux")]
    let mut c = apart("xdg-open");
    #[cfg(target_os = "macos")]
    let mut c = Command::new("open");
    #[cfg(windows)]
    let mut c = {
        let mut c = Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    };
    with_desktop(detach(c.arg(url)))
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
    not_in_a_test()?;
    #[cfg(target_os = "linux")]
    let mut c = apart("xdg-open");
    #[cfg(target_os = "macos")]
    let mut c = Command::new("open");
    #[cfg(windows)]
    let mut c = Command::new("explorer");
    with_desktop(detach(c.arg(path)))
        .spawn()
        .map(|_| ())
        .context("open the folder")
}

/// This computer and user, as a short hash (the system's machine id and the home folder): an account
/// backup puts a claude.ai session back only where it was made, and tells a Claude Code sign-in that
/// comes from another computer. Empty when unknown.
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
        // Not on the PATH the installer gives the service (its folder is /usr/sbin).
        let ioreg = Path::new("/usr/sbin/ioreg");
        let out = Command::new(if ioreg.is_file() {
            ioreg
        } else {
            Path::new("ioreg")
        })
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
    if not_in_a_test().is_err() {
        return vec![];
    }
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
    not_in_a_test()?;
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
    // As its icon does, with its accessibility on: this may be what starts it.
    crate::opener::open_page(b, &crate::paths::home_dir(), &url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_unit_test_reaches_neither_the_browser_nor_the_desktop() {
        use crate::{a11y, opener, question};
        let paths = crate::paths::Paths::from_env();
        let (title, body) = ("Title".to_string(), "Body".to_string());
        let b = Browser {
            id: "chrome".into(),
            name: "Google Chrome".into(),
            exe: "/nowhere/chrome".into(),
            page: String::new(),
            extension_dir: None,
            works: true,
        };
        let not = |r: std::result::Result<(), opener::Not>| r.map_err(|e| anyhow::anyhow!("{e:?}"));
        // Nothing here would open anything if it did not refuse.
        for r in [
            open_url("nowhere"),
            open_folder(Path::new("/nowhere")),
            open_in_browser("nowhere", "nowhere"),
            opener::show(&b, Path::new("/nowhere"), "Default", "nowhere"),
            opener::open_page(&b, Path::new("/nowhere"), "nowhere"),
            not(opener::open(&paths)),
            not(opener::restart(&paths, None)),
            a11y::Hand::new(a11y::Pages::for_sign_in(""), &Default::default()).map(|_| ()),
            a11y::prepare(None).map(|_| ()),
            a11y::open_settings(),
            question::put(
                &paths,
                &question::Question {
                    title: title.clone(),
                    body: body.clone(),
                    button: "Open".into(),
                    asks: Default::default(),
                },
            ),
            notify(&Notice {
                title,
                body,
                action: None,
                for_you: false,
            })
            .map(|_| ()),
        ] {
            let e = r.expect_err("it was let through");
            assert!(e.to_string().contains("in a test"), "{e:#}");
        }
        assert!(browsers().is_empty() && !launch_app());
        assert_eq!(a11y::on_bus(&[1]), None);
        assert!(crate::leave::run(&paths).is_empty());
    }

    /// A desktop session hands the service its environment: none of what replaces the sign-in may
    /// reach Claude Code, whose runs would then end well and renew nothing.
    #[test]
    fn claude_code_is_run_with_its_folders_sign_in() {
        let c = claude();
        let gone: Vec<&str> = c
            .get_envs()
            .filter(|(_, v)| v.is_none())
            .filter_map(|(k, _)| k.to_str())
            .collect();
        for name in OTHER_SIGN_INS {
            assert!(gone.contains(&name), "{name}");
        }
    }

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

    /// Taken off the screen, a question does not come back without its button (`question::close`).
    #[cfg(target_os = "linux")]
    #[test]
    fn a_notification_that_is_interrupted_was_shown() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("bascule-notify-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let shown = |how: &str| {
            let (program, log) = (d.join("notify-send"), d.join("log"));
            let _ = std::fs::remove_file(&log);
            let text = format!("#!/bin/sh\necho shown >> '{}'\n{how}\n", log.display());
            std::fs::write(&program, text).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            let n = Notice {
                title: "Title".into(),
                body: "Body".into(),
                action: Some("Open".into()),
                for_you: true,
            };
            let r = notify_with(program.to_str().unwrap(), &n);
            (
                r.ok(),
                std::fs::read_to_string(&log).unwrap().lines().count(),
            )
        };
        assert_eq!(shown("kill -INT $$; sleep 5"), (Some(false), 1));
        // One that has no buttons shows it without.
        assert_eq!(
            shown("case \"$*\" in *--action*) exit 1;; esac"),
            (Some(false), 2)
        );
        assert_eq!(shown("echo open"), (Some(true), 1));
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

    /// The browser started its native messaging host: this program's parent, at both ends of the socket.
    #[cfg(target_os = "linux")]
    #[test]
    fn who_started_the_program_at_the_other_end() {
        let (a, _b) = std::os::unix::net::UnixStream::pair().unwrap();
        let parent = std::os::unix::process::parent_id();
        assert_eq!(Stream::Unix(a).parent_of_peer(), Some(parent));
    }

    /// What the user browses in does not end with the service, nor with the window.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_browser_opened_from_a_unit_has_a_scope_of_its_own() {
        let words = |unit: bool| -> Vec<String> {
            let mut c = apart_from("google-chrome".as_ref(), unit);
            c.arg("https://claude.ai/login");
            std::iter::once(c.get_program())
                .chain(c.get_args())
                .map(|a| a.to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(words(false), ["google-chrome", "https://claude.ai/login"]);
        let all = words(true);
        assert_eq!(all[0], "systemd-run");
        assert!(all.contains(&"--scope".to_string()));
        assert_eq!(
            all[all.len() - 3..],
            ["--", "google-chrome", "https://claude.ai/login"]
        );
    }

    #[test]
    fn a_process_that_ended_is_told_from_one_that_runs() {
        assert!(!process_ended(std::process::id(), None));
        // A start written in another way says nothing.
        for form in ["", "1:7", "9.5", "-1", "2026-12-23T16:00:00Z"] {
            assert!(!process_ended(std::process::id(), Some(form)), "{form}");
        }
        // Its own number, given to a program that started at another time since.
        let other = process_ended(std::process::id(), Some("1"));
        assert_eq!(other, cfg!(target_os = "linux"));
        // One of the system's, which this user may not signal.
        #[cfg(target_os = "linux")]
        if let Ok(stat) = std::fs::read_to_string("/proc/2/stat") {
            let start = stat.rsplit_once(')').unwrap().1.split(' ').nth(20);
            assert!(process_ended(2, Some("1")) && !process_ended(2, start));
        }
        let mut c = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/D", "/C", "exit 0"]);
            c
        } else {
            Command::new("true")
        };
        let mut child = quiet(&mut c).spawn().unwrap();
        let pid = child.id();
        if cfg!(target_os = "linux") {
            // Over, and nobody asked how it ended yet.
            std::thread::sleep(Duration::from_millis(500));
            assert!(process_ended(pid, None));
        }
        child.wait().unwrap();
        drop(child);
        assert!(process_ended(pid, None));
        // No process is ever asked for by these; on Windows none has them.
        for never in [0, 1, u32::MAX] {
            let ended = process_ended(never, None);
            assert_eq!(ended, cfg!(windows) && never > 0, "{never}");
        }
    }

    #[test]
    fn the_desktops_variables_are_read_as_systemd_prints_them() {
        let text = "DISPLAY=:1\nXAUTHORITY=/run/user/1000/.mutter-Xwaylandauth.AB\n\
                    XDG_DATA_DIRS=$'/opt/it\\'s here:/usr/share'\nODD=$'\\x41'\nPS1=$'a\\tb'\nEMPTY=\nnothing\n";
        let v = shell_vars(text);
        let get = |k: &str| v.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("DISPLAY"), Some(":1"));
        assert_eq!(get("XDG_DATA_DIRS"), Some("/opt/it's here:/usr/share"));
        assert_eq!(get("PS1"), Some("a\tb"));
        assert_eq!(get("EMPTY"), Some(""));
        assert_eq!((get("ODD"), get("nothing")), (None, None));
    }

    /// Whatever the PATH: the service has the one the installer wrote, a terminal another, and a
    /// backup made by one must know its own computer when the other imports it.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_service_knows_its_own_mac() {
        assert!(Path::new("/usr/sbin/ioreg").is_file());
        assert!(!machine_key(Path::new("/Users/u")).is_empty());
    }

    /// A program that prints a line then lasts, in this system's shell.
    fn prints_then_waits(secs: u32) -> Command {
        #[cfg(windows)]
        {
            let mut c = Command::new("cmd");
            c.args([
                "/C",
                &format!("echo here& ping -n {} 127.0.0.1 >nul", secs + 1),
            ]);
            c
        }
        #[cfg(not(windows))]
        {
            let mut c = Command::new("sh");
            c.args(["-c", &format!("echo here; sleep {secs}")]);
            c
        }
    }

    #[test]
    fn a_command_that_never_ends_is_an_error_in_time() {
        let start = std::time::Instant::now();
        let r = output_within(&mut prints_then_waits(30), Duration::from_millis(500));
        let e = r.unwrap_err();
        assert!(e.is::<TooLong>() && e.to_string().contains("no answer"));
        assert!(start.elapsed() < Duration::from_secs(20));
        let out = output_within(&mut prints_then_waits(0), Duration::from_secs(30)).unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "here");
    }

    #[test]
    fn a_process_is_followed_until_it_ends() {
        let mut child = prints_then_waits(30).stdout(Stdio::null()).spawn().unwrap();
        let p = Process::open(child.id());
        assert!(p.alive());
        assert!(pid_alive(child.id()));
        assert!(pid_alive(std::process::id()));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!p.alive());
    }
}
