//! The service itself: a panic costs one step, the reads never hold the loop, files that were lost
//! come back, a clock set back stops no timer.

use super::*;
use crate::daemon::reads::{Job, Read};
use crate::daemon::rules::Moved;
use crate::kept;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::channel;

/// `d` started again on the same folders: nothing kept in memory, nothing read over the network.
fn restarted(d: &Daemon) -> Daemon {
    let (_tx, rx) = std::sync::mpsc::channel();
    let shared = Arc::new(Mutex::new(json!({})));
    let list = kept::accounts(&d.paths, &AccountList::default()).value;
    let settings = kept::settings(&d.paths, None).value;
    let mut new = Daemon::new(d.paths.clone(), list, settings, true, shared, rx);
    new.settings.notify = false;
    new
}

/// How long each account's read takes here, and what it brings (no network).
fn reads(
    d: &mut Daemon,
    slow_ms: u64,
    usage: fn(&str) -> Result<Usage, String>,
) -> Arc<AtomicUsize> {
    let n = Arc::new(AtomicUsize::new(0));
    let count = n.clone();
    d.backoff.clear();
    d.reader.how = Arc::new(move |job: &Job| {
        count.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(slow_ms));
        let r = usage(job.name());
        Read::made(job, r)
    });
    n
}

fn room(_: &str) -> Result<Usage, String> {
    Ok(usage(&[("five_hour", 5.0), ("seven_day", 5.0)]))
}

#[test]
fn a_panic_costs_its_step_and_is_tried_again_later() {
    let (mut d, _t) = daemon("panic", false);
    let ran = Arc::new(AtomicUsize::new(0));
    let fails = |d: &mut Daemon| {
        let ran = ran.clone();
        d.step("reads", move |d| {
            ran.fetch_add(1, Ordering::SeqCst);
            // It holds a lock everybody needs.
            let _hub = d.web.lock().unwrap();
            panic!("a bug");
        });
    };
    fails(&mut d);
    // The next turns leave it out, and do the rest.
    fails(&mut d);
    let mut other = false;
    d.step("state", |d| {
        d.publish();
        other = true;
    });
    assert!(other);
    assert_eq!(ran.load(Ordering::SeqCst), 1);
    assert_eq!(d.shared.lock().unwrap()["active"], "perso");
    let (times, again) = d.failing["reads"];
    assert_eq!(times, 1);
    assert!(again > Instant::now() + Duration::from_secs(50));
    // A minute later, then later and later; once it works, as if nothing had happened.
    d.failing.get_mut("reads").unwrap().1 = Instant::now();
    fails(&mut d);
    let (times, again) = d.failing["reads"];
    assert_eq!((times, ran.load(Ordering::SeqCst)), (2, 2));
    assert!(again > Instant::now() + Duration::from_secs(240));
    // The person is told at the third one in a row, once.
    for told in [1, 1] {
        d.failing.get_mut("reads").unwrap().1 = Instant::now();
        fails(&mut d);
        assert_eq!(events_of(&d, "step.failing").len(), told);
    }
    d.failing.get_mut("reads").unwrap().1 = Instant::now();
    d.step("reads", |_| {});
    assert!(d.failing.is_empty());
}

/// A person asked for a switch and was told that nothing was done: the loop, when it comes to it,
/// does nothing. One that is still waited for is carried out.
#[test]
fn what_was_given_up_is_not_carried_out() {
    let (mut d, _t) = daemon("given-up", false);
    let mut asked = |give_up: bool| {
        let (reply, answer) = std::sync::mpsc::channel();
        let wish = Arc::new(crate::daemon::Wish::default());
        assert!(!give_up || wish.give_up());
        let to = "pro".to_string();
        let follow = None;
        let switch = Cmd::Switch { to, follow, reply };
        d.command(Cmd::Asked(Box::new(switch), wish));
        (d.active(), answer.try_recv().is_ok())
    };
    assert_eq!(asked(true), (Some("perso".into()), false));
    assert_eq!(asked(false), (Some("pro".into()), true));
    assert_eq!(events_of(&d, "request.dropped").len(), 1);
}

