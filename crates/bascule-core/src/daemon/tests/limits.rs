//! A usage limit stops a session: the switch, and what the session is told.

use super::*;

#[test]
fn a_limit_switches_and_the_mod_resumes_the_session() {
    let (mut d, _t) = daemon("switch", true);
    hello(&d, "s1", true);
    d.mod_tick();
    let at = now_ms();
    writes(&d, "s1", &[prompt("human", at - 100), refusal(at)]);
    let r = limit(&mut d, "s1", at);
    assert_eq!(r["switched"], true, "{r}");
    assert_eq!(r["to"], "pro");
    assert!(
        r["message"].as_str().unwrap().contains("pro@example.com"),
        "{r}"
    );
    // Claude Bascule takes the session on: the mod answers Claude Code's usage-limit menu
    // with the message, and says where Claude Code's own choices are.
    let menu = r["menu"].as_str().unwrap();
    assert!(menu.starts_with(r["message"].as_str().unwrap()), "{r}");
    assert!(menu.ends_with("/rate-limit-options."), "{r}");
    assert_eq!(d.active().as_deref(), Some("pro"));
    assert_eq!(d.exhausted["perso"].windows, vec!["five_hour".to_string()]);
    // The same limit reported twice changes nothing, as does a second report of the same stop
    // (no turn started since: the StopFailure hook and turn.complete both saw it).
    assert_eq!(limit(&mut d, "s1", at)["reason"], "duplicate");
    turn(&mut d);
    assert_eq!(events_of(&d, "session.limit").len(), 1);
    // Collected, then asked for through the mod (auto_send), once.
    assert_eq!(state(&mut d, "s1"), EntryState::Sending);
    let cmd = asked(&d, "s1");
    assert_eq!(cmd["text"], d.settings.resume_text());
    assert_eq!(cmd["at_ms"], at);
    turn(&mut d);
    assert_eq!(next(&d, "s1"), None);
    // The mod submits it and the turn starts.
    report(
        &d,
        json!({"kind": "resume", "session": "s1", "id": cmd["id"], "outcome": "sent"}),
    );
    turn(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Sent);
    let t = now_ms() + 1;
    writes(&d, "s1", &[prompt("plugin", t), answer(t + 50)]);
    listed(&mut d, "s1").looked_ms = 0;
    turn(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Resumed);
}

#[test]
fn headless_and_vanished_sessions_are_not_offered() {
    let (mut d, _t) = daemon("gone", true);
    hello(&d, "p1", false);
    hello(&d, "s1", true);
    d.mod_tick();
    let r = limit(&mut d, "p1", now_ms());
    // A headless run (claude -p) is not resumed; its limit still counts for the account.
    assert!(!d.resume.contains_key("p1"));
    assert_eq!(d.active().as_deref(), Some("pro"));
    assert_eq!(r["menu"], Value::Null, "{r}");
    // Stopped before the switch: the limit of the account Claude Bascule left.
    let before = d.last_switch.as_ref().unwrap().at_ms - 1;
    // A limit from a session the mod never introduced: handled, nothing to resume.
    let r = limit(&mut d, "unknown", before);
    assert!(!d.resume.contains_key("unknown"));
    assert_eq!(r["menu"], Value::Null, "{r}");
    // s1 stopped later, as a straggler of the old account: listed, no second switch, and
    // told where Claude Bascule went.
    let r = limit(&mut d, "s1", before);
    assert!(d.resume.contains_key("s1"));
    assert_eq!(listed(&mut d, "s1").account.as_deref(), Some("perso"));
    assert_eq!(r["reason"], "already_switched", "{r}");
    assert!(
        r["message"].as_str().unwrap().contains("pro@example.com"),
        "{r}"
    );
    assert!(r["menu"].as_str().is_some(), "{r}");
    assert_eq!(d.active().as_deref(), Some("pro"));
}

#[test]
fn with_automatic_switching_off_claude_codes_menu_stays() {
    let (mut d, _t) = daemon("auto-off", true);
    d.settings.switch_on_limit = false;
    hello(&d, "s1", true);
    d.mod_tick();
    let r = limit(&mut d, "s1", now_ms());
    assert_eq!(r["reason"], "auto_off", "{r}");
    assert_eq!(r["menu"], Value::Null, "{r}");
}

