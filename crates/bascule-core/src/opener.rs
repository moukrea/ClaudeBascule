//! The user's own browser, opened when they ask to sign accounts in again and its Connector does not
//! answer: the browser is closed, or open in another profile only (docs/internals.md, « The browser
//! opened for a sign-in »). One that runs gets one more window, nothing else: it is never started
//! again nor closed.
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
#[cfg(any(target_os = "linux", target_os = "macos"))]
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
            Not::Failed(_) => "start",
        }
    }
}

// ---- the Connector in the browser's profiles --------------------------------------------------

/// The profiles of the user data folder `root` that have the extension `id`, and whether it is on there, from
/// their preference files, read only for that; the profile used last comes first. Unreadable files count
/// as profiles without it.
pub(crate) fn profiles_with(root: &Path, id: &str) -> Vec<(String, bool)> {
    let Ok(dirs) = std::fs::read_dir(root) else {
        return vec![];
    };
    let json =
        |p: PathBuf| -> Option<Value> { serde_json::from_slice(&std::fs::read(p).ok()?).ok() };
    let mut all = Vec::new();
    for d in dirs.flatten() {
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
            all.push((name, enabled(e, developer)));
        }
    }
    all.sort();
    let last = json(root.join("Local State"))
        .and_then(|v| v.pointer("/profile/last_used")?.as_str().map(String::from));
    all.sort_by_key(|(n, _)| Some(n) != last.as_ref());
    all
}

/// The Connector in the profiles of `root`: on in the profile used last when several have it, else in the
/// first one.
fn connector_in(root: &Path) -> Connector {
    let all = profiles_with(root, EXTENSION_ID);
    match all.iter().find(|(_, on)| *on) {
        Some((n, _)) => Connector::On(n.clone()),
        None if all.is_empty() => Connector::Missing,
        None => Connector::Off,
    }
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
fn data_dir(b: &Browser, home: &Path) -> Option<PathBuf> {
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

// ---- the command that opens it (Linux) ---------------------------------------------------------

/// The words of a desktop entry's `Exec` value: quoted arguments unquoted, field codes (`%U`...) and
/// Flatpak's file markers (`@@u`, `@@`) removed.
#[cfg(target_os = "linux")]
fn exec_words(exec: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Option<(String, bool)> = None;
    let mut quoted = false;
    // The entry's own escapes come first (`\\` is a backslash, `\s` a space).
    let text = exec.replace("\\\\", "\\").replace("\\s", " ");
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default().1 = true;
            }
            '\\' if quoted => {
                if let Some(n) = chars.next() {
                    word.get_or_insert_default().0.push(n);
                }
            }
            c if c.is_whitespace() && !quoted => words.extend(word.take()),
            c => word.get_or_insert_default().0.push(c),
        }
    }
    words.extend(word.take());
    words
        .into_iter()
        .filter(|(w, quoted)| {
            let field = w.len() == 2 && w.starts_with('%') && w != "%%";
            *quoted || !(field || w == "@@" || w == "@@u")
        })
        .map(|(w, _)| w.replace("%%", "%"))
        .filter(|w| !w.is_empty())
        .collect()
}

/// The first `Exec` of a desktop entry's main group.
#[cfg(target_os = "linux")]
fn main_exec(entry: &str) -> Option<&str> {
    let mut main = false;
    for line in entry.lines() {
        if line.starts_with('[') {
            main = line.trim_end() == "[Desktop Entry]";
        } else if main {
            if let Some(v) = line.strip_prefix("Exec=") {
                return Some(v.trim());
            }
        }
    }
    None
}

/// The user's launcher command (`exec`) made to open the browser on `page` in `profile`, with its
/// accessibility on (`a11y::with_access`; `app`: a Flatpak app's id), our arguments last, whatever wraps
/// the browser's program.
#[cfg(target_os = "linux")]
fn command(exec: &str, app: Option<&str>, profile: &str, page: &str) -> Vec<String> {
    let line = crate::a11y::with_access(&format!("Exec={exec}"), app.unwrap_or_default());
    let mut words = exec_words(line.trim_start_matches("Exec="));
    words.retain(|w| !w.starts_with("--profile-directory=") && !w.starts_with("--app="));
    words.push(format!("--profile-directory={profile}"));
    words.push(page.to_string());
    words
}

