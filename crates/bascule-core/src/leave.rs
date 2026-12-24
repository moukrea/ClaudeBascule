//! What Claude Bascule put in the person's other programs, taken out before its own are removed (`bascule
//! uninstall`, the README's « Uninstall »): their browsers' launchers and links, the desktop's accessibility
//! when it had turned it on, Windows' PATH, the mod in Claude Code, the window and the questions on their
//! screen. The accounts and the settings stay in their folder.

use crate::flatpak::HOST;
use crate::paths::Paths;
use std::path::PathBuf;

/// One kind of things taken out: which ones, and what went wrong.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub what: &'static str,
    pub gone: Vec<String>,
    pub error: Option<String>,
}

fn part(what: &'static str, gone: Vec<String>) -> Part {
    Part {
        what,
        gone,
        error: None,
    }
}

/// There when the desktop's accessibility was turned on by Claude Bascule (Linux).
fn turned_on(paths: &Paths) -> PathBuf {
    paths.state.join("accessibility-on")
}

pub fn note_turned_on(paths: &Paths) {
    let _ = std::fs::write(turned_on(paths), "");
}

/// The files that name this program to the browsers, in these folders of profiles.
#[cfg(not(windows))]
fn links(roots: &[PathBuf]) -> Vec<String> {
    let file = |r: &PathBuf| r.join("NativeMessagingHosts").join(format!("{HOST}.json"));
    let all = roots.iter().map(file);
    all.filter(|f| std::fs::remove_file(f).is_ok())
        .map(|f| f.display().to_string())
        .collect()
}

/// The folder of each Flatpak browser, unless something in it is a link.
#[cfg(target_os = "linux")]
fn flatpaks(home: &std::path::Path) -> Vec<String> {
    let all = crate::flatpak::APPS.iter();
    all.map(|app| crate::flatpak::data_dir(home, app))
        .filter(|d| {
            let link = |p: &std::path::Path| p.symlink_metadata().is_ok_and(|m| m.is_symlink());
            let mut inside = d.ancestors().take(2);
            !inside.any(link) && std::fs::remove_dir_all(d).is_ok()
        })
        .map(|d| d.display().to_string())
        .collect()
}

/// The questions on the screen: their button asks a service that is no more.
fn questions(paths: &Paths) -> Vec<String> {
    let all = crate::question::open(paths);
    // One about to show is taken off a moment later.
    let mut left: Vec<_> = all.iter().collect();
    for _ in 0..20 {
        left.retain(|q| !crate::question::close(q));
        if left.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    let n = all.len() - left.len();
    (n > 0).then(|| n.to_string()).into_iter().collect()
}

/// The window, of programs about to go and about a service that is no more. (On Windows it ended with the
/// service: a program that runs cannot be removed.)
#[cfg(unix)]
fn window(paths: &Paths) -> Vec<String> {
    let pid = std::fs::read_to_string(paths.state.join("app.pid")).unwrap_or_default();
    let pid = pid.trim().parse::<libc::pid_t>().unwrap_or(0);
    // Its lock says that it runs: the number alone may be another program's by now.
    if pid <= 1 || !crate::window::running(paths) {
        return vec![];
    }
    // SAFETY: a number and a signal.
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
    let closed = (0..25).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(200));
        !crate::window::running(paths)
    });
    closed.then(|| "closed".into()).into_iter().collect()
}

