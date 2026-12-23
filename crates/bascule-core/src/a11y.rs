//! Driving the Claude in Chrome extension through the system's accessibility, like a screen
//! reader: no Chrome security prompt is involved, so it runs unattended on the user's own browser
//! session.
//!
//! - Linux (AT-SPI, `a11y_linux.py`): Chrome joins the desktop's accessibility bus only when it
//!   starts with its accessibility on. Claude Bascule prepares the browsers' launchers by itself
//!   (`prepare`: the user's own launcher overrides start the browser with
//!   `ACCESSIBILITY_ENABLED=1` and `--force-renderer-accessibility`; the session's accessibility is
//!   turned on, without any screen reader); Chrome is never restarted. A Chrome on the bus that
//!   started without the flag gets its pages' accessibility at the move (the helper reads its
//!   windows' attributes, as Orca does, which makes Chrome turn it on).
//! - Windows (UI Automation, `a11y_win.rs`): nothing to prepare.
//! - macOS (Accessibility API, `a11y_mac.rs`): the user allows Claude Bascule in System Settings
//!   → Privacy & Security → Accessibility.
//!
//! Windows and macOS take the steps of `a11y_flow.rs`; the Linux helper takes the same ones.

// Compiled everywhere so its tests run on every system; Linux runs the Python helper instead.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
#[path = "a11y_flow.rs"]
mod flow;
#[cfg(target_os = "macos")]
#[path = "a11y_mac.rs"]
mod mac;
#[cfg(windows)]
#[path = "a11y_win.rs"]
mod win;

pub(crate) use flow::{names, Named, CHANGES, FOLLOW, LEFT, NOBODY, UNNAMED};
pub use flow::{Moved, Pages, Who};

#[cfg(target_os = "linux")]
use anyhow::Context;
use anyhow::Result;
#[cfg(target_os = "linux")]
use serde_json::Value;

#[cfg(target_os = "linux")]
const SCRIPT: &str = include_str!("a11y_linux.py");
#[cfg(target_os = "linux")]
pub(crate) const FLAG: &str = "--force-renderer-accessibility";
/// Chromium joins the desktop's accessibility bus at start when this is in its environment
/// (`ui/accessibility/platform/atk_util_auralinux.cc`, `ShouldEnableAccessibility`), whatever the
/// desktop's own setting says; the flag alone does not make it join.
#[cfg(target_os = "linux")]
pub(crate) const ENV: &str = "ACCESSIBILITY_ENABLED=1";
/// The first line of the launcher overrides Claude Bascule writes.
#[cfg(target_os = "linux")]
const MARK: &str = "# Claude Bascule: starts the browser with its accessibility on, for Claude in Chrome (Settings > Browser).";
/// Desktop entries of Chromium-based browsers that get the flag.
#[cfg(target_os = "linux")]
const ENTRIES: &[&str] = &[
    "google-chrome.desktop",
    "google-chrome-beta.desktop",
    "chromium.desktop",
    "chromium-browser.desktop",
    "brave-browser.desktop",
    "microsoft-edge.desktop",
    "vivaldi-stable.desktop",
    "com.google.Chrome.desktop",
    "org.chromium.Chromium.desktop",
    "com.brave.Browser.desktop",
    "com.microsoft.Edge.desktop",
    "com.vivaldi.Vivaldi.desktop",
];

/// How long the user has to sign in to claude.ai when Claude in Chrome's sign-in needs it.
pub const LOGIN_SECS: u64 = 600;

