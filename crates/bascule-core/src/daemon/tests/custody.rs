//! The sign-ins in their places: a switch that waits for Claude Code, two in a row, a restart in the
//! middle, a new sign-in that nobody moved in.

use super::*;
use crate::daemon::notices::Why;
use crate::daemon::rules::Moved;
#[cfg(unix)]
use crate::engine::Trust;
use crate::store::{sim, Step};

fn token(slot: &crate::store::Slot) -> String {
    let o = slot.oauth().unwrap();
    o.and_then(|o| o["refreshToken"].as_str().map(str::to_string))
        .unwrap_or_default()
}

/// Claude Code's place, then the vault entries of perso and pro.
fn places(d: &Daemon) -> [String; 3] {
    [
        token(&d.paths.main),
        token(&d.paths.account_slot("perso")),
        token(&d.paths.account_slot("pro")),
    ]
}

/// The service started again on the same folders, with nothing kept in memory.
fn restarted(old: &Daemon) -> Daemon {
    let (_tx, rx) = std::sync::mpsc::channel();
    let mut d = Daemon::new(
        old.paths.clone(),
        old.list.clone(),
        old.settings.clone(),
        false,
        Arc::new(Mutex::new(json!({}))),
        rx,
    );
    d.custody_tick();
    d.handle(Cmd::Restate);
    d
}

fn named(d: &Daemon, email: &str) {
    let object = json!({"emailAddress": email});
    d.paths.main.set_account(Some(&object)).unwrap();
}

#[test]
fn a_switch_claude_code_holds_up_goes_on_by_itself_and_answers_then() {
    let (mut d, _t) = daemon("held", false);
    d.held_switch = None;
    // Claude Code is renewing the active account's token.
    let lock = d.paths.main.dir.join(".oauth_refresh.lock");
    std::fs::create_dir(&lock).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    // As after the first try, which waits longer.
    d.hold_switch("pro", &Why::Manual, true, "test");
    d.handle(Cmd::Switch {
        to: "pro".into(),
        follow: None,
        reply: tx,
    });
    assert!(rx.try_recv().is_err(), "no answer yet");
    d.held_switch_tick();
    assert!(rx.try_recv().is_err());
    assert_eq!(places(&d), ["RT-perso", "", "RT-pro"], "nothing moved");
    assert_eq!(events_of(&d, "switch.waits").len(), 1, "said once");
    assert!(events_of(&d, "switch.failed").is_empty());
    std::fs::remove_dir(&lock).unwrap();
    d.held_switch_tick();
    assert_eq!(rx.try_recv().unwrap().unwrap()["to"], "pro");
    assert_eq!(places(&d), ["RT-pro", "RT-perso", ""]);
    assert!(d.held_switch.is_none());
}

#[test]
fn all_who_ask_for_a_switch_that_waits_hear_how_it_ends() {
    let (mut d, _t) = daemon("held-twice", false);
    let lock = d.paths.main.dir.join(".oauth_refresh.lock");
    std::fs::create_dir(&lock).unwrap();
    d.hold_switch("pro", &Why::Manual, true, "test");
    let ask = |d: &mut Daemon| {
        let (tx, rx) = std::sync::mpsc::channel();
        d.handle(Cmd::Switch {
            to: "pro".into(),
            follow: None,
            reply: tx,
        });
        rx
    };
    let (first, second) = (ask(&mut d), ask(&mut d));
    std::fs::remove_dir(&lock).unwrap();
    d.held_switch_tick();
    assert_eq!(first.try_recv().unwrap().unwrap()["to"], "pro");
    assert_eq!(second.try_recv().unwrap().unwrap()["to"], "pro");
}

