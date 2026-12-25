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
    let hub = || d.web.lock().unwrap();
    assert_eq!(d.web_view()["known"], false);
    let left = now_ms() - 3_600_000;
    hub().here(&d.paths, None, left - 60_000);
    // It asked for its commands until then.
    hub().seen_ms = left;
    let away = |v: &Value| {
        assert_eq!(
            (&v["connected"], &v["known"]),
            (&json!(false), &json!(true))
        );
        assert_eq!(v["seen_ms"], left);
        v["silent"].clone()
    };
    assert_eq!(away(&d.web_view()), false);
    // The next service knows it too.
    *hub() = Default::default();
    assert_eq!(away(&d.web_view()), false);
    // Its browser is open for minutes and it says nothing: its extension is off, or was removed.
    hub().open_since_ms = Some(now_ms() - 60_000);
    assert_eq!(away(&d.web_view()), false, "it is starting");
    hub().open_since_ms = Some(now_ms() - 600_000);
    assert_eq!(away(&d.web_view()), true);
    // There, its time moves all the while: nothing the window has to hear of.
    hub().seen_ms = now_ms();
    let v = d.web_view();
    assert_eq!(
        (&v["connected"], &v["silent"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(v["seen_ms"], Value::Null);
}

#[test]
fn a_browser_is_known_to_have_the_connector_and_not_the_others() {
    let (d, _t) = daemon("which", false);
    let mut hub = d.web.lock().unwrap();
    hub.here(&d.paths, Some("chrome".into()), 5_000);
    let known =
        |hub: &mut crate::web::WebHub, id| hub.absent(&d.paths, Some(id), true, 9_000).known;
    assert!(known(&mut hub, "chrome"));
    assert!(!known(&mut hub, "brave"), "it never had it");
    // A service that kept no such file: its saved sessions came through the Connector.
    let _ = std::fs::remove_file(d.paths.state.join("web-seen.json"));
    hub.seen_before = None;
    assert!(known(&mut hub, "chrome"));
}

/// What is told in a test: title, body, whether it waits for the person.
fn told_how(d: &Daemon) -> Vec<(String, String, bool)> {
    let all = d.told.borrow_mut().drain(..).collect::<Vec<_>>();
    all.into_iter()
        .map(|n| (n.title, n.body, n.for_you))
        .collect()
}

#[test]
fn notices_turned_off_are_news_never_what_needs_the_person() {
    let (mut d, _t) = daemon("off", false);
    d.settings.notify = false;
    d.notify("News", "a switch", false);
    d.notify_you("For you", "a sign-in", true);
    assert_eq!(told_how(&d), [("For you".into(), "a sign-in".into(), true)]);
    // A session a limit stopped, ready to go on: the person has to say so.
    hello(&d, "s1", true);
    d.mod_tick();
    limit(&mut d, "s1", now_ms());
    d.resume.get_mut("s1").unwrap().ready_at_ms = 0;
    d.process_resume();
    let all = told_how(&d);
    assert!(all.iter().any(|(_, _, for_you)| *for_you), "{all:?}");
    // macOS's keychain that waits for its password, a settings file somebody has to look at.
    d.look_at_keychain(true);
    d.settings_unreadable("line 3");
    let all = told_how(&d);
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(all.iter().all(|(_, _, for_you)| *for_you), "{all:?}");
    // Claude Code refuses the mod, or cannot load it; that it was installed is news.
    d.mod_note("claude_mod.broken", json!({"error": "x"}));
    d.mod_note("mod.install", json!({"ok": false, "error": "x"}));
    assert_eq!(told_how(&d).len(), 2);
    d.mod_note("mod.install", json!({"ok": true}));
    assert!(told_how(&d).is_empty());
    d.settings.notify = true;
    d.settings.hide_emails = true;
    d.notify("pro@example.com", "and perso@example.com", false);
    let (title, body, for_you) = told_how(&d).remove(0);
    assert!(
        !title.contains("pro@") && !body.contains("perso@"),
        "{title} {body}"
    );
    assert!(!for_you);
}

#[test]
fn a_notice_the_desktop_did_not_show_is_tried_again_and_journaled_once() {
    let (d, _t) = daemon("again", false);
    let notice = |for_you| crate::platform::Notice {
        title: "Title".into(),
        body: "Body".into(),
        action: None,
        for_you,
    };
    let tries = std::cell::Cell::new(0);
    let fails = |n: i32| {
        tries.set(0);
        let tries = &tries;
        move |_: &crate::platform::Notice| {
            tries.set(tries.get() + 1);
            anyhow::ensure!(tries.get() > n, "no desktop yet {n}");
            Ok(false)
        }
    };
    deliver(&notice(true), &d.paths, &d.web, fails(3), Duration::ZERO);
    assert_eq!(tries.get(), 4);
    let notes: Vec<_> = d.web.lock().unwrap().notes.drain(..).collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].1["error"], "no desktop yet 3");
    let journal = std::fs::read_to_string(d.paths.log_file()).unwrap();
    assert_eq!(journal.matches("\"notified\"").count(), 1);
    // News is not worth an hour.
    deliver(&notice(false), &d.paths, &d.web, fails(99), Duration::ZERO);
    assert_eq!(tries.get(), 5);
}