/// One turn of the loop, as the service runs it, observing only: else its start runs the `claude` of
/// whoever runs the tests.
fn turn_of(d: &mut Daemon) {
    let (_open, rx) = std::sync::mpsc::channel();
    d.rx = rx;
    let turns = std::cell::Cell::new(0);
    let acts = !std::mem::replace(&mut d.observe_only, true);
    d.run(&|| turns.replace(turns.get() + 1) > 0).unwrap();
    d.observe_only = !acts;
}

/// Somebody writes the settings by hand: `cat new > config.toml` empties the file, then fills it. The
/// loop looks in between: it keeps what it has, and does not write over what is coming.
#[test]
fn a_file_being_written_by_hand_is_left_alone() {
    let (mut d, _t) = daemon("by-hand", false);
    let (settings, list) = (d.paths.settings_file(), d.paths.accounts_file());
    d.settings.save(&settings).unwrap();
    d.list.save(&list).unwrap();
    d.reload_settings();
    let names = |d: &Daemon| d.list.accounts.len();
    for file in [&settings, &list] {
        std::fs::write(file, "").unwrap();
    }
    d.reload_settings();
    assert!(d.settings.auto_switch && names(&d) == 2);
    for file in [&settings, &list] {
        assert_eq!(std::fs::read_to_string(file).unwrap(), "", "written over");
    }
    std::fs::write(&settings, "auto_switch = false\nnotify = false\n").unwrap();
    let three = "[[account]]\nname = \"perso\"\nemail = \"perso@example.com\"\n";
    std::fs::write(&list, three).unwrap();
    d.reload_settings();
    assert!(!d.settings.auto_switch, "what was written counts");
    assert_eq!(names(&d), 1);
    // Still empty ten seconds later: lost, and written again.
    for file in [&settings, &list] {
        std::fs::write(file, "").unwrap();
    }
    d.reload_settings();
    let before = Instant::now() - kept::LEFT;
    (d.settings_gone, d.list_gone) = (Some(before), Some(before));
    d.reload_settings();
    assert!(!d.settings.auto_switch);
    let saved = Settings::load(&settings).unwrap();
    assert!(!saved.auto_switch);
    assert_eq!(AccountList::load(&list).unwrap().accounts.len(), 1);
    assert_eq!(events_of(&d, "settings.rebuilt").len(), 1);
    assert_eq!(events_of(&d, "accounts.rebuilt").len(), 1);
}

/// The loop itself looks at its files at each turn (an account added by hand is there), and at the
/// computer's clock.
#[test]
fn a_turn_takes_what_was_written_by_hand() {
    let (mut d, _t) = daemon("turn", false);
    d.clock = crate::daemon::turns::Clock::new(now_ms() + 3_600_000);
    d.settings.save(&d.paths.settings_file()).unwrap();
    d.reload_settings();
    let more = "[[account]]\nname = \"perso\"\nemail = \"perso@example.com\"\n\
                [[account]]\nname = \"third\"\nemail = \"third@example.com\"\n";
    std::fs::write(d.paths.accounts_file(), more).unwrap();
    reads(&mut d, 0, room);
    turn_of(&mut d);
    let names: Vec<&str> = d.list.accounts.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["perso", "third"]);
    assert_eq!(events_of(&d, "clock.set").len(), 1);
    assert_eq!(events_of(&d, "daemon.stop").len(), 1);
}

