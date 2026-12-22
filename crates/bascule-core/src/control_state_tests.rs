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
    ctx.login.lock().unwrap().status = "running".into();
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
    let (third, after) = waits.join().unwrap();
    assert_eq!(third["active"], "b");
    assert!(after < Duration::from_secs(10), "{after:?}");
    let _ = std::fs::remove_dir_all(ctx.paths.state.parent().unwrap());
}

#[test]
fn demo_mode_hides_the_addresses_of_the_journal_and_of_a_sign_in() {
    let ctx = endpoint("demo", json!({"settings": {"hide_emails": true}}));
    log(
        &ctx.paths,
        "accounts.imported",
        json!({"email": "someone@example.com"}),
    );
    {
        let mut l = ctx.login.lock().unwrap();
        l.lines = vec!["Logged in as someone@example.com".into()];
        l.message = Some("someone@example.com was refused".into());
    }
    for method in ["journal", "state"] {
        let v = dispatch(&ctx, method, &json!({})).unwrap().to_string();
        assert!(
            !v.contains("someone@") && v.contains("s•••@"),
            "{method}: {v}"
        );
    }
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
