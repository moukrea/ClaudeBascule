//! The daemon's local socket for the mini-app and the CLI: `<state>/bascule.sock` (0600).
//! One JSON object per line: `{id, method, params}` → `{id, ok, result|error}`.
//! Methods: state (with `rev` and `wait_ms`: once something changed), journal, switch, reread,
//! limit.report, resume.add, resume.send, resume.dismiss, settings.get, settings.set, renew.start,
//! renew.skip, reset.use, login.start, login.adopt, login.code, login.cancel, accounts.add, accounts.remove,
//! accounts.export, accounts.import, artifacts.list, artifacts.publish, update.check, update.install,
//! window.used; the browser's (`BROWSER_METHODS`) and its popup's (`POPUP_METHODS`); the Claude Code
//! mod's mod.* (its sessions' reports and polls; install, remove, status); ping (`answers`).

use crate::alive;
use crate::cic::Wait;
use crate::claude_mod;
use crate::config::{editing, AccountList, Settings};
use crate::daemon::{strings, Cmd, Wish};
use crate::kept;
use crate::login::{self, Login};
use crate::observe::log;
use crate::observe::now_ms;
use crate::paths::Paths;
use crate::platform::{self, Stream};
use crate::sync::Mutex;
use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a session's mod waits for the service's loop to handle its limit: it is then answered
/// with what stands (`standing`).
const LIMIT_ANSWER: Duration = Duration::from_millis(700);
/// How long the mod holds a refused request for the service to say whether it can be made again: the loop
/// answers within two minutes (`daemon/steps.rs`).
const STEP_ANSWER: Duration = Duration::from_secs(120);

pub fn socket_path(paths: &Paths) -> PathBuf {
    paths.state.join("bascule.sock")
}

/// What a browser's native messaging host may ask for the Connector extension.
pub const BROWSER_METHODS: &[&str] = &[
    "web.hello",
    "web.next",
    "web.capture",
    "web.result",
    "web.page",
    "web.cic_check",
    "web.cic_pressed",
    "web.cic_done",
];

/// What the Connector's popup may ask (`popup.rs`): a view without tokens, switch, re-read,
/// resume or dismiss, the automatic switch, open the app.
pub const POPUP_METHODS: &[&str] = crate::popup::METHODS;

/// Whether a browser may call `method`: the same list for its native messaging host and for the
/// sockets made for Flatpak browsers, which answer nothing else.
pub fn browser_may(method: &str) -> bool {
    BROWSER_METHODS.contains(&method) || POPUP_METHODS.contains(&method)
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct LoginState {
    pub account: Option<String>,
    pub status: String,
    pub url: Option<String>,
    pub lines: Vec<String>,
    pub message: Option<String>,
    /// Which one it is: what ends the one before says nothing of it.
    #[serde(skip)]
    number: u64,
}

/// The sign-in under way as the window shows it.
pub(crate) fn login_view(s: &LoginState) -> Value {
    let mut v = json!(s);
    // Its page is open already, or the user has to open it.
    v["opened"] = json!(login::opens_browser());
    // What Claude Code printed that says something of a sign-in that did not end well.
    v["said"] = json!(login::said(&s.lines));
    v
}

#[cfg(test)]
#[path = "control_state_tests.rs"]
mod state_tests;

/// How long a client waits for a change, a minute at most: each holds a thread meanwhile.
fn patience(p: &Value) -> Duration {
    let ms = p.get("wait_ms").and_then(Value::as_u64).unwrap_or(0);
    Duration::from_millis(ms.min(60_000))
}

/// A change of the sign-in under way: whoever waits for the state hears of it at once.
fn login_now<T>(ctx: &Ctx, change: impl FnOnce(&mut LoginState) -> T) -> T {
    let r = change(&mut ctx.login.lock().unwrap());
    crate::live::wake();
    r
}

/// An answer as it leaves. In demo mode (`hide_emails`) no address does, in an error or in what Claude
/// Code said either; the settings go as they are, since the window sends them back, and so does what
/// the browser and the sessions need whole.
fn answered(ctx: &Ctx, method: &str, r: Result<Value>) -> Result<Value, String> {
    let mut r = r.map_err(|e| format!("{e:#}"));
    let hide = ctx.shared.lock().unwrap()["settings"]["hide_emails"] == true;
    let whole = method.starts_with("settings.")
        || method.starts_with("mod.")
        || BROWSER_METHODS.contains(&method);
    match &mut r {
        _ if !hide => {}
        Err(e) => *e = crate::config::mask_emails(e),
        Ok(_) if whole => {}
        Ok(Value::Object(o)) => {
            for (k, part) in o {
                if k != "settings" {
                    crate::config::mask_value(part);
                }
            }
        }
        Ok(v) => crate::config::mask_value(v),
    }
    r
}

struct Ctx {
    paths: Paths,
    shared: Arc<Mutex<Value>>,
    tx: Mutex<Sender<Cmd>>,
    login: Arc<Mutex<LoginState>>,
    /// The sign-in under way, shared with the service: no automatic update stops it.
    child: Arc<Mutex<Option<Login>>>,
    /// When the user last did something about it (started it, gave a code), after how long without
    /// it is given up, and the program it runs.
    touched: Mutex<std::time::Instant>,
    patience: Duration,
    program: login::Program,
    /// Windows: the key every request must carry.
    key: Option<String>,
    updates: Arc<Mutex<crate::update::UpdateState>>,
    web: Arc<Mutex<crate::web::WebHub>>,
    mods: Arc<Mutex<crate::claude_mod::ModHub>>,
}

/// Windows (no Unix sockets): `{port, key, pid}` of a 127.0.0.1 listener; every line carries the key.
pub fn json_path(paths: &Paths) -> PathBuf {
    paths.state.join("control.json")
}

pub fn serve(
    paths: Paths,
    shared: Arc<Mutex<Value>>,
    tx: Sender<Cmd>,
    updates: Arc<Mutex<crate::update::UpdateState>>,
    web: Arc<Mutex<crate::web::WebHub>>,
    mods: Arc<Mutex<crate::claude_mod::ModHub>>,
    login: Arc<Mutex<Option<Login>>>,
) -> Result<()> {
    // Windows has no Unix sockets: a 127.0.0.1 port, and a key every request must carry.
    #[cfg(not(unix))]
    let (listener, key) = {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).context("bind 127.0.0.1")?;
        let key = platform::random_key();
        let port = listener.local_addr()?.port();
        crate::store::atomic_write(
            &json_path(&paths),
            &json!({"port": port, "key": key, "pid": std::process::id()}),
        )?;
        (listener, Some(key))
    };
    #[cfg(unix)]
    let key = None;
    let ctx = Arc::new(Ctx {
        paths: paths.clone(),
        shared,
        tx: Mutex::new(tx),
        login: Default::default(),
        child: login,
        touched: Mutex::new(std::time::Instant::now()),
        patience: LOGIN_PATIENCE,
        program: Default::default(),
        key,
        updates,
        web,
        mods,
    });
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = socket_path(&paths);
        let _ = std::fs::remove_file(&path);
        let listener = std::os::unix::net::UnixListener::bind(&path)
            .with_context(|| format!("bind {}", path.display()))?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        #[cfg(target_os = "linux")]
        if !paths.isolated {
            let ctx = ctx.clone();
            let mut browsers = Browsers::default();
            browsers.look(&ctx);
            alive::spawn("browsers", move || loop {
                std::thread::sleep(BROWSERS_LOOK);
                browsers.look(&ctx);
            })?;
        }
        endpoint(&ctx, None, move || Ok(Stream::Unix(listener.accept()?.0)))?;
    }
    #[cfg(not(unix))]
    endpoint(&ctx, None, move || Ok(Stream::Tcp(listener.accept()?.0)))?;
    Ok(())
}

/// At most this many clients at once: the user's programs (each session has one that waits; two
/// descriptors each, of the 1024 a program usually has), and a browser's sandbox, which needs two or
/// three.
const CLIENTS: usize = 400;
const BROWSER_CLIENTS: usize = 32;
/// The longest request: an import, a browser's cookies (the native host's own limit).
const LONGEST: usize = 16 << 20;
const BROWSER_LONGEST: usize = 8 << 20;
/// How long a client may take to send a request, or to read its answer.
const SLOWEST: Duration = Duration::from_secs(30);

/// The socket of a Flatpak browser (`app`, its id), or the one of the user's own programs.
fn endpoint(
    ctx: &Arc<Ctx>,
    app: Option<String>,
    accept: impl FnMut() -> std::io::Result<Stream> + Send + 'static,
) -> Result<()> {
    let paths = ctx.paths.clone();
    let ctx = ctx.clone();
    let browser = app.is_some();
    let most = if browser { BROWSER_CLIENTS } else { CLIENTS };
    listen(
        if browser {
            "browser endpoint"
        } else {
            "endpoint"
        },
        most,
        accept,
        move |stream| {
            let _ = client(&ctx, stream, app.as_deref());
        },
        move |e| {
            log(
                &paths,
                "endpoint.trouble",
                json!({"error": e, "browser": browser}),
            )
        },
    )
    .context("start the endpoint's thread")
}

