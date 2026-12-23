//! Driving Chrome through its DevTools protocol, to move the Claude in Chrome extension from one
//! account to another without the user: it cannot be reached by another extension (Chrome isolates
//! extensions), but the browser's remote debugging, once the user allows it in
//! `chrome://inspect/#remote-debugging`, can open its options page and click like a person would.
//! Chrome asks the user to allow each new connection: one connection is kept open while the
//! browser runs. Cookies only pass through and are never logged.

use crate::a11y::{names, Moved, Named, Who, CHANGES, FOLLOW, LEFT, NOBODY, UNNAMED};
use crate::sync::Mutex;
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tungstenite::{Message, WebSocket};

pub const CIC_ID: &str = "fcoeoabgfenejglbffodgkkbkcdhcgfn";
pub const CIC_CLIENT: &str = "dae2cad8-15c5-43d2-9046-fcaecc135fa4";
/// Claude Code's client on claude.ai's consent page (`claude auth login`, Claude Code 2.1.352).
pub const CC_CLIENT: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";

/// Claude in Chrome's buttons in its own languages (its i18n ids PlBReUqqzW and odXlk858Gb).
pub(crate) const LOGOUT: &[&str] = &[
    "Abmelden",
    "Cerrar sesión",
    "Esci",
    "Keluar",
    "Log out",
    "Sair",
    "Se déconnecter",
    "लॉग आउट करें",
    "ログアウト",
    "로그아웃",
];
pub(crate) const SIGNIN: &[&str] = &[
    "Accedi",
    "Anmelden",
    "Fazer login",
    "Iniciar sesión",
    "Log in",
    "Masuk",
    "Se connecter",
    "लॉग इन करें",
    "ログイン",
    "로그인",
];
/// Its button when it asks whether to go on as the account claude.ai is on (« Continue as …? », its i18n id
/// acrOozm08x, 1.0.121).
pub(crate) const CONTINUE: &[&str] = &[
    "Weiter",
    "Continue",
    "Continuar",
    "Continuer",
    "जारी रखें",
    "Lanjutkan",
    "Continua",
    "続ける",
    "계속",
];
/// Its button once it was signed out along with claude.ai, which it follows (« Sign in on claude.ai », id
/// Q6DdancLr/).
pub(crate) const SITE_SIGNIN: &[&str] = &[
    "Auf claude.ai anmelden",
    "Sign in on claude.ai",
    "Inicia sesión en claude.ai",
    "Iniciar sesión en claude.ai",
    "Connectez-vous sur claude.ai",
    "claude.ai पर साइन इन करें",
    "Masuk di claude.ai",
    "Accedi su claude.ai",
    "claude.aiでサインイン",
    "claude.ai에서 로그인",
    "Entrar em claude.ai",
];
/// claude.ai's consent page.
pub(crate) const APPROVE: &[&str] = &[
    "Autoriser",
    "Authorize",
    "Allow",
    "Autorisieren",
    "Zulassen",
    "Autorizar",
    "Permitir",
    "Autorizza",
    "Consenti",
    "Izinkan",
    "許可",
    "허용",
    "अनुमति दें",
];

/// Profile folders of Chromium-based browsers, where a running browser with remote debugging
/// writes `DevToolsActivePort` (port, then the browser's WebSocket path).
fn profile_dirs() -> Vec<PathBuf> {
    let home = crate::paths::home_dir();
    if cfg!(windows) {
        let local = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Local"));
        [
            "Google\\Chrome",
            "Microsoft\\Edge",
            "BraveSoftware\\Brave-Browser",
            "Chromium",
            "Vivaldi",
        ]
        .iter()
        .map(|p| local.join(p).join("User Data"))
        .collect()
    } else if cfg!(target_os = "macos") {
        let sup = home.join("Library").join("Application Support");
        [
            "Google/Chrome",
            "Microsoft Edge",
            "BraveSoftware/Brave-Browser",
            "Chromium",
            "Vivaldi",
        ]
        .iter()
        .map(|p| sup.join(p))
        .collect()
    } else {
        let conf = home.join(".config");
        [
            "google-chrome",
            "microsoft-edge",
            "BraveSoftware/Brave-Browser",
            "chromium",
            "vivaldi",
        ]
        .iter()
        .map(|p| conf.join(p))
        .collect()
    }
}

/// Whether Claude in Chrome is installed in a profile of a Chromium-based browser (its folder
/// under `Extensions`; Chrome's other channels and Flatpak installs too). None when no browser
/// profile was found at all. Only used to avoid asking for what nobody needs (the macOS
/// permission, preparing Linux launchers), never to skip a move.
pub fn cic_installed() -> Option<bool> {
    let mut roots = profile_dirs();
    // Chrome's other channels.
    let home = crate::paths::home_dir();
    if cfg!(windows) {
        let local = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Local"));
        for c in ["Chrome Beta", "Chrome Dev", "Chrome SxS"] {
            roots.push(local.join("Google").join(c).join("User Data"));
        }
    } else if cfg!(target_os = "macos") {
        let sup = home
            .join("Library")
            .join("Application Support")
            .join("Google");
        for c in ["Chrome Beta", "Chrome Dev", "Chrome Canary"] {
            roots.push(sup.join(c));
        }
    } else {
        for c in ["google-chrome-beta", "google-chrome-unstable"] {
            roots.push(home.join(".config").join(c));
        }
    }
    if cfg!(target_os = "linux") {
        let var = crate::paths::home_dir().join(".var").join("app");
        for (app, dir) in [
            ("com.google.Chrome", "google-chrome"),
            ("org.chromium.Chromium", "chromium"),
            ("com.brave.Browser", "BraveSoftware/Brave-Browser"),
            ("com.microsoft.Edge", "microsoft-edge"),
            ("com.vivaldi.Vivaldi", "vivaldi"),
        ] {
            roots.push(var.join(app).join("config").join(dir));
        }
    }
    let mut seen = false;
    for root in roots {
        let Ok(profiles) = std::fs::read_dir(&root) else {
            continue;
        };
        seen = true;
        for p in profiles.flatten() {
            if p.path().join("Extensions").join(CIC_ID).is_dir() {
                return Some(true);
            }
        }
    }
    seen.then_some(false)
}