/// The programs' folder, taken off the user's PATH, where the installer put it. The rest stays as it is
/// written, with the names of other variables in it.
#[cfg(windows)]
fn off_the_path() -> Vec<String> {
    // Setting a variable tells the programs that run that the environment changed.
    const SCRIPT: &str = r#"$ErrorActionPreference = 'Stop'
$k = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
$all = @([string]$k.GetValue('Path', '', 'DoNotExpandEnvironmentNames') -split ';')
$rest = @($all | Where-Object { $_.TrimEnd('\') -ne $env:CB_DIR })
if ($rest.Count -lt $all.Count) {
    $k.SetValue('Path', ($rest -join ';'), $k.GetValueKind('Path'))
    [Environment]::SetEnvironmentVariable('CB_DIR', $null, 'User')
    'gone'
}"#;
    if !crate::update::installed_copy() {
        return vec![];
    }
    let exe = std::env::current_exe().unwrap_or_default();
    let mut c = std::process::Command::new("powershell");
    c.args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .env("CB_DIR", exe.parent().unwrap_or(&exe))
        // PowerShell 7's, when this was started from it: this one cannot load them.
        .env_remove("PSModulePath");
    let limit = std::time::Duration::from_secs(60);
    let done = crate::platform::output_within(crate::platform::quiet(&mut c), limit);
    // A folder that is no more does no harm there: not a reason to keep the programs.
    match done {
        Ok(o) if !o.status.success() => vec!["left as it is".into()],
        Ok(o) if o.stdout.starts_with(b"gone") => vec!["their folder".into()],
        Ok(_) => vec![],
        Err(_) => vec!["left as it is".into()],
    }
}

/// Take everything out. The service is stopped (`revive::end`): it would put it back.
pub fn run(paths: &Paths) -> Vec<Part> {
    let mut out = vec![];
    if crate::platform::not_in_a_test().is_err() {
        return out;
    }
    #[cfg(unix)]
    out.push(part("window", window(paths)));
    out.push(part("questions on the screen", questions(paths)));
    #[cfg(target_os = "linux")]
    {
        let places = crate::launcher::Places::here();
        // After an update whose service never started, what the version before had put there is still whole.
        if !crate::daemon::took_over(paths) && crate::launcher::take_over(&places).0 {
            note_turned_on(paths);
        }
        out.push(part("launchers", crate::launcher::undo(&places)));
        out.push(part("Flatpak browsers", flatpaks(&paths.home)));
        let mark = turned_on(paths);
        if mark.is_file() {
            let r = crate::a11y::turn_off();
            let now = match r {
                Ok(true) => vec!["off".into()],
                Ok(false) => vec!["left on: a screen reader or the like uses it".into()],
                Err(_) => vec![],
            };
            if r.is_ok() {
                let _ = std::fs::remove_file(&mark);
            }
            out.push(Part {
                error: r.err().map(|e| format!("{e:#}")),
                ..part("accessibility", now)
            });
        }
    }
    #[cfg(not(windows))]
    out.push(part("browser links", links(&crate::pages::profile_dirs())));
    #[cfg(windows)]
    {
        let key = |b: &str| format!(r"HKCU\Software\{b}\NativeMessagingHosts\{HOST}");
        let gone = |k: &String| {
            let mut c = std::process::Command::new("reg");
            c.args(["delete", k.as_str(), "/f"]);
            let done = crate::platform::output_within(&mut c, std::time::Duration::from_secs(10));
            done.is_ok_and(|o| o.status.success())
        };
        let all = [
            r"Google\Chrome",
            r"Chromium",
            r"Microsoft\Edge",
            r"BraveSoftware\Brave-Browser",
            r"Vivaldi",
        ];
        let gone = all.iter().map(|b| key(b)).filter(gone).collect();
        out.push(part("browser links", gone));
        out.push(part("PATH", off_the_path()));
    }
    // Without Claude Code there is nothing to take it out of.
    if !crate::platform::has_claude() {
        return out;
    }
    let r = crate::claude_mod::remove(paths);
    out.push(Part {
        error: r.as_ref().err().map(|e| format!("{e:#}")),
        ..part(
            "Claude Code mod",
            r.map(|_| vec!["removed".into()]).unwrap_or_default(),
        )
    });
    out
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn the_browsers_no_longer_name_this_program() {
        let root = std::env::temp_dir().join(format!("bascule-leave-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (chrome, brave) = (root.join("chrome"), root.join("brave"));
        let hosts = chrome.join("NativeMessagingHosts");
        std::fs::create_dir_all(&hosts).unwrap();
        std::fs::create_dir_all(&brave).unwrap();
        std::fs::write(hosts.join(format!("{HOST}.json")), "{}").unwrap();
        std::fs::write(hosts.join("other.json"), "{}").unwrap();
        assert_eq!(links(&[chrome, brave]).len(), 1);
        assert!(
            hosts.join("other.json").is_file(),
            "another program's stays"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_window_is_closed_and_nothing_else() {
        let state = std::env::temp_dir().join(format!("bascule-leave-w-{}", std::process::id()));
        let paths = Paths {
            state: state.clone(),
            ..Paths::from_env()
        };
        std::fs::create_dir_all(&state).unwrap();
        let mut other = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        std::fs::write(state.join("app.pid"), other.id().to_string()).unwrap();
        // No window holds the lock: the number is another program's by now.
        assert!(window(&paths).is_empty());
        assert!(other.try_wait().unwrap().is_none());
        // It does: that program ends, and its lock with it.
        let held = crate::window::claim(&paths, std::time::Duration::ZERO).unwrap();
        let ends = std::thread::spawn(move || {
            let how = other.wait().unwrap();
            drop(held);
            how
        });
        assert_eq!(window(&paths), ["closed"]);
        assert!(!ends.join().unwrap().success());
        let _ = std::fs::remove_dir_all(&state);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_flatpak_browser_is_left_as_it_was() {
        let home = std::env::temp_dir().join(format!("bascule-leave-fl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let app = &crate::flatpak::APPS[0];
        let dir = crate::flatpak::data_dir(&home, app);
        std::fs::create_dir_all(dir.join("chrome-extension")).unwrap();
        std::fs::write(dir.parent().unwrap().join("theirs"), "keep").unwrap();
        assert_eq!(flatpaks(&home), [dir.display().to_string()]);
        assert!(!dir.exists() && dir.parent().unwrap().join("theirs").is_file());
        // A link is not followed.
        let theirs = home.join("theirs");
        std::fs::create_dir_all(theirs.join("in")).unwrap();
        std::os::unix::fs::symlink(&theirs, &dir).unwrap();
        assert!(flatpaks(&home).is_empty() && theirs.join("in").is_dir());
        let _ = std::fs::remove_dir_all(&home);
    }
}
