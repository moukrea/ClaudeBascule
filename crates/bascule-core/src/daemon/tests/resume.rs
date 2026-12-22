//! The resume of the sessions a limit stopped.

use super::*;
use crate::daemon::resume::OWN_CONTINUE_WAIT_S;

#[test]
fn with_no_account_left_the_session_waits_for_one_to_come_back() {
    let (mut d, _t) = daemon("wait", true);
    d.accounts.get_mut("pro").unwrap().usage =
        Some(usage(&[("five_hour", 100.0), ("seven_day", 20.0)]));
    hello(&d, "s1", true);
    d.mod_tick();
    let r = limit(&mut d, "s1", now_ms());
    assert_eq!(r["reason"], "none_available", "{r}");
    assert!(r["message"].as_str().is_some());
    // Resumed when an account comes back: the menu does not hold the session meanwhile.
    assert!(r["menu"].as_str().is_some(), "{r}");
    assert_eq!(d.active().as_deref(), Some("perso"));
    d.process_resume();
    assert_eq!(state(&d, "s1"), EntryState::Waiting);
    assert_eq!(d.mods.lock().unwrap().next("s1", now_ms()), None);
    // The active account's window resets: Claude Code continues the session by itself, so
    // Claude Bascule waits for that first, and sends nothing when it comes.
    d.exhausted.clear();
    d.waiting_return = None;
    d.process_resume();
    assert_eq!(state(&d, "s1"), EntryState::Pending);
    assert!(d.resume["s1"].ready_at_ms >= now_ms() + (OWN_CONTINUE_WAIT_S - 1) * 1000);
    d.process_resume();
    assert_eq!(state(&d, "s1"), EntryState::Pending);
    d.mods.lock().unwrap().report(
        &json!({"kind": "state", "session": "s1", "status": "busy", "at_ms": now_ms() + 1}),
        now_ms(),
    );
    d.mod_tick();
    d.process_resume();
    assert_eq!(state(&d, "s1"), EntryState::Resumed);
    assert_eq!(d.mods.lock().unwrap().next("s1", now_ms()), None);
}

#[test]
fn with_no_account_left_the_session_is_resumed_when_claude_code_does_not() {
    let (mut d, _t) = daemon("wait-send", true);
    d.accounts.get_mut("pro").unwrap().usage =
        Some(usage(&[("five_hour", 100.0), ("seven_day", 20.0)]));
    hello(&d, "s1", true);
    d.mod_tick();
    limit(&mut d, "s1", now_ms());
    d.process_resume();
    assert_eq!(state(&d, "s1"), EntryState::Waiting);
    d.exhausted.clear();
    d.waiting_return = None;
    d.process_resume();
    assert_eq!(state(&d, "s1"), EntryState::Pending);
    // The wait is over and the session did not start: Claude Bascule resumes it.
    d.resume.get_mut("s1").unwrap().ready_at_ms = now_ms();
    d.process_resume();
    d.process_resume();
    assert_eq!(state(&d, "s1"), EntryState::Sent);
    assert_eq!(
        d.mods.lock().unwrap().next("s1", now_ms()).unwrap()["type"],
        "resume"
    );
}

#[test]
fn without_auto_send_the_user_resumes_it_by_hand() {
    let (mut d, _t) = daemon("manual", false);
    hello(&d, "s1", true);
    d.mod_tick();
    limit(&mut d, "s1", now_ms());
    d.process_resume();
    assert_eq!(state(&d, "s1"), EntryState::Ready);
    d.process_resume();
    assert_eq!(d.mods.lock().unwrap().next("s1", now_ms()), None);
    let (tx, rx) = std::sync::mpsc::channel();
    let texts = BTreeMap::from([("s1".to_string(), "Go on.".to_string())]);
    d.handle(Cmd::Send {
        sessions: vec!["s1".into()],
        texts,
        reply: tx,
    });
    rx.recv().unwrap().unwrap();
    assert_eq!(state(&d, "s1"), EntryState::Sent);
    let cmd = d.mods.lock().unwrap().next("s1", now_ms()).unwrap();
    assert_eq!(cmd["text"], "Go on.");
    // A prompt waits on the person: the mod sends nothing and says so.
    d.mods.lock().unwrap().report(
        &json!({"kind": "resume", "session": "s1", "id": cmd["id"], "outcome": "needs_you", "note": "permission prompt"}),
        now_ms(),
    );
    d.mod_tick();
    assert_eq!(state(&d, "s1"), EntryState::NeedsYou);
    assert_eq!(d.resume["s1"].note.as_deref(), Some("permission prompt"));
    // Sent again by hand: a new request, which Claude Code refuses.
    let (tx, rx) = std::sync::mpsc::channel();
    d.handle(Cmd::Send {
        sessions: vec!["s1".into()],
        texts: BTreeMap::new(),
        reply: tx,
    });
    rx.recv().unwrap().unwrap();
    let again = d.mods.lock().unwrap().next("s1", now_ms()).unwrap();
    assert_ne!(again["id"], cmd["id"]);
    d.mods.lock().unwrap().report(
        &json!({"kind": "resume", "session": "s1", "id": again["id"], "outcome": "refused", "note": "stopped"}),
        now_ms(),
    );
    d.mod_tick();
    assert_eq!(state(&d, "s1"), EntryState::Failed);
}