#[test]
fn a_limit_told_after_its_reset_marks_nothing() {
    let (mut d, _t) = daemon("told-late", true);
    let read = usage(&[("five_hour", 3.0), ("seven_day", 40.0)]);
    d.accounts.get_mut("perso").unwrap().usage = Some(read);
    let at = now_ms() - 7_200_000;
    // The service was away when it came, and the window has reset an hour ago.
    let stop = json!({"at_ms": at, "claim": "five_hour", "resets_at_ms": at + 3_600_000});
    stands(&d, "s1", json!({"turn_at_ms": at - 1, "stop": stop}));
    turn(&mut d);
    assert!(d.exhausted.is_empty());
    assert_eq!(d.active().as_deref(), Some("perso"));
    // Its account is there: Claude Code may be about to continue it.
    turn(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Pending);
}

#[test]
fn a_subagents_limit_moves_the_account_and_leaves_the_session_alone() {
    let (mut d, _t) = daemon("agent", true);
    stands(&d, "s1", json!({"status": "busy", "turn_end": null}));
    d.mod_tick();
    let (tx, rx) = std::sync::mpsc::channel();
    let at = now_ms();
    d.handle(Cmd::ModLimit {
        session: "s1".into(),
        agent: true,
        claim: Some("five_hour".into()),
        resets_at_ms: Some(at + 3_600_000),
        at_ms: at,
        reply: tx,
    });
    let r = rx.recv().unwrap().unwrap();
    assert_eq!(r["switched"], true, "{r}");
    // Claude Code opens its menu for it too.
    assert!(r["menu"].as_str().is_some(), "{r}");
    // The main loop finishes its work: nothing asks it to continue, now or at a later switch.
    stands(&d, "s1", json!({"turn_end": "answer"}));
    turn(&mut d);
    d.exhausted.clear();
    d.do_switch("perso", "anticipate: seven_day 95%", false)
        .unwrap();
    turn(&mut d);
    assert!(d.resume.is_empty());
    assert_eq!(next(&d, "s1"), None);
}

/// The stop of a session, with what Claude Code named and said.
fn stopped(d: &Daemon, id: &str, at: i64, claim: Option<&str>, resets: Option<i64>, more: Value) {
    let stop = json!({"at_ms": at, "claim": claim, "resets_at_ms": resets, "menu": true});
    let mut r = json!({"turn_at_ms": at - 100, "stop": stop});
    for (k, v) in more.as_object().unwrap() {
        r[k] = v.clone();
    }
    stands(d, id, r);
}

/// The reset of a window, as the account's own numbers have it.
fn resets(d: &mut Daemon, name: &str, window: &str, at_ms: i64) {
    let at = chrono::DateTime::from_timestamp_millis(at_ms).unwrap();
    let u = d.accounts.get_mut(name).unwrap().usage.as_mut().unwrap();
    let w = u.windows.iter_mut().find(|w| w.name == window).unwrap();
    w.resets_at = Some(at.to_rfc3339());
}

/// The API refuses at once: the mod's « sent » is told after the refusal. It is a try all the same, or
/// the message would go every 15 seconds without end.
#[test]
fn a_refusal_told_before_sent_is_a_try_too() {
    let (mut d, _t) = daemon("fast-refusal", true);
    numbers(&mut d, "perso", &[("five_hour", 40.0), ("seven_day", 20.0)]);
    let mut waits = vec![];
    for n in 0..6 {
        stopped(&d, "s1", now_ms() + n, None, None, json!({}));
        turn(&mut d);
        waits.push((listed(&mut d, "s1").ready_at_ms - now_ms() + 500) / 1000);
        listed(&mut d, "s1").ready_at_ms = 0;
        d.process_resume();
        asked(&d, "s1");
        std::thread::sleep(Duration::from_millis(3));
    }
    assert_eq!(waits, [15, 60, 300, 900, 1_800, 3_600]);
    // Then the person is told.
    told(&d);
    stopped(&d, "s1", now_ms() + 9, None, None, json!({}));
    turn(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Failed);
    assert_eq!(told(&d).len(), 1);
}