/// Let the reads under way end, as the loop's turns do.
fn let_reads_end(d: &mut Daemon) {
    let until = Instant::now() + Duration::from_secs(20);
    while !d.reader.is_quiet() {
        assert!(Instant::now() < until, "the reads never end");
        d.take_reads();
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn percent(d: &Daemon, name: &str, window: &str) -> f64 {
    d.usage_of(name).unwrap().window(window).unwrap().percent
}

#[test]
fn a_read_that_panics_is_a_failed_one() {
    let (mut d, _t) = daemon("read-panic", false);
    d.backoff.clear();
    d.reader.how = Arc::new(|_: &Job| panic!("a bug in a read"));
    let (reply, answer) = std::sync::mpsc::channel();
    d.handle(Cmd::Reread { reply });
    assert!(answer.try_recv().is_err(), "answered before they end");
    let_reads_end(&mut d);
    assert!(answer.recv().unwrap().is_ok());
    let error = d.accounts["pro"].usage_error.clone().unwrap();
    assert!(error.contains("error of its own"), "{error}");
    // Its last numbers stay, and it is read again soon.
    assert_eq!(percent(&d, "pro", "five_hour"), 10.0);
    assert!(d.retry_at.contains_key("pro"));
}

/// An account whose read takes a minute (a token to renew, a dead network) holds nobody.
#[test]
fn slow_reads_do_not_hold_the_loop() {
    let (mut d, _t) = daemon("slow", false);
    let n = reads(&mut d, 0, room);
    let (gate, made) = (Gate::default(), d.reader.how.clone());
    let g = gate.clone();
    d.reader.how = Arc::new(move |job: &Job| {
        g.pass();
        made(job)
    });
    let start = Instant::now();
    // Asked again and again: one read at a time for an account.
    for _ in 0..10 {
        d.read_due(true);
    }
    let took = start.elapsed();
    assert!(took < Duration::from_secs(20), "{took:?}");
    assert_eq!(percent(&d, "pro", "five_hour"), 10.0);
    gate.open();
    let_reads_end(&mut d);
    assert_eq!(n.load(Ordering::SeqCst), 2);
    assert_eq!(percent(&d, "pro", "five_hour"), 5.0);
    assert_eq!(percent(&d, "perso", "five_hour"), 5.0);
}

/// A switch chooses with the numbers known: only the account it takes is looked at first.
#[test]
fn a_switch_looks_at_the_account_it_takes_only() {
    let (mut d, _t) = daemon("chosen", false);
    d.list.add("third@example.com").unwrap();
    d.list.save(&d.paths.accounts_file()).unwrap();
    let slot = d.paths.account_slot("third");
    slot.set_oauth(Some(&oauth("RT-third"))).unwrap();
    slot.set_account(Some(&json!({"emailAddress": "third@example.com"})))
        .unwrap();
    d.handle(Cmd::Restate);
    let full = usage(&[("five_hour", 100.0), ("seven_day", 100.0)]);
    d.accounts.get_mut("perso").unwrap().usage = Some(full.clone());
    d.accounts.get_mut("third").unwrap().usage = Some(full);
    let n = reads(&mut d, 0, room);
    // All of them old.
    d.read_at.clear();
    for v in d.accounts.values_mut() {
        v.usage.as_mut().unwrap().fetched_at -= 10 * 60_000;
    }
    assert_eq!(d.review(), Moved::To("pro".into()));
    assert_eq!(d.active().as_deref(), Some("pro"));
    assert_eq!(n.load(Ordering::SeqCst), 1);
}

/// Before a limit, only known numbers count, and the others' come late: they are looked at when they
/// come, not at the next regular read.
#[test]
fn numbers_that_come_late_still_find_an_account() {
    let (mut d, _t) = daemon("late", false);
    d.accounts.get_mut("pro").unwrap().usage = None;
    let near = usage(&[("five_hour", 96.0), ("seven_day", 20.0)]);
    d.accounts.get_mut("perso").unwrap().usage = Some(near);
    d.read_at.remove("pro");
    let go = Arc::new(AtomicBool::new(false));
    let wait = go.clone();
    d.backoff.clear();
    d.reader.how = Arc::new(move |job: &Job| {
        while !wait.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
        }
        Read::made(job, room(""))
    });
    d.reader.patience = Duration::from_millis(200);
    d.accounts_tick();
    assert_eq!(d.review(), Moved::Stays);
    assert_eq!(d.active().as_deref(), Some("perso"));
    go.store(true, Ordering::SeqCst);
    let until = Instant::now() + Duration::from_secs(20);
    while d.active().as_deref() != Some("pro") {
        assert!(Instant::now() < until, "the switch never comes");
        d.accounts_tick();
        std::thread::sleep(Duration::from_millis(20));
    }
    let reason = &d.last_switch.as_ref().unwrap().reason;
    assert_eq!(reason, "anticipate: five_hour 96%");
}

/// Claude Code is renewing the token of the account asked for: moved now, the new token would land
/// in the place it left.
#[test]
fn a_switch_waits_for_the_token_being_renewed() {
    let (mut d, _t) = daemon("renewing", false);
    d.backoff.clear();
    let slot = d.paths.account_slot("pro");
    d.reader.how = Arc::new(move |job: &Job| {
        job.renewing(true);
        std::thread::sleep(Duration::from_millis(600));
        slot.set_oauth(Some(&oauth("RT-pro-2"))).unwrap();
        job.renewing(false);
        Read::made(job, room(""))
    });
    d.reader.patience = Duration::from_millis(50);
    d.read_account("pro");
    let (tx, rx) = std::sync::mpsc::channel();
    d.handle(Cmd::Switch {
        to: "pro".into(),
        follow: None,
        reply: tx,
    });
    rx.recv().unwrap().unwrap();
    let here = d.paths.main.oauth().unwrap().unwrap();
    assert_eq!(here["refreshToken"], "RT-pro-2");
}

/// One dead network, one try: the other accounts wait as long as the first.
#[test]
fn a_dead_network_is_tried_once() {
    let (mut d, _t) = daemon("dead", false);
    for i in 0..4 {
        d.list.add(&format!("more{i}@example.com")).unwrap();
    }
    let n = reads(&mut d, 0, |_| {
        Err(format!("{}: no route", crate::usage::NO_ANSWER))
    });
    d.read_due(true);
    let_reads_end(&mut d);
    // The two lanes that had begun.
    assert!(
        n.load(Ordering::SeqCst) <= 2,
        "{}",
        n.load(Ordering::SeqCst)
    );
    assert_eq!(d.retry_at.len(), 6);
    d.read_due(false);
    assert!(d.reader.is_quiet(), "read again at once");
}

#[test]
fn a_wait_past_what_a_clock_holds_is_an_hour() {
    let (mut d, _t) = daemon("wait-long", false);
    reads(&mut d, 0, |_| {
        Err(format!("usage: HTTP 429, retry after {}s", u64::MAX))
    });
    d.read_account("pro");
    let wait = d.backoff["pro"].duration_since(Instant::now());
    assert!(wait <= Duration::from_secs(3_600) && wait > Duration::from_secs(3_500));
}

/// `accounts.toml` was cut to nothing (a power cut) while the service was down, or runs.
#[test]
fn a_lost_account_list_comes_back() {
    let (d, _t) = daemon("lost-list", false);
    d.publish();
    std::fs::write(d.paths.accounts_file(), "").unwrap();
    let mut d = restarted(&d);
    d.run(&|| true).unwrap();
    let names =
        |d: &Daemon| -> Vec<String> { d.list.accounts.iter().map(|a| a.name.clone()).collect() };
    assert_eq!(names(&d), ["perso", "pro"]);
    std::fs::write(d.paths.accounts_file(), "[[account").unwrap();
    d.reload_settings();
    assert_eq!(names(&d), ["perso", "pro"]);
    assert_eq!(events_of(&d, "accounts.rebuilt").len(), 1);
    let saved = AccountList::load(&d.paths.accounts_file()).unwrap();
    assert_eq!(saved.accounts.len(), 2);
}

/// The automatic switch was paused, and `config.toml` is lost: it stays paused.
#[test]
fn a_lost_settings_file_undoes_no_pause() {
    let (mut d, _t) = daemon("lost-settings", false);
    d.settings.auto_switch = false;
    d.settings.save(&d.paths.settings_file()).unwrap();
    d.publish();
    for text in ["", "auto_switch = yes\nnotify = false\n"] {
        std::fs::write(d.paths.settings_file(), text).unwrap();
        d.settings_seen = None;
        d.settings_gone = Some(Instant::now() - kept::LEFT);
        d.reload_settings();
        assert!(!d.settings.auto_switch, "{text:?}");
    }
    assert_eq!(events_of(&d, "settings.rebuilt").len(), 1);
    let e = events_of(&d, "error");
    assert_eq!((e.len(), &e[0]["data"]["where"]), (1, &json!("settings")));
    // The next start has nothing else to go by than the last state.
    std::fs::remove_file(d.paths.settings_file()).unwrap();
    assert!(!restarted(&d).settings.auto_switch);
}

/// A service that starts knows what the one before had read: the window shows it, and a limit in the
/// first seconds finds an account.
#[test]
fn a_start_remembers_what_was_read() {
    let (mut d, _t) = daemon("remember", false);
    let paths = d.paths.clone();
    d.web.lock().unwrap().keep_cic(&paths, |k| {
        k.sign_in_told.insert("pro".into());
    });
    d.publish_last();
    let mut new = restarted(&d);
    new.begin();
    new.observe_only = false;
    new.recall();
    let told = new.web.lock().unwrap().cic.sign_in_told.clone();
    assert!(told.contains("pro"), "asked again");
    assert_eq!(new.accounts["pro"].state.place, Where::Resting);
    assert_eq!(
        new.usage_of("pro")
            .unwrap()
            .window("seven_day")
            .unwrap()
            .percent,
        20.0
    );
    assert_eq!(published(&new, "pro")["place"], "resting");
    // Not what is over by now.
    let mut old = d.accounts["pro"].usage.clone().unwrap();
    old.fetched_at -= 8 * 86_400_000;
    let mut last = d.shared.lock().unwrap().clone();
    for a in last["accounts"].as_array_mut().unwrap() {
        a["usage"] = json!(old);
    }
    crate::kept::write_cache(&d.paths.snapshot_file(), &last).unwrap();
    let mut new = restarted(&d);
    new.begin();
    assert!(new.usage_of("pro").is_none());
}

/// A Mac's keychain locks itself, and is opened again.
#[test]
fn a_locked_keychain_is_said_once() {
    let (mut d, _t) = daemon("keychain", false);
    for locked in [false, true, true, true, false, false, true] {
        d.look_at_keychain(locked);
    }
    let said = events_of(&d, "keychain");
    let said: Vec<bool> = said.iter().map(|e| e["data"]["locked"] == true).collect();
    assert_eq!(said, [true, false, true]);
}

/// The computer's clock was an hour ahead at the start, and the network puts it right: every « at
/// least a minute since » would else hold for an hour.
#[test]
fn a_clock_set_back_an_hour_stops_no_timer() {
    let (mut d, _t) = daemon("clock", false);
    let ahead = now_ms() + 3_600_000;
    d.clock = crate::daemon::turns::Clock::new(ahead);
    d.last_switch = Some(SwitchInfo {
        at_ms: ahead - 1000,
        from: Some("pro".into()),
        to: "perso".into(),
        reason: "test".into(),
        manual: false,
    });
    let mut p = crate::cic::Pending::new("pro", ahead);
    p.waits(crate::cic::Wait::Offline, ahead);
    d.web.lock().unwrap().web_pending = Some(p);
    d.mark_exhausted("pro", vec!["model:Fable".into()], ahead + 86_400_000);
    let e = d.exhausted.get_mut("pro").unwrap();
    e.ends.get_mut("model:Fable").unwrap().at_ms = ahead - 1000;
    d.look_at_clock();
    let near = |t: i64, off: i64| (t - (now_ms() + off)).abs() < 5_000;
    assert_eq!(events_of(&d, "clock.set").len(), 1);
    assert!(near(d.last_switch.as_ref().unwrap().at_ms, -1000));
    let next = d.web.lock().unwrap().web_pending.as_ref().unwrap().next_ms;
    assert!(near(next.unwrap(), 0), "what the browser owes is tried now");
    assert!(near(d.exhausted["pro"].ends["model:Fable"].at_ms, -1000));
    // Nothing more to put right.
    d.look_at_clock();
    assert_eq!(events_of(&d, "clock.set").len(), 1);
    // A limit now is a new one, not one of before the switch.
    d.last_switch.as_mut().unwrap().at_ms -= 60_000;
    hello(&d, "s1", true);
    d.mod_tick();
    assert_eq!(limit(&mut d, "s1", now_ms())["to"], "pro");
}

/// The snapshot follows changes, not seconds.
#[test]
fn the_snapshot_is_written_when_something_changed() {
    let (mut d, _t) = daemon("snapshot", false);
    let read = |d: &Daemon| std::fs::read_to_string(d.paths.snapshot_file()).unwrap();
    d.publish();
    let one = read(&d);
    std::thread::sleep(Duration::from_millis(5));
    d.publish();
    assert_eq!(read(&d), one, "only the time changed");
    // Nor is a line of the journal a reason, however long it was: the state only says its size.
    let long_ago = || {
        let then = Instant::now().checked_sub(Duration::from_secs(31));
        d.saved.borrow_mut().as_mut().unwrap().0 = then.unwrap();
    };
    long_ago();
    d.publish();
    let one = read(&d);
    long_ago();
    log(&d.paths, "accounts.add", json!({"name": "new"}));
    std::thread::sleep(Duration::from_millis(5));
    d.publish();
    assert_eq!(read(&d), one, "only the journal grew");
    // The state itself is of now: it says that the loop turns.
    assert!(
        d.shared.lock().unwrap()["at"].as_i64()
            > serde_json::from_str::<Value>(&one).unwrap()["at"].as_i64()
    );
    // The person's settings do not wait: they are what a lost file is made again from.
    d.settings.auto_switch = false;
    d.publish();
    let one = read(&d);
    assert!(one.contains("\"auto_switch\":false"));
    d.last_switch = Some(SwitchInfo {
        at_ms: 1,
        from: None,
        to: "pro".into(),
        reason: "test".into(),
        manual: true,
    });
    d.publish();
    assert_eq!(read(&d), one, "half a minute apart");
    let before = Instant::now().checked_sub(Duration::from_secs(31));
    d.saved.borrow_mut().as_mut().unwrap().0 = before.unwrap();
    d.publish();
    assert_ne!(read(&d), one);
}

/// Neither Claude in Chrome's move nor a renewal starts while an update installs; what is owed is
/// still owed after it.
#[test]
fn an_update_under_way_starts_no_move() {
    let (mut d, _t) = daemon("upd-moves", false);
    d.settings.cic_follow = true;
    d.updates.lock().unwrap().installing = Some("9.9.9".into());
    {
        let mut hub = d.web.lock().unwrap();
        hub.seen_ms = now_ms();
        hub.a11y_state = "ready".into();
        hub.cic.used_ms = Some(now_ms());
    }
    d.web_follow("pro");
    d.cic_reconcile();
    let hub = d.web.lock().unwrap();
    assert!(hub.cic_flow.is_none());
    assert_eq!(hub.cic_pending.as_ref().unwrap().to, "pro");
    drop(hub);
    let (tx, rx) = channel();
    d.sit(Some("pro"), false, "test", Some(tx), now_ms());
    assert!(rx.recv().unwrap().unwrap_err().contains("update"));
    assert!(d.sitting.is_none() && !d.web.lock().unwrap().sitting);
    d.backoff.clear();
    d.read_at.clear();
    d.read_due(false);
    assert!(d.reader.is_quiet());
}

/// Three starts in a row that do not last give a version up: not those of a computer that hung, out of memory, say, a
/// few times in a row.
#[test]
fn a_computer_that_hangs_says_nothing_of_the_version() {
    let (d, _t) = daemon("hung", false);
    let file = d.paths.state.join("update-trial/trial.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let version = env!("CARGO_PKG_VERSION");
    let trial = json!({"version": version, "from": "0.0.1", "at_ms": now_ms(), "starts": 9});
    std::fs::write(&file, trial.to_string()).unwrap();
    let starts = |computer: bool| {
        gives_out(
            &d.paths,
            crate::alive::Lost {
                why: "loop.stuck",
                step: "sessions",
                silent: Duration::from_secs(900),
                computer,
            },
        );
        let t: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        t["starts"].as_u64()
    };
    assert_eq!(starts(false), Some(9));
    assert_eq!(starts(true), Some(8));
    let said = crate::observe::last_event(&d.paths, &["loop.stuck"]).unwrap();
    assert_eq!(
        (&said["data"]["s"], &said["data"]["computer"]),
        (&json!(900), &json!(true))
    );
    // Each time it is installed, the computer hangs: it may well be why.
    let more: Vec<_> = (0..6).map(|_| starts(true)).collect();
    assert_eq!(more, [7, 6, 5, 4, 4, 4].map(Some));
}
