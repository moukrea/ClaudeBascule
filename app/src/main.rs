//! Claude Bascule's mini-app: one window over the service's local endpoint (bascule-core::control).
//! `bascule-app --service` keeps the service running, without a window (used at login on Windows,
//! where a console program would show a terminal): it starts `bascule-app --service-run`, the
//! service itself, and starts it again when it ends. `--start-service` starts that parent and ends.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use bascule_core::alive;
use bascule_core::control;
use bascule_core::paths::Paths;
use bascule_core::platform;
use bascule_core::revive;
use serde_json::Value;
use std::time::Duration;

/// Any service method (state, switch, resume.*, settings.*, login.*, accounts.*, update.*), off the
/// main thread. A service that is gone is started again: the window asks for its state all the time,
/// and finds it back a moment later.
#[tauri::command]
async fn call(method: String, params: Value) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let paths = Paths::from_env();
        control::call(&paths, &method, params).map_err(|e| {
            if e.is::<control::NotThere>() {
                revive::missed_for(&paths, "window", Duration::from_secs(5));
            }
            format!("{e:#}")
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Open a page (sign-in, source code) in the default browser.
#[tauri::command]
fn open_url(url: String) -> Result<(), String> {
    platform::open_url(&url).map_err(|e| format!("{e:#}"))
}

/// Chromium-based browsers installed here (for the extension guide).
#[tauri::command]
fn browsers() -> Vec<platform::Browser> {
    platform::browsers()
}

/// Open a browser on its extensions page.
#[tauri::command]
fn open_extensions_page(id: String) -> Result<(), String> {
    platform::open_extensions_page(&id).map_err(|e| format!("{e:#}"))
}

/// Open Chrome's remote debugging page (to allow Claude Bascule to drive Claude in Chrome).
#[tauri::command]
fn open_remote_debugging(id: String) -> Result<(), String> {
    platform::open_in_browser(&id, "chrome://inspect/#remote-debugging")
        .map_err(|e| format!("{e:#}"))
}

/// Show a folder (the browser extension's) in the file manager.
#[tauri::command]
fn open_folder(path: String) -> Result<(), String> {
    platform::open_folder(std::path::Path::new(&path)).map_err(|e| format!("{e:#}"))
}

/// Install a release over this one (`version`, else the latest): the service does it, as it does
/// its own updates (`update.install`); without a service that answers, this window does the same
/// itself. The installer closes the window and opens it again on the new version.
#[tauri::command]
async fn apply_update(version: Option<String>) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        use bascule_core::update;
        let paths = Paths::from_env();
        let asked = control::call(
            &paths,
            "update.install",
            serde_json::json!({"version": version}),
        );
        // A service that answers has the last word, unless it is from before this method.
        match asked {
            Ok(_) => return Ok(()),
            Err(e) if control::is_running(&paths) && !e.to_string().contains("unknown method") => {
                return Err(format!("{e:#}"))
            }
            Err(_) => {}
        }
        let current = env!("CARGO_PKG_VERSION");
        let version = match version.filter(|v| !v.is_empty()) {
            Some(v) => v,
            None => {
                let st = update::check(current);
                st.latest
                    .ok_or(st.error.unwrap_or_else(|| "no release found".into()))?
            }
        };
        let package = update::fetch(&paths, &version).map_err(|(why, _)| why)?;
        update::begin(&paths, &version, false).map_err(|e| format!("{e:#}"))?;
        update::install(&paths, &package, true, true);
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The service itself, in this process. Its exit code: 0 when it was asked to end.
fn service() -> i32 {
    bascule_core::daemon::run_service(Paths::from_env(), false).unwrap_or_else(|e| {
        eprintln!("claude-bascule: {e:#}");
        1
    })
}

/// The service in a process of its own, started again each time it ends: Windows starts it with the
/// session, and nothing else there would.
fn keep_service() -> anyhow::Result<()> {
    let paths = Paths::from_env();
    let me = std::env::current_exe()?;
    let start = || {
        let mut c = std::process::Command::new(&me);
        platform::detach(c.arg("--service-run")).spawn()
    };
    alive::keep(&paths, start)
}

fn main() {
    // Started by Claude Code as `$BROWSER <address>` during a sign-in renewal the service runs:
    // hand the address over (login::take_url) and open nothing.
    if bascule_core::login::take_url() {
        return;
    }
    // Started by the service to put a question to the user and wait for the click.
    if bascule_core::question::answer() {
        return;
    }
    let asked = |what: &str| std::env::args().any(|a| a == what);
    // The installer tries the program before it puts it in place (a window has no output: it ended
    // well, which is all there is to say).
    if asked("--version") {
        println!("bascule-app {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if asked("--service-run") {
        std::process::exit(service());
    }
    // The parent of the service, started for a program that may end with all it started (`revive`):
    // this one ends at once, and nothing leads from one to the other any more.
    if asked("--start-service") {
        let started = std::env::current_exe()
            .and_then(|me| platform::start_apart(std::process::Command::new(me).arg("--service")));
        std::process::exit(i32::from(started.is_err()));
    }
    if asked("--service") {
        if let Err(e) = keep_service() {
            eprintln!("claude-bascule: {e:#}");
            std::process::exit(1);
        }
        return;
    }
    // Linux: name the program like its desktop entry (claude-bascule.desktop), so docks and
    // launchers tie the window to its icon (Wayland app id, X11 WM_CLASS). GTK has no name
    // otherwise, as Tauri initialises it without arguments.
    #[cfg(target_os = "linux")]
    {
        gtk::glib::set_prgname(Some("claude-bascule"));
        // The safe wrapper refuses to run before GDK is initialised (Tauri does that later),
        // while the C function is meant to be called first.
        unsafe { gtk::gdk::ffi::gdk_set_program_class(c"claude-bascule".as_ptr()) };
    }
    let paths = Paths::from_env();
    let _ = bascule_core::store::private_dir(&paths.state);
    let pid_file = paths.state.join("app.pid");
    let _ = std::fs::write(&pid_file, std::process::id().to_string());
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            call,
            open_url,
            apply_update,
            open_folder,
            browsers,
            open_extensions_page,
            open_remote_debugging
        ])
        .run(tauri::generate_context!())
        .expect("Claude Bascule could not start");
    let _ = std::fs::remove_file(pid_file);
}
