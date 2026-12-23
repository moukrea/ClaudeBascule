//! Driving Chrome through its DevTools protocol, to move the Claude in Chrome extension from one
//! account to another without the user: it cannot be reached by another extension (Chrome isolates
//! extensions), but the browser's remote debugging, once the user allows it in
//! `chrome://inspect/#remote-debugging`, can open its options page and click like a person would.
//! Chrome asks the user to allow each new connection: one connection is kept open while the
//! browser runs. Cookies only pass through and are never logged.

#[path = "cdp_guard.rs"]
mod guard;
#[cfg(test)]
#[path = "cdp_stand_in.rs"]
pub(crate) mod stand_in;

use crate::a11y::{Control, Desktop, Flow, How, Kind, Page, Pages, Plan, Who};
use crate::sync::Mutex;
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::collections::HashMap;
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
/// acrOozm08x, 1.0.121), and when it waits for claude.ai to be signed in (Q6DdancLr/).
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

/// The folders of profiles of the Chromium-based browsers, their other channels and packagings included. A
/// running browser with remote debugging writes `DevToolsActivePort` there (port, then the browser's
/// WebSocket path).
pub(crate) fn profile_dirs() -> Vec<PathBuf> {
    let home = crate::paths::home_dir();
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if cfg!(windows) {
        let local = env("LOCALAPPDATA").unwrap_or_else(|| home.join("AppData").join("Local"));
        let all = [
            "Google/Chrome",
            "Google/Chrome Beta",
            "Google/Chrome Dev",
            "Google/Chrome SxS",
            "Microsoft/Edge",
            "Microsoft/Edge Beta",
            "Microsoft/Edge Dev",
            "BraveSoftware/Brave-Browser",
            "Chromium",
            "Vivaldi",
        ];
        let dir = |p: &&str| p.split('/').fold(local.clone(), |d, part| d.join(part));
        all.iter().map(|p| dir(p).join("User Data")).collect()
    } else if cfg!(target_os = "macos") {
        let sup = home.join("Library").join("Application Support");
        let all = [
            "Google/Chrome",
            "Google/Chrome Beta",
            "Google/Chrome Dev",
            "Google/Chrome Canary",
            "Microsoft Edge",
            "Microsoft Edge Beta",
            "Microsoft Edge Dev",
            "BraveSoftware/Brave-Browser",
            "Chromium",
            "Vivaldi",
        ];
        all.iter().map(|p| sup.join(p)).collect()
    } else {
        let conf = env("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        let all = [
            "google-chrome",
            "google-chrome-beta",
            "google-chrome-unstable",
            "microsoft-edge",
            "microsoft-edge-beta",
            "microsoft-edge-dev",
            "BraveSoftware/Brave-Browser",
            "chromium",
            "vivaldi",
        ];
        let mut out: Vec<PathBuf> = all.iter().map(|p| conf.join(p)).collect();
        let apps = home.join(".var").join("app");
        out.extend(
            crate::flatpak::APPS
                .iter()
                .map(|a| apps.join(a.id).join("config").join(a.conf)),
        );
        // Ubuntu's Chromium.
        out.push(home.join("snap/chromium/common/chromium"));
        out
    }
}

