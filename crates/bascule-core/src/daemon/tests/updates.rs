//! Automatic updates: what holds one, what it ends, what the journal says.

use super::*;

#[test]
fn the_service_says_the_update_installed() {
    let (mut d, _t) = daemon("upd-installed", false);
    // Builds from source are 0.0.0: the release sets the version.
    let current = "0.17.0";
    crate::update::save_attempt(
        &d.paths,
        &crate::update::Attempt {
            from: "0.16.1".into(),
            to: current.into(),
            at_ms: now_ms() - 60_000,
            auto: true,
            failed: None,
        },
    )
    .unwrap();
    // The same version as before: not installed (yet).
    d.update_start_on("0.16.1");
    assert!(events_of(&d, "update.installed").is_empty());
    d.update_start_on(current);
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
    d.update_start_on(current);
    assert_eq!(events_of(&d, "update.installed").len(), 1);
}

#[test]
fn an_update_that_did_not_install_is_reported_once() {
    let (mut d, _t) = daemon("upd-failed", false);
    let a = crate::update::begin(&d.paths, "99.0.0", true).unwrap();
    d.updates.lock().unwrap().installing = Some(a.to.clone());
    // The installer runs: nothing to say.
    d.auto_update_tick();
    assert!(events_of(&d, "update.failed").is_empty());
    // The service restarted on the same version: not installed.
    d.update_start();
    assert!(events_of(&d, "update.installed").is_empty());
    // The installer stopped (a download that does not match its checksum, for one).
    std::fs::write(crate::update::exit_file(&d.paths), "1\n").unwrap();
    d.update_auto_ms = 0;
    d.auto_update_tick();
    let ev = events_of(&d, "update.failed");
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0]["data"]["to"], "99.0.0");
    assert_eq!(ev[0]["data"]["why"], "the installer stopped (exit code 1)");
    assert!(d.updates.lock().unwrap().installing.is_none());
    let kept = crate::update::load_attempt(&d.paths).unwrap();
    assert!(kept.failed.is_some());
    // Not reported again, and that version is not due again today.
    d.update_auto_ms = 0;
    d.auto_update_tick();
    assert_eq!(events_of(&d, "update.failed").len(), 1);
    let st = crate::update::UpdateState {
        current: env!("CARGO_PKG_VERSION").into(),
        latest: Some("99.0.0".into()),
        available: true,
        ..Default::default()
    };
    assert_eq!(crate::update::due(&st, Some(&kept), now_ms()), None);
}

#[test]
fn an_update_waits_for_a_switch_a_move_or_the_mod_not_for_a_resume() {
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
    // The sessions to resume outlive the service: none holds it back.
    for state in [
        EntryState::Waiting,
        EntryState::Ready,
        EntryState::Sending,
        EntryState::Sent,
        EntryState::NeedsYou,
    ] {
        d.resume
            .insert("s1".into(), entry("s1", state.clone(), now_ms()));
        assert_eq!(d.update_blocker(), None, "{state:?}");
    }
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