/// Run the AT-SPI helper with a deadline: a desktop accessibility bus that stops answering must
/// not leave helpers piling up. Its progress lines (`{"stage": ...}`) go to `on_stage` as they
/// come; a stage may extend the deadline (`extend` gives the new one from now).
#[cfg(target_os = "linux")]
fn run(
    args: &[&str],
    env: &[(&str, String)],
    deadline: std::time::Duration,
    mut on_stage: impl FnMut(&str) -> Option<std::time::Duration>,
) -> Result<Value> {
    use std::io::{BufRead, Write};
    let mut cmd = std::process::Command::new("python3");
    cmd.envs(env.iter().map(|(k, v)| (k, v)));
    let mut child = cmd
        .arg("-I")
        .arg("-")
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(if std::env::var_os("BASCULE_A11Y_DEBUG").is_some() {
            std::process::Stdio::inherit()
        } else {
            std::process::Stdio::null()
        })
        .spawn()
        .context("python3 is needed to drive Chrome's accessibility")?;
    child
        .stdin
        .take()
        .context("stdin")?
        .write_all(SCRIPT.as_bytes())?;
    let out = child.stdout.take().context("stdout")?;
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(out).lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut until = std::time::Instant::now() + deadline;
    let mut last: Option<Value> = None;
    loop {
        match rx.recv_timeout(std::time::Duration::from_millis(200)) {
            Ok(line) => {
                let Ok(v) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if let Some(stage) = v.get("stage").and_then(Value::as_str) {
                    if let Some(more) = on_stage(stage) {
                        until = std::time::Instant::now() + more;
                    }
                } else {
                    last = Some(v);
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
        if std::time::Instant::now() > until {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("the desktop's accessibility did not answer in time");
        }
    }
    let _ = child.wait();
    last.context("no answer from the accessibility helper")
}

/// "unsupported", "off" (not prepared), "restart" (prepared, but the running browser is not on
/// the desktop's accessibility bus: it started without its accessibility, or the bus is gone; it
/// is reachable again from its next start), "permission" (macOS: the user has not allowed Claude
/// Bascule to use the accessibility), "ready". Read from the launchers, the browsers' processes
/// and the permission; on Linux, whether a browser is on the bus is asked only when the browsers'
/// processes change, and every 10 minutes (the applications on the bus, never a browser's tree:
/// a periodic walk over a big browser can wedge the accessibility bus).
pub fn state() -> String {
    #[cfg(windows)]
    return "ready".into();
    #[cfg(target_os = "macos")]
    return if mac::trusted() {
        "ready"
    } else {
        "permission"
    }
    .into();
    #[cfg(target_os = "linux")]
    {
        use crate::sync::Mutex;
        use std::time::{Duration, Instant};
        // The browsers' processes, since when they are these, the last answer and when it came.
        type Seen = (Vec<u32>, Instant, String, Instant);
        static SEEN: Mutex<Option<Seen>> = Mutex::new(None);
        if !prepared() {
            return "off".into();
        }
        let pids = browser_pids();
        if pids.is_empty() {
            return "ready".into();
        }
        let mut since = Instant::now();
        if let Some((seen, first, st, at)) = SEEN.lock().unwrap().as_ref() {
            if *seen == pids {
                // A browser that has just started joins the bus a moment later: until it is there it
                // is asked again soon.
                let young = st != "ready" && first.elapsed() < Duration::from_secs(180);
                if at.elapsed() < Duration::from_secs(if young { 3 } else { 600 }) {
                    return st.clone();
                }
                since = *first;
            }
        }
        let st = match on_bus(&[]) {
            Some(true) => "ready",
            Some(false) => "restart",
            // The helper cannot run (no python3 or GLib bindings).
            None => "unsupported",
        }
        .to_string();
        *SEEN.lock().unwrap() = Some((pids, since, st.clone(), Instant::now()));
        st
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    "unsupported".into()
}

/// Linux: whether a browser of this family (`platform::Browser::family`) runs. Elsewhere it is not
/// looked at: None.
pub fn browser_open(family: &str) -> Option<bool> {
    #[cfg(target_os = "linux")]
    return Some(
        browsers_running()
            .iter()
            .any(|(pid, cmd)| is_of(&cmd[0], family) && of_the_person(*pid, cmd)),
    );
    #[cfg(not(target_os = "linux"))]
    {
        let _ = family;
        None
    }
}

/// Whether a browser's program (its path) is of this family: Chrome's is `chrome` in each package, and
/// so is Chromium's in some.
#[cfg(target_os = "linux")]
fn is_of(program: &str, family: &str) -> bool {
    let p = program.to_lowercase();
    match family {
        "chrome" => p.ends_with("chrome") && !p.contains("chromium"),
        "edge" => p.contains("msedge"),
        other => p.contains(other),
    }
}

/// Whether it is the person's own: a test or a tool runs one with a profile of its own, or without a
/// window, and another user has theirs. They say nothing of the person's.
#[cfg(target_os = "linux")]
fn of_the_person(pid: u32, cmd: &[String]) -> bool {
    let apart = ["--user-data-dir=", "--headless", "--remote-debugging-pipe"];
    let user = |pid: &str| {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        let line = status.lines().find_map(|l| l.strip_prefix("Uid:"))?;
        line.split_whitespace().next().map(str::to_string)
    };
    !cmd.iter().any(|a| apart.iter().any(|o| a.starts_with(o)))
        && user(&pid.to_string()) == user("self")
}

/// The main processes of the Chromium-based browsers running, sorted.
#[cfg(target_os = "linux")]
fn browser_pids() -> Vec<u32> {
    browsers_running().into_iter().map(|(pid, _)| pid).collect()
}

/// The main processes of the Chromium-based browsers running (`main_browser`) and their command lines,
/// the program first; sorted.
#[cfg(target_os = "linux")]
fn browsers_running() -> Vec<(u32, Vec<String>)> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return out;
    };
    for e in dir.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        let Ok(cmd) = std::fs::read(e.path().join("cmdline")) else {
            continue;
        };
        if let Some(words) = main_browser(&cmd) {
            out.push((pid, words));
        }
    }
    out.sort_unstable();
    out
}

/// The words of a process's command line (`/proc/<pid>/cmdline`) when it is a Chromium-based browser's
/// main process: not one of its helpers (`--type=...`), nor a browser some program drives (without a
/// window, or automated), which nobody uses. Chrome writes its own over: one text, its words
/// separated by spaces rather than by NULs (seen with Chrome 159).
#[cfg(target_os = "linux")]
fn main_browser(cmdline: &[u8]) -> Option<Vec<String>> {
    let end = cmdline.iter().rposition(|b| *b != 0)?;
    let text = &cmdline[..=end];
    let between = if text.contains(&0) { 0 } else { b' ' };
    let words: Vec<String> = text
        .split(|b| *b == between)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).to_string())
        .collect();
    let program = matches!(
        words.first()?.rsplit('/').next().unwrap_or(""),
        "chrome"
            | "google-chrome"
            | "chromium"
            | "chromium-browser"
            | "brave"
            | "msedge"
            | "vivaldi-bin"
    );
    let apart = ["--type=", "--headless"];
    let driven = ["--enable-automation", "--remote-debugging-pipe"];
    let helper = words
        .iter()
        .any(|w| apart.iter().any(|a| w.starts_with(a)) || driven.contains(&w.as_str()));
    (program && !helper).then_some(words)
}

