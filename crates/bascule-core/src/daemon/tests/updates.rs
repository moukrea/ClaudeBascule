//! Automatic updates: what holds one, what it ends, what the journal says.

use super::*;

#[test]
fn an_update_withdraws_a_resume_that_waited_a_day_and_keeps_the_others() {
    let (mut d, _t) = daemon("upd-stale", false);
    let old = now_ms() - UPDATE_HOLD_MS - 1000;
    d.resume
        .insert("ready".into(), entry("ready", EntryState::Ready, old));
    // Held behind a dialog in the session: its request is withdrawn from the mod too.
    let mut held = entry("held", EntryState::NeedsYou, old);
    held.request = Some("held.1".into());
    d.resume.insert("held".into(), held);
    d.resume
        .insert("waiting".into(), entry("waiting", EntryState::Waiting, old));
    d.resume
        .insert("fresh".into(), entry("fresh", EntryState::Ready, now_ms()));
    d.resume
        .insert("sent".into(), entry("sent", EntryState::Sent, old));
    d.withdraw_stale_resumes("0.99.0");
    let left: Vec<&str> = d.resume.keys().map(String::as_str).collect();
    assert_eq!(left, vec!["fresh", "sent"]);
    let ev = events_of(&d, "resume.withdrawn");
    assert_eq!(ev.len(), 3);
    assert!(ev
        .iter()
        .all(|e| e["data"]["why"] == "update" && e["data"]["to"] == "0.99.0"));
    let hub = d.mods.lock().unwrap();
    assert_eq!(
        hub.queue["held"].back().unwrap(),
        &json!({"type": "cancel", "id": "held.1"})
    );
}

/// An update recorded as the last service left it.
fn under_way(d: &Daemon, from: &str, to: &str) {
    let a = crate::update::Attempt {
        from: from.into(),
        ..crate::update::attempt(None, to, true, now_ms() - 60_000)
    };
    crate::update::save_attempt(&d.paths, &a).unwrap();
}

#[test]
fn the_service_says_the_update_installed_once_the_installer_has_made_sure() {
    let (mut d, _t) = daemon("upd-installed", false);
    // Builds from source are 0.0.0: the release sets the version.
    let current = "0.17.0";
    under_way(&d, "0.16.1", current);
    // The same version as before: not installed (yet).
    assert!(!d.follow_update("0.16.1"));
    // The new version runs, and the installer watches it.
    assert!(!d.follow_update(current));
    assert!(events_of(&d, "update.installed").is_empty());
    std::fs::write(crate::update::exit_file(&d.paths), "0\n").unwrap();
    assert!(d.follow_update(current));
    let done = d.updates.lock().unwrap().installed.clone().unwrap();
    assert_eq!(
        (done.from.as_str(), done.to.as_str(), done.auto),
        ("0.16.1", current, true)
    );
    let ev = events_of(&d, "update.installed");
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0]["data"]["to"], current);
    assert!(crate::update::load_attempt(&d.paths).is_none());
    // A later check keeps it for the app's « updated to ».
    d.updates
        .lock()
        .unwrap()
        .refresh(crate::update::UpdateState::default());
    assert!(d.updates.lock().unwrap().installed.is_some());
    // Nothing to say at the next start.
    assert!(d.follow_update(current));
    assert_eq!(events_of(&d, "update.installed").len(), 1);
}

#[test]
fn an_update_that_did_not_install_is_reported_once_and_kept_for_the_window() {
    let (mut d, _t) = daemon("upd-failed", false);
    let a = crate::update::begin(&d.paths, "99.0.0", true).unwrap();
    d.updates.lock().unwrap().installing = Some(a.to.clone());
    // The installer runs: nothing to say.
    d.auto_update_tick();
    assert!(events_of(&d, "update.failed").is_empty());
    // The installer stopped (a download that does not match its checksum, for one).
    std::fs::write(crate::update::exit_file(&d.paths), "1\n").unwrap();
    std::fs::write(
        crate::update::log_file(&d.paths),
        "Error: the archive could not be read\n",
    )
    .unwrap();
    d.upd = Default::default();
    d.auto_update_tick();
    let ev = events_of(&d, "update.failed");
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0]["data"]["to"], "99.0.0");
    assert_eq!(ev[0]["data"]["why"], "the archive could not be read");
    let shown = |d: &Daemon| {
        d.publish();
        d.shared.lock().unwrap()["update"].clone()
    };
    let u = shown(&d);
    assert!(u["installing"].is_null());
    assert_eq!(u["failed"]["failed"], "the archive could not be read");
    assert_eq!(u["failed"]["back"], false);
    // Not reported again.
    d.upd = Default::default();
    d.auto_update_tick();
    assert_eq!(events_of(&d, "update.failed").len(), 1);
    // A window opened after a restart still knows; once a newer version runs, it is over.
    *d.updates.lock().unwrap() = Default::default();
    d.update_start_on("98.0.0");
    assert_eq!(shown(&d)["failed"]["to"], "99.0.0");
    *d.updates.lock().unwrap() = Default::default();
    d.update_start_on("99.0.0");
    assert!(shown(&d)["failed"].is_null());
    assert!(crate::update::load_attempt(&d.paths).is_none());
}

