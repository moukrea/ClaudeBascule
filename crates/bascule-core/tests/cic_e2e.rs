//! End-to-end test of the unattended Claude in Chrome move: a real Chrome, started with a
//! throwaway profile, shows fixture pages that stand in for Claude in Chrome's options page and
//! claude.ai's consent and sign-in pages (`tests/fixtures/cic`), served here. The system's
//! accessibility (`a11y::resign_with`) and Chrome's DevTools protocol
//! (`Cdp::resign_claude_in_chrome_at`, the `devtools_` tests) drive them like the real ones.
//! The `renews_` tests do the same for a Claude Code sign-in renewal: Claude Code's consent page
//! (`code-authorize.html`) approved for the account (`a11y::authorize_with`,
//! `Cdp::authorize_claude_code_at`), which sends the browser to Claude Code's own address (served
//! here too).
//!
//! Needs Chrome and a desktop session, so it is ignored by default:
//!   cargo test -p bascule-core --test cic_e2e -- --ignored --nocapture --test-threads=1
//! On Linux, run it through `tools/cic-e2e-linux.sh`, which gives it a session of its own
//! (accessibility bus, display) and never touches the desktop's. `BASCULE_TEST_CHROME` points at
//! another Chrome program. macOS needs the Accessibility permission for the test program (the
//! accessibility tests say so and stop when it is missing).

use bascule_core::a11y::{authorize_with, look_with, resign_with, Browser, Moved, Pages, Who};
use bascule_core::cdp::Cdp;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const OPTIONS: &str = include_str!("fixtures/cic/options.html");
const AUTHORIZE: &str = include_str!("fixtures/cic/authorize.html");
const LOGIN: &str = include_str!("fixtures/cic/login.html");
const CODE_AUTHORIZE: &str = include_str!("fixtures/cic/code-authorize.html");

/// What the fixture pages share: Claude in Chrome's account and claude.ai's, in this "browser".
#[derive(Default, Debug)]
struct State {
    cic: Option<String>,
    claude: Option<String>,
    approved: Vec<String>,
    logouts: u32,
    /// The accounts Claude Code was authorized for, and the times its own address was reached.
    code_approved: Vec<String>,
    callbacks: u32,
    /// Claude Code is not let in with the claude.ai sign-in there is: too old.
    too_old: bool,
    /// Claude in Chrome is changing account, or was signed out along with claude.ai.
    busy: bool,
    site_out: bool,
}

struct Server {
    port: u16,
    state: Arc<Mutex<State>>,
}

fn respond(mut s: TcpStream, status: &str, kind: &str, extra: &str, body: &str) {
    let _ = write!(
        s,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n{extra}\r\n{body}",
        body.len()
    );
}

