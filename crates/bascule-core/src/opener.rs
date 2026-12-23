//! The user's own browser, opened when they ask to sign accounts in again and its Connector does not
//! answer: the browser is closed, or open in another profile only (docs/internals.md, « The browser
//! opened for a sign-in »). One that runs gets one more window, nothing else: it is never started
//! again nor closed, but on their click on « Restart Chrome » (`restart`).
//!
//! It opens on one small window, the Connector's own (`renew.html`), which then shows the sign-in:
//! the user's tabs are not loaded, their last session stays the last one, and closing that window
//! ends a browser nobody else uses.

use crate::flatpak::EXTENSION_ID;
use crate::paths::Paths;
use crate::platform::Browser;
use anyhow::{Context, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The Connector's page the browser opens on.
fn page() -> String {
    format!("chrome-extension://{EXTENSION_ID}/renew.html")
}

/// The Connector in the browser's profiles.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Connector {
    /// On in this profile (its folder's name).
    On(String),
    /// There, but turned off, or Chrome's Developer mode is (an extension loaded from a folder does
    /// not run without it).
    Off,
    /// In none of them.
    Missing,
}

/// Why the browser was not opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Not {
    /// The Connector is there, turned off.
    Off,
    /// The Connector is in none of its profiles, or there is no such browser.
    Missing,
    /// No graphical session of this user here.
    NoSession,
    /// It closed, and did not start again (`restart`).
    Closed(String),
    /// The system refused.
    Failed(String),
}

impl Not {
    /// The word the window, the popup and `bascule renew` know.
    pub fn word(&self) -> &'static str {
        match self {
            Not::Off => "connector",
            Not::Missing => "missing",
            Not::NoSession => "no_session",
            Not::Closed(_) => "closed",
            Not::Failed(_) => "start",
        }
    }

    /// What the system said, when it said something.
    pub fn said(&self) -> Option<&str> {
        match self {
            Not::Failed(e) | Not::Closed(e) => Some(e),
            _ => None,
        }
    }
}

// ---- the Connector in the browser's profiles --------------------------------------------------

/// An extension in one of the browser's profiles.
struct Installed {
    /// The name of the profile's folder.
    profile: String,
    /// Chrome runs it at its next start.
    on: bool,
    /// It would, were Developer mode on.
    developer: bool,
}

/// The profiles of the user data folder `root` that have the extension `id`, the one used last first. From
/// their preference files, read only for that; unreadable ones count as profiles without it.
fn installed(root: &Path, id: &str) -> Vec<Installed> {
    let json =
        |p: PathBuf| -> Option<Value> { serde_json::from_slice(&std::fs::read(p).ok()?).ok() };
    let mut out = vec![];
    for d in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let Some(name) = d.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if matches!(name.as_str(), "System Profile" | "Guest Profile") {
            continue;
        }
        let files: Vec<Value> = ["Preferences", "Secure Preferences"]
            .iter()
            .filter_map(|f| json(d.path().join(f)))
            .collect();
        // Developer mode is said in one file, the extension in either.
        let developer = files.iter().find_map(|v| {
            v.pointer("/extensions/ui/developer_mode")
                .and_then(Value::as_bool)
        });
        let entry = files.iter().find_map(|v| {
            v.pointer("/extensions/settings")
                .and_then(|s| s.get(id))
                .filter(|e| e.is_object())
        });
        if let Some(e) = entry {
            out.push(Installed {
                profile: name,
                on: enabled(e, developer),
                developer: enabled(e, Some(true)) && !enabled(e, developer),
            });
        }
    }
    let last = json(root.join("Local State"))
        .and_then(|v| v.pointer("/profile/last_used")?.as_str().map(String::from));
    out.sort_by_key(|i| (Some(&i.profile) != last.as_ref(), i.profile.clone()));
    out
}

/// The profiles that have an extension, and whether it is on there, the one used last first.
pub(crate) fn profiles_with(root: &Path, id: &str) -> Vec<(String, bool)> {
    let all = installed(root, id).into_iter();
    all.map(|i| (i.profile, i.on)).collect()
}

/// The profiles that have a window, as the browser's own `Local State` says.
fn open_in(state: &Value) -> Vec<&str> {
    let open = state.pointer("/profile/last_active_profiles");
    let open = open.and_then(Value::as_array).into_iter().flatten();
    open.filter_map(Value::as_str).collect()
}