/// Claude Code is renewing the token of the account a limit goes to, and it lasts: the sessions do not
/// wait for it when another account has room.
#[test]
fn sessions_at_a_limit_go_to_another_account_than_one_that_stays_held() {
    let (mut d, _t) = daemon("held-target", false);
    let lock = renews(&d, "pro");
    let limit = Why::Limit {
        source: None,
        claim: None,
        windows: vec!["five_hour".into()],
    };
    let lasts = |d: &mut Daemon| waited(d, 11);
    let view = |d: &Daemon| {
        d.publish();
        d.shared.lock().unwrap()["switching"].clone()
    };
    hello(&d, "s1", true);
    d.mod_tick();
    d.sessions.get_mut("s1").unwrap().status = "waiting".into();
    d.mark_exhausted("perso", vec!["five_hour".into()], now_ms() + 3_600_000);
    d.hold_switch("pro", &limit, false, "test");
    d.held_switch_tick();
    d.held_switch.as_mut().unwrap().since = Instant::now();
    assert!(view(&d).is_null(), "a second or two is nothing to say");
    // Nobody else has room: it goes on waiting, and says for what, once.
    lasts(&mut d);
    lasts(&mut d);
    let v = view(&d);
    assert_eq!(v["to"], "pro");
    let text = v["text"].as_str().unwrap();
    assert!(text.contains("renewing") && text.contains("pro@example.com"));
    assert_eq!(d.told.borrow().len(), 1);
    assert!(events_of(&d, "switch.failed").is_empty() && events_of(&d, "all_exhausted").is_empty());
    assert_eq!(places(&d), ["RT-perso", "", "RT-pro"]);
    // One has, but the person chose this one meanwhile.
    with_a_third(&mut d);
    d.hold_switch("pro", &Why::Manual, true, "test");
    lasts(&mut d);
    assert_eq!(d.switching_to(), Some("pro"));
    // Else it goes there.
    d.end_held_switch(Err("test".into()));
    d.hold_switch("pro", &limit, false, "test");
    lasts(&mut d);
    assert_eq!(d.active().as_deref(), Some("third"));
    assert_eq!(d.last_switch.as_ref().unwrap().reason, "limit: five_hour");
    assert!(d.held_switch.is_none() && view(&d).is_null());
    assert!(lock.exists(), "never taken from its holder");
    let said = d.told.borrow();
    assert!(said.iter().all(|n| !n.title.contains("could not")));
}

/// Nobody is signed in to Claude Code, and the account just signed in is being renewed: Claude Code uses it
/// once that is over, however long it lasts.
#[test]
fn a_first_sign_in_that_waits_is_never_dropped() {
    let (mut d, _t) = daemon("held-first", false);
    with_a_third(&mut d);
    d.paths.main.set_oauth(None).unwrap();
    d.paths.main.set_account(None).unwrap();
    d.handle(Cmd::Restate);
    d.rules.started = Some(Instant::now());
    d.rules.arrived = vec!["pro".into()];
    let lock = renews(&d, "pro");
    at_once(|| d.first_sign_in());
    for secs in [11, 101] {
        waited(&mut d, secs);
        at_once(|| d.accounts_tick());
        assert_eq!(d.switching_to(), Some("pro"), "{secs}");
    }
    std::fs::remove_dir(&lock).unwrap();
    d.held_switch_tick();
    assert_eq!(d.active().as_deref(), Some("pro"));
}

/// The folder of the account a switch goes to cannot be written. Windows says it as it says that another
/// program holds it: that is looked at before anybody hears that Claude Code is at work there.
#[test]
fn a_switch_does_not_wait_for_a_folder_nobody_can_write() {
    let (mut d, _t) = daemon("held-refused", false);
    renews(&d, "pro");
    hello(&d, "s1", true);
    d.mod_tick();
    d.sessions.get_mut("s1").unwrap().status = "waiting".into();
    d.hold_switch("pro", &Why::Return, false, "test");
    let refused = |s: Step| match s {
        Step::Write(_) => Err(std::io::ErrorKind::PermissionDenied.into()),
        _ => Ok(()),
    };
    waits_for(&mut d, 11);
    sim::run(refused, || d.held_switch_tick()).ok().unwrap();
    assert!(d.held_switch.is_none() && !d.obstacle.as_ref().unwrap().full);
    let said = d.told.borrow();
    assert!(said.len() == 1 && said[0].body.contains("cannot be written"));
}

