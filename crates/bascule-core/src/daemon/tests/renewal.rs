//! Sign-in renewals: when one is owed, what it waits for, where the new sign-in lands.

use super::*;

fn renewal(d: &Daemon, name: &str) -> Value {
    published(d, name)["renew"].clone()
}

#[test]
fn a_renewal_is_asked_three_days_ahead_and_lands_in_the_right_place() {
    let (mut d, _t) = daemon("renew", false);
    let soon = now_ms() + 2 * 86_400_000;
    let mut o = oauth("RT-perso");
    o["refreshTokenExpiresAt"] = json!(soon);
    d.paths.main.set_oauth(Some(&o)).unwrap();
    d.handle(Cmd::Restate);
    assert_eq!(published(&d, "perso")["renew_by"], soon);
    assert_eq!(published(&d, "pro")["renew_by"], Value::Null);
    // A new sign-in of the active account lands in its (empty) vault entry; the service
    // moves it into Claude Code's place and clears the entry.
    let entry = d.paths.account_slot("perso");
    entry.set_oauth(Some(&oauth("RT-perso-2"))).unwrap();
    entry
        .set_account(Some(&json!({"emailAddress": "perso@example.com"})))
        .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    d.handle(Cmd::AdoptLogin {
        account: "perso".into(),
        reply: tx,
    });
    assert_eq!(rx.recv().unwrap().unwrap()["adopted"], "perso");
    assert_eq!(
        d.paths.main.oauth().unwrap().unwrap()["refreshToken"],
        "RT-perso-2"
    );
    assert!(entry.oauth().unwrap().is_none(), "one live copy");
    d.handle(Cmd::Restate);
    assert_eq!(published(&d, "perso")["renew_by"], Value::Null);
    // A switch ran before the service moved a new sign-in: it stays with its account,
    // and the account now in Claude Code's place keeps its own tokens.
    d.do_switch("pro", "manual", true).unwrap();
    entry.set_oauth(Some(&oauth("RT-perso-3"))).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    d.handle(Cmd::AdoptLogin {
        account: "perso".into(),
        reply: tx,
    });
    assert_eq!(rx.recv().unwrap().unwrap()["adopted"], false);
    assert_eq!(
        d.paths.main.oauth().unwrap().unwrap()["refreshToken"],
        "RT-pro"
    );
    assert_eq!(
        entry.oauth().unwrap().unwrap()["refreshToken"],
        "RT-perso-3"
    );
}

#[test]
fn a_sign_in_ending_soon_is_renewed_once_a_way_is_there_and_says_what_is_missing() {
    let (mut d, _t) = daemon("renew-hold", false);
    let mut o = oauth("RT-perso");
    o["refreshTokenExpiresAt"] = json!(now_ms() + 2 * 86_400_000);
    d.paths.main.set_oauth(Some(&o)).unwrap();
    d.handle(Cmd::Restate);
    d.renew_drive();
    // Neither the Connector nor DevTools: it waits for the browser.
    assert_eq!(renewal(&d, "perso")["hold"], "browser");
    assert_eq!(renewal(&d, "perso")["running"], false);
    assert_eq!(renewal(&d, "pro"), Value::Null);
    // The Connector and Chrome's accessibility are there, but no claude.ai session is saved
    // for perso: the user is asked once to sign it in to claude.ai.
    {
        let mut hub = d.web.lock().unwrap();
        hub.seen_ms = now_ms();
        hub.a11y_state = "ready".into();
    }
    d.renew_drive();
    d.renew_drive();
    assert_eq!(renewal(&d, "perso")["hold"], "sign_in");
    assert!(d.sign_in_asked.contains("perso"));
    // Something else drives the browser: nothing starts, nothing changes.
    crate::web::save(
        &d.paths,
        "perso",
        &crate::web::WebSession {
            email: "perso@example.com".into(),
            cookies: vec![],
            saved_at: now_ms(),
        },
    )
    .unwrap();
    d.web.lock().unwrap().cic_flow = Some(crate::web::CicFlow {
        id: 1,
        to: "pro".into(),
        restore: None,
        started_ms: now_ms(),
        stage: "working".into(),
        error: None,
        mode: "auto".into(),
        ended_ms: None,
        by_user: false,
    });
    d.renew_drive();
    assert!(d.web.lock().unwrap().renew_flow.is_none());
    // Renewed: owed nothing more.
    d.paths.main.set_oauth(Some(&oauth("RT-perso"))).unwrap();
    d.handle(Cmd::Restate);
    d.renew_drive();
    assert_eq!(renewal(&d, "perso"), Value::Null);
}

