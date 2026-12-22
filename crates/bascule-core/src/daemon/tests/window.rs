//! What the window and the popup are told: the state after each command, numbers that are true now,
//! addresses hidden, and which notices the user may turn off.

use super::*;

#[test]
fn the_state_shows_a_switch_before_its_answer() {
    let (mut d, _t) = daemon("switch-shown", false);
    d.publish();
    let rev = d.shared.lock().unwrap()["rev"].clone();
    let (tx, rx) = std::sync::mpsc::channel();
    d.handle(Cmd::Switch {
        to: "pro".into(),
        follow: None,
        reply: tx,
    });
    rx.recv().unwrap().unwrap();
    // The popup and the window ask for the state as soon as they get the answer.
    assert_eq!(d.shared.lock().unwrap()["active"], "pro");
    assert_ne!(d.shared.lock().unwrap()["rev"], rev, "who waits is told");
}

#[test]
fn a_window_whose_reset_has_passed_shows_0() {
    let (mut d, _t) = daemon("passed", true);
    let ago = chrono::DateTime::from_timestamp_millis(now_ms() - 6 * 3_600_000)
        .unwrap()
        .to_rfc3339();
    let mut u = usage(&[("five_hour", 100.0)]);
    u.windows[0].resets_at = Some(ago);
    d.accounts.get_mut("pro").unwrap().usage = Some(u);
    let w = published(&d, "pro")["usage"]["windows"][0].clone();
    assert_eq!(w["percent"], 0.0, "{w}");
}

#[test]
fn hidden_addresses_are_hidden_in_errors_too() {
    let (mut d, _t) = daemon("hide", false);
    d.settings.hide_emails = true;
    d.settings
        .display_names
        .insert("pro".into(), "pro@example.com".into());
    {
        let mut hub = d.web.lock().unwrap();
        hub.unknown_email = Some("someone@example.com".into());
        hub.notes.push_back((
            "cic.failed".into(),
            json!({"account": "pro", "cause": "other", "by_user": false,
                "error": "claude.ai is not signed in with pro@example.com in this browser"}),
        ));
    }
    d.take_web_notes();
    d.publish();
    let mut v = d.shared.lock().unwrap().clone();
    // The settings go as they are: the window sends them back.
    let settings = v["settings"].take();
    assert_eq!(settings["display_names"]["pro"], "pro@example.com");
    let v = v.to_string();
    let shown: Vec<&str> = [
        "someone@example.com",
        "pro@example.com",
        "perso@example.com",
    ]
    .into_iter()
    .filter(|e| v.contains(e))
    .collect();
    assert!(shown.is_empty(), "published unmasked: {shown:?}");
}

#[test]
fn a_browser_that_is_closed_is_not_one_that_never_had_the_connector() {
    let (d, _t) = daemon("known", false);
    assert_eq!(d.web_view()["known"], false);
    let left = now_ms() - 3_600_000;
    d.web.lock().unwrap().seen_ms = left;
    let closed = |v: &Value| {
        (
            v["connected"] == false,
            v["known"] == true,
            v["seen_ms"] == left,
        )
    };
    assert_eq!(closed(&d.web_view()), (true, true, true));
    // The next service knows it too.
    *d.web.lock().unwrap() = Default::default();
    assert_eq!(closed(&d.web_view()), (true, true, true));
    // Open, its time moves all the while: nothing the window has to hear of.
    d.web.lock().unwrap().seen_ms = now_ms();
    let v = d.web_view();
    assert_eq!(
        (&v["connected"], &v["seen_ms"]),
        (&json!(true), &json!(null))
    );
}

#[test]
fn a_notice_names_the_browser_it_is_about() {
    let (d, _t) = daemon("names", false);
    let lang = "en";
    for key in [
        "cic_sign_in_once_body",
        "cic_sign_in_body",
        "renew_sign_in_body",
    ] {
        let text = d.about_browser(&tr(lang, key), "pro");
        assert!(text.contains("pro") && !text.contains('{'), "{text}");
    }
}

#[test]
fn a_message_for_a_session_that_left_the_list_is_not_said_to_be_sent() {
    let (mut d, _t) = daemon("left", false);
    hello(&d, "s1", true);
    d.mod_tick();
    limit(&mut d, "s1", now_ms());
    let (tx, rx) = std::sync::mpsc::channel();
    d.handle(Cmd::Send {
        sessions: vec!["s1".into(), "gone".into()],
        texts: Default::default(),
        reply: tx,
    });
    let r = rx.recv().unwrap().unwrap();
    assert_eq!(
        (&r["sent"], &r["unknown"]),
        (&json!(["s1"]), &json!(["gone"]))
    );
}

#[test]
fn a_re_read_says_which_accounts_could_not_be_read() {
    let (mut d, _t) = daemon("report", false);
    d.backoff.remove("pro");
    d.accounts.get_mut("pro").unwrap().usage_error = Some("usage: request failed".into());
    let r = d.read_report();
    assert_eq!(r["failed"][0]["account"], "pro");
    // The other one is held back after a 429.
    assert_eq!(r["held"][0]["account"], "perso");
    assert!(r["held"][0]["until_ms"].as_i64().unwrap() > now_ms());
}

/// The window reads the state by these names: one that changes here breaks it unseen.
#[test]
fn the_state_has_every_field_the_window_reads() {
    use crate::usage::{Grant, Resets};
    let (mut d, _t) = daemon("fields", false);
    hello(&d, "s1", true);
    d.mod_tick();
    limit(&mut d, "s1", now_ms());
    d.mark_exhausted("perso", vec!["seven_day".into()], now_ms() + 3_600_000);
    for v in d.accounts.values_mut() {
        v.usage.as_mut().unwrap().resets = Some(Resets {
            grants: vec![Grant::default()],
            ..Default::default()
        });
    }
    d.mods.lock().unwrap().status = Some(Default::default());
    {
        let mut hub = d.web.lock().unwrap();
        hub.cic_flow = Some(crate::web::CicFlow {
            id: 1,
            to: "pro".into(),
            restore: None,
            started_ms: 0,
            stage: "working".into(),
            error: None,
            mode: "auto".into(),
            ended_ms: None,
            by_user: true,
        });
        let owed = crate::cic::Pending::new("pro", now_ms());
        hub.renew_pending.insert("pro".into(), owed.clone());
        hub.cic_pending = Some(owed);
    }
    d.publish();
    let mut v = d.shared.lock().unwrap().clone();
    v["login"] = crate::control::login_view(&Default::default());

    fn has(v: &Value, path: &[&str]) -> bool {
        let Some((first, rest)) = path.split_first() else {
            return true;
        };
        let name = first.trim_end_matches("[]");
        let Some(inner) = v.get(name) else {
            return false;
        };
        if name == *first {
            return has(inner, rest);
        }
        let all = inner.as_array().map(Vec::as_slice).unwrap_or_default();
        all.iter().any(|x| has(x, rest))
    }
    let fields = include_str!("../../../../../tools/state-fields.txt");
    let lost: Vec<&str> = fields
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with(['#', '?']))
        .filter(|l| !has(&v, &l.split('.').collect::<Vec<_>>()))
        .collect();
    assert!(lost.is_empty(), "the state no longer has {lost:?}");
}
