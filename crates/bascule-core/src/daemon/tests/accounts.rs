//! Accounts whose sign-in ended: never picked, and left when active; a sign-in out of reach.

use super::*;

#[test]
fn a_resting_sign_in_that_ended_is_signed_out_and_never_picked() {
    let (mut d, _t) = daemon("ended", false);
    d.paths
        .account_slot("pro")
        .set_oauth(Some(&ended()))
        .unwrap();
    // Read like any resting account: Claude Code is not run (no refresh token, nothing to
    // refresh), no quota is read, and the numbers kept from before are dropped.
    d.read_account("pro");
    let v = &d.accounts["pro"];
    assert_eq!(v.state.place, Where::SignedOut);
    assert_eq!(v.state.ended.as_deref(), Some("time_limit"));
    assert!(v.usage.is_none());
    assert!(!d.candidate("pro", false).available);
    // The active account at its wall finds nowhere to go.
    d.settings.switch_on_limit = true;
    d.review();
    assert_eq!(d.active().as_deref(), Some("perso"));
    // A manual switch is refused, and says why.
    let e = d.do_switch("pro", "manual", true).unwrap_err().to_string();
    assert!(e.contains("sign-in ended"), "{e}");
    let a = published(&d, "pro");
    assert_eq!(a["place"], "signed_out");
    assert_eq!(a["ended"], "time_limit");
    assert_eq!(a["renew_by"], Value::Null);
    assert_eq!(a["tier"], "default_claude_max_20x");
}

#[test]
fn when_the_active_sign_in_ended_the_automatic_switch_moves_claude_code_away() {
    let (mut d, _t) = daemon("ended-active", false);
    d.paths.main.set_oauth(Some(&ended())).unwrap();
    d.read_account("perso");
    assert_eq!(d.accounts["perso"].state.place, Where::SignedOut);
    // Off: nothing moves, the card says it.
    d.settings.auto_switch = false;
    d.review();
    assert_eq!(d.active().as_deref(), Some("perso"));
    d.settings.auto_switch = true;
    d.review();
    assert_eq!(d.active().as_deref(), Some("pro"));
    assert_eq!(
        d.paths.main.oauth().unwrap().unwrap()["refreshToken"],
        "RT-pro"
    );
    assert_eq!(
        d.last_switch.as_ref().unwrap().reason,
        "signed_out: time_limit"
    );
    // perso's entry keeps why its sign-in ended.
    let st = vault::states(&d.paths, &d.list).unwrap();
    assert_eq!(st[0].ended.as_deref(), Some("time_limit"));
}

#[test]
fn nothing_switches_while_claude_code_keeps_its_sign_in_out_of_reach() {
    use crate::credman::Credman;
    let (mut d, _t) = daemon("credman", false);
    hello(&d, "s1", true);
    d.look_at_credman(Some(Credman::Anthropic));
    d.look_at_credman(Some(Credman::Anthropic));
    assert_eq!(events_of(&d, "credential_manager").len(), 1);
    let said = told(&d);
    assert!(
        said.len() == 1 && said[0].contains("Credential Manager"),
        "{said:?}"
    );
    let r = limit(&mut d, "s1", now_ms());
    assert_eq!(r["switched"], false, "{r}");
    assert_eq!(d.active().as_deref(), Some("perso"));
    assert!(events_of(&d, "switch.failed").is_empty());
    // Another account has room, which is of no use: nobody is told to choose it.
    let said = told(&d);
    assert!(!said.iter().any(|t| t.contains("choose")), "{said:?}");
    d.publish();
    let nowhere = d.shared.lock().unwrap()["nowhere"].clone();
    assert_eq!(nowhere["choose"], false, "{nowhere}");
    // Over: the account at its limit is left as usual.
    d.look_at_credman(None);
    d.review();
    assert_eq!(d.active().as_deref(), Some("pro"));
}

/// The same, the whole way: Claude Code refreshed the token, and its file is gone.
#[test]
fn an_account_whose_sign_in_is_out_of_reach_stays_in_use_and_nobody_is_asked_for_it() {
    let (mut d, _t) = daemon("credman-apart", false);
    let main = d.paths.main.clone();
    std::fs::remove_file(&main.creds).unwrap();
    crate::credman::tests::turned_on_in(&main, || {
        d.read_account("perso");
        assert!(!d.can_auto());
        assert_eq!(events_of(&d, "credential_manager").len(), 1);
        let a = published(&d, "perso");
        assert_eq!(a["place"], "active");
        assert_eq!(a["credential_manager"], "anthropic");
        for k in ["ended", "usage", "usage_error", "renew_by", "renew"] {
            assert_eq!(a[k], Value::Null, "{k}");
        }
        // Nothing failed, so nothing is tried again before its time.
        assert!(!d.retry_at.contains_key("perso"));
        assert_eq!(published(&d, "pro")["credential_manager"], Value::Null);
        let e = format!("{:#}", d.do_switch("pro", "manual", true).unwrap_err());
        assert!(e.contains("Windows' Credential Manager"), "{e}");
        assert!(!main.creds.exists(), "nothing written where nobody reads");
    });
}