pub(crate) fn profiles_open(root: &Path) -> Vec<String> {
    let text = std::fs::read(root.join("Local State")).unwrap_or_default();
    let state: Value = serde_json::from_slice(&text).unwrap_or_default();
    open_in(&state).into_iter().map(String::from).collect()
}

/// The Connector in the profiles of the user data folder `root`: on in the profile used last when several
/// have it, else in the first one.
fn connector_in(root: &Path) -> Connector {
    let all = profiles_with(root, EXTENSION_ID);
    match all.iter().find(|(_, on)| *on) {
        Some((n, _)) => Connector::On(n.clone()),
        None if all.is_empty() => Connector::Missing,
        None => Connector::Off,
    }
}

/// Whether the Connector is stopped in the browser `b` because Developer mode was turned off there: Chrome
/// only runs an extension loaded from a folder while it is on, stops it at once, and starts it again as
/// soon as it is on again (seen with Chrome 159).
pub fn developer_off(b: &Browser, home: &Path) -> bool {
    let all = root(b, home).map(|r| installed(&r, EXTENSION_ID));
    all.is_some_and(|all| all.iter().any(|i| i.developer) && !all.iter().any(|i| i.on))
}

/// Whether Chrome runs the extension at its next start, from its entry in the preferences. Seen with
/// Chrome 159: `disable_reasons` lists why it is off (a number before); 4 is a reload under way, over at
/// the next start, and 1 << 24 the Developer mode off, over once it is on again; an extension loaded
/// from a folder (`location` 4) does not run while it is off.
fn enabled(entry: &Value, developer: Option<bool>) -> bool {
    const RELOAD: i64 = 1 << 2;
    const NOT_DEVELOPER: i64 = 1 << 24;
    let reasons: i64 = match entry.get("disable_reasons") {
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_i64).fold(0, |x, r| x | r),
        Some(v) => v.as_i64().unwrap_or(0),
        None => 0,
    };
    let unpacked = entry.get("location").and_then(Value::as_i64) == Some(4);
    let off_state = entry.get("state").and_then(Value::as_i64) == Some(0) && reasons == 0;
    reasons & !(RELOAD | NOT_DEVELOPER) == 0
        && !off_state
        && !(unpacked && developer == Some(false))
        && (unpacked || reasons & NOT_DEVELOPER == 0)
}

/// The browser's folder of profiles, where the system and its packaging put it.
pub(crate) fn data_dir(b: &Browser, home: &Path) -> Option<PathBuf> {
    let family = b.family();
    if cfg!(windows) {
        let local = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Local"));
        let dir = match family {
            "chrome" => local.join("Google").join("Chrome"),
            "edge" => local.join("Microsoft").join("Edge"),
            "brave" => local.join("BraveSoftware").join("Brave-Browser"),
            "chromium" => local.join("Chromium"),
            "vivaldi" => local.join("Vivaldi"),
            _ => return None,
        };
        return Some(dir.join("User Data"));
    }
    if cfg!(target_os = "macos") {
        let sup = home.join("Library").join("Application Support");
        return Some(match family {
            "chrome" => sup.join("Google/Chrome"),
            "edge" => sup.join("Microsoft Edge"),
            "brave" => sup.join("BraveSoftware/Brave-Browser"),
            "chromium" => sup.join("Chromium"),
            "vivaldi" => sup.join("Vivaldi"),
            _ => return None,
        });
    }
    let app = crate::flatpak::APPS.iter().find(|a| a.family == family)?;
    Some(if b.id.ends_with("-flatpak") {
        home.join(".var/app")
            .join(app.id)
            .join("config")
            .join(app.conf)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"))
            .join(app.conf)
    })
}

// ---- the command that opens it -----------------------------------------------------------------

/// What has the browser, closed a moment ago, open the windows it had (seen with Chrome 159). Chrome's own
/// restart notes one word in its folder, which brings them all back, those of web apps too, in each profile
/// that was open; the same is done here. Where that cannot be, its options bring back the tabs of one profile (of
/// several, it would show its choice of a profile and none of them).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn windows_back(root: &Path) -> Vec<String> {
    let file = root.join("Local State");
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    let state: Value = serde_json::from_str(&text).unwrap_or_default();
    let open = open_in(&state);
    let (no, yes) = (
        r#""was":{"restarted":false}"#,
        r#""was":{"restarted":true}"#,
    );
    if !open.is_empty() && text.matches(no).count() == 1 {
        let marked = text.replacen(no, yes, 1);
        if crate::store::atomic_write_text(&file, &marked, 0o600).is_ok() {
            return vec![];
        }
    }
    let last = state.pointer("/profile/last_used").and_then(Value::as_str);
    let profile = open.first().copied().or(last);
    let profile = profile.map(|p| format!("--profile-directory={p}"));
    let restore = "--restore-last-session".to_string();
    profile.into_iter().chain([restore]).collect()
}

