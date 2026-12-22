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
    assert_eq!(limit(&mut d, "s1", at + 1)["reason"], "duplicate");
    // Collected, then sent through the mod (auto_send).
    assert_eq!(state(&d, "s1"), EntryState::Pending);
    d.process_resume();
    assert_eq!(state(&d, "s1"), EntryState::Sending);
    d.process_resume();
    assert_eq!(state(&d, "s1"), EntryState::Sent);
    let cmd = d.mods.lock().unwrap().next("s1", now_ms()).unwrap();
    assert_eq!(cmd["type"], "resume");
    assert_eq!(cmd["text"], d.settings.resume_text());
    let id = cmd["id"].as_str().unwrap().to_string();
    // Nothing else waits: the request is made once.
    d.process_resume();
    assert_eq!(d.mods.lock().unwrap().next("s1", now_ms()), None);
    // The mod submits it and the turn starts.
    {
        let mut hub = d.mods.lock().unwrap();
        hub.report(
            &json!({"kind": "resume", "session": "s1", "id": id, "outcome": "sent"}),
            now_ms(),
        );
        hub.report(
            &json!({"kind": "state", "session": "s1", "status": "busy", "at_ms": at + 5}),
            now_ms(),
        );
    }
    d.mod_tick();
    d.process_resume();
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
    assert_eq!(r["reason"], "already_switched", "{r}");
    assert!(
        r["message"].as_str().unwrap().contains("pro@example.com"),
        "{r}"
    );
    assert!(r["menu"].as_str().is_some(), "{r}");
    // Its link goes silent: it leaves the list.
    d.mods
        .lock()
        .unwrap()
        .sessions
        .get_mut("s1")
        .unwrap()
        .seen_ms = 0;
    d.mod_tick();
    assert!(!d.resume.contains_key("s1"));
    assert!(!d.sessions.contains_key("s1"));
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