/// The page as a small window of its own, without the browser's bars.
fn as_app(page: &str) -> String {
    format!("--app={page}")
}

#[cfg(target_os = "linux")]
mod start {
    use super::*;
    use crate::a11y::user_entries;
    use std::process::Command;

    /// The desktop entries a browser's icon can be, by family.
    fn entries(family: &str) -> &'static [&'static str] {
        match family {
            "chrome" => &["google-chrome.desktop", "com.google.Chrome.desktop"],
            "chromium" => &[
                "chromium-browser.desktop",
                "chromium.desktop",
                "org.chromium.Chromium.desktop",
            ],
            "brave" => &["brave-browser.desktop", "com.brave.Browser.desktop"],
            "edge" => &["microsoft-edge.desktop", "com.microsoft.Edge.desktop"],
            "vivaldi" => &["vivaldi-stable.desktop", "com.vivaldi.Vivaldi.desktop"],
            _ => &[],
        }
    }

    /// One more window in the browser that runs, on `page`: it opens it itself, and the program started here
    /// for that ends.
    pub fn show(b: &Browser, profile: &str, page: &str, env: &[(String, String)]) -> Result<()> {
        let mut argv = command(&exec(b), flatpak_id(b), profile, "--new-window");
        argv.push(page.to_string());
        let (program, args) = argv.split_first().context("no command")?;
        let mut c = Command::new(program);
        c.args(args).envs(env.iter().map(|(k, v)| (k, v)));
        hand_over(&mut c)
    }

    /// What a graphical program needs from the session it opens in: the desktop's variables of now, else
    /// this program's. None without a display or a desktop: Chrome chooses from `XDG_CURRENT_DESKTOP`
    /// the keyring its cookies are encrypted with, and drops those it cannot read.
    pub fn session_env() -> Option<Vec<(String, String)>> {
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

    /// The Flatpak app's id, for a browser installed that way.
    pub fn flatpak_id(b: &Browser) -> Option<&'static str> {
        b.id.ends_with("-flatpak")
            .then(|| {
                crate::flatpak::APPS
                    .iter()
                    .find(|a| a.family == b.family())
                    .map(|a| a.id)
            })
            .flatten()
    }

    /// What the browser's icon runs: the user's own launcher (where Claude Bascule's preparation is),
    /// else the system's. Its options matter: another keyring or folder would open another browser,
    /// or make this one drop the cookies it cannot read. Without any launcher, its program.
    pub fn exec(b: &Browser) -> String {
        let home = crate::paths::home_dir();
        let dirs = [
            user_entries(),
            home.join(".local/share/flatpak/exports/share/applications"),
            PathBuf::from("/var/lib/flatpak/exports/share/applications"),
            PathBuf::from("/usr/local/share/applications"),
            PathBuf::from("/usr/share/applications"),
        ];
        let app = flatpak_id(b);
        for dir in &dirs {
            for e in entries(b.family()) {
                let Ok(text) = std::fs::read_to_string(dir.join(e)) else {
                    continue;
                };
                let Some(exec) = main_exec(&text) else {
                    continue;
                };
                let words = exec_words(exec);
                let flatpak = words
                    .iter()
                    .any(|w| w == "flatpak" || w.ends_with("/flatpak"));
                let ours = match app {
                    Some(id) => flatpak && words.iter().any(|w| w == id),
                    None => !flatpak && !words.is_empty(),
                };
                if ours {
                    return exec.to_string();
                }
            }
        }
        match app {
            Some(id) => format!("flatpak run {id}"),
            None => b.exe.display().to_string(),
        }
    }

    pub fn open(b: &Browser, profile: &str, env: &[(String, String)]) -> Result<()> {
        let argv = command(&exec(b), flatpak_id(b), profile, &as_app(&page()));
        // In a unit of its own: an update restarts the service, and systemd ends all that runs in
        // the service's. `mixed`: when the session ends, its main process quits by itself, with its
        // windows kept. Out of memory, one of its pages may go without the others.
        let unit = format!("claude-bascule-browser-{}", crate::observe::now_ms());
        for policy in [&["-p", "OOMPolicy=continue"][..], &[]] {
            let mut c = Command::new("systemd-run");
            c.args(["--user", "--collect", "--quiet", "--unit", &unit])
                .arg("--description=The browser, opened by Claude Bascule for a sign-in")
                .args(["-p", "KillMode=mixed"])
                .args(policy);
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

/// Start a program that hands its arguments over to the browser that runs, and ends.
#[cfg(any(target_os = "linux", windows))]
fn hand_over(c: &mut std::process::Command) -> Result<()> {
    let mut child = crate::platform::detach(c)
        .spawn()
        .context("ask the browser for a window")?;
    let _ = crate::alive::spawn("a window", move || drop(child.wait()));
    Ok(())
}

#[cfg(target_os = "macos")]
mod start {
    use super::*;

    pub fn show(b: &Browser, profile: &str, page: &str) -> Result<()> {
        let args = [
            format!("--profile-directory={profile}"),
            "--new-window".into(),
            page.to_string(),
        ];
        launch(b, &args)
    }

    pub fn open(b: &Browser, profile: &str) -> Result<()> {
        launch(
            b,
            &[format!("--profile-directory={profile}"), as_app(&page())],
        )
    }

    fn launch(b: &Browser, args: &[String]) -> Result<()> {
        // `<name>.app/Contents/MacOS/<program>`
        let app = b.exe.ancestors().nth(3).context("not an application")?;
        // `-n`: for an application that runs already, `open` leaves the arguments out. The new one hands
        // them over to the one that runs, and ends.
        let mut c = std::process::Command::new("open");
        c.args(["-n", "-a"]).arg(app).arg("--args").args(args);
        crate::platform::output_within(&mut c, Duration::from_secs(20))
            .context("open the browser")?
            .status
            .success()
            .then_some(())
            .context("the browser did not open")
    }
}

#[cfg(windows)]
mod start {
    use super::*;

    pub fn show(b: &Browser, profile: &str, page: &str) -> Result<()> {
        let mut c = std::process::Command::new(&b.exe);
        c.args([
            &format!("--profile-directory={profile}"),
            "--new-window",
            page,
        ]);
        hand_over(&mut c)
    }

    pub fn open(b: &Browser, profile: &str) -> Result<()> {
        let mut c = std::process::Command::new(&b.exe);
        c.args([format!("--profile-directory={profile}"), as_app(&page())]);
        crate::platform::detach(&mut c)
            .spawn()
            .map(|_| ())
            .context("start the browser")
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod start {
    use super::*;
    pub fn show(_: &Browser, _: &str, _: &str) -> Result<()> {
        anyhow::bail!("not on this system")
    }
    pub fn open(_: &Browser, _: &str) -> Result<()> {
        anyhow::bail!("not on this system")
    }
}

// ---- looking and acting ------------------------------------------------------------------------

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

/// Open `page` in a window of its own, in the profile `profile` of the browser that runs. The caller knows
/// that it runs (its Connector answers): a closed one would be started.
pub(crate) fn show(b: &Browser, profile: &str, page: &str) -> Result<()> {
    #[cfg(target_os = "linux")]
    return start::show(b, profile, page, &start::session_env().unwrap_or_default());
    #[cfg(not(target_os = "linux"))]
    start::show(b, profile, page)
}

/// The folder of profiles the browser's icon opens: its usual one, unless its launcher names another.
pub(crate) fn root(b: &Browser, home: &Path) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    if let Some(dir) = exec_words(&start::exec(b))
        .iter()
        .find_map(|w| w.strip_prefix("--user-data-dir="))
    {
        return Some(PathBuf::from(dir));
    }
    data_dir(b, home)
}

/// Open the browser on the Connector's page, in the profile that has it. One that runs only opens that
/// window, which wakes the Connector.
pub fn open(paths: &Paths) -> std::result::Result<(), Not> {
    let (b, profile) = match target(paths) {
        Some((b, Connector::On(p))) => (b, p),
        Some((_, Connector::Off)) => return Err(Not::Off),
        Some((_, Connector::Missing)) | None => return Err(Not::Missing),
    };
    #[cfg(target_os = "linux")]
    let r = start::open(&b, &profile, &start::session_env().ok_or(Not::NoSession)?);
    #[cfg(not(target_os = "linux"))]
    let r = start::open(&b, &profile);
    r.map_err(|e| Not::Failed(format!("{e:#}")))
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

    #[cfg(target_os = "linux")]
    fn built(exec: &str, app: Option<&str>, profile: &str) -> String {
        command(exec, app, profile, &as_app("PAGE")).join("|")
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_launchers_command_opens_the_page_in_the_right_profile() {
        // The entry Claude Bascule prepared.
        assert_eq!(
            built("env ACCESSIBILITY_ENABLED=1 /usr/bin/google-chrome-stable --force-renderer-accessibility %U", None, "Default"),
            "env|ACCESSIBILITY_ENABLED=1|/usr/bin/google-chrome-stable|--force-renderer-accessibility|--profile-directory=Default|--app=PAGE"
        );
        // Not prepared, with the user's own options, one of them quoted; a profile with a space.
        assert_eq!(
            built(r#"/usr/bin/google-chrome-stable "--proxy-server=a b" --password-store=basic %U"#, None, "Profile 1"),
            "env|ACCESSIBILITY_ENABLED=1|/usr/bin/google-chrome-stable|--proxy-server=a b|--password-store=basic|--force-renderer-accessibility|--profile-directory=Profile 1|--app=PAGE"
        );
        // Wrapped by the user: the wrapper keeps its place.
        assert_eq!(
            built(
                "prime-run /usr/bin/google-chrome-stable --profile-directory=Work %U",
                None,
                "Default"
            ),
            "env|ACCESSIBILITY_ENABLED=1|prime-run|/usr/bin/google-chrome-stable|--force-renderer-accessibility|--profile-directory=Default|--app=PAGE"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_flatpak_browser_gets_its_options_on_the_right_side() {
        let id = "com.google.Chrome";
        let exec = "/usr/bin/flatpak run --branch=stable --arch=x86_64 --command=/app/bin/chrome --file-forwarding com.google.Chrome @@u %U @@";
        assert_eq!(
            built(exec, Some(id), "Default"),
            "/usr/bin/flatpak|run|--branch=stable|--arch=x86_64|--command=/app/bin/chrome|--file-forwarding|--env=ACCESSIBILITY_ENABLED=1|com.google.Chrome|--force-renderer-accessibility|--profile-directory=Default|--app=PAGE"
        );
        // Already prepared: nothing twice.
        let prepared = "/usr/bin/flatpak run --file-forwarding --env=ACCESSIBILITY_ENABLED=1 com.google.Chrome --force-renderer-accessibility @@u %U @@";
        assert_eq!(
            built(prepared, Some(id), "Default"),
            "/usr/bin/flatpak|run|--file-forwarding|--env=ACCESSIBILITY_ENABLED=1|com.google.Chrome|--force-renderer-accessibility|--profile-directory=Default|--app=PAGE"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_launchers_command_is_split_as_the_desktop_does() {
        let entry = "[Desktop Entry]\nName=Chrome\nExec=a \"b c\" \"say \\\\\"hi\\\\\"\" 100%% %u\n\n[Desktop Action new]\nExec=other\n";
        assert_eq!(
            exec_words(main_exec(entry).unwrap()),
            ["a", "b c", "say \"hi\"", "100%"]
        );
        assert_eq!(main_exec("[Desktop Action x]\nExec=other\n"), None);
        assert!(exec_words("").is_empty());
    }
}