/// The person took another model (/model) since the last answer: the refusal names it.
#[test]
fn the_refusals_own_words_name_the_model() {
    for (tag, words, moves) in [
        ("fable", "You've hit your Fable limit · resets Dec 26", true),
        ("opus", "You've hit your Opus limit · resets Dec 26", false),
        ("none", "Server is temporarily limiting requests", false),
    ] {
        let (mut d, _t) = daemon(&format!("named-{tag}"), true);
        let fable = |used| [("five_hour", 10.0), ("model:Fable", used)];
        numbers(&mut d, "perso", &fable(100.0));
        numbers(&mut d, "pro", &fable(5.0));
        let at = now_ms();
        let opus = answer(at - 5_000);
        assert!(opus["message"]["model"].as_str().unwrap().contains("opus"));
        writes(&d, "abc", &[opus]);
        let mut stop = week(at);
        (stop["claim"], stop["resets_at_ms"]) = (Value::Null, Value::Null);
        stop["message"] = json!(words);
        let its = json!({"conversation": "abc", "turn_at_ms": at - 100, "stop": stop});
        stands(&d, "s1", its);
        turn(&mut d);
        let to = if moves { "pro" } else { "perso" };
        assert_eq!(d.active().as_deref(), Some(to), "{tag}: {:?}", d.exhausted);
        assert_eq!(d.exhausted.is_empty(), !moves, "{tag}");
    }
}

/// Two accounts whose week resets at the same minute: the second one is out just after the switch.
/// Its own numbers say whose limit it is.
#[cfg(unix)]
#[test]
fn two_accounts_that_reset_at_the_same_minute_are_told_apart() {
    let days = now_ms() + 3 * 86_400_000;
    for (tag, used, to) in [("its-own", 100.0, "third"), ("the-left-ones", 20.0, "pro")] {
        let (mut d, _t) = daemon(&format!("same-reset-{tag}"), true);
        with_a_third(&mut d);
        for (name, week) in [("perso", 100.0), ("pro", used)] {
            numbers(&mut d, name, &[("five_hour", 10.0), ("seven_day", week)]);
            resets(&mut d, name, "seven_day", days);
        }
        d.do_switch("pro", "limit: seven_day", false).unwrap();
        let at = d.last_switch.as_ref().unwrap().at_ms + 5_000;
        stopped(&d, "s1", at, Some("seven_day"), Some(days), json!({}));
        turn(&mut d);
        assert_eq!(d.active().as_deref(), Some(to), "{tag}: {:?}", d.exhausted);
        let own = tag == "its-own";
        assert_eq!(d.exhausted.contains_key("pro"), own, "{tag}");
        let on = if own { "pro" } else { "perso" };
        assert_eq!(listed(&mut d, "s1").account.as_deref(), Some(on), "{tag}");
    }
}

/// « Server is temporarily limiting requests (not your usage limit) »; the full window of another
/// account, told late; anything a session says: only the account's own numbers mark it.
#[test]
fn a_refusal_the_account_does_not_confirm_marks_nobody() {
    let days = now_ms() + 3 * 86_400_000;
    for (tag, claim, until) in [
        ("throttle", None, None),
        ("claims", Some("seven_day"), Some(days)),
    ] {
        let (mut d, _t) = daemon(tag, true);
        numbers(&mut d, "perso", &[("five_hour", 40.0), ("seven_day", 20.0)]);
        let mut waits = vec![];
        for _ in 0..3 {
            let at = now_ms() + 1;
            stopped(&d, "s1", at, claim, until, json!({}));
            turn(&mut d);
            assert!(d.exhausted.is_empty(), "{tag}");
            assert_eq!(d.active().as_deref(), Some("perso"), "{tag}");
            // It is tried again on the same account, later each time.
            assert_eq!(state(&mut d, "s1"), EntryState::Pending, "{tag}");
            waits.push(listed(&mut d, "s1").ready_at_ms - now_ms());
            listed(&mut d, "s1").ready_at_ms = 0;
            d.process_resume();
            let id = asked(&d, "s1")["id"].clone();
            let request = json!({"id": id, "outcome": "sent", "note": null});
            stands(&d, "s1", json!({"request": request}));
            turn(&mut d);
            std::thread::sleep(Duration::from_millis(3));
        }
        assert!((10_000..=15_000).contains(&waits[0]), "{waits:?}");
        assert!(waits.windows(2).all(|w| w[0] < w[1]), "{waits:?}");
    }
}