fn serve(s: TcpStream, state: &Mutex<State>) {
    let mut r = BufReader::new(s.try_clone().unwrap());
    let mut line = String::new();
    if r.read_line(&mut line).is_err() {
        return;
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let mut len = 0usize;
    loop {
        let mut h = String::new();
        if r.read_line(&mut h).is_err() || h.trim().is_empty() {
            break;
        }
        if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
            len = v.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; len];
    let _ = r.read_exact(&mut body);
    let path = target.split('?').next().unwrap_or("/");
    let html = "text/html; charset=utf-8";
    match (method.as_str(), path) {
        ("GET", "/options.html") => respond(s, "200 OK", html, "", OPTIONS),
        ("POST", "/event") => {
            // What the page saw (its events), traced with BASCULE_A11Y_DEBUG.
            if debug() {
                println!("page: {}", String::from_utf8_lossy(&body));
            }
            respond(s, "204 No Content", "text/plain", "", "")
        }
        ("GET", "/oauth/authorize") => {
            let code = target.contains(bascule_core::cdp::CC_CLIENT);
            if code && state.lock().unwrap().too_old {
                let to = "Location: /login?reauth=1&from=%2Foauth%2Fauthorize&email=bob%40example.com\r\n";
                respond(s, "302 Found", html, to, "");
                return;
            }
            if state.lock().unwrap().claude.is_some() {
                respond(s, "200 OK", html, "", if code { CODE_AUTHORIZE } else { AUTHORIZE })
            } else {
                // Signed out of claude.ai: its sign-in page, then back here.
                let back: String = target
                    .bytes()
                    .map(|b| match b {
                        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => {
                            (b as char).to_string()
                        }
                        _ => format!("%{b:02X}"),
                    })
                    .collect();
                respond(
                    s,
                    "302 Found",
                    html,
                    &format!("Location: /login?returnTo={back}\r\n"),
                    "",
                )
            }
        }
        ("GET", "/login") => respond(s, "200 OK", html, "", LOGIN),
        ("GET", "/state") => {
            let st = state.lock().unwrap();
            // Its sign-in page goes back once the user signed in: not with the sign-in there was.
            let claude = st.claude.as_ref().filter(|_| !st.too_old);
            let v = serde_json::json!({"cic": st.cic, "claude": claude, "busy": st.busy, "site_out": st.site_out});
            respond(s, "200 OK", "application/json", "", &v.to_string())
        }
        ("POST", "/cic/logout") => {
            let mut st = state.lock().unwrap();
            st.cic = None;
            st.logouts += 1;
            respond(s, "200 OK", "application/json", "", "{}")
        }
        ("POST", "/oauth/approve") if target.contains("app=code") => {
            let mut st = state.lock().unwrap();
            let who = st.claude.clone();
            st.code_approved.extend(who);
            respond(s, "200 OK", "application/json", "", "{}")
        }
        // Claude Code's own address: it gets the code, then sends the browser to its success page.
        ("GET", "/cc/callback") => {
            state.lock().unwrap().callbacks += 1;
            respond(
                s,
                "302 Found",
                html,
                "Location: /oauth/code/success?app=claude-code\r\n",
                "",
            )
        }
        ("GET", "/oauth/code/success") => respond(
            s,
            "200 OK",
            html,
            "",
            "<!doctype html><title>Claude</title><p>Signed in to Claude Code. You can close this tab.</p>",
        ),
        ("POST", "/oauth/approve") => {
            let mut st = state.lock().unwrap();
            let who = st.claude.clone();
            st.approved.extend(who.clone());
            st.cic = who;
            respond(s, "200 OK", "application/json", "", "{}")
        }
        ("GET", "/oauth/callback") => respond(
            s,
            "200 OK",
            html,
            "",
            "<!doctype html><title>Claude</title><p>Signed in. You can close this tab.</p>",
        ),
        _ => respond(s, "404 Not Found", "text/plain", "", "not found"),
    }
}

impl Server {
    fn start(state: State) -> Server {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(state));
        let st = state.clone();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let st = st.clone();
                std::thread::spawn(move || serve(s, &st));
            }
        });
        Server { port, state }
    }

    fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

fn debug() -> bool {
    std::env::var_os("BASCULE_A11Y_DEBUG").is_some()
}

