//! The daemon's local socket for the mini-app and the CLI: `<state>/bascule.sock` (0600).
//! One JSON object per line: `{id, method, params}` → `{id, ok, result|error}`.
//! Methods: state (with `rev` and `wait_ms`: once something changed), journal, switch, reread,
//! limit.report, resume.add, resume.send, resume.dismiss, settings.get, settings.set, renew.start,
//! login.start, login.code, login.cancel, accounts.add, accounts.remove, accounts.export,
//! accounts.import, update.check, update.install, window.used; the browser's (`BROWSER_METHODS`)
//! and its popup's
//! (`POPUP_METHODS`); the Claude Code mod's mod.* (its sessions' reports and polls; install,
//! remove, status).

use crate::config::{AccountList, Settings};
use crate::daemon::Cmd;
use crate::login::{self, Login};
use crate::observe::log;
use crate::observe::now_ms;
use crate::paths::Paths;
use crate::platform::{self, Stream};
use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub fn socket_path(paths: &Paths) -> PathBuf {
    paths.state.join("bascule.sock")
}

/// What a browser's native messaging host may ask for the Connector extension.
pub const BROWSER_METHODS: &[&str] = &[
    "web.hello",
    "web.next",
    "web.capture",
    "web.result",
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
        // Flatpak browsers reach the service through a socket in their own folder, which answers
        // the browser's requests only.
        if let Ok(exe) = std::env::current_exe() {
            let ext = platform::extension_dir();
            for sock in crate::flatpak::setup(&paths.home, &exe, ext.as_deref()) {
                let _ = std::fs::remove_file(&sock);
                let Ok(l) = std::os::unix::net::UnixListener::bind(&sock) else {
                    continue;
                };
                let _ = std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600));
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    for stream in l.incoming().flatten() {
                        let ctx = ctx.clone();
                        std::thread::spawn(move || {
                            let _ = client(&ctx, Stream::Unix(stream), true);
                        });
                    }
                });
            }
        }
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let _ = client(&ctx, Stream::Unix(stream), false);
                });
            }
        });
    }
    #[cfg(not(unix))]
    {
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let _ = client(&ctx, Stream::Tcp(stream), false);
                });
            }
        });
    }
    Ok(())
}

/// One connection; a browser's (`browser`) may call `browser_may` methods only.
fn client(ctx: &Arc<Ctx>, stream: Stream, browser: bool) -> Result<()> {
    let mut w = stream.try_clone()?;
    for line in BufReader::new(stream).lines() {
        let line = line?;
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
        let (id, reply) = match parsed {
            Ok(m) => {
                let id = m.get("id").cloned().unwrap_or(Value::Null);
                let method = m
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let params = m.get("params").cloned().unwrap_or(json!({}));
                if browser && !browser_may(&method) {
                    (id, Err("not allowed".to_string()))
                } else {
                    (id, answered(ctx, &method, dispatch(ctx, &method, &params)))
                }
            }
            Err(e) => (Value::Null, Err(format!("invalid JSON: {e}"))),
        };
        let out = match reply {
            Ok(result) => json!({"id": id, "ok": true, "result": result}),
            Err(e) => json!({"id": id, "ok": false, "error": e}),
        };
        writeln!(w, "{out}")?;
    }
    Ok(())
}

