//! End-to-end test of the unattended Claude in Chrome move: a real Chrome, started with a
//! throwaway profile, shows fixture pages that stand in for Claude in Chrome's options page and
//! claude.ai's consent and sign-in pages (`tests/fixtures/cic`), served here. The system's
//! accessibility (`a11y::Hand`) drives them like the real ones, with the same steps (`a11y_flow.rs`) and
//! without the Connector: it presses the consent itself. The whole move, with the service and the Connector,
//! is `tools/moves-e2e.py`.
//! The `renews_` tests do the same for a Claude Code sign-in renewal: Claude Code's consent page
//! (`code-authorize.html`) approved for the account (`Hand::authorize`), which sends the browser to Claude
//! Code's own address (served here too).
//!
//! Needs Chrome and a desktop session, so it is ignored by default:
//!   cargo test -p bascule-core --test cic_e2e -- --ignored --nocapture --test-threads=1
//! On Linux, run it through `tools/cic-e2e-linux.sh`, which gives it a session of its own
//! (accessibility bus, display) and never touches the desktop's. `BASCULE_TEST_CHROME` points at
//! another Chrome program. macOS needs the Accessibility permission for the test program (the
//! accessibility tests say so and stop when it is missing).

use bascule_core::a11y::{
    Browser, Hand, How, Pages, Plan, Who, Word, CHECKING, SIGNED_OUT, SIGNING_OUT,
};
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
/// hCaptcha's frame: its own buttons, by the names they have there.
const CAPTCHA: &str = r#"<!doctype html><title>hCaptcha</title><p>Please click each image containing a boat</p>
<button>Skip Challenge</button><button aria-haspopup="true" aria-label="About hCaptcha &amp; Accessibility Options">i</button>
<button aria-label="hCaptcha logo, opens new window with more information">h</button>"#;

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
    /// How many times its options page was loaded again, as the Connector does. One of its menus is open.
    loads: u32,
    menu: bool,
    /// claude.ai answers a press of its consent with a check that a person is there, and how often it was pressed.
    captcha: bool,
    pressed: u32,
    /// It looks for so long whether a person is there, by itself, before it answers (ms): each press starts that over.
    looks: u32,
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
            let code = target.contains(bascule_core::pages::CC_CLIENT);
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
        ("POST", "/menu") => {
            state.lock().unwrap().menu = body == b"true";
            respond(s, "204 No Content", "text/plain", "", "")
        }
        ("GET", "/login") => respond(s, "200 OK", html, "", LOGIN),
        ("GET", "/captcha") => respond(s, "200 OK", html, "", CAPTCHA),
        ("POST", "/pressed") => {
            state.lock().unwrap().pressed += 1;
            respond(s, "204 No Content", "text/plain", "", "")
        }
        ("GET", "/state") => {
            let st = state.lock().unwrap();
            // Its sign-in page goes back once the user signed in: not with the sign-in there was.
            let claude = st.claude.as_ref().filter(|_| !st.too_old);
            let v = serde_json::json!({"cic": st.cic, "claude": claude, "busy": st.busy, "site_out": st.site_out, "loads": st.loads, "captcha": st.captcha, "looks": st.looks});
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

/// How a Linux Chrome starts: as a prepared launcher starts it (it joins the accessibility bus, and builds
/// its pages' accessibility once a move asks for it), or with its accessibility off (not on the bus at
/// all).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
enum Access {
    Prepared,
    Off,
}

/// A Chrome of its own (throwaway profile), stopped and removed on drop.
struct Chrome {
    child: Child,
    profile: PathBuf,
    browser: Browser,
}

impl Chrome {
    /// Open `url` in this very browser, as a second start of the program on its profile does.
    fn open(&self, url: &str) -> bool {
        Command::new(self.browser.exe.as_ref().unwrap())
            .arg(format!("--user-data-dir={}", self.profile.display()))
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok()
    }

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
        let mut cmd = Command::new(&exe);
        cmd.arg(format!("--user-data-dir={}", profile.display()))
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
        let browser = Browser {
            exe: Some(exe),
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
    result: anyhow::Result<How>,
    stages: Vec<String>,
    state: State,
    secs: f64,
}

/// Claude in Chrome does not follow by itself here, and nobody else presses the consent.
const PLAN: Plan = Plan {
    follow: 1.0,
    patience: 1.0,
    person: false,
};

/// One move: Claude in Chrome on `cic`, claude.ai on `claude`, moving to `target`.
fn run(lang: &str, cic: Option<&str>, claude: Option<&str>, target: &str) -> Outcome {
    let state = State {
        cic: cic.map(str::to_string),
        claude: claude.map(str::to_string),
        ..State::default()
    };
    play(lang, state, target)
}

fn play(lang: &str, state: State, target: &str) -> Outcome {
    let from = seen(state.cic.as_deref(), target);
    let server = Server::start(state);
    let pages = Pages {
        options: format!("{}/options.html", server.origin()),
        claude: server.origin(),
        ..Pages::default()
    };
    let url = format!("{}?lang={lang}", pages.options);
    let chrome = Chrome::start(&url, &[]);
    let mut stages = vec![];
    let started = std::time::Instant::now();
    let result = Hand::new(pages, &chrome.browser).and_then(|mut h| {
        h.show()?;
        // Whom it is signed in with is read first, and nothing is touched for that.
        assert_eq!(h.look(target, reload(&server))?, from);
        {
            // Nor is the account's menu left open: the keyboard would be in it.
            let st = server.state.lock().unwrap();
            assert_eq!((st.logouts, st.menu), (0, false));
        }
        // The page that follows the consent stays in front of the options here.
        let again = || chrome.open(&url);
        let note = |stage: &str| stages.push(stage.to_string());
        let word = || Word::Nothing;
        h.resign(target, &PLAN, &|| true, &word, again, reload(&server), note)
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

/// What the Connector does for a move: the options page loads again.
fn reload(server: &Server) -> impl FnMut() {
    let state = server.state.clone();
    move || state.lock().unwrap().loads += 1
}

fn seen(cic: Option<&str>, target: &str) -> Who {
    match cic {
        None => Who::Out,
        Some(c) if c == target => Who::Target,
        Some(_) => Who::Other,
    }
}

/// Claude Code's sign-in page as `claude auth login` hands it over (here on the fixture server,
/// its own address too).
fn code_url(server: &Server, lang: &str) -> String {
    let o = server.origin();
    format!(
        "{o}/oauth/authorize?code=true&client_id={}&response_type=code&redirect_uri={o}/cc/callback&state=st&login_hint=bob%40example.com&lang={lang}",
        bascule_core::pages::CC_CLIENT
    )
}

/// A renewal's consent through the system's accessibility: Claude Bascule opened Claude Code's
/// page (here, Chrome starts on it), claude.ai being on `claude`.
fn renew(lang: &str, claude: Option<&str>, target: &str) -> Outcome {
    renew_when(false, lang, claude, target)
}

/// `renew`, `too_old`: claude.ai asks to sign in again before it lets Claude Code in.
fn renew_when(too_old: bool, lang: &str, claude: Option<&str>, target: &str) -> Outcome {
    let state = State {
        claude: claude.map(str::to_string),
        too_old,
        ..State::default()
    };
    renew_on(state, lang, target)
}

fn renew_on(state: State, lang: &str, target: &str) -> Outcome {
    let server = Server::start(state);
    let pages = Pages {
        options: format!("{}/options.html", server.origin()),
        claude: server.origin(),
        state: Some("st".into()),
    };
    let chrome = Chrome::start(&code_url(&server, lang), &[]);
    let started = std::time::Instant::now();
    let result = Hand::new(pages, &chrome.browser)
        .and_then(|mut h| h.authorize(target))
        .map(|_| How::SignedIn);
    let secs = started.elapsed().as_secs_f64();
    // Claude Code's address is reached a moment after the press.
    std::thread::sleep(Duration::from_secs(2));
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

/// macOS: the test program needs the Accessibility permission. Without it nothing is played: that is a failure
/// in CI, where a green job says that it was.
fn allowed() -> bool {
    let st = bascule_core::a11y::look(&Default::default()).state;
    println!("accessibility state: {st}");
    if st != "permission" {
        return true;
    }
    let why = "this program is not allowed to use the macOS accessibility (System Settings > Privacy & Security > Accessibility): nothing was played";
    assert!(std::env::var_os("CI").is_none(), "{why}");
    println!("{why}");
    false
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
    );
    assert_eq!(o.result.unwrap(), How::SignedIn);
    assert_eq!(o.stages, [SIGNING_OUT, SIGNED_OUT]);
    assert_eq!(o.state.logouts, 1);
    assert_eq!(o.state.approved, vec!["bob@example.com"]);
    assert_eq!(o.state.cic.as_deref(), Some("bob@example.com"));
    // Fast enough with nothing to wait for.
    assert!(o.secs < 60.0, "took {:.1}s", o.secs);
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
        );
        o.result.unwrap();
        assert_eq!(o.state.approved, vec!["bob@example.com"], "{lang}");
    }
}

/// claude.ai answers the press of its consent with a captcha, in a frame of another site: it is not pressed again, and it
/// goes on from the person's answer.
#[test]
#[ignore = "needs Chrome and a desktop session"]
fn leaves_a_captcha_to_the_person() {
    if !allowed() {
        return;
    }
    let state = State {
        cic: Some("alice@example.com".into()),
        claude: Some("bob@example.com".into()),
        captcha: true,
        ..State::default()
    };
    let o = play("en", state, "bob@example.com");
    assert_eq!(o.result.unwrap(), How::SignedIn);
    assert_eq!(o.stages, [SIGNING_OUT, SIGNED_OUT, CHECKING]);
    assert_eq!(o.state.pressed, 1);
    assert_eq!(o.state.cic.as_deref(), Some("bob@example.com"));
}

/// claude.ai takes its time to answer the press of a consent, which a second press starts over.
#[test]
#[ignore = "needs Chrome and a desktop session"]
fn gives_a_press_the_time_it_takes() {
    if !allowed() {
        return;
    }
    let slow = || State {
        cic: Some("alice@example.com".into()),
        claude: Some("bob@example.com".into()),
        looks: 15_000,
        ..State::default()
    };
    let o = play("fr", slow(), "bob@example.com");
    assert_eq!(o.result.unwrap(), How::SignedIn);
    assert_eq!((o.state.pressed, o.state.approved.len()), (1, 1));
    let o = renew_on(slow(), "fr", "bob@example.com");
    o.result.unwrap();
    assert_eq!((o.state.pressed, o.state.code_approved.len()), (1, 1));
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn signs_in_when_signed_out() {
    if !allowed() {
        return;
    }
    let o = run("en", None, Some("bob@example.com"), "bob@example.com");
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
    );
    let e = o.result.unwrap_err().to_string();
    assert!(e.contains("not signed in with bob@example.com"), "{e}");
    assert!(o.state.approved.is_empty());
}

/// Claude in Chrome, on `from` (None: signed out along with claude.ai), while claude.ai goes to bob: what `then`
/// does with it meanwhile, and whether it `may` be signed out.
fn goes(
    from: Option<&str>,
    then: impl FnOnce(Arc<Mutex<State>>) + Send + 'static,
    may: &dyn Fn() -> bool,
) -> (anyhow::Result<How>, State) {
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
    let chrome = Chrome::start(&pages.options, &[]);
    let plan = Plan {
        follow: 6.0,
        ..PLAN
    };
    let state = server.state.clone();
    let result = Hand::new(pages, &chrome.browser).and_then(|mut h| {
        h.show()?;
        assert_eq!(h.look(bob, reload(&server))?, seen(from, bob));
        std::thread::spawn(move || then(state));
        let word = || Word::Nothing;
        h.resign(bob, &plan, may, &word, || false, reload(&server), |_| {})
    });
    drop(chrome);
    let state = std::mem::take(&mut *server.state.lock().unwrap());
    println!("result: {result:?}, state {state:?}");
    (result, state)
}

/// It loses what the person has in it when it is signed out: not when it is on its way, however slowly.
#[test]
#[ignore = "needs Chrome and a desktop session"]
fn follows_claude_ai_by_itself() {
    if !allowed() {
        return;
    }
    let alice = Some("alice@example.com");
    // Its page shows nobody from the first second on, and bob from the second.
    for (from, busy, there) in [(alice, 1, 2), (alice, 4, 16), (None, 1, 3)] {
        let (result, st) = goes(
            from,
            move |state| {
                std::thread::sleep(Duration::from_secs(busy));
                state.lock().unwrap().busy = true;
                std::thread::sleep(Duration::from_secs(there - busy));
                let mut st = state.lock().unwrap();
                (st.cic, st.busy, st.site_out) = (Some("bob@example.com".into()), false, false);
            },
            &|| true,
        );
        assert_eq!(result.unwrap(), How::Followed);
        assert_eq!((st.logouts, st.approved.len()), (0, 0));
    }
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn leaves_it_when_another_switch_comes() {
    if !allowed() {
        return;
    }
    let alice = Some("alice@example.com");
    let start = std::time::Instant::now();
    // It may be at first, then not any more, before the time it has to follow is over.
    let may = || start.elapsed() < Duration::from_secs(2);
    let (result, st) = goes(alice, |_| (), &may);
    assert!(result.unwrap_err().to_string().contains("did not follow"));
    assert_eq!((st.logouts, st.cic.as_deref()), (0, alice));
}

/// claude.ai is signed out: its sign-in page ends the move at once, and says why.
fn says_claude_ai_is_signed_out(o: Outcome) {
    let e = o.result.unwrap_err().to_string();
    let cause = bascule_core::cic::cause(&e);
    assert_eq!(cause, bascule_core::cic::Cause::SignIn, "{e}");
    assert_eq!(o.stages, [SIGNING_OUT, SIGNED_OUT]);
    assert!(o.secs < 40.0, "took {:.1}s", o.secs);
}

#[test]
#[ignore = "needs Chrome and a desktop session"]
fn says_when_claude_ai_is_signed_out() {
    if allowed() {
        let alice = Some("alice@example.com");
        says_claude_ai_is_signed_out(run("en", alice, None, "bob@example.com"));
    }
}

/// Linux: a Chrome started with its accessibility off is not on the bus (Claude Bascule's state
/// then says it follows from Chrome's next start), and a move fails with the cause that makes it
/// wait instead of asking anything.
#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs Chrome and a desktop session"]
fn linux_a_chrome_off_the_bus_is_told_apart() {
    let on = Chrome::start_with("about:blank", &[], Access::Prepared);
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
    let e = Hand::new(pages, &off.browser)
        .and_then(|mut h| h.show())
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

/// A move opens its page in a browser that runs only: its own lock says whether it does, on each system.
#[test]
#[ignore = "needs Chrome and a desktop session"]
fn says_by_its_lock_whether_it_runs() {
    let mut chrome = Chrome::start("about:blank", &[]);
    let profile = chrome.profile.clone();
    let its = bascule_core::platform::Browser {
        id: "chrome".into(),
        name: "Google Chrome".into(),
        exe: chrome.browser.exe.clone().unwrap(),
        page: String::new(),
        extension_dir: None,
        works: true,
    };
    let says = |runs: bool| {
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while bascule_core::place::runs(&its, &profile) != runs {
            assert!(std::time::Instant::now() < end, "runs: {runs}");
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    says(true);
    chrome.child.kill().unwrap();
    chrome.child.wait().unwrap();
    says(false);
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