#[test]
fn another_switch_takes_the_place_of_one_that_waits() {
    let (mut d, _t) = daemon("held2", false);
    d.hold_switch("pro", &Why::Return, false, "test");
    d.do_switch("pro", "manual", true).unwrap();
    d.hold_switch("perso", &Why::Return, false, "test");
    // Claude Code changed account by itself (a `/login`): what was asked is about the past.
    d.hold_switch("perso", &Why::Return, false, "test");
    d.paths.main.set_oauth(Some(&oauth("RT-perso-9"))).unwrap();
    named(&d, "perso@example.com");
    d.held_switch_tick();
    assert!(d.held_switch.is_none());
    assert_eq!(d.last_switch.as_ref().unwrap().to, "pro");
}

#[test]
fn a_newer_switch_cancels_the_rechecks_of_the_older_one() {
    let (mut d, _t) = daemon("recheck2", false);
    d.do_switch("pro", "wall: five_hour", false).unwrap();
    d.do_switch("perso", "manual", true).unwrap();
    assert!(d.rechecks.iter().all(|(_, n)| n == "perso"));
    // One of them already on its way changes nothing either.
    assert!(!vault::recheck_account(&d.paths, &d.list, "pro").unwrap());
    assert_eq!(d.active().as_deref(), Some("perso"));
}

#[test]
fn a_name_a_session_puts_back_never_counts_and_is_put_right() {
    let (mut d, _t) = daemon("name", false);
    d.do_switch("pro", "manual", true).unwrap();
    // The service restarts; later than any recheck a session writes the older name.
    let mut d = restarted(&d);
    named(&d, "perso@example.com");
    assert_eq!(d.active().as_deref(), Some("pro"));
    d.custody_tick();
    let still = d.paths.main.email();
    assert_eq!(
        still.as_deref(),
        Some("perso@example.com"),
        "a /login may be under way"
    );
    d.misnamed_at = Some(Instant::now() - Duration::from_secs(6));
    d.custody_tick();
    assert_eq!(d.paths.main.email().as_deref(), Some("pro@example.com"));
    assert_eq!(events_of(&d, "switch.account_rewritten").len(), 1);
    assert_eq!(places(&d), ["RT-pro", "RT-perso", ""]);
}

#[test]
fn an_account_goes_by_its_new_address() {
    let (mut d, _t) = daemon("address", false);
    let object = |email: &str| json!({"emailAddress": email, "accountUuid": "u-perso", "organizationUuid": "o-perso"});
    let main = d.paths.main.clone();
    main.set_account(Some(&object("perso@example.com")))
        .unwrap();
    d.custody_tick();
    // Changed at Anthropic; a session read the account again.
    main.set_account(Some(&object("new@example.com"))).unwrap();
    for _ in 0..2 {
        d.custody_at = None;
        d.custody_tick();
    }
    let list = AccountList::load(&d.paths.accounts_file()).unwrap();
    assert_eq!(list.by_name("perso").unwrap().email, "new@example.com");
    assert_eq!(list.accounts.len(), 2, "no second card");
    assert_eq!(events_of(&d, "accounts.email_changed").len(), 1);
    assert_eq!(published(&d, "perso")["label"], "new@example.com");
    // It is known by it, away from Claude Code's place too.
    d.do_switch("pro", "manual", true).unwrap();
    d.do_switch("perso", "manual", true).unwrap();
    assert_eq!(places(&d), ["RT-perso", "", "RT-pro"]);
    assert_eq!(main.email().as_deref(), Some("new@example.com"));
}

/// A session that knew the account before writes its former address back; or there is none.
#[test]
fn an_account_does_not_go_back_to_the_address_it_left() {
    let (mut d, _t) = daemon("address-back", false);
    let main = d.paths.main.clone();
    let says = |d: &mut Daemon, email: &str| {
        let object =
            json!({"emailAddress": email, "accountUuid": "u-perso", "organizationUuid": "o-perso"});
        main.set_account(Some(&object)).unwrap();
        d.custody_at = None;
        d.custody_tick();
        d.list.by_name("perso").unwrap().email.clone()
    };
    says(&mut d, "perso@example.com");
    for email in [
        "new@example.com",
        "perso@example.com",
        "",
        "new@example.com",
        "no address",
    ] {
        assert_eq!(says(&mut d, email), "new@example.com", "{email}");
    }
    assert_eq!(d.told.borrow().len(), 1);
    // It changed once more.
    assert_eq!(says(&mut d, "newer@example.com"), "newer@example.com");
}