/// Nothing can be written on a full disk, the failure included: it is said once all the same.
#[cfg(unix)]
#[test]
fn a_failure_that_cannot_be_written_is_said_once() {
    use std::os::unix::fs::PermissionsExt;
    let (mut d, _t) = daemon("upd-full", false);
    under_way(&d, "0.17.0", "0.18.0");
    std::fs::write(crate::update::exit_file(&d.paths), "\n").unwrap();
    let state = d.paths.state.clone();
    let mode =
        |m: u32| std::fs::set_permissions(&state, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o500);
    // The root user of a container writes anywhere: nothing to see there.
    if std::fs::write(d.paths.state.join("x"), "").is_ok() {
        mode(0o700);
        return;
    }
    for _ in 0..3 {
        assert!(d.follow_update("0.17.0"));
    }
    mode(0o700);
    assert_eq!(events_of(&d, "update.failed").len(), 1);
    assert_eq!(
        events_of(&d, "update.failed")[0]["data"]["why"],
        "the installer stopped"
    );
}

/// Said in the user's language: once when a version does not install, never for a network that comes
/// and goes.
#[test]
fn what_is_said_of_an_update_names_both_versions() {
    let a = crate::update::Attempt {
        from: "0.18.1".into(),
        ..crate::update::attempt(None, "0.19.0", true, 0)
    };
    for key in [
        "update_failed",
        "update_no_room",
        "update_behind",
        "update_back",
    ] {
        let mut seen = std::collections::HashSet::new();
        for lang in crate::config::LANGUAGES {
            let (title, body) = update_words(lang, key, &a);
            let all = format!("{title} {body}");
            assert!(all.contains("0.19.0") && all.contains("0.18.1"), "{all}");
            assert!(!all.contains('{') && !title.contains(key), "{all}");
            assert!(seen.insert(all));
        }
    }
}

