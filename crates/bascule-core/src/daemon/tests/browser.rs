//! Claude in Chrome follows Claude Code when a session needs it: signed out, it loses what the person has in it.

use super::*;

/// Everything a move needs is there, Claude in Chrome on perso.
fn ready(tag: &str) -> (Daemon, Tmp) {
    let (mut d, t) = daemon(&format!("cic-{tag}"), false);
    d.settings.cic_follow = true;
    d.settings.language = "en".into();
    for n in ["perso", "pro"] {
        let key = vec![json!({"name": "sessionKey", "value": n, "session": true})];
        let email = format!("{n}@example.com");
        crate::web::keep(&d.paths, n, email, key, None, false, now_ms()).unwrap();
    }
    {
        let mut hub = d.web.lock().unwrap();
        hub.seen(now_ms());
        hub.a11y_state = "ready".into();
        hub.cic.account = Some("perso".into());
    }
    (d, t)
}

fn hold(d: &Daemon) -> Option<String> {
    d.web.lock().unwrap().cic_hold.clone()
}

#[test]
fn a_switch_nobody_needs_it_for_leaves_it_alone() {
    let (mut d, _t) = ready("unused");
    d.do_switch("pro", "manual", true).unwrap();
    d.cic_reconcile();
    assert_eq!(hold(&d).as_deref(), Some("unused"));
    let owed = |d: &Daemon| d.web.lock().unwrap().cic_pending.clone().map(|p| p.to);
    assert_eq!(owed(&d).as_deref(), Some("pro"));
    assert!(d.web.lock().unwrap().cic_flow.is_none());
    // It was not known where it is (a first start): the same.
    d.web.lock().unwrap().cic.account = None;
    d.cic_reconcile();
    assert_eq!(hold(&d).as_deref(), Some("unused"));
    // A session is about to use it: what else is missing is all that holds it (no browser is opened in a test).
    let paths = d.paths.clone();
    {
        let mut hub = d.web.lock().unwrap();
        hub.cic_pending.as_mut().unwrap().next_ms = Some(now_ms() + 3_600_000);
        hub.a11y_state = "restart".into();
        hub.cic_used(&paths, now_ms());
        assert!(hub.cic_pending.as_ref().unwrap().next_ms.unwrap() <= now_ms());
    }
    d.cic_reconcile();
    assert_eq!(hold(&d).as_deref(), Some("chrome"));
    // It is kept: an update restarts the service.
    assert!(crate::cic::Kept::load(&paths).used(now_ms()));
}

