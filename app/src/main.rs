//! Claude Bascule's mini-app: one window over the service's local endpoint (bascule-core::control).
//! `bascule-app --service` runs the service itself, without a window (used at login on Windows,
//! where a console program would show a terminal).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use bascule_core::config::{AccountList, Settings};
use bascule_core::control;
use bascule_core::paths::Paths;
use bascule_core::platform;
use serde_json::Value;

/// Any service method (state, switch, resume.*, settings.*, login.*, accounts.*, update.*), off the main thread.
#[tauri::command]
async fn call(method: String, params: Value) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        control::call(&Paths::from_env(), &method, params).map_err(|e| format!("{e:#}"))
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

fn service() -> anyhow::Result<()> {
    let paths = Paths::from_env();
    bascule_core::update::on_start(&paths);
    let list = AccountList::load(&paths.accounts_file())?;
    let settings = Settings::load(&paths.settings_file())?;
    bascule_core::daemon::run_service(paths, list, settings, false)
}

fn main() {
    // Started by Claude Code as `$BROWSER <address>` during a sign-in renewal the service runs:
    // hand the address over (login::take_url) and open nothing.
    if bascule_core::login::take_url() {
        return;
    }
    // The installer tries the program before it puts it in place (a window has no output: it ended
    // well, which is all there is to say).
    if std::env::args().any(|a| a == "--version") {
        println!("bascule-app {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if std::env::args().any(|a| a == "--service") {
        if let Err(e) = service() {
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
