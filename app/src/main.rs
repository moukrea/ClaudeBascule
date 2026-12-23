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
use bascule_core::sync::Mutex;
use bascule_core::window::{self, Place, Silence};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tauri::Manager;

/// Seconds since the page last asked for something (`watch`).
static QUIET: AtomicU32 = AtomicU32::new(0);
/// The window was moved, resized or left since its place was last kept.
static MOVED: AtomicBool = AtomicBool::new(false);

/// Any service method (state, switch, resume.*, settings.*, login.*, accounts.*, update.*), off the
/// main thread. A service that is gone is started again: the window asks for its state all the time,
/// and finds it back a moment later.
#[tauri::command]
async fn call(method: String, params: Value) -> Result<Value, String> {
    QUIET.store(0, Ordering::Relaxed);
    off_main(move || {
        let paths = Paths::from_env();
        let r = control::call(&paths, &method, params);
        if r.as_ref().is_err_and(|e| e.is::<control::NotThere>()) {
            // On the side: it waits for the service it starts, and the page for its answer.
            let _ = alive::spawn("revive", move || {
                revive::missed_for(&paths, "window", Duration::from_secs(5));
            });
        }
        r
    })
    .await
}

async fn off_main<T: Send + 'static>(
    f: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:#}"))
}

/// Start the service because the person asks for it: one they had stopped, too.
#[tauri::command]
async fn start_service() -> Result<(), String> {
    off_main(|| revive::asked(&Paths::from_env())).await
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

/// Install `version` over this one: the service does it, as it does its own updates
/// (`update.install`); without a service that answers, this window does the same itself. The
/// installer closes the window and opens it again on the new version.
#[tauri::command]
async fn apply_update(version: String) -> Result<(), String> {
    use bascule_core::update;
    off_main(move || {
        let paths = Paths::from_env();
        match control::call(&paths, "update.install", json!({ "version": version })) {
            Ok(_) => return Ok(()),
            // One that answers has the last word, unless it is from before this method.
            Err(e) if control::is_running(&paths) && !e.to_string().contains("unknown method") => {
                return Err(e)
            }
            Err(_) => {}
        }
        let package = update::fetch(&paths, &version).map_err(|(why, _)| anyhow::anyhow!(why))?;
        update::begin(&paths, &version, false)?;
        update::install(&paths, &package, true, true);
        // What stopped it before its installer ran; afterwards the file holds an exit code.
        match std::fs::read_to_string(update::exit_file(&paths)) {
            Ok(why) if why.trim().parse::<i32>().is_err() => anyhow::bail!("{}", why.trim()),
            _ => Ok(()),
        }
    })
    .await
}

/// Start this program again: an update replaced it on the disk while the window stayed open.
#[tauri::command]
fn restart(app: tauri::AppHandle) {
    start_again(&app, "older");
}

/// Why this window started itself again (`start_again`), in the next one's environment.
const AGAIN: &str = "CLAUDE_BASCULE_WINDOW_AGAIN";

fn start_again(app: &tauri::AppHandle, why: &str) {
    std::env::set_var(AGAIN, why);
    // Linux: in this very process. systemd ends a unit with its process, and everything that
    // process started with it: a next window started from here would end too.
    #[cfg(target_os = "linux")]
    if let Some(program) = platform::app_path() {
        use std::os::unix::process::CommandExt;
        let args = std::env::args_os().skip(1);
        // It only comes back from this when it could not.
        let _ = std::process::Command::new(program).args(args).exec();
    }
    app.request_restart();
}

/// In front of the others, and in the taskbar where the system keeps it behind.
fn raise(w: &tauri::WebviewWindow) {
    let _ = w.unminimize();
    let _ = w.show();
    let _ = w.set_focus();
    let _ = w.request_user_attention(Some(tauri::UserAttentionType::Informational));
}

/// Put the window where it was, at its size.
fn put_back(w: &tauri::WebviewWindow, was: Place) {
    // The main one first: where a window whose screen is gone goes.
    let main = w.primary_monitor().ok().flatten();
    let screens: Vec<window::Screen> = main
        .into_iter()
        .chain(w.available_monitors().unwrap_or_default())
        .map(|m| {
            (
                m.position().x,
                m.position().y,
                m.size().width,
                m.size().height,
            )
        })
        .collect();
    let p = was.on(&screens, w.scale_factor().unwrap_or(1.0));
    let _ = w.set_size(tauri::LogicalSize::new(p.width, p.height));
    if let (Some(x), Some(y)) = (p.x, p.y) {
        let _ = w.set_position(tauri::PhysicalPosition::new(x, y));
    }
    if p.maximized {
        let _ = w.maximize();
    }
}

/// Where the window is now. Maximised or minimised, it keeps the size and place it had before.
fn place(w: &tauri::WebviewWindow, before: Option<Place>) -> Option<Place> {
    if w.is_minimized().unwrap_or(false) {
        return Some(Place {
            minimized: true,
            ..before?
        });
    }
    if w.is_maximized().unwrap_or(false) {
        return Some(Place {
            maximized: true,
            minimized: false,
            ..before?
        });
    }
    let size = w
        .inner_size()
        .ok()?
        .to_logical::<f64>(w.scale_factor().ok()?);
    let at = w.outer_position().ok();
    Some(Place {
        width: size.width,
        height: size.height,
        x: at.map(|p| p.x),
        y: at.map(|p| p.y),
        maximized: false,
        minimized: false,
    })
}

/// Load the page again: its process ended or hangs, and its last picture stayed on the screen with
/// numbers that no longer move. A process that ends as soon as it starts (WebKit replaced under an
/// open window, no memory left) is not started again at once, over and over: `watch` does it later.
fn reload(w: &tauri::WebviewWindow, why: &str) {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap();
        if last.is_some_and(|t| t.elapsed() < Duration::from_secs(10)) {
            return;
        }
        *last = Some(Instant::now());
    }
    let data = json!({ "why": why });
    bascule_core::observe::log(&Paths::from_env(), "window.reloaded", data);
    // One that hangs would not even hear of it, and would outlive the window.
    #[cfg(target_os = "linux")]
    if why == "silent" {
        let _ = w.with_webview(|view| end_page(&view.inner()));
    }
    // By its address: one that ended before it was loaded has nothing to load again.
    let _ = match PAGE.get() {
        Some(at) => w.navigate(at.clone()),
        None => w.reload(),
    };
}
/// The page's address, as the window was created with it.
static PAGE: OnceLock<tauri::Url> = OnceLock::new();