#[test]
fn a_session_that_used_it_before_is_found_in_its_transcript() {
    let (mut d, _t) = ready("transcript");
    let dir = d.paths.main.dir.join("projects/-work");
    std::fs::create_dir_all(&dir).unwrap();
    let call =
        json!([{"type": "tool_use", "name": "mcp__claude-in-chrome__navigate", "input": {}}]);
    let at = chrono::Utc::now().to_rfc3339();
    let line = json!({"type": "assistant", "timestamp": at, "message": {"content": call}});
    std::fs::write(dir.join("c.jsonl"), format!("{line}\n")).unwrap();
    d.do_switch("pro", "manual", true).unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while !d.web.lock().unwrap().cic.used(now_ms()) {
        assert!(Instant::now() < end, "the transcript is not read");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_switch_asked_without_it_leaves_it_where_it_is() {
    let (mut d, _t) = ready("alone");
    let paths = d.paths.clone();
    d.web.lock().unwrap().cic_used(&paths, now_ms());
    let (tx, rx) = std::sync::mpsc::channel();
    d.handle(Cmd::Switch {
        to: "pro".into(),
        follow: Some((false, false)),
        reply: tx,
    });
    rx.recv().unwrap().unwrap();
    d.cic_reconcile();
    let hub = d.web.lock().unwrap();
    assert!(hub.cic_pending.is_none() && hub.cic_flow.is_none());
    assert!(hub.cic_by_hand);
}

#[test]
fn without_a_session_of_the_account_the_person_is_asked_once() {
    let (mut d, _t) = ready("session");
    let paths = d.paths.clone();
    d.web.lock().unwrap().cic_used(&paths, now_ms());
    crate::web::forget(&d.paths, "pro");
    d.do_switch("pro", "manual", true).unwrap();
    for _ in 0..3 {
        d.cic_reconcile();
    }
    assert_eq!(hold(&d).as_deref(), Some("sign_in"));
    let hub = d.web.lock().unwrap();
    // Neither claude.ai nor Claude in Chrome was signed out for it.
    assert!(hub.queue.is_empty() && hub.cic_flow.is_none());
    drop(hub);
    let mut said = told(&d);
    said.retain(|s| s.contains("claude.ai"));
    assert_eq!(
        (said.len(), said[0].contains("pro@example.com")),
        (1, true),
        "{said:?}"
    );
}

/// Where it follows claude.ai (`follows_site`): claude.ai's switch takes it along, and is the person's to refuse.
#[test]
fn one_that_follows_claude_ai_goes_along_or_waits() {
    let (mut d, _t) = ready("along");
    d.web.lock().unwrap().cic.follows_site = true;
    d.do_switch("pro", "manual", true).unwrap();
    d.cic_reconcile();
    assert_eq!(hold(&d).as_deref(), Some("unused"), "claude.ai stays");
    // claude.ai follows Claude Code too: nothing is lost by its move, which is only held by the browser here.
    d.settings.web_follow = true;
    d.web.lock().unwrap().a11y_state = "restart".into();
    d.cic_reconcile();
    assert_eq!(hold(&d).as_deref(), Some("chrome"));
}

#[test]
fn it_is_shown_where_claude_ai_took_it() {
    let (mut d, _t) = ready("shown");
    let paths = d.paths.clone();
    let on = |d: &Daemon| d.web.lock().unwrap().cic.account.clone();
    {
        let mut hub = d.web.lock().unwrap();
        // It does not follow claude.ai, as far as is known.
        hub.went_along(&paths, Some("pro"));
        assert_eq!(hub.cic.account.as_deref(), Some("perso"));
        hub.cic.follows_site = true;
        hub.went_along(&paths, Some("perso"));
        assert!(!hub.cic_by_hand, "it was there");
        hub.went_along(&paths, Some("pro"));
        assert!(hub.cic_by_hand);
    }
    assert_eq!(on(&d).as_deref(), Some("pro"));
    d.web.lock().unwrap().cic_used(&paths, now_ms());
    d.cic_reconcile();
    // They put it there: it is left there until the next switch.
    assert_eq!(
        (hold(&d), d.web.lock().unwrap().cic_pending.is_none()),
        (None, true)
    );
    d.web.lock().unwrap().went_along(&paths, None);
    assert_eq!(on(&d), None);
    d.do_switch("pro", "manual", true).unwrap();
    assert!(!d.web.lock().unwrap().cic_by_hand);
}

/// Up to 0.18.1, claude.ai went back after each move, and Claude in Chrome with it where it follows.
#[test]
fn an_older_version_s_word_on_where_it_is_is_checked() {
    let (d, _t) = ready("older");
    let file = d.paths.state.join("claude-in-chrome.json");
    let read = |v: Value| {
        std::fs::write(&file, v.to_string()).unwrap();
        crate::cic::Kept::load(&d.paths)
    };
    assert_eq!(read(json!({"account": "pro"})), Default::default());
    let kept = read(json!({"account": "pro", "follows_site": false, "used_ms": 5}));
    assert_eq!(
        (kept.account.as_deref(), kept.used_ms),
        (Some("pro"), Some(5))
    );
}

#[test]
fn what_it_lost_is_said_once() {
    let (mut d, _t) = ready("lost");
    let note = |d: &mut Daemon, by_user: bool| {
        let note = json!({"account": "pro", "by_user": by_user});
        d.web
            .lock()
            .unwrap()
            .notes
            .push_back(("cic.signed_out".into(), note));
        d.take_web_notes();
        told(d)
    };
    // They asked for it, and saw what it costs.
    assert!(note(&mut d, true).is_empty());
    let said = note(&mut d, false);
    assert!(
        said.len() == 1 && said[0].contains("pro@example.com"),
        "{said:?}"
    );
    assert!(
        said[0].contains("shortcuts and scheduled tasks"),
        "{said:?}"
    );
    assert!(note(&mut d, false).is_empty());
    assert!(crate::cic::Kept::load(&d.paths).told);
}