#[test]
fn an_account_is_out_on_what_it_says_until_it_says() {
    let (mut d, _t) = daemon("its-word", true);
    let (soon, days) = (now_ms() + 3_600_000, now_ms() + 3 * 86_400_000);
    numbers(
        &mut d,
        "perso",
        &[("five_hour", 100.0), ("seven_day", 60.0)],
    );
    resets(&mut d, "perso", "five_hour", soon);
    stopped(&d, "s1", now_ms(), Some("seven_day"), Some(days), json!({}));
    turn(&mut d);
    let mark = &d.exhausted["perso"];
    assert_eq!(mark.windows, ["five_hour"]);
    assert!((mark.until_ms - soon).abs() < 1_000);
    // A model's week stops the sessions that work with it, not one of another model's.
    for (used, out) in [("claude-opus-5-5", true), ("claude-sonnet-5-5", false)] {
        let (mut d, _t) = daemon(&format!("model-{out}"), true);
        numbers(
            &mut d,
            "perso",
            &[("five_hour", 10.0), ("model:Opus", 100.0)],
        );
        let mut said = answer(now_ms() - 5_000);
        said["message"]["model"] = json!(used);
        writes(&d, "abc", &[said, refusal(now_ms() - 10)]);
        let its = json!({"conversation": "abc"});
        stopped(&d, "s1", now_ms(), None, None, its);
        turn(&mut d);
        assert_eq!(d.exhausted.contains_key("perso"), out, "{used}");
    }
}

/// Its numbers cannot be had (the network, a refusal to read it so often): it is left for a moment
/// only.
#[test]
fn an_account_nobody_can_read_is_left_for_ten_minutes() {
    let (mut d, _t) = daemon("unread", true);
    let old = now_ms() - 120_000;
    let mut u = usage(&[("five_hour", 40.0), ("seven_day", 20.0)]);
    u.fetched_at = old;
    d.accounts.get_mut("perso").unwrap().usage = Some(u);
    let days = now_ms() + 3 * 86_400_000;
    stopped(&d, "s1", now_ms(), Some("seven_day"), Some(days), json!({}));
    turn(&mut d);
    assert_eq!(d.active().as_deref(), Some("pro"));
    let left = d.exhausted["perso"].until_ms - now_ms();
    assert!((590_000..=600_000).contains(&left), "{left}");
    // The window is the one Claude Code's words name.
    let (mut d, _t) = daemon("unread-model", true);
    for name in ["perso", "pro"] {
        numbers(&mut d, name, &[("seven_day", 40.0), ("model:Fable", 40.0)]);
    }
    let u = d.accounts.get_mut("perso").unwrap().usage.as_mut().unwrap();
    u.fetched_at = old;
    let mut stop = json!({"at_ms": now_ms(), "claim": null, "menu": true});
    stop["message"] = json!("You've hit your Fable limit");
    stands(&d, "s1", json!({"stop": stop}));
    turn(&mut d);
    assert_eq!(d.exhausted["perso"].windows, ["model:Fable"]);
}

/// What was read just before a limit says nothing of it: the account is read again at once, but one
/// time only, however often it is told of; and once more by the time a stopped session was tried again.
#[test]
fn a_limit_just_after_a_read_is_looked_at_once() {
    for full in [true, false] {
        let (mut d, _t) = daemon(&format!("just-read-{full}"), true);
        d.backoff.clear();
        d.reader.apart = crate::daemon::reads::APART;
        let asked = Arc::new(Mutex::new(vec![]));
        let names = asked.clone();
        d.reader.how = Arc::new(move |job: &crate::daemon::reads::Job| {
            names.lock().unwrap().push(job.name().to_string());
            let percent = if full && job.name() == "perso" {
                100.0
            } else {
                40.0
            };
            crate::daemon::reads::Read::made(job, Ok(usage(&[("five_hour", percent)])))
        });
        for name in ["perso", "pro"] {
            numbers(&mut d, name, &[("five_hour", 40.0)]);
            let u = d.accounts.get_mut(name).unwrap().usage.as_mut().unwrap();
            u.fetched_at = now_ms() - 1_000;
            d.read_at.insert(name.into(), Instant::now());
        }
        let mut said = vec![];
        for _ in 0..4 {
            std::thread::sleep(Duration::from_millis(3));
            let now = Some(now_ms());
            let r = d.limit_report("proxy", Some("five_hour".into()), None, now);
            said.push(r.unwrap());
        }
        let first = if full { json!(null) } else { json!("room") };
        assert_eq!(said[0]["reason"], first, "{said:?}");
        assert!(said[1..].iter().all(|r| r["reason"] == "room"), "{said:?}");
        let read = asked.lock().unwrap().join(" ");
        // The account it went to is another one.
        assert_eq!(read, if full { "perso pro" } else { "perso" });
        let times = asked.lock().unwrap().len();
        d.reader.apart = Duration::from_millis(400);
        std::thread::sleep(Duration::from_millis(210));
        let again = d.limit_report("proxy", None, None, Some(now_ms()));
        assert_eq!(asked.lock().unwrap().len(), times + 1, "{again:?}");
    }
}