/// The browser endpoint (port, path) when remote debugging is on.
pub fn endpoint() -> Option<(u16, String)> {
    for d in profile_dirs() {
        if let Ok(text) = std::fs::read_to_string(d.join("DevToolsActivePort")) {
            let mut lines = text.lines();
            let port = lines.next()?.trim().parse().ok()?;
            let path = lines.next().unwrap_or("").trim().to_string();
            if TcpStream::connect_timeout(
                &(std::net::Ipv4Addr::LOCALHOST, port).into(),
                Duration::from_millis(300),
            )
            .is_ok()
            {
                return Some((port, path));
            }
        }
    }
    None
}

/// The connection to Chrome lives in a small process of its own (`bascule cdp-keeper`), so that
/// restarting or updating the service does not make Chrome ask again: one "Allow" per browser run.
/// The keeper relays one JSON request per line: {id, method, params, sessionId?} → {id, result|error}.
pub fn keeper_paths(paths: &crate::paths::Paths) -> (PathBuf, PathBuf) {
    (paths.state.join("cdp.sock"), paths.state.join("cdp.json"))
}

/// Run the keeper: connect to the browser (Chrome asks the user), serve until the browser closes.
pub fn run_keeper(paths: &crate::paths::Paths) -> Result<()> {
    let (port, path) = endpoint().context("Chrome remote debugging is off")?;
    let stream = TcpStream::connect(("127.0.0.1", port)).context("connect to Chrome")?;
    stream.set_read_timeout(Some(Duration::from_secs(180)))?;
    let (ws, _) = tungstenite::client(format!("ws://127.0.0.1:{port}{path}"), stream)
        .map_err(|e| anyhow::anyhow!("Chrome refused the connection: {e}"))?;
    ws.get_ref()
        .set_read_timeout(Some(Duration::from_secs(60)))?;
    let ws = std::sync::Arc::new(Mutex::new((ws, 0u64)));
    // Chrome answered: we are allowed.
    relay(&ws, json!({"method": "Browser.getVersion", "params": {}}))?;
    let (sock, json_file) = keeper_paths(paths);
    crate::store::private_dir(&paths.state)?;
    let serve = {
        let ws = ws.clone();
        move |stream: crate::platform::Stream, key: Option<&str>| {
            use std::io::{BufReader, Write};
            let Ok(mut w) = stream.try_clone() else {
                return;
            };
            let _ = w.set_write_timeout(Some(Duration::from_secs(30)));
            let mut r = BufReader::new(stream);
            // The service keeps its connection open between two moves.
            while let Ok(Some(line)) = crate::control::read_line(&mut r, 16 << 20, OPEN) {
                let Ok(req) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if key.is_some() && req.get("key").and_then(Value::as_str) != key {
                    let _ = writeln!(w, "{}", json!({"id": req.get("id"), "error": "bad key"}));
                    continue;
                }
                let out = match relay(&ws, req.clone()) {
                    Ok(v) => json!({"id": req.get("id"), "result": v}),
                    Err(e) => json!({"id": req.get("id"), "error": format!("{e:#}")}),
                };
                if writeln!(w, "{out}").is_err() {
                    break;
                }
            }
        }
    };
    let quiet = |_: &str| {};
    #[cfg(unix)]
    {
        let _ = std::fs::remove_file(&sock);
        let listener = std::os::unix::net::UnixListener::bind(&sock)?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600))?;
        crate::store::atomic_write(&json_file, &json!({"pid": std::process::id()}))?;
        let accept = move || Ok(crate::platform::Stream::Unix(listener.accept()?.0));
        crate::control::listen("keeper", 32, accept, move |s| serve(s, None), quiet)?;
    }
    #[cfg(not(unix))]
    {
        let _ = &sock;
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
        let key = crate::platform::random_key();
        crate::store::atomic_write(
            &json_file,
            &json!({"port": listener.local_addr()?.port(), "key": key, "pid": std::process::id()}),
        )?;
        let accept = move || Ok(crate::platform::Stream::Tcp(listener.accept()?.0));
        crate::control::listen("keeper", 32, accept, move |s| serve(s, Some(&key)), quiet)?;
    }
    watch_browser(ws)
}

/// How long a connection of the service's may stay open with nothing asked.
const OPEN: Duration = Duration::from_secs(24 * 3600);

/// The keeper ends with the browser: checked every 20 s.
fn watch_browser(ws: std::sync::Arc<Mutex<(WebSocket<TcpStream>, u64)>>) -> ! {
    loop {
        std::thread::sleep(Duration::from_secs(20));
        if relay(&ws, json!({"method": "Browser.getVersion", "params": {}})).is_err() {
            std::process::exit(0);
        }
    }
}

fn relay(ws: &Mutex<(WebSocket<TcpStream>, u64)>, req: Value) -> Result<Value> {
    let mut g = ws.lock().unwrap();
    g.1 += 1;
    let id = g.1;
    let mut msg = json!({"id": id, "method": req["method"], "params": req.get("params").cloned().unwrap_or(json!({}))});
    if let Some(s) = req.get("sessionId").filter(|v| !v.is_null()) {
        msg["sessionId"] = s.clone();
    }
    g.0.send(Message::Text(msg.to_string()))?;
    loop {
        let Message::Text(t) = g.0.read()? else {
            continue;
        };
        let v: Value = serde_json::from_str(&t)?;
        if v.get("id").and_then(Value::as_u64) == Some(id) {
            if let Some(e) = v.get("error") {
                bail!(
                    "{}: {}",
                    req["method"].as_str().unwrap_or("?"),
                    e.get("message").and_then(Value::as_str).unwrap_or("error")
                );
            }
            return Ok(v.get("result").cloned().unwrap_or(Value::Null));
        }
    }
}

