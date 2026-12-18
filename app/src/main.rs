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

/// Install the latest release over this one: the platform's install command, on its own
/// (`bascule_core::update::spawn_detached`), which replaces the binaries, restarts the service and
/// opens the app again. `version`: the one offered, recorded so that the service does not start
/// its own update meanwhile and the next one says it installed.
#[tauri::command]
fn apply_update(version: Option<String>) -> Result<(), String> {
    use bascule_core::update;
    let paths = Paths::from_env();
    if let Some(v) = version.as_deref().filter(|v| !v.is_empty()) {
        let _ = update::begin(&paths, v, false);
    }
    let (program, args) = update::install_command();
    update::spawn_detached(
        &program,
        &args,
        &[("CLAUDE_BASCULE_RELAUNCH", "1".into())],
        &update::log_file(&paths),
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

fn service() -> anyhow::Result<()> {
    let paths = Paths::from_env();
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