/// Linux: whether a Chromium-based browser (only the processes `pids`, when given) is on the
/// desktop's accessibility bus, from the applications listed there. None when it cannot be told
/// (no python3 or GLib bindings, no bus). Elsewhere: None.
pub fn on_bus(pids: &[u32]) -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        let mut env = vec![];
        if !pids.is_empty() {
            let list: Vec<String> = pids.iter().map(u32::to_string).collect();
            env.push(("BASCULE_A11Y_PIDS", list.join(",")));
        }
        // A bus that does not answer counts as no browser on it; no python3 or GLib bindings (its
        // "chrome" is null) as unknown.
        match run(&["bus"], &env, std::time::Duration::from_secs(20), |_| None) {
            Ok(v) => v["chrome"].as_bool(),
            Err(e) => format!("{e:#}").contains("in time").then_some(false),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pids;
        None
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn user_entries() -> std::path::PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| crate::paths::home_dir().join(".local").join("share"))
        .join("applications")
}

/// Linux: whether a browser launcher already starts the browser with its accessibility on (the
/// environment variable and the flag; launchers prepared by Claude Bascule up to 0.16.1 have the
/// flag only, and are prepared again). macOS: whether the user allowed Claude Bascule to use the
/// accessibility. Windows needs nothing.
pub fn prepared() -> bool {
    #[cfg(windows)]
    return true;
    #[cfg(target_os = "macos")]
    return mac::trusted();
    #[cfg(target_os = "linux")]
    {
        ENTRIES.iter().any(|e| {
            std::fs::read_to_string(user_entries().join(e))
                .is_ok_and(|t| t.contains(FLAG) && t.contains(ENV))
        })
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    false
}

/// Linux: turn the session's accessibility on (no screen reader) and have the installed
/// browsers' launchers start them with their accessibility on (`with_access`), in the user's own
/// launcher overrides (`~/.local/share/applications`) and the user's own autostart entries
/// (`~/.config/autostart`), never in the system's: it takes effect when the browser next starts,
/// and the running browser is left alone. An override the user wrote is kept and only gets the
/// additions; one Claude Bascule wrote is written again from the system's launcher. macOS: have the
/// system ask for the Accessibility permission, which puts Claude Bascule on its list (the user allows
/// it there; nothing is changed here). Windows: nothing to do.
pub fn prepare() -> Result<usize> {
    #[cfg(windows)]
    return Ok(0);
    #[cfg(target_os = "macos")]
    {
        if !mac::trusted() {
            mac::ask();
        }
        Ok(0)
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("gsettings")
            .args([
                "set",
                "org.gnome.desktop.interface",
                "toolkit-accessibility",
                "true",
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        let dest = user_entries();
        std::fs::create_dir_all(&dest)?;
        let user_flatpak =
            crate::paths::home_dir().join(".local/share/flatpak/exports/share/applications");
        let system_dirs = [
            std::path::PathBuf::from("/usr/share/applications"),
            std::path::PathBuf::from("/usr/local/share/applications"),
            std::path::PathBuf::from("/var/lib/flatpak/exports/share/applications"),
            user_flatpak,
        ];
        let mut done = 0;
        for e in ENTRIES {
            let app_id = e.trim_end_matches(".desktop");
            let user = dest.join(e);
            let mine = std::fs::read_to_string(&user).ok();
            let system = system_dirs.iter().map(|d| d.join(e)).find(|p| p.is_file());
            // Written by Claude Bascule (marked, or with the flag only: 0.16.1 and before).
            let ours = mine
                .as_deref()
                .is_some_and(|t| t.contains(MARK) || (t.contains(FLAG) && !t.contains(ENV)));
            let (source, mark) = match (&mine, &system) {
                (Some(t), _) if !ours => (t.clone(), false),
                (_, Some(sys)) => match std::fs::read_to_string(sys) {
                    Ok(t) => (t, true),
                    Err(_) => continue,
                },
                (Some(t), None) => (t.clone(), true),
                (None, None) => continue,
            };
            let text = launcher_with_access(&source, app_id, mark);
            // Never through a symlink (a launcher the user links from elsewhere is left alone).
            if mine.as_deref() != Some(text.as_str())
                && crate::store::atomic_write_text(&user, &text, 0o644).is_ok()
            {
                done += 1;
            }
        }
        // Browsers the user starts with the session.
        let autostart = std::env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| crate::paths::home_dir().join(".config"))
            .join("autostart");
        for e in ENTRIES {
            let path = autostart.join(e);
            let Ok(t) = std::fs::read_to_string(&path) else {
                continue;
            };
            let text = launcher_with_access(&t, e.trim_end_matches(".desktop"), false);
            if text != t && crate::store::atomic_write_text(&path, &text, 0o644).is_ok() {
                done += 1;
            }
        }
        let _ = std::process::Command::new("update-desktop-database")
            .arg(&dest)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        if done == 0 && !prepared() {
            anyhow::bail!("no Chromium-based browser launcher found");
        }
        Ok(done)
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    anyhow::bail!("not on this system")
}

/// macOS, when the user asks (« Allow »): show the page of System Settings where they allow Claude
/// Bascule, besides the system's own question (`prepare`), which leads there too. Elsewhere, and once
/// it is allowed, nothing.
pub fn open_settings() -> Result<()> {
    #[cfg(target_os = "macos")]
    if !mac::trusted() {
        // Not through `platform::open_url`, which takes web addresses only: some come from the window.
        let page = "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";
        let opened = std::process::Command::new("open").arg(page).status();
        if !opened.is_ok_and(|s| s.success()) {
            anyhow::bail!(
                "System Settings did not open: look in Privacy & Security, Accessibility"
            );
        }
    }
    Ok(())
}

/// A launcher (desktop entry) whose `Exec=` lines start the browser with its accessibility on,
/// marked as Claude Bascule's when `mark`.
#[cfg(target_os = "linux")]
fn launcher_with_access(text: &str, app_id: &str, mark: bool) -> String {
    let mut lines: Vec<String> = Vec::new();
    if mark {
        lines.push(MARK.to_string());
    }
    lines.extend(
        text.lines()
            .filter(|l| *l != MARK)
            .map(|l| with_access(l, app_id)),
    );
    lines.join("\n") + "\n"
}

/// An `Exec=` line that starts the browser with its accessibility on: `ACCESSIBILITY_ENABLED=1` in
/// its environment (through `env`, or flatpak's `--env=` for a Flatpak app), and the flag after its
/// arguments, whatever wraps its program (`prime-run chrome`), or for a Flatpak app (`flatpak run ...
/// <app id> ...`) right after the app id, among the browser's own arguments. What is already there is
/// kept.
#[cfg(target_os = "linux")]
pub(crate) fn with_access(line: &str, app_id: &str) -> String {
    let Some(rest) = line.strip_prefix("Exec=") else {
        return line.to_string();
    };
    let mut words: Vec<String> = rest.split(' ').map(str::to_string).collect();
    let has = |words: &[String], w: &str| words.iter().any(|x| x == w);
    if words.first().is_some_and(|w| w.ends_with("flatpak")) {
        let Some(i) = words.iter().position(|w| w == app_id) else {
            return line.to_string();
        };
        if !has(&words, FLAG) {
            words.insert(i + 1, FLAG.into());
        }
        let env = format!("--env={ENV}");
        if !has(&words, &env) {
            words.insert(i, env);
        }
        return format!("Exec={}", words.join(" "));
    }
    // `env NAME=value ... program arguments %U`
    let with_env = words
        .first()
        .is_some_and(|w| w == "env" || w.ends_with("/env"));
    if !has(&words, FLAG) {
        let field = words.iter().position(|w| w.starts_with('%') || w == "@@u");
        words.insert(field.unwrap_or(words.len()), FLAG.into());
    }
    if !has(&words, ENV) {
        if with_env {
            words.insert(1, ENV.into());
        } else {
            words.splice(0..0, ["env".to_string(), ENV.to_string()]);
        }
    }
    format!("Exec={}", words.join(" "))
}

/// The browser a move works in.
#[derive(Clone, Debug, Default)]
pub struct Browser {
    /// Its program, which also reopens Claude in Chrome's options (on Linux a Flatpak browser's
    /// command, not the program its process runs). None: any Chromium-based browser.
    pub exe: Option<std::path::PathBuf>,
    /// Arguments given before the page's address when reopening it (tests: their own profile).
    pub args: Vec<String>,
    /// Only these processes (tests); empty: every process of `exe`.
    pub pids: Vec<u32>,
}

/// Whom Claude in Chrome is signed in with. Its options page must be open, and nothing in it is signed out.
pub fn look_cic(email: &str, launcher: Option<&std::path::Path>) -> Result<Who> {
    let browser = Browser {
        exe: launcher.map(std::path::Path::to_path_buf),
        ..Browser::default()
    };
    look_with(&Pages::default(), &browser, email)
}

/// `look_cic` on given pages and browser.
pub fn look_with(pages: &Pages, browser: &Browser, email: &str) -> Result<Who> {
    #[cfg(target_os = "linux")]
    {
        let deadline = std::time::Duration::from_secs(75);
        let v = run(
            &["look", email],
            &helper_env(pages, browser),
            deadline,
            |_| None,
        )?;
        Ok(match v["who"].as_str() {
            Some("mine") => Who::Target,
            Some("other") => Who::Other,
            Some("unnamed") => Who::Unnamed,
            Some("out") => Who::Out,
            _ => anyhow::bail!(
                "{}",
                v["error"]
                    .as_str()
                    .unwrap_or("Claude in Chrome was not read")
            ),
        })
    }
    #[cfg(any(windows, target_os = "macos"))]
    return steps_on(pages, browser, &mut |_| {}, |f| f.look(email));
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = (pages, browser, email);
        anyhow::bail!("not on this system")
    }
}

/// The steps of `a11y_flow.rs` on this system's reader.
#[cfg(any(windows, target_os = "macos"))]
fn steps_on<T>(
    pages: &Pages,
    browser: &Browser,
    on_stage: &mut dyn FnMut(&str),
    steps: impl FnOnce(&mut flow::Flow<Reader>) -> std::result::Result<T, String>,
) -> Result<T> {
    #[cfg(target_os = "macos")]
    if !mac::trusted() {
        anyhow::bail!("Claude Bascule is not allowed to use the accessibility (System Settings, Privacy & Security, Accessibility)");
    }
    #[cfg(windows)]
    let mut desktop = win::Uia::new(browser)?;
    #[cfg(target_os = "macos")]
    let mut desktop = mac::Ax::new(browser);
    let r = steps(&mut flow::Flow {
        d: &mut desktop,
        pages,
        open_options: &mut || open_page(browser, &pages.options),
        on_stage,
    });
    r.map_err(|e| anyhow::anyhow!(e))
}

#[cfg(windows)]
type Reader = win::Uia;
#[cfg(target_os = "macos")]
type Reader = mac::Ax;

/// What the Linux helper is told of the pages and the browser.
#[cfg(target_os = "linux")]
fn helper_env(pages: &Pages, browser: &Browser) -> Vec<(&'static str, String)> {
    let mut env = vec![
        ("BASCULE_A11Y_OPTIONS", pages.options.clone()),
        ("BASCULE_A11Y_CLAUDE", pages.claude.clone()),
    ];
    if let Some(exe) = &browser.exe {
        env.push(("BASCULE_BROWSER", exe.display().to_string()));
    }
    if !browser.args.is_empty() {
        env.push(("BASCULE_BROWSER_ARGS", browser.args.join("\n")));
    }
    if !browser.pids.is_empty() {
        let pids: Vec<String> = browser.pids.iter().map(u32::to_string).collect();
        env.push(("BASCULE_A11Y_PIDS", pids.join(",")));
    }
    env
}

/// claude.ai is on the account: Claude in Chrome goes there by itself, else it is signed out and in again with
/// claude.ai's current session, approving the consent only when the page names `email`. Its options page must
/// be open. When claude.ai turns out to be
/// signed out, `on_stage("sign_in")` is called and the user has `LOGIN_SECS` to sign in there;
/// `on_stage("approving")` follows once they did.
/// `launcher` is the browser's command, used to reopen Claude in Chrome's options. `sign_out` says whether it may
/// be signed out, and is asked right before too: another switch may have come. Else it only follows by itself.
pub fn resign_cic(
    email: &str,
    launcher: Option<&std::path::Path>,
    sign_out: &dyn Fn() -> bool,
    on_stage: impl FnMut(&str),
) -> Result<Moved> {
    let browser = Browser {
        exe: launcher.map(std::path::Path::to_path_buf),
        ..Browser::default()
    };
    let pages = Pages::default();
    resign_with(&pages, &browser, email, LOGIN_SECS, sign_out, on_stage)
}

/// `resign_cic` on given pages and browser (tests point them at fixture pages and their own
/// browser).
pub fn resign_with(
    pages: &Pages,
    browser: &Browser,
    email: &str,
    login_secs: u64,
    sign_out: &dyn Fn() -> bool,
    mut on_stage: impl FnMut(&str),
) -> Result<Moved> {
    #[cfg(target_os = "linux")]
    {
        let login = login_secs.to_string();
        let mut left = false;
        let r = run(
            &[
                "resign",
                email,
                &login,
                if sign_out() { "out" } else { "stay" },
            ],
            &helper_env(pages, browser),
            std::time::Duration::from_secs(150),
            |stage| {
                if stage == "log_out" {
                    // It waits half a second before the press.
                    left = !sign_out();
                    return left.then_some(std::time::Duration::ZERO);
                }
                on_stage(stage);
                (stage == "sign_in").then(|| std::time::Duration::from_secs(login_secs + 90))
            },
        );
        if left {
            anyhow::bail!("{LEFT}");
        }
        let v = r?;
        if v["ok"].as_bool() == Some(true) {
            return Ok(if v["followed"] == true {
                Moved::Followed
            } else {
                Moved::SignedIn
            });
        }
        anyhow::bail!(
            "{}",
            v["error"]
                .as_str()
                .unwrap_or("Claude in Chrome was not moved")
        );
    }
    #[cfg(any(windows, target_os = "macos"))]
    return steps_on(pages, browser, &mut on_stage, |f| {
        f.resign(email, login_secs as f64, sign_out)
    });
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = (pages, browser, email, login_secs, sign_out, &mut on_stage);
        anyhow::bail!("not on this system")
    }
}

/// Press Authorize on Claude Code's consent page for `email` (a sign-in renewal, `renew.rs`):
/// the page is already open, on the account's claude.ai session.
pub fn authorize_code(email: &str, url: &str, launcher: Option<&std::path::Path>) -> Result<()> {
    let browser = Browser {
        exe: launcher.map(std::path::Path::to_path_buf),
        ..Browser::default()
    };
    let pages = Pages {
        state: flow::param(url, "state").map(str::to_string),
        ..Pages::default()
    };
    authorize_with(&pages, &browser, email)
}

/// `authorize_code` on given pages and browser (tests point them at fixture pages and their own
/// browser).
pub fn authorize_with(pages: &Pages, browser: &Browser, email: &str) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        let mut env = vec![("BASCULE_A11Y_CLAUDE", pages.claude.clone())];
        if !browser.pids.is_empty() {
            let pids: Vec<String> = browser.pids.iter().map(u32::to_string).collect();
            env.push(("BASCULE_A11Y_PIDS", pids.join(",")));
        }
        if let Some(state) = &pages.state {
            env.push(("BASCULE_A11Y_STATE", state.clone()));
        }
        let v = run(
            &["authorize", email],
            &env,
            std::time::Duration::from_secs(120),
            |_| None,
        )?;
        if v["ok"].as_bool() == Some(true) {
            return Ok(());
        }
        anyhow::bail!(
            "{}",
            v["error"]
                .as_str()
                .unwrap_or("Claude Code's sign-in was not authorized")
        );
    }
    #[cfg(any(windows, target_os = "macos"))]
    {
        #[cfg(target_os = "macos")]
        if !mac::trusted() {
            anyhow::bail!("Claude Bascule is not allowed to use the accessibility (System Settings, Privacy & Security, Accessibility)");
        }
        #[cfg(windows)]
        let mut desktop = win::Uia::new(browser)?;
        #[cfg(target_os = "macos")]
        let mut desktop = mac::Ax::new(browser);
        let mut open = || false;
        let mut stage = |_: &str| {};
        let r = flow::Flow {
            d: &mut desktop,
            pages,
            open_options: &mut open,
            on_stage: &mut stage,
        }
        .authorize(email);
        r.map_err(|e| anyhow::anyhow!(e))
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = (pages, browser, email);
        anyhow::bail!("not on this system")
    }
}

