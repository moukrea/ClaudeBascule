//! What follows an import: Claude Code put on an account when it has none.

use super::*;

fn full(name: &str) -> BTreeMap<String, Usage> {
    let mut u = BTreeMap::new();
    u.insert(name.to_string(), usage(&[("five_hour", 100.0)]));
    u
}

/// A new computer: Claude Code was never signed in, a backup brings two accounts.
#[test]
fn claude_code_uses_one_of_the_accounts_brought_when_it_has_none() {
    let (mut d, _t) = daemon("import-new", false);
    std::fs::remove_dir_all(&d.paths.main.dir).unwrap();
    d.paths.account_slot("pro").set_oauth(None).unwrap();
    d.accounts.clear();
    d.start_accounts();
    assert_eq!(d.imported(&[], BTreeMap::new()), None);
    // Whatever the automatic switch says: the person has just brought them here.
    d.settings.auto_switch = false;
    for name in ["perso", "pro"] {
        let slot = d.paths.account_slot(name);
        let account = json!({"emailAddress": format!("{name}@example.com")});
        let tokens = oauth(&format!("RT-{name}"));
        slot.set_oauth(Some(&tokens)).unwrap();
        slot.set_account(Some(&account)).unwrap();
    }
    let brought = ["perso".to_string(), "pro".to_string()];
    // The one with room, by the numbers just read.
    let mut usages = full("perso");
    usages.insert("pro".into(), usage(&[("five_hour", 10.0)]));
    assert_eq!(d.imported(&brought, usages).as_deref(), Some("pro"));
    assert_eq!(published(&d, "pro")["place"], "active");
    assert!(d.paths.account_slot("pro").oauth().unwrap().is_none());
    let said = events_of(&d, "switch");
    assert_eq!(said.len(), 1);
    assert_eq!(said[0]["data"]["reason"], "first sign-in");
    // The next import moves nothing.
    d.imported(&brought, BTreeMap::new());
    assert_eq!(events_of(&d, "switch").len(), 1);
}

#[test]
fn an_account_in_use_stays_and_a_sign_out_is_the_persons() {
    let (mut d, _t) = daemon("import-used", false);
    let in_use = d.imported(&["pro".into()], full("pro"));
    assert_eq!(in_use.as_deref(), Some("perso"));
    let shown = &published(&d, "pro")["usage"]["windows"][0];
    assert_eq!(shown["percent"], 100.0, "read to try it, shown at once");
    // Signed out in Claude Code, then an import that brings nothing.
    d.paths.main.set_oauth(None).unwrap();
    d.paths.main.set_account(None).unwrap();
    assert_eq!(d.imported(&[], BTreeMap::new()), None);
    assert_eq!(d.active(), None);
}