/// pro's address changed at Anthropic, and it is signed in again: `claude auth login` left this.
fn signs_in_as_new(d: &Daemon, rt: &str) {
    signs_in(d, "pro", rt);
    let slot = d.paths.signin_slot("pro");
    slot.set_account(Some(&pro_as("new@example.com"))).unwrap();
}

fn pro_as(email: &str) -> Value {
    json!({"emailAddress": email, "accountUuid": "u-pro", "organizationUuid": "o-pro"})
}

/// The locks of a killed program are gone, as a few seconds after the next start.
fn without_locks(dir: &std::path::Path) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let path = e.path();
        match path.is_dir() {
            true if path.extension().is_some_and(|x| x == "lock") => {
                std::fs::remove_dir(&path).unwrap()
            }
            true => without_locks(&path),
            false => {}
        }
    }
}

/// The list has the new address before the tokens are put in place: whatever stops it in between, a kill or
/// a file that cannot be written, the account is never left under an address nobody has, and the next try
/// ends it.
#[test]
fn a_sign_in_under_a_new_address_is_never_put_where_nobody_knows_it() {
    use crate::daemon::signin::Then;
    let (mut cut, mut done) = (0, false);
    for step in 1..200 {
        for killed in [true, false] {
            let (mut d, t) = daemon(&format!("address-cut-{step}-{killed}"), false);
            let entry = d.paths.account_slot("pro");
            entry.set_account(Some(&pro_as("pro@example.com"))).unwrap();
            d.handle(Cmd::Restate);
            signs_in_as_new(&d, "RT-pro-2");
            let at = std::rc::Rc::new(std::cell::Cell::new(0));
            let n = at.clone();
            let hook = move |s: Step| {
                if matches!(s, Step::Write(_) | Step::Replace(_)) {
                    n.set(n.get() + 1);
                    if n.get() == step && killed {
                        sim::kill();
                    }
                    if n.get() == step {
                        return Err(std::io::ErrorKind::PermissionDenied.into());
                    }
                }
                Ok(())
            };
            let _ = sim::run(hook, || d.take_in("pro", Then::Nothing, None));
            done = at.get() < step;
            cut += u32::from(!done);
            // Later, with nothing in the way.
            let when = format!("{step}, killed: {killed}");
            without_locks(&t.0);
            let mut d = super::restarted(d);
            at_once(|| {
                for _ in 0..2 {
                    d.custody_at = None;
                    d.custody_tick();
                }
                d.take_in("pro", Then::Nothing, None);
                let listed = d.list.by_name("pro").unwrap().email.clone();
                assert_eq!(listed, "new@example.com", "{when}");
                assert_eq!(entry.email().unwrap(), listed, "{when}");
                d.do_switch("pro", "manual", true).expect(&when);
            });
            assert_eq!(places(&d), ["RT-pro-2", "RT-perso", ""], "{when}");
        }
        if done {
            break;
        }
    }
    assert!(done && cut > 6, "{cut}");
}

/// Another card has the new address already: the sign-in is refused in words, and the account goes on with
/// the one it had.
#[test]
fn a_new_address_another_account_has_is_refused() {
    let (mut d, _t) = daemon("address-taken", false);
    let entry = d.paths.account_slot("pro");
    entry.set_account(Some(&pro_as("pro@example.com"))).unwrap();
    d.list.add("new@example.com").unwrap();
    d.list.save(&d.paths.accounts_file()).unwrap();
    d.handle(Cmd::Restate);
    signs_in_as_new(&d, "RT-pro-2");
    d.take_in("pro", crate::daemon::signin::Then::Nothing, None);
    let said = &events_of(&d, "login.adopted")[0]["data"];
    let error = said["error"].as_str().unwrap();
    assert!(
        error.contains("is now new@example.com at Anthropic"),
        "{error}"
    );
    assert_eq!(d.list.by_name("pro").unwrap().email, "pro@example.com");
    // Not tried again for ever.
    assert!(!d.on_its_way("pro") && !d.paths.signin_slot("pro").dir.exists());
    d.do_switch("pro", "manual", true).unwrap();
    assert_eq!(places(&d), ["RT-pro", "RT-perso", ""]);
}