/// Open a page in a new tab of the running browser.
#[cfg(any(windows, target_os = "macos"))]
fn open_page(browser: &Browser, url: &str) -> bool {
    match &browser.exe {
        Some(exe) => {
            let mut c = std::process::Command::new(exe);
            c.args(&browser.args).arg(url);
            crate::platform::detach(&mut c).spawn().is_ok()
        }
        None => crate::platform::open_in_browser("chrome", url).is_ok(),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn a_browser_is_told_by_its_program() {
        for (program, family) in [
            ("/opt/google/chrome/chrome", "chrome"),
            ("/app/extra/chrome", "chrome"),
            ("/usr/lib64/chromium-browser/chromium-browser", "chromium"),
            ("/app/chromium/chrome", "chromium"),
            ("/opt/brave.com/brave/brave", "brave"),
            ("/opt/microsoft/msedge/msedge", "edge"),
            ("/opt/vivaldi/vivaldi-bin", "vivaldi"),
        ] {
            for other in ["chrome", "chromium", "brave", "edge", "vivaldi"] {
                assert_eq!(is_of(program, other), other == family, "{program} {other}");
            }
        }
    }

    #[test]
    fn a_browser_of_a_test_is_not_the_persons() {
        let me = std::process::id();
        let cmd = |args: &str| -> Vec<String> {
            let line = format!("/opt/google/chrome/chrome {args}");
            line.split_whitespace().map(str::to_string).collect()
        };
        for args in ["", "--restore-last-session https://claude.ai/"] {
            assert!(of_the_person(me, &cmd(args)), "{args}");
        }
        for args in [
            "--headless=new",
            "--user-data-dir=/tmp/throwaway",
            "--remote-debugging-pipe",
        ] {
            assert!(!of_the_person(me, &cmd(args)), "{args}");
        }
        // One that is gone meanwhile is nobody's.
        assert!(!of_the_person(u32::MAX, &cmd("")));
    }

    #[test]
    fn the_launcher_starts_the_browser_with_its_accessibility() {
        assert_eq!(
            with_access("Exec=/usr/bin/google-chrome-stable %U", "google-chrome"),
            "Exec=env ACCESSIBILITY_ENABLED=1 /usr/bin/google-chrome-stable --force-renderer-accessibility %U"
        );
        assert_eq!(
            with_access("Exec=/usr/bin/flatpak run --branch=stable --arch=x86_64 --command=/app/bin/chrome --file-forwarding com.google.Chrome @@u %U @@", "com.google.Chrome"),
            "Exec=/usr/bin/flatpak run --branch=stable --arch=x86_64 --command=/app/bin/chrome --file-forwarding --env=ACCESSIBILITY_ENABLED=1 com.google.Chrome --force-renderer-accessibility @@u %U @@"
        );
        // A launcher that already sets its environment.
        assert_eq!(
            with_access("Exec=env FOO=1 BAR=2 /usr/bin/chromium %U", "chromium"),
            "Exec=env ACCESSIBILITY_ENABLED=1 FOO=1 BAR=2 /usr/bin/chromium --force-renderer-accessibility %U"
        );
        // Prepared up to 0.16.1 (the flag only): gets the environment variable.
        assert_eq!(
            with_access(
                "Exec=/usr/bin/google-chrome-stable --force-renderer-accessibility %U",
                "google-chrome"
            ),
            "Exec=env ACCESSIBILITY_ENABLED=1 /usr/bin/google-chrome-stable --force-renderer-accessibility %U"
        );
        // Already prepared: unchanged.
        let done = "Exec=env ACCESSIBILITY_ENABLED=1 /usr/bin/google-chrome-stable --force-renderer-accessibility %U";
        assert_eq!(with_access(done, "google-chrome"), done);
        assert_eq!(with_access("Name=Chrome", "x"), "Name=Chrome");
        // A Flatpak line without its app id is left as it is.
        assert_eq!(
            with_access("Exec=/usr/bin/flatpak run other.App", "com.google.Chrome"),
            "Exec=/usr/bin/flatpak run other.App"
        );
    }

    #[test]
    fn the_browsers_people_use_are_told_from_the_others() {
        let is = |args: &[&str]| main_browser(args.join("\0").as_bytes()).is_some();
        // Chrome 159 started through google-chrome-stable.
        assert!(is(&[
            "/opt/google/chrome/chrome",
            "--force-renderer-accessibility"
        ]));
        assert!(is(&[
            "/usr/lib64/chromium-browser/chromium-browser",
            "--enable-sync"
        ]));
        assert!(!is(&["/opt/google/chrome/chrome", "--type=renderer"]));
        assert!(!is(&["/opt/google/chrome/chrome", "--headless=new"]));
        assert!(!is(&[
            "/x/chrome",
            "--enable-automation",
            "--user-data-dir=/tmp/p"
        ]));
        assert!(!is(&["/usr/bin/firefox"]));
        // The same once Chrome has written its own title over.
        let own = |line: &str| main_browser(line.as_bytes());
        let words =
            own("/opt/google/chrome/chrome --force-renderer-accessibility --app=x\0\0\0").unwrap();
        assert_eq!(words[1..], ["--force-renderer-accessibility", "--app=x"]);
        assert!(own("/opt/google/chrome/chrome --type=renderer --lang=fr\0\0").is_none());
        assert!(own("").is_none() && own("\0").is_none());
        assert!(!is(&[]));
    }

    #[test]
    fn a_launcher_is_marked_once() {
        let system = "[Desktop Entry]\nName=Google Chrome\nExec=/usr/bin/google-chrome-stable %U\n";
        let once = launcher_with_access(system, "google-chrome", true);
        assert!(once.starts_with(MARK));
        assert!(once.contains("Exec=env ACCESSIBILITY_ENABLED=1 /usr/bin/google-chrome-stable --force-renderer-accessibility %U"));
        assert_eq!(launcher_with_access(&once, "google-chrome", true), once);
        // The user's own launcher gets the additions, not the mark.
        let own = launcher_with_access(system, "google-chrome", false);
        assert!(!own.contains(MARK));
    }
}
