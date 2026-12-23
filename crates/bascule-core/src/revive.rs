//! The service started again by the programs that find it gone: a session's link, the command line,
//! the window, the browser's host.
//!
//! systemd, launchd and, on Windows, `alive::keep` start a service that ended by themselves. This is
//! for where nothing does (WSL, a container: no logon ever comes back there), and for what they do
//! not see (an agent an installer left unloaded, Windows' parent ended by hand). Only when nobody
//! holds the service's place, one start at a time whoever asks, later and later when it does not
//! hold, never while an update is under way, and never one the person turned off. Where systemd looks
//! after the service it is left to it: a unit that is stopped was stopped by somebody.

use crate::alive::{again_after, is_there};
use crate::control;
use crate::observe::{log, now_ms};
use crate::paths::Paths;
use crate::sync::Mutex;
use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// The name launchd knows the service by.
pub const AGENT: &str = "io.github.moukrea.claudebascule";

/// How long a service is left to come back by itself before a program starts it.
const LEFT: Duration = Duration::from_secs(20);
/// How long a start is given to take the service's place.
const START: Duration = Duration::from_secs(15);
/// What an installer may take: nothing is started meanwhile.
const INSTALL: Duration = Duration::from_secs(600);

/// A program that polls the service did not reach it: once this has lasted, the service is started
/// again. To be called at each poll that fails.
pub fn missed(paths: &Paths, by: &str) {
    missed_for(paths, by, LEFT)
}

/// `missed`, with how long the service is left to come back by itself.
pub fn missed_for(paths: &Paths, by: &str, left: Duration) {
    // Since when, and the last call: a silence between two calls is a time when it answered.
    static GONE: Mutex<Option<(Instant, Instant)>> = Mutex::new(None);
    let since = {
        let mut gone = GONE.lock().unwrap();
        let now = Instant::now();
        let since = match *gone {
            Some((since, last)) if now.duration_since(last) < Duration::from_secs(60) => since,
            _ => now,
        };
        *gone = Some((since, now));
        since
    };
    if since.elapsed() >= left {
        now(paths, by);
    }
}

/// `control::call`, for what a person asks: a service that is gone is started first.
pub fn call(paths: &Paths, by: &str, method: &str, params: Value) -> Result<Value> {
    match control::call(paths, method, params.clone()) {
        Err(e) if e.is::<control::NotThere>() && now(paths, by) => {
            let until = Instant::now() + START;
            while !control::answers(paths) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(200));
            }
            control::call(paths, method, params)
        }
        r => r,
    }
}

/// Start the service now if it is gone. Whether it is there, or on its way.
pub fn now(paths: &Paths, by: &str) -> bool {
    if is_there(paths) {
        return true;
    }
    if updating(paths) {
        return false;
    }
    // One of the programs that look at this moment starts it, the others wait for it.
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(paths.state.join("revive.lock"));
    let Ok(lock) = lock else { return false };
    if matches!(lock.try_lock(), Err(std::fs::TryLockError::WouldBlock)) {
        return true;
    }
    let file = paths.state.join("revive.json");
    let last = std::fs::read(&file)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    let Some(times) = due(last.as_ref(), now_ms()) else {
        return false;
    };
    let _ = crate::kept::write_cache(&file, &json!({"at_ms": now_ms(), "times": times}));
    let how = start(paths, false);
    let until = Instant::now() + START;
    while how.is_ok() && !is_there(paths) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(100));
    }
    let up = is_there(paths);
    log(
        paths,
        "service.revived",
        json!({"by": by, "how": how.as_ref().ok(), "up": up,
            "error": how.as_ref().err().map(|e| format!("{e:#}"))}),
    );
    up
}