#[test]
fn a_switch_cut_halfway_is_put_right_at_the_next_start() {
    // An older version, stopped between the credentials and `.claude.json`.
    let (d, _t) = daemon("halfway", false);
    let perso = d.paths.account_slot("perso");
    perso.set_oauth(Some(&oauth("RT-perso"))).unwrap();
    d.paths.main.set_oauth(Some(&oauth("RT-pro"))).unwrap();
    let mut d = restarted(&d);
    assert_eq!(d.active().as_deref(), Some("pro"));
    assert_eq!(d.paths.main.email().as_deref(), Some("pro@example.com"));
    assert_eq!(places(&d), ["RT-pro", "RT-perso", ""]);
    assert_eq!(events_of(&d, "heal").len(), 1);
    d.do_switch("perso", "manual", true).unwrap();
    assert_eq!(places(&d), ["RT-perso", "", "RT-pro"]);
}

#[test]
fn a_sign_in_nobody_moved_in_reaches_claude_code() {
    // `bascule login` while the service runs, or a service stopped before it moved it.
    let (mut d, _t) = daemon("left", false);
    d.paths.main.set_oauth(Some(&ended())).unwrap();
    let entry = d.paths.account_slot("perso");
    entry.set_oauth(Some(&oauth("RT-perso-2"))).unwrap();
    named(&d, "perso@example.com");
    let object = json!({"emailAddress": "perso@example.com"});
    entry.set_account(Some(&object)).unwrap();
    d.custody_tick();
    assert_eq!(places(&d), ["RT-perso-2", "", "RT-pro"]);
    assert_eq!(d.accounts["perso"].state.place, Where::Active);
}

/// The person had the service work in another folder of Claude Code's: the account in use in the former one
/// stays there, which is said once, and the mod leaves it.
#[test]
fn the_account_left_in_another_folder_is_named() {
    let (mut d, _t) = daemon("folder", false);
    d.settings.auto_switch = false;
    d.accounts_tick();
    let former = d.paths.main.dir.clone();
    let mut paths = d.paths.clone();
    let new = former.with_file_name("other");
    paths.main = crate::store::Slot::config_dir(&new).files_only();
    let again = |mut d: Daemon, paths: &Paths| {
        d.remember();
        let (list, settings) = (d.list.clone(), d.settings.clone());
        let mut d = start(paths.clone(), list, settings);
        d.recall();
        d.start_accounts();
        d
    };
    let mut d = again(d, &paths);
    let said = d.told.borrow_mut().drain(..).collect::<Vec<_>>();
    assert_eq!(said.len(), 1);
    assert!(said[0].body.contains("perso@example.com stays signed in"));
    let event = &events_of(&d, "claude.folder")[0]["data"];
    assert_eq!(event["account"], "perso");
    let leaves = d.former.take().unwrap().claude_config;
    assert_eq!(leaves, Some(former));
    // Not at each start.
    let d = again(d, &paths);
    assert!(d.told.borrow().is_empty() && d.former.is_none());
}

/// A home folder whose name is no text: the state is made all the same.
#[cfg(target_os = "linux")]
#[test]
fn a_folder_whose_name_is_no_text_leaves_the_state_whole() {
    use std::os::unix::ffi::OsStringExt;
    let (mut d, _t) = daemon("no-text", false);
    let name = std::ffi::OsString::from_vec(b"jos\xe9".to_vec());
    let dir = d.paths.main.dir.with_file_name(name);
    std::fs::create_dir_all(&dir).unwrap();
    d.paths.main = crate::store::Slot::config_dir(&dir).files_only();
    let refused = |_: Step| Err(std::io::ErrorKind::PermissionDenied.into());
    assert!(sim::run(refused, || d.cannot_save()).ok().unwrap());
    d.publish();
    let state = d.shared.lock().unwrap().clone();
    assert!(state["claude_dir"].as_str().unwrap().contains("jos"));
    d.remember();
}