fn chrome_program() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("BASCULE_TEST_CHROME") {
        return Some(PathBuf::from(p));
    }
    let candidates: Vec<PathBuf> = if cfg!(windows) {
        ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .iter()
            .filter_map(std::env::var_os)
            .map(|d| PathBuf::from(d).join(r"Google\Chrome\Application\chrome.exe"))
            .collect()
    } else if cfg!(target_os = "macos") {
        vec![PathBuf::from(
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        )]
    } else {
        [
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
        ]
        .iter()
        .flat_map(|n| {
            std::env::var_os("PATH")
                .map(|p| {
                    std::env::split_paths(&p)
                        .map(|d| d.join(n))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
        .collect()
    };
    candidates.into_iter().find(|p| p.is_file())
}

/// How a Linux Chrome starts: as a prepared launcher starts it (its accessibility on and the
/// flag), with its accessibility on but without the flag (started by another launcher on a
/// desktop whose accessibility is on), or with its accessibility off (not on the bus at all).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
enum Access {
    Prepared,
    NoFlag,
    Off,
}

/// A Chrome of its own (throwaway profile), stopped and removed on drop.
struct Chrome {
    child: Child,
    profile: PathBuf,
    browser: Browser,
}

impl Chrome {
    fn start(url: &str, extra: &[&str]) -> Chrome {
        Chrome::start_with(url, extra, Access::Prepared)
    }

    fn start_with(url: &str, extra: &[&str], access: Access) -> Chrome {
        let exe = chrome_program().expect("Chrome not found (set BASCULE_TEST_CHROME)");
        let profile = std::env::temp_dir().join(format!(
            "bascule-cic-e2e-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&profile).unwrap();
        let mut args = vec![format!("--user-data-dir={}", profile.display())];
        let mut cmd = Command::new(&exe);
        cmd.args(&args)
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-default-apps",
                "--disable-sync",
                // The extension opens claude.ai's page with the tabs API, which no pop-up blocker
                // stops; the fixture opens it with window.open.
                "--disable-popup-blocking",
                "--window-size=1100,800",
            ])
            .args(extra);
        if cfg!(target_os = "macos") {
            cmd.arg("--use-mock-keychain");
        }
        if cfg!(target_os = "linux") {
            cmd.arg("--password-store=basic")
                .env_remove("GNOME_ACCESSIBILITY")
                .env_remove("QT_ACCESSIBILITY");
            match access {
                // What a prepared launcher gives the browser.
                Access::Prepared => {
                    cmd.arg("--force-renderer-accessibility")
                        .env("ACCESSIBILITY_ENABLED", "1");
                }
                Access::NoFlag => {
                    cmd.env("ACCESSIBILITY_ENABLED", "1");
                }
                // Chromium then stays off the bus, whatever the desktop says.
                Access::Off => {
                    cmd.env("ACCESSIBILITY_ENABLED", "0");
                }
            }
        }
        let child = cmd
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(if debug() {
                Stdio::inherit()
            } else {
                Stdio::null()
            })
            .spawn()
            .expect("start Chrome");
        // Reopening a page goes to this same browser (its profile).
        args.truncate(1);
        let browser = Browser {
            exe: Some(exe),
            args,
            pids: vec![child.id()],
        };
        std::thread::sleep(Duration::from_secs(4));
        Chrome {
            child,
            profile,
            browser,
        }
    }
}

impl Drop for Chrome {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        // Its helper processes leave with it; the profile can then go.
        for _ in 0..10 {
            if std::fs::remove_dir_all(&self.profile).is_ok() || !self.profile.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

struct Outcome {
    result: anyhow::Result<Moved>,
    stages: Vec<String>,
    state: State,
    secs: f64,
}

/// One move: Claude in Chrome on `cic`, claude.ai on `claude`, moving to `target`. With
/// `signs_in`, the "user" signs claude.ai in with it once asked.
fn run(
    lang: &str,
    cic: Option<&str>,
    claude: Option<&str>,
    target: &str,
    signs_in: Option<&str>,
) -> Outcome {
    run_with(lang, cic, claude, target, signs_in, Access::Prepared)
}

fn run_with(
    lang: &str,
    cic: Option<&str>,
    claude: Option<&str>,
    target: &str,
    signs_in: Option<&str>,
    access: Access,
) -> Outcome {
    let server = Server::start(State {
        cic: cic.map(str::to_string),
        claude: claude.map(str::to_string),
        ..State::default()
    });
    let pages = Pages {
        options: format!("{}/options.html", server.origin()),
        claude: server.origin(),
        ..Pages::default()
    };
    let chrome = Chrome::start_with(&format!("{}?lang={lang}", pages.options), &[], access);
    let mut stages = vec![];
    let state = server.state.clone();
    let signs_in = signs_in.map(str::to_string);
    let started = std::time::Instant::now();
    // Whom it is signed in with is read first, and nothing is pressed for that but its menu.
    let who = match cic {
        None => Who::Out,
        Some(c) if c == target => Who::Target,
        Some(_) => Who::Other,
    };
    let seen = look_with(&pages, &chrome.browser, target);
    println!("look: {seen:?} in {:.1}s", started.elapsed().as_secs_f64());
    let seen = seen.map(|s| assert_eq!((s, state.lock().unwrap().logouts), (who, 0)));
    let result = seen.and_then(|()| {
        resign_with(&pages, &chrome.browser, target, 60, &|| true, |stage| {
            println!("stage: {stage}");
            stages.push(stage.to_string());
            if stage == "sign_in" {
                if let Some(who) = signs_in.clone() {
                    let state = state.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_secs(3));
                        state.lock().unwrap().claude = Some(who);
                    });
                }
            }
        })
    });
    let secs = started.elapsed().as_secs_f64();
    drop(chrome);
    let state = std::mem::take(&mut *server.state.lock().unwrap());
    println!("result: {result:?} in {secs:.1}s, stages {stages:?}, state {state:?}");
    Outcome {
        result,
        stages,
        state,
        secs,
    }
}

/// Where that Chrome's DevTools listen.
fn devtools_port(chrome: &Chrome) -> (u16, String) {
    // Chrome writes the port it chose, then its WebSocket path, in its profile.
    let file = chrome.profile.join("DevToolsActivePort");
    let mut endpoint = None;
    // Half a minute: the first Chrome of a new computer sorts its fonts before anything.
    for _ in 0..120 {
        if let Ok(text) = std::fs::read_to_string(&file) {
            let mut lines = text.lines();
            if let (Some(port), Some(path)) = (lines.next(), lines.next()) {
                if let Ok(port) = port.trim().parse::<u16>() {
                    endpoint = Some((port, path.trim().to_string()));
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    endpoint.expect("Chrome's DevTools port")
}

/// The same move through Chrome's DevTools protocol (`cdp.rs`, the way that needs Chrome's remote
/// debugging), straight to the test's own browser.
fn run_cdp(lang: &str, cic: Option<&str>, claude: Option<&str>, target: &str) -> Outcome {
    let server = Server::start(State {
        cic: cic.map(str::to_string),
        claude: claude.map(str::to_string),
        ..State::default()
    });
    let pages = Pages {
        options: format!("{}/options.html?lang={lang}", server.origin()),
        claude: server.origin(),
        ..Pages::default()
    };
    let chrome = Chrome::start("about:blank", &["--remote-debugging-port=0"]);
    let (port, path) = devtools_port(&chrome);
    let started = std::time::Instant::now();
    let result = Cdp::direct(port, &path).and_then(|mut cdp| {
        // claude.ai is where the test put it.
        cdp.resign_claude_in_chrome_at(&pages, target, &|| true, |_| Ok(()))
    });
    let secs = started.elapsed().as_secs_f64();
    drop(chrome);
    let state = std::mem::take(&mut *server.state.lock().unwrap());
    println!("result: {result:?} in {secs:.1}s, state {state:?}");
    Outcome {
        result,
        stages: vec![],
        state,
        secs,
    }
}

/// Claude Code's sign-in page as `claude auth login` hands it over (here on the fixture server,
/// its own address too).
fn code_url(server: &Server, lang: &str) -> String {
    let o = server.origin();
    format!(
        "{o}/oauth/authorize?code=true&client_id={}&response_type=code&redirect_uri={o}/cc/callback&state=st&login_hint=bob%40example.com&lang={lang}",
        bascule_core::cdp::CC_CLIENT
    )
}

/// A renewal's consent through the system's accessibility: Claude Bascule opened Claude Code's
/// page (here, Chrome starts on it), claude.ai being on `claude`.
fn renew(lang: &str, claude: Option<&str>, target: &str) -> Outcome {
    renew_when(false, lang, claude, target)
}

/// `renew`, `too_old`: claude.ai asks to sign in again before it lets Claude Code in.
fn renew_when(too_old: bool, lang: &str, claude: Option<&str>, target: &str) -> Outcome {
    let server = Server::start(State {
        claude: claude.map(str::to_string),
        too_old,
        ..State::default()
    });
    let pages = Pages {
        options: format!("{}/options.html", server.origin()),
        claude: server.origin(),
        state: Some("st".into()),
    };
    let chrome = Chrome::start(&code_url(&server, lang), &[]);
    let started = std::time::Instant::now();
    let result = authorize_with(&pages, &chrome.browser, target);
    let secs = started.elapsed().as_secs_f64();
    // Claude Code's address is reached a moment after the press.
    std::thread::sleep(Duration::from_secs(2));
    drop(chrome);
    let state = std::mem::take(&mut *server.state.lock().unwrap());
    println!("result: {result:?} in {secs:.1}s, state {state:?}");
    Outcome {
        result: result.map(|()| Moved::SignedIn),
        stages: vec![],
        state,
        secs,
    }
}

/// The same through Chrome's DevTools protocol: it opens the page itself.
fn renew_cdp(lang: &str, claude: Option<&str>, target: &str) -> Outcome {
    renew_cdp_when(false, lang, claude, target)
}

fn renew_cdp_when(too_old: bool, lang: &str, claude: Option<&str>, target: &str) -> Outcome {
    let server = Server::start(State {
        claude: claude.map(str::to_string),
        too_old,
        ..State::default()
    });
    let pages = Pages {
        options: format!("{}/options.html", server.origin()),
        claude: server.origin(),
        ..Pages::default()
    };
    let chrome = Chrome::start("about:blank", &["--remote-debugging-port=0"]);
    let (port, path) = devtools_endpoint(&chrome);
    let started = std::time::Instant::now();
    let url = code_url(&server, lang);
    let result = Cdp::direct(port, &path)
        .and_then(|mut cdp| cdp.authorize_claude_code_at(&pages, &url, target));
    let secs = started.elapsed().as_secs_f64();
    drop(chrome);
    let state = std::mem::take(&mut *server.state.lock().unwrap());
    println!("result: {result:?} in {secs:.1}s, state {state:?}");
    Outcome {
        result: result.map(|()| Moved::SignedIn),
        stages: vec![],
        state,
        secs,
    }
}

/// Chrome writes the port it chose, then its WebSocket path, in its profile.
fn devtools_endpoint(chrome: &Chrome) -> (u16, String) {
    let file = chrome.profile.join("DevToolsActivePort");
    for _ in 0..40 {
        if let Ok(text) = std::fs::read_to_string(&file) {
            let mut lines = text.lines();
            if let (Some(port), Some(path)) = (lines.next(), lines.next()) {
                if let Ok(port) = port.trim().parse::<u16>() {
                    return (port, path.trim().to_string());
                }
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    panic!("Chrome's DevTools port")
}

/// macOS: the test program needs the Accessibility permission, which a CI runner may not give.
fn allowed() -> bool {
    let st = bascule_core::a11y::state();
    println!("accessibility state: {st}");
    if st == "permission" {
        println!("::warning::This program is not allowed to use the macOS accessibility (System Settings > Privacy & Security > Accessibility): the end-to-end moves were not run.");
        return false;
    }
    true
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn moves_through_the_account_menu() {
    if !allowed() {
        return;
    }
    let o = run(
        "en",
        Some("alice@example.com"),
        Some("bob@example.com"),
        "bob@example.com",
        None,
    );
    o.result.unwrap();
    assert!(o.stages.is_empty());
    assert_eq!(o.state.logouts, 1);
    assert_eq!(o.state.approved, vec!["bob@example.com"]);
    assert_eq!(o.state.cic.as_deref(), Some("bob@example.com"));
    // Fast enough with nothing to wait for.
    assert!(o.secs < 60.0, "took {:.1}s", o.secs);
}

/// Claude in Chrome, on `from` (None: signed out along with claude.ai), goes to bob after claude.ai by itself: its
/// page shows nobody from `secs[0]` on, and bob from `secs[1]` on.
fn follows(devtools: bool, from: Option<&str>, secs: [u64; 2]) {
    let bob = "bob@example.com";
    let server = Server::start(State {
        cic: from.map(str::to_string),
        claude: Some(bob.into()),
        site_out: from.is_none(),
        ..State::default()
    });
    let pages = Pages {
        options: format!("{}/options.html", server.origin()),
        claude: server.origin(),
        ..Pages::default()
    };
    let state = server.state.clone();
    let goes = move || {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(secs[0]));
            state.lock().unwrap().busy = true;
            std::thread::sleep(Duration::from_secs(secs[1] - secs[0]));
            let mut st = state.lock().unwrap();
            (st.cic, st.busy, st.site_out) = (Some(bob.into()), false, false);
        });
    };
    let result = if devtools {
        let chrome = Chrome::start("about:blank", &["--remote-debugging-port=0"]);
        let (port, path) = devtools_port(&chrome);
        Cdp::direct(port, &path).and_then(|mut cdp| {
            cdp.resign_claude_in_chrome_at(&pages, bob, &|| true, |_| {
                goes();
                Ok(())
            })
        })
    } else {
        let chrome = Chrome::start(&pages.options, &[]);
        let who = look_with(&pages, &chrome.browser, bob).unwrap();
        assert_eq!(who, if from.is_some() { Who::Other } else { Who::Out });
        goes();
        resign_with(&pages, &chrome.browser, bob, 60, &|| true, |_| {})
    };
    let st = std::mem::take(&mut *server.state.lock().unwrap());
    println!("result: {result:?}, state {st:?}");
    assert_eq!(result.unwrap(), Moved::Followed);
    assert_eq!((st.logouts, st.approved.len()), (0, 0));
}

/// It loses what the person has in it when it is signed out: not when it is on its way, however slowly.
#[test]
#[ignore = "needs Chrome and a desktop session"]
fn follows_claude_ai_by_itself() {
    if !allowed() {
        return;
    }
    follows(false, Some("alice@example.com"), [1, 2]);
    follows(false, Some("alice@example.com"), [4, 16]);
    follows(false, None, [1, 3]);
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn devtools_follows_claude_ai_by_itself() {
    follows(true, Some("alice@example.com"), [1, 2]);
    follows(true, Some("alice@example.com"), [4, 16]);
    follows(true, None, [1, 3]);
}

/// Another switch comes four seconds after the move began, before Claude in Chrome is signed out: it is not.
fn left_by_another_switch(devtools: bool) {
    let (alice, bob) = ("alice@example.com", "bob@example.com");
    let server = Server::start(State {
        cic: Some(alice.into()),
        claude: Some(bob.into()),
        ..State::default()
    });
    let pages = Pages {
        options: format!("{}/options.html", server.origin()),
        claude: server.origin(),
        ..Pages::default()
    };
    let chrome = if devtools {
        Chrome::start("about:blank", &["--remote-debugging-port=0"])
    } else {
        Chrome::start(&pages.options, &[])
    };
    let port = devtools.then(|| devtools_port(&chrome));
    let start = std::time::Instant::now();
    let may = || start.elapsed() < Duration::from_secs(4);
    let result = match port {
        Some((port, path)) => Cdp::direct(port, &path)
            .and_then(|mut cdp| cdp.resign_claude_in_chrome_at(&pages, bob, &may, |_| Ok(()))),
        None => resign_with(&pages, &chrome.browser, bob, 60, &may, |_| {}),
    };
    let st = std::mem::take(&mut *server.state.lock().unwrap());
    println!("result: {result:?}, state {st:?}");
    assert!(result.unwrap_err().to_string().contains("did not follow"));
    assert_eq!((st.logouts, st.cic.as_deref()), (0, Some(alice)));
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn leaves_it_when_another_switch_comes() {
    if allowed() {
        left_by_another_switch(false);
    }
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn devtools_leaves_it_when_another_switch_comes() {
    left_by_another_switch(true);
}

/// Claude in Chrome is on the account: nothing in it is pressed.
#[test]
#[ignore = "needs Chrome and a desktop session"]
fn moves_nothing_when_it_is_there() {
    if !allowed() {
        return;
    }
    let bob = "bob@example.com";
    let o = run("en", Some(bob), Some(bob), bob, None);
    assert_eq!(o.result.unwrap(), Moved::Followed);
    assert_eq!((o.state.logouts, o.state.approved.len()), (0, 0));
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn devtools_moves_nothing_when_it_is_there() {
    let bob = "bob@example.com";
    let o = run_cdp("en", Some(bob), Some(bob), bob);
    assert_eq!(o.result.unwrap(), Moved::Already);
    assert_eq!((o.state.logouts, o.state.approved.len()), (0, 0));
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn moves_in_other_languages() {
    if !allowed() {
        return;
    }
    for lang in ["fr", "ja"] {
        let o = run(
            lang,
            Some("alice@example.com"),
            Some("bob@example.com"),
            "bob@example.com",
            None,
        );
        o.result.unwrap();
        assert_eq!(o.state.approved, vec!["bob@example.com"], "{lang}");
    }
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn signs_in_when_signed_out() {
    if !allowed() {
        return;
    }
    let o = run("en", None, Some("bob@example.com"), "bob@example.com", None);
    o.result.unwrap();
    assert_eq!(o.state.logouts, 0);
    assert_eq!(o.state.cic.as_deref(), Some("bob@example.com"));
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn never_approves_another_account() {
    if !allowed() {
        return;
    }
    let o = run(
        "en",
        Some("alice@example.com"),
        Some("carol@example.com"),
        "bob@example.com",
        None,
    );
    let e = o.result.unwrap_err().to_string();
    assert!(e.contains("not signed in with bob@example.com"), "{e}");
    assert!(o.state.approved.is_empty());
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn waits_for_the_user_to_sign_in_to_claude_ai() {
    if !allowed() {
        return;
    }
    let o = run(
        "en",
        Some("alice@example.com"),
        None,
        "bob@example.com",
        Some("bob@example.com"),
    );
    o.result.unwrap();
    assert_eq!(o.stages, vec!["sign_in", "approving"]);
    assert_eq!(o.state.approved, vec!["bob@example.com"]);
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn devtools_moves_through_the_account_menu() {
    let o = run_cdp(
        "en",
        Some("alice@example.com"),
        Some("bob@example.com"),
        "bob@example.com",
    );
    o.result.unwrap();
    assert_eq!(o.state.logouts, 1);
    assert_eq!(o.state.approved, vec!["bob@example.com"]);
    assert_eq!(o.state.cic.as_deref(), Some("bob@example.com"));
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn devtools_moves_in_other_languages() {
    for lang in ["fr", "ja"] {
        let o = run_cdp(
            lang,
            Some("alice@example.com"),
            Some("bob@example.com"),
            "bob@example.com",
        );
        o.result.unwrap();
        assert_eq!(o.state.approved, vec!["bob@example.com"], "{lang}");
    }
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn devtools_signs_in_when_signed_out() {
    let o = run_cdp("en", None, Some("bob@example.com"), "bob@example.com");
    o.result.unwrap();
    assert_eq!(o.state.logouts, 0);
    assert_eq!(o.state.cic.as_deref(), Some("bob@example.com"));
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn devtools_never_approves_another_account() {
    let o = run_cdp(
        "en",
        Some("alice@example.com"),
        Some("carol@example.com"),
        "bob@example.com",
    );
    let e = o.result.unwrap_err().to_string();
    assert!(e.contains("not signed in with bob@example.com"), "{e}");
    assert!(o.state.approved.is_empty());
}

/// Linux: a Chrome that joined the accessibility bus without `--force-renderer-accessibility` (a
/// launcher Claude Bascule did not prepare, on a desktop whose accessibility is on) shows no page
/// there until an assistive technology uses it: the move turns its pages' accessibility on and
/// goes on, no restart needed.
#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs Chrome and a desktop session"]
fn linux_turns_on_the_pages_of_a_chrome_started_without_the_flag() {
    let o = run_with(
        "en",
        Some("alice@example.com"),
        Some("bob@example.com"),
        "bob@example.com",
        None,
        Access::NoFlag,
    );
    o.result.unwrap();
    assert_eq!(o.state.logouts, 1);
    assert_eq!(o.state.approved, vec!["bob@example.com"]);
    assert_eq!(o.state.cic.as_deref(), Some("bob@example.com"));
}

/// Linux: a Chrome started with its accessibility off is not on the bus (Claude Bascule's state
/// then says it follows from Chrome's next start), and a move fails with the cause that makes it
/// wait instead of asking anything.
#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs Chrome and a desktop session"]
fn linux_a_chrome_off_the_bus_is_told_apart() {
    let on = Chrome::start_with("about:blank", &[], Access::NoFlag);
    assert_eq!(
        bascule_core::a11y::on_bus(&on.browser.pids),
        Some(true),
        "a Chrome started with its accessibility on joins the bus"
    );
    drop(on);
    let server = Server::start(State {
        cic: Some("alice@example.com".into()),
        claude: Some("bob@example.com".into()),
        ..State::default()
    });
    let pages = Pages {
        options: format!("{}/options.html", server.origin()),
        claude: server.origin(),
        ..Pages::default()
    };
    let off = Chrome::start_with(&pages.options, &[], Access::Off);
    assert_eq!(bascule_core::a11y::on_bus(&off.browser.pids), Some(false));
    let e = resign_with(
        &pages,
        &off.browser,
        "bob@example.com",
        60,
        &|| true,
        |_| {},
    )
    .unwrap_err()
    .to_string();
    drop(off);
    println!("off the bus: {e}");
    assert_eq!(
        bascule_core::cic::cause(&e),
        bascule_core::cic::Cause::Chrome,
        "{e}"
    );
    assert_eq!(server.state.lock().unwrap().logouts, 0);
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn renews_claude_code_for_the_account_only() {
    if !allowed() {
        return;
    }
    for lang in ["en", "fr"] {
        let o = renew(lang, Some("bob@example.com"), "bob@example.com");
        o.result.unwrap();
        assert_eq!(o.state.code_approved, vec!["bob@example.com"], "{lang}");
        assert_eq!(o.state.callbacks, 1, "{lang}");
        // Claude in Chrome is left alone.
        assert!(o.state.approved.is_empty() && o.state.logouts == 0);
        assert!(o.secs < 60.0, "took {:.1}s", o.secs);
    }
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn renews_never_for_another_account() {
    if !allowed() {
        return;
    }
    let o = renew("en", Some("carol@example.com"), "bob@example.com");
    let e = o.result.unwrap_err().to_string();
    assert!(e.contains("not signed in with bob@example.com"), "{e}");
    assert!(o.state.code_approved.is_empty());
    assert_eq!(o.state.callbacks, 0);
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn renews_with_claude_ai_signed_out_needs_the_user() {
    if !allowed() {
        return;
    }
    let o = renew("en", None, "bob@example.com");
    let e = o.result.unwrap_err().to_string();
    assert_eq!(
        bascule_core::cic::cause(&e),
        bascule_core::cic::Cause::SignIn,
        "{e}"
    );
    assert!(o.state.code_approved.is_empty());
    // Nobody is waited for.
    assert!(o.secs < 30.0, "took {:.1}s", o.secs);
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn devtools_renews_claude_code_for_the_account_only() {
    for lang in ["en", "ja"] {
        let o = renew_cdp(lang, Some("bob@example.com"), "bob@example.com");
        o.result.unwrap();
        assert_eq!(o.state.code_approved, vec!["bob@example.com"], "{lang}");
        assert_eq!(o.state.callbacks, 1, "{lang}");
    }
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn devtools_renews_never_for_another_account() {
    let o = renew_cdp("en", Some("carol@example.com"), "bob@example.com");
    let e = o.result.unwrap_err().to_string();
    assert!(e.contains("not signed in with bob@example.com"), "{e}");
    assert!(o.state.code_approved.is_empty());
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn devtools_renews_with_claude_ai_signed_out_needs_the_user() {
    let o = renew_cdp("en", None, "bob@example.com");
    let e = o.result.unwrap_err().to_string();
    assert_eq!(
        bascule_core::cic::cause(&e),
        bascule_core::cic::Cause::SignIn,
        "{e}"
    );
    assert!(o.state.code_approved.is_empty());
}

/// What claude.ai answers when the account's sign-in is too old for Claude Code: its sign-in page,
/// though the session works. Reported as such at once, nothing pressed.
fn asks_again(o: Outcome) {
    let e = o.result.unwrap_err().to_string();
    assert_eq!(
        bascule_core::cic::cause(&e),
        bascule_core::cic::Cause::Reauth,
        "{e}"
    );
    assert!(o.state.code_approved.is_empty());
    assert!(o.secs < 30.0, "took {:.1}s", o.secs);
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn renews_with_a_sign_in_too_old_says_so() {
    if allowed() {
        let bob = "bob@example.com";
        asks_again(renew_when(true, "en", Some(bob), bob));
    }
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn devtools_renews_with_a_sign_in_too_old_says_so() {
    let bob = "bob@example.com";
    asks_again(renew_cdp_when(true, "en", Some(bob), bob));
}
