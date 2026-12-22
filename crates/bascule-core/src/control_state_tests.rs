//! What the window asks for all the time.
use super::*;

/// The endpoint, with a state in place and throwaway folders.
fn endpoint(tag: &str, state: Value) -> Arc<Ctx> {
    let root = std::env::temp_dir().join(format!("bascule-endpoint-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut paths = Paths::from_env();
    paths.state = root.join("state");
    paths.vault = root.join("vault");
    paths.files_only = true;
    paths.main = crate::store::Slot::config_dir(root.join("claude")).files_only();
    paths.config_dir = root.join("config");
    std::fs::create_dir_all(&paths.state).unwrap();
    let mut shared = Value::Null;
    crate::live::put(&mut shared, state);
    Arc::new(Ctx {
        paths,
        shared: Arc::new(Mutex::new(shared)),
        tx: Mutex::new(channel().0),
        login: Default::default(),
        child: Default::default(),
        key: None,
        updates: Default::default(),
        web: Default::default(),
        mods: Default::default(),
    })
}

#[test]
fn the_window_waits_for_the_next_state_and_hears_of_a_sign_in_too() {
    let ctx = endpoint("wait", json!({"active": "a", "settings": {}}));
    let ask = |p: Value| dispatch(&ctx, "state", &p).unwrap();
    let first = ask(json!({}));
    let same = json!({"rev": first["rev"], "wait_ms": 50});
    assert_eq!(ask(same.clone()), Value::Null, "nothing changed");
    assert_eq!(
        ask(json!({"rev": "before", "wait_ms": 60_000}))["active"],
        "a"
    );
    // What a sign-in prints is no part of the daemon's own state.
    login_now(&ctx, |l| l.status = "running".into());
    let second = ask(same);
    assert_eq!(second["login"]["status"], "running");

    let waits = {
        let (ctx, p) = (
            ctx.clone(),
            json!({"rev": second["rev"], "wait_ms": 20_000}),
        );
        std::thread::spawn(move || {
            let began = std::time::Instant::now();
            (dispatch(&ctx, "state", &p).unwrap(), began.elapsed())
        })
    };
    std::thread::sleep(Duration::from_millis(150));
    crate::live::put(
        &mut ctx.shared.lock().unwrap(),
        json!({"active": "b", "settings": {}}),
    );
    crate::live::wake();
    let (third, after) = waits.join().unwrap();
    assert_eq!(third["active"], "b");
    assert!(after < Duration::from_secs(10), "{after:?}");
    let _ = std::fs::remove_dir_all(ctx.paths.state.parent().unwrap());
}

/// The service reads every account when a sign-in ends, and shows no new state meanwhile: its dialog
/// hears of the page's address and of the end all the same.
#[test]
fn a_window_that_waits_hears_of_a_sign_in_at_once() {
    let ctx = endpoint("login", json!({"settings": {}}));
    let mut rev = dispatch(&ctx, "state", &json!({})).unwrap()["rev"].clone();
    for change in ["https://claude.ai/page", "done"] {
        let waits = {
            let (ctx, p) = (ctx.clone(), json!({"rev": rev, "wait_ms": 20_000}));
            std::thread::spawn(move || {
                let began = std::time::Instant::now();
                (dispatch(&ctx, "state", &p).unwrap(), began.elapsed())
            })
        };
        std::thread::sleep(Duration::from_millis(150));
        login_now(&ctx, |s| match change {
            "done" => s.status = change.into(),
            line => s.lines.push(line.into()),
        });
        let (state, after) = waits.join().unwrap();
        assert!(after < Duration::from_secs(10), "{change}: {after:?}");
        assert!(state["login"].to_string().contains(change));
        rev = state["rev"].clone();
    }
    let _ = std::fs::remove_dir_all(ctx.paths.state.parent().unwrap());
}

/// A client that asks for an hour does not hold a thread for an hour.
#[test]
fn nobody_waits_for_more_than_a_minute() {
    let waits = |v: Value| patience(&json!({ "wait_ms": v })).as_secs();
    assert_eq!(waits(json!(20_000)), 20);
    assert_eq!(waits(json!(3_600_000)), 60);
    assert_eq!((waits(json!(-1)), waits(json!("x"))), (0, 0));
}

#[test]
fn demo_mode_hides_the_addresses_of_every_answer() {
    let ctx = endpoint(
        "demo",
        json!({"settings": {"hide_emails": true, "display_names": {"a": "someone@example.com"}}}),
    );
    log(
        &ctx.paths,
        "accounts.imported",
        json!({"email": "someone@example.com"}),
    );
    login_now(&ctx, |l| {
        l.lines = vec!["someone@example.com may not sign in here".into()];
        l.message = Some("someone@example.com was refused".into());
    });
    for method in ["journal", "state"] {
        let mut v = answered(&ctx, method, dispatch(&ctx, method, &json!({}))).unwrap();
        // The settings go as they are: the window sends them back.
        let settings = v["settings"].take().to_string();
        assert_eq!(settings.contains("someone@"), method == "state");
        let v = v.to_string();
        assert!(
            !v.contains("someone@") && v.contains("s•••@"),
            "{method}: {v}"
        );
    }
    let refused = || Err(anyhow::anyhow!("someone@example.com is not in the list"));
    let said = answered(&ctx, "switch", refused()).unwrap_err();
    assert!(!said.contains("someone@"), "{said}");
    // What a browser needs to know the account by stays whole.
    let next = || Ok(json!({"type": "switch", "email": "someone@example.com"}));
    let next = answered(&ctx, "web.next", next()).unwrap();
    assert_eq!(next["email"], "someone@example.com");
    let _ = std::fs::remove_dir_all(ctx.paths.state.parent().unwrap());
}

#[test]
fn a_backup_says_which_accounts_it_has_no_sign_in_of() {
    let ctx = endpoint("export", json!({"settings": {}}));
    std::fs::create_dir_all(&ctx.paths.config_dir).unwrap();
    let mut list = AccountList::default();
    let (a, b) = (
        list.add("a@example.com").unwrap(),
        list.add("b@example.com").unwrap(),
    );
    list.save(&ctx.paths.accounts_file()).unwrap();
    let slot = ctx.paths.account_slot(&a);
    std::fs::create_dir_all(&slot.dir).unwrap();
    let live = json!({"accessToken": "A", "refreshToken": "R", "expiresAt": 4102444800000_i64,
        "refreshTokenExpiresAt": 4102444800000_i64});
    slot.set_oauth(Some(&live)).unwrap();
    slot.set_account(Some(&json!({"emailAddress": "a@example.com"})))
        .unwrap();
    let to = ctx.paths.state.join("backup.json");
    let r = dispatch(&ctx, "accounts.export", &json!({"out": to})).unwrap();
    assert_eq!(
        (&r["accounts"], &r["without_cli"]),
        (&json!(2), &json!([b]))
    );
    let _ = std::fs::remove_dir_all(ctx.paths.state.parent().unwrap());
}

#[test]
fn a_service_that_ends_before_it_answers_is_said_to_be_away() {
    let said = |a: &str| answer(a.as_bytes()).map_err(|e| e.to_string());
    assert!(said("").unwrap_err().contains("not running"));
    assert_eq!(said("{\"ok\":true,\"result\":1}\n"), Ok(json!(1)));
    assert_eq!(said("{\"ok\":false,\"error\":\"no\"}\n"), Err("no".into()));
}

#[cfg(unix)]
#[test]
fn an_account_whose_sign_in_cannot_be_deleted_stays_in_the_list() {
    use std::os::unix::fs::PermissionsExt;
    let ctx = endpoint("remove", json!({"settings": {}}));
    std::fs::create_dir_all(&ctx.paths.config_dir).unwrap();
    let mut list = AccountList::default();
    let name = list.add("a@example.com").unwrap();
    list.save(&ctx.paths.accounts_file()).unwrap();
    let dir = ctx.paths.account_slot(&name).dir;
    std::fs::create_dir_all(&dir).unwrap();
    let vault = |mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(&ctx.paths.vault, mode).unwrap();
    };
    vault(0o500);
    let r = dispatch(&ctx, "accounts.remove", &json!({"name": name}));
    let (kept, listed) = (dir.exists(), || {
        AccountList::load(&ctx.paths.accounts_file())
            .unwrap()
            .accounts
            .len()
    });
    vault(0o700);
    // Whoever runs the tests as root deletes it all the same.
    assert_eq!((r.is_err(), listed()), (kept, kept as usize));
    dispatch(&ctx, "accounts.remove", &json!({"name": name})).unwrap_or_default();
    assert_eq!((dir.exists(), listed()), (false, 0));
    let _ = std::fs::remove_dir_all(ctx.paths.state.parent().unwrap());
}