/// The disk is full: a limit moves nothing, no account is left out for it, the person hears it once, in
/// words, and everything goes on by itself once there is room.
#[test]
fn a_full_disk_is_no_accounts_fault() {
    let (mut d, _t) = daemon("disk", false);
    fn full<T>(f: impl FnOnce() -> T) -> T {
        let hook = |s: Step| match s {
            Step::Write(_) => Err(std::io::ErrorKind::StorageFull.into()),
            _ => Ok(()),
        };
        sim::run(hook, f).ok().unwrap()
    }
    for _ in 0..2 {
        let claim = Some("five_hour".to_string());
        let r = full(|| d.limit_report("test", claim, None, None).unwrap());
        assert_eq!(r["reason"], "failed", "{r}");
        assert!(r["error"]
            .as_str()
            .unwrap()
            .contains("nothing can be saved"));
        d.obstacle_at = Instant::now() - Duration::from_secs(6);
        full(|| d.obstacle_tick());
    }
    assert_eq!(places(&d), ["RT-perso", "", "RT-pro"]);
    assert_eq!(events_of(&d, "obstacle").len(), 1);
    assert_eq!(events_of(&d, "switch.failed").len(), 1, "not tried again");
    assert_eq!(d.told.borrow().len(), 1);
    d.publish();
    let text = d.shared.lock().unwrap()["obstacle"]["text"].clone();
    assert_eq!(json!(d.told.borrow()[0].body), text);
    assert!(text.as_str().unwrap().contains("is full"), "{text}");
    // Nor is a token asked for that could not be saved.
    let mut old = oauth("RT-pro");
    old["expiresAt"] = json!(now_ms() - 1);
    let pro = d.paths.account_slot("pro");
    pro.set_oauth(Some(&old)).unwrap();
    let e = full(|| vault::refresh(&pro, false, 0).unwrap_err());
    assert_eq!(crate::usage::error_kind(&format!("{e:#}")), "disk");
    pro.set_oauth(Some(&oauth("RT-pro"))).unwrap();
    d.obstacle_at = Instant::now() - Duration::from_secs(6);
    d.obstacle_tick();
    assert!(d.obstacle.is_none() && d.rules.look_again);
    assert_eq!(d.review(), Moved::To("pro".into()));
    d.publish();
    assert!(d.shared.lock().unwrap()["obstacle"].is_null());
}

#[test]
fn one_unreadable_entry_leaves_the_others_working() {
    let (mut d, _t) = daemon("unreadable", false);
    std::fs::write(&d.paths.account_slot("pro").creds, "{\"claudeAiOauth\": {").unwrap();
    d.handle(Cmd::Restate);
    d.read_at.clear();
    d.read_account("pro");
    assert!(d.read_at.contains_key("pro"), "not read again at each turn");
    assert!(events_of(&d, "error").is_empty());
    assert_eq!(d.accounts["perso"].state.place, Where::Active);
    assert_eq!(published(&d, "pro")["ended"], "unreadable");
}

/// What a locked keychain does on a Mac: the read fails, and says nothing of the sign-in.
#[cfg(unix)]
#[test]
fn a_sign_in_that_cannot_be_read_just_now_is_not_signed_out() {
    let (mut d, _t) = daemon("locked", false);
    let files = [
        d.paths.main.creds.clone(),
        d.paths.account_slot("pro").creds,
    ];
    // A folder in the file's place: it cannot be read, whoever asks (root too).
    for f in &files {
        std::fs::rename(f, f.with_extension("away")).unwrap();
        std::fs::create_dir(f).unwrap();
    }
    d.handle(Cmd::Restate);
    for n in ["perso", "pro"] {
        d.read_at.remove(n);
        d.read_account(n);
        assert!(d.read_at.contains_key(n));
    }
    d.settings.auto_switch = true;
    d.review();
    assert_eq!(d.accounts["perso"].state.place, Where::Active);
    assert_eq!(d.accounts["pro"].state.place, Where::Resting);
    assert_eq!(d.active().as_deref(), Some("perso"), "by its name");
    for f in &files {
        std::fs::remove_dir(f).unwrap();
        std::fs::rename(f.with_extension("away"), f).unwrap();
    }
    d.do_switch("pro", "manual", true).unwrap();
    assert_eq!(places(&d), ["RT-pro", "RT-perso", ""]);
}