/// Start the service because a person asks for it (the window's button): one they had stopped or turned
/// off, too.
pub fn asked(paths: &Paths) -> Result<()> {
    if is_there(paths) {
        return Ok(());
    }
    if updating(paths) {
        bail!("an update is being installed");
    }
    let how = start(paths, true);
    log(
        paths,
        "service.revived",
        json!({"by": "button", "how": how.as_ref().ok(), "up": how.is_ok(),
            "error": how.as_ref().err().map(|e| format!("{e:#}"))}),
    );
    how.map(|_| ())
}

/// Stop the service for good (`bascule uninstall`). What the system starts it with goes first: neither the system nor
/// one of our programs that finds it gone (`now`) brings it back. It finishes what it is at.
pub fn end(paths: &Paths) -> Result<()> {
    if paths.state == crate::paths::default_folders(&paths.home).0 {
        #[cfg(target_os = "linux")]
        linux::end()?;
        #[cfg(target_os = "macos")]
        mac::end();
        #[cfg(windows)]
        win::end();
    }
    // The time systemd and launchd leave it.
    let until = Instant::now() + Duration::from_secs(90);
    let mut asked = None;
    while is_there(paths) {
        let pid = control::ping(paths, Duration::from_secs(3)).and_then(|p| p["pid"].as_u64());
        if let Some(pid) = pid.filter(|p| asked != Some(*p)) {
            #[cfg(unix)]
            // SAFETY: a number and a signal.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGTERM);
            }
            #[cfg(windows)]
            crate::platform::end_process(pid as u32);
            asked = Some(pid);
        }
        if Instant::now() > until {
            bail!("the service does not stop");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

/// Whether a start is due, and the how manieth in a row it is: at once the first time, then a
/// minute after, five, fifteen, an hour. After six quiet hours the count starts again.
fn due(last: Option<&Value>, now: i64) -> Option<u64> {
    let last = |k: &str| last.and_then(|v| v.get(k)).and_then(Value::as_i64);
    let (Some(at), Some(times)) = (last("at_ms"), last("times")) else {
        return Some(1);
    };
    let ago = now - at;
    // The clock was set back: what was written tells nothing.
    if !(0..6 * 3600 * 1000).contains(&ago) {
        return Some(1);
    }
    let times = times.max(1) as u64;
    (ago >= again_after(times as u32).as_millis() as i64).then_some(times + 1)
}

/// An installer is at work: started now, the service would be the old one, or run while its files
/// are replaced. The service notes the update it starts (`update.json`), whose installer writes its
/// exit code when it ends; an installer holds the folder `update-lock`, with its process's number in
/// it, for as long as it works.
fn updating(paths: &Paths) -> bool {
    let recent = |ms: i64| (0..INSTALL.as_millis() as i64).contains(&ms);
    crate::update::installer_runs(paths)
        || (!crate::update::exit_file(paths).exists()
            && crate::update::load_attempt(paths)
                .is_some_and(|a| a.failed.is_none() && recent(now_ms() - a.at_ms)))
}

/// Start the service the way this system does. Returns that way's name. `asked`: a person wants it, also
/// when they had stopped it.
fn start(paths: &Paths, asked: bool) -> Result<&'static str> {
    // The system knows one service, this user's: not the one of a test's folders.
    if paths.state != crate::paths::default_folders(&paths.home).0 {
        bail!("its state folder is not the usual one");
    }
    #[cfg(target_os = "linux")]
    return linux::start(asked);
    #[cfg(target_os = "macos")]
    return mac::start(asked);
    #[cfg(windows)]
    return win::start(asked);
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    bail!("no way to start it on this system ({asked})");
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn config() -> PathBuf {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| crate::paths::home_dir().join(".config"))
    }

    const ENTRY: &str = "autostart/claude-bascule-service.desktop";

    fn there(f: &str) -> Option<PathBuf> {
        let home = crate::paths::home_dir().join(".config");
        let all = [config(), home].into_iter().map(|c| c.join(f));
        all.into_iter().find(|p| p.is_file())
    }

    /// Whether systemd looks after it here.
    fn has_unit() -> bool {
        there("systemd/user/claude-bascule.service").is_some() && systemd_runs(Path::new("/run"))
    }

    pub fn end() -> Result<()> {
        if has_unit() {
            let mut c = Command::new("systemctl");
            c.args(["--user", "disable", "--now", "claude-bascule.service"]);
            let done = crate::platform::output_within(&mut c, Duration::from_secs(100))?;
            if !done.status.success() {
                bail!("systemd did not stop it");
            }
        }
        while let Some(entry) = there(ENTRY) {
            std::fs::remove_file(entry)?;
        }
        Ok(())
    }

    pub fn start(asked: bool) -> Result<&'static str> {
        if has_unit() {
            if !asked {
                bail!("systemd looks after it, and it was stopped there");
            }
            let mut c = Command::new("systemctl");
            c.args(["--user", "start", "claude-bascule.service"]);
            let done = crate::platform::output_within(&mut c, Duration::from_secs(20))?;
            if !done.status.success() {
                bail!("systemd did not start it");
            }
            return Ok("systemd");
        }
        // No systemd session when it was installed: the desktop's entry says how to start it.
        let Some(entry) = there(ENTRY) else {
            bail!("it is not installed here");
        };
        let text = std::fs::read_to_string(entry)?;
        if !asked && turned_off(&text) {
            bail!("it was turned off in the desktop's startup programs");
        }
        let Some((program, args)) = exec_line(&text) else {
            bail!("its autostart entry names no program");
        };
        crate::platform::start_apart(Command::new(program).args(args))?;
        Ok("autostart")
    }

    /// Whether this system runs systemd (`sd_booted`). A WSL whose systemd was turned off after an
    /// install keeps the unit, which nothing reads any more.
    pub fn systemd_runs(run: &Path) -> bool {
        run.join("systemd/system").is_dir()
    }

    /// Whether the desktop leaves this entry out: the person took it off its startup programs.
    pub fn turned_off(text: &str) -> bool {
        text.lines().any(|l| {
            let (key, value) = l.split_once('=').unwrap_or_default();
            matches!(
                (key.trim(), value.trim()),
                ("Hidden", "true") | ("X-GNOME-Autostart-enabled", "false")
            )
        })
    }

    /// The program and its arguments in a desktop entry's `Exec=`.
    pub fn exec_line(text: &str) -> Option<(String, Vec<String>)> {
        let line = text.lines().find_map(|l| l.strip_prefix("Exec="))?;
        let (mut words, mut word, mut quoted, mut any) = (vec![], String::new(), false, false);
        let mut chars = line.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => {
                    quoted = !quoted;
                    any = true;
                }
                '\\' if quoted => word.extend(chars.next()),
                ' ' if !quoted => {
                    if any || !word.is_empty() {
                        words.push(std::mem::take(&mut word));
                    }
                    any = false;
                }
                c => word.push(c),
            }
        }
        if any || !word.is_empty() {
            words.push(word);
        }
        let mut words = words.into_iter();
        Some((words.next()?, words.collect()))
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use crate::platform::output_within;
    use std::process::Command;

    fn plist() -> std::path::PathBuf {
        crate::paths::home_dir().join(format!("Library/LaunchAgents/{AGENT}.plist"))
    }

    fn launchctl(args: &[&str], secs: u64) -> Result<bool> {
        let mut c = Command::new("/bin/launchctl");
        Ok(output_within(c.args(args), Duration::from_secs(secs))?
            .status
            .success())
    }

    /// launchd forgets it, which ends it. Its file goes: any of our programs would load it again.
    pub fn end() {
        if plist().is_file() {
            let agent = format!("gui/{}/{AGENT}", unsafe { libc::getuid() });
            let _ = launchctl(&["bootout", &agent], 100);
            let _ = std::fs::remove_file(plist());
        }
    }

    pub fn start(asked: bool) -> Result<&'static str> {
        let plist = plist();
        if !plist.is_file() {
            bail!("it is not installed here");
        }
        let gui = format!("gui/{}", unsafe { libc::getuid() });
        let launchctl = |args: &[&str]| launchctl(args, 20);
        let agent = format!("{gui}/{AGENT}");
        if asked {
            let _ = launchctl(&["enable", &agent]);
        }
        // Loaded: launchd starts it. Not loaded: an installer that stopped halfway left it so.
        if launchctl(&["print", &agent])? {
            if !launchctl(&["kickstart", &agent])? {
                bail!("launchd did not start it");
            }
        } else if !launchctl(&["bootstrap", &gui, &plist.display().to_string()])? {
            bail!("launchd did not load it");
        }
        Ok("launchd")
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use crate::platform::{output_within, quiet, start_apart};
    use std::process::Command;

    pub fn start(asked: bool) -> Result<&'static str> {
        let app = crate::platform::app_path().filter(|_| crate::update::installed_copy());
        let Some(app) = app else {
            bail!("it is not installed here");
        };
        if !asked && turned_off() {
            bail!("it was turned off in Windows' startup programs");
        }
        // Claude Code ends what a session's programs started, from parent to child: started by a
        // program that has ended, the service is out of its reach.
        let mut go = start_apart(Command::new(&app).arg("--start-service"))?;
        if !go.wait()?.success() {
            bail!("it did not start");
        }
        Ok("keeper")
    }

    const RUN: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

    /// Off Windows' startup programs, nothing starts it again. Then the window, and its parent, which would: the
    /// installer ends them the same way.
    pub fn end() {
        if !crate::update::installed_copy() {
            return;
        }
        let run = |c: &mut Command| {
            let _ = output_within(quiet(c), Duration::from_secs(20));
        };
        run(Command::new("reg").args(["delete", RUN, "/v", "ClaudeBascule", "/f"]));
        run(Command::new("taskkill").args(["/F", "/IM", "bascule-app.exe"]));
    }

    /// Whether the person took it off Windows' startup programs, or turned it off there.
    fn turned_off() -> bool {
        const APPROVED: &str =
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
        let value = |key: &str| {
            let mut c = Command::new("reg");
            let c = quiet(c.args(["query", key, "/v", "ClaudeBascule"]));
            let out = output_within(c, Duration::from_secs(10)).ok()?;
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            Some(out.status.success().then_some(text))
        };
        value(RUN) == Some(None) || value(APPROVED).flatten().is_some_and(|v| disabled(&v))
    }
}