/// Whether Claude in Chrome is installed in a profile of a Chromium-based browser (its folder
/// under `Extensions`). None when no browser profile was found at all. Only used to avoid asking for what
/// nobody needs (the macOS permission, preparing Linux launchers), never to skip a move.
pub fn cic_installed() -> Option<bool> {
    let mut seen = false;
    for root in profile_dirs() {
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

/// The browser endpoint (port, path) when remote debugging is on: in the browser chosen in the settings,
/// when one is, else in the first one.
pub fn endpoint() -> Option<(u16, String)> {
    let paths = crate::paths::Paths::from_env();
    let chosen =
        crate::config::Settings::load(&paths.settings_file()).is_ok_and(|s| !s.browser.is_empty());
    let theirs = chosen
        .then(|| crate::platform::chosen_browser(&paths))
        .flatten()
        .and_then(|b| crate::opener::data_dir(&b, &paths.home));
    endpoint_in(&theirs.map_or_else(profile_dirs, |d| vec![d]))
}

/// The first of these folders whose browser listens. The file outlives the browser: a port nobody answers on
/// is tried again once the file changed, or after ten minutes (Windows takes a moment to say so).
fn endpoint_in(dirs: &[PathBuf]) -> Option<(u16, String)> {
    type Dead = std::collections::BTreeMap<PathBuf, (String, Instant)>;
    static DEAD: Mutex<Dead> = Mutex::new(Dead::new());
    for d in dirs {
        let file = d.join("DevToolsActivePort");
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let mut lines = text.lines();
        let Some(port) = lines.next().and_then(|l| l.trim().parse::<u16>().ok()) else {
            continue;
        };
        let path = lines.next().unwrap_or("").trim().to_string();
        let mut dead = DEAD.lock().unwrap();
        let lately = |at: &Instant| at.elapsed() < Duration::from_secs(600);
        if matches!(dead.get(&file), Some((t, at)) if *t == text && lately(at)) {
            continue;
        }
        let there = TcpStream::connect_timeout(
            &(std::net::Ipv4Addr::LOCALHOST, port).into(),
            Duration::from_millis(300),
        );
        if there.is_ok() {
            dead.remove(&file);
            return Some((port, path));
        }
        dead.insert(file, (text, Instant::now()));
    }
    None
}

/// The connection to Chrome lives in a small process of its own (`bascule cdp-keeper`), so that
/// restarting or updating the service does not make Chrome ask again: one "Allow" per browser run.
/// The keeper relays one JSON request per line: {id, method, params, sessionId?} → {id, result|error}, when it
/// is one a move makes (`cdp_guard.rs`).
pub fn keeper_paths(paths: &crate::paths::Paths) -> (PathBuf, PathBuf) {
    (paths.state.join("cdp.sock"), paths.state.join("cdp.json"))
}

type Socket = Mutex<(WebSocket<TcpStream>, u64)>;

/// Open the browser's DevTools: Chrome asks the user, who has `patience` to answer.
fn open_devtools(port: u16, path: &str, patience: Duration) -> Result<Socket> {
    let stream = TcpStream::connect(("127.0.0.1", port)).context("connect to Chrome")?;
    stream.set_read_timeout(Some(patience))?;
    let (ws, _) = tungstenite::client(format!("ws://127.0.0.1:{port}{path}"), stream)
        .map_err(|e| anyhow::anyhow!("Chrome refused the connection: {e}"))?;
    let ws = Mutex::new((ws, 0u64));
    // Chrome answered: we are allowed.
    relay(&ws, json!({"method": "Browser.getVersion", "params": {}}))?;
    let g = ws.lock().unwrap();
    g.0.get_ref()
        .set_read_timeout(Some(Duration::from_secs(60)))?;
    drop(g);
    Ok(ws)
}

struct Keeper {
    ws: Socket,
    guard: Mutex<guard::Guard>,
}

impl Keeper {
    /// One request from the socket. Asked one at a time: a page is looked at, then used.
    fn ask(&self, req: &Value) -> Result<Value> {
        let mut guard = self.guard.lock().unwrap();
        if let Some(page) = guard.may(req)? {
            let look = json!({"method": "Target.getTargetInfo", "params": {"targetId": page}});
            let info = relay(&self.ws, look)?;
            let url = info.pointer("/targetInfo/url").and_then(Value::as_str);
            let method = req["method"].as_str().unwrap_or("");
            if !guard.page(&page, url.unwrap_or(""), method) {
                bail!("not a page of Claude's");
            }
        }
        let answer = relay(&self.ws, req.clone())?;
        Ok(guard.answer(req, answer))
    }
}

/// Run the keeper: connect to the browser (Chrome asks the user), serve until the browser closes.
pub fn run_keeper(paths: &crate::paths::Paths) -> Result<()> {
    keeper_at(endpoint(), paths)
}

fn keeper_at(endpoint: Option<(u16, String)>, paths: &crate::paths::Paths) -> Result<()> {
    crate::store::private_dir(&paths.state)?;
    let opened = endpoint
        .context("Chrome remote debugging is off")
        .and_then(|(port, path)| open_devtools(port, &path, Duration::from_secs(180)));
    let ws = opened.inspect_err(|e| {
        // The service waits for this one: it says why at once.
        let (_, json_file) = keeper_paths(paths);
        let now = crate::observe::now_ms();
        let _ = crate::store::atomic_write(
            &json_file,
            &json!({"error": format!("{e:#}"), "at_ms": now}),
        );
    })?;
    keep(ws, paths)
}

/// Serve the browser's connection on the state folder's socket, until the browser closes.
fn keep(ws: Socket, paths: &crate::paths::Paths) -> Result<()> {
    let keeper = std::sync::Arc::new(Keeper {
        ws,
        guard: Default::default(),
    });
    let (sock, json_file) = keeper_paths(paths);
    let serve = {
        let keeper = keeper.clone();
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
                let out = match keeper.ask(&req) {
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
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
        let key = crate::platform::random_key();
        let port = listener.local_addr()?.port();
        crate::store::atomic_write(
            &json_file,
            &json!({"port": port, "key": key, "pid": std::process::id()}),
        )?;
        let accept = move || Ok(crate::platform::Stream::Tcp(listener.accept()?.0));
        crate::control::listen("keeper", 32, accept, move |s| serve(s, Some(&key)), quiet)?;
    }
    // It ends with the browser.
    let look = json!({"method": "Browser.getVersion", "params": {}});
    while relay(&keeper.ws, look.clone()).is_ok() {
        std::thread::sleep(WATCH);
    }
    let _ = std::fs::remove_file(&sock);
    Ok(())
}

/// How long a connection of the service's may stay open with nothing asked.
const OPEN: Duration = Duration::from_secs(24 * 3600);

/// How often the keeper looks whether the browser is still there: it ends with it.
const WATCH: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 20 });

fn relay(ws: &Socket, req: Value) -> Result<Value> {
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

/// Start the keeper on its own (outside the service, so it outlives its restarts).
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
        let mut c = std::process::Command::new("systemd-run");
        // The unit of an earlier keeper may still be there.
        let unit = format!("claude-bascule-cdp-{}", crate::observe::now_ms());
        c.args(["--user", "--collect", "--quiet", "--unit", &unit, "--"])
            .arg(&bin)
            .arg("cdp-keeper");
        let done = crate::platform::output_within(&mut c, Duration::from_secs(10));
        if done.is_ok_and(|o| o.status.success()) {
            return;
        }
    }
    let mut c = std::process::Command::new(&bin);
    c.arg("cdp-keeper");
    // launchd ends the process group of a service that restarts.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut c, 0);
    let _ = crate::platform::detach(&mut c).spawn();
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
    Direct(Box<Socket>),
}