/// The folder of profiles a browser's arguments name, when they name one. Chrome writes its command line over with
/// spaces between the words (`a11y::words`): one that has some in its name is put together again. An error when
/// none is there by that name: it is not known where this browser runs.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn folder_named(args: &[String]) -> Result<Option<PathBuf>> {
    let option = |a: &String| Some(a.strip_prefix("--user-data-dir=")?.to_string());
    let Some((i, first)) = (args.iter().enumerate()).find_map(|(i, a)| Some((i, option(a)?)))
    else {
        return Ok(None);
    };
    let more = args[i + 1..].iter().scan(first.clone(), |name, w| {
        *name += &format!(" {w}");
        Some(name.clone())
    });
    std::iter::once(first)
        .chain(more)
        .map(PathBuf::from)
        .find(|d| d.is_dir())
        .map(Some)
        .context("the browser cannot be closed: its folder is not known")
}

/// Another window of the browser, on `page`.
fn window(profile: &str, page: &str) -> [String; 3] {
    [
        format!("--profile-directory={profile}"),
        "--new-window".into(),
        page.into(),
    ]
}

/// How long a page may take to be handed over to the browser that runs.
const HANDED: Duration = Duration::from_secs(12);

/// The browser runs and does not answer.
#[derive(Clone, Copy, Debug)]
struct Stuck;

impl std::fmt::Display for Stuck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the browser did not answer in time")
    }
}

impl std::error::Error for Stuck {}

/// Have the browser that runs open something: its program, started once more, hands it over and ends at once.
/// Without an answer for 20 seconds, that second start ends the browser and takes its place, all its windows lost
/// (Chrome's own rule, for one that is stuck): ours is ended, with all it started, before.
fn hand_over(b: &Browser, root: &Path, args: &[String]) -> Result<()> {
    // There the second start does not wait for one that seems stuck: it asks them whether to end it, or ends it when it
    // has no window.
    #[cfg(windows)]
    if !start::answers(root) {
        return Err(Stuck.into());
    }
    let before = crate::place::main_process(b, root);
    // It closed at that very moment, and ours is the browser now: that one is not ended either.
    let took_over = |ours: u32| match before {
        Some(pid) => crate::place::main_process(b, root) != Some(pid),
        None => crate::a11y::has_a_window(ours),
    };
    bounded(start::once_more(b, args)?, HANDED, took_over)
}

