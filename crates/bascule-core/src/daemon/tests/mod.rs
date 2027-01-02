//! The service's tests, by subject; here, the two throwaway accounts and the helpers they share.

mod accounts;
mod alive;
mod browser;
mod custody;
mod cuts;
mod imports;
mod limits;
mod mods;
mod pages;
mod plans;
mod reach;
mod reads;
mod renewal;
mod resets;
mod resume;
mod rules;
mod steps;
mod updates;
mod window;

use super::*;
use crate::usage::{Usage, Window};
use std::path::PathBuf;

/// A scratch folder removed at the end of the test.
struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A sign-in of these tests; each one ends at a time of its own.
fn oauth(rt: &str) -> Value {
    let own: i64 = rt.bytes().map(i64::from).sum();
    json!({"accessToken": format!("A-{rt}"), "refreshToken": rt, "expiresAt": 4102444800000_i64,
        "refreshTokenExpiresAt": 4102444800000_i64 + own * 1000})
}

fn usage(ws: &[(&str, f64)]) -> Usage {
    Usage {
        fetched_at: now_ms(),
        windows: ws
            .iter()
            .map(|(n, p)| Window {
                name: n.to_string(),
                percent: *p,
                resets_at: None,
                active: false,
                severity: None,
            })
            .collect(),
        resets: None,
    }
}