/// The same with nothing known before: the service starts then (an update in the night). Nobody is asked to
/// sign in, and nothing is switched.
#[test]
fn a_service_that_starts_on_sign_ins_it_cannot_read_takes_none_for_ended() {
    let (d, _t) = daemon("locked-start", false);
    let files = [
        d.paths.main.creds.clone(),
        d.paths.account_slot("pro").creds,
    ];
    for f in &files {
        std::fs::rename(f, f.with_extension("away")).unwrap();
        std::fs::create_dir(f).unwrap();
    }
    let mut d = restarted(&d);
    d.settings.auto_switch = true;
    for n in ["perso", "pro"] {
        d.read_account(n);
    }
    d.review();
    d.renew_drive();
    for (n, place) in [("perso", "active"), ("pro", "resting")] {
        let a = published(&d, n);
        assert_eq!(a["place"], place);
        assert_eq!((&a["ended"], &a["renew"]), (&Value::Null, &Value::Null));
        let e = a["usage_error"].as_str().unwrap();
        assert!(e.starts_with("states: "), "{e}");
    }
    assert!(!d.candidate("pro", false).available);
    assert_eq!(d.active().as_deref(), Some("perso"));
    for f in &files {
        std::fs::remove_dir(f).unwrap();
        std::fs::rename(f.with_extension("away"), f).unwrap();
    }
    d.handle(Cmd::Restate);
    assert!(d.accounts.values().all(|v| v.state.error.is_none()));
    assert_eq!(places(&d), ["RT-perso", "", "RT-pro"]);
}

/// The best account cannot be read (an error of the disk, of the keychain): the next one is used.
#[cfg(unix)]
#[test]
fn an_account_that_cannot_be_read_leaves_its_turn_to_the_others() {
    let (mut d, _t) = daemon("unread", false);
    with_a_third(&mut d);
    let creds = d.paths.account_slot("pro").creds;
    std::fs::rename(&creds, creds.with_extension("away")).unwrap();
    std::fs::create_dir(&creds).unwrap();
    let limit = |d: &mut Daemon| {
        let claim = Some("five_hour".to_string());
        d.limit_report("test", claim, None, None).unwrap()
    };
    assert_eq!(limit(&mut d)["to"], "third");
    assert_eq!(d.accounts["pro"].state.place, Where::Resting, "still known");
    // Nobody else: it has room, and that is not said to be no account left.
    d.last_switch.as_mut().unwrap().at_ms -= 60_000;
    let r = limit(&mut d);
    assert_eq!(r["reason"], "failed", "{r}");
    assert!(events_of(&d, "all_exhausted").is_empty());
    // It can be read again: it counts again.
    std::fs::remove_dir(&creds).unwrap();
    std::fs::rename(creds.with_extension("away"), &creds).unwrap();
    d.handle(Cmd::Restate);
    d.last_switch.as_mut().unwrap().at_ms -= 60_000;
    assert_eq!(limit(&mut d)["to"], "pro");
}

/// `~/.claude.json` cannot be written and names another account: a new sign-in of the one in use still
/// reaches Claude Code, and what is in the way is said once.
#[cfg(unix)]
#[test]
fn a_name_that_cannot_be_written_holds_nothing_else() {
    let (mut d, _t) = daemon("unnamed", false);
    let conf = d.paths.main.conf.clone();
    let real = conf.with_extension("dotfiles");
    std::fs::rename(&conf, &real).unwrap();
    std::os::unix::fs::symlink(&real, &conf).unwrap();
    d.do_switch("pro", "manual", true).unwrap();
    assert_eq!(d.paths.main.email().as_deref(), Some("perso@example.com"));
    let mut new = oauth("RT-pro-2");
    new["refreshTokenExpiresAt"] = json!(4102444800000_i64 + 20 * 86_400_000);
    d.paths.account_slot("pro").set_oauth(Some(&new)).unwrap();
    for _ in 0..2 {
        d.custody_at = None;
        d.custody_tick();
    }
    assert_eq!(places(&d), ["RT-pro-2", "RT-perso", ""]);
    assert_eq!(d.active().as_deref(), Some("pro"));
    let said = events_of(&d, "error");
    assert!(said.len() == 1 && said[0]["data"]["where"] == "custody");
}