/// The controls of a page and its text, in a script: `C` lists them in document order.
const CONTROLS: &str = "const C = [...document.querySelectorAll('button, input[type=submit], [role=button], [role=menuitem]')]; \
    const named = (e) => (e.innerText || e.value || e.getAttribute('aria-label') || '').trim();";

impl Cdp {
    /// Reach the keeper, starting it when needed (Chrome then asks the user to allow it; this
    /// waits up to 3 minutes).
    pub fn connect_with(paths: &crate::paths::Paths) -> Result<Cdp> {
        endpoint().context("Chrome remote debugging is off")?;
        if let Some(c) = Cdp::existing(paths) {
            return Ok(c);
        }
        let asked = crate::observe::now_ms();
        spawn_keeper();
        Cdp::once_allowed(paths, asked, Duration::from_secs(180))
    }

    /// The connection of the keeper started at `asked`, once the user answered Chrome's prompt; refused, or
    /// the browser closed, it says so at once.
    fn once_allowed(paths: &crate::paths::Paths, asked: i64, patience: Duration) -> Result<Cdp> {
        let (_, json_file) = keeper_paths(paths);
        let end = Instant::now() + patience;
        loop {
            if let Some(c) = Cdp::existing(paths) {
                return Ok(c);
            }
            let said = std::fs::read_to_string(&json_file).unwrap_or_default();
            let said: Value = serde_json::from_str(&said).unwrap_or_default();
            let late = Instant::now() > end;
            if let Some(e) = said["error"]
                .as_str()
                .filter(|_| said["at_ms"].as_i64().is_some_and(|t| t >= asked))
            {
                bail!("Chrome did not allow the connection ({e})");
            }
            if late {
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
        Ok(Cdp {
            link: Link::Direct(Box::new(open_devtools(
                port,
                path,
                Duration::from_secs(60),
            )?)),
            next: 0,
        })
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

    fn close(&mut self, tid: &str) {
        let _ = self.call("Target.closeTarget", json!({"targetId": tid}), None);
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

    // ---- claude.ai's session, without the Connector ----

    /// claude.ai's session in one profile, through a page of claude.ai's opened for that behind the person's
    /// (`robots.txt`: nothing runs there) until `close_jar`. With several profiles open, `Storage` speaks of
    /// the one whose window was used last, which changes while the person works.
    pub fn jar(&mut self) -> Result<Jar> {
        let (tab, session) = self.open("https://claude.ai/robots.txt")?;
        let jar = Jar { tab, session };
        let end = Instant::now() + Duration::from_secs(15);
        while Instant::now() < end {
            let at = self.eval(&jar.session, "location.origin + '|' + document.readyState")?;
            if at == "https://claude.ai|complete" {
                return Ok(jar);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        self.close(&jar.tab);
        bail!("{}: claude.ai did not answer", crate::renew::OFFLINE)
    }

    pub fn close_jar(&mut self, jar: Jar) {
        self.close(&jar.tab);
    }

    /// The same in each profile (named here) where the user has a page of claude.ai's open, through that
    /// page: none is opened. To `leave`, not to close.
    pub fn open_jars(&mut self) -> Result<Vec<(String, Jar)>> {
        let mut out: Vec<(String, Jar)> = vec![];
        for t in self.pages()? {
            let profile = t["browserContextId"].as_str().unwrap_or("").to_string();
            let on = |u: &str| u.starts_with("https://claude.ai/");
            let tab = t["targetId"]
                .as_str()
                .filter(|_| t["url"].as_str().is_some_and(on));
            let Some(tab) = tab.filter(|_| !out.iter().any(|(p, _)| *p == profile)) else {
                continue;
            };
            let session = self.attach(tab)?;
            let tab = tab.to_string();
            out.push((profile, Jar { tab, session }));
        }
        Ok(out)
    }

    pub fn leave(&mut self, jar: Jar) {
        let from = json!({"sessionId": jar.session});
        let _ = self.call("Target.detachFromTarget", from, None);
    }

    /// Whether one of claude.ai's sign-in pages is open.
    pub fn signs_in(&mut self) -> Result<bool> {
        let on = |t: &Value| {
            let path = t["url"].as_str()?.strip_prefix("https://claude.ai/")?;
            Some(path.starts_with("login") || path.starts_with("magic-link"))
        };
        Ok(self.pages()?.iter().any(|t| on(t) == Some(true)))
    }

    /// Its claude.ai session cookies (CDP format).
    pub fn session_cookies(&mut self, jar: &Jar) -> Result<Vec<Value>> {
        let urls = json!({"urls": ["https://claude.ai/"]});
        let r = self.call("Network.getCookies", urls, Some(&jar.session))?;
        let ours = |c: &Value| {
            let text = |k: &str| c[k].as_str().unwrap_or("").to_string();
            text("domain").trim_start_matches('.') == "claude.ai"
                && crate::web::SESSION_COOKIES.contains(&text("name").as_str())
        };
        let all = r["cookies"].as_array().cloned().unwrap_or_default();
        Ok(all.into_iter().filter(ours).collect())
    }

    /// Replace them by `cookies` (CDP format), touching only those that differ (an unchanged session
    /// stays untouched for claude.ai and Claude in Chrome).
    pub fn set_session(&mut self, jar: &Jar, cookies: &[Value]) -> Result<()> {
        let key = |c: &Value| {
            let text = |k: &str| c[k].as_str().unwrap_or("").to_string();
            (
                text("name"),
                text("domain").trim_start_matches('.').to_string(),
            )
        };
        let current = self.session_cookies(jar)?;
        for c in &current {
            if !cookies.iter().any(|w| key(w) == key(c)) {
                let gone = json!({"name": c["name"], "domain": c["domain"], "path": c["path"]});
                self.call("Network.deleteCookies", gone, Some(&jar.session))?;
            }
        }
        let same = |c: &Value| {
            let there = |x: &&Value| key(x) == key(c) && x["value"] == c["value"];
            current.iter().any(|x| there(&x))
        };
        let set: Vec<Value> = (cookies.iter().filter(|c| !same(c)).cloned())
            .map(clean)
            .collect();
        if !set.is_empty() {
            let all = json!({"cookies": set});
            self.call("Network.setCookies", all, Some(&jar.session))?;
        }
        Ok(())
    }

    /// Whom claude.ai says is signed in with them.
    pub fn signed_in(&mut self, jar: &Jar) -> Result<Site> {
        // As the Connector asks it (background.js, claudeAccount).
        let ask = "(async () => { let answered = false; for (const path of ['/api/account', '/api/bootstrap']) { try { \
            const r = await fetch(path, { credentials: 'include', headers: { accept: 'application/json' }, signal: AbortSignal.timeout(15000) }); \
            answered = true; if (!(r.headers.get('content-type') || '').includes('json')) continue; const j = await r.json(); \
            if (r.ok) { const a = path === '/api/bootstrap' ? j.account : j, email = a && (a.email_address || (a.account && a.account.email_address)); \
              if (email) return email; if (path === '/api/bootstrap') return 'none'; continue; } \
            const code = j && j.error && j.error.details && j.error.details.error_code; \
            if (r.status === 401 || code === 'account_session_invalid') return 'none'; \
            } catch (e) {} } return answered ? 'unknown' : 'offline'; })()";
        let ask = json!({"expression": ask, "returnByValue": true, "awaitPromise": true});
        let r = self.call("Runtime.evaluate", ask, Some(&jar.session))?;
        Ok(match r.pointer("/result/value").and_then(Value::as_str) {
            Some("none") => Site::Out,
            Some("offline") => Site::Offline,
            Some(e) if e.contains('@') => Site::On(e.to_string()),
            _ => Site::Unknown,
        })
    }

    /// Reload the claude.ai pages of the same profile, after their session changed: not its sign-in and
    /// consent pages, nor one where something is typed.
    pub fn reload_claude_tabs(&mut self, jar: &Jar) -> Result<()> {
        let pages = self.pages()?;
        let of = |t: &Value| t["browserContextId"].clone();
        let ours = pages
            .iter()
            .find(|t| t["targetId"] == jar.tab.as_str())
            .map(of);
        for t in pages
            .iter()
            .filter(|t| Some(of(t)) == ours && t["targetId"] != jar.tab.as_str())
        {
            let (Some(id), Some(url)) = (t["targetId"].as_str(), t["url"].as_str()) else {
                continue;
            };
            let path = url.strip_prefix("https://claude.ai/").unwrap_or("login");
            if ["login", "magic-link", "oauth/"]
                .iter()
                .any(|p| path.starts_with(p))
            {
                continue;
            }
            let Ok(s) = self.attach(id) else { continue };
            let typed = "[...document.querySelectorAll('textarea, input[type=text], [contenteditable=true]')] \
                .some((e) => (e.value ?? e.innerText ?? '').trim())";
            if self.eval(&s, typed).is_ok_and(|v| v != true) {
                let _ = self.call("Page.reload", json!({}), Some(&s));
            }
            let _ = self.call("Target.detachFromTarget", json!({"sessionId": s}), None);
        }
        Ok(())
    }

    /// Whether one of claude.ai's pages is in front of the person.
    pub fn claude_in_front(&mut self) -> Result<bool> {
        for t in self.pages()? {
            let on = t["url"]
                .as_str()
                .is_some_and(|u| u.starts_with("https://claude.ai/"));
            let Some(id) = t["targetId"].as_str().filter(|_| on) else {
                continue;
            };
            let s = self.attach(id)?;
            let seen = "document.visibilityState === 'visible' && document.hasFocus()";
            let front = self.eval(&s, seen).is_ok_and(|v| v == true);
            let _ = self.call("Target.detachFromTarget", json!({"sessionId": s}), None);
            if front {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Open claude.ai's sign-in page in front; its tab.
    pub fn open_login(&mut self) -> Result<String> {
        let url = json!({"url": "https://claude.ai/login"});
        let t = self.call("Target.createTarget", url, None)?;
        let tab = t["targetId"].as_str().context("no tab")?.to_string();
        let _ = self.call("Target.activateTarget", json!({"targetId": tab}), None);
        Ok(tab)
    }

    pub fn is_open(&mut self, tab: &str) -> bool {
        self.pages()
            .is_ok_and(|p| p.iter().any(|t| t["targetId"] == tab))
    }

    // ---- the steps of a move, and a renewal's consent ----

    fn flow<T>(
        &mut self,
        pages: &Pages,
        on_stage: &mut dyn FnMut(&str),
        run: impl FnOnce(&mut Flow<Tabs>) -> std::result::Result<T, String>,
    ) -> Result<T> {
        let mut tabs = Tabs {
            cdp: self,
            sessions: HashMap::new(),
            presses: HashMap::new(),
            lost: None,
        };
        run(&mut Flow {
            d: &mut tabs,
            pages,
            // Every page is seen, whatever is in front.
            open: &mut || false,
            on_stage,
        })
        .map_err(|e| anyhow::anyhow!(e))
    }

    /// How many profiles have a page open.
    pub fn profiles(&mut self) -> Result<usize> {
        let all = self.pages()?;
        let mut of: Vec<&str> = all
            .iter()
            .filter_map(|t| t["browserContextId"].as_str())
            .collect();
        of.sort_unstable();
        of.dedup();
        Ok(of.len())
    }

    /// Open a page in a tab behind the person's; its id, for `close_tab`.
    pub fn open_tab(&mut self, url: &str) -> Result<String> {
        Ok(self.open(url)?.0)
    }

    pub fn close_tab(&mut self, tab: &str) {
        self.close(tab);
    }

    /// Whom Claude in Chrome is signed in with, from its options page (`pages.options`), open already.
    pub fn cic_look(&mut self, pages: &Pages, email: &str) -> Result<Who> {
        self.flow(pages, &mut |_| {}, |f| {
            f.shown()?;
            f.look(email)
        })
    }

    /// Claude in Chrome goes to the account claude.ai has just gone to (`a11y_flow.rs`).
    pub fn cic_resign(
        &mut self,
        pages: &Pages,
        email: &str,
        plan: &Plan,
        mut on_stage: impl FnMut(&str),
    ) -> Result<How> {
        // Its sign-in leaves a page of claude.ai's open, « installed » or the one it stopped on: closed here
        // too, where there is no Connector to do it.
        let left = |c: &mut Cdp| -> Result<Vec<String>> {
            let ours = |t: &Value| {
                let u = t["url"].as_str()?.strip_prefix(pages.claude.as_str())?;
                let its = u.starts_with("/chrome/") || u.contains(CIC_CLIENT);
                Some(t["targetId"].as_str().filter(|_| its)?.to_string())
            };
            Ok(c.pages()?.iter().filter_map(ours).collect())
        };
        let before = left(self)?;
        let r = self.flow(pages, &mut on_stage, |f| f.resign(email, plan));
        for tab in left(self).unwrap_or_default() {
            if !before.contains(&tab) {
                self.close(&tab);
            }
        }
        r
    }

    /// Open Claude Code's sign-in page `url` (from `claude auth login`) in a background tab and
    /// press its consent's Authorize only when the page names `email`; the tab is closed after.
    /// claude.ai's sign-in page in its place means the session set for the account expired.
    pub fn authorize_claude_code_at(
        &mut self,
        pages: &Pages,
        url: &str,
        email: &str,
    ) -> Result<()> {
        let tab = self.open_tab(url)?;
        let r = self.flow(pages, &mut |_| {}, |f| f.authorize(email));
        if r.is_ok() {
            // Claude Code's own address gets its answer, then its success page shows.
            std::thread::sleep(Duration::from_millis(1500));
        }
        self.close(&tab);
        r
    }
}

/// Chrome's tabs as the steps of a move read and press them. Every one is seen, in front or not, and takes
/// presses as if its window had the focus: minimized or covered, it would drop them.
struct Tabs<'a> {
    cdp: &'a mut Cdp,
    sessions: HashMap<String, String>,
    /// How many times each control was pressed: scripted first, then as a mouse does it, since a page may
    /// ignore the first, and Chrome drops the second in a page it does not show.
    presses: HashMap<(String, String), u32>,
    lost: Option<String>,
}

/// A tab, or one of its controls: its place among them and its name.
#[derive(Clone, Debug)]
struct Spot {
    tab: String,
    control: Option<(usize, String)>,
}

impl Tabs<'_> {
    fn session(&mut self, tab: &str) -> Option<String> {
        if let Some(s) = self.sessions.get(tab) {
            return Some(s.clone());
        }
        let s = self.cdp.attach(tab).ok()?;
        let on = json!({"enabled": true});
        let _ = self
            .cdp
            .call("Emulation.setFocusEmulationEnabled", on, Some(&s));
        self.sessions.insert(tab.to_string(), s.clone());
        Some(s)
    }

    fn ask(&mut self, tab: &str, script: &str) -> Option<Value> {
        let s = self.session(tab)?;
        let expr = format!("(() => {{ {CONTROLS} {script} }})()");
        self.cdp.eval(&s, &expr).ok().filter(|v| !v.is_null())
    }
}

impl Drop for Tabs<'_> {
    fn drop(&mut self) {
        for s in self.sessions.values() {
            let from = json!({"sessionId": s});
            let _ = self.cdp.call("Target.detachFromTarget", from, None);
        }
    }
}

impl Desktop for Tabs<'_> {
    type Node = Spot;

    fn browsers(&mut self) -> bool {
        self.lost.is_none()
    }

    fn documents(&mut self) -> Vec<(Spot, String)> {
        let pages = self.cdp.pages().unwrap_or_else(|e| {
            self.lost = Some(format!("{e:#}"));
            vec![]
        });
        let tab = |t: Value| {
            let tab = t["targetId"].as_str()?.to_string();
            Some((Spot { tab, control: None }, t["url"].as_str()?.to_string()))
        };
        pages.into_iter().filter_map(tab).collect()
    }

    fn page(&mut self, doc: &Spot) -> Page<Spot> {
        let script = "return {text: document.body ? document.body.innerText : '', controls: C.map((e) => [\
            e.getAttribute('role') === 'menuitem' ? 'item' : ['menu', 'true'].includes(e.getAttribute('aria-haspopup')) ? 'menu' : 'button', \
            named(e), !!e.disabled])};";
        let Some(v) = self.ask(&doc.tab, script) else {
            return Page::default();
        };
        let control = |(i, c): (usize, &Value)| {
            let name = c[1].as_str()?.to_string();
            (c[2] != true).then(|| Control {
                kind: match c[0].as_str() {
                    Some("item") => Kind::MenuItem,
                    Some("menu") => Kind::MenuButton,
                    _ => Kind::Button,
                },
                node: Spot {
                    tab: doc.tab.clone(),
                    control: Some((i, name.clone())),
                },
                name,
            })
        };
        let all = v["controls"].as_array().map(Vec::as_slice);
        Page {
            controls: (all.unwrap_or(&[]).iter().enumerate())
                .filter_map(control)
                .collect(),
            text: v["text"].as_str().unwrap_or("").to_lowercase(),
        }
    }

    fn press(&mut self, node: &Spot) -> bool {
        let Some((i, name)) = &node.control else {
            return false;
        };
        let times = self
            .presses
            .entry((node.tab.clone(), name.clone()))
            .or_insert(0);
        *times += 1;
        let scripted = *times % 2 == 1;
        // The control that was read, still there under its name.
        let find = format!(
            "const e = C[{i}]; if (!e || named(e) !== {}) return null; e.scrollIntoView({{block: 'center'}}); \
             const r = e.getBoundingClientRect(), x = r.x + r.width / 2, y = r.y + r.height / 2;",
            json!(name)
        );
        // The events a mouse press gives an element.
        let act = "const o = { bubbles: true, cancelable: true, composed: true, view: window, button: 0, \
            clientX: x, clientY: y, pointerId: 1, pointerType: 'mouse', isPrimary: true }; e.focus(); \
            e.dispatchEvent(new PointerEvent('pointerdown', { ...o, buttons: 1 })); \
            e.dispatchEvent(new MouseEvent('mousedown', { ...o, buttons: 1, detail: 1 })); \
            e.dispatchEvent(new PointerEvent('pointerup', o)); \
            e.dispatchEvent(new MouseEvent('mouseup', { ...o, detail: 1 })); \
            e.dispatchEvent(new MouseEvent('click', { ...o, detail: 1 })); return true;";
        if scripted {
            return self.ask(&node.tab, &format!("{find} {act}")).is_some();
        }
        let Some(at) = self.ask(
            &node.tab,
            &format!("{find} return r.width ? [x, y] : null;"),
        ) else {
            return false;
        };
        let (Some(x), Some(y), Some(s)) = (at[0].as_f64(), at[1].as_f64(), self.session(&node.tab))
        else {
            return false;
        };
        self.cdp.press_at(&s, (x, y)).is_ok()
    }

    fn broken(&self) -> Option<String> {
        self.lost.clone()
    }
}

/// claude.ai's session in one profile (`Cdp::jar`).
pub struct Jar {
    tab: String,
    session: String,
}

/// Whom claude.ai says is signed in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Site {
    On(String),
    Out,
    /// It answered something else, such as a challenge page.
    Unknown,
    Offline,
}

/// A cookie as `Network.setCookies` takes it.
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
    use super::stand_in::{Browser, Says};
    use super::*;

    struct Tmp(crate::paths::Paths);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0.state);
        }
    }

