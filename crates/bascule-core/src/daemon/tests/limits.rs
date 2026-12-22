//! A usage limit stops a session: the switch, and what the session is told.

use super::*;

#[test]
fn a_limit_switches_and_the_mod_resumes_the_session() {
    let (mut d, _t) = daemon("switch", true);
    hello(&d, "s1", true);
    d.mod_tick();
    let at = now_ms();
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
    assert_eq!(state(&d, "s1"), EntryState::Sending);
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
    assert_eq!(state(&d, "s1"), EntryState::Sent);
    report(
        &d,
        json!({"kind": "state", "session": "s1", "status": "busy", "at_ms": now_ms()}),
    );
    turn(&mut d);
    assert_eq!(state(&d, "s1"), EntryState::Resumed);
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
    assert_eq!(d.resume["s1"].account.as_deref(), Some("perso"));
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
    let at = now_ms() - 7_200_000;
    // The service was away when it came, and the window has reset an hour ago.
    let stop = json!({"at_ms": at, "claim": "five_hour", "resets_at_ms": at + 3_600_000});
    stands(&d, "s1", json!({"turn_at_ms": at - 1, "stop": stop}));
    turn(&mut d);
    assert!(d.exhausted.is_empty());
    assert_eq!(d.active().as_deref(), Some("perso"));
    // Its account is there: Claude Code may be about to continue it.
    turn(&mut d);
    assert_eq!(state(&d, "s1"), EntryState::Pending);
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

#[test]
fn a_turn_started_after_the_switch_stops_on_the_new_account() {
    let (mut d, _t) = daemon("new-turn", true);
    d.settings.collect_seconds = 30;
    stands(&d, "s1", json!({}));
    stands(&d, "s2", json!({}));
    d.mod_tick();
    d.do_switch("pro", "limit: seven_day", false).unwrap();
    let switched = d.last_switch.as_ref().unwrap().at_ms;
    let at = switched + 10;
    // Its request left before the switch: the account Claude Bascule left.
    stands(
        &d,
        "s1",
        json!({"turn_at_ms": switched - 1_000, "stop": week(at)}),
    );
    d.mod_tick();
    assert!(!d.exhausted.contains_key("pro"));
    // This one was resumed on the new account, which is at its limit too.
    stands(
        &d,
        "s2",
        json!({"turn_at_ms": switched + 1, "stop": week(at)}),
    );
    d.mod_tick();
    assert!(d.exhausted.contains_key("pro"));
}