/// A session goes on for a moment with the sign-in it had (30 s with macOS's keychain), and a dozen
/// agents' reports wait their turn: a limit with the window and the reset of the account Claude
/// Code has left is that one's, whenever the turn began.
#[test]
fn the_limit_of_the_account_just_left_is_not_the_new_ones() {
    let (mut d, _t) = daemon("left-behind", true);
    let days = now_ms() + 3 * 86_400_000;
    numbers(
        &mut d,
        "perso",
        &[("five_hour", 10.0), ("seven_day", 100.0)],
    );
    resets(&mut d, "perso", "seven_day", days);
    numbers(&mut d, "pro", &[("five_hour", 100.0), ("seven_day", 10.0)]);
    d.do_switch("pro", "limit: seven_day", false).unwrap();
    let switched = d.last_switch.as_ref().unwrap().at_ms;
    let claim = Some("seven_day");
    // Resumed at once, refused with the sign-in it had.
    stopped(&d, "s1", switched + 700, claim, Some(days), json!({}));
    // Met before the switch, told after it, when a new turn had begun.
    let late = json!({"turn_at_ms": switched - 200});
    stopped(&d, "s2", switched - 100, None, None, late);
    turn(&mut d);
    assert!(d.exhausted.is_empty(), "{:?}", d.exhausted);
    assert_eq!(listed(&mut d, "s1").account.as_deref(), Some("perso"));
    // The new account's own limit: its numbers say so.
    stopped(&d, "s3", switched + 900, Some("five_hour"), None, json!({}));
    turn(&mut d);
    assert_eq!(d.exhausted.keys().collect::<Vec<_>>(), ["pro"]);
}

/// The hub knows the turn that began since: that limit is over.
#[test]
fn a_limit_told_after_the_next_turn_began_is_no_news() {
    let (mut d, _t) = daemon("next-turn", true);
    let at = now_ms() - 1_000;
    stands(&d, "s1", json!({"turn_at_ms": at + 500, "turn_end": null}));
    d.mod_tick();
    let by = crate::claude_mod::LastTurn::limit(Some("five_hour".into()), None, at);
    let r = d.mod_limit("s1", by, false);
    assert_eq!(r["reason"], "duplicate", "{r}");
    assert!(d.resume.is_empty() && d.exhausted.is_empty());
}

/// Claude Code keeps its sign-in in memory for half a minute where a keychain holds it: a session
/// refused in that time was still on the account it left.
#[test]
fn where_a_keychain_holds_the_sign_in_a_switch_settles_later() {
    let (mut d, _t) = daemon("keeps", false);
    assert_eq!(d.settle_ms(), 0);
    d.paths.main.keychain = Some(("a service".into(), "somebody".into()));
    assert_eq!(d.settle_ms(), 31_000);
    d.settings.collect_seconds = 60;
    assert_eq!(d.settle_ms(), 60_000);
    // A program's request that left in that time was the previous account's too.
    d.last_switch = Some(SwitchInfo {
        at_ms: now_ms() - 50_000,
        from: Some("pro".into()),
        to: "perso".into(),
        reason: "manual".into(),
        manual: true,
    });
    let sent = |d: &mut Daemon, ago: i64| {
        let r = d.limit_report(
            "proxy",
            Some("five_hour".into()),
            None,
            Some(now_ms() - ago),
        );
        r.unwrap()["reason"].clone()
    };
    assert_eq!(sent(&mut d, 30_000), "already_switched");
    assert_ne!(sent(&mut d, 5_000), "already_switched");
}