#[test]
fn a_changed_setting_shows_in_the_next_state() {
    let (mut d, _t) = daemon("restate", false);
    d.publish();
    assert_eq!(d.shared.lock().unwrap()["settings"]["auto_switch"], true);
    std::thread::sleep(Duration::from_millis(20));
    let off = Settings {
        auto_switch: false,
        ..d.settings.clone()
    };
    off.save(&d.paths.settings_file()).unwrap();
    // What settings.set sends once it has written them.
    d.handle(Cmd::Restate);
    assert_eq!(d.shared.lock().unwrap()["settings"]["auto_switch"], false);
}

#[test]
fn what_only_the_journal_has_is_news_for_who_waits() {
    let (d, _t) = daemon("journal", false);
    d.publish();
    let rev = d.shared.lock().unwrap()["rev"].clone();
    d.publish();
    assert_eq!(d.shared.lock().unwrap()["rev"], rev);
    log(&d.paths, "accounts.add", json!({"name": "new"}));
    d.publish();
    assert_ne!(d.shared.lock().unwrap()["rev"], rev);
}

/// Who asked draws the state as soon as it has the answer.
#[test]
fn each_command_shows_in_the_state_before_its_answer() {
    let (mut d, _t) = daemon("before", false);
    hello(&d, "s1", true);
    d.mod_tick();
    let mut ask = |make: &dyn Fn(Reply) -> Cmd| {
        let (tx, rx) = std::sync::mpsc::channel();
        d.handle(make(tx));
        rx.recv().unwrap().unwrap();
        let state = d.shared.lock().unwrap();
        let all = state["resume"].as_array().cloned().unwrap_or_default();
        all.iter()
            .map(|e| e["state"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    let s1 = || vec!["s1".to_string()];
    let add = |reply| Cmd::Add {
        sessions: s1(),
        reply,
    };
    assert_eq!(ask(&add), ["ready"]);
    let send = |reply| Cmd::Send {
        sessions: s1(),
        texts: Default::default(),
        reply,
    };
    assert_ne!(ask(&send), ["ready"]);
    let dismiss = |reply| Cmd::Dismiss {
        sessions: s1(),
        reply,
    };
    assert_eq!(ask(&dismiss), [""; 0]);
}

#[test]
fn a_read_a_renewal_and_a_sign_in_show_in_the_state_too() {
    // Both accounts are held back after a 429, and no browser is there: nothing leaves this test.
    let (mut d, _t) = daemon("news", false);
    let account = || "pro".to_string();
    let read = |reply| Cmd::Reread { reply };
    let renew = |reply| Cmd::Renew {
        account: Some(account()),
        only: true,
        by: "test".into(),
        reply,
    };
    let adopt = |reply| Cmd::AdoptLogin {
        account: account(),
        reply,
    };
    let commands: [&dyn Fn(Reply) -> Cmd; 3] = [&read, &renew, &adopt];
    for (i, make) in commands.into_iter().enumerate() {
        d.publish();
        let rev = d.shared.lock().unwrap()["rev"].clone();
        // News that only a new state brings.
        log(&d.paths, "accounts.add", json!({"name": "new"}));
        let (tx, rx) = std::sync::mpsc::channel();
        d.handle(make(tx));
        // A re-read is answered at a later turn, once its reads are over (none here).
        d.take_reads();
        rx.try_recv().unwrap().unwrap();
        assert_ne!(d.shared.lock().unwrap()["rev"], rev, "command {i}");
    }
}

#[test]
fn a_notice_names_the_browser_it_is_about() {
    let (d, _t) = daemon("names", false);
    let lang = "en";
    for key in ["web_sign_in_body", "cic_signed_out_body"] {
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
    d.claims.kept.now = Some(crate::resets::Claim {
        account: "pro".into(),
        ..Default::default()
    });
    d.mods.lock().unwrap().status = Some(Default::default());
    {
        let mut up = d.updates.lock().unwrap();
        up.failed = Some(Default::default());
        up.waits = Some(crate::update::Waits {
            to: "1.1.0".into(),
            r#for: "session",
            since_ms: 0,
        });
    }
    {
        let mut hub = d.web.lock().unwrap();
        hub.cic_flow = Some(crate::web::CicFlow {
            id: 1,
            to: "pro".into(),
            started_ms: 0,
            stage: "working".into(),
            error: None,
            mode: "auto".into(),
            ended_ms: None,
            by_user: true,
            ..Default::default()
        });
        hub.cic_pending = Some(crate::cic::Pending::new("pro", now_ms()));
        hub.web_pending = hub.cic_pending.clone();
    }
    let asked = super::super::renewal::Stood {
        stage: Some(crate::renew::Stage::Soon),
        own: None,
        asks: true,
    };
    d.stood.insert("pro".into(), asked);
    d.sit(Some("pro"), true, "test", None, now_ms());
    d.stood.insert("pro".into(), asked);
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