/// Two accounts in throwaway folders: perso is active, pro rests in the vault with room.
/// Nothing reaches the network, the browser, the desktop or the mini-app.
fn daemon(tag: &str, auto_send: bool) -> (Daemon, Tmp) {
    let root = std::env::temp_dir().join(format!("bascule-daemon-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let tmp = Tmp(root.clone());
    let mut p = Paths::from_env();
    p.home = root.join("home");
    p.state = root.join("state");
    p.vault = root.join("state/accounts");
    p.config_dir = root.join("config");
    p.files_only = true;
    p.claude_config = Some(root.join("main"));
    p.main = crate::store::Slot::config_dir(root.join("main")).files_only();
    std::fs::create_dir_all(&p.state).unwrap();
    // The mini-app counts as open: nothing starts it.
    std::fs::write(p.state.join("app.pid"), std::process::id().to_string()).unwrap();
    let mut list = AccountList::default();
    list.add("perso@example.com").unwrap();
    list.add("pro@example.com").unwrap();
    list.save(&p.accounts_file()).unwrap();
    p.main.set_oauth(Some(&oauth("RT-perso"))).unwrap();
    p.main
        .set_account(Some(&json!({"emailAddress": "perso@example.com"})))
        .unwrap();
    let pro = p.account_slot("pro");
    pro.set_oauth(Some(&oauth("RT-pro"))).unwrap();
    pro.set_account(Some(&json!({"emailAddress": "pro@example.com"})))
        .unwrap();
    let settings = Settings {
        notify: true,
        web_follow: false,
        cic_follow: false,
        read_resets: false,
        auto_send,
        collect_seconds: 0,
        spontaneous_restart_seconds: 0,
        language: "en".into(),
        ..Default::default()
    };
    (start(p, list, settings), tmp)
}

/// The service starts on these folders, with the quotas both accounts had: perso at its five-hour
/// wall, pro with room.
fn start(p: Paths, list: AccountList, settings: Settings) -> Daemon {
    let (_tx, rx) = std::sync::mpsc::channel();
    let mut d = Daemon::new(
        p,
        list,
        settings,
        false,
        Arc::new(Mutex::new(json!({}))),
        rx,
    );
    d.reader.source = nobody_answers();
    d.hands = quiet_hands();
    d.quiet_start_ms = 0;
    d.reader.apart = Duration::ZERO;
    d.handle(Cmd::Restate);
    for n in ["perso", "pro"] {
        d.read_at.insert(n.into(), Instant::now());
        d.backoff
            .insert(n.into(), Instant::now() + Duration::from_secs(3600));
    }
    d.accounts.get_mut("pro").unwrap().usage =
        Some(usage(&[("five_hour", 10.0), ("seven_day", 20.0)]));
    d.accounts.get_mut("perso").unwrap().usage =
        Some(usage(&[("five_hour", 100.0), ("seven_day", 40.0)]));
    d
}

/// The service stops (a crash, an update) and another one starts in its place.
fn restarted(mut d: Daemon) -> Daemon {
    d.remember();
    let (paths, list, settings) = (d.paths.clone(), d.list.clone(), d.settings.clone());
    drop(d);
    let mut d = start(paths, list, settings);
    d.recall();
    d
}

/// No account has room but the active one's own, once its window resets.
fn all_out(d: &mut Daemon) {
    d.accounts.get_mut("pro").unwrap().usage =
        Some(usage(&[("five_hour", 100.0), ("seven_day", 20.0)]));
}

/// A report of a mod up to 0.18.1.
fn report(d: &Daemon, r: Value) -> bool {
    d.mods.lock().unwrap().report(&r, now_ms())
}

/// Where a session stands, as this version's mod says it with every report; `more` changes it.
fn stands(d: &Daemon, id: &str, more: Value) {
    let now = now_ms();
    let mut r = json!({"kind": "state", "protocol": 2, "session": id, "conversation": format!("c-{id}"),
        "title": "Fix the login", "titled": true, "cwd": "/w", "interactive": true, "status": "idle",
        "waiting_for": null, "busy_at_ms": now - 60_000, "turn_at_ms": now - 60_000, "started_ms": now - 600_000,
        "turn_end": "error", "claude_version": "2.1.352", "mod_version": env!("CARGO_PKG_VERSION"),
        "stop": null, "request": null});
    for (k, v) in more.as_object().unwrap() {
        r[k] = v.clone();
    }
    // A stop ends the turn it is told of.
    if let (Some(at), None) = (r["stop"]["at_ms"].as_i64(), more.get("turn_at_ms")) {
        r["turn_at_ms"] = json!(at - 100);
    }
    assert!(report(d, r));
}

/// The stop of a weekly limit, as the mod keeps saying it.
fn week(at: i64) -> Value {
    json!({"at_ms": at, "how": "stop_failure", "claim": "seven_day", "resets_at_ms": at + 3 * 86_400_000,
        "message": "You've hit your weekly limit", "menu": true})
}

/// One turn of the service's loop, for the sessions.
fn turn(d: &mut Daemon) {
    d.mod_tick();
    d.process_resume();
}

/// The next command of a session's link.
fn next(d: &Daemon, id: &str) -> Option<Value> {
    let mut hub = d.mods.lock().unwrap();
    // That Claude Code went elsewhere, each session is told at each switch.
    std::iter::from_fn(|| hub.next(id, now_ms())).find(|c| c["type"] != "account")
}

/// The next resume request its mod gets.
fn asked(d: &Daemon, id: &str) -> Value {
    let c = std::iter::from_fn(|| next(d, id)).find(|c| c["type"] == "resume");
    c.expect("no resume request")
}

/// Quota reads that reach nothing: the token is the slot's, Claude Code renews none, and Anthropic
/// does not answer.
fn nobody_answers() -> crate::daemon::reads::Source {
    crate::daemon::reads::Source {
        token: Arc::new(|slot, _, _| {
            Ok(slot
                .oauth()?
                .as_ref()
                .and_then(crate::store::access_token)
                .map(str::to_string))
        }),
        renew: Arc::new(|_, _| Ok(())),
        fetch: Arc::new(|_, _| anyhow::bail!("usage: request failed: no network in the tests")),
        plan: Arc::new(|_| anyhow::bail!("profile: request failed: no network in the tests")),
    }
}

/// Holds a thread of the service until the test opens it (half a minute at most): on a slow computer, no pause is long
/// enough to say that something comes after something else.
#[derive(Clone, Default)]
struct Gate(Arc<std::sync::atomic::AtomicBool>);

impl Gate {
    fn pass(&self) {
        let until = Instant::now() + Duration::from_secs(30);
        while !self.0.load(Ordering::SeqCst) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn open(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// A wait of so many milliseconds, in seconds, as it was set, in whole fives: on a slow computer, some seconds of it may
/// have gone by.
fn as_set(left_ms: i64) -> i64 {
    (left_ms + 4_999).div_euclid(5_000) * 5
}

/// The service's reads are over, and taken.
fn read_all(d: &mut Daemon) {
    for _ in 0..5_000 {
        d.take_reads();
        if d.reader.is_quiet() {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("a read never ended");
}

/// A third account that rests with some room, less than pro.
fn with_a_third(d: &mut Daemon) {
    d.list.add("third@example.com").unwrap();
    d.list.save(&d.paths.accounts_file()).unwrap();
    let third = d.paths.account_slot("third");
    third.set_oauth(Some(&oauth("RT-third"))).unwrap();
    let object = json!({"emailAddress": "third@example.com"});
    third.set_account(Some(&object)).unwrap();
    d.handle(Cmd::Restate);
    d.read_at.insert("third".into(), Instant::now());
    d.backoff
        .insert("third".into(), Instant::now() + Duration::from_secs(3600));
    d.accounts.get_mut("third").unwrap().usage =
        Some(usage(&[("five_hour", 50.0), ("seven_day", 50.0)]));
}

/// In a world where nothing is waited for: a lock is held or it is not.
fn at_once<T>(f: impl FnOnce() -> T) -> T {
    let r = crate::store::sim::run(|_| Ok(()), f);
    r.ok().unwrap()
}

/// The switch that waits has waited for so long.
fn waits_for(d: &mut Daemon, secs: u64) {
    let h = d.held_switch.as_mut().unwrap();
    (h.since, h.looked) = (Instant::now() - Duration::from_secs(secs), None);
}

/// The same, and it is tried again.
fn waited(d: &mut Daemon, secs: u64) {
    waits_for(d, secs);
    at_once(|| d.held_switch_tick());
}

/// The questions on the screen, once those that no longer stand had the time to leave it.
fn on_screen(d: &mut Daemon) -> usize {
    d.questions_tick();
    for p in d.questions.lock().unwrap().iter_mut() {
        p.since = p.since.map(|t| t - crate::daemon::questions::SURE);
    }
    d.questions_tick();
    let n = d.questions.lock().unwrap().len();
    n
}

/// Claude Code renews the token there, for as long as this folder is.
fn renews(d: &Daemon, name: &str) -> PathBuf {
    let lock = d.paths.account_slot(name).dir.join(".oauth_refresh.lock");
    std::fs::create_dir(&lock).unwrap();
    lock
}

/// Hands that touch nothing: somebody is at the computer, the browser opens, Anthropic takes every
/// sign-in.
fn quiet_hands() -> Hands {
    Hands {
        here: Arc::new(|| true),
        open: Arc::new(|_| Ok(())),
        restart: Arc::new(|_, _| Ok(())),
        prove: Arc::new(|_, _| crate::login::Proof::Works(Box::default())),
        claim: Arc::new(|_, _, c| unreachable!("a reset is asked for: {c:?}")),
        // Without one, no sign-in starts at all (`login::Program`).
        program: Default::default(),
        run: Arc::new(|work| work()),
        // No window opens and nothing looks at the desktop.
        moves: crate::web::moves::Hands {
            open: Arc::new(|_| anyhow::bail!("a test")),
            look: Arc::new(Default::default),
        },
    }
}

/// What `claude auth login` leaves in the account's sign-in folder.
fn signs_in(d: &Daemon, name: &str, rt: &str) {
    let slot = d.paths.signin_slot(name);
    crate::store::private_dir(&slot.dir).unwrap();
    slot.set_oauth(Some(&oauth(rt))).unwrap();
    slot.set_account(Some(
        &json!({"emailAddress": format!("{name}@example.com")}),
    ))
    .unwrap();
}

fn refresh_token(slot: &crate::store::Slot) -> String {
    slot.oauth()
        .unwrap()
        .and_then(|o| o["refreshToken"].as_str().map(str::to_string))
        .unwrap_or_default()
}

fn hello(d: &Daemon, id: &str, interactive: bool) {
    let now = now_ms();
    let mut hub = d.mods.lock().unwrap();
    hub.report(
        &json!({"kind": "hello", "session": id, "title": "Fix the login", "cwd": "/w",
            "interactive": interactive, "status": "idle", "busy_at_ms": now - 60_000}),
        now,
    );
}

/// A five-hour limit, as a mod up to 0.18.1 tells it: to the hub, then to the loop.
fn limit(d: &mut Daemon, id: &str, at: i64) -> Value {
    let (claim, resets_at_ms) = ("five_hour", at + 3_600_000);
    report(
        d,
        json!({"kind": "limit", "session": id, "claim": claim, "resets_at_ms": resets_at_ms, "at_ms": at}),
    );
    let (tx, rx) = std::sync::mpsc::channel();
    d.handle(Cmd::ModLimit {
        session: id.into(),
        agent: false,
        by: LastTurn::limit(Some(claim.into()), Some(resets_at_ms), at),
        reply: tx,
    });
    rx.recv().unwrap().unwrap()
}

/// The entry of the conversation a session shows.
fn listed<'a>(d: &'a mut Daemon, id: &str) -> &'a mut Entry {
    let is = |e: &&mut Entry| e.session == id || e.conversation == id;
    let e = d.resume.values_mut().find(is);
    e.unwrap_or_else(|| panic!("{id} is not on the list"))
}

fn state(d: &mut Daemon, id: &str) -> EntryState {
    listed(d, id).state.clone()
}

/// The numbers a read of the account brings from now on.
fn numbers(d: &mut Daemon, name: &str, windows: &[(&str, f64)]) {
    let mut u = usage(windows);
    u.fetched_at = now_ms() + 3_600_000;
    d.accounts.get_mut(name).unwrap().usage = Some(u);
}

/// Rows of a conversation's transcript, as Claude Code writes them.
fn writes(d: &Daemon, conversation: &str, rows: &[Value]) {
    use std::io::Write;
    let folder = d.paths.main.dir.join("projects/-w");
    // It started an agent, as most do: what that one's own transcript says is not the conversation's end.
    let agents = folder.join(conversation).join("subagents");
    std::fs::create_dir_all(&agents).unwrap();
    let agent = json!({"type": "assistant", "isSidechain": true, "timestamp": "2026-12-22T12:40:00.000Z",
        "message": {"model": "claude-opus-5-5", "content": [{"type": "text", "text": "Done."}]}});
    std::fs::write(agents.join("agent-a1.jsonl"), format!("{agent}\n")).unwrap();
    let file = folder.join(format!("{conversation}.jsonl"));
    let mut f = std::fs::OpenOptions::new();
    let mut f = f.create(true).append(true).open(file).unwrap();
    for r in rows {
        writeln!(f, "{r}").unwrap();
    }
}

fn row(kind: &str, at_ms: i64, more: Value) -> Value {
    let at = chrono::DateTime::from_timestamp_millis(at_ms).unwrap();
    let mut r = json!({"type": kind, "uuid": format!("row-{at_ms}"), "timestamp": at.to_rfc3339()});
    for (k, v) in more.as_object().unwrap() {
        r[k] = v.clone();
    }
    r
}

/// The answer of a weekly limit (`week`).
fn refusal(at_ms: i64) -> Value {
    let info = json!({"rateLimitType": "seven_day", "resetsAt": at_ms / 1000 + 3 * 86_400});
    let text = json!([{"type": "text", "text": "You've hit your weekly limit"}]);
    row(
        "assistant",
        at_ms,
        json!({"error": "rate_limit", "isApiErrorMessage": true, "apiErrorParams": {"rate_limit_info": info},
            "message": {"model": "<synthetic>", "content": text}}),
    )
}

/// A prompt, by what gave it: `human`, `plugin` (Claude Bascule), `auto-continuation`.
fn prompt(by: &str, at_ms: i64) -> Value {
    let origin = json!({"kind": by});
    row(
        "user",
        at_ms,
        json!({"origin": origin, "message": {"role": "user", "content": "Go on."}}),
    )
}

/// The person cancels Claude Code's own continue at the reset.
fn cancels(at_ms: i64) -> Value {
    let cancel = "Automatic continue cancelled · /rate-limit-options to wait again";
    row(
        "system",
        at_ms,
        json!({"subtype": "informational", "content": cancel}),
    )
}

fn answer(at_ms: i64) -> Value {
    let text = json!([{"type": "text", "text": "Done."}]);
    row(
        "assistant",
        at_ms,
        json!({"message": {"model": "claude-opus-5-5", "content": text}}),
    )
}

fn api_error(at_ms: i64, name: &str) -> Value {
    let text = json!([{"type": "text", "text": "API Error"}]);
    row(
        "assistant",
        at_ms,
        json!({"error": name, "isApiErrorMessage": true, "message": {"model": "<synthetic>", "content": text}}),
    )
}

/// The time, a moment later than anything before.
fn later() -> i64 {
    std::thread::sleep(Duration::from_millis(3));
    now_ms()
}

/// What the person was told, since last asked.
fn told(d: &Daemon) -> Vec<String> {
    let all = std::mem::take(&mut *d.told.borrow_mut());
    let line = |n: crate::platform::Notice| format!("{}: {}", n.title, n.body);
    all.into_iter().map(line).collect()
}

/// What Claude Code (2.1.352) leaves once a sign-in's 30 days are over.
fn ended() -> Value {
    json!({"expiresAt": 0, "loginEnded": "time_limit", "refreshTokenExpiresAt": 1_700_000_000_000_i64,
        "subscriptionType": "max", "rateLimitTier": "default_claude_max_20x", "scopes": ["user:inference"],
        "accountUuid": "u", "organizationUuid": "o"})
}

fn published(d: &Daemon, name: &str) -> Value {
    d.publish();
    let v = d.shared.lock().unwrap().clone();
    v["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == name)
        .unwrap()
        .clone()
}

fn events_of<'a>(d: &'a Daemon, kind: &str) -> Vec<&'a Value> {
    d.events.iter().filter(|e| e["kind"] == kind).collect()
}

fn entry(session: &str, state: EntryState, updated_ms: i64) -> Entry {
    Entry {
        session: session.into(),
        title: format!("title of {session}"),
        state,
        updated_ms,
        ..Default::default()
    }
}