#[test]
fn a_resume_held_behind_the_limit_menu_is_shown_then_confirmed() {
    let (mut d, _t) = daemon("menu", true);
    hello(&d, "s1", true);
    d.mod_tick();
    let at = now_ms();
    limit(&mut d, "s1", at);
    d.process_resume();
    d.process_resume();
    let cmd = d.mods.lock().unwrap().next("s1", now_ms()).unwrap();
    // Claude Code's usage-limit menu holds the session: the mod waits and says so.
    d.mods.lock().unwrap().report(
        &json!({"kind": "resume", "session": "s1", "id": cmd["id"], "outcome": "needs_you", "note": "limit_menu"}),
        now_ms(),
    );
    d.mod_tick();
    assert_eq!(state(&d, "s1"), EntryState::NeedsYou);
    let note = d.resume["s1"].note.clone().unwrap();
    assert_eq!(note, tr(&d.lang(), "limit_menu_open"));
    let journal = d
        .events
        .iter()
        .rev()
        .find(|e| e["kind"] == "resume.needs_you");
    assert_eq!(journal.unwrap()["data"]["dialog"], json!(note));
    // Nothing times out while it waits on the person.
    d.resume.get_mut("s1").unwrap().updated_ms = 0;
    d.process_resume();
    assert_eq!(state(&d, "s1"), EntryState::NeedsYou);
    // The menu closed: the mod sent it, and the next turn confirms it.
    d.mods.lock().unwrap().report(
        &json!({"kind": "resume", "session": "s1", "id": cmd["id"], "outcome": "sent"}),
        now_ms(),
    );
    d.mod_tick();
    assert_eq!(state(&d, "s1"), EntryState::Sent);
    assert_eq!(d.resume["s1"].note, None);
    d.mods.lock().unwrap().report(
        &json!({"kind": "state", "session": "s1", "status": "busy", "at_ms": at + 5}),
        now_ms(),
    );
    d.mod_tick();
    d.process_resume();
    assert_eq!(state(&d, "s1"), EntryState::Resumed);
}

#[test]
fn a_sent_resume_that_never_starts_is_reported() {
    let (mut d, _t) = daemon("confirm", true);
    hello(&d, "s1", true);
    d.mod_tick();
    limit(&mut d, "s1", now_ms());
    d.process_resume();
    d.process_resume();
    assert_eq!(state(&d, "s1"), EntryState::Sent);
    d.resume.get_mut("s1").unwrap().updated_ms = now_ms() - 60_000;
    d.process_resume();
    assert_eq!(state(&d, "s1"), EntryState::Failed);
    assert!(d.events.iter().any(|e| e["kind"] == "resume.failed"));
}

#[test]
fn dismissing_a_held_resume_withdraws_it_from_the_mod() {
    let (mut d, _t) = daemon("dismiss", true);
    hello(&d, "s1", true);
    d.mod_tick();
    limit(&mut d, "s1", now_ms());
    d.process_resume();
    d.process_resume();
    let cmd = d.mods.lock().unwrap().next("s1", now_ms()).unwrap();
    d.mods.lock().unwrap().report(
        &json!({"kind": "resume", "session": "s1", "id": cmd["id"], "outcome": "needs_you", "note": "limit_menu"}),
        now_ms(),
    );
    d.mod_tick();
    let (tx, rx) = std::sync::mpsc::channel();
    d.handle(Cmd::Dismiss {
        sessions: vec!["s1".into()],
        reply: tx,
    });
    rx.recv().unwrap().unwrap();
    assert!(!d.resume.contains_key("s1"));
    let cancel = d.mods.lock().unwrap().next("s1", now_ms()).unwrap();
    assert_eq!(cancel, json!({"type": "cancel", "id": cmd["id"]}));
    assert_eq!(d.mods.lock().unwrap().next("s1", now_ms()), None);
}

#[test]
fn a_session_gone_before_its_resume_is_in_the_journal() {
    let (mut d, _t) = daemon("not-connected", true);
    hello(&d, "s1", true);
    d.mod_tick();
    limit(&mut d, "s1", now_ms());
    d.process_resume();
    // The session's link stops just before the request goes.
    d.sessions.remove("s1");
    d.process_resume();
    assert_eq!(state(&d, "s1"), EntryState::Failed);
    let failed = d.events.iter().rev().find(|e| e["kind"] == "resume.failed");
    assert_eq!(failed.unwrap()["data"]["why"], "not connected");
}