/// Start the keeper on its own: it outlives the service's restarts and updates. Linux: a systemd
/// unit of its own (the service's stops all its processes). macOS, and Linux without systemd: a
/// process group of its own (launchd stops the service's group). Windows: nothing more, the installer
/// leaves the `bascule.exe` that run alone (it renames their file).
fn spawn_keeper() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    // The service may be bascule-app (Windows): the keeper is the CLI next to it.
    let cli = exe.with_file_name(if cfg!(windows) {
        "bascule.exe"
    } else {
        "bascule"
    });
    let bin = if cli.is_file() { cli } else { exe };
    #[cfg(target_os = "linux")]
    {
        // The time too: the unit of an earlier keeper may still be there.
        let unit = format!(
            "claude-bascule-cdp-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_millis()
        );
        let ok = std::process::Command::new("systemd-run")
            .args(["--user", "--collect", "--quiet", "--unit", &unit])
            .arg(&bin)
            .arg("cdp-keeper")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            return;
        }
    }
    let _ = keeper_command(&bin).spawn();
}

fn keeper_command(bin: &std::path::Path) -> std::process::Command {
    let mut c = std::process::Command::new(bin);
    crate::platform::detach(c.arg("cdp-keeper"));
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut c, 0);
    c
}

pub struct Cdp {
    link: Link,
    next: u64,
}

/// How requests reach the browser: through the keeper, or straight to a browser of its own (tests).
enum Link {
    Keeper {
        stream: crate::platform::Stream,
        reader: std::io::BufReader<crate::platform::Stream>,
        key: Option<String>,
    },
    Direct(Box<Mutex<(WebSocket<TcpStream>, u64)>>),
}

/// Where a scripted search looks: a button, a menu item, or the `n`th button that opens a menu.
#[derive(Clone, Copy)]
enum Pick {
    Button,
    MenuItem,
    MenuButton(usize),
}

impl Pick {
    /// A JavaScript expression for the element (`L` holds the labels), or `undefined`.
    fn js(self) -> String {
        match self {
            Pick::Button => "[...document.querySelectorAll('button')].find(b => L.includes(b.innerText.trim()) && !b.disabled)".into(),
            Pick::MenuItem => "[...document.querySelectorAll('[role=menuitem]')].find(b => L.includes(b.innerText.trim()))".into(),
            Pick::MenuButton(n) => format!("[...document.querySelectorAll('button[aria-haspopup=menu],button[aria-haspopup=true]')].filter(b => !b.disabled)[{n}]"),
        }
    }
}

