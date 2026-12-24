//! The endpoint against clients that leave, never end, or are not the service's; and requests given
//! up. The tests play the service's loop: its commands come to `rx`.

use super::*;
use crate::claude_mod::ModHub;
use crate::web::WebHub;
use std::sync::mpsc::Receiver;

/// A scratch folder removed at the end of the test.
struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn folders(tag: &str) -> (Paths, Tmp) {
    // Short: a Unix socket's path has about 100 bytes at most.
    let root = std::env::temp_dir().join(format!("bctl-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut p = Paths::from_env();
    p.home = root.join("home");
    p.state = root.join("state");
    p.vault = root.join("state/accounts");
    p.config_dir = root.join("config");
    p.files_only = true;
    p.main = crate::store::Slot::config_dir(root.join("main")).files_only();
    std::fs::create_dir_all(&p.state).unwrap();
    (p, Tmp(root))
}

struct Service {
    paths: Paths,
    web: Arc<Mutex<WebHub>>,
    mods: Arc<Mutex<ModHub>>,
    rx: Receiver<Cmd>,
    _tmp: Tmp,
}

fn service(tag: &str) -> Service {
    let (paths, _tmp) = folders(tag);
    let (tx, rx) = channel();
    let web = Arc::new(Mutex::new(WebHub::default()));
    let mods = Arc::new(Mutex::new(ModHub::default()));
    serve(
        paths.clone(),
        Arc::new(Mutex::new(json!({}))),
        tx,
        Default::default(),
        web.clone(),
        mods.clone(),
        Default::default(),
    )
    .unwrap();
    Service {
        paths,
        web,
        mods,
        rx,
        _tmp,
    }
}

fn ctx(paths: &Paths, tx: Sender<Cmd>, key: Option<&str>) -> Arc<Ctx> {
    Arc::new(Ctx {
        paths: paths.clone(),
        shared: Arc::new(Mutex::new(json!({}))),
        tx: Mutex::new(tx),
        login: Default::default(),
        child: Default::default(),
        touched: Mutex::new(Instant::now()),
        patience: LOGIN_PATIENCE,
        program: Default::default(),
        key: key.map(str::to_string),
        updates: Default::default(),
        web: Default::default(),
        mods: Default::default(),
    })
}

/// Both ends of a local connection.
fn pair() -> (std::net::TcpStream, Stream) {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let c = std::net::TcpStream::connect(l.local_addr().unwrap()).unwrap();
    (c, Stream::Tcp(l.accept().unwrap().0))
}

fn line(c: &std::net::TcpStream) -> String {
    let mut text = String::new();
    // Refused by macOS when the other end has closed it.
    let _ = c.set_read_timeout(Some(Duration::from_secs(20)));
    let _ = BufReader::new(c).read_line(&mut text);
    text
}

/// A client that leaves as soon as it has asked was heard, on every system.
#[test]
fn what_was_sent_before_a_close_is_read() {
    let (mut c, s) = pair();
    writeln!(c, "hi").unwrap();
    drop(c);
    std::thread::sleep(Duration::from_millis(200));
    let mut r = BufReader::new(s);
    let mut next = || read_line(&mut r, 100, Duration::from_secs(5)).unwrap();
    assert_eq!(next().as_deref(), Some("hi"));
    assert_eq!(next(), None);
}

/// The loop is busy when a person asks for a switch: they are told that nothing was done, and
/// nothing is, whenever the loop comes back.
#[test]
fn a_request_its_client_gave_up_on_is_not_carried_out() {
    let (p, _t) = folders("late");
    let (tx, rx) = channel();
    let ctx = ctx(&p, tx, None);
    let switch = |reply| Cmd::Switch {
        to: "pro".into(),
        follow: None,
        reply,
    };
    let e = request(&ctx, switch, Duration::from_millis(100)).unwrap_err();
    assert!(e.to_string().contains("nothing was done"), "{e}");
    let Ok(Cmd::Asked(cmd, wish)) = rx.try_recv() else {
        panic!("no command");
    };
    assert!(matches!(*cmd, Cmd::Switch { .. }));
    assert!(!wish.take(), "the loop still takes it");
    // Taken in time: its answer is waited for past the limit, and it cannot be given up any more.
    let loop_ = std::thread::spawn(move || {
        let Ok(Cmd::Asked(cmd, wish)) = rx.recv() else {
            panic!("no command");
        };
        assert!(wish.take());
        std::thread::sleep(Duration::from_millis(400));
        assert!(!wish.give_up());
        let Cmd::Switch { reply, .. } = *cmd else {
            panic!("another command");
        };
        reply.send(Ok(json!({"to": "pro"}))).unwrap();
        // The next one fails inside: who asked is told at once.
        let Ok(Cmd::Asked(cmd, wish)) = rx.recv() else {
            panic!("no command");
        };
        assert!(wish.take());
        drop(cmd);
    });
    let r = request(&ctx, switch, Duration::from_millis(100)).unwrap();
    assert_eq!(r["to"], "pro");
    let start = Instant::now();
    let e = request(&ctx, switch, Duration::from_secs(30)).unwrap_err();
    assert_eq!(e.to_string(), FAILED);
    assert!(start.elapsed() < Duration::from_secs(10));
    loop_.join().unwrap();
}

/// What must be done whoever waits for it (a limit, a new sign-in) stays with the loop.
#[test]
fn a_limit_is_the_loops_whoever_waits() {
    let (p, _t) = folders("limit");
    let (tx, rx) = channel();
    let ctx = ctx(&p, tx, None);
    let adopt = |reply| Cmd::AdoptLogin {
        account: "pro".into(),
        reply,
    };
    assert!(ask(&ctx, adopt, Duration::from_millis(50)).is_err());
    assert!(matches!(rx.try_recv(), Ok(Cmd::AdoptLogin { .. })));
}

/// Windows: a service that was killed leaves `control.json`, and its port may belong to another
/// program by the next start (the same code reads the file elsewhere, when there is no socket).
#[test]
fn a_port_another_program_took_is_not_the_service() {
    let (p, _t) = folders("port");
    let other = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = other.local_addr().unwrap().port();
    let file = json!({"port": port, "key": "old", "pid": 0});
    crate::store::atomic_write(&json_path(&p), &file).unwrap();
    // It accepts and says nothing.
    let start = Instant::now();
    assert!(ping(&p, Duration::from_millis(500)).is_none());
    assert!(start.elapsed() < Duration::from_secs(5));
    // Or says something of its own, and closes.
    let talks = std::thread::spawn(move || {
        for answer in [
            "HTTP/1.1 400 Bad Request\r\n\r\n",
            "{\"id\":1,\"ok\":false,\"error\":\"bad key\"}\n",
            "{\"id\":1,\"ok\":false,\"error\":\"unknown method 'ping'\"}\n",
        ] {
            // The first connection here is the one that had no answer.
            let (mut s, _) = other.accept().unwrap();
            let _ = s.write_all(answer.as_bytes());
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    let mut seen = vec![];
    for _ in 0..2 {
        seen.push(ping(&p, Duration::from_secs(5)).is_some());
    }
    talks.join().unwrap();
    // A service from before `ping` does not know the word: it is one all the same.
    assert_eq!(seen, [false, true]);
}

#[test]
fn a_service_answers_and_only_with_its_key() {
    let s = service("ping");
    let p = ping(&s.paths, Duration::from_secs(5)).unwrap();
    assert_eq!(p["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(p["pid"], std::process::id());
    assert!(answers(&s.paths));
    let state = call(&s.paths, "state", json!({})).unwrap();
    // Only a step that lasts is worth a word.
    assert!(state["busy_ms"].is_null() && state["step"].is_null());
    assert!(p["busy_ms"].is_u64() && p["step"].is_string());
    // Windows' endpoint: no key and a wrong one reach nothing.
    let (tx, rx) = channel();
    let ctx = ctx(&s.paths, tx, Some("k"));
    let (mut c, theirs) = pair();
    let served = std::thread::spawn(move || client(&ctx, theirs, None));
    for (key, ok) in [(None, false), (Some("x"), false), (Some("k"), true)] {
        let mut m = json!({"id": 7, "method": "ping"});
        if let Some(k) = key {
            m["key"] = json!(k);
        }
        writeln!(c, "{m}").unwrap();
        let v: Value = serde_json::from_str(&line(&c)).unwrap();
        assert_eq!((v["ok"] == true, &v["id"]), (ok, &json!(7)), "{key:?}: {v}");
        assert_eq!(v["error"] == "bad key", !ok);
    }
    drop(c);
    served.join().unwrap().unwrap();
    assert!(rx.try_recv().is_err());
}

/// A line that never ends is not kept in memory, and a client that says nothing leaves its place.
#[test]
fn a_client_cannot_hold_the_service() {
    let (mut c, theirs) = pair();
    let feed = std::thread::spawn(move || {
        let part = vec![b'x'; 1 << 16];
        let mut sent = 0;
        while c.write_all(&part).is_ok() && sent < 64 << 20 {
            sent += part.len();
        }
        sent
    });
    let mut r = BufReader::new(theirs);
    let e = read_line(&mut r, 1 << 20, Duration::from_secs(20)).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidData);
    drop(r);
    assert!(feed.join().unwrap() < 32 << 20);

    let (mut c, theirs) = pair();
    let mut r = BufReader::new(theirs);
    c.write_all(b"one\ntwo\nhal").unwrap();
    let next = |r: &mut BufReader<Stream>| read_line(r, 100, Duration::from_millis(300));
    assert_eq!(next(&mut r).unwrap().as_deref(), Some("one"));
    assert_eq!(next(&mut r).unwrap().as_deref(), Some("two"));
    let start = Instant::now();
    assert!(next(&mut r).is_err(), "half a line");
    assert!(start.elapsed() < Duration::from_secs(10));
    drop(c);
    assert_eq!(next(&mut r).unwrap(), None);
}

/// The clients of one endpoint are counted, and those the system refuses for a moment cost
/// themselves only.
#[test]
fn an_endpoint_goes_on_after_errors_and_full_seats() {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let at = l.local_addr().unwrap();
    let (said, heard) = channel();
    let mut errors = 5;
    let accept = move || {
        if errors > 0 {
            errors -= 1;
            return Err(std::io::Error::other("too many open files"));
        }
        Ok(Stream::Tcp(l.accept()?.0))
    };
    let start = Instant::now();
    listen(
        "test",
        2,
        accept,
        |mut s| {
            let mut r = BufReader::new(s.try_clone().unwrap());
            while let Ok(Some(l)) = read_line(&mut r, 100, Duration::from_secs(30)) {
                writeln!(s, "{l}!").unwrap();
            }
        },
        move |e| said.send(e.to_string()).unwrap(),
    )
    .unwrap();
    let ask = |c: &std::net::TcpStream| {
        let mut w = c;
        let _ = writeln!(w, "hi");
        line(c)
    };
    let connect = || std::net::TcpStream::connect(at).unwrap();
    let (a, b) = (connect(), connect());
    assert_eq!((ask(&a), ask(&b)), ("hi!\n".into(), "hi!\n".into()));
    // Five errors: a pause after each, said once.
    assert!(
        start.elapsed() >= Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(heard.try_iter().count(), 1);
    // Two are there: a third one is closed at once, until one leaves.
    assert_eq!(ask(&connect()), "");
    drop(a);
    let until = Instant::now() + Duration::from_secs(20);
    while ask(&connect()) != "hi!\n" {
        assert!(Instant::now() < until, "its place is never free");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(ask(&b), "hi!\n");
}

/// Two windows change two settings at the same moment, again and again: both are kept each time.
#[test]
fn two_changes_of_settings_are_both_kept() {
    let s = service("settings");
    let set = |settings: Value| {
        let p = s.paths.clone();
        std::thread::spawn(move || {
            call(&p, "settings.set", json!({ "settings": settings })).unwrap();
        })
    };
    for i in 0..30u64 {
        let a = set(json!({"collect_seconds": i}));
        let b = set(json!({"confirm_seconds": i + 100}));
        a.join().unwrap();
        b.join().unwrap();
        let now = Settings::load(&s.paths.settings_file()).unwrap();
        assert_eq!((now.collect_seconds, now.confirm_seconds), (i, i + 100));
    }
}

/// A typing mistake in `config.toml`: the window still shows the settings and changes them, the pause
/// first of all. The file can be read again after that, and what was written by hand is kept.
#[test]
fn settings_can_be_changed_when_the_file_cannot_be_read() {
    let s = service("typo");
    let file = s.paths.settings_file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let by_hand = "threshold_percent = 9O\ncollect_seconds = 7\n";
    std::fs::write(&file, by_hand).unwrap();
    let seen = call(&s.paths, "settings.get", json!({})).unwrap();
    assert_eq!(seen["auto_switch"], true);
    // A change that is refused leaves everything as it is.
    let wrong = json!({"settings": {"threshold_percent": 400}});
    assert!(call(&s.paths, "settings.set", wrong).is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), by_hand);
    let pause = json!({"settings": {"auto_switch": false}});
    call(&s.paths, "settings.set", pause).unwrap();
    assert!(!Settings::load(&file).unwrap().auto_switch);
    let aside = file.with_file_name("config.toml.bad");
    assert_eq!(std::fs::read_to_string(aside).unwrap(), by_hand);
}

/// Dotfiles: `config.toml` is a link into a folder of the person's. A change made in the window takes
/// its place, as it always did.
#[cfg(unix)]
#[test]
fn settings_kept_as_a_link_can_be_changed() {
    let s = service("link");
    let file = s.paths.settings_file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let real = file.with_file_name("dotfiles.toml");
    std::fs::write(&real, "auto_switch = true\n").unwrap();
    std::os::unix::fs::symlink(&real, &file).unwrap();
    let pause = json!({"settings": {"auto_switch": false}});
    call(&s.paths, "settings.set", pause).unwrap();
    assert!(!Settings::load(&file).unwrap().auto_switch);
    assert_eq!(
        std::fs::read_to_string(&real).unwrap(),
        "auto_switch = true\n"
    );
}

/// What a browser says goes in the journal cut short.
#[test]
fn a_browsers_error_is_cut_short() {
    let s = service("noise");
    let r = json!({"ok": false, "to": "pro", "error": "x".repeat(5000)});
    call(&s.paths, "web.result", r).unwrap();
    call(&s.paths, "web.result", json!({"ok": true, "to": "pro"})).unwrap();
    let hub = s.web.lock().unwrap();
    assert_eq!(hub.notes.len(), 2);
    assert!(hub.notes.iter().all(|(_, d)| d.to_string().len() < 400));
    assert_eq!(hub.last_error, None);
    drop(hub);
    assert!(s.rx.try_recv().is_err());
}

/// What an update's restart would cut does not start while it installs.
#[test]
fn nothing_starts_during_an_update() {
    let (p, _t) = folders("installing");
    let mut list = AccountList::default();
    list.add("pro@example.com").unwrap();
    list.save(&p.accounts_file()).unwrap();
    let (tx, _rx) = channel();
    let ctx = ctx(&p, tx, None);
    ctx.updates.lock().unwrap().installing = Some("9.9.9".into());
    for (method, params) in [
        ("login.start", json!({"account": "pro"})),
        ("mod.install", json!({})),
    ] {
        let e = dispatch(&ctx, method, &params).unwrap_err();
        assert!(e.to_string().contains("update"), "{method}: {e}");
    }
    assert!(!ctx.mods.lock().unwrap().working);
}

/// The thread of a sign-in stops on an error of its own: it is over, and another one may start.
#[test]
fn a_sign_in_that_stops_on_an_error_is_over() {
    let (p, _t) = folders("sign-in");
    let (tx, _rx) = channel();
    let ctx = ctx(&p, tx, None);
    ctx.login.lock().unwrap().status = "running".into();
    let guard = SignIn(ctx.clone(), 0);
    let ended = std::thread::spawn(move || {
        let _guard = guard;
        panic!("a bug");
    });
    assert!(ended.join().is_err());
    let s = ctx.login.lock().unwrap();
    assert_eq!(
        (s.status.as_str(), s.message.as_deref()),
        ("error", Some(FAILED))
    );
}

/// An install of the mod stops on an error of its own: the next one, and the updates it held back, go on.
#[test]
fn work_on_the_mod_that_stops_on_an_error_is_over() {
    let hub: Arc<Mutex<ModHub>> = Default::default();
    let working = claude_mod::working(&hub, Duration::ZERO).unwrap();
    assert!(
        claude_mod::working(&hub, Duration::ZERO).is_none(),
        "one at a time"
    );
    let thread = std::thread::spawn(move || {
        let _working = working;
        panic!("a bug");
    });
    assert!(thread.join().is_err());
    assert!(claude_mod::working(&hub, Duration::ZERO).is_some());
}

// ---- the sessions' mod ----------------------------------------------------------------------

fn stands(more: Value) -> Value {
    let mut r = json!({"kind": "hello", "protocol": 2, "session": "s1", "conversation": "c1", "title": "x",
        "interactive": true, "status": "idle", "stop": null});
    for (k, v) in more.as_object().unwrap() {
        r[k] = v.clone();
    }
    r
}

fn limit() -> Value {
    let at = now_ms();
    let reset = at + 86_400_000;
    stands(
        json!({"kind": "limit", "claim": "seven_day", "resets_at_ms": reset, "at_ms": at,
        "stop": {"at_ms": at, "claim": "seven_day", "resets_at_ms": reset, "menu": false}}),
    )
}

/// The mod reloads (`/reload-plugins`) or its session starts again: the link that polled is
/// gone, a new one polls. What comes next is for the new one.
#[test]
fn a_command_is_not_given_to_a_link_that_is_gone() {
    let s = service("gone");
    call(&s.paths, "mod.report", stands(json!({}))).unwrap();
    let ep = platform::connect(&socket_path(&s.paths), &json_path(&s.paths)).unwrap();
    let mut old = ep.stream;
    let poll =
        json!({"id": 1, "method": "mod.next", "params": {"session": "s1", "timeout_ms": 20_000}});
    writeln!(old, "{}", platform::keyed(poll, &ep.key)).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    drop(old);
    let resume = json!({"type": "resume", "id": "1.1", "text": "Go on."});
    s.mods.lock().unwrap().give("s1", resume);
    std::thread::sleep(Duration::from_millis(700));
    let next = json!({"session": "s1", "timeout_ms": 1_000});
    let c = call(&s.paths, "mod.next", next.clone()).unwrap();
    assert_eq!(c["type"], "resume", "{c}");
    // A poll with nothing to say ends at its time; an unknown session is asked for a hello.
    let start = Instant::now();
    assert_eq!(call(&s.paths, "mod.next", next).unwrap(), Value::Null);
    assert!(start.elapsed() >= Duration::from_millis(900));
    let c = call(&s.paths, "mod.next", json!({"session": "s2"})).unwrap();
    assert_eq!(c["type"], "hello");
}

/// The service's loop is in a slow read, for minutes: the session is answered all the same.
#[test]
fn a_limit_is_answered_at_once_whatever_the_loop_is_at() {
    let s = service("busy");
    let hello = call(&s.paths, "mod.report", stands(json!({}))).unwrap();
    // What the mod does by itself if the service is not there at that moment.
    let standing = hello["standing"].clone();
    assert!(standing["menu"]
        .as_str()
        .unwrap()
        .ends_with("/rate-limit-options."));
    assert!(standing["away"].as_str().is_some());
    let start = Instant::now();
    let r = call(&s.paths, "mod.report", limit()).unwrap();
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(r["reason"], "taken", "{r}");
    assert_eq!(r["menu"], standing["menu"]);
    // It names no account: which one takes over is not known yet.
    assert_eq!(r["message"], standing["message"]);
    // With no account left, as far as the loop knew, what would help now is said at once too.
    s.mods.lock().unwrap().help = "To go on now, sign in again: b.".into();
    let again = call(&s.paths, "mod.report", limit()).unwrap();
    let said = format!(
        "{} To go on now, sign in again: b.",
        standing["message"].as_str().unwrap()
    );
    assert_eq!(again["message"], said);
    assert!(
        again["menu"].as_str().unwrap().starts_with(&said),
        "{again}"
    );
    // The hub knows the stop, and the loop finds the command when it comes back.
    assert!(s.mods.lock().unwrap().sessions["s1"].hit_limit());
    let Ok(Cmd::ModLimit { session, reply, .. }) = s.rx.try_recv() else {
        panic!("no command for the loop");
    };
    assert_eq!(session, "s1");
    // Its answer comes too late for the mod: nobody waits for it.
    assert!(reply.send(Ok(json!({}))).is_err());
}

/// An agent's limit: the session itself is not stopped, and nothing says that it goes on.
#[test]
fn an_agents_limit_is_answered_at_once_too() {
    let s = service("busy-agent");
    call(&s.paths, "mod.report", stands(json!({}))).unwrap();
    let words = "You've hit your Fable limit · resets Dec 26";
    let its = json!({"kind": "limit", "agent": true, "claim": null, "resets_at_ms": null, "at_ms": 5,
        "message": words, "model": "claude-fable-5-2"});
    let r = call(&s.paths, "mod.report", stands(its)).unwrap();
    assert_eq!(r["reason"], "taken", "{r}");
    let menu = r["menu"].as_str().unwrap();
    assert!(menu.ends_with("/rate-limit-options."), "{menu}");
    assert!(!menu.contains("his session"), "{menu}");
    let Ok(Cmd::ModLimit { agent, by, .. }) = s.rx.try_recv() else {
        panic!("no command for the loop");
    };
    assert!(agent && by.ended_at_ms == Some(5));
    assert_eq!(by.message.as_deref(), Some(words));
    assert_eq!(by.model.as_deref(), Some("claude-fable-5-2"));
}

#[test]
fn a_quick_loop_answers_with_what_it_did() {
    let s = service("quick");
    call(&s.paths, "mod.report", stands(json!({}))).unwrap();
    let paths = s.paths.clone();
    let session = std::thread::spawn(move || call(&paths, "mod.report", limit()).unwrap());
    let Ok(Cmd::ModLimit { reply, .. }) = s.rx.recv_timeout(Duration::from_secs(5)) else {
        panic!("no command for the loop");
    };
    let did = json!({"switched": true, "to": "b", "menu": "Switched to b."});
    assert!(reply.send(Ok(did)).is_ok());
    let r = session.join().unwrap();
    assert_eq!(r["menu"], "Switched to b.");
    assert!(r["standing"]["menu"].as_str().is_some());
}

/// « Remove » in the window stays: the service does not install the mod again by itself, until
/// « Install ». Through the real `claude`, in throwaway folders; skipped where there is none.
#[test]
fn installs_updates_and_removals_by_hand_are_what_the_person_chose() {
    let (mut p, _t) = folders("chosen");
    p.claude_config = Some(p.home.with_file_name("claude"));
    std::fs::create_dir_all(&p.home).unwrap();
    if !claude_mod::status(&p).supported {
        return;
    }
    let ctx = ctx(&p, channel().0, None);
    let wanted = || Settings::load(&p.settings_file()).unwrap().offer_claude_mod;
    for (method, chosen) in [
        ("mod.install", true),
        ("mod.remove", false),
        ("mod.install", true),
    ] {
        dispatch(&ctx, method, &json!({})).unwrap();
        assert_eq!(wanted(), chosen, "{method}");
    }
}

/// The window sends every setting: « Resume without asking » was chosen when it changes.
#[test]
fn resume_without_asking_turned_off_stays_off() {
    let s = service("asking");
    let set = |auto: bool| {
        let mut all = json!(Settings::load(&s.paths.settings_file()).unwrap());
        all["auto_send"] = json!(auto);
        call(&s.paths, "settings.set", json!({"settings": all})).unwrap();
        Settings::load(&s.paths.settings_file()).unwrap()
    };
    assert!(!set(true).auto_send_chosen);
    let off = set(false);
    assert!(!off.auto_send && off.auto_send_chosen);
    assert!(set(false).auto_send_chosen);
}

#[test]
fn a_limit_claude_bascule_leaves_alone_has_no_menu() {
    let s = service("alone");
    // Nobody at the prompt (`claude -p`).
    let r = stands(json!({"session": "p1", "interactive": false}));
    assert_eq!(
        call(&s.paths, "mod.report", r).unwrap()["standing"],
        Value::Null
    );
    for off in ["auto_switch", "switch_on_limit"] {
        let mut settings = Settings::default();
        match off {
            "auto_switch" => settings.auto_switch = false,
            _ => settings.switch_on_limit = false,
        }
        settings.save(&s.paths.settings_file()).unwrap();
        let r = call(&s.paths, "mod.report", limit()).unwrap();
        assert_eq!(r["standing"], Value::Null, "{off}: {r}");
        assert_eq!(r["menu"], Value::Null, "{off}: {r}");
    }
}

// ---- the accounts ---------------------------------------------------------------------------

/// Seen for real on 27 November: a new account signed in while the active one was at its limit;
/// nothing switched until the settings were changed by hand.
#[test]
fn the_rotation_the_person_made_follows_the_accounts() {
    let (p, _t) = folders("rotation");
    let mut list = AccountList::default();
    list.add("perso@example.com").unwrap();
    list.add("pro@example.com").unwrap();
    list.save(&p.accounts_file()).unwrap();
    let ctx = ctx(&p, channel().0, None);
    let made = |names: &[&str]| {
        let rotation = names.iter().map(|n| n.to_string()).collect();
        let s = Settings {
            rotation,
            ..Default::default()
        };
        s.save(&p.settings_file()).unwrap();
    };
    let rotation = || Settings::load(&p.settings_file()).unwrap().rotation;
    let add = |email: &str| dispatch(&ctx, "accounts.add", &json!({ "email": email })).unwrap();
    made(&["pro", "perso"]);
    add("third@example.com");
    add("third@example.com");
    assert_eq!(rotation(), ["pro", "perso", "third"]);
    dispatch(&ctx, "accounts.remove", &json!({"name": "pro"})).unwrap();
    assert_eq!(rotation(), ["perso", "third"]);
    // Every account, in the list's order: nothing to write.
    made(&[]);
    add("four@example.com");
    assert!(rotation().is_empty());
}

/// A session about to use Claude in Chrome: its call goes on once that is on Claude Code's account.
#[test]
fn a_call_of_claude_in_chrome_waits_for_its_move() {
    let s = service("browser");
    let paths = s.paths.clone();
    let ask = move || {
        let start = Instant::now();
        let r = json!({"kind": "browser", "session": "s1", "protocol": 2});
        call(&paths, "mod.report", r).unwrap();
        start.elapsed()
    };
    let short = Duration::from_secs(2);
    // Nothing is owed, or it waits for something that may take long.
    assert!(ask() < short);
    assert!(s.web.lock().unwrap().cic.used(now_ms()));
    assert!(crate::cic::Kept::load(&s.paths).used(now_ms()));
    {
        let mut hub = s.web.lock().unwrap();
        hub.cic_pending = Some(crate::cic::Pending::new("b", now_ms()));
        hub.cic_hold = Some(Wait::Browser);
    }
    assert!(ask() < short);
    // It failed a moment ago: its next try is not the call's.
    {
        let mut hub = s.web.lock().unwrap();
        let p = hub.cic_pending.as_mut().unwrap();
        p.failed(crate::cic::Cause::Other, "x", now_ms());
        hub.cic_hold = Some(Wait::Later);
    }
    assert!(ask() < short);
    // It is about to begin, then runs, then is over.
    let flow = |stage: &str| crate::web::CicFlow {
        id: 1,
        to: "b".into(),
        stage: stage.into(),
        mode: "auto".into(),
        ..Default::default()
    };
    // The person has to finish it: that may take ten minutes.
    s.web.lock().unwrap().cic_flow = Some(flow("waiting"));
    assert!(ask() < short);
    // The last of its tries was in the night; or somebody types, and a pause comes.
    for hold in [Wait::Later, Wait::InUse] {
        {
            let mut p = crate::cic::Pending::new("b", now_ms());
            p.failed(crate::cic::Cause::Other, "x", now_ms() - 400_000);
            if hold == Wait::InUse {
                p.waits(hold, now_ms());
            }
            let mut hub = s.web.lock().unwrap();
            (hub.cic_flow, hub.cic_hold, hub.cic_pending) = (None, Some(hold), Some(p));
        }
        let web = s.web.clone();
        let moves = [flow("working"), flow("done")];
        std::thread::spawn(move || {
            for f in moves {
                std::thread::sleep(Duration::from_millis(1200));
                let mut hub = web.lock().unwrap();
                (hub.cic_flow, hub.cic_hold) = (Some(f), None);
            }
            web.lock().unwrap().cic_pending = None;
        });
        let waited = ask();
        assert!(waited > Duration::from_millis(2300), "{waited:?}");
        assert!(waited < Duration::from_secs(10), "{waited:?}");
    }
}

/// Two people whose addresses start the same get the same id, one after the other.
#[test]
fn a_removed_account_leaves_nothing_to_the_one_that_takes_its_id() {
    let (p, _tmp) = folders("removed");
    let (tx, _rx) = channel();
    let ctx = ctx(&p, tx, None);
    let add = |email: &str| {
        let added = dispatch(&ctx, "accounts.add", &json!({"email": email})).unwrap();
        added["name"].as_str().unwrap().to_string()
    };
    let remove = || dispatch(&ctx, "accounts.remove", &json!({"name": "contact"})).unwrap();
    let slot = p.account_slot("contact");
    let signed_in = || {
        let tokens = json!({"accessToken": "A", "refreshToken": "R"});
        slot.set_oauth(Some(&tokens)).unwrap()
    };
    assert_eq!(add("contact@a.example"), "contact");
    let mut s = Settings {
        rotation: vec!["contact".into()],
        ..Default::default()
    };
    s.display_names.insert("contact".into(), "Work".into());
    s.save(&p.settings_file()).unwrap();
    signed_in();
    remove();
    assert!(!slot.dir.exists());
    assert_eq!(add("contact@b.example"), "contact");
    let s = Settings::load(&p.settings_file()).unwrap();
    assert!(s.display_names.is_empty() && s.rotation.is_empty());
    remove();
    // What is in that id's folder is nobody's here (an import cut short, a list that was lost): it is
    // not given to the next one.
    signed_in();
    assert_eq!(add("contact@c.example"), "contact-2");
}

/// Chrome comes from Flathub while the service runs, then is removed with its data and installed
/// again: it reaches the service each time, for a browser's requests only.
#[cfg(target_os = "linux")]
#[test]
fn a_flatpak_browser_installed_later_is_served() {
    use crate::flatpak;
    let root = flatpak::tests::short(&format!("bctl-later-{}", std::process::id()));
    let _tmp = Tmp(root.clone());
    let _ = std::fs::remove_dir_all(&root);
    let mut p = Paths::from_env();
    p.home = root.join("home");
    p.state = root.join("state");
    p.config_dir = root.join("config");
    std::fs::create_dir_all(&p.state).unwrap();
    let (tx, _rx) = channel();
    let ctx = ctx(&p, tx, None);
    let chrome = &flatpak::APPS[0];
    let sock = flatpak::socket(&p.home, chrome);
    let ask = |method: &str| call_socket(&sock, method, json!({}));
    let mut browsers = Browsers::default();
    browsers.look(&ctx);
    assert!(ask("web.hello").is_err(), "it is not installed");
    let exports = p.home.join(".local/share/flatpak/exports/bin");
    std::fs::create_dir_all(&exports).unwrap();
    std::fs::write(exports.join(chrome.id), "").unwrap();
    for _ in 0..2 {
        browsers.look(&ctx);
        assert!(ask("web.hello").is_ok());
        assert_eq!(ask("state").unwrap_err().to_string(), "not allowed");
        // Nothing is made again while it is there.
        let there = flatpak::on_disk(&p.home, chrome);
        browsers.look(&ctx);
        assert_eq!(flatpak::on_disk(&p.home, chrome), there);
        std::fs::remove_dir_all(p.home.join(".var/app").join(chrome.id)).unwrap();
    }
}