fn bounded(
    mut c: std::process::Command,
    within: Duration,
    took_over: impl Fn(u32) -> bool,
) -> Result<()> {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut c, 0);
    let mut child = crate::platform::detach(&mut c)
        .spawn()
        .context("start the browser")?;
    let id = child.id();
    #[cfg(unix)]
    let group = id as libc::pid_t;
    // Its launcher may end before what it started.
    #[cfg(unix)]
    let left = || unsafe { libc::killpg(group, 0) } == 0;
    #[cfg(not(unix))]
    let left = || false;
    let mut over = |within: Duration| {
        let start = std::time::Instant::now();
        loop {
            if child.try_wait().is_ok_and(|how| how.is_some()) && !left() {
                return true;
            }
            if start.elapsed() >= within {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    if over(within) {
        return Ok(());
    }
    if took_over(id) {
        // Whoever starts a program is told of its end.
        let _ = std::thread::Builder::new().spawn(move || child.wait());
        return Ok(());
    }
    // SAFETY: a signal to the group of processes made above, one of which is still there.
    #[cfg(unix)]
    for signal in [libc::SIGTERM, libc::SIGKILL] {
        unsafe { libc::killpg(group, signal) };
        if over(Duration::from_secs(5)) {
            break;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = child.kill();
        let _ = child.wait();
    }
    Err(Stuck.into())
}

/// Have the browser open something, whether it runs or not.
fn launch(b: &Browser, home: &Path, args: &[String]) -> Result<()> {
    match root(b, home).filter(|r| crate::place::runs(b, r)) {
        Some(r) => hand_over(b, &r, args),
        None => start::open(b, args),
    }
}

#[cfg(target_os = "linux")]
mod start {
    use super::*;
    use crate::launcher::{self, Places};
    use std::process::Command;

    /// The person's own command for the browser, with these arguments last.
    pub fn command(b: &Browser, args: &[String]) -> Vec<String> {
        launcher::command(&launcher::exec(&Places::here(), b), args)
    }

    pub fn open(b: &Browser, args: &[String]) -> Result<()> {
        run(command(b, args), &session_env().unwrap_or_default())
    }

    /// The same command, for the browser that runs (`hand_over`).
    pub fn once_more(b: &Browser, args: &[String]) -> Result<Command> {
        let argv = command(b, args);
        let (program, args) = argv.split_first().context("no command")?;
        let mut c = crate::platform::apart(program);
        c.args(args).envs(session_env().unwrap_or_default());
        Ok(c)
    }

    /// The process `pid`, as long as it is this one: when it started.
    pub fn born(pid: u32) -> Option<String> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // Its name, in brackets, can hold anything.
        let mut rest = stat.rsplit_once(')')?.1.split_whitespace();
        // Ended, and its parent has not looked.
        if matches!(rest.next()?, "Z" | "X") {
            return None;
        }
        rest.nth(18).map(str::to_string)
    }

    /// Close the browser `pid`. The folder of profiles it ran on, and the option that names it when it is not the
    /// usual one.
    pub fn close(b: &Browser, home: &Path, pid: u32) -> Result<(Option<PathBuf>, Vec<String>)> {
        let me = born(pid).context("the browser is closed")?;
        let (_, args) = crate::a11y::command_of(pid).context("the browser is closed")?;
        let named = folder_named(&args)?;
        let option = |d: &PathBuf| format!("--user-data-dir={}", d.display());
        let more: Vec<String> = named.iter().map(option).collect();
        let root = named.or(root(b, home));
        // As the system asks it when the session ends: it keeps its windows, and goes. Once: asked again, it
        // would end without keeping them.
        // SAFETY: a number and a signal.
        if unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) } != 0 {
            anyhow::bail!("the browser cannot be closed");
        }
        let start = std::time::Instant::now();
        while born(pid).as_ref() == Some(&me) {
            if start.elapsed() > Duration::from_secs(60) {
                anyhow::bail!("the browser is still open");
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok((root, more))
    }

    /// Start it again on that folder, with the windows it had. Done once it runs: what is asked to start it may take
    /// the command, and nothing come of it.
    pub fn again(
        b: &Browser,
        root: Option<PathBuf>,
        mut more: Vec<String>,
        env: &[(String, String)],
    ) -> Result<()> {
        more.extend(root.as_deref().map(windows_back).unwrap_or_default());
        let gone = "the browser did not start again";
        run(command(b, &more), env).context(gone)?;
        let runs = || root.as_ref().is_none_or(|r| crate::place::runs(b, r));
        let start = std::time::Instant::now();
        while !runs() {
            if start.elapsed() > Duration::from_secs(60) {
                anyhow::bail!(gone);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(())
    }

    /// `systemd-run` for the browser, in a unit of its own: an update restarts the service, and systemd ends all that
    /// runs in the service's. When the session ends, `KillMode=process` asks its main process alone to quit, which
    /// keeps its windows; and when that one ends by itself, nothing else does: Chrome's own « Relaunch » starts the
    /// next one first, and a launcher may start it and be done.
    pub(super) fn unit(name: &str) -> Command {
        let mut c = Command::new("systemd-run");
        c.args(["--user", "--collect", "--quiet", "--unit", name])
            .arg("--description=The browser, opened by Claude Bascule on a click")
            .args(["-p", "KillMode=process"]);
        c
    }

    /// Start the browser with this command, on its own.
    pub fn run(argv: Vec<String>, env: &[(String, String)]) -> Result<()> {
        let name = format!("claude-bascule-browser-{}", crate::observe::now_ms());
        // Out of memory, one of its pages may go without the others.
        for policy in [&["-p", "OOMPolicy=continue"][..], &[]] {
            let mut c = unit(&name);
            c.args(policy);
            for (k, v) in env {
                c.arg(format!("--setenv={k}={v}"));
            }
            // systemd expands `$` in a unit's command line.
            c.arg("--").args(argv.iter().map(|a| a.replace('$', "$$")));
            let done = crate::platform::output_within(&mut c, Duration::from_secs(10));
            if done.is_ok_and(|o| o.status.success()) {
                return Ok(());
            }
        }
        // No systemd: a process group of its own.
        use std::os::unix::process::CommandExt;
        let (program, args) = argv.split_first().context("no command")?;
        let mut c = Command::new(program);
        c.args(args)
            .envs(env.iter().map(|(k, v)| (k, v)))
            .process_group(0);
        crate::platform::detach(&mut c)
            .spawn()
            .map(|_| ())
            .context("start the browser")
    }
}

#[cfg(target_os = "macos")]
mod start {
    use super::*;

    pub fn open(b: &Browser, args: &[String]) -> Result<()> {
        // `<name>.app/Contents/MacOS/<program>`
        let app = b.exe.ancestors().nth(3).context("not an application")?;
        // `-n`: for an application that runs already, `open` leaves the arguments out.
        let mut c = std::process::Command::new("open");
        c.args(["-n", "-a"]).arg(app).arg("--args").args(args);
        crate::platform::output_within(&mut c, Duration::from_secs(20))
            .context("open the browser")?
            .status
            .success()
            .then_some(())
            .context("the browser did not open")
    }

    /// The program itself, for the browser that runs (`hand_over`).
    pub fn once_more(b: &Browser, args: &[String]) -> Result<std::process::Command> {
        let mut c = crate::platform::apart(&b.exe);
        c.args(args);
        Ok(c)
    }
}

#[cfg(windows)]
mod start {
    use super::*;

    pub fn open(b: &Browser, args: &[String]) -> Result<()> {
        crate::platform::detach(&mut once_more(b, args)?)
            .spawn()
            .map(|_| ())
            .context("start the browser")
    }

    /// The same command, for the browser that runs (`hand_over`).
    pub fn once_more(b: &Browser, args: &[String]) -> Result<std::process::Command> {
        let mut c = crate::platform::apart(&b.exe);
        c.args(args);
        Ok(c)
    }

    /// Whether the browser that runs on this folder answers, asked through the window by which its own second start finds
    /// it. One that is not found counts as answering.
    pub fn answers(root: &Path) -> bool {
        use windows::core::{w, HSTRING};
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::*;
        let (class, name) = (w!("Chrome_MessageWindow"), HSTRING::from(root));
        // SAFETY: a message that says nothing, to a window that may have gone meanwhile.
        unsafe {
            let Ok(window) = FindWindowExW(Some(HWND_MESSAGE), None, class, &name) else {
                return true;
            };
            let no = (WPARAM(0), LPARAM(0));
            let r = SendMessageTimeoutW(window, WM_NULL, no.0, no.1, SMTO_ABORTIFHUNG, 5000, None);
            r.0 != 0
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod start {
    use super::*;
    pub fn open(_: &Browser, _: &[String]) -> Result<()> {
        anyhow::bail!("not on this system")
    }
    pub fn once_more(_: &Browser, _: &[String]) -> Result<std::process::Command> {
        anyhow::bail!("not on this system")
    }
}

// ---- looking and acting ------------------------------------------------------------------------

/// What a graphical program needs from the session it opens in: the desktop's variables of now, else
/// this program's. None without a display or a desktop: Chrome chooses from `XDG_CURRENT_DESKTOP`
/// the keyring its cookies are encrypted with, and drops those it cannot read.
#[cfg(target_os = "linux")]
pub(crate) fn session_env() -> Option<Vec<(String, String)>> {
    let mut env = crate::platform::desktop_env();
    env.retain(|(_, v)| !v.is_empty());
    let ours = crate::platform::DESKTOP.iter().chain(&["XDG_RUNTIME_DIR"]);
    for k in ours {
        let known = env.iter().any(|(n, _)| n == k);
        let v = std::env::var(k).ok().filter(|v| !known && !v.is_empty());
        env.extend(v.map(|v| (k.to_string(), v)));
    }
    let has = |k: &str| env.iter().any(|(n, _)| n == k);
    let shown = has("DISPLAY") || has("WAYLAND_DISPLAY");
    (shown && has("XDG_CURRENT_DESKTOP")).then_some(env)
}

/// The browser to open, and the Connector in it: the one chosen in the settings; when none is, the
/// first installed one that has the Connector.
fn target(paths: &Paths) -> Option<(Browser, Connector)> {
    let chosen = crate::config::Settings::load(&paths.settings_file())
        .map(|s| s.browser)
        .unwrap_or_default();
    let all = if chosen.is_empty() {
        crate::platform::browsers()
    } else {
        crate::platform::chosen_browser(paths).into_iter().collect()
    };
    let mut best: Option<(Browser, Connector)> = None;
    for b in all {
        let c = root(&b, &paths.home).map_or(Connector::Missing, |r| connector_in(&r));
        let better = matches!(
            (&best, &c),
            (None, _) | (_, Connector::On(_)) | (Some((_, Connector::Missing)), Connector::Off)
        );
        let done = matches!(c, Connector::On(_));
        if better {
            best = Some((b, c));
        }
        if done {
            break;
        }
    }
    best
}

/// The folder of profiles the browser's icon opens: its usual one, unless its launcher names another.
pub(crate) fn root(b: &Browser, home: &Path) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    if let Some(dir) = start::command(b, &[])
        .iter()
        .find_map(|w| w.strip_prefix("--user-data-dir="))
    {
        return Some(PathBuf::from(dir));
    }
    data_dir(b, home)
}

/// Open `page` in a window of its own, in the profile `profile` of the browser that runs. The caller knows
/// that it runs (its Connector answers): a closed one would be started.
pub(crate) fn show(b: &Browser, root: &Path, profile: &str, page: &str) -> Result<()> {
    crate::platform::not_in_a_test()?;
    hand_over(b, root, &window(profile, page))
}

/// Open `page` as the browser's own icon would, whether it runs or not.
pub(crate) fn open_page(b: &Browser, home: &Path, page: &str) -> Result<()> {
    crate::platform::not_in_a_test()?;
    launch(b, home, &[page.to_string()])
}

/// Open the browser on the Connector's page, in the profile that has it. One that runs only opens that
/// window, which wakes the Connector.
pub fn open(paths: &Paths) -> std::result::Result<(), Not> {
    crate::platform::not_in_a_test().map_err(|e| Not::Failed(e.to_string()))?;
    let (b, profile) = match target(paths) {
        Some((b, Connector::On(p))) => (b, p),
        Some((_, Connector::Off)) => return Err(Not::Off),
        Some((_, Connector::Missing)) | None => return Err(Not::Missing),
    };
    #[cfg(target_os = "linux")]
    session_env().ok_or(Not::NoSession)?;
    let args = [
        format!("--profile-directory={profile}"),
        format!("--app={}", page()),
    ];
    match launch(&b, &paths.home, &args) {
        // The sign-in waits for it, as for one that takes its time to start. By hand, Claude Code would have its page
        // opened by one more start, which nobody ends in time.
        Err(e) if e.is::<Stuck>() => Ok(()),
        r => r.map_err(|e| Not::Failed(format!("{e:#}"))),
    }
}

/// This run of a browser, whatever its number becomes afterwards.
pub fn run_of(pid: u32) -> Option<String> {
    #[cfg(target_os = "linux")]
    return Some(format!("{pid}:{}", start::born(pid)?));
    #[cfg(not(target_os = "linux"))]
    Some(pid.to_string())
}

/// Whether this run of a browser (`run_of`) goes on.
pub fn still(run: &str) -> bool {
    let pid = run.split(':').next().and_then(|p| p.parse().ok());
    pid.and_then(run_of).as_deref() == Some(run)
}

/// The browser a process is, by its program (Linux: `web::WebHub::browser_pid`).
pub fn of_process(pid: Option<u32>) -> Option<Browser> {
    #[cfg(target_os = "linux")]
    {
        let (program, _) = crate::a11y::command_of(pid?)?;
        let all = crate::platform::browsers();
        all.into_iter()
            .find(|b| crate::a11y::is_program_of(&program, b))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        None
    }
}

/// Close the browser whose process is `pid` and start it again through the user's own launcher, with its
/// windows: it then joins the desktop's accessibility bus (`a11y.rs`). On their click only: private windows
/// and what is being typed in a page are lost. Over once it runs again.
pub fn restart(paths: &Paths, pid: Option<u32>) -> std::result::Result<(), Not> {
    crate::platform::not_in_a_test().map_err(|e| Not::Failed(e.to_string()))?;
    #[cfg(target_os = "linux")]
    {
        let (Some(pid), Some(b)) = (pid, of_process(pid)) else {
            return Err(Not::Missing);
        };
        let env = session_env().ok_or(Not::NoSession)?;
        let closed = start::close(&b, &paths.home, pid);
        let (root, more) = closed.map_err(|e| Not::Failed(format!("{e:#}")))?;
        start::again(&b, root, more, &env).map_err(|e| Not::Closed(format!("{e:#}")))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (paths, pid);
        Err(Not::Failed("nothing to restart on this system".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn profiles(tag: &str) -> Tmp {
        let root =
            std::env::temp_dir().join(format!("bascule-opener-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Tmp(root)
    }

    fn profile(root: &Path, name: &str, file: &str, v: Value) {
        std::fs::create_dir_all(root.join(name)).unwrap();
        std::fs::write(root.join(name).join(file), v.to_string()).unwrap();
    }

    fn with_connector(entry: Value, developer: bool) -> Value {
        json!({"extensions": {"ui": {"developer_mode": developer},
            "settings": {"aaaa": {"location": 1}, EXTENSION_ID: entry}}})
    }

    /// The browser is stuck, and its program, started once more, waits for it, behind a launcher that is done.
    #[test]
    fn a_second_start_goes_before_it_ends_the_browser() {
        let t = profiles("hand-over");
        let program = |unix: &str, windows: &str| {
            let (shell, option, line) = if cfg!(windows) {
                ("cmd", "/c", windows)
            } else {
                ("sh", "-c", unix)
            };
            let mut c = std::process::Command::new(shell);
            c.arg(option).arg(line).current_dir(&t.0);
            c
        };
        let soon = Duration::from_millis(600);
        bounded(program("exit 0", "exit 0"), Duration::from_secs(20), |_| {
            false
        })
        .unwrap();
        let start = std::time::Instant::now();
        let waits = || program("sleep 20 & echo $! > waits", "ping -n 20 127.0.0.1");
        let e = bounded(waits(), soon, |_| false).unwrap_err().to_string();
        assert!(e.contains("did not answer") && start.elapsed() < Duration::from_secs(8));
        assert!(start.elapsed() >= soon);
        #[cfg(unix)]
        let runs = || {
            let pid = std::fs::read_to_string(t.0.join("waits")).unwrap();
            crate::platform::pid_alive(pid.trim().parse().unwrap())
        };
        #[cfg(target_os = "linux")]
        assert!(!runs(), "it is over");
        // The one it was for has closed, and it is the browser now.
        bounded(waits(), soon, |_| true).unwrap();
        #[cfg(unix)]
        assert!(runs(), "it is left alone");
        // Chrome's own time, less a margin: it begins once the program has started.
        assert!(HANDED + Duration::from_secs(5) < Duration::from_secs(20));
    }

    #[test]
    fn the_connector_is_found_in_the_profiles() {
        let t = profiles("find");
        assert_eq!(connector_in(&t.0), Connector::Missing);
        profile(&t.0, "Default", "Preferences", json!({"extensions": {}}));
        std::fs::write(t.0.join("First Run"), "").unwrap();
        profile(&t.0, "Broken", "Preferences", json!(null));
        std::fs::write(t.0.join("Broken/Preferences"), "{").unwrap();
        assert_eq!(connector_in(&t.0), Connector::Missing);
        // What Chrome 159 writes for an extension loaded from a folder.
        let on = json!({"location": 4, "disable_reasons": [], "path": "/x", "creation_flags": 38});
        profile(
            &t.0,
            "Profile 2",
            "Preferences",
            with_connector(on.clone(), true),
        );
        assert_eq!(connector_in(&t.0), Connector::On("Profile 2".into()));
        // Windows and macOS keep the extensions in the other file.
        profile(
            &t.0,
            "Profile 1",
            "Secure Preferences",
            json!({"extensions": {"settings": {EXTENSION_ID: on}}}),
        );
        profile(
            &t.0,
            "Profile 1",
            "Preferences",
            json!({"extensions": {"ui": {"developer_mode": true}}}),
        );
        assert_eq!(connector_in(&t.0), Connector::On("Profile 1".into()));
        // In both: the one used last.
        std::fs::write(
            t.0.join("Local State"),
            json!({"profile": {"last_used": "Profile 2"}}).to_string(),
        )
        .unwrap();
        assert_eq!(connector_in(&t.0), Connector::On("Profile 2".into()));
    }

    #[test]
    fn a_connector_turned_off_is_told_apart() {
        for (entry, developer, on) in [
            (json!({"location": 4, "disable_reasons": []}), true, true),
            // A reload was under way; Developer mode is back on: it runs at the next start.
            (json!({"location": 4, "disable_reasons": [4]}), true, true),
            (
                json!({"location": 4, "disable_reasons": [16777216]}),
                true,
                true,
            ),
            (json!({"location": 4, "disable_reasons": []}), false, false),
            (
                json!({"location": 4, "disable_reasons": [4, 16777216]}),
                false,
                false,
            ),
            // Turned off by hand, as a list or as the number of older versions.
            (json!({"location": 4, "disable_reasons": [1]}), true, false),
            (json!({"location": 4, "disable_reasons": 1}), true, false),
            (json!({"location": 4, "state": 0}), true, false),
            // From the store: Developer mode does not matter.
            (json!({"location": 1, "disable_reasons": []}), false, true),
        ] {
            let t = profiles(if on { "on" } else { "off" });
            profile(
                &t.0,
                "Default",
                "Preferences",
                with_connector(entry.clone(), developer),
            );
            let want = if on {
                Connector::On("Default".into())
            } else {
                Connector::Off
            };
            assert_eq!(connector_in(&t.0), want, "{entry} {developer}");
        }
    }

    /// With another mode, systemd ends the browser that Chrome's own « Relaunch » has just started, or that a
    /// launcher started before it was done (seen with systemd 259 and Chrome 159).
    #[cfg(target_os = "linux")]
    #[test]
    fn the_browsers_unit_ends_nothing_that_follows_its_first_process() {
        let c = start::unit("claude-bascule-browser-1");
        let args: Vec<_> = c.get_args().map(|a| a.to_string_lossy()).collect();
        let modes: Vec<_> = args.iter().filter(|a| a.starts_with("KillMode=")).collect();
        assert_eq!(modes, ["KillMode=process"]);
        assert!(!args.iter().any(|a| a == "--scope"), "it is not our child");
    }

    #[test]
    fn a_browser_started_again_has_the_windows_it_had() {
        let t = profiles("windows");
        let file = t.0.join("Local State");
        let state = |open: &str, was: &str| {
            let text = format!(
                r#"{{"os_crypt":{{"key":"k"}},"profile":{{"last_active_profiles":{open},"last_used":"Profile 1"}},{was}"z":1}}"#
            );
            std::fs::write(&file, &text).unwrap();
            text
        };
        let was = r#""was":{"restarted":false},"#;
        // One profile was open, or two: marked as Chrome's own restart does, which opens the windows of web apps
        // again too, and nothing else changes.
        for open in [r#"["Default"]"#, r#"["Default","Profile 1"]"#] {
            let text = state(open, was);
            assert!(windows_back(&t.0).is_empty());
            let marked = text.replace("false", "true");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), marked);
        }
        // A Chrome that writes it otherwise: the first of them, not the choice of a profile it shows when there are
        // several.
        let text = state(r#"["Default","Profile 1"]"#, "");
        let one = ["--profile-directory=Default", "--restore-last-session"];
        assert_eq!(windows_back(&t.0), one);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        // Nothing is known of them.
        state("[]", was);
        assert_eq!(windows_back(&t.0)[0], "--profile-directory=Profile 1");
        std::fs::remove_file(&file).unwrap();
        assert_eq!(windows_back(&t.0), ["--restore-last-session"]);
    }

    #[test]
    fn the_folder_a_browser_runs_on_may_have_spaces_in_its_name() {
        let t = profiles("Chrome of mine");
        let dir = t.0.display().to_string();
        let args = |line: &str| -> Vec<String> { line.split(' ').map(String::from).collect() };
        // As Chrome writes its command line over: spaces between the words.
        let line = format!("--no-first-run --user-data-dir={dir} --flag about:blank");
        assert!(args(&line).len() > 4);
        assert_eq!(folder_named(&args(&line)).unwrap(), Some(t.0.clone()));
        let whole = [format!("--user-data-dir={dir}"), "--flag".into()];
        assert_eq!(folder_named(&whole).unwrap(), Some(t.0.clone()));
        assert_eq!(folder_named(&args("--flag about:blank")).unwrap(), None);
        // Not known: it is not closed.
        assert!(folder_named(&args("--user-data-dir=/gone away --flag")).is_err());
    }

    #[test]
    fn a_connector_stopped_with_developer_mode_is_known() {
        // As Chrome 159 writes it.
        let stopped = json!({"location": 4, "disable_reasons": [16777216]});
        for (entry, developer, off) in [
            (stopped.clone(), false, true),
            (stopped, true, false),
            (json!({"location": 4, "disable_reasons": []}), true, false),
            // Turned off by hand; from the store.
            (json!({"location": 4, "disable_reasons": [1]}), false, false),
            (json!({"location": 1, "disable_reasons": []}), false, false),
        ] {
            let t = profiles("developer");
            profile(
                &t.0,
                "Default",
                "Preferences",
                with_connector(entry, developer),
            );
            let all = installed(&t.0, EXTENSION_ID);
            assert_eq!(all[0].developer, off);
            assert!(profiles_with(&t.0, "aaaa").iter().all(|(_, on)| *on));
        }
    }
}
