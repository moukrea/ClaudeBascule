//! Driving the Claude in Chrome extension through the system's accessibility, like a screen
//! reader: no Chrome security prompt is involved, so it runs unattended on the user's own browser
//! session.
//!
//! - Linux (AT-SPI, `a11y_linux.py`): Chrome must run with its accessibility on, which Claude
//!   Bascule sets once (Chrome's launcher gets `--force-renderer-accessibility`; the session's
//!   accessibility is turned on, without any screen reader).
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

pub use flow::Pages;

#[cfg(target_os = "linux")]
use anyhow::Context;
use anyhow::Result;
#[cfg(target_os = "linux")]
use serde_json::Value;

#[cfg(target_os = "linux")]
const SCRIPT: &str = include_str!("a11y_linux.py");
#[cfg(target_os = "linux")]
const FLAG: &str = "--force-renderer-accessibility";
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
            anyhow::bail!("the desktop's accessibility did not answer in time (restart Chrome, or log out and in)");
        }
    }
    let _ = child.wait();
    last.context("no answer from the accessibility helper")
}

/// "unsupported", "off" (not prepared), "restart" (prepared, the running browser started without
/// the flag), "permission" (macOS: the user has not allowed Claude Bascule to use the
/// accessibility), "ready". Read from the launchers, the browsers' command lines and the
/// permission only: it never walks a browser's tree (a periodic walk over a big browser can wedge
/// the accessibility bus).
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
        if !prepared() {
            return "off".into();
        }
        let mut running = false;
        let mut flagged = false;
        if let Ok(dir) = std::fs::read_dir("/proc") {
            for e in dir.flatten() {
                let Ok(cmd) = std::fs::read(e.path().join("cmdline")) else {
                    continue;
                };
                let mut parts = cmd.split(|b| *b == 0).filter(|p| !p.is_empty());
                let Some(prog) = parts.next() else { continue };
                let prog = String::from_utf8_lossy(prog);
                let base = prog.rsplit('/').next().unwrap_or("");
                if !matches!(
                    base,
                    "chrome"
                        | "google-chrome"
                        | "chromium"
                        | "chromium-browser"
                        | "brave"
                        | "msedge"
                        | "vivaldi-bin"
                ) {
                    continue;
                }
                // The browser's main process (renderers and helpers carry --type=...).
                let args: Vec<_> = parts.map(String::from_utf8_lossy).collect();
                if args.iter().any(|a| a.starts_with("--type=")) {
                    continue;
                }
                running = true;
                flagged |= args.iter().any(|a| a == FLAG);
            }
        }
        if running && !flagged {
            "restart".into()
        } else {
            "ready".into()
        }
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    "unsupported".into()
}

#[cfg(target_os = "linux")]
fn user_entries() -> std::path::PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| crate::paths::home_dir().join(".local").join("share"))
        .join("applications")
}