/// Whether `reg query` shows a startup program turned off: an odd first byte (03…), where one that is
/// on has an even one (02…).
#[cfg(any(windows, test))]
fn disabled(shown: &str) -> bool {
    let bytes = shown.split("REG_BINARY").nth(1).unwrap_or("").trim();
    bytes
        .get(..2)
        .and_then(|b| u8::from_str_radix(b, 16).ok())
        .is_some_and(|b| b & 1 == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_that_does_not_hold_is_tried_later_and_later() {
        let last = |at: i64, times: i64| json!({"at_ms": at, "times": times});
        let min = 60_000;
        assert_eq!(due(None, 0), Some(1));
        assert_eq!(due(Some(&json!({})), 0), Some(1));
        assert_eq!(due(Some(&last(0, 1)), min - 1), None);
        assert_eq!(due(Some(&last(0, 1)), min), Some(2));
        assert_eq!(due(Some(&last(0, 2)), min), None);
        assert_eq!(due(Some(&last(0, 2)), 5 * min), Some(3));
        assert_eq!(due(Some(&last(0, 3)), 15 * min), Some(4));
        assert_eq!(due(Some(&last(0, 9)), 59 * min), None);
        assert_eq!(due(Some(&last(0, 9)), 60 * min), Some(10));
        // It held for hours since, or the clock was set back.
        assert_eq!(due(Some(&last(0, 9)), 6 * 60 * min), Some(1));
        assert_eq!(due(Some(&last(5 * min, 9)), 0), Some(1));
    }

    #[test]
    fn nothing_is_started_during_an_update() {
        let mut p = Paths::from_env();
        p.state = std::env::temp_dir().join(format!("bascule-revive-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p.state);
        std::fs::create_dir_all(&p.state).unwrap();
        assert!(!updating(&p));
        let mut a = crate::update::begin(&p, "1.2.3", true).unwrap();
        assert!(updating(&p));
        a.at_ms -= INSTALL.as_millis() as i64;
        crate::update::save_attempt(&p, &a).unwrap();
        assert!(!updating(&p), "an installer that never ended");
        a.at_ms = now_ms();
        a.failed = Some("no network".into());
        crate::update::save_attempt(&p, &a).unwrap();
        assert!(!updating(&p));
        // Its installer ended, and nobody has read its exit code yet.
        a.failed = None;
        crate::update::save_attempt(&p, &a).unwrap();
        assert!(updating(&p));
        std::fs::write(crate::update::exit_file(&p), "5").unwrap();
        assert!(!updating(&p));
        // An installer run by hand, then one that was ended.
        let lock = p.state.join("update-lock");
        std::fs::create_dir(&lock).unwrap();
        assert!(updating(&p));
        std::fs::write(lock.join("pid"), std::process::id().to_string()).unwrap();
        assert!(updating(&p));
        let mut child = std::process::Command::new(if cfg!(windows) { "whoami" } else { "true" })
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        child.wait().unwrap();
        std::fs::write(lock.join("pid"), child.id().to_string()).unwrap();
        assert!(!updating(&p));
        let _ = std::fs::remove_dir_all(&p.state);
    }

    #[test]
    fn a_startup_program_turned_off_in_windows_is_known() {
        let shown = |bytes: &str| {
            format!("\r\nHKEY_CURRENT_USER\\Software\\…\\Run\r\n    ClaudeBascule    REG_BINARY    {bytes}\r\n\r\n")
        };
        assert!(disabled(&shown("0300000012A3B4C5D6E7F801")));
        assert!(!disabled(&shown("020000000000000000000000")));
        assert!(!disabled(&shown("060000000000000000000000")));
        assert!(!disabled("") && !disabled(&shown("")));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_unit_counts_only_where_systemd_runs() {
        let run = std::env::temp_dir().join(format!("bascule-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&run);
        assert!(!linux::systemd_runs(&run));
        std::fs::create_dir_all(run.join("systemd/system")).unwrap();
        assert!(linux::systemd_runs(&run));
        let _ = std::fs::remove_dir_all(&run);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_entry_the_person_turned_off_starts_nothing() {
        let entry = |more: &str| format!("[Desktop Entry]\nExec=bascule daemon\n{more}\n");
        assert!(!linux::turned_off(&entry("X-GNOME-Autostart-enabled=true")));
        assert!(!linux::turned_off(&entry("Hidden=false")));
        assert!(linux::turned_off(&entry("X-GNOME-Autostart-enabled=false")));
        assert!(linux::turned_off(&entry("Hidden=true")));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_autostart_entry_says_how_to_start_it() {
        let text = "[Desktop Entry]\nType=Application\n\
                    Exec=env PATH=/home/u/.local/bin:/usr/bin DISABLE_AUTOUPDATER=1 /home/u/.local/bin/bascule daemon\nNoDisplay=true\n";
        let (program, args) = linux::exec_line(text).unwrap();
        assert_eq!(program, "env");
        assert_eq!(
            args,
            [
                "PATH=/home/u/.local/bin:/usr/bin",
                "DISABLE_AUTOUPDATER=1",
                "/home/u/.local/bin/bascule",
                "daemon"
            ]
        );
        let (program, args) =
            linux::exec_line("Exec=\"/home/my name/.local/bin/bascule\"  daemon \"\"").unwrap();
        assert_eq!(program, "/home/my name/.local/bin/bascule");
        assert_eq!(args, ["daemon", ""]);
        assert_eq!(linux::exec_line("Type=Application"), None);
    }
}