/// One of the clients there now.
struct Seat(Arc<AtomicUsize>);

impl Seat {
    fn take(there: &Arc<AtomicUsize>, most: usize) -> Option<Seat> {
        let seat = Seat(there.clone());
        (there.fetch_add(1, Ordering::SeqCst) < most).then_some(seat)
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Take connections for as long as the process runs, each on a thread of its own, `most` at once.
/// What the system refuses for a moment (a descriptor, a thread) costs that connection only: the
/// next one is taken a moment later, and `trouble` is told once a minute.
pub(crate) fn listen(
    name: &str,
    most: usize,
    mut accept: impl FnMut() -> std::io::Result<Stream> + Send + 'static,
    serve: impl Fn(Stream) + Send + Sync + 'static,
    trouble: impl Fn(&str) + Send + 'static,
) -> std::io::Result<()> {
    let serve = Arc::new(serve);
    let there = Arc::new(AtomicUsize::new(0));
    alive::spawn(name, move || {
        let mut said: Option<Instant> = None;
        loop {
            let failed = match accept() {
                Ok(stream) => {
                    let Some(seat) = Seat::take(&there, most) else {
                        // Closed at once: a client that is served leaves its seat soon.
                        continue;
                    };
                    let serve = serve.clone();
                    let served = alive::spawn("client", move || {
                        let _seat = seat;
                        serve(stream);
                    });
                    served.err()
                }
                Err(e) => Some(e),
            };
            if let Some(e) = failed {
                if said.is_none_or(|t| t.elapsed() > Duration::from_secs(60)) {
                    said = Some(Instant::now());
                    trouble(&e.to_string());
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    })
}

/// The next line of a client, None once it left. An error past `most` bytes, or when it does not
/// come whole within `wait`: a client that says nothing, or never ends, holds nothing for long.
pub(crate) fn read_line(
    r: &mut BufReader<Stream>,
    most: usize,
    wait: Duration,
) -> std::io::Result<Option<String>> {
    use std::io::{Error, ErrorKind};
    let until = Instant::now() + wait;
    let mut line: Vec<u8> = vec![];
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        r.get_ref().set_read_timeout(Some(left))?;
        let (n, end) = match r.fill_buf() {
            Ok([]) if line.is_empty() => return Ok(None),
            Ok([]) => (0, true),
            Ok(buf) => match buf.iter().position(|b| *b == b'\n') {
                Some(i) => {
                    line.extend_from_slice(&buf[..i]);
                    (i + 1, true)
                }
                None => {
                    line.extend_from_slice(buf);
                    (buf.len(), false)
                }
            },
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        r.consume(n);
        if line.len() > most {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "the request is too long",
            ));
        }
        if end {
            let text = String::from_utf8(line)
                .map_err(|e| Error::new(ErrorKind::InvalidData, format!("not UTF-8 text: {e}")))?;
            return Ok(Some(text));
        }
    }
}

/// How often a Flatpak browser installed (or installed again) since the last look is looked for.
#[cfg(target_os = "linux")]
const BROWSERS_LOOK: Duration = Duration::from_secs(10);

/// Flatpak browsers reach the service through a socket in their own folder, which answers the
/// browser's requests only (`flatpak.rs`).
#[cfg(target_os = "linux")]
#[derive(Default)]
struct Browsers {
    /// The socket listened on in each one's folder (its inode).
    served: BTreeMap<&'static str, Option<u64>>,
    /// What stood in the way, said once.
    said: BTreeMap<&'static str, String>,
}

#[cfg(target_os = "linux")]
impl Browsers {
    /// Set up each browser that is there and has no socket of ours, or has it no more.
    fn look(&mut self, ctx: &Arc<Ctx>) {
        use crate::flatpak;
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let home = &ctx.paths.home;
        for app in flatpak::APPS {
            let there = flatpak::on_disk(home, app);
            let served = self.served.get(app.id).is_some_and(|s| *s == there);
            if (served && there.is_some()) || flatpak::launcher(home, app).is_none() {
                continue;
            }
            let ext = platform::extension_dir();
            match flatpak::listen(home, app, &exe, ext.as_deref()) {
                Ok(l) => {
                    self.said.remove(app.id);
                    let there = flatpak::on_disk(home, app);
                    let id = Some(app.id.to_string());
                    if endpoint(ctx, id, move || Ok(Stream::Unix(l.accept()?.0))).is_ok() {
                        self.served.insert(app.id, there);
                    }
                }
                Err(e) => {
                    let e = format!("{e:#}");
                    if self.said.get(app.id) != Some(&e) {
                        let data = json!({"browser": app.name, "error": e});
                        log(&ctx.paths, "browser.no_socket", data);
                        self.said.insert(app.id, e);
                    }
                }
            }
        }
    }
}

/// One connection. That of a Flatpak browser (`app`, its id) may call `browser_may` methods only, and its
/// Connector goes by the app's name: whatever runs in that sandbox cannot pass for another browser.
fn client(ctx: &Arc<Ctx>, stream: Stream, app: Option<&str>) -> Result<()> {
    let mut w = stream.try_clone()?;
    let peer = stream.try_clone()?;
    w.set_write_timeout(Some(SLOWEST))?;
    let mut r = BufReader::new(stream);
    let longest = if app.is_some() {
        BROWSER_LONGEST
    } else {
        LONGEST
    };
    loop {
        let line = match read_line(&mut r, longest, SLOWEST) {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(e) => {
                if e.kind() == std::io::ErrorKind::InvalidData {
                    let error = json!({"id": null, "ok": false, "error": e.to_string()});
                    writeln!(w, "{error}")?;
                }
                break;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        let parsed = serde_json::from_str::<Value>(&line);
        if let (Some(key), Ok(m)) = (&ctx.key, &parsed) {
            if m.get("key").and_then(Value::as_str) != Some(key.as_str()) {
                writeln!(
                    w,
                    "{}",
                    json!({"id": m.get("id"), "ok": false, "error": "bad key"})
                )?;
                continue;
            }
        }
        let mut polled = None;
        let (id, reply) = match parsed {
            Ok(m) => {
                let id = m.get("id").cloned().unwrap_or(Value::Null);
                let method = m
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let mut params = m.get("params").cloned().unwrap_or(json!({}));
                if let (Some(app), true) = (app, method.starts_with("web.") && params.is_object()) {
                    params["client"] = json!(format!("{app}/{}", client_of(&params)));
                }
                if app.is_some() && !browser_may(&method) {
                    (id, Err("not allowed".to_string()))
                } else if method == "web.next" {
                    // The browser started the program that asks.
                    if let Some(p) = params.as_object_mut() {
                        let pid = peer.parent_of_peer().and_then(crate::a11y::browser_above);
                        p.insert("pid".into(), json!(pid));
                    }
                    (id, Ok(web_next(ctx, &params, &|| peer.gone())))
                } else {
                    if method == "mod.next" {
                        polled = params["session"].as_str().map(str::to_string);
                    }
                    (id, answered(ctx, &method, dispatch(ctx, &method, &params)))
                }
            }
            Err(e) => (Value::Null, Err(format!("invalid JSON: {e}"))),
        };
        let out = match reply {
            Ok(result) => json!({"id": id, "ok": true, "result": result}),
            Err(e) => json!({"id": id, "ok": false, "error": e}),
        };
        if let Err(e) = writeln!(w, "{out}") {
            // A session's link ended while it waited: the command is for the one after it.
            if let Some(session) = polled {
                let mut hub = ctx.mods.lock().unwrap();
                hub.give_back(&session, out["result"].clone());
            }
            return Err(e.into());
        }
    }
    Ok(())
}

/// What the service does with a limit whatever its loop is at: the sentence that stands for its
/// answer until it has one, and what the mod says if the service goes away meanwhile. None when a
/// limit is Claude Code's own business: automatic switching or « Switch on limit » off, nobody at
/// the prompt.
fn standing(ctx: &Ctx, session: Option<&str>) -> Option<Value> {
    let watching = ctx.shared.lock().unwrap()["observe_only"] == true;
    let s = settings(ctx).value;
    let (interactive, help) = {
        let hub = ctx.mods.lock().unwrap();
        let its = session.and_then(|id| hub.sessions.get(id));
        (its.is_some_and(|s| s.interactive), hub.help.clone())
    };
    if watching || !interactive || !s.auto_switch || !s.switch_on_limit {
        return None;
    }
    let (text, menu) = strings::limit_taken(&s, false, &help);
    let lang = s.lang();
    let hint = strings::tr(&lang, "limit_menu_hint");
    let away = format!("{} {hint}", strings::tr(&lang, "service_away"));
    let holds = strings::tr(&lang, "request_held");
    Some(json!({"message": text, "menu": menu, "away": away, "holds": holds}))
}

/// A usage limit stopped a session (`mod.report`, kind `limit`). The hub knows it by now; the
/// service's loop handles it (it reads the account when it must, and switches), and may be in the
/// middle of something else for minutes. The session cannot wait: past a moment, it gets what
/// stands.
fn take_limit(ctx: &Ctx, p: &Value, standing: Option<Value>) -> Result<Value> {
    let session: String = p
        .get("session")
        .and_then(Value::as_str)
        .context("no session")?
        .chars()
        .take(100)
        .collect();
    let agent = p.get("agent").and_then(Value::as_bool) == Some(true);
    let by = claude_mod::limit_of(p, now_ms());
    let done = ask(
        ctx,
        |reply| Cmd::ModLimit {
            session,
            agent,
            by,
            reply,
        },
        LIMIT_ANSWER,
    );
    let mut answer = done.unwrap_or_else(|_| json!({"switched": false, "reason": "taken"}));
    if let Some(s) = standing {
        if agent && answer["reason"] == "taken" {
            let help = ctx.mods.lock().unwrap().help.clone();
            let (text, menu) = strings::limit_taken(&settings(ctx).value, true, &help);
            answer["message"] = json!(text);
            answer["menu"] = json!(menu);
        // Not answered in time, or a limit told again.
        } else if matches!(answer["reason"].as_str(), Some("taken" | "duplicate")) {
            answer["menu"] = s["menu"].clone();
            if answer["reason"] == "taken" {
                answer["message"] = s["message"].clone();
            }
        }
        answer["standing"] = s;
    }
    Ok(answer)
}

/// A request of a session was refused in the middle of a turn (`mod.report`, kind `step`): whether it can be
/// made again, once Claude Code is on an account that answers.
fn take_step(ctx: &Ctx, p: &Value) -> Result<Value> {
    let session = p["session"].as_str().context("no session")?.to_string();
    let step = claude_mod::step_of(p, now_ms());
    let ask = ask(
        ctx,
        |reply| Cmd::ModStep {
            session,
            step,
            reply,
        },
        STEP_ANSWER,
    );
    Ok(ask.unwrap_or_else(|_| json!({"again": false})))
}

/// Have the service's loop do something, and wait for its answer. Carried out whatever happens, even
/// when it comes too late for who asked: for what is so whether or not somebody waits (a limit, a
/// new sign-in).
fn ask(
    ctx: &Ctx,
    make: impl FnOnce(Sender<Result<Value, String>>) -> Cmd,
    timeout: Duration,
) -> Result<Value> {
    let (tx, rx) = channel();
    send(ctx, make(tx))?;
    match rx.recv_timeout(timeout) {
        Ok(r) => r.map_err(|e| anyhow::anyhow!(e)),
        Err(RecvTimeoutError::Timeout) => {
            bail!("the daemon did not answer in {}s", timeout.as_secs())
        }
        Err(RecvTimeoutError::Disconnected) => bail!(FAILED),
    }
}

const FAILED: &str = "the service failed on this request (its journal says where)";

fn send(ctx: &Ctx, cmd: Cmd) -> Result<()> {
    let sent = ctx.tx.lock().unwrap().send(cmd);
    sent.map_err(|_| anyhow::anyhow!("daemon stopped"))
}

/// A session is about to use Claude in Chrome, which waits for that to go to Claude Code's account
/// (`cic::Kept::used`): the call goes on once it is there, so that it does not find it signed out or elsewhere. Not
/// when it waits for something else (the browser, a sign-in): that may take long; a pause in what somebody types may
/// come at once.
fn browser_ready(ctx: &Ctx) {
    ctx.web.lock().unwrap().cic_used(&ctx.paths, now_ms());
    let _ = send(ctx, Cmd::Wake);
    let start = Instant::now();
    let (mut moved, mut last) = (false, start);
    while start.elapsed() < Duration::from_secs(45) {
        let (moving, begins) = {
            let mut hub = ctx.web.lock().unwrap();
            // Not one that the person has to finish (« waiting »). Where it follows claude.ai, that one goes first.
            let moving = (hub.cic_flow.as_ref()).is_some_and(|f| f.stage == "working")
                || (hub.web_goes && hub.cic.follows_site);
            let due = |p: &crate::cic::Pending| p.next_ms.is_some_and(|t| t <= now_ms());
            let owed = hub.cic_pending.as_ref().is_some_and(due);
            let begins = match hub.cic_hold {
                None | Some(Wait::Unused | Wait::Later) => {
                    owed && last.elapsed() < Duration::from_secs(4)
                }
                // Somebody types, or is on claude.ai: a pause comes, or it goes on without one.
                Some(Wait::InUse) => hub.cic_pending.is_some(),
                Some(_) => false,
            };
            if begins {
                hub.call_waits(now_ms());
            }
            (moving, begins)
        };
        if !(moving || begins) {
            if moved {
                // It takes a moment to be there for Claude Code.
                std::thread::sleep(Duration::from_millis(1500));
            }
            return;
        }
        if moving {
            (moved, last) = (true, Instant::now());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// How long the loop is given to come to what a person asks, then to do it.
const COME: Duration = Duration::from_secs(45);
const DO: Duration = Duration::from_secs(90);

/// `ask`, for what a person asks (a switch, a message to send): when the loop does not come to it
/// within `come`, it is given up and never carried out, and the answer says so. Once the loop began
/// it, its end is waited for.
fn request(
    ctx: &Ctx,
    make: impl FnOnce(Sender<Result<Value, String>>) -> Cmd,
    come: Duration,
) -> Result<Value> {
    let (tx, rx) = channel();
    let wish = Arc::new(Wish::default());
    send(ctx, Cmd::Asked(Box::new(make(tx)), wish.clone()))?;
    let answer = match rx.recv_timeout(come) {
        Err(RecvTimeoutError::Timeout) => {
            if wish.give_up() {
                let step = alive::pulse().silence().1;
                bail!("the service is busy ({step}): nothing was done, try again in a moment");
            }
            rx.recv_timeout(DO)
        }
        r => r,
    };
    match answer {
        Ok(r) => r.map_err(|e| anyhow::anyhow!(e)),
        Err(RecvTimeoutError::Timeout) => {
            bail!("the service is still at it: look again in a moment")
        }
        Err(RecvTimeoutError::Disconnected) => bail!(FAILED),
    }
}

/// The settings of this moment: the file's, and for what cannot be read in it those the service goes on
/// with. A change then writes a whole file again.
fn settings(ctx: &Ctx) -> kept::Found<Settings> {
    let known = ctx.shared.lock().unwrap()["settings"].clone();
    let known: Option<Settings> = serde_json::from_value(known).ok();
    kept::settings(&ctx.paths, known.as_ref())
}

/// While an update is installed, nothing starts that its restart would cut.
fn not_updating(ctx: &Ctx) -> Result<()> {
    if ctx.updates.lock().unwrap().installing.is_some() {
        bail!("an update is being installed: try again in a minute");
    }
    Ok(())
}

fn strings(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

/// Change the rotation the person made (`Settings::rotation`), when `change` changes it. Within
/// `editing`.
fn rotation(ctx: &Ctx, change: impl FnOnce(&mut Vec<String>)) -> Result<()> {
    let kept::Found {
        value: mut s,
        wrong,
    } = settings(ctx);
    let before = s.rotation.clone();
    change(&mut s.rotation);
    if s.rotation == before {
        return Ok(());
    }
    save_settings(ctx, wrong, &s)
}

/// Write the settings. What somebody wrote there by hand, with a mistake in it (`wrong`), is not lost.
fn save_settings(ctx: &Ctx, wrong: Option<String>, s: &Settings) -> Result<()> {
    let file = ctx.paths.settings_file();
    if let Some(why) = wrong.filter(|w| w != kept::LOST) {
        kept::set_aside(&ctx.paths, &file, &why);
    }
    s.save(&file)
}

/// What a client that waits for the next state waits on: the loop's own (`state`, its `rev`), the steps
/// of a sign-in, and a loop that has been at one step for a minute: it publishes nothing then, and
/// that it is stuck is news all the same.
fn rev_of(state: &str, login: &LoginState, silence: Duration) -> String {
    let stuck = silence >= Duration::from_secs(60);
    format!("{state}.{}.{}.{stuck}", login.status, login.lines.len())
}

fn dispatch(ctx: &Arc<Ctx>, method: &str, p: &Value) -> Result<Value> {
    let long = Duration::from_secs(120);
    match method {
        // With `rev` (the last answer's) and `wait_ms`: answered once something changed since, null
        // when nothing did.
        "state" => {
            let rev = || {
                let state = ctx.shared.lock().unwrap()["rev"].to_string();
                let silence = alive::pulse().silence().0;
                rev_of(&state, &ctx.login.lock().unwrap(), silence)
            };
            if let Some(had) = p.get("rev").and_then(Value::as_str) {
                if !crate::live::changed(had, patience(p), rev) {
                    return Ok(Value::Null);
                }
            }
            let rev = rev();
            let mut v = ctx.shared.lock().unwrap().clone();
            v["login"] = login_view(&ctx.login.lock().unwrap());
            v["rev"] = json!(rev);
            // How long the loop has been in the step it is at, once that is long: what is shown is
            // of before. (Given each time, a window of 0.18 would repaint at each poll.)
            let (busy, step) = alive::pulse().silence();
            if busy >= Duration::from_secs(5) {
                v["busy_ms"] = json!(busy.as_millis() as u64);
                v["step"] = json!(step);
            }
            Ok(v)
        }
        // The journal's last events, newest first, from its file (`journal::page`).
        "journal" => {
            let limit = p.get("limit").and_then(Value::as_u64).unwrap_or(200);
            let before = p.get("before").and_then(Value::as_i64);
            let group = p.get("group").and_then(Value::as_str);
            let limit = limit.clamp(1, 2000) as usize;
            Ok(crate::journal::page(&ctx.paths, limit, before, group))
        }
        // Who is there (`answers`), without waiting for the loop or for a lock.
        "ping" => {
            let (busy, step) = alive::pulse().silence();
            Ok(
                json!({"version": env!("CARGO_PKG_VERSION"), "pid": std::process::id(),
                "ending": crate::stop::asked(), "busy_ms": busy.as_millis() as u64, "step": step}),
            )
        }
        "switch" => {
            let to = p
                .get("to")
                .and_then(Value::as_str)
                .context("switch needs 'to'")?
                .to_string();
            let follow = match (
                p.get("web").and_then(Value::as_bool),
                p.get("cic").and_then(Value::as_bool),
            ) {
                (None, None) => None,
                (w, c) => Some((w.unwrap_or(false), c.unwrap_or(false))),
            };
            request(ctx, |reply| Cmd::Switch { to, follow, reply }, COME)
        }
        "reread" => request(ctx, |reply| Cmd::Reread { reply }, COME),
        "limit.report" => {
            let source = p
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string();
            let claim = p.get("claim").and_then(Value::as_str).map(str::to_string);
            let ms = |k: &str| p.get(k).and_then(Value::as_i64);
            // Anthropic's reset header counts seconds: both are taken.
            let resets_at_ms = ms("resets_at_ms").or_else(|| ms("resets_at").map(|s| s * 1000));
            let request_at_ms = ms("request_at_ms");
            ask(
                ctx,
                |reply| Cmd::LimitReport {
                    source,
                    claim,
                    resets_at_ms,
                    request_at_ms,
                    reply,
                },
                long,
            )
        }
        "resume.send" => {
            let sessions = strings(p, "sessions");
            let texts: BTreeMap<String, String> = p
                .get("texts")
                .and_then(Value::as_object)
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                        .collect()
                })
                .unwrap_or_default();
            request(
                ctx,
                |reply| Cmd::Send {
                    sessions,
                    texts,
                    reply,
                },
                COME,
            )
        }
        "resume.add" => {
            let sessions = strings(p, "sessions");
            request(ctx, |reply| Cmd::Add { sessions, reply }, COME)
        }
        "resume.dismiss" => {
            let sessions = strings(p, "sessions");
            request(ctx, |reply| Cmd::Dismiss { sessions, reply }, COME)
        }
        "settings.get" => Ok(serde_json::to_value(settings(ctx).value)?),
        "settings.set" => {
            // Merge the given keys into the current settings, check them, write the TOML file.
            let _one = editing();
            let now = settings(ctx);
            let mut cur = serde_json::to_value(&now.value)?;
            if let (Some(c), Some(n)) = (
                cur.as_object_mut(),
                p.get("settings").and_then(Value::as_object),
            ) {
                for (k, v) in n {
                    c.insert(k.clone(), v.clone());
                }
            }
            let mut s: Settings = serde_json::from_value(cur).context("invalid settings")?;
            // The window sends every setting: this one was chosen when it changes.
            s.auto_send_chosen |= s.auto_send != now.value.auto_send;
            if !(1.0..=100.0).contains(&s.threshold_percent) {
                bail!("threshold_percent must be between 1 and 100");
            }
            let modes = crate::resets::MODES.map(|(word, _)| word);
            if !modes.contains(&s.use_resets.as_str()) {
                bail!("use_resets must be one of {}", modes.join(", "));
            }
            save_settings(ctx, now.wrong, &s)?;
            log(&ctx.paths, "settings.set", serde_json::to_value(&s)?);
            // The service reads them again now rather than at its next turn.
            let _ = ctx.tx.lock().unwrap().send(Cmd::Restate);
            Ok(serde_json::to_value(s)?)
        }
        // Sign in again on the user's request, in one window of the browser: `account` first (the card
        // they clicked), then those that end soon unless `only` ({"mode": "auto"}); else by hand
        // ({"mode": "manual", "account", "why"}: the app runs login.start).
        "renew.start" => {
            let text = |k: &str| p.get(k).and_then(Value::as_str).map(str::to_string);
            let account = text("account");
            let only = p.get("only").and_then(Value::as_bool).unwrap_or(false);
            let by = text("by").unwrap_or_else(|| "?".into());
            request(
                ctx,
                |reply| Cmd::Renew {
                    account,
                    only,
                    by,
                    reply,
                },
                COME,
            )
        }
        // Go on without the account whose turn it is.
        "renew.skip" => request(ctx, |reply| Cmd::SkipSignIn { reply }, COME),
        // Use a reset Anthropic offers `account`: `grant` (its id), or the first that serves there. Answered
        // once it is begun; the state says where it stands (`reset` of its account) and the journal
        // how it ended (`reset.used`, `reset.failed`).
        "reset.use" => {
            not_updating(ctx)?;
            let text = |k: &str| p.get(k).and_then(Value::as_str).map(str::to_string);
            let account = text("account").context("reset.use needs 'account'")?;
            let grant = text("grant");
            let by = text("by").filter(|b| b == "notice");
            let by = by.unwrap_or_else(|| "person".into());
            request(
                ctx,
                |reply| Cmd::UseReset {
                    account,
                    grant,
                    by,
                    reply,
                },
                COME,
            )
        }
        // A sign-in made outside the service (`bascule login`) finished: it takes the account's
        // place, as one made from the app.
        "login.adopt" => {
            let account = p
                .get("account")
                .and_then(Value::as_str)
                .context("login.adopt needs 'account'")?
                .to_string();
            ask(ctx, |reply| Cmd::AdoptLogin { account, reply }, long)
        }
        "login.start" => login_start(
            ctx,
            p.get("account")
                .and_then(Value::as_str)
                .context("login.start needs 'account'")?,
        ),
        "accounts.add" => {
            let email = p
                .get("email")
                .and_then(Value::as_str)
                .context("accounts.add needs 'email'")?;
            let _one = editing();
            let mut list = AccountList::load(&ctx.paths.accounts_file())?;
            let free = |n: &str| crate::vault::folder_free(&ctx.paths, n, email.trim());
            let name = list.add_where(email, free)?;
            list.save(&ctx.paths.accounts_file())?;
            // In the rotation the person made too: they add it to use it.
            rotation(ctx, |all| {
                if !all.is_empty() && !all.contains(&name) {
                    all.push(name.clone());
                }
            })?;
            log(&ctx.paths, "accounts.add", json!({"name": name}));
            let _ = ctx.tx.lock().unwrap().send(Cmd::Restate);
            Ok(json!({"name": name}))
        }
        "accounts.export" => {
            // A backup file in the downloads folder (or `out`): identity, preferences, claude.ai
            // session and Claude Code's live sign-in (see backup.rs). To be kept like a password.
            let names: Vec<String> = p
                .get("names")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let backup = crate::backup::export(&ctx.paths, &names, chrono::Utc::now())?;
            let path = match p.get("out").and_then(Value::as_str) {
                Some(o) => PathBuf::from(o),
                None => crate::backup::free_path(
                    &platform::downloads_dir(&ctx.paths.home),
                    &names,
                    chrono::Local::now(),
                ),
            };
            crate::backup::write(&path, &backup)?;
            // Accounts whose Claude Code sign-in ended or could not be read: the file has none.
            let list = AccountList::load(&ctx.paths.accounts_file())?;
            let without_cli: Vec<&str> = backup
                .accounts
                .iter()
                .filter(|e| e.claude_code.is_none())
                .filter_map(|e| Some(list.by_email(&e.email)?.name.as_str()))
                .collect();
            let with_web = backup
                .accounts
                .iter()
                .filter(|e| e.claude_ai.is_some())
                .count();
            log(
                &ctx.paths,
                "accounts.export",
                json!({"accounts": backup.accounts.len(), "with_web": with_web}),
            );
            Ok(
                json!({"path": path, "dir": path.parent(), "accounts": backup.accounts.len(), "with_web": with_web,
                    "without_cli": without_cli}),
            )
        }
        "accounts.import" => {
            let text = p
                .get("data")
                .and_then(Value::as_str)
                .context("accounts.import needs 'data'")?;
            use crate::backup;
            let backup = backup::parse(text)?;
            let nobody = backup::nobody_signed_in(&ctx.paths);
            let mut report = {
                let _one = editing();
                backup::import(&ctx.paths, &backup)?
            };
            // The accounts show at once; their sign-ins are tried, then told.
            let _ = ctx.tx.lock().unwrap().send(Cmd::Restate);
            let usages = backup::settle(&ctx.paths, Some(&backup), &mut report, &backup::check)?;
            let names: Vec<String> = report
                .accounts
                .iter()
                .filter(|i| i.cli.brought())
                .map(|i| i.name.clone())
                .collect();
            let answer = ask(
                ctx,
                |reply| Cmd::Imported {
                    names,
                    usages,
                    reply,
                },
                long,
            );
            report.active = answer
                .ok()
                .filter(|_| nobody)
                .and_then(|v| v["active"].as_str().map(str::to_string));
            log(
                &ctx.paths,
                "accounts.import",
                serde_json::to_value(&report)?,
            );
            Ok(serde_json::to_value(report)?)
        }
        "accounts.remove" => {
            let name = p
                .get("name")
                .and_then(Value::as_str)
                .context("accounts.remove needs 'name'")?;
            let _one = editing();
            let mut list = AccountList::load(&ctx.paths.accounts_file())?;
            list.by_name(name).context("unknown account")?;
            // By its tokens: `.claude.json` may name another one.
            if crate::vault::active_account(&ctx.paths, &list).is_some_and(|a| a.name == name) {
                bail!("this account is the active one: switch to another account first");
            }
            if ctx.web.lock().unwrap().signing.busy().as_deref() == Some(name) {
                bail!("this account is being signed in: end that sign-in first");
            }
            // Its tokens on this machine go with it (Claude Code itself is not touched).
            let slot = ctx.paths.account_slot(name);
            login::forget(&slot);
            // One that could not be deleted would stay on the disk with nothing to show it.
            if slot.dir.exists() || slot.oauth().ok().flatten().is_some() {
                bail!(
                    "the sign-in of '{name}' could not be deleted: the account stays in the list"
                );
            }
            login::forget(&ctx.paths.signin_slot(name));
            list.remove(name);
            list.save(&ctx.paths.accounts_file())?;
            // So do its name, its icon and its place: the next account may have the same id.
            let kept::Found { mut value, wrong } = settings(ctx);
            if value.forget(name) {
                save_settings(ctx, wrong, &value)?;
            }
            log(&ctx.paths, "accounts.remove", json!({"name": name}));
            let _ = ctx.tx.lock().unwrap().send(Cmd::Restate);
            Ok(json!({"ok": true}))
        }
        // What the active account lacks of the open sessions' pages (artifacts.rs).
        "artifacts.list" => {
            let list = AccountList::load(&ctx.paths.accounts_file())?;
            let to = crate::vault::active_account(&ctx.paths, &list)
                .map(|a| a.name.clone())
                .context("no active account")?;
            let conversations: Vec<String> = {
                let hub = ctx.mods.lock().unwrap();
                let all = hub.sessions.values();
                all.map(|s| s.conversation().to_string()).collect()
            };
            let registry = crate::artifacts::Registry::load(&ctx.paths);
            let (pages, plan) = crate::artifacts::look(&ctx.paths, &registry, &conversations, &to);
            let lacks: Vec<Value> = plan
                .jobs
                .iter()
                .map(|j| json!({"url": j.from_url, "update": j.update.is_some()}))
                .collect();
            Ok(
                json!({"account": to, "sessions": conversations.len(), "pages": pages, "lacks": lacks, "left": plan.left}),
            )
        }
        "artifacts.publish" => request(ctx, |reply| Cmd::Pages { reply }, COME),
        // The Claude Code mod, from a session: where it stands, `limit` (a usage limit stopped its
        // turn), `resume` (its answer to a resume request). Answered at once, whatever the
        // service's loop is at; but for `browser` and `step`, which wait for what they ask.
        "mod.report" => {
            let (known, watch) = {
                let mut hub = ctx.mods.lock().unwrap();
                (hub.report(p, now_ms()), hub.watch)
            };
            let standing = standing(ctx, p.get("session").and_then(Value::as_str));
            match p.get("kind").and_then(Value::as_str) {
                Some("limit") => return take_limit(ctx, p, standing),
                Some("step") => return take_step(ctx, p),
                // The session is about to call one of Claude in Chrome's tools.
                Some("browser") => browser_ready(ctx),
                _ => {}
            }
            Ok(json!({"ok": true, "known": known, "standing": standing, "watch": watch}))
        }
        // Long poll from a session's `bascule mod link`: its next command, or null after
        // `timeout_ms`; `{"type": "hello"}` when the service does not know the session.
        "mod.next" => {
            let session = p
                .get("session")
                .and_then(Value::as_str)
                .context("no session")?;
            let timeout = p
                .get("timeout_ms")
                .and_then(Value::as_u64)
                .unwrap_or(20_000)
                .min(60_000);
            let until = std::time::Instant::now() + Duration::from_millis(timeout);
            loop {
                if let Some(c) = ctx.mods.lock().unwrap().next(session, now_ms()) {
                    return Ok(c);
                }
                if std::time::Instant::now() >= until {
                    return Ok(Value::Null);
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
        // Install (or update), remove, or read the mod, through Claude Code's CLI.
        "mod.install" | "mod.remove" | "mod.status" => {
            if method == "mod.status" && p.get("refresh").and_then(Value::as_bool) != Some(true) {
                return Ok(json!(ctx.mods.lock().unwrap().status));
            }
            if method == "mod.install" {
                not_updating(ctx)?;
            }
            // The look the service takes at its start is waited for.
            let Some(working) = claude_mod::working(&ctx.mods, Duration::from_secs(30)) else {
                bail!("busy");
            };
            let r = match method {
                "mod.install" => claude_mod::install(&ctx.paths),
                "mod.remove" => claude_mod::remove(&ctx.paths),
                _ => Ok(claude_mod::status(&ctx.paths)),
            };
            drop(working);
            if method != "mod.status" {
                // What the person chose stays: removed, it is not installed again by itself.
                if r.is_ok() {
                    claude_mod::want(&ctx.paths, method == "mod.install");
                }
                log(
                    &ctx.paths,
                    method,
                    json!({"ok": r.is_ok(), "error": r.as_ref().err().map(|e| format!("{e:#}")), "kept": true}),
                );
            }
            let st = r?;
            let mut hub = ctx.mods.lock().unwrap();
            hub.status = Some(st.clone());
            // The sessions already open let go of a mod that was removed.
            if method == "mod.remove" {
                let all: Vec<String> = hub.sessions.keys().cloned().collect();
                all.iter()
                    .for_each(|id| hub.give(id, json!({"type": "reload"})));
            }
            Ok(json!(st))
        }
        m if POPUP_METHODS.contains(&m) => {
            crate::popup::call(m, p, &ctx.paths, |m, p| dispatch(ctx, m, p))
        }
        "web.hello" => {
            let browser = platform::chosen_browser(&ctx.paths).map(|b| b.id);
            let mut hub = ctx.web.lock().unwrap();
            let last = hub.seen_ms;
            if !hub.heard(client_of(p), now_ms()) {
                // Another browser's is in charge: this one only keeps its code up to date.
                return Ok(json!({"ok": true, "folder_version": crate::web::folder_version()}));
            }
            hub.hello_ms = now_ms();
            // It has just started: what it was asked before may be lost.
            hub.restoring = None;
            hub.stopped(last);
            hub.abilities = strings(p, "can");
            hub.here(&ctx.paths, browser, now_ms());
            hub.browser = p.get("browser").and_then(Value::as_str).map(str::to_string);
            hub.version = p.get("version").and_then(Value::as_str).map(str::to_string);
            // An unpacked extension keeps running its old code after an update rewrote its folder:
            // the answer carries the folder's version, and the extension reloads itself once when
            // it differs from its own (background.js). A Connector older than that is reloaded
            // from here, once per version (a browser loading another folder would loop).
            let folder = crate::web::folder_version();
            if let (Some(have), Some(new)) = (hub.version.clone(), folder.clone()) {
                let reloads_itself = p.get("self_update").and_then(Value::as_bool) == Some(true);
                if have != new && !reloads_itself && hub.reload_for.as_deref() != Some(new.as_str())
                {
                    hub.reload_for = Some(new);
                    hub.queue.push_back(json!({"type": "reload"}));
                }
            }
            Ok(json!({"ok": true, "folder_version": folder, "sitting": hub.sitting}))
        }
        "web.next" => Ok(web_next(ctx, p, &|| false)),
        // The browser's claude.ai session (sent when it changes): saved for its account.
        "web.capture" => {
            let list = AccountList::load(&ctx.paths.accounts_file())?;
            let cookies = crate::web::session_cookies(
                p.get("cookies")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]),
            );
            let email = p.get("email").and_then(Value::as_str);
            let email_given = email.is_some_and(|e| !e.is_empty());
            let signed_in = cookies.iter().any(|c| {
                matches!(
                    c.get("name").and_then(Value::as_str),
                    Some("sessionKey") | Some("sessionKeyV3")
                )
            });
            // The user signed in on one of claude.ai's pages (an older Connector does not say).
            let theirs = p.get("signed_in").and_then(Value::as_bool);
            let client = client_of(p);
            let mut hub = ctx.web.lock().unwrap();
            if !hub.heard(client, now_ms()) {
                // Another browser's Connector is in charge. Signing in to claude.ai here puts this one
                // in charge, when nothing is under way over there.
                if !(signed_in && email_given && theirs == Some(true) && hub.free()) {
                    return Ok(json!({"account": null, "other": true}));
                }
                hub.take_charge(client, now_ms());
            }
            hub.captured_ms = now_ms();
            hub.signed_in = signed_in;
            let active = || {
                let a = crate::vault::active_account(&ctx.paths, &list);
                a.map(|a| a.name.clone())
            };
            if !signed_in {
                hub.went_along(&ctx.paths, None, active);
                hub.account = None;
                hub.unknown_email = None;
                return Ok(json!({"account": null}));
            }
            // claude.ai no longer accepts this session: the browser is in fact signed out. A copy
            // of that same session in the vault is dead too: switching to it would sign the
            // browser out, so it goes.
            if p.get("session").and_then(Value::as_str) == Some("invalid") {
                let dead = crate::web::account_for(&ctx.paths, &list, None, &cookies);
                if let Some(name) = &dead {
                    if crate::web::load(&ctx.paths, name)
                        .is_some_and(|s| crate::web::whole_session(&s.cookies, &cookies))
                    {
                        crate::web::forget(&ctx.paths, name);
                    }
                    if hub.account.is_some() || hub.account_checked {
                        hub.notes
                            .push_back(("web.session_expired".into(), json!({"account": name})));
                    }
                }
                hub.went_along(&ctx.paths, None, active);
                hub.account = None;
                (hub.account_checked, hub.signed_in) = (false, false);
                hub.unknown_email = None;
                return Ok(json!({"account": null, "expired": dead}));
            }
            match crate::web::account_for(&ctx.paths, &list, email, &cookies) {
                Some(name) => {
                    let email = list
                        .by_name(&name)
                        .map(|a| a.email.clone())
                        .unwrap_or_default();
                    // Another session than the one saved, which claude.ai accepts, after one of its
                    // sign-in pages was open: the user signed the account in, whichever one claude.ai
                    // was on before.
                    let saved = crate::web::load(&ctx.paths, &name);
                    let same = (saved.as_ref())
                        .is_some_and(|s| crate::web::same_session(&s.cookies, &cookies));
                    let fresh = email_given && theirs != Some(false) && !same;
                    let from = Some(client).filter(|c| !c.is_empty());
                    if let Some(c) = from.filter(|_| same) {
                        crate::web::adopt(&ctx.paths, &list, c);
                    }
                    // Without the address, the account is a guess from the cookies, which another account
                    // signed in a moment ago may still carry: it takes the place of no other session, and
                    // says nothing of where claude.ai is. The Connector asks again a moment later.
                    if !email_given && !same && saved.is_some() {
                        hub.account_checked = false;
                        return Ok(json!({"account": null, "checked": false}));
                    }
                    crate::web::keep(&ctx.paths, &name, email, cookies, from, fresh, now_ms())?;
                    if email_given {
                        // What went wrong with claude.ai before is over.
                        hub.last_error = None;
                    }
                    if fresh || (saved.is_none() && email_given) {
                        // They did what was asked of them.
                        hub.keep_cic(&ctx.paths, |k| k.signed_in(&name));
                    }
                    if fresh {
                        hub.signed_in(&name, now_ms());
                        // On a page of their own (`ours`: not in the sitting's window), for another
                        // account than the one whose turn it is: this is where they want claude.ai.
                        let ours = p.get("ours").and_then(Value::as_bool) == Some(true);
                        let turn = hub.renew_flow.as_ref().is_some_and(|f| {
                            crate::renew::running(f) && f.sitting && f.account == name
                        });
                        if !ours && !turn {
                            if let Some(b) = hub.renew_back.as_mut() {
                                b.account = Some(name.clone());
                            }
                            hub.put_by_hand(&ctx.paths, active().as_deref());
                        }
                    }
                    if hub.account.as_deref() != Some(name.as_str()) {
                        // During a Claude in Chrome move or a sign-in renewal, claude.ai changes
                        // account for it.
                        let cic_move = hub.cic_flow.as_ref().is_some_and(crate::web::moving)
                            || hub.renew_flow.as_ref().is_some_and(crate::renew::running);
                        hub.notes.push_back((
                            "web.account".into(),
                            json!({"account": name, "cic_move": cic_move}),
                        ));
                    }
                    hub.went_along(&ctx.paths, Some(&name), active);
                    hub.account = Some(name.clone());
                    hub.account_checked = email_given;
                    hub.unknown_email = None;
                    Ok(json!({"account": name, "checked": email_given}))
                }
                None => {
                    // Theirs, outside the list: claude.ai stays there.
                    let email = email.filter(|e| !e.is_empty()).map(str::to_string);
                    let new = email.is_some() && hub.unknown_email != email;
                    if new && theirs == Some(true) {
                        hub.put_by_hand(&ctx.paths, active().as_deref());
                    }
                    hub.went_along(&ctx.paths, None, active);
                    hub.account = None;
                    hub.unknown_email = email;
                    Ok(json!({"account": null}))
                }
            }
        }
        "web.result" => {
            let ok = p.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let mut hub = ctx.web.lock().unwrap();
            // The answer to a renewal's command: whoever sent it reads it.
            if let Some(id) = p.get("id").and_then(Value::as_i64) {
                hub.answered(id, p.clone());
                return Ok(json!({"ok": true}));
            }
            let short = |k: &str| {
                let text = p.get(k).and_then(Value::as_str)?;
                Some(text.chars().take(300).collect::<String>())
            };
            hub.last_error = if ok { None } else { short("error") };
            let note = json!({"account": short("to"), "error": hub.last_error});
            // A Connector from before says it without a number: what is owed waits like after any failure.
            let error = hub.last_error.clone().filter(|_| !ok);
            let to = p.get("to").and_then(Value::as_str);
            let owed = hub.web_pending.as_mut();
            if let (Some(e), Some(owed)) = (error, owed.filter(|o| Some(o.to.as_str()) == to)) {
                owed.failed(crate::cic::cause(&e), &e, now_ms());
            }
            let kind = if ok {
                "web.switched"
            } else {
                "web.switch_failed"
            };
            hub.notes.push_back((kind.into(), note));
            Ok(json!({"ok": true}))
        }
        // A page of a move opened in the profile of this Connector. Another one is in charge: the move goes on
        // elsewhere, and this Connector, the only one that can, closes the page.
        "web.page" => {
            let mut hub = ctx.web.lock().unwrap();
            let ours = hub.heard(client_of(p), now_ms());
            let page = p.get("page").and_then(Value::as_str);
            if let Some(page) = page.filter(|_| !ours) {
                hub.strays(page);
            }
            Ok(json!({"ours": ours}))
        }
        "web.switch" => {
            let to = p
                .get("to")
                .and_then(Value::as_str)
                .context("web.switch needs 'to'")?;
            let list = AccountList::load(&ctx.paths.accounts_file())?;
            list.by_name(to).context("unknown account")?;
            let mut hub = ctx.web.lock().unwrap();
            if !hub.connected(now_ms()) {
                bail!("the browser is not connected");
            }
            if !crate::web::has_for(&ctx.paths, to, hub.client.as_deref()) {
                bail!("no claude.ai session saved for {to}: sign it in in the browser once");
            }
            hub.web_pending = Some(crate::cic::Pending::new(to, now_ms()));
            hub.keep_cic(&ctx.paths, |k| k.web_asked = Some(to.to_string()));
            // What has the browser now would put it back elsewhere.
            hub.goes_back_to(to);
            drop(hub);
            send(ctx, Cmd::Follow)?;
            Ok(json!({"ok": true}))
        }
        // Sign an account in to claude.ai in the browser, so that its session is saved: in the sitting's
        // window, claude.ai being as it was afterwards.
        "web.login" => {
            let name = p
                .get("account")
                .and_then(Value::as_str)
                .context("web.login needs 'account'")?;
            let list = AccountList::load(&ctx.paths.accounts_file())?;
            list.by_name(name).context("unknown account")?;
            let (connected, knows) = {
                let hub = ctx.web.lock().unwrap();
                (hub.connected(now_ms()), hub.can(crate::renew::SIGN_IN))
            };
            if !connected || !knows {
                bail!("the browser is not connected");
            }
            let one = json!({"account": name, "only": true, "by": "browser"});
            dispatch(ctx, "renew.start", &one)
        }
        // Move Claude in Chrome to an account, on the user's request (`Daemon::move_cic`).
        "web.cic_begin" => {
            let to = p
                .get("to")
                .and_then(Value::as_str)
                .context("web.cic_begin needs 'to'")?
                .to_string();
            request(ctx, |reply| Cmd::MoveCic { to, reply }, COME)
        }
        // Have the browser reachable for Claude in Chrome's moves (macOS: the system asks for the permission, and
        // its settings open). The service sees to it by itself elsewhere (`Daemon::reach_tick`).
        "a11y.prepare" => {
            let browser = platform::chosen_browser(&ctx.paths);
            let n = crate::a11y::prepare(browser.as_ref())?;
            crate::a11y::open_settings()?;
            let pid = ctx.web.lock().unwrap().browser_pid;
            let access = crate::a11y::look(&crate::a11y::Whose {
                browser,
                pid,
                wanted: true,
            });
            let mut hub = ctx.web.lock().unwrap();
            hub.a11y_state = access.state;
            hub.a11y_error = access.error;
            Ok(json!({"launchers": n}))
        }
        // Close the browser and start it again with its windows, so that a move can press in it (Linux,
        // `opener::restart`): on the user's click only.
        "browser.restart" => {
            let run = p.get("run").and_then(Value::as_str).map(str::to_string);
            let cmd = |reply| Cmd::RestartBrowser { run, reply };
            ask(ctx, cmd, Duration::from_secs(10))
        }
        // The Connector sees claude.ai's check that a person is there on the consent page of the move in progress.
        "web.cic_check" => {
            let mut hub = ctx.web.lock().unwrap();
            if hub.heard(client_of(p), now_ms()) {
                hub.checks(&ctx.paths);
            }
            Ok(json!({"ok": true}))
        }
        // The Connector has just pressed that page: nothing else presses it while claude.ai answers.
        "web.cic_pressed" => {
            let mut hub = ctx.web.lock().unwrap();
            if hub.heard(client_of(p), now_ms()) {
                hub.pressed(now_ms());
            }
            Ok(json!({"ok": true}))
        }
        // claude.ai has just let Claude in Chrome in: by a move, which reads Claude in Chrome's own page, or by the
        // person's hand.
        "web.cic_done" => {
            let client = p.get("client").and_then(Value::as_str);
            (ctx.web.lock().unwrap()).let_in(&ctx.paths, client, now_ms());
            Ok(json!({"ok": true}))
        }
        "web.cic_cancel" => {
            let mut hub = ctx.web.lock().unwrap();
            if hub.cic_flow.as_ref().is_some_and(crate::web::moving) {
                hub.keep_cic(&ctx.paths, |k| k.asked = None);
                hub.cic_flow = None;
            }
            Ok(json!({"ok": true}))
        }
        "web.forget" => {
            let name = p
                .get("account")
                .and_then(Value::as_str)
                .context("web.forget needs 'account'")?;
            crate::web::forget(&ctx.paths, name);
            Ok(json!({"ok": true}))
        }
        "update.check" => {
            let st = crate::update::check(env!("CARGO_PKG_VERSION"));
            let mut g = ctx.updates.lock().unwrap();
            g.refresh(st);
            Ok(serde_json::to_value(&*g)?)
        }
        // The « Update » button: the service installs that version as it installs its own updates.
        "update.install" => {
            let version = p.get("version").and_then(Value::as_str).map(str::to_string);
            request(ctx, |reply| Cmd::Update { version, reply }, COME)
        }
        // Someone uses the window (said every half minute at most): an automatic update, which
        // closes it, waits for a pause.
        "window.used" => {
            ctx.updates.lock().unwrap().used = Some(std::time::Instant::now());
            Ok(json!({"ok": true}))
        }
        "login.code" => {
            let code = p
                .get("code")
                .and_then(Value::as_str)
                .context("login.code needs 'code'")?;
            let mut g = ctx.child.lock().unwrap();
            g.as_mut()
                .context("no sign-in running")?
                .submit_code(code)?;
            *ctx.touched.lock().unwrap() = std::time::Instant::now();
            Ok(json!({"ok": true}))
        }
        "login.cancel" => {
            let mut child = ctx.child.lock().unwrap();
            // Told late, once the next one began: not that one.
            let name = p.get("account").and_then(Value::as_str);
            let its = |s: &LoginState| name.is_none() || s.account.as_deref() == name;
            if its(&ctx.login.lock().unwrap()) {
                if let Some(l) = child.as_mut() {
                    platform::end(&mut l.child);
                }
                login_now(ctx, |s| s.status = "cancelled".into());
            }
            Ok(json!({"ok": true}))
        }
        _ => bail!("unknown method '{method}'"),
    }
}

/// The id a Connector has in its browser ("": one from before it had one).
fn client_of(p: &Value) -> &str {
    p.get("client").and_then(Value::as_str).unwrap_or("")
}

/// Long poll from the browser: the next command, or null after `timeout_ms`. `gone`: whether the
/// browser's side of the connection closed; it then takes no command, and does not count as there.
fn web_next(ctx: &Ctx, p: &Value, gone: &dyn Fn() -> bool) -> Value {
    let timeout = p
        .get("timeout_ms")
        .and_then(Value::as_u64)
        .unwrap_or(20_000)
        .min(60_000);
    // The browser's program says for which Connector it asks (an older one does not).
    let client = p.get("client").and_then(Value::as_str);
    let pid = p.get("pid").and_then(Value::as_u64).map(|n| n as u32);
    let until = std::time::Instant::now() + Duration::from_millis(timeout);
    let hello = ctx.web.lock().unwrap().hello_ms;
    loop {
        {
            let mut hub = ctx.web.lock().unwrap();
            let mine = client.is_none() || hub.client.as_deref() == client;
            if gone() {
                match client {
                    Some(c) if !mine => drop(hub.others.remove(c)),
                    // It loaded itself again, and has said hello since: the program of the one before ends.
                    _ if hub.hello_ms != hello => {}
                    _ => hub.left(),
                }
                return Value::Null;
            }
            // Another browser's is in charge: this one waits for its turn.
            if !client.is_none_or(|c| hub.heard(c, now_ms())) {
                drop(hub);
                if std::time::Instant::now() >= until {
                    return Value::Null;
                }
                std::thread::sleep(Duration::from_millis(1_000));
                continue;
            }
            // The extension polls but never said hello to this service (it restarted while the
            // browser kept its connection): reloading it makes it introduce itself, report
            // claude.ai's account and run its latest installed code.
            let now = now_ms();
            hub.seen(now);
            hub.browser_pid = pid.or(hub.browser_pid);
            if hub.first_poll_ms == 0 {
                hub.first_poll_ms = now;
            }
            if hub.version.is_none() && !hub.reload_asked && now - hub.first_poll_ms > 10_000 {
                hub.reload_asked = true;
                return json!({"type": "reload"});
            }
            if let Some(c) = hub.queue.pop_front() {
                return c;
            }
        }
        if std::time::Instant::now() >= until {
            return Value::Null;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// A sign-in by hand nobody finishes is given up after this long without a code: `claude auth login`
/// goes on waiting (docs/internals.md), and holds every renewal meanwhile.
const LOGIN_PATIENCE: Duration = Duration::from_secs(15 * 60);
/// How long the next one waits for the end of one that is left behind.
const LOGIN_ENDS: Duration = Duration::from_secs(5);

/// The thread of a sign-in, by its number: however it ends, that sign-in is not left « running » (nothing
/// else would ever start another one).
struct SignIn(Arc<Ctx>, u64);

impl Drop for SignIn {
    fn drop(&mut self) {
        let mut child = self.0.child.lock().unwrap();
        let mut s = self.0.login.lock().unwrap();
        if s.number != self.1 {
            return;
        }
        *child = None;
        if s.status == "running" {
            s.status = "error".into();
            s.message = Some(FAILED.into());
        }
    }
}

/// The turn of a sign-in by hand. One that still runs was left behind (its dialog went with the window):
/// the person is at this one now, and that one ends.
fn turn_by_hand(ctx: &Ctx, name: &str) -> Result<login::Turn> {
    let cut = {
        let mut child = ctx.child.lock().unwrap();
        child.as_mut().map(|l| {
            let runs = matches!(l.child.try_wait(), Ok(None));
            platform::end(&mut l.child);
            runs
        })
    };
    let before = ctx.login.lock().unwrap().account.clone();
    let until = Instant::now() + LOGIN_ENDS;
    let turn = loop {
        let turn = ctx.web.lock().unwrap().signing.take(name);
        if turn.is_ok() || cut.is_none() || Instant::now() >= until {
            break turn?;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    // What it left in its folder: its own thread cannot any more. One that had just worked keeps it.
    if let Some(other) = before.filter(|o| cut == Some(true) && o != name) {
        login::forget(&ctx.paths.signin_slot(&other));
    }
    Ok(turn)
}

fn login_start(ctx: &Arc<Ctx>, name: &str) -> Result<Value> {
    not_updating(ctx)?;
    let list = AccountList::load(&ctx.paths.accounts_file())?;
    let account = list
        .by_name(name)
        .with_context(|| format!("unknown account '{name}'"))?
        .clone();
    let turn = turn_by_hand(ctx, name)?;
    let l = Login::start(&ctx.paths, &account, None, Some(turn), &ctx.program)?;
    *ctx.touched.lock().unwrap() = std::time::Instant::now();
    let number = {
        let mut child = ctx.child.lock().unwrap();
        *child = Some(l);
        login_now(ctx, |s| {
            *s = LoginState {
                account: Some(name.into()),
                status: "running".into(),
                number: s.number + 1,
                ..Default::default()
            };
            s.number
        })
    };
    let ctx2 = ctx.clone();
    let ends = SignIn(ctx.clone(), number);
    alive::spawn("sign-in", move || {
        let _ends = ends;
        let mut late = false;
        let finished = loop {
            std::thread::sleep(Duration::from_millis(200));
            let mut g = ctx2.child.lock().unwrap();
            let Some(l) = g.as_mut() else { break None };
            if !late && ctx2.touched.lock().unwrap().elapsed() > ctx2.patience {
                late = true;
                let _ = l.child.kill();
            }
            while let Ok(line) = l.lines.try_recv() {
                login_now(&ctx2, |s| {
                    if s.url.is_none() {
                        s.url = Login::url_in(&line);
                    }
                    s.lines.push(line);
                });
            }
            if let Ok(Some(status)) = l.child.try_wait() {
                *g = None;
                break Some(status.success());
            }
        };
        let mut result = match finished {
            Some(true) => login::verify(&ctx2.paths, &account).map(|_| "done".to_string()),
            _ if late => Err(anyhow::anyhow!("nobody finished the sign-in: given up")),
            _ => Err(anyhow::anyhow!("the sign-in did not finish")),
        };
        // It takes the account's place (Claude Code's for the active one) once it has worked.
        if result.is_ok() {
            result = ask(
                &ctx2,
                |reply| Cmd::AdoptLogin {
                    account: account.name.clone(),
                    reply,
                },
                Duration::from_secs(120),
            )
            .map(|_| "done".to_string());
        } else {
            // Under its turn again: another sign-in may have begun there meanwhile.
            let turn = ctx2.web.lock().unwrap().signing.take(&account.name);
            if turn.is_ok() {
                login::forget(&ctx2.paths.signin_slot(&account.name));
            }
        }
        // Read the account at once: its card shows the new sign-in instead of waiting for the
        // next regular read of resting accounts.
        if result.is_ok() {
            let (tx, _rx) = channel();
            let _ = ctx2.tx.lock().unwrap().send(Cmd::Reread { reply: tx });
        }
        login_now(&ctx2, |s| match result {
            _ if s.number != number || s.status == "cancelled" => {}
            Ok(st) => {
                s.status = st;
                log(&ctx2.paths, "login", json!({"account": account.name}));
            }
            Err(e) => {
                s.status = "error".into();
                s.message = Some(format!("{e:#}"));
                log(
                    &ctx2.paths,
                    "login.failed",
                    json!({"account": account.name, "why": if late { "given_up" } else { "failed" }}),
                );
            }
        });
    })?;
    Ok(json!({"ok": true}))
}

/// Nobody answers on the local endpoint: the service does not run (or not yet).
#[derive(Clone, Copy, Debug)]
pub struct NotThere;

impl std::fmt::Display for NotThere {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the Claude Bascule service is not running")
    }
}

impl std::error::Error for NotThere {}

/// One request on a connection, and its answer.
fn exchange(s: Stream, request: Value) -> Result<Value> {
    let mut w = s.try_clone()?;
    writeln!(w, "{request}")?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line)?;
    if line.is_empty() {
        bail!("the service ended before it answered");
    }
    let v: Value = serde_json::from_str(&line)?;
    if v.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(v.get("result").cloned().unwrap_or(Value::Null))
    } else {
        bail!(
            "{}",
            v.get("error").and_then(Value::as_str).unwrap_or("refused")
        )
    }
}

/// A one-shot client, for the CLI and the mini-app.
pub fn call(paths: &Paths, method: &str, params: Value) -> Result<Value> {
    let ep = platform::connect(&socket_path(paths), &json_path(paths))
        .map_err(|e| e.context(NotThere))?;
    ep.stream.set_read_timeout(Some(Duration::from_secs(150)))?;
    let request = json!({"id": 1, "method": method, "params": params});
    exchange(ep.stream, platform::keyed(request, &ep.key))
}

/// A one-shot request on a given Unix socket (a Flatpak browser's).
#[cfg(unix)]
pub fn call_socket(path: &std::path::Path, method: &str, params: Value) -> Result<Value> {
    let s = std::os::unix::net::UnixStream::connect(path).context(NotThere)?;
    s.set_read_timeout(Some(Duration::from_secs(150)))?;
    exchange(
        Stream::Unix(s),
        json!({"id": 1, "method": method, "params": params}),
    )
}

/// What the service says of itself, within `wait`: `{version, pid, ending, busy_ms, step}`. An
/// older one answers that it does not know the question: it is there too (`{}`). Another program that
/// took the port of a service that is gone (Windows) is not.
pub fn ping(paths: &Paths, wait: Duration) -> Option<Value> {
    let ep = platform::connect(&socket_path(paths), &json_path(paths)).ok()?;
    let _ = ep.stream.set_write_timeout(Some(wait));
    let mut w = ep.stream.try_clone().ok()?;
    let request = platform::keyed(json!({"id": 1, "method": "ping"}), &ep.key);
    writeln!(w, "{request}").ok()?;
    let line = read_line(&mut BufReader::new(ep.stream), 1 << 16, wait).ok()??;
    let v: Value = serde_json::from_str(&line).ok()?;
    if v["ok"] == true {
        return Some(v["result"].clone());
    }
    let older = v["error"]
        .as_str()
        .is_some_and(|e| e.starts_with("unknown method"));
    older.then(|| json!({}))
}

/// Whether the service answers on its local endpoint.
pub fn answers(paths: &Paths) -> bool {
    ping(paths, Duration::from_secs(5)).is_some()
}

/// Whether this process's own endpoint still takes connections, seen from outside. One closed at
/// once is taken too: every seat is held at that moment. Not when another process answers there: the
/// state folder was removed, or put back from a copy, and a second service has its place in it.
pub fn is_open(paths: &Paths) -> bool {
    let Ok(ep) = platform::connect(&socket_path(paths), &json_path(paths)) else {
        return false;
    };
    let wait = Duration::from_secs(10);
    let _ = ep.stream.set_write_timeout(Some(wait));
    let Ok(mut w) = ep.stream.try_clone() else {
        return false;
    };
    let request = platform::keyed(json!({"id": 1, "method": "ping"}), &ep.key);
    let _ = writeln!(w, "{request}");
    match read_line(&mut BufReader::new(ep.stream), 1 << 16, wait) {
        Ok(Some(line)) => {
            let v: Value = serde_json::from_str(&line).unwrap_or_default();
            let pid = v["result"]["pid"].as_u64();
            pid.is_none_or(|p| p == u64::from(std::process::id()))
        }
        Ok(None) => true,
        Err(e) => e.kind() == std::io::ErrorKind::ConnectionReset,
    }
}

/// Whether the service is there: it has its place, or answers on its local endpoint.
pub fn is_running(paths: &Paths) -> bool {
    alive::is_there(paths)
}

#[cfg(test)]
#[path = "control_tests.rs"]
mod endpoint_tests;
#[cfg(test)]
#[path = "control_signin_tests.rs"]
mod signin_tests;