/// `~/.claude.json` is empty just now (a computer that stopped while it was written): the next session
/// that saves anything writes it whole again, and the switch waits for that.
#[test]
fn a_switch_waits_for_a_config_that_is_empty_just_now() {
    let (mut d, _t) = daemon("emptied", false);
    d.custody_tick();
    let conf = d.paths.main.conf.clone();
    let text = std::fs::read(&conf).unwrap();
    std::fs::write(&conf, "").unwrap();
    let claim = Some("five_hour".to_string());
    let r = d.limit_report("test", claim, None, None).unwrap();
    assert_eq!(r["reason"], "switching");
    assert_eq!(places(&d), ["RT-perso", "", "RT-pro"]);
    std::fs::write(&conf, text).unwrap();
    d.held_switch_tick();
    assert_eq!(places(&d), ["RT-pro", "RT-perso", ""]);
}

/// `~/.claude.json` is a link (dotfiles in a repository): Claude Code's approvals cannot be written
/// there, and without them a switch stops every open session on a question.
#[cfg(unix)]
#[test]
fn a_switch_that_would_stop_every_session_touches_nothing() {
    let (mut d, _t) = daemon("linked", false);
    let who = |n: &str| {
        json!({"emailAddress": format!("{n}@example.com"), "accountUuid": format!("u-{n}"),
            "organizationUuid": format!("o-{n}")})
    };
    d.paths.main.set_account(Some(&who("perso"))).unwrap();
    let pro = d.paths.account_slot("pro");
    pro.set_account(Some(&who("pro"))).unwrap();
    let conf = d.paths.main.conf.clone();
    let real = conf.with_extension("dotfiles");
    let link = || {
        std::fs::rename(&conf, &real).unwrap();
        std::os::unix::fs::symlink(&real, &conf).unwrap();
    };
    link();
    let e = d.do_switch("pro", "manual", true).unwrap_err();
    let e = format!("{e:#}");
    assert!(
        e.contains("symlink") && e.contains("nothing was changed"),
        "{e}"
    );
    assert_eq!(places(&d), ["RT-perso", "", "RT-pro"]);
    assert_eq!(events_of(&d, "switch.failed").len(), 1);
    assert_eq!(d.active().as_deref(), Some("perso"));
    let over = Why::Over(vec![("five_hour".into(), 96.0)]);
    let near = d.take("pro", &over, false, Trust::Fresh);
    assert!(near.is_err() && events_of(&d, "switch.failed").len() == 2);
    assert_eq!(places(&d), ["RT-perso", "", "RT-pro"]);
    // At a limit they are stopped already: it is made, and says that each session asks.
    let claim = Some("five_hour".to_string());
    let r = d.limit_report("test", claim, None, None).unwrap();
    assert_eq!(r["to"], "pro");
    assert_eq!(places(&d), ["RT-pro", "RT-perso", ""]);
    let said = &events_of(&d, "switch")[0]["data"];
    assert!(said["approvals_error"]
        .as_str()
        .unwrap()
        .contains("symlink"));
    d.exhausted.clear();
    let back = d.do_switch("perso", "limit: five_hour", false);
    assert!(back.is_ok() && places(&d) == ["RT-perso", "", "RT-pro"]);
    // A plain file again: it works. Linked once more, with the answers in it: it goes on working.
    std::fs::rename(&real, &conf).unwrap();
    d.do_switch("pro", "manual", true).unwrap();
    assert_eq!(places(&d), ["RT-pro", "RT-perso", ""]);
    link();
    d.do_switch("perso", "manual", true).unwrap();
    assert_eq!(places(&d), ["RT-perso", "", "RT-pro"]);
    assert_eq!(d.active().as_deref(), Some("perso"));
    assert!(
        conf.symlink_metadata().unwrap().is_symlink(),
        "never replaced"
    );
}