fn ask(
    ctx: &Ctx,
    make: impl FnOnce(Sender<Result<Value, String>>) -> Cmd,
    timeout: Duration,
) -> Result<Value> {
    let (tx, rx) = channel();
    ctx.tx
        .lock()
        .unwrap()
        .send(make(tx))
        .map_err(|_| anyhow::anyhow!("daemon stopped"))?;
    match rx.recv_timeout(timeout) {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => bail!(e),
        Err(_) => bail!("the daemon did not answer in {}s", timeout.as_secs()),
    }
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

fn dispatch(ctx: &Arc<Ctx>, method: &str, p: &Value) -> Result<Value> {
    let long = Duration::from_secs(120);
    match method {
        // With `rev` (the last answer's) and `wait_ms`: answered once something changed since, null
        // when nothing did.
        "state" => {
            let rev = || {
                let state = ctx.shared.lock().unwrap()["rev"].to_string();
                let login = ctx.login.lock().unwrap();
                format!("{state}.{}.{}", login.status, login.lines.len())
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
            ask(ctx, |reply| Cmd::Switch { to, follow, reply }, long)
        }
        "reread" => ask(ctx, |reply| Cmd::Reread { reply }, long),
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
            ask(
                ctx,
                |reply| Cmd::Send {
                    sessions,
                    texts,
                    reply,
                },
                long,
            )
        }
        "resume.add" => {
            let sessions = strings(p, "sessions");
            ask(ctx, |reply| Cmd::Add { sessions, reply }, long)
        }
        "resume.dismiss" => {
            let sessions = strings(p, "sessions");
            ask(ctx, |reply| Cmd::Dismiss { sessions, reply }, long)
        }
        "settings.get" => Ok(serde_json::to_value(Settings::load(
            &ctx.paths.settings_file(),
        )?)?),
        "settings.set" => {
            // Merge the given keys into the current settings, check them, write the TOML file.
            let mut cur = serde_json::to_value(Settings::load(&ctx.paths.settings_file())?)?;
            if let (Some(c), Some(n)) = (
                cur.as_object_mut(),
                p.get("settings").and_then(Value::as_object),
            ) {
                for (k, v) in n {
                    c.insert(k.clone(), v.clone());
                }
            }
            let s: Settings = serde_json::from_value(cur).context("invalid settings")?;
            if !(1.0..=100.0).contains(&s.threshold_percent) {
                bail!("threshold_percent must be between 1 and 100");
            }
            crate::store::private_dir(&ctx.paths.config_dir)?;
            let text = toml::to_string_pretty(&s)?;
            let tmp = ctx.paths.settings_file().with_extension("toml.tmp");
            std::fs::write(&tmp, text)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
            }
            std::fs::rename(&tmp, ctx.paths.settings_file())?;
            log(&ctx.paths, "settings.set", serde_json::to_value(&s)?);
            // The service reads them again now rather than at its next turn.
            let _ = ctx.tx.lock().unwrap().send(Cmd::Restate);
            Ok(serde_json::to_value(s)?)
        }
        // Sign an account in again on the user's request: unattended when a way is there
        // ({"mode": "auto"}), else by hand ({"mode": "manual"}: the app runs login.start).
        "renew.start" => {
            let account = p
                .get("account")
                .and_then(Value::as_str)
                .context("renew.start needs 'account'")?
                .to_string();
            ask(
                ctx,
                |reply| Cmd::Renew { account, reply },
                Duration::from_secs(10),
            )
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
            let mut list = AccountList::load(&ctx.paths.accounts_file())?;
            let name = list.add(email)?;
            list.save(&ctx.paths.accounts_file())?;
            log(&ctx.paths, "accounts.add", json!({"name": name}));
            let _ = ctx.tx.lock().unwrap().send(Cmd::Restate);
            Ok(json!({"name": name}))
        }
        "accounts.export" => {
            // A backup file in the downloads folder (or `out`): identity, preferences, claude.ai
            // session; never Claude Code's tokens (see backup.rs).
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
            let report = crate::backup::import(&ctx.paths, &crate::backup::parse(text)?)?;
            log(
                &ctx.paths,
                "accounts.import",
                serde_json::to_value(&report)?,
            );
            let _ = ctx.tx.lock().unwrap().send(Cmd::Restate);
            Ok(serde_json::to_value(report)?)
        }
        "accounts.remove" => {
            let name = p
                .get("name")
                .and_then(Value::as_str)
                .context("accounts.remove needs 'name'")?;
            let mut list = AccountList::load(&ctx.paths.accounts_file())?;
            list.by_name(name).context("unknown account")?;
            // By its tokens: `.claude.json` may name another one.
            if crate::vault::active_account(&ctx.paths, &list).is_some_and(|a| a.name == name) {
                bail!("this account is the active one: switch to another account first");
            }
            // Its tokens on this machine go with it (Claude Code itself is not touched).
            let slot = ctx.paths.account_slot(name);
            let _ = slot.set_oauth(None);
            if let Some((service, acc)) = &slot.keychain {
                crate::platform::keychain_delete(service, acc);
            }
            let _ = std::fs::remove_dir_all(&slot.dir);
            // One that could not be deleted would stay on the disk with nothing to show it.
            if slot.dir.exists() || slot.oauth().ok().flatten().is_some() {
                bail!(
                    "the sign-in of '{name}' could not be deleted: the account stays in the list"
                );
            }
            list.remove(name);
            list.save(&ctx.paths.accounts_file())?;
            log(&ctx.paths, "accounts.remove", json!({"name": name}));
            let _ = ctx.tx.lock().unwrap().send(Cmd::Restate);
            Ok(json!({"ok": true}))
        }
        // The Claude Code mod, from a session: `hello`, `state`, `title`, `resume` (its answer to
        // a resume request) or `limit` (a usage limit stopped the session's turn).
        "mod.report" => {
            if p.get("kind").and_then(Value::as_str) == Some("limit") {
                let session = p
                    .get("session")
                    .and_then(Value::as_str)
                    .context("no session")?
                    .chars()
                    .take(100)
                    .collect();
                let claim = p
                    .get("claim")
                    .and_then(Value::as_str)
                    .map(|c| c.chars().filter(|c| !c.is_control()).take(40).collect());
                let resets_at_ms = p.get("resets_at_ms").and_then(Value::as_i64);
                let at_ms = p
                    .get("at_ms")
                    .and_then(Value::as_i64)
                    .unwrap_or_else(now_ms);
                return ask(
                    ctx,
                    |reply| Cmd::ModLimit {
                        session,
                        claim,
                        resets_at_ms,
                        at_ms,
                        reply,
                    },
                    long,
                );
            }
            let known = ctx.mods.lock().unwrap().report(p, now_ms());
            Ok(json!({"ok": true, "known": known}))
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
            {
                let mut hub = ctx.mods.lock().unwrap();
                if hub.working {
                    bail!("busy");
                }
                hub.working = true;
            }
            let r = match method {
                "mod.install" => crate::claude_mod::install(&ctx.paths),
                "mod.remove" => crate::claude_mod::remove(&ctx.paths),
                _ => Ok(crate::claude_mod::status(&ctx.paths)),
            };
            let mut hub = ctx.mods.lock().unwrap();
            hub.working = false;
            if method != "mod.status" {
                log(
                    &ctx.paths,
                    method,
                    json!({"ok": r.is_ok(), "error": r.as_ref().err().map(|e| format!("{e:#}"))}),
                );
            }
            let st = r?;
            hub.status = Some(st.clone());
            Ok(json!(st))
        }
        m if POPUP_METHODS.contains(&m) => {
            crate::popup::call(m, p, &ctx.paths, |m, p| dispatch(ctx, m, p))
        }
        "web.hello" => {
            let browser = platform::chosen_browser(&ctx.paths).map(|b| b.id);
            let mut hub = ctx.web.lock().unwrap();
            hub.here(&ctx.paths, browser, now_ms());
            hub.seen_ms = now_ms();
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
            Ok(json!({"ok": true, "folder_version": folder}))
        }
        // Long poll from the browser: the next command, or null after `timeout_ms`.
        "web.next" => {
            let timeout = p
                .get("timeout_ms")
                .and_then(Value::as_u64)
                .unwrap_or(20_000)
                .min(60_000);
            let until = std::time::Instant::now() + Duration::from_millis(timeout);
            loop {
                {
                    let mut hub = ctx.web.lock().unwrap();
                    hub.seen_ms = now_ms();
                    // The extension polls but never said hello to this service (it restarted while
                    // the browser kept its connection): reloading it makes it introduce itself,
                    // report claude.ai's account and run its latest installed code.
                    let now = now_ms();
                    if hub.first_poll_ms == 0 {
                        hub.first_poll_ms = now;
                    }
                    if hub.version.is_none()
                        && !hub.reload_asked
                        && now - hub.first_poll_ms > 10_000
                    {
                        hub.reload_asked = true;
                        return Ok(json!({"type": "reload"}));
                    }
                    if let Some(c) = hub.queue.pop_front() {
                        return Ok(c);
                    }
                }
                if std::time::Instant::now() >= until {
                    return Ok(Value::Null);
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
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
            let mut hub = ctx.web.lock().unwrap();
            hub.seen_ms = now_ms();
            hub.captured_ms = now_ms();
            if !signed_in {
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
                        .is_some_and(|s| crate::web::same_session(&s.cookies, &cookies))
                    {
                        crate::web::forget(&ctx.paths, name);
                    }
                    if hub.account.is_some() || hub.account_checked {
                        hub.notes
                            .push_back(("web.session_expired".into(), json!({"account": name})));
                    }
                }
                hub.account = None;
                hub.account_checked = false;
                hub.unknown_email = None;
                return Ok(json!({"account": null, "expired": dead}));
            }
            match crate::web::account_for(&ctx.paths, &list, email, &cookies) {
                Some(name) => {
                    let email = list
                        .by_name(&name)
                        .map(|a| a.email.clone())
                        .unwrap_or_default();
                    crate::web::save(
                        &ctx.paths,
                        &name,
                        &crate::web::WebSession {
                            email,
                            cookies,
                            saved_at: now_ms(),
                        },
                    )?;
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
                    hub.account = Some(name.clone());
                    hub.account_checked = email_given;
                    hub.unknown_email = None;
                    Ok(json!({"account": name, "checked": email_given}))
                }
                None => {
                    hub.account = None;
                    hub.unknown_email = email.map(str::to_string);
                    Ok(json!({"account": null}))
                }
            }
        }
        "web.result" => {
            let ok = p.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let mut hub = ctx.web.lock().unwrap();
            hub.last_error = if ok {
                None
            } else {
                p.get("error").and_then(Value::as_str).map(str::to_string)
            };
            let note = json!({"account": p.get("to"), "error": hub.last_error});
            let kind = if ok {
                "web.switched"
            } else {
                "web.switch_failed"
            };
            hub.notes.push_back((kind.into(), note));
            Ok(json!({"ok": true}))
        }
        "web.switch" => {
            let to = p
                .get("to")
                .and_then(Value::as_str)
                .context("web.switch needs 'to'")?;
            let mut hub = ctx.web.lock().unwrap();
            if hub.connected(now_ms()) {
                hub.push_switch(&ctx.paths, to)?;
            } else if crate::cdp::endpoint().is_some() {
                drop(hub);
                crate::web::cdp_switch(&ctx.web, &ctx.paths, to)?;
            } else {
                bail!("the browser is not connected");
            }
            Ok(json!({"ok": true}))
        }
        "web.login" => {
            let name = p
                .get("account")
                .and_then(Value::as_str)
                .context("web.login needs 'account'")?;
            let list = AccountList::load(&ctx.paths.accounts_file())?;
            let a = list.by_name(name).context("unknown account")?;
            let mut hub = ctx.web.lock().unwrap();
            if hub.connected(now_ms()) {
                hub.push_login(&a.email);
            } else if crate::cdp::endpoint().is_some() {
                drop(hub);
                crate::web::cdp_login(&ctx.web, &ctx.paths);
            } else {
                bail!("the browser is not connected");
            }
            Ok(json!({"ok": true}))
        }
        // Move Claude in Chrome to an account, on the user's request: unattended when a way is
        // there, else guided (the user signs it out and in; see web::CicFlow).
        "web.cic_begin" => {
            let to = p
                .get("to")
                .and_then(Value::as_str)
                .context("web.cic_begin needs 'to'")?;
            let now = now_ms();
            let ways = crate::web::ways_now(&ctx.web, &ctx.paths, now);
            if ways.is_empty() && !ctx.web.lock().unwrap().connected(now) {
                bail!("the browser extension is not connected");
            }
            let list = AccountList::load(&ctx.paths.accounts_file())?;
            let active = crate::vault::active_account(&ctx.paths, &list).map(|a| a.name.clone());
            let mode = crate::web::start_cic(&ctx.web, &ctx.paths, to, false, now, &ways, true)?;
            ctx.web.lock().unwrap().cic_by_hand = active.as_deref() != Some(to);
            Ok(json!({"mode": mode}))
        }
        // Save the browser's current claude.ai session for its account (through Chrome's DevTools).
        "cdp.capture" => {
            crate::web::cdp_connect(&ctx.web)?;
            let handle = ctx.web.lock().unwrap().cdp.clone();
            let mut guard = handle.lock().unwrap();
            let cdp = guard.as_mut().context("not connected to Chrome")?;
            let name = crate::web::cdp_capture(cdp, &ctx.paths, now_ms())?;
            Ok(json!({"account": name}))
        }
        // Turn Chrome's accessibility on for unattended Claude in Chrome moves (Linux; macOS:
        // shows the system's prompt). The service also does it by itself (Daemon::a11y_tick).
        "a11y.prepare" => {
            let n = crate::a11y::prepare()?;
            ctx.web.lock().unwrap().a11y_state = crate::a11y::state();
            Ok(json!({"launchers": n}))
        }
        // Connect to Chrome's DevTools now (Chrome asks to allow it), so later moves need nothing.
        "cdp.connect" => {
            let web = ctx.web.clone();
            std::thread::spawn(move || {
                let _ = crate::web::cdp_connect(&web);
            });
            Ok(json!({"ok": true}))
        }
        "web.cic_done" => {
            let ok = p.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let error = p.get("error").and_then(Value::as_str).map(str::to_string);
            let mut hub = ctx.web.lock().unwrap();
            // A move Claude Bascule drives ends with its own result: the Connector only sees the
            // sign-in page leave, which a claude.ai sign-in page in between also does.
            let same = hub.cic_flow.as_ref().is_some_and(|f| {
                crate::web::moving(f)
                    && f.mode != "auto"
                    && p.get("id")
                        .and_then(Value::as_i64)
                        .is_none_or(|id| id == f.id)
            });
            if same {
                hub.end_cic(&ctx.paths, ok, error, None);
            }
            Ok(json!({"ok": true}))
        }
        "web.cic_cancel" => {
            let mut hub = ctx.web.lock().unwrap();
            if hub.cic_flow.as_ref().is_some_and(|f| f.stage == "waiting") {
                hub.queue.push_back(json!({"type": "cic_stop"}));
                hub.end_cic(&ctx.paths, false, Some("cancelled".into()), None);
            }
            Ok(json!({"ok": true}))
        }
        // The user says which account Claude in Chrome is on (it cannot be read).
        "web.cic_set" => {
            let name = p
                .get("account")
                .and_then(Value::as_str)
                .context("web.cic_set needs 'account'")?;
            let mut hub = ctx.web.lock().unwrap();
            hub.cic_account = Some(name.to_string());
            crate::web::save_cic(&ctx.paths, name);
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
            ask(
                ctx,
                |reply| Cmd::Update { version, reply },
                Duration::from_secs(60),
            )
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
            Ok(json!({"ok": true}))
        }
        "login.cancel" => {
            if let Some(l) = ctx.child.lock().unwrap().as_mut() {
                let _ = l.child.kill();
            }
            login_now(ctx, |s| s.status = "cancelled".into());
            Ok(json!({"ok": true}))
        }
        _ => bail!("unknown method '{method}'"),
    }
}

fn login_start(ctx: &Arc<Ctx>, name: &str) -> Result<Value> {
    if ctx.child.lock().unwrap().is_some() {
        bail!("a sign-in is already running");
    }
    let list = AccountList::load(&ctx.paths.accounts_file())?;
    let account = list
        .by_name(name)
        .with_context(|| format!("unknown account '{name}'"))?
        .clone();
    let l = Login::start(&ctx.paths, &account)?;
    let before = l.before.clone();
    login_now(ctx, |s| {
        *s = LoginState {
            account: Some(name.into()),
            status: "running".into(),
            ..Default::default()
        }
    });
    *ctx.child.lock().unwrap() = Some(l);
    let ctx2 = ctx.clone();
    std::thread::spawn(move || {
        let finished = loop {
            std::thread::sleep(Duration::from_millis(200));
            let mut g = ctx2.child.lock().unwrap();
            let Some(l) = g.as_mut() else { break None };
            while let Ok(line) = l.lines.try_recv() {
                login_now(&ctx2, |s| {
                    if s.url.is_none() {
                        s.url = Login::url_in(&line);
                    }
                    s.lines.push(line);
                });
            }
            if let Ok(Some(status)) = l.child.try_wait() {
                break Some(status.success());
            }
        };
        *ctx2.child.lock().unwrap() = None;
        let mut result = match finished {
            Some(true) => login::verify(&ctx2.paths, &account, &before).map(|_| "done".to_string()),
            _ => Err(anyhow::anyhow!("the sign-in did not finish")),
        };
        // Signing the active account in again: its new tokens go to the main slot.
        let active = crate::vault::active_account(&ctx2.paths, &list);
        if result.is_ok() && active.is_some_and(|a| a.name == account.name) {
            result = ask(
                &ctx2,
                |reply| Cmd::AdoptLogin {
                    account: account.name.clone(),
                    reply,
                },
                Duration::from_secs(60),
            )
            .map(|_| "done".to_string());
        }
        // Read the account at once: its card shows the new sign-in instead of waiting for the
        // next regular read of resting accounts.
        if result.is_ok() {
            let (tx, _rx) = channel();
            let _ = ctx2.tx.lock().unwrap().send(Cmd::Reread { reply: tx });
        }
        login_now(&ctx2, |s| match result {
            _ if s.status == "cancelled" => {}
            Ok(st) => {
                s.status = st;
                log(&ctx2.paths, "login", json!({"account": account.name}));
            }
            Err(e) => {
                s.status = "error".into();
                s.message = Some(format!("{e:#}"));
            }
        });
    });
    Ok(json!({"ok": true}))
}

/// A one-shot client, for the CLI and the mini-app.
pub fn call(paths: &Paths, method: &str, params: Value) -> Result<Value> {
    let ep = platform::connect(&socket_path(paths), &json_path(paths))
        .context("the Claude Bascule service is not running")?;
    let mut s = ep.stream;
    s.set_read_timeout(Some(Duration::from_secs(150)))?;
    writeln!(
        s,
        "{}",
        platform::keyed(
            json!({"id": 1, "method": method, "params": params}),
            &ep.key
        )
    )?;
    answer(s)
}

/// The answer to a one-shot request.
fn answer(s: impl std::io::Read) -> Result<Value> {
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line)?;
    if line.trim().is_empty() {
        // It restarted meanwhile (an update, most often).
        bail!("the Claude Bascule service is not running (it stopped before it answered)");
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

/// A one-shot request on a given Unix socket (a Flatpak browser's).
#[cfg(unix)]
pub fn call_socket(path: &std::path::Path, method: &str, params: Value) -> Result<Value> {
    let mut s = std::os::unix::net::UnixStream::connect(path)
        .context("the Claude Bascule service is not running")?;
    s.set_read_timeout(Some(Duration::from_secs(150)))?;
    writeln!(
        s,
        "{}",
        json!({"id": 1, "method": method, "params": params})
    )?;
    answer(s)
}

/// Whether the service answers on its local endpoint.
pub fn is_running(paths: &Paths) -> bool {
    platform::connect(&socket_path(paths), &json_path(paths)).is_ok()
}