    fn state(tag: &str) -> Tmp {
        let mut p = crate::paths::Paths::from_env();
        p.state = std::env::temp_dir().join(format!("bascule-cdp-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p.state);
        crate::store::private_dir(&p.state).unwrap();
        Tmp(p)
    }

    #[test]
    fn the_keeper_relays_a_move_and_nothing_else() {
        let (b, t) = (Browser::start(Says::Yes), state("keeper"));
        let (at, paths) = (Some((b.port, "/devtools".to_string())), t.0.clone());
        let keeper = std::thread::spawn(move || keeper_at(at, &paths));
        let within = Duration::from_secs(20);
        let mut c = Cdp::once_allowed(&t.0, 0, within).unwrap();
        // Their other pages are not there, and not to be had; only that their profile is open.
        let ids: Vec<String> = c
            .pages()
            .unwrap()
            .iter()
            .filter_map(|p| Some(p["targetId"].as_str()?.into()))
            .collect();
        assert_eq!(ids, ["claude"]);
        assert_eq!(c.profiles().unwrap(), 2);
        assert!(c.attach("mine").is_err());
        assert!(c.open("https://bank.example/").is_err());
        let all = json!({"expression": "1"});
        assert!(c.call("Runtime.evaluate", all, Some("mine")).is_err());
        assert!(c.call("Network.getAllCookies", json!({}), None).is_err());
        assert_eq!(
            b.asked("Network.getAllCookies") + b.asked("Runtime.evaluate"),
            0
        );
        let jar = c.jar().unwrap();
        let kept = c.session_cookies(&jar).unwrap();
        let key = Some("key-me@example.com");
        assert_eq!((kept.len(), kept[0]["value"].as_str()), (1, key));
        c.close_jar(jar);
        // Two at once, and one that leaves.
        let mut other = Cdp::existing(&t.0).unwrap();
        let (page, session) = c.open("https://claude.ai/login").unwrap();
        assert_eq!(
            c.eval(&session, "location.href").unwrap(),
            "https://claude.ai/login"
        );
        drop(c);
        assert!(other
            .pages()
            .unwrap()
            .iter()
            .any(|p| p["targetId"] == page.as_str()));
        // It ends with the browser.
        *b.open.lock().unwrap() = false;
        keeper.join().unwrap().unwrap();
        assert!(Cdp::existing(&t.0).is_none());
    }

    #[test]
    fn a_connection_the_user_refuses_is_known_at_once() {
        let (b, t) = (Browser::start(Says::No), state("refused"));
        let start = Instant::now();
        let asked = crate::observe::now_ms();
        let said = keeper_at(Some((b.port, "/devtools".into())), &t.0);
        assert!(said.is_err());
        let e = Cdp::once_allowed(&t.0, asked, Duration::from_secs(60))
            .err()
            .unwrap();
        assert!(format!("{e:#}").contains("refused the connection"), "{e:#}");
        assert!(start.elapsed() < Duration::from_secs(10));
        // What an earlier one said does not count.
        let (later, short) = (crate::observe::now_ms() + 1, Duration::from_millis(600));
        let e = Cdp::once_allowed(&t.0, later, short).err().unwrap();
        assert_eq!(e.to_string(), "Chrome did not allow the connection");
        // The prompt nobody answers.
        let b = Browser::start(Says::Nothing);
        assert!(open_devtools(b.port, "/devtools", Duration::from_millis(300)).is_err());
    }

    #[test]
    fn the_port_is_found_beside_dead_ones() {
        let t = state("port");
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dead = free.local_addr().unwrap().port();
        drop(free);
        let dirs: Vec<PathBuf> = ["empty", "odd", "closed", "none", "open"]
            .iter()
            .map(|d| t.0.state.join(d))
            .collect();
        let write = |d: usize, text: String| {
            std::fs::create_dir_all(&dirs[d]).unwrap();
            std::fs::write(dirs[d].join("DevToolsActivePort"), text).unwrap();
        };
        write(0, String::new());
        write(1, "no port\n".into());
        write(2, format!("{dead}\n/devtools/browser/a"));
        write(4, format!("{port}\n/devtools/browser/b\n"));
        let found = Some((port, "/devtools/browser/b".to_string()));
        assert_eq!(endpoint_in(&dirs), found);
        // A browser closed: its file stays, and its port is not tried again until the file changes.
        assert_eq!(endpoint_in(&dirs[..3]), None);
        let l2 = std::net::TcpListener::bind(("127.0.0.1", dead));
        if l2.is_ok() {
            assert_eq!(endpoint_in(&dirs[..3]), None);
            write(2, format!("{dead}\n/devtools/browser/c"));
            assert!(endpoint_in(&dirs[..3]).is_some());
        }
    }

    #[test]
    fn every_channel_and_packaging_is_looked_at() {
        let all = profile_dirs();
        let there = |end: &str| all.iter().any(|d| d.ends_with(end));
        if cfg!(target_os = "linux") {
            assert!(there(".var/app/com.google.Chrome/config/google-chrome"));
            assert!(there("google-chrome-beta") && there("snap/chromium/common/chromium"));
        } else if cfg!(windows) {
            assert!(there("Google/Chrome Beta/User Data") && there("Chromium/User Data"));
        } else {
            assert!(there("Google/Chrome Canary"));
        }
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