#[test]
fn an_update_is_not_held_for_ever() {
    let (mut d, _t) = daemon("upd-held", false);
    let since = |d: &Daemon, ms: i64| {
        d.updates.lock().unwrap().waits.as_mut().unwrap().since_ms = now_ms() - ms;
    };
    let waits = |d: &mut Daemon| {
        let w = d.update_must_wait("0.99.0");
        let seen = d.updates.lock().unwrap().waits.as_ref().map(|w| w.r#for);
        (w, seen)
    };
    // A `claude` command that never ends holds it for a day at most.
    d.mods.lock().unwrap().working = true;
    assert_eq!(waits(&mut d), (true, Some("claude_mod")));
    since(&d, 23 * 3_600_000);
    assert_eq!(waits(&mut d), (true, Some("claude_mod")));
    since(&d, 25 * 3_600_000);
    assert!(!waits(&mut d).0);
    d.mods.lock().unwrap().working = false;
    // Someone who types in the window, an hour at most.
    d.updates.lock().unwrap().used = Some(Instant::now());
    assert_eq!(waits(&mut d), (true, Some("window")));
    since(&d, 59 * 60_000);
    assert!(waits(&mut d).0);
    since(&d, 61 * 60_000);
    assert!(!waits(&mut d).0);
    d.updates.lock().unwrap().used = Instant::now().checked_sub(Duration::from_secs(301));
    assert_eq!(d.update_blocker(), None);
    // Its cause is in the journal once.
    let journal = std::fs::read_to_string(d.paths.log_file()).unwrap();
    assert_eq!(journal.matches("update.waits").count(), 2, "{journal}");
}

/// A release may have been taken back since GitHub last answered.
#[test]
fn github_is_asked_once_more_before_an_install() {
    let (mut d, _t) = daemon("upd-fresh", false);
    // A check is said to run already: the test asks nobody.
    d.upd.pretend_checking();
    let answered = |d: &Daemon, ms: i64| {
        d.updates.lock().unwrap().answered_at = Some(now_ms() - ms);
    };
    assert_eq!(d.update_goes("0.99.0"), None);
    answered(&d, 3 * 60_000);
    assert_eq!(d.update_goes("0.99.0"), None);
    answered(&d, 60_000);
    assert_eq!(d.update_goes("0.99.0"), Some(None));
    // The clock was set back since: not an answer of now.
    answered(&d, -3_600_000);
    assert_eq!(d.update_goes("0.99.0"), None);
    // The version that runs, installed again because its install was cut: nothing to ask.
    assert_eq!(d.update_goes(env!("CARGO_PKG_VERSION")), Some(None));
    d.mods.lock().unwrap().working = true;
    answered(&d, 0);
    assert_eq!(d.update_goes("0.99.0"), None);
}

/// What was asked or said once is not asked or said again by the service that an update starts.
#[test]
fn a_restart_forgets_nothing_that_was_said_once() {
    let (mut d, _t) = daemon("upd-memory", false);
    let later = now_ms() + 3_600_000;
    d.mark_exhausted("perso", vec!["five_hour".into()], later);
    d.mark_exhausted("pro", vec!["five_hour".into()], now_ms() - 1);
    d.exhausted
        .insert("gone".into(), d.exhausted["perso"].clone());
    d.waiting_return = Some(("perso".into(), later));
    d.ask_web_sign_in("pro");
    d.permission_asked = Some("0.0.0".into());
    d.remember();
    let again = |d: &Daemon| {
        let (_tx, rx) = std::sync::mpsc::channel();
        let mut n = Daemon::new(
            d.paths.clone(),
            d.list.clone(),
            d.settings.clone(),
            false,
            Arc::new(Mutex::new(json!({}))),
            rx,
        );
        n.recall();
        n
    };
    let n = again(&d);
    assert_eq!(n.exhausted.keys().collect::<Vec<_>>(), ["perso"]);
    assert_eq!(n.waiting_return, Some(("perso".into(), later)));
    assert!(n.sign_in_asked.contains("pro"));
    assert_eq!(n.permission_asked.as_deref(), Some("0.0.0"));
    // A file cut by a full disk costs what it held, nothing else.
    std::fs::write(d.paths.state_file(), "{\"exhausted\": {").unwrap();
    assert!(again(&d).exhausted.is_empty());
}

#[test]
fn an_update_waits_for_a_switch_a_resume_a_move_or_the_mod() {
    let (mut d, _t) = daemon("upd-waits", false);
    assert_eq!(d.update_blocker(), None);
    d.last_switch = Some(SwitchInfo {
        at_ms: now_ms(),
        from: Some("perso".into()),
        to: "pro".into(),
        reason: "limit".into(),
        manual: false,
    });
    assert_eq!(d.update_blocker(), Some("switch"));
    d.last_switch.as_mut().unwrap().at_ms = now_ms() - 10 * 60_000;
    assert_eq!(d.update_blocker(), None);
    // A session to resume, even one waiting for the person to send it.
    for state in [
        EntryState::Waiting,
        EntryState::Pending,
        EntryState::Ready,
        EntryState::Sending,
        EntryState::Sent,
        EntryState::NeedsYou,
    ] {
        d.resume
            .insert("s1".into(), entry("s1", state.clone(), now_ms()));
        assert_eq!(d.update_blocker(), Some("resume"));
        // One waiting on the person or on an account for a day no longer holds it; one
        // under way does.
        d.resume.get_mut("s1").unwrap().updated_ms = now_ms() - UPDATE_HOLD_MS;
        let waits = matches!(
            state,
            EntryState::Waiting | EntryState::Ready | EntryState::NeedsYou
        );
        assert_eq!(
            d.update_blocker(),
            if waits { None } else { Some("resume") },
            "{state:?}"
        );
    }
    d.resume.get_mut("s1").unwrap().state = EntryState::Resumed;
    assert_eq!(d.update_blocker(), None);
    d.resume.get_mut("s1").unwrap().state = EntryState::Failed;
    assert_eq!(d.update_blocker(), None);
    let flow = |stage: &str| crate::web::CicFlow {
        id: 1,
        to: "pro".into(),
        restore: None,
        started_ms: now_ms(),
        stage: stage.into(),
        error: None,
        mode: "auto".into(),
        ended_ms: None,
        by_user: false,
    };
    d.web.lock().unwrap().cic_flow = Some(flow("working"));
    assert_eq!(d.update_blocker(), Some("claude_in_chrome"));
    d.web.lock().unwrap().cic_flow = Some(flow("done"));
    assert_eq!(d.update_blocker(), None);
    // A sign-in renewal runs (`renew.rs`): installing would stop it halfway.
    let renewal = |stage: &str| crate::renew::Flow {
        id: 1,
        account: "pro".into(),
        stage: stage.into(),
        by_user: false,
        started_ms: now_ms(),
        ended_ms: None,
        error: None,
        restore: None,
        follow: None,
    };
    d.web.lock().unwrap().renew_flow = Some(renewal("working"));
    assert_eq!(d.update_blocker(), Some("sign_in"));
    d.web.lock().unwrap().renew_flow = Some(renewal("done"));
    assert_eq!(d.update_blocker(), None);
    d.mods.lock().unwrap().working = true;
    assert_eq!(d.update_blocker(), Some("claude_mod"));
    d.mods.lock().unwrap().working = false;
    assert_eq!(d.update_blocker(), None);
}

#[test]
fn a_build_outside_the_install_folder_never_updates_itself() {
    // The tests run from the build folder: the service would not start an installer.
    assert!(!crate::update::installed_copy());
    let (mut d, _t) = daemon("upd-copy", false);
    *d.updates.lock().unwrap() = crate::update::UpdateState {
        current: env!("CARGO_PKG_VERSION").into(),
        latest: Some("99.0.0".into()),
        available: true,
        ..Default::default()
    };
    d.auto_update_tick();
    assert!(crate::update::load_attempt(&d.paths).is_none());
    assert!(d.updates.lock().unwrap().installing.is_none());
}