/// Kill the page's process (WebKitGTK since 2.34, older than what the window needs).
#[cfg(target_os = "linux")]
fn end_page(view: &impl gtk::glib::prelude::ObjectType) {
    extern "C" {
        fn webkit_web_view_terminate_web_process(view: *mut std::ffi::c_void);
    }
    // The view lives for the call, and this is its own library's function, already linked.
    unsafe { webkit_web_view_terminate_web_process(view.as_ptr().cast()) };
}

/// Every second, for as long as the window lives: it comes forward when another program asks for it,
/// its place is kept, and a page that fell silent is loaded again (`window::silence`). A computer
/// that sleeps stops this count too.
fn watch(w: tauri::WebviewWindow, mut held: window::Held, paths: Paths) {
    let mut last = Place::load(&paths);
    // `tools/window-e2e.py` does not wait for minutes.
    let every = std::env::var("BASCULE_TEST_WATCH_MS").ok();
    let every = every.and_then(|v| v.parse().ok()).unwrap_or(1000);
    loop {
        std::thread::sleep(Duration::from_millis(every));
        if held.asked_forward() {
            raise(&w);
        }
        if MOVED.swap(false, Ordering::Relaxed) {
            if let Some(p) = place(&w, last).filter(|p| Some(*p) != last) {
                p.save(&paths);
                last = Some(p);
            }
        }
        match window::silence(QUIET.fetch_add(1, Ordering::Relaxed) + 1) {
            Silence::Fine => {}
            Silence::Reload => reload(&w, "silent"),
            // Once: a page that never comes back is not helped by starting for ever.
            Silence::Restart if std::env::var(AGAIN).as_deref() == Ok("silent") => {}
            Silence::Restart => start_again(w.app_handle(), "silent"),
        }
    }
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
    // Not opened by the person: it comes back as it was, and asks for no attention.
    let by_itself =
        std::env::args().any(|a| a == window::AFTER_UPDATE) || std::env::var_os(AGAIN).is_some();
    // One window: started again (from the menu, a terminal), the one that runs comes forward.
    let patience = Duration::from_secs(if by_itself { 15 } else { 1 });
    let Some(held) = window::claim(&paths, patience) else {
        if !by_itself {
            window::ask_forward(&paths);
        }
        return;
    };
    // For a service from before the lock, until it is updated.
    let pid_file = paths.state.join("app.pid");
    let _ = std::fs::write(&pid_file, std::process::id().to_string());
    let builder = tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            call,
            start_service,
            restart,
            open_url,
            apply_update,
            open_folder,
            browsers,
            open_extensions_page,
            open_remote_debugging
        ])
        .on_window_event(|_, e| {
            use tauri::WindowEvent::{Focused, Moved, Resized};
            // Minimised, it loses the focus; some systems say nothing else.
            if let Resized(_) | Moved(_) | Focused(_) = e {
                MOVED.store(true, Ordering::Relaxed);
            }
        })
        .setup(move |app| {
            let w = app.get_webview_window("main").ok_or("no window")?;
            if let Ok(at) = w.url() {
                let _ = PAGE.set(at);
            }
            let mut was = Place::load(&paths);
            // Opened by hand, it is to be seen.
            if let Some(p) = was.as_mut().filter(|p| p.minimized && !by_itself) {
                p.minimized = false;
                p.save(&paths);
            }
            if let Some(was) = was {
                put_back(&w, was);
            }
            // Created hidden (tauri.conf.json): it shows once it is where it belongs.
            w.show()?;
            if was.is_some_and(|p| p.minimized) {
                let _ = w.minimize();
            }
            #[cfg(target_os = "linux")]
            {
                use gtk::glib::prelude::ObjectExt;
                let again = w.clone();
                let _ = w.with_webview(move |view| {
                    view.inner()
                        .connect_local("web-process-terminated", false, move |_| {
                            reload(&again, "ended");
                            None
                        });
                });
            }
            alive::spawn("watch", move || watch(w, held, paths))?;
            Ok(())
        });
    #[cfg(target_os = "macos")]
    let builder = builder.on_web_content_process_terminate(|view| {
        if let Some(w) = view.app_handle().get_webview_window("main") {
            reload(&w, "ended");
        }
    });
    let app = builder
        .build(tauri::generate_context!())
        .expect("Claude Bascule could not start");
    app.run(move |_, e| {
        // The event loop ends the process itself: nothing runs after it.
        if let tauri::RunEvent::Exit = e {
            let _ = std::fs::remove_file(&pid_file);
        }
    });
}