#[test]
fn signing_an_ended_account_in_again_is_owed_until_done_and_falls_back_to_the_user() {
    let (mut d, _t) = daemon("renew-ended", false);
    d.paths
        .account_slot("pro")
        .set_oauth(Some(&ended()))
        .unwrap();
    d.handle(Cmd::Restate);
    d.renew_drive();
    // Ended before it could be renewed, and nobody asked: nothing owed.
    assert_eq!(renewal(&d, "pro"), Value::Null);
    // The user asks; with no way to do it unattended, they sign in by hand, and the renewal
    // stays owed (it runs by itself once a way is there).
    let (tx, rx) = std::sync::mpsc::channel();
    d.handle(Cmd::Renew {
        account: "pro".into(),
        reply: tx,
    });
    let r = rx.recv().unwrap().unwrap();
    assert_eq!(r["mode"], "manual");
    assert_eq!(r["hold"], "browser");
    d.renew_drive();
    assert_eq!(renewal(&d, "pro")["hold"], "browser");
    // Signed in again (by hand): owed nothing more.
    d.paths
        .account_slot("pro")
        .set_oauth(Some(&oauth("RT-pro-2")))
        .unwrap();
    d.handle(Cmd::Restate);
    d.renew_drive();
    assert_eq!(renewal(&d, "pro"), Value::Null);
}

#[test]
fn a_renewal_done_moves_the_active_sign_in_and_one_needing_claude_ai_asks_once() {
    let (mut d, _t) = daemon("renew-done", false);
    let mut o = oauth("RT-perso");
    o["refreshTokenExpiresAt"] = json!(now_ms() + 86_400_000);
    d.paths.main.set_oauth(Some(&o)).unwrap();
    d.handle(Cmd::Restate);
    d.renew_drive();
    assert!(renewal(&d, "perso").is_object());
    // The renewal of the active account landed in its vault entry.
    let entry = d.paths.account_slot("perso");
    entry.set_oauth(Some(&oauth("RT-perso-2"))).unwrap();
    entry
        .set_account(Some(&json!({"emailAddress": "perso@example.com"})))
        .unwrap();
    {
        let mut hub = d.web.lock().unwrap();
        hub.renew_pending.remove("perso");
        hub.notes
            .push_back(("renew.done".into(), json!({"account": "perso"})));
    }
    d.take_web_notes();
    assert_eq!(
        d.paths.main.oauth().unwrap().unwrap()["refreshToken"],
        "RT-perso-2"
    );
    assert!(entry.oauth().unwrap().is_none(), "one live copy");
    d.renew_drive();
    assert_eq!(renewal(&d, "perso"), Value::Null);
    assert_eq!(published(&d, "perso")["renew_by"], Value::Null);
    // claude.ai's saved session for pro expired: the user is asked once, whatever the
    // retries, and asked again only after signing it in to claude.ai once more.
    for _ in 0..3 {
        d.web.lock().unwrap().notes.push_back((
            "renew.failed".into(),
            json!({"account": "pro", "cause": "sign_in", "error": "saved session has expired"}),
        ));
        d.take_web_notes();
    }
    assert!(d.sign_in_asked.contains("pro"));
    d.web
        .lock()
        .unwrap()
        .notes
        .push_back(("web.account".into(), json!({"account": "pro"})));
    d.take_web_notes();
    assert!(!d.sign_in_asked.contains("pro"));
}