impl Cdp {
    /// Reach the keeper, starting it when needed (Chrome then asks the user to allow it; this
    /// waits up to 3 minutes).
    pub fn connect_with(paths: &crate::paths::Paths) -> Result<Cdp> {
        endpoint().context("Chrome remote debugging is off")?;
        let (sock, json_file) = keeper_paths(paths);
        let mut started = false;
        let end = Instant::now() + Duration::from_secs(180);
        loop {
            if let Ok(ep) = crate::platform::connect(&sock, &json_file) {
                let stream = ep.stream;
                stream.set_read_timeout(Some(Duration::from_secs(90)))?;
                let mut c = Cdp {
                    link: Link::Keeper {
                        reader: std::io::BufReader::new(stream.try_clone()?),
                        stream,
                        key: ep.key,
                    },
                    next: 0,
                };
                if c.call("Browser.getVersion", json!({}), None).is_ok() {
                    return Ok(c);
                }
            }
            if !started {
                spawn_keeper();
                started = true;
            }
            if Instant::now() > end {
                bail!("Chrome did not allow the connection");
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    /// The keeper's connection when it already runs (never starts one: that would make Chrome ask).
    pub fn existing(paths: &crate::paths::Paths) -> Option<Cdp> {
        let (sock, json_file) = keeper_paths(paths);
        let ep = crate::platform::connect(&sock, &json_file).ok()?;
        let stream = ep.stream;
        stream
            .set_read_timeout(Some(Duration::from_secs(90)))
            .ok()?;
        let mut c = Cdp {
            link: Link::Keeper {
                reader: std::io::BufReader::new(stream.try_clone().ok()?),
                stream,
                key: ep.key,
            },
            next: 0,
        };
        c.call("Browser.getVersion", json!({}), None).ok()?;
        Some(c)
    }

    /// Straight to a browser's DevTools endpoint, without the keeper: for a browser of its own,
    /// as tests start (`--remote-debugging-port`), which asks nobody.
    pub fn direct(port: u16, path: &str) -> Result<Cdp> {
        let stream = TcpStream::connect(("127.0.0.1", port)).context("connect to Chrome")?;
        let (ws, _) = tungstenite::client(format!("ws://127.0.0.1:{port}{path}"), stream)
            .map_err(|e| anyhow::anyhow!("Chrome refused the connection: {e}"))?;
        ws.get_ref()
            .set_read_timeout(Some(Duration::from_secs(60)))?;
        let mut c = Cdp {
            link: Link::Direct(Box::new(Mutex::new((ws, 0)))),
            next: 0,
        };
        c.call("Browser.getVersion", json!({}), None)?;
        Ok(c)
    }

    pub fn connect() -> Result<Cdp> {
        Cdp::connect_with(&crate::paths::Paths::from_env())
    }

    pub fn call(&mut self, method: &str, params: Value, session: Option<&str>) -> Result<Value> {
        use std::io::{BufRead, Write};
        self.next += 1;
        let id = self.next;
        let mut msg = json!({"id": id, "method": method, "params": params});
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        let (stream, reader, key) = match &mut self.link {
            Link::Direct(ws) => return relay(ws, msg),
            Link::Keeper {
                stream,
                reader,
                key,
            } => (stream, reader, key),
        };
        let msg = crate::platform::keyed(msg, key);
        writeln!(stream, "{msg}")?;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 {
                bail!("the connection to Chrome closed");
            }
            let v: Value = serde_json::from_str(line.trim_end())?;
            if v.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(e) = v.get("error").and_then(Value::as_str) {
                    bail!("{e}");
                }
                return Ok(v.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }

    pub fn alive(&mut self) -> bool {
        self.call("Browser.getVersion", json!({}), None).is_ok()
    }

    fn eval(&mut self, session: &str, expr: &str) -> Result<Value> {
        let r = self.call(
            "Runtime.evaluate",
            json!({"expression": expr, "returnByValue": true}),
            Some(session),
        )?;
        Ok(r.pointer("/result/value").cloned().unwrap_or(Value::Null))
    }

    fn pages(&mut self) -> Result<Vec<Value>> {
        let r = self.call("Target.getTargets", json!({}), None)?;
        Ok(r["targetInfos"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|t| t["type"] == "page")
            .collect())
    }

    fn open(&mut self, url: &str) -> Result<(String, String)> {
        let t = self.call(
            "Target.createTarget",
            json!({"url": url, "background": true}),
            None,
        )?;
        let tid = t["targetId"].as_str().context("no target")?.to_string();
        let sid = self.attach(&tid)?;
        Ok((tid, sid))
    }

    fn attach(&mut self, tid: &str) -> Result<String> {
        let s = self.call(
            "Target.attachToTarget",
            json!({"targetId": tid, "flatten": true}),
            None,
        )?;
        Ok(s["sessionId"].as_str().context("no session")?.to_string())
    }

    fn front(&mut self, tid: &str) {
        let _ = self.call("Target.activateTarget", json!({"targetId": tid}), None);
    }

    /// A scripted click (enough for Claude in Chrome's own buttons, whatever the window state).
    fn js_click(&mut self, session: &str, labels: &[&str]) -> bool {
        let expr = format!(
            "(() => {{ const L = {}; const b = {}; if (!b) return false; b.click(); return true; }})()",
            serde_json::to_string(labels).unwrap_or_default(),
            Pick::Button.js()
        );
        self.eval(session, &expr)
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }

    /// Wait until `cond` holds, polling.
    fn until(&mut self, wait: Duration, mut cond: impl FnMut(&mut Self) -> bool) -> bool {
        let end = Instant::now() + wait;
        while Instant::now() < end {
            if cond(self) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        false
    }

    fn close(&mut self, tid: &str) {
        let _ = self.call("Target.closeTarget", json!({"targetId": tid}), None);
    }

    /// The centre of the first enabled button whose text is one of `labels`.
    fn find(&mut self, session: &str, labels: &[&str]) -> Option<(f64, f64)> {
        self.locate(session, Pick::Button, labels)
    }

    /// The centre of the element `pick` finds (scrolled into view).
    fn locate(&mut self, session: &str, pick: Pick, labels: &[&str]) -> Option<(f64, f64)> {
        let expr = format!(
            "(() => {{ const L = {}; const b = {}; if (!b) return null; b.scrollIntoView({{block:'center'}}); const r = b.getBoundingClientRect(); return r.width ? [r.x + r.width/2, r.y + r.height/2] : null; }})()",
            serde_json::to_string(labels).unwrap_or_default(),
            pick.js()
        );
        let v = self.eval(session, &expr).ok()?;
        Some((v.get(0)?.as_f64()?, v.get(1)?.as_f64()?))
    }

    /// A real click at a point of the page, as a mouse gives it.
    fn press_at(&mut self, session: &str, (x, y): (f64, f64)) -> Result<()> {
        for t in ["mouseMoved", "mousePressed", "mouseReleased"] {
            self.call(
                "Input.dispatchMouseEvent",
                json!({"type": t, "x": x, "y": y, "button": "left", "clickCount": 1}),
                Some(session),
            )?;
        }
        Ok(())
    }

    /// A scripted press: the events a mouse press gives the element (pointerdown, mousedown,
    /// pointerup, mouseup, click), which also reach a page Chrome does not show (a window
    /// covered by others), where real mouse events do not. Whether the element was there.
    fn js_press(&mut self, session: &str, pick: Pick, labels: &[&str]) -> bool {
        let expr = format!(
            "(() => {{ const L = {}; const b = {}; if (!b) return false; b.focus(); \
             const r = b.getBoundingClientRect(); \
             const o = {{ bubbles: true, cancelable: true, composed: true, view: window, button: 0, \
             clientX: r.x + r.width / 2, clientY: r.y + r.height / 2, pointerId: 1, pointerType: 'mouse', isPrimary: true }}; \
             b.dispatchEvent(new PointerEvent('pointerdown', {{ ...o, buttons: 1 }})); \
             b.dispatchEvent(new MouseEvent('mousedown', {{ ...o, buttons: 1, detail: 1 }})); \
             b.dispatchEvent(new PointerEvent('pointerup', o)); \
             b.dispatchEvent(new MouseEvent('mouseup', {{ ...o, detail: 1 }})); \
             b.dispatchEvent(new MouseEvent('click', {{ ...o, detail: 1 }})); return true; }})()",
            serde_json::to_string(labels).unwrap_or_default(),
            pick.js()
        );
        self.eval(session, &expr)
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }

    /// The Escape key (closes an open menu): scripted, then a real one.
    fn escape(&mut self, session: &str) {
        let _ = self.eval(
            session,
            "(document.activeElement || document.body).dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', code: 'Escape', bubbles: true, cancelable: true }))",
        );
        for t in ["keyDown", "keyUp"] {
            let _ = self.call(
                "Input.dispatchKeyEvent",
                json!({"type": t, "key": "Escape", "code": "Escape", "windowsVirtualKeyCode": 27}),
                Some(session),
            );
        }
    }

    /// A real click (pages may ignore scripted ones) on a button, waiting for it to appear.
    fn click(&mut self, session: &str, labels: &[&str], wait: Duration) -> Result<bool> {
        let end = Instant::now() + wait;
        while Instant::now() < end {
            if self.find(session, labels).is_some() {
                std::thread::sleep(Duration::from_millis(400));
                if let Some(at) = self.find(session, labels) {
                    self.press_at(session, at)?;
                    return Ok(true);
                }
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        Ok(false)
    }

    /// Open the page's menus in turn (up to three, in page order: Claude in Chrome's account
    /// menu ends its sidebar) until one holds a Log out item. Whether one did; it stays open.
    fn open_account_menu(&mut self, session: &str) -> Result<bool> {
        let _ = self.call("Page.bringToFront", json!({}), Some(session));
        let open = |c: &mut Self| c.locate(session, Pick::MenuItem, LOGOUT).is_some();
        for n in 0..3 {
            // A scripted press, then a real one (the page may ignore scripted events).
            if !self.js_press(session, Pick::MenuButton(n), &[]) {
                break;
            }
            if self.until(Duration::from_secs(3), open) {
                return Ok(true);
            }
            self.escape(session);
            if let Some(at) = self.locate(session, Pick::MenuButton(n), &[]) {
                self.press_at(session, at)?;
                if self.until(Duration::from_secs(3), open) {
                    return Ok(true);
                }
                self.escape(session);
            }
        }
        Ok(false)
    }

    /// Signed in, Claude in Chrome shows its Log out button (up to 1.0.109) or its account menu
    /// (1.0.110 and later); signed out, its Log in button.
    fn signed_in(&mut self, session: &str) -> bool {
        self.find(session, SIGNIN).is_none()
            && (self.find(session, LOGOUT).is_some()
                || self.locate(session, Pick::MenuButton(0), &[]).is_some())
    }

    /// The button it signs in with, when it is signed out: Log in, or Continue when it asks whether to go on as
    /// `email`.
    fn offers(&mut self, session: &str, email: &str) -> Option<&'static [&'static str]> {
        if self.find(session, SIGNIN).is_some() {
            return Some(SIGNIN);
        }
        let asks = self.find(session, CONTINUE).is_some()
            && names(&self.text(session), email) == Named::Mine;
        asks.then_some(CONTINUE)
    }

    /// Whom its options page says it is signed in with; None: it has not loaded, or is changing account.
    fn whose(&mut self, session: &str, email: &str) -> Option<Who> {
        if !self.signed_in(session) {
            let shows = |c: &mut Self, names| c.find(session, names).is_some();
            let out = [SIGNIN, CONTINUE, SITE_SIGNIN]
                .into_iter()
                .any(|n| shows(self, n));
            return out.then_some(Who::Out);
        }
        // Up to 1.0.109, Log out is a button of the page; since, the account's menu names it.
        let button = self.find(session, LOGOUT).is_some();
        if !button && !self.open_account_menu(session).unwrap_or(false) {
            return Some(Who::Unnamed);
        }
        let named = names(&self.text(session), email);
        if !button {
            self.escape(session);
        }
        Some(match named {
            Named::Mine => Who::Target,
            Named::Other => Who::Other,
            Named::Nobody => Who::Unnamed,
        })
    }

    /// `whose`, once its page says something.
    fn whose_in(&mut self, session: &str, email: &str, secs: f64) -> Option<Who> {
        let mut who = None;
        self.until(Duration::from_secs_f64(secs), |c| {
            who = c.whose(session, email);
            who.is_some()
        });
        who
    }

    /// Its Log out: a button of the page (up to 1.0.109), or the item of the account's menu. Pressed by a script,
    /// or for real (the page may ignore a scripted press).
    fn press_log_out(&mut self, session: &str, real: bool) -> Result<()> {
        if self.find(session, LOGOUT).is_some() {
            if real {
                let _ = self.call("Page.bringToFront", json!({}), Some(session));
                self.click(session, LOGOUT, Duration::from_secs(5))?;
            } else {
                self.js_click(session, LOGOUT);
            }
        } else if self.open_account_menu(session)? {
            std::thread::sleep(Duration::from_millis(300));
            if !real {
                self.js_press(session, Pick::MenuItem, LOGOUT);
            } else if let Some(at) = self.locate(session, Pick::MenuItem, LOGOUT) {
                self.press_at(session, at)?;
            }
        }
        Ok(())
    }

    /// Whom claude.ai says is signed in with the browser's session, asked in a page of its own where nothing
    /// runs. None: nobody.
    pub fn claude_account(&mut self) -> Result<Option<String>> {
        let (tab, session) = self.open("https://claude.ai/robots.txt")?;
        // As the Connector asks it (background.js, claudeAccount).
        let ask = "(async () => { for (const path of ['/api/account', '/api/bootstrap']) { try { \
            const r = await fetch(path, { credentials: 'include', headers: { accept: 'application/json' }, signal: AbortSignal.timeout(15000) }); \
            if (!(r.headers.get('content-type') || '').includes('json')) continue; const j = await r.json(); \
            if (r.ok) { const a = path === '/api/bootstrap' ? j.account : j, email = a && (a.email_address || (a.account && a.account.email_address)); \
              if (email) return email; if (path === '/api/bootstrap') return 'none'; continue; } \
            const code = j && j.error && j.error.details && j.error.details.error_code; \
            if (r.status === 401 || code === 'account_session_invalid') return 'none'; \
            } catch (e) {} } return null; })()";
        let there = |c: &mut Self| {
            let at = c.eval(&session, "location.origin + document.readyState");
            at.is_ok_and(|v| v == "https://claude.aicomplete")
        };
        let r = if self.until(Duration::from_secs(15), there) {
            let ask = json!({"expression": ask, "returnByValue": true, "awaitPromise": true});
            self.call("Runtime.evaluate", ask, Some(&session))
        } else {
            Ok(Value::Null)
        };
        self.close(&tab);
        match r?.pointer("/result/value").and_then(Value::as_str) {
            Some("none") => Ok(None),
            Some(email) => Ok(Some(email.to_string())),
            None => bail!("claude.ai did not answer"),
        }
    }

    fn text(&mut self, session: &str) -> String {
        self.eval(session, "document.body ? document.body.innerText : ''")
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default()
    }

    // ---- claude.ai cookies ----

    /// The browser's current claude.ai session cookies (CDP format).
    pub fn session_cookies(&mut self) -> Result<Vec<Value>> {
        let r = self.call("Storage.getCookies", json!({}), None)?;
        Ok(r["cookies"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|c| {
                c["domain"]
                    .as_str()
                    .is_some_and(|d| d.trim_start_matches('.') == "claude.ai")
                    && c["name"]
                        .as_str()
                        .is_some_and(|n| crate::web::SESSION_COOKIES.contains(&n))
            })
            .collect())
    }

    /// Replace the claude.ai session cookies by `cookies` (CDP format), touching only those that
    /// differ (an unchanged session stays untouched for claude.ai and Claude in Chrome).
    pub fn set_session(&mut self, cookies: &[Value]) -> Result<()> {
        let key = |c: &Value| {
            format!(
                "{}|{}",
                c["name"].as_str().unwrap_or(""),
                c["domain"].as_str().unwrap_or("").trim_start_matches('.')
            )
        };
        let current = self.session_cookies()?;
        let wanted: std::collections::HashMap<String, &Value> =
            cookies.iter().map(|c| (key(c), c)).collect();
        let gone: Vec<Value> = current
            .iter()
            .filter(|c| !wanted.contains_key(&key(c)))
            .cloned()
            .map(|mut c| {
                c["expires"] = json!(1);
                c["value"] = json!("");
                clean(c)
            })
            .collect();
        if !gone.is_empty() {
            self.call("Storage.setCookies", json!({"cookies": gone}), None)?;
        }
        let set: Vec<Value> = cookies
            .iter()
            .filter(|c| {
                !current
                    .iter()
                    .any(|x| key(x) == key(c) && x["value"] == c["value"])
            })
            .cloned()
            .map(clean)
            .collect();
        if !set.is_empty() {
            self.call("Storage.setCookies", json!({"cookies": set}), None)?;
        }
        Ok(())
    }

    /// The visible buttons of a page, for an error message (no addresses).
    fn buttons(&mut self, session: &str) -> String {
        self.eval(session, "JSON.stringify([...document.querySelectorAll('button')].map(b => b.innerText.trim()).filter(Boolean).slice(0, 8))")
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default()
    }

    /// Reload the claude.ai tabs (after their session changed).
    pub fn reload_claude_tabs(&mut self) -> Result<()> {
        for t in self.pages()? {
            if t["url"]
                .as_str()
                .is_some_and(|u| u.starts_with("https://claude.ai/"))
            {
                if let Some(tid) = t["targetId"].as_str().map(str::to_string) {
                    if let Ok(sid) = self.attach(&tid) {
                        let _ = self.call("Page.reload", json!({}), Some(&sid));
                    }
                }
            }
        }
        Ok(())
    }

    /// Open claude.ai's sign-in page in front.
    pub fn open_login(&mut self) -> Result<()> {
        let t = self.call(
            "Target.createTarget",
            json!({"url": "https://claude.ai/login"}),
            None,
        )?;
        if let Some(tid) = t["targetId"].as_str() {
            self.front(tid);
        }
        Ok(())
    }

    // ---- Claude in Chrome ----

    /// Claude in Chrome goes to `email`. When its options page does not show that account, `change` puts claude.ai
    /// on it; Claude in Chrome follows, or (`sign_out`, asked right before) is signed out and in again with claude.ai's session, the
    /// consent being approved for `email` only. Returns when its options page shows the account.
    pub fn resign_claude_in_chrome(
        &mut self,
        email: &str,
        sign_out: &dyn Fn() -> bool,
        change: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<Moved> {
        let pages = crate::a11y::Pages::default();
        self.resign_claude_in_chrome_at(&pages, email, sign_out, change)
    }

    /// The same, with Claude in Chrome's options page at `pages.options` (tests point it at a
    /// fixture page).
    pub fn resign_claude_in_chrome_at(
        &mut self,
        pages: &crate::a11y::Pages,
        email: &str,
        sign_out: &dyn Fn() -> bool,
        change: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<Moved> {
        let (otid, osid) = self.open(&pages.options)?;
        let lower = email.to_lowercase();
        let result = (|| -> Result<Moved> {
            self.front(&otid);
            std::thread::sleep(Duration::from_millis(1500));
            // Nothing is touched when it is on the account.
            match self.whose_in(&osid, &lower, 15.0) {
                Some(Who::Target) => return Ok(Moved::Already),
                Some(_) => {}
                None => {
                    let shown = self.buttons(&osid);
                    bail!("Claude in Chrome's options did not load (its page shows {shown})");
                }
            }
            change(self)?;
            // It may go there by itself: its Log out also removes the shortcuts and scheduled tasks the person has
            // in it.
            let follows = |c: &mut Self| c.whose(&osid, &lower) == Some(Who::Target);
            if self.until(Duration::from_secs_f64(FOLLOW), follows) {
                return Ok(Moved::Followed);
            }
            // Whom it is on is read right before each press: it may have followed more slowly than that.
            let mut presses = [false, true, true].into_iter();
            loop {
                match self.whose_in(&osid, &lower, CHANGES) {
                    None => {
                        let shown = self.buttons(&osid);
                        bail!("Claude in Chrome's options did not load (its page shows {shown})");
                    }
                    Some(Who::Target) => return Ok(Moved::Followed),
                    Some(Who::Out) => break,
                    Some(_) if !sign_out() => bail!("{LEFT}"),
                    Some(Who::Unnamed) if self.find(&osid, LOGOUT).is_none() => bail!("{UNNAMED}"),
                    Some(_) => match presses.next() {
                        Some(real) => self.press_log_out(&osid, real)?,
                        None => bail!("Claude in Chrome did not sign out"),
                    },
                }
                self.until(Duration::from_secs(8), |c| c.find(&osid, SIGNIN).is_some());
            }
            let (mut offer, mut came) = (None, false);
            self.until(Duration::from_secs(15), |c| {
                offer = c.offers(&osid, &lower);
                came = offer.is_none() && c.whose(&osid, &lower) == Some(Who::Target);
                offer.is_some() || came
            });
            if came {
                return Ok(Moved::Followed);
            }
            let Some(offer) = offer else {
                let shown = self.buttons(&osid);
                bail!("Claude in Chrome did not offer to sign in (its page shows {shown})");
            };
            // Sign in: it opens claude.ai's consent page.
            let consent_open = |c: &mut Self| {
                c.pages()
                    .map(|p| {
                        p.iter().any(|t| {
                            t["url"].as_str().is_some_and(|u| {
                                u.contains("/oauth/authorize") && u.contains(CIC_CLIENT)
                            })
                        })
                    })
                    .unwrap_or(false)
            };
            self.js_click(&osid, offer);
            if !self.until(Duration::from_secs(8), consent_open) {
                let _ = self.call("Page.bringToFront", json!({}), Some(&osid));
                self.click(&osid, offer, Duration::from_secs(5))?;
            }
            let mut done = false;
            for _attempt in 0..2 {
                let consent = self.wait_page(
                    |u| u.contains("/oauth/authorize") && u.contains(CIC_CLIENT),
                    Duration::from_secs(20),
                )?;
                let Some(ctid) = consent else {
                    bail!("the sign-in page did not open")
                };
                let csid = self.attach(&ctid)?;
                self.front(&ctid);
                let _ = self.call("Page.bringToFront", json!({}), Some(&csid));
                std::thread::sleep(Duration::from_millis(1000));
                // Approve only for the expected account (the page names it).
                let end = Instant::now() + Duration::from_secs(15);
                while self.find(&csid, APPROVE).is_none() && Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(300));
                }
                if !self
                    .text(&csid)
                    .to_lowercase()
                    .contains(&email.to_lowercase())
                {
                    self.close(&ctid);
                    bail!("claude.ai is not signed in with {email} in this browser");
                }
                self.click(&csid, APPROVE, Duration::from_secs(10))?;
                let end = Instant::now() + Duration::from_secs(15);
                while Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(500));
                    if !self.pages()?.iter().any(|t| {
                        t["targetId"] == ctid.as_str()
                            && t["url"]
                                .as_str()
                                .is_some_and(|u| u.contains("/oauth/authorize"))
                    }) {
                        done = true;
                        break;
                    }
                }
                if done {
                    // claude.ai leaves it on a page that says « installed ».
                    std::thread::sleep(Duration::from_millis(500));
                    self.close(&ctid);
                    break;
                }
            }
            if !done {
                bail!("the sign-in did not finish");
            }
            self.call("Page.reload", json!({}), Some(&osid))?;
            std::thread::sleep(Duration::from_millis(800));
            self.until(Duration::from_secs(15), |c| c.signed_in(&osid));
            if self.whose_in(&osid, &lower, 5.0) != Some(Who::Target) {
                let shown = self.buttons(&osid);
                bail!("Claude in Chrome does not show {email} after signing in (its page shows {shown})");
            }
            Ok(if offer == CONTINUE {
                Moved::Followed
            } else {
                Moved::SignedIn
            })
        })();
        self.close(&otid);
        result
    }

    // ---- Claude Code ----

    /// Open Claude Code's sign-in page `url` (from `claude auth login`) in a background tab and
    /// press its consent's Authorize only when the page names `email`; the tab is closed after.
    /// claude.ai's sign-in page in its place means the session set for the account expired.
    pub fn authorize_claude_code_at(
        &mut self,
        pages: &crate::a11y::Pages,
        url: &str,
        email: &str,
    ) -> Result<()> {
        let (tid, sid) = self.open(url)?;
        // The page takes presses as if its window had the focus: minimized or covered, it would
        // drop them.
        let _ = self.call(
            "Emulation.setFocusEmulationEnabled",
            json!({"enabled": true}),
            Some(&sid),
        );
        let result = (|| -> Result<()> {
            let url_of = |c: &mut Self| {
                c.pages()
                    .ok()
                    .and_then(|p| {
                        p.into_iter()
                            .find(|t| t["targetId"] == tid.as_str())
                            .and_then(|t| t["url"].as_str().map(str::to_string))
                    })
                    .unwrap_or_default()
            };
            let start = Instant::now();
            loop {
                let u = url_of(self);
                if pages.is_code_consent(&u) && self.find(&sid, APPROVE).is_some() {
                    break;
                }
                if pages.is_reauth(&u) {
                    bail!("{}", crate::renew::REAUTH);
                }
                if pages.is_login(&u) {
                    bail!("claude.ai is signed out in this browser: {email}'s saved session has expired");
                }
                if start.elapsed() > Duration::from_secs(30) {
                    let shown = self.buttons(&sid);
                    bail!("Claude Code's sign-in page did not open (its page shows {shown})");
                }
                std::thread::sleep(Duration::from_millis(300));
            }
            // The page names the account a moment after its buttons show.
            if !self.until(Duration::from_secs(15), |c| {
                names(&c.text(&sid), email) == Named::Mine
            }) {
                if names(&self.text(&sid), email) == Named::Nobody {
                    bail!("{NOBODY}");
                }
                bail!("claude.ai is not signed in with {email} in this browser");
            }
            let _ = self.call("Page.bringToFront", json!({}), Some(&sid));
            for _ in 0..2 {
                self.click(&sid, APPROVE, Duration::from_secs(10))?;
                // Done once the page leaves the consent (for Claude Code's own address, which
                // finishes the sign-in, then its success page).
                if self.until(Duration::from_secs(15), |c| {
                    let u = url_of(c);
                    !u.is_empty() && !pages.is_code_consent(&u)
                }) {
                    std::thread::sleep(Duration::from_millis(1500));
                    return Ok(());
                }
            }
            bail!("claude.ai's consent was not accepted")
        })();
        self.close(&tid);
        result
    }

    fn wait_page(&mut self, pred: impl Fn(&str) -> bool, wait: Duration) -> Result<Option<String>> {
        let end = Instant::now() + wait;
        while Instant::now() < end {
            if let Some(t) = self
                .pages()?
                .into_iter()
                .find(|t| t["url"].as_str().is_some_and(&pred))
            {
                return Ok(t["targetId"].as_str().map(str::to_string));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        Ok(None)
    }
}

/// A cookie as `Storage.setCookies` takes it.
fn clean(c: Value) -> Value {
    let mut o = json!({
        "name": c["name"], "value": c["value"], "domain": c["domain"], "path": c.get("path").cloned().unwrap_or(json!("/")),
        "secure": c.get("secure").cloned().unwrap_or(json!(true)), "httpOnly": c.get("httpOnly").cloned().unwrap_or(json!(false)),
    });
    if let Some(s) = c.get("sameSite").and_then(Value::as_str) {
        o["sameSite"] = json!(s);
    }
    if let Some(e) = c
        .get("expires")
        .and_then(Value::as_f64)
        .filter(|e| *e > 0.0)
    {
        o["expires"] = json!(e);
    }
    o
}

/// CDP's cookie format to the extension's (how sessions are kept in the vault).
pub fn to_extension(c: &Value) -> Value {
    let same = match c["sameSite"].as_str() {
        Some("Lax") => "lax",
        Some("Strict") => "strict",
        Some("None") => "no_restriction",
        _ => "unspecified",
    };
    let expires = c["expires"].as_f64().unwrap_or(-1.0);
    let domain = c["domain"].as_str().unwrap_or("claude.ai");
    json!({"name": c["name"], "value": c["value"], "domain": domain, "path": c.get("path").cloned().unwrap_or(json!("/")),
        "secure": c["secure"], "httpOnly": c["httpOnly"], "sameSite": same, "hostOnly": !domain.starts_with('.'),
        "session": expires <= 0.0, "expirationDate": if expires > 0.0 { json!(expires) } else { Value::Null }})
}

/// The extension's cookie format (chrome.cookies) to CDP's.
pub fn from_extension(c: &Value) -> Value {
    let same = match c["sameSite"].as_str() {
        Some("lax") => Some("Lax"),
        Some("strict") => Some("Strict"),
        Some("no_restriction") => Some("None"),
        _ => None,
    };
    let mut o = json!({
        "name": c["name"], "value": c["value"], "path": c.get("path").cloned().unwrap_or(json!("/")),
        "secure": c.get("secure").cloned().unwrap_or(json!(true)), "httpOnly": c.get("httpOnly").cloned().unwrap_or(json!(false)),
        "domain": c["domain"],
    });
    if c["hostOnly"].as_bool() == Some(true) {
        o["domain"] = json!(c["domain"]
            .as_str()
            .unwrap_or("claude.ai")
            .trim_start_matches('.'));
    }
    if let Some(s) = same {
        o["sameSite"] = json!(s);
    }
    if c["session"].as_bool() != Some(true) {
        if let Some(e) = c["expirationDate"].as_f64() {
            o["expires"] = json!(e);
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    /// launchd stops the process group of a service that restarts: the keeper is not in it.
    #[cfg(unix)]
    #[test]
    fn the_keeper_has_a_process_group_of_its_own() {
        // `yes cdp-keeper`: it lasts until it is stopped.
        let mut child = keeper_command(std::path::Path::new("/usr/bin/yes"))
            .spawn()
            .unwrap();
        let pid = child.id().to_string();
        let out = std::process::Command::new("ps")
            .args(["-o", "pgid=", "-p", &pid])
            .output()
            .unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), pid);
    }

    #[test]
    fn extension_cookie_to_cdp() {
        let c = json!({"name": "sessionKey", "value": "v", "domain": ".claude.ai", "path": "/", "secure": true, "httpOnly": true,
            "sameSite": "lax", "hostOnly": false, "session": false, "expirationDate": 4102444800.0});
        let o = from_extension(&c);
        assert_eq!(o["sameSite"], "Lax");
        assert_eq!(o["domain"], ".claude.ai");
        assert_eq!(o["expires"], 4102444800.0);
        let h = from_extension(
            &json!({"name": "lastActiveOrg", "value": "o", "domain": "claude.ai", "hostOnly": true, "session": true}),
        );
        assert_eq!(h["domain"], "claude.ai");
        assert!(h.get("expires").is_none());
    }
}