/// Linux: whether a browser launcher already carries the flag. macOS: whether the user allowed
/// Claude Bascule to use the accessibility. Windows needs nothing.
pub fn prepared() -> bool {
    #[cfg(windows)]
    return true;
    #[cfg(target_os = "macos")]
    return mac::trusted();
    #[cfg(target_os = "linux")]
    {
        ENTRIES.iter().any(|e| {
            std::fs::read_to_string(user_entries().join(e)).is_ok_and(|t| t.contains(FLAG))
        })
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    false
}

/// Linux: turn the session's accessibility on (no screen reader) and give the installed browsers'
/// launchers the accessibility flag; it takes effect when the browser next starts. macOS: show the
/// system's prompt for the Accessibility permission, then its settings page (the user allows
/// Claude Bascule there; nothing is changed here). Windows: nothing to do.
pub fn prepare() -> Result<usize> {
    #[cfg(windows)]
    return Ok(0);
    #[cfg(target_os = "macos")]
    {
        use std::sync::atomic::{AtomicBool, Ordering};
        static ASKED: AtomicBool = AtomicBool::new(false);
        if mac::trusted() {
            return Ok(0);
        }
        // macOS shows its prompt once per app: later, its settings page opens instead.
        if !ASKED.swap(true, Ordering::SeqCst) {
            mac::ask();
        } else {
            let _ = crate::platform::open_url(
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
            );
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
            .status();
        let dest = user_entries();
        std::fs::create_dir_all(&dest)?;
        let mut done = 0;
        for e in ENTRIES {
            let user_flatpak =
                crate::paths::home_dir().join(".local/share/flatpak/exports/share/applications");
            let system = [
                std::path::PathBuf::from("/usr/share/applications"),
                std::path::PathBuf::from("/usr/local/share/applications"),
                std::path::PathBuf::from("/var/lib/flatpak/exports/share/applications"),
                user_flatpak,
            ]
            .iter()
            .map(|d| d.join(e))
            .find(|p| p.is_file());
            let Some(src) = system else { continue };
            let text = std::fs::read_to_string(&src)?;
            if text.contains(FLAG) {
                continue;
            }
            let app_id = e.trim_end_matches(".desktop");
            let patched: Vec<String> = text.lines().map(|l| with_flag(l, app_id)).collect();
            std::fs::write(dest.join(e), patched.join("\n") + "\n")?;
            done += 1;
        }
        let _ = std::process::Command::new("update-desktop-database")
            .arg(&dest)
            .status();
        if done == 0 && !prepared() {
            anyhow::bail!("no Chromium-based browser launcher found");
        }
        Ok(done)
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    anyhow::bail!("not on this system")
}

/// An `Exec=` line that starts the browser with the accessibility flag: right after its program,
/// or for a Flatpak app (`flatpak run ... <app id> ...`) right after the app id, among the
/// browser's own arguments.
#[cfg(target_os = "linux")]
fn with_flag(line: &str, app_id: &str) -> String {
    let Some(rest) = line.strip_prefix("Exec=") else {
        return line.to_string();
    };
    let words: Vec<&str> = rest.split(' ').collect();
    let at = if words.first().is_some_and(|w| w.ends_with("flatpak")) {
        words.iter().position(|w| *w == app_id).map(|i| i + 1)
    } else {
        None
    }
    .unwrap_or(1);
    let mut out: Vec<&str> = words[..at.min(words.len())].to_vec();
    out.push(FLAG);
    out.extend_from_slice(&words[at.min(words.len())..]);
    format!("Exec={}", out.join(" "))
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

/// Sign Claude in Chrome out and in again with claude.ai's current session, approving the consent
/// only when the page names `email`. Its options page must be open. When claude.ai turns out to be
/// signed out, `on_stage("sign_in")` is called and the user has `LOGIN_SECS` to sign in there;
/// `on_stage("approving")` follows once they did.
/// `launcher` is the browser's command, used to reopen Claude in Chrome's options.
pub fn resign_cic(
    email: &str,
    launcher: Option<&std::path::Path>,
    on_stage: impl FnMut(&str),
) -> Result<()> {
    let browser = Browser {
        exe: launcher.map(std::path::Path::to_path_buf),
        ..Browser::default()
    };
    resign_with(&Pages::default(), &browser, email, LOGIN_SECS, on_stage)
}

/// `resign_cic` on given pages and browser (tests point them at fixture pages and their own
/// browser).
pub fn resign_with(
    pages: &Pages,
    browser: &Browser,
    email: &str,
    login_secs: u64,
    mut on_stage: impl FnMut(&str),
) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        let login = login_secs.to_string();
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
        let v = run(
            &["resign", email, &login],
            &env,
            std::time::Duration::from_secs(150),
            |stage| {
                on_stage(stage);
                (stage == "sign_in").then(|| std::time::Duration::from_secs(login_secs + 90))
            },
        )?;
        if v["ok"].as_bool() == Some(true) {
            return Ok(());
        }
        anyhow::bail!(
            "{}",
            v["error"]
                .as_str()
                .unwrap_or("Claude in Chrome was not moved")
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
        let mut open = || open_page(browser, &pages.options);
        let r = flow::Flow {
            d: &mut desktop,
            pages,
            open_options: &mut open,
            on_stage: &mut on_stage,
        }
        .resign(email, login_secs as f64);
        r.map_err(|e| anyhow::anyhow!(e))
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = (pages, browser, email, login_secs, &mut on_stage);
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
    fn flag_goes_among_the_browser_arguments() {
        assert_eq!(
            with_flag("Exec=/usr/bin/google-chrome-stable %U", "google-chrome"),
            "Exec=/usr/bin/google-chrome-stable --force-renderer-accessibility %U"
        );
        assert_eq!(
            with_flag("Exec=/usr/bin/flatpak run --branch=stable --arch=x86_64 --command=/app/bin/chrome --file-forwarding com.google.Chrome @@u %U @@", "com.google.Chrome"),
            "Exec=/usr/bin/flatpak run --branch=stable --arch=x86_64 --command=/app/bin/chrome --file-forwarding com.google.Chrome --force-renderer-accessibility @@u %U @@"
        );
        assert_eq!(with_flag("Name=Chrome", "x"), "Name=Chrome");
    }
}
