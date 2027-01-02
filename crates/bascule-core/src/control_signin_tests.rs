//! The endpoint's part in the sign-ins: what the Connector reports, whose browser it is, the sign-ins
//! by hand. The tests play the service's loop: its commands come to `rx`.

use super::*;
use crate::renew::Back;
use crate::web::SignIn;
use std::sync::mpsc::Receiver;

struct Lab {
    ctx: Arc<Ctx>,
    rx: Receiver<Cmd>,
    root: PathBuf,
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Two accounts, a and b, with no sign-in.
fn lab(tag: &str) -> Lab {
    let root = std::env::temp_dir().join(format!("bascule-ctl-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut paths = Paths::from_env();
    paths.home = root.join("home");
    paths.state = root.join("state");
    paths.vault = root.join("state/accounts");
    paths.config_dir = root.join("config");
    paths.files_only = true;
    paths.main = crate::store::Slot::config_dir(root.join("main")).files_only();
    std::fs::create_dir_all(&paths.vault).unwrap();
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    let mut list = AccountList::default();
    for e in ["a@example.com", "b@example.com"] {
        list.add(e).unwrap();
    }
    list.save(&paths.accounts_file()).unwrap();
    let (tx, rx) = channel();
    let ctx = Arc::new(Ctx {
        paths,
        shared: Default::default(),
        tx: Mutex::new(tx),
        login: Default::default(),
        child: Default::default(),
        touched: Mutex::new(std::time::Instant::now()),
        patience: LOGIN_PATIENCE,
        program: Default::default(),
        key: None,
        updates: Default::default(),
        web: Default::default(),
        mods: Default::default(),
    });
    Lab { ctx, rx, root }
}

impl Lab {
    fn call(&self, method: &str, p: Value) -> Result<Value> {
        dispatch(&self.ctx, method, &p)
    }

    /// What the Connector `client` sees of claude.ai: this account, on this session.
    fn sees(&self, client: &str, who: &str, key: &str, more: Value) -> Value {
        let cookie = |n: &str, v: &str| json!({"name": n, "value": v, "domain": ".claude.ai", "session": true});
        let mut p = json!({"client": client, "email": format!("{who}@example.com"), "session": "valid",
            "cookies": [cookie("sessionKey", key), cookie("lastActiveOrg", who)]});
        for (k, v) in more.as_object().unwrap() {
            p[k] = v.clone();
        }
        self.call("web.capture", p).unwrap()
    }

    fn hello(&self, client: &str) -> Value {
        self.call(
            "web.hello",
            json!({"client": client, "version": "1", "can": ["sign_in"]}),
        )
        .unwrap()
    }

    fn sign_in(&self, who: &str) -> Option<SignIn> {
        crate::web::load(&self.ctx.paths, who).map(|s| s.sign_in)
    }

    /// The accounts the user signed in to claude.ai, as noted for the service.
    fn signed_in(&self) -> Vec<Value> {
        let mut hub = self.ctx.web.lock().unwrap();
        let notes = hub.notes.drain(..);
        notes
            .filter(|(k, _)| k == "web.signed_in")
            .map(|(_, v)| v["account"].clone())
            .collect()
    }

    fn goes_back(&self) -> Option<String> {
        let hub = self.ctx.web.lock().unwrap();
        hub.renew_back.as_ref().and_then(|b| b.account.clone())
    }

    /// A renewal of `who` has claude.ai, which was on `was`.
    fn renews(&self, who: &str, was: &str, sitting: bool) {
        let mut hub = self.ctx.web.lock().unwrap();
        hub.renew_back = Some(Back {
            account: Some(was.into()),
            client: hub.client.clone(),
            ..Back::default()
        });
        hub.renew_flow = Some(crate::renew::Flow {
            id: 1,
            account: who.into(),
            stage: "working".into(),
            sitting,
            started_ms: now_ms(),
            ended_ms: None,
            error: None,
        });
    }
}

#[test]
fn only_a_session_the_user_signed_in_to_counts_as_one() {
    let l = lab("fresh");
    l.hello("x");
    // The first look at a session that was there; then claude.ai changes its key on its own.
    l.sees("x", "a", "k1", json!({"signed_in": false}));
    l.sees("x", "a", "k2", json!({"signed_in": false}));
    assert!(l.signed_in().is_empty());
    assert_eq!(l.sign_in("a"), Some(SignIn::default()));
    // One of claude.ai's sign-in pages was open since: theirs, with the same account too.
    l.sees("x", "a", "k3", json!({"signed_in": true}));
    assert_eq!(l.signed_in(), ["a"]);
    assert!(l.sign_in("a").unwrap().at_ms.is_some());
    l.sees("x", "a", "k3", json!({"signed_in": true}));
    assert!(l.signed_in().is_empty(), "once");
}

#[test]
fn claude_ai_goes_back_to_where_they_last_put_it() {
    let l = lab("choice");
    l.hello("x");
    l.sees("x", "a", "k1", json!({"signed_in": true}));
    // While a is renewed, they sign in with b on a page of their own.
    l.renews("a", "a", false);
    l.sees("x", "b", "k2", json!({"signed_in": true, "ours": false}));
    assert_eq!(l.goes_back().as_deref(), Some("b"));
    // In a sitting: neither the account whose turn it is, nor one signed in to in its window.
    l.renews("b", "a", true);
    l.sees("x", "b", "k3", json!({"signed_in": true, "ours": false}));
    l.sees("x", "a", "k4", json!({"signed_in": true, "ours": true}));
    assert_eq!(l.goes_back().as_deref(), Some("a"));
    // « Switch claude.ai here » in the meantime: it goes there afterwards, not at once.
    l.call("web.switch", json!({"to": "b"})).unwrap();
    assert_eq!(l.goes_back().as_deref(), Some("b"));
    let hub = l.ctx.web.lock().unwrap();
    assert!(hub.renew_back.as_ref().unwrap().moved && hub.queue.is_empty());
}

#[test]
fn a_second_browser_waits_for_its_turn() {
    let l = lab("two");
    l.hello("x");
    l.sees("x", "a", "k1", json!({"signed_in": false}));
    assert_eq!(l.hello("y")["ok"], true);
    // What it sees changes nothing here, and it gets no command.
    assert_eq!(
        l.sees("y", "a", "k9", json!({"signed_in": false}))["other"],
        true
    );
    let key = |who: &str| crate::web::load(&l.ctx.paths, who).unwrap().cookies[0]["value"].clone();
    assert_eq!(key("a"), "k1");
    l.ctx
        .web
        .lock()
        .unwrap()
        .queue
        .push_back(json!({"type": "switch"}));
    let next = |client: &str| l.call("web.next", json!({"timeout_ms": 0, "client": client}));
    assert_eq!(next("y").unwrap(), Value::Null);
    assert_eq!(next("x").unwrap()["type"], "switch");
    // The user signs in to claude.ai over there while something runs here: not in the middle.
    l.renews("a", "a", false);
    assert_eq!(
        l.sees("y", "b", "k8", json!({"signed_in": true}))["other"],
        true
    );
    {
        let mut hub = l.ctx.web.lock().unwrap();
        (hub.renew_back, hub.renew_flow) = (None, None);
    }
    // Then: that browser is the one from now on, and its sessions are its own.
    assert_eq!(
        l.sees("y", "b", "k8", json!({"signed_in": true}))["account"],
        "b"
    );
    let hub = l.ctx.web.lock().unwrap();
    assert_eq!(
        (hub.client.as_deref(), hub.account.as_deref()),
        (Some("y"), Some("b"))
    );
    drop(hub);
    assert!(crate::web::has_for(&l.ctx.paths, "b", Some("y")));
    assert!(!crate::web::has_for(&l.ctx.paths, "a", Some("y")));
}

#[test]
fn a_browser_that_closed_takes_no_command() {
    let l = lab("gone");
    l.hello("x");
    l.ctx
        .web
        .lock()
        .unwrap()
        .queue
        .push_back(json!({"type": "x"}));
    let p = json!({"timeout_ms": 0, "client": "x"});
    assert_eq!(web_next(&l.ctx, &p, &|| true), Value::Null);
    let hub = l.ctx.web.lock().unwrap();
    // It took no command, and what it was asked is worked out again when it is back.
    assert!(!hub.connected(now_ms()) && hub.queue.is_empty());
}

#[test]
fn a_sign_in_made_in_a_terminal_reaches_the_service() {
    let l = lab("adopt");
    let there = l.ctx.clone();
    let asked = std::thread::spawn(move || {
        dispatch(&there, "login.adopt", &json!({"account": "a"})).unwrap()
    });
    let Cmd::AdoptLogin { account, reply } = l.rx.recv().unwrap() else {
        panic!("not a sign-in")
    };
    assert_eq!(account, "a");
    reply.send(Ok(json!({"adopted": "a"}))).unwrap();
    assert_eq!(asked.join().unwrap()["adopted"], "a");
}

#[test]
fn a_removed_account_takes_its_sign_in_folder_with_it() {
    let l = lab("remove");
    let aside = l.ctx.paths.signin_slot("b");
    crate::store::private_dir(&aside.dir).unwrap();
    aside
        .set_oauth(Some(&json!({"refreshToken": "r"})))
        .unwrap();
    // Not while it is being signed in: Claude Code would write there afterwards.
    let turn = l.ctx.web.lock().unwrap().signing.take("b").unwrap();
    let remove = || l.call("accounts.remove", json!({"name": "b"}));
    assert!(remove()
        .unwrap_err()
        .to_string()
        .contains("being signed in"));
    assert!(aside.dir.exists());
    drop(turn);
    remove().unwrap();
    assert!(!aside.dir.exists());
}

/// A Claude Code whose sign-in nobody finishes.
#[cfg(unix)]
fn waits_for_ever(l: &mut Lab, patience: Duration) {
    use std::os::unix::fs::PermissionsExt;
    let program = l.root.join("claude");
    std::fs::write(&program, "#!/bin/sh\nexec sleep 60\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let ctx = Arc::get_mut(&mut l.ctx).unwrap();
    ctx.patience = patience;
    ctx.program = login::Program(Some(program));
}

/// Their window was closed on a sign-in by hand, and its dialog with it: « Sign in » starts over, for that
/// account or another one, instead of « finish it or cancel it first » for a quarter of an hour.
#[cfg(unix)]
#[test]
fn a_sign_in_left_behind_gives_way_to_the_next_one() {
    let mut l = lab("left-behind");
    waits_for_ever(&mut l, LOGIN_PATIENCE);
    let runs = |l: &Lab| l.ctx.child.lock().unwrap().as_ref().map(|c| c.child.id());
    let mut before = None;
    for who in ["a", "b", "b"] {
        login_start(&l.ctx, who).unwrap();
        assert!(before.is_none_or(|p| !platform::pid_alive(p)));
        assert_eq!(
            l.ctx.web.lock().unwrap().signing.busy().as_deref(),
            Some(who)
        );
        before = runs(&l);
        assert!(before.is_some());
    }
    // What is left of the ones before says nothing of it, nor ends it.
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(runs(&l), before);
    let now = l.ctx.login.lock().unwrap().clone();
    assert_eq!(
        (now.account.as_deref(), &now.status[..]),
        (Some("b"), "running")
    );
    assert!(!l.ctx.paths.signin_slot("a").dir.exists());
    // The dialog of the one before says late that it was closed.
    l.call("login.cancel", json!({"account": "a"})).unwrap();
    assert!(before.is_some_and(platform::pid_alive));
    l.call("login.cancel", json!({"account": "b"})).unwrap();
    assert!(!before.is_some_and(platform::pid_alive));
    // A renewal has the turn: it is not cut.
    let turn = (0..100).find_map(|_| {
        std::thread::sleep(Duration::from_millis(50));
        l.ctx.web.lock().unwrap().signing.take("a").ok()
    });
    let said = login_start(&l.ctx, "b").unwrap_err().to_string();
    assert!(said.contains("a sign-in is already running"), "{said}");
    drop(turn);
}

#[cfg(unix)]
#[test]
fn a_sign_in_by_hand_nobody_finishes_is_given_up() {
    let mut l = lab("patience");
    waits_for_ever(&mut l, Duration::from_millis(400));
    login_start(&l.ctx, "a").unwrap();
    assert_eq!(
        l.ctx.web.lock().unwrap().signing.busy().as_deref(),
        Some("a")
    );
    for _ in 0..200 {
        if l.ctx.login.lock().unwrap().status == "error" {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let said = l.ctx.login.lock().unwrap().message.clone().unwrap();
    assert!(said.contains("given up"), "{said}");
    // The next one can start, and nothing is left of this one.
    assert_eq!(l.ctx.web.lock().unwrap().signing.busy(), None);
    assert!(!l.ctx.paths.signin_slot("a").dir.exists());
}

#[test]
fn a_guess_takes_the_place_of_no_saved_session() {
    let l = lab("guess");
    l.hello("x");
    for n in ["a", "b"] {
        let slot = l.ctx.paths.account_slot(n);
        let object = json!({"emailAddress": format!("{n}@example.com"), "organizationUuid": n});
        slot.set_account(Some(&object)).unwrap();
    }
    l.sees("x", "a", "ka", json!({}));
    let key = |n: &str| crate::web::load(&l.ctx.paths, n).unwrap().cookies[0]["value"].clone();
    // b has just signed in; claude.ai answers with a challenge page, and the browser still carries a's
    // organization.
    let unsaid = json!({"email": null, "session": "unknown"});
    let r = l.sees("x", "a", "kb", unsaid.clone());
    assert_eq!(
        (&r["account"], &r["checked"]),
        (&json!(null), &json!(false))
    );
    assert_eq!(key("a"), "ka");
    // The same session: what else changed in it is kept. And one is better than none.
    l.sees("x", "a", "ka", unsaid.clone());
    l.sees("x", "b", "kb", unsaid);
    assert_eq!((key("a"), key("b")), (json!("ka"), json!("kb")));
}

#[test]
fn what_went_wrong_with_claude_ai_ends_once_it_names_an_account() {
    let l = lab("error");
    l.hello("x");
    // Said by a Connector from before, which numbers no answer, of any failure: tried again later and later.
    let owed = crate::cic::Pending::new("a", 1);
    l.ctx.web.lock().unwrap().web_pending = Some(owed);
    let bad =
        json!({"ok": false, "to": "a", "error": "claude.ai did not accept the saved session"});
    l.call("web.result", bad).unwrap();
    let owed = l.ctx.web.lock().unwrap().web_pending.clone().unwrap();
    assert_eq!(
        (owed.failures, owed.cause),
        (1, Some(crate::cic::Cause::Other))
    );
    let error = || l.ctx.web.lock().unwrap().last_error.clone();
    assert!(error().is_some());
    l.sees("x", "b", "k", json!({"email": null, "session": "unknown"}));
    assert!(error().is_some());
    l.sees("x", "b", "k", json!({}));
    assert_eq!(error(), None);
}

#[test]
fn where_they_put_claude_ai_is_theirs_until_the_next_switch() {
    let l = lab("put");
    // Claude Code is on a.
    let paths = &l.ctx.paths;
    let object =
        json!({"emailAddress": "a@example.com", "accountUuid": "a", "organizationUuid": "a"});
    paths.main.set_account(Some(&object)).unwrap();
    let block = json!({"accessToken": "A", "refreshToken": "R", "expiresAt": 4102444800000_i64});
    paths.main.set_oauth(Some(&block)).unwrap();
    l.hello("x");
    l.sees("x", "a", "ka", json!({"signed_in": false}));
    let kept = || l.ctx.web.lock().unwrap().cic.clone();
    assert_eq!(kept().web_for, None);
    {
        let mut hub = l.ctx.web.lock().unwrap();
        hub.web_pending = Some(crate::cic::Pending::new("a", 1));
        hub.keep_cic(paths, |k| {
            k.sign_in_told.insert("b".into());
        });
    }
    // They sign in with b, which they were asked for.
    l.sees("x", "b", "kb", json!({"signed_in": true}));
    assert_eq!(
        (kept().web_for.as_deref(), kept().sign_in_told.len()),
        (Some("a"), 0)
    );
    assert!(l.ctx.web.lock().unwrap().web_pending.is_none());
    // With an account outside the list: the same.
    l.ctx.web.lock().unwrap().cic.web_for = None;
    l.sees("x", "zed", "kz", json!({"signed_in": true}));
    assert_eq!(kept().web_for.as_deref(), Some("a"));
    assert_eq!(l.ctx.web.lock().unwrap().seat(), crate::cic::Seat::Other);
    // Signed out, and a session claude.ai no longer takes: nobody is there.
    l.sees("x", "b", "kb", json!({"email": null, "session": "invalid"}));
    assert_eq!(l.ctx.web.lock().unwrap().seat(), crate::cic::Seat::Out);
    // In the sitting's window, for the account whose turn it is, it is not their choice of a place.
    l.ctx.web.lock().unwrap().cic.web_for = None;
    l.renews("b", "a", true);
    l.sees("x", "b", "kb2", json!({"signed_in": true, "ours": true}));
    assert_eq!(kept().web_for, None);
}

/// Two profiles of a browser have a Connector: a page opened for the one in charge may open in the other one.
#[test]
fn a_page_of_a_move_in_another_profile_is_known_to_be_there() {
    let l = lab("page");
    l.hello("x");
    l.hello("y");
    let web = &l.ctx.web;
    web.lock().unwrap().cic_flow = Some(crate::web::CicFlow {
        id: 7,
        stage: "working".into(),
        ..Default::default()
    });
    let sees = |client: &str, id: i64| {
        let page = crate::a11y::cic_options(id, 0);
        let r = l.call("web.page", json!({"client": client, "page": page}));
        (
            r.unwrap()["ours"].clone(),
            web.lock().unwrap().strayed.len(),
        )
    };
    assert_eq!(sees("x", 7), (json!(true), 0));
    assert_eq!(sees("y", 6), (json!(false), 0), "another move's");
    assert_eq!(sees("y", 7), (json!(false), 1));
}

/// The Connector in charge says that it has pressed claude.ai's consent, for the move that runs.
#[test]
fn a_press_of_the_consent_is_said_by_the_connector_in_charge() {
    let l = lab("press");
    l.hello("x");
    l.hello("y");
    let web = &l.ctx.web;
    let pressed = |client: &str| {
        l.call("web.cic_pressed", json!({"client": client}))
            .unwrap();
        let hub = web.lock().unwrap();
        let its = hub.cic_flow.as_ref().and_then(|f| f.pressed);
        its.map(|p| p.times)
    };
    assert_eq!(pressed("x"), None, "no move runs");
    web.lock().unwrap().cic_flow = Some(crate::web::CicFlow {
        stage: "working".into(),
        ..Default::default()
    });
    let said = ["y", "x", "x"].map(pressed);
    assert_eq!(said, [None, Some(1), Some(2)]);
    web.lock().unwrap().cic_flow.as_mut().unwrap().stage = "done".into();
    assert_eq!(pressed("x"), Some(2), "it is over");
}

/// Its sandbox may hold anything: what it says of itself is not believed.
#[cfg(target_os = "linux")]
#[test]
fn a_flatpak_browser_gets_no_session_meant_for_another_one() {
    let root = PathBuf::from("/tmp").join(format!("cb-flat-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut p = Paths::from_env();
    (p.home, p.state, p.vault) = (root.join("h"), root.join("s"), root.join("s/accounts"));
    p.config_dir = root.join("c");
    p.files_only = true;
    p.main = crate::store::Slot::config_dir(root.join("m")).files_only();
    crate::store::private_dir(&p.state).unwrap();
    // Chromium is installed with Flatpak, and was never used here.
    let bin = p.home.join(".local/share/flatpak/exports/bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("org.chromium.Chromium"), "").unwrap();
    let key = |v: &str| vec![json!({"name": "sessionKey", "domain": ".claude.ai", "value": v})];
    // One an older version saved, one of the user's own browser, and two of this one's, as up to 0.20.0.
    let mut list = AccountList::default();
    for (n, client) in [
        ("a", None),
        ("b", Some("x")),
        ("c", Some("u")),
        ("d", Some("u")),
    ] {
        let email = format!("{n}@x.io");
        list.add(&email).unwrap();
        crate::web::keep(&p, n, email, key(n), client, false, 1).unwrap();
    }
    std::fs::create_dir_all(&p.config_dir).unwrap();
    list.save(&p.accounts_file()).unwrap();
    let web: Arc<Mutex<crate::web::WebHub>> = Default::default();
    let (tx, _rx) = channel();
    serve(
        p.clone(),
        Default::default(),
        tx,
        Default::default(),
        web.clone(),
        Default::default(),
        Default::default(),
    )
    .unwrap();
    let app = crate::flatpak::APPS.iter().find(|a| a.family == "chromium");
    let sock = crate::flatpak::socket(&p.home, app.unwrap());
    // It says that it is the user's browser.
    let hello = json!({"client": "x", "version": "1", "can": ["sign_in", "move"]});
    call_socket(&sock, "web.hello", hello).unwrap();
    let client = web.lock().unwrap().client.clone();
    assert_eq!(client.as_deref(), Some("org.chromium.Chromium/x"));
    let served = |client: &str| -> Vec<&str> {
        let all = ["a", "b", "c", "d"].into_iter();
        all.filter(|n| crate::web::has_for(&p, n, Some(client)))
            .collect()
    };
    assert!(served("org.chromium.Chromium/x").is_empty());
    assert!(call_socket(&sock, "accounts.export", json!({})).is_err());
    // Its own Connector shows one of those it saved before: they serve in it again, and only they.
    web.lock().unwrap().left();
    let seen = json!({"client": "u", "email": "c@x.io", "session": "valid", "cookies": key("c")});
    call_socket(&sock, "web.capture", seen).unwrap();
    assert_eq!(served("org.chromium.Chromium/u"), ["a", "c", "d"]);
    let _ = std::fs::remove_dir_all(&root);
}

/// At an update the Connector loads itself again. The program Chrome had started for the one before ends a moment before
/// the new one says hello, or a moment after: the browser has not left.
#[test]
fn a_connector_that_loads_itself_again_is_settled_at_once() {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    for after in [false, true] {
        let l = lab(&format!("reload-{after}"));
        let gone = Arc::new(AtomicBool::new(false));
        let (ctx, ends) = (l.ctx.clone(), gone.clone());
        l.hello("x");
        l.sees("x", "a", "K-a", json!({}));
        let old = std::thread::spawn(move || {
            let p = json!({"client": "x", "timeout_ms": 20_000});
            web_next(&ctx, &p, &|| ends.load(SeqCst))
        });
        let pause = || std::thread::sleep(Duration::from_millis(300));
        pause();
        if after {
            l.hello("x");
            gone.store(true, SeqCst);
            pause();
        } else {
            gone.store(true, SeqCst);
            pause();
            l.hello("x");
        }
        l.sees("x", "a", "K-a", json!({}));
        old.join().unwrap();
        assert!(l.ctx.web.lock().unwrap().settled(now_ms(), None), "{after}");
    }
}

/// Claude in Chrome was signed out for it often enough, and waits for them: that is what they were to do.
#[test]
fn their_own_sign_in_has_claude_in_chrome_try_again() {
    let l = lab("tries-again");
    l.hello("x");
    l.sees("x", "a", "k2", json!({}));
    l.sees("x", "b", "k1", json!({}));
    let lost = Some(("a".to_string(), crate::cic::TRIES));
    l.ctx.web.lock().unwrap().cic.lost = lost.clone();
    // claude.ai is put on it by itself, then by them.
    l.sees("x", "a", "k2", json!({"signed_in": false}));
    assert_eq!(l.ctx.web.lock().unwrap().cic.lost, lost);
    l.sees("x", "a", "k3", json!({"signed_in": true}));
    assert_eq!(l.ctx.web.lock().unwrap().cic.lost, None);
}
