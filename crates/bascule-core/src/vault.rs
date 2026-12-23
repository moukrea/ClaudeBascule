//! The vault: one isolated `CLAUDE_CONFIG_DIR` per account, and the switch.
//!
//! One live copy of each refresh token (docs/internals.md): the active account's tokens live in the
//! main slot (`~/.claude`), where Claude Code refreshes them; its vault entry holds no token
//! ("checked out"). A switch checks the outgoing tokens in, then writes the incoming ones.
//!
//! `whose` tells whose tokens a place holds, `moves` moves them, `refresh` has Claude Code renew the
//! resting ones.

mod moves;
mod obstacle;
#[cfg(test)]
mod older;
mod refresh;
#[cfg(test)]
mod sim;
mod whose;

pub use moves::{
    clean, heal, place, recheck_account, switch, switch_within, waiting, was_in_place, Cut, Healed,
    Placed, SwitchReport, PATIENCE,
};
pub use obstacle::{obstacle, Obstacle};
pub use refresh::{due, fresh_access, refresh, refresh_within, renew_refused};
pub use whose::{
    account_object, active_account, kept_account, misnamed, new_address, not_theirs, organization,
    readdress, Who, OTHER_ORG,
};

use crate::config::{Account, AccountList};
use crate::credman::{self, Credman};
use crate::paths::Paths;
use crate::store::{email_of, fp, login_key, sign_in_ended, unreadable, Slot, TokenInfo};
use anyhow::Result;
use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Where {
    /// Claude Code uses it now: its tokens are in the main slot, or out of reach
    /// (`AccountState::credential_manager`).
    Active,
    /// Its tokens are in its vault entry.
    Resting,
    /// No usable sign-in anywhere (none, or one that ended: `AccountState::ended`): sign in.
    SignedOut,
}

#[derive(Clone, Debug, Serialize)]
pub struct AccountState {
    pub name: String,
    pub email: String,
    pub place: Where,
    pub token: Option<TokenInfo>,
    /// Why its sign-in ended (`store::sign_in_ended`: `time_limit` after Claude Code's 30 days),
    /// when the block Claude Code left is no usable sign-in, or `unreadable` when what is there cannot
    /// be read. The place is then `SignedOut`, the active account's included: Claude Code is signed
    /// out.
    pub ended: Option<String>,
    /// On Windows, for the active account: Claude Code moved its sign-in to the Credential Manager, where
    /// nothing here reaches it (who turned that on: `credman.rs`). Claude Code goes on with it: the
    /// place is `Active`, with no token.
    pub credential_manager: Option<Credman>,
    /// Why its sign-in could not be read just now (a locked keychain, a disk error): that says nothing of
    /// the sign-in. The place is where it belongs, and what was known of the account still holds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// When the account's sign-in must be renewed by (Unix ms): its refresh expiry, once it is less
/// than `days` away. A refresh keeps that date; only a new sign-in (`login.rs`) moves it.
pub fn renew_by(state: &AccountState, now_ms: i64, days: u64) -> Option<i64> {
    if state.place == Where::SignedOut || state.ended.is_some() {
        return None;
    }
    let at = state.token.as_ref()?.refresh_expires_at?;
    (at - now_ms < days as i64 * 86_400_000).then_some(at)
}

/// Where each listed account stands. What cannot be read is out by itself: the others go on.
pub fn states(paths: &Paths, list: &AccountList) -> Result<Vec<AccountState>> {
    look(paths, list, None)
}

/// Where one account stands, the others' sign-ins left alone: on a Mac, reading one runs a program.
pub fn state_of(paths: &Paths, list: &AccountList, name: &str) -> Result<Option<AccountState>> {
    Ok(look(paths, list, Some(name))?.pop())
}

fn look(paths: &Paths, list: &AccountList, only: Option<&str>) -> Result<Vec<AccountState>> {
    let mut main = Some(paths.main.oauth());
    let mark = match &main {
        Some(Ok(o)) => o.as_ref().map(whose::Mark::of),
        _ => None,
    };
    let active = whose::owner(paths, list, mark.as_ref()).map(|a| a.name.clone());
    let now = chrono::Utc::now().timestamp_millis();
    let empty = matches!(main, Some(Ok(None)));
    let mut out = vec![];
    let asked = |a: &&Account| only.is_none_or(|n| n == a.name);
    for a in list.accounts.iter().filter(asked) {
        let current = Some(&a.name) == active.as_ref();
        // Nothing in the file, and Claude Code signed in all the same.
        let apart = current && empty;
        let credential_manager = apart.then(|| credman::turned_on(&paths.main)).flatten();
        let in_place = current && (!empty || credential_manager.is_some());
        let (oauth, place) = match main.take_if(|_| in_place) {
            Some(oauth) => (oauth, Where::Active),
            None => {
                // Another account's sign-in is not this one's (`heal` puts it back in its own).
                let own = |o: &Value| {
                    whose::by_ids(paths, list, &whose::Mark::of(o)).is_none_or(|w| w.name == a.name)
                };
                let oauth = paths.account_slot(&a.name).oauth();
                (oauth.map(|o| o.filter(own)), Where::Resting)
            }
        };
        let (oauth, ended, error) = match oauth {
            Ok(o) => {
                let ended = o.as_ref().and_then(|o| sign_in_ended(o, now));
                (o, ended, None)
            }
            // It is there and holds nothing: only a new sign-in helps.
            Err(e) if unreadable(&e) => (None, Some("unreadable".into()), None),
            Err(e) => (None, None, Some(format!("{e:#}"))),
        };
        let place = match (&oauth, &ended) {
            (Some(_), None) => place,
            _ if credential_manager.is_some() || error.is_some() => place,
            _ => Where::SignedOut,
        };
        out.push(AccountState {
            name: a.name.clone(),
            email: a.email.clone(),
            place,
            token: oauth.as_ref().map(TokenInfo::of),
            ended,
            credential_manager,
            error,
        });
    }
    Ok(out)
}

/// Let a session go on when Claude Bascule moves Claude Code to another of the user's accounts.
///
/// Claude Code (seen in 2.1.341 to 2.1.352, behind a server flag since December 2026) holds a
/// session whose sign-in changed since it started: "This session belongs to another account",
/// with nothing sent until someone answers. Its "Continue, and don't ask again" answer is kept in
/// `approvedAccountMoves`; this writes that answer for every pair of the listed accounts, both
/// ways, so a switch never stops a session. Only accounts in the list count, with the account
/// object Claude Code wrote for them (in its place for the active one, in the vault for the
/// others). Returns how many entries were added.
pub fn approve_moves(paths: &Paths, list: &AccountList) -> Result<usize> {
    let mut logins: Vec<String> = vec![];
    let mut add = |acct: Option<Value>| {
        if let Some(k) = acct.as_ref().and_then(login_key) {
            if !logins.contains(&k) {
                logins.push(k);
            }
        }
    };
    let main = paths.main.account()?;
    let main_listed = main
        .as_ref()
        .and_then(email_of)
        .is_some_and(|e| list.by_email(&e).is_some());
    if main_listed {
        add(main);
    }
    for a in &list.accounts {
        add(kept_account(paths, a));
    }
    if logins.len() < 2 {
        return Ok(0);
    }
    paths.main.approve_moves(&logins)
}

/// Whether an account at this address may have the id `name`: nothing is in that id's folder, or
/// what is there is its own.
pub fn folder_free(paths: &Paths, name: &str, email: &str) -> bool {
    let slot = paths.account_slot(name);
    match slot.account().ok().flatten().as_ref().and_then(email_of) {
        Some(e) => e.eq_ignore_ascii_case(email),
        None => !matches!(slot.oauth(), Ok(Some(_)) | Err(_)),
    }
}

/// Debug helper: a fingerprint line for a slot.
pub fn describe(slot: &Slot) -> String {
    match slot.oauth().ok().flatten() {
        Some(o) => {
            let t = TokenInfo::of(&o);
            format!("access {} refresh {}", t.access, t.refresh)
        }
        None => format!("no tokens ({})", fp("")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::atomic_write;
    use serde_json::json;
    use std::path::PathBuf;

    fn setup(tag: &str) -> (Paths, AccountList, PathBuf) {
        let root = std::env::temp_dir().join(format!("bascule-vault-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let mut p = Paths::from_env();
        p.state = root.join("state");
        p.vault = root.join("state/accounts");
        p.config_dir = root.join("config");
        p.files_only = true;
        p.main = Slot::config_dir(root.join("main")).files_only();
        let list: AccountList = toml::from_str(
            "[[account]]\nname=\"a\"\nemail=\"a@x.io\"\n[[account]]\nname=\"b\"\nemail=\"b@x.io\"\n",
        )
        .unwrap();
        atomic_write(&p.main.creds, &json!({"mcpOAuth": {"keep": true}, "claudeAiOauth": {"accessToken": "A1", "refreshToken": "AR"}})).unwrap();
        atomic_write(
            &p.main.conf,
            &json!({"oauthAccount": {"emailAddress": "a@x.io"}, "other": 1}),
        )
        .unwrap();
        let b = p.account_slot("b");
        atomic_write(
            &b.creds,
            &json!({"claudeAiOauth": {"accessToken": "B1", "refreshToken": "BR"}}),
        )
        .unwrap();
        atomic_write(
            &b.conf,
            &json!({"oauthAccount": {"emailAddress": "b@x.io"}}),
        )
        .unwrap();
        (p, list, root)
    }

    #[test]
    fn moves_between_listed_accounts_are_approved_both_ways() {
        let (p, list, root) = setup("moves");
        let ida = json!({"emailAddress": "a@x.io", "accountUuid": "ua", "organizationUuid": "oa"});
        atomic_write(
            &p.main.conf,
            &json!({"oauthAccount": ida, "approvedAccountMoves": {"login:x:y>login:z:w": true}, "other": 1}),
        )
        .unwrap();
        let idb = json!({"emailAddress": "b@x.io", "accountUuid": "ub", "organizationUuid": "ob"});
        p.account_slot("b").set_account(Some(&idb)).unwrap();
        // Not in the list: never approved.
        let c = p.account_slot("c");
        atomic_write(
            &c.conf,
            &json!({"oauthAccount": {"emailAddress": "c@x.io", "accountUuid": "uc", "organizationUuid": "oc"}}),
        )
        .unwrap();
        assert_eq!(approve_moves(&p, &list).unwrap(), 2);
        let conf: Value = serde_json::from_slice(&std::fs::read(&p.main.conf).unwrap()).unwrap();
        let moves = conf["approvedAccountMoves"].as_object().unwrap();
        assert_eq!(moves.len(), 3);
        assert_eq!(moves["login:ua:oa>login:ub:ob"], true);
        assert_eq!(moves["login:ub:ob>login:ua:oa"], true);
        assert_eq!(moves["login:x:y>login:z:w"], true);
        assert_eq!(conf["other"], 1);
        // Nothing missing: nothing written.
        assert_eq!(approve_moves(&p, &list).unwrap(), 0);
        // After a switch the vault keeps a's object: still the same two entries.
        switch(&p, &list, "b").unwrap();
        assert_eq!(approve_moves(&p, &list).unwrap(), 0);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn accounts_without_ids_approve_nothing() {
        let (p, list, root) = setup("moves1");
        assert_eq!(approve_moves(&p, &list).unwrap(), 0);
        let conf: Value = serde_json::from_slice(&std::fs::read(&p.main.conf).unwrap()).unwrap();
        assert!(conf.get("approvedAccountMoves").is_none());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn switch_moves_tokens_and_keeps_other_keys() {
        let (p, list, root) = setup("switch");
        let r = switch(&p, &list, "b").unwrap();
        assert_eq!(r.from.as_deref(), Some("a"));
        let main = p.main.oauth().unwrap().unwrap();
        assert_eq!(main["accessToken"], "B1");
        assert_eq!(p.main.email().as_deref(), Some("b@x.io"));
        let creds: Value = serde_json::from_slice(&std::fs::read(&p.main.creds).unwrap()).unwrap();
        assert_eq!(creds["mcpOAuth"]["keep"], true);
        let conf: Value = serde_json::from_slice(&std::fs::read(&p.main.conf).unwrap()).unwrap();
        assert_eq!(conf["other"], 1);
        assert!(
            p.account_slot("b").oauth().unwrap().is_none(),
            "incoming entry is checked out"
        );
        assert_eq!(
            p.account_slot("a").oauth().unwrap().unwrap()["refreshToken"],
            "AR"
        );
        assert_eq!(
            p.account_slot("b").email().as_deref(),
            Some("b@x.io"),
            "account object kept"
        );
        let s = states(&p, &list).unwrap();
        assert_eq!(s[0].place, Where::Resting);
        assert_eq!(s[1].place, Where::Active);
        // and back
        switch(&p, &list, "a").unwrap();
        assert_eq!(p.main.oauth().unwrap().unwrap()["accessToken"], "A1");
        assert_eq!(
            p.account_slot("b").oauth().unwrap().unwrap()["accessToken"],
            "B1"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn refuses_unknown_active_account_and_self_switch() {
        let (p, list, root) = setup("refuse");
        assert!(switch(&p, &list, "a").is_err());
        atomic_write(
            &p.main.conf,
            &json!({"oauthAccount": {"emailAddress": "z@x.io"}}),
        )
        .unwrap();
        let e = switch(&p, &list, "b").unwrap_err().to_string();
        assert!(e.contains("not in accounts.toml"), "{e}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn one_account_is_looked_at_without_reading_the_others() {
        use crate::store::{sim, Step};
        use std::{cell::RefCell, rc::Rc};
        let (p, mut list, root) = setup("one");
        list.add("c@x.io").unwrap();
        // Sign-ins that say whose they are, as Claude Code makes them, good for a while.
        let later = chrono::Utc::now().timestamp_millis() + 3_600_000;
        for (n, place) in [("a", &p.main), ("b", &p.account_slot("b"))] {
            let ids = json!({"emailAddress": format!("{n}@x.io"), "accountUuid": n, "organizationUuid": n});
            p.account_slot(n).set_account(Some(&ids)).unwrap();
            let oauth = json!({"accessToken": n, "refreshToken": n, "expiresAt": later,
                "accountUuid": n, "organizationUuid": n});
            place.set_oauth(Some(&oauth)).unwrap();
        }
        for st in states(&p, &list).unwrap() {
            let reads = Rc::new(RefCell::new(vec![]));
            let into = reads.clone();
            let hook = move |s: Step| {
                if let Step::Read(f) = s {
                    if f.ends_with(".credentials.json") {
                        let folder = f.parent().and_then(|d| d.file_name()).unwrap();
                        into.borrow_mut()
                            .push(folder.to_string_lossy().into_owned());
                    }
                }
                Ok(())
            };
            let place = if st.name == "a" {
                p.main.clone()
            } else {
                p.account_slot(&st.name)
            };
            let one = sim::run(hook, || {
                let one = state_of(&p, &list, &st.name).unwrap().unwrap();
                // What a quota read then asks for.
                (one, fresh_access(&place, st.name == "a", 600_000).unwrap())
            });
            let Ok((one, token)) = one else {
                unreachable!()
            };
            assert_eq!((&one.place, &one.token), (&st.place, &st.token));
            assert_eq!(
                token.as_deref(),
                (st.name != "c").then_some(st.name.as_str())
            );
            let want: &[&str] = match st.name.as_str() {
                "a" => &["main", "main"],
                n => &["main", n, n],
            };
            assert_eq!(*reads.borrow(), want);
        }
        assert!(state_of(&p, &list, "nobody").unwrap().is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Windows' Credential Manager turned on: Claude Code reads its file until its next refresh, which takes
    /// the sign-in out of reach and removes the file.
    #[test]
    fn a_sign_in_is_moved_until_claude_code_takes_it_out_of_reach() {
        use crate::credman::{tests::turned_on_in, Credman};
        let (p, list, root) = setup("credman");
        let soon = chrono::Utc::now().timestamp_millis() + 30_000;
        let sign_in = |t: &str, days: i64| {
            json!({"accessToken": t, "refreshToken": t, "expiresAt": soon,
                "refreshTokenExpiresAt": soon + days * 86_400_000})
        };
        p.main.set_oauth(Some(&sign_in("A1", 3))).unwrap();
        let (a, b) = (p.account_slot("a"), p.account_slot("b"));
        let refused = |r: Result<()>| {
            let e = format!("{:#}", r.unwrap_err());
            assert!(e.contains("Windows' Credential Manager (turned on"), "{e}");
        };
        let wait = std::time::Duration::from_millis(300);
        let lock = p.main.dir.join(".oauth_refresh.lock");
        turned_on_in(&p.main, || {
            // No Claude Code is run there: it would be the one that takes it. (Were it not refused, none
            // would start here either: the token is being renewed.)
            std::fs::create_dir(&lock).unwrap();
            refused(refresh(&p.main, false, 600_000));
            refused(renew_refused(&p.main, false));
            std::fs::remove_dir(&lock).unwrap();
            // The file is still read: sign-ins go in and out as ever.
            switch(&p, &list, "b").unwrap();
            switch(&p, &list, "a").unwrap();
            assert_eq!(custody(&p), ["A1", "a@x.io", "", "BR"]);
            assert_eq!(states(&p, &list).unwrap()[0].credential_manager, None);

            // Claude Code's refresh. A new sign-in of a waits to go in its place.
            std::fs::remove_file(&p.main.creds).unwrap();
            a.set_oauth(Some(&sign_in("A2", 30))).unwrap();
            let all =
                || [&p.main, &a, &b].map(|s| [&s.creds, &s.conf].map(|f| std::fs::read(f).ok()));
            let before = all();
            refused(switch(&p, &list, "b").map(|_| ()));
            refused(place(&p, &list, "a", &a, wait, true).map(|_| ()));
            // At once, even while Claude Code holds a lock.
            std::fs::create_dir(&lock).unwrap();
            refused(switch_within(&p, &list, "b", wait).map(|_| ()));
            std::fs::remove_dir(&lock).unwrap();
            assert_eq!(waiting(&p, &list), None);
            heal(&p, &list).unwrap();
            assert_eq!(all(), before);
            // a is in use all the same: neither signed out nor ended.
            let s = states(&p, &list).unwrap();
            assert_eq!(s[0].place, Where::Active);
            assert_eq!(s[0].credential_manager, Some(Credman::Anthropic));
            assert!(s[0].ended.is_none() && s[0].token.is_none());
            assert_eq!(s[1].place, Where::Resting);
            assert_eq!(s[1].credential_manager, None);
        });
        // Turned off again: a's new sign-in is all there is, and it goes in its place.
        assert_eq!(states(&p, &list).unwrap()[0].place, Where::Resting);
        assert_eq!(waiting(&p, &list).as_deref(), Some("a"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn heal_removes_duplicate_copy() {
        let (p, list, root) = setup("heal");
        let a = p.account_slot("a");
        a.set_oauth(Some(&json!({"accessToken": "A1", "refreshToken": "AR"})))
            .unwrap();
        assert_eq!(heal(&p, &list).unwrap().removed_copies, ["a"]);
        assert!(a.oauth().unwrap().is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recheck_restores_reverted_account() {
        let (p, list, root) = setup("recheck");
        switch(&p, &list, "b").unwrap();
        p.main
            .set_account(Some(&json!({"emailAddress": "a@x.io"})))
            .unwrap();
        assert!(recheck_account(&p, &list, "b").unwrap());
        assert_eq!(p.main.email().as_deref(), Some("b@x.io"));
        assert!(!recheck_account(&p, &list, "b").unwrap());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The block Claude Code (2.1.352) leaves once a sign-in's 30 days are over: no tokens,
    /// `expiresAt: 0`, `loginEnded`, the plan and account fields kept.
    fn ended_block() -> Value {
        json!({"expiresAt": 0, "loginEnded": "time_limit", "refreshTokenExpiresAt": 1_700_000_000_000_i64,
            "subscriptionType": "max", "rateLimitTier": "default_claude_max_20x", "scopes": ["user:inference"],
            "accountUuid": "u-b", "organizationUuid": "o-b"})
    }

    #[test]
    fn an_ended_sign_in_is_signed_out_and_never_switched_to() {
        let (p, list, root) = setup("ended");
        let b = p.account_slot("b");
        b.set_oauth(Some(&ended_block())).unwrap();
        let s = states(&p, &list).unwrap();
        assert_eq!(s[1].place, Where::SignedOut);
        assert_eq!(s[1].ended.as_deref(), Some("time_limit"));
        assert_eq!(
            s[1].token.as_ref().unwrap().tier.as_deref(),
            Some("default_claude_max_20x"),
            "the plan stays readable"
        );
        assert_eq!(s[0].place, Where::Active);
        assert_eq!(s[0].ended, None);
        let e = switch(&p, &list, "b").unwrap_err().to_string();
        assert!(e.contains("sign-in ended (time_limit)"), "{e}");
        // Nothing moved: Claude Code keeps a's tokens, b keeps why it ended.
        assert_eq!(p.main.oauth().unwrap().unwrap()["refreshToken"], "AR");
        assert_eq!(b.oauth().unwrap().unwrap()["loginEnded"], "time_limit");
        // Claude Code is never run for it, and it has no access token to read quotas with.
        assert!(refresh(&b, false, i64::MAX).is_ok());
        assert_eq!(fresh_access(&b, false, 600_000).unwrap(), None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_active_account_whose_sign_in_ended_can_be_switched_away_from() {
        let (p, list, root) = setup("ended-active");
        p.main.set_oauth(Some(&ended_block())).unwrap();
        let s = states(&p, &list).unwrap();
        assert_eq!(
            active_account(&p, &list).map(|a| a.name.as_str()),
            Some("a")
        );
        assert_eq!(s[0].place, Where::SignedOut, "Claude Code is signed out");
        assert_eq!(s[0].ended.as_deref(), Some("time_limit"));
        // An ended block in Claude Code's place is no live token: heal leaves other ended
        // entries alone (they share its empty fingerprint).
        let b = p.account_slot("b");
        let usable = b.oauth().unwrap().unwrap();
        b.set_oauth(Some(&ended_block())).unwrap();
        assert!(heal(&p, &list).unwrap().is_empty());
        assert!(b.oauth().unwrap().is_some());
        b.set_oauth(Some(&usable)).unwrap();
        let r = switch(&p, &list, "b").unwrap();
        assert_eq!(r.from.as_deref(), Some("a"));
        assert_eq!(p.main.oauth().unwrap().unwrap()["refreshToken"], "BR");
        // The ended block went back to a's entry, with its reason.
        let s = states(&p, &list).unwrap();
        assert_eq!(s[0].place, Where::SignedOut);
        assert_eq!(s[0].ended.as_deref(), Some("time_limit"));
        assert_eq!(s[1].place, Where::Active);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_ended_block_never_replaces_a_new_sign_in() {
        // a's sign-in ended in Claude Code's place while a new sign-in of a was being written to
        // its vault entry: switching away keeps the new one.
        let (p, list, root) = setup("ended-new");
        p.main.set_oauth(Some(&ended_block())).unwrap();
        let a = p.account_slot("a");
        a.set_oauth(Some(&json!({"accessToken": "A9", "refreshToken": "AR9"})))
            .unwrap();
        switch(&p, &list, "b").unwrap();
        assert_eq!(a.oauth().unwrap().unwrap()["refreshToken"], "AR9");
        let s = states(&p, &list).unwrap();
        assert_eq!(s[0].place, Where::Resting);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_renewal_not_yet_moved_in_survives_a_switch_away() {
        // a is active and its sign-in ends soon; its renewal landed in its vault entry, and a
        // switch away runs before it moved into Claude Code's place: the renewal is kept.
        let (p, list, root) = setup("renewed");
        let now = chrono::Utc::now().timestamp_millis();
        let day = 86_400_000;
        p.main
            .set_oauth(Some(&json!({"accessToken": "A1", "refreshToken": "AR", "refreshTokenExpiresAt": now + day})))
            .unwrap();
        let a = p.account_slot("a");
        a.set_oauth(Some(&json!({"accessToken": "A2", "refreshToken": "AR2", "refreshTokenExpiresAt": now + 30 * day})))
            .unwrap();
        let r = switch(&p, &list, "b").unwrap();
        assert_eq!(a.oauth().unwrap().unwrap()["refreshToken"], "AR2");
        assert_eq!(
            r.checked_in.as_deref(),
            Some(crate::store::fp("AR2").as_str())
        );
        // An older sign-in left in the entry is replaced as before.
        switch(&p, &list, "a").unwrap();
        a.set_oauth(Some(&json!({"accessToken": "A0", "refreshToken": "AR0", "refreshTokenExpiresAt": now + 2 * day})))
            .unwrap();
        switch(&p, &list, "b").unwrap();
        assert_eq!(a.oauth().unwrap().unwrap()["refreshToken"], "AR2");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn renewal_is_asked_days_before_the_sign_in_ends() {
        let (p, list, root) = setup("renew");
        let now = chrono::Utc::now().timestamp_millis();
        let day = 86_400_000;
        let b = p.account_slot("b");
        b.set_oauth(Some(&json!({"accessToken": "B1", "refreshToken": "BR", "refreshTokenExpiresAt": now + 2 * day})))
            .unwrap();
        p.main
            .set_oauth(Some(&json!({"accessToken": "A1", "refreshToken": "AR", "refreshTokenExpiresAt": now + 20 * day})))
            .unwrap();
        let s = states(&p, &list).unwrap();
        assert_eq!(renew_by(&s[0], now, 3), None);
        assert_eq!(renew_by(&s[1], now, 3), Some(now + 2 * day));
        assert_eq!(renew_by(&s[1], now, 1), None);
        // The active account too.
        assert_eq!(renew_by(&s[0], now, 30), Some(now + 20 * day));
        // Not once it ended: that is no renewal but a sign-in.
        b.set_oauth(Some(&ended_block())).unwrap();
        let s = states(&p, &list).unwrap();
        assert_eq!(renew_by(&s[1], now, 3), None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_valid_token_is_not_refreshed() {
        // Claude Code is not run (CI has none): a token valid past the margin, or no token at
        // all, needs nothing.
        let (p, _, root) = setup("fresh");
        let b = p.account_slot("b");
        let later = chrono::Utc::now().timestamp_millis() + 3_600_000;
        atomic_write(&b.creds, &json!({"claudeAiOauth": {"accessToken": "B2", "refreshToken": "BR", "expiresAt": later}})).unwrap();
        assert_eq!(
            fresh_access(&b, false, 600_000).unwrap().as_deref(),
            Some("B2")
        );
        let none = p.account_slot("nobody");
        assert!(refresh(&none, false, 600_000).is_ok());
        let _ = std::fs::remove_dir_all(root);
    }

    // ---- each fault that lost or mixed up a sign-in, by itself (`sim` tries them all together) ----

    /// The refresh token a slot holds ("" for none).
    fn rt(s: &Slot) -> String {
        s.oauth()
            .unwrap()
            .and_then(|o| o["refreshToken"].as_str().map(str::to_string))
            .unwrap_or_default()
    }

    /// Claude Code's place, the account named there, and the vault entries of a and b.
    fn custody(p: &Paths) -> [String; 4] {
        [
            rt(&p.main),
            p.main.email().unwrap_or_default(),
            rt(&p.account_slot("a")),
            rt(&p.account_slot("b")),
        ]
    }

    /// Sign-ins that say whose they are, as Claude Code makes them since December 2026.
    fn with_ids(p: &Paths) {
        for (slot, n) in [(&p.main, "a"), (&p.account_slot("b"), "b")] {
            let id = |k: &str| json!(format!("{k}-{n}"));
            let mut o = slot.oauth().unwrap().unwrap();
            o["accountUuid"] = id("u");
            o["organizationUuid"] = id("o");
            slot.set_oauth(Some(&o)).unwrap();
            slot.set_account(Some(&json!({"emailAddress": format!("{n}@x.io"),
                "accountUuid": id("u"), "organizationUuid": id("o")})))
                .unwrap();
        }
    }

    fn also_c(p: &Paths, list: &mut AccountList) {
        list.add("c@x.io").unwrap();
        let c = p.account_slot("c");
        c.set_oauth(Some(&json!({"accessToken": "C1", "refreshToken": "CR"})))
            .unwrap();
        c.set_account(Some(&json!({"emailAddress": "c@x.io"})))
            .unwrap();
    }

    #[test]
    fn the_token_that_serves_is_kept_when_both_places_have_the_sign_in() {
        // The same sign-in twice, the vault entry's refreshed last: its end moved by the time an answer
        // takes, either way.
        for moved in [-400, 400] {
            let (p, list, root) = setup(&format!("fresher{moved}"));
            let now = chrono::Utc::now().timestamp_millis();
            let block = |t: &str, expires: i64, ends: i64| {
                json!({"accessToken": t, "refreshToken": t, "expiresAt": now + expires,
                    "refreshTokenExpiresAt": now + 20 * 86_400_000 + ends})
            };
            p.main.set_oauth(Some(&block("A1", 0, 0))).unwrap();
            let a = p.account_slot("a");
            a.set_oauth(Some(&block("A2", 28_800_000, moved))).unwrap();
            heal(&p, &list).unwrap();
            assert_eq!(rt(&a), "A2", "the older one is the copy");
            switch(&p, &list, "b").unwrap();
            assert_eq!(custody(&p), ["BR", "b@x.io", "A2", ""]);
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    /// Run a switch to b with this done once, right after the file `at` was replaced.
    fn switched_while(
        (p, list): (&Paths, &AccountList),
        at: PathBuf,
        does: impl Fn() + 'static,
    ) -> Result<SwitchReport> {
        use crate::store::Step;
        let (mut replaced, mut done) = (false, false);
        let hook = move |s: Step| {
            if replaced && !done {
                done = true;
                does();
            }
            replaced |= matches!(s, Step::Replace(f) if f == at);
            Ok(())
        };
        match crate::store::sim::run(hook, || switch(p, list, "b")) {
            Ok(r) => r,
            Err(_) => unreachable!("nothing kills it"),
        }
    }

    #[test]
    fn a_program_that_ignores_the_locks_loses_nobodys_sign_in() {
        // It puts back the credentials it read before, over those just written.
        let (p, list, root) = setup("ignores");
        let (creds, older) = (p.main.creds.clone(), std::fs::read(&p.main.creds).unwrap());
        switched_while((&p, &list), creds.clone(), move || {
            std::fs::write(&creds, &older).unwrap()
        })
        .unwrap();
        assert_eq!(custody(&p), ["BR", "b@x.io", "AR", ""]);
        std::fs::remove_dir_all(root).unwrap();

        // It writes in the entry where the outgoing sign-in was just kept; or takes a lock away, as
        // after a computer that slept for long.
        for what in ["entry", "lock"] {
            let (p, list, root) = setup(what);
            let kept = p.account_slot("a").creds;
            let lock = p.main.dir.join(".oauth_refresh.lock");
            let file = kept.clone();
            let e = switched_while((&p, &list), kept, move || {
                if what == "entry" {
                    std::fs::write(&file, "{}").unwrap();
                } else {
                    std::fs::remove_dir(&lock).unwrap();
                    std::fs::create_dir(&lock).unwrap();
                }
            });
            let e = format!("{:#}", e.unwrap_err());
            assert!(
                e.contains("nothing was changed") || e.contains("undone"),
                "{e}"
            );
            let c = custody(&p);
            assert!(c[0] == "AR" && c[3] == "BR", "{what}: {c:?}, {e}");
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn a_disk_that_fills_up_in_the_middle_leaves_no_second_copy() {
        use crate::store::Step;
        let (p, list, root) = setup("fills");
        let (main, mut written) = (p.main.creds.clone(), false);
        let hook = move |s: Step| match s {
            // Error 28 (112 on Windows): no space left on the device.
            Step::Write(_) if written => Err(std::io::Error::from_raw_os_error(28)),
            Step::Replace(f) => {
                written |= f == main;
                Ok(())
            }
            _ => Ok(()),
        };
        let r = crate::store::sim::run(hook, || switch(&p, &list, "b"));
        assert!(matches!(r, Ok(Ok(_))));
        assert_eq!(custody(&p)[0], "BR");
        assert_eq!(
            [rt(&p.account_slot("a")), rt(&p.account_slot("b"))],
            ["AR", ""]
        );
        // There is room again: the name is put right.
        heal(&p, &list).unwrap();
        assert_eq!(custody(&p), ["BR", "b@x.io", "AR", ""]);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Somebody signs in to Claude Code between a switch's tokens and its name: theirs is the one that stays.
    #[test]
    fn a_name_never_goes_over_the_one_of_a_later_sign_in() {
        use crate::store::Step;
        let (p, mut list, root) = setup("late");
        with_ids(&p);
        also_c(&p, &mut list);
        let (main, c) = (p.main.clone(), p.account_slot("c"));
        let mut new = c.oauth().unwrap().unwrap();
        new["refreshToken"] = json!("CR-2");
        let name = c.account().unwrap().unwrap();
        let (lock, mut done) = (main.conf_lock().0, false);
        let hook = move |s: Step| {
            if matches!(s, Step::Lock(l) if l == lock) && !done {
                done = true;
                main.put_oauth(Some(&new)).unwrap();
                main.set_account(Some(&name)).unwrap();
            }
            Ok(())
        };
        let r = crate::store::sim::run(hook, || switch(&p, &list, "b"));
        let r = r.ok().unwrap().unwrap();
        assert!(!r.account_written && r.name_error.is_none());
        assert_eq!(custody(&p)[..2], ["CR-2", "c@x.io"]);
        assert_eq!(active_account(&p, &list).unwrap().name, "c");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_sign_in_found_in_the_entry_of_the_account_that_is_left_is_kept() {
        // b's, in the entry of a: put there by a switch of an older version, under the wrong name.
        let (p, mut list, root) = setup("found");
        with_ids(&p);
        also_c(&p, &mut list);
        let b = p.account_slot("b");
        let theirs = b.oauth().unwrap().unwrap();
        b.set_oauth(None).unwrap();
        p.account_slot("a").set_oauth(Some(&theirs)).unwrap();
        switch(&p, &list, "c").unwrap();
        assert_eq!(custody(&p), ["CR", "c@x.io", "AR", "BR"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_new_sign_in_never_goes_over_another_accounts_nor_an_older_one_over_a_newer() {
        let (p, mut list, root) = setup("over");
        with_ids(&p);
        also_c(&p, &mut list);
        // A sign-in of a, which rests nowhere, filed in the entry of c; a new one of c comes.
        let day = 86_400_000;
        let now = chrono::Utc::now().timestamp_millis();
        let block = |n: &str, t: &str, days: i64| {
            json!({"accessToken": t, "refreshToken": t, "refreshTokenExpiresAt": now + days * day,
                "accountUuid": format!("u-{n}"), "organizationUuid": format!("o-{n}")})
        };
        let c = p.account_slot("c");
        c.set_oauth(Some(&block("z", "ZR", 20))).unwrap();
        let aside = p.account_slot(".signin-c");
        aside.set_oauth(Some(&block("c", "CR2", 30))).unwrap();
        aside
            .set_account(Some(&json!({"emailAddress": "c@x.io"})))
            .unwrap();
        let e = place(&p, &list, "c", &aside, PATIENCE, false).unwrap_err();
        assert!(e.to_string().contains("another account"), "{e:#}");
        assert_eq!([rt(&c), rt(&aside)], ["ZR", "CR2"]);
        // An older sign-in of the account in use, left in its entry, is not a new one that waits.
        let a = p.account_slot("a");
        a.set_account(p.main.account().unwrap().as_ref()).unwrap();
        p.main.set_oauth(Some(&block("a", "AR", 20))).unwrap();
        a.set_oauth(Some(&block("a", "AR0", 10))).unwrap();
        assert_eq!(waiting(&p, &list), None);
        a.set_oauth(Some(&block("a", "AR2", 30))).unwrap();
        assert_eq!(waiting(&p, &list).as_deref(), Some("a"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_login_of_an_account_with_an_older_sign_in_is_known_for_its_own() {
        // No ids in the tokens yet, and nothing kept of who a is but `.claude.json`.
        let (p, list, root) = setup("older-login");
        let who = |n: &str| {
            json!({"emailAddress": format!("{n}@x.io"), "accountUuid": format!("u-{n}"),
                "organizationUuid": format!("o-{n}")})
        };
        p.main.set_account(Some(&who("a"))).unwrap();
        heal(&p, &list).unwrap();
        // A `/login` as a, during a switch to b, which writes its name last.
        let new = |n: &str| {
            json!({"accessToken": n, "refreshToken": format!("{n}-new"),
                "accountUuid": format!("u-{n}"), "organizationUuid": format!("o-{n}")})
        };
        p.main.set_oauth(Some(&new("a"))).unwrap();
        p.main.set_account(Some(&who("b"))).unwrap();
        assert_eq!(active_account(&p, &list).unwrap().name, "a");
        assert_eq!(heal(&p, &list).unwrap().renamed.as_deref(), Some("a"));
        // As somebody who is in no list, under a's name without ids: nobody's here.
        p.main.set_oauth(Some(&new("z"))).unwrap();
        p.main
            .set_account(Some(&json!({"emailAddress": "a@x.io"})))
            .unwrap();
        assert!(active_account(&p, &list).is_none());
        assert!(switch(&p, &list, "b").is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_switch_waits_for_claude_codes_renewal() {
        // Claude Code holds its lock from its request to its save.
        let (p, list, root) = setup("renewing");
        let lock = p.main.dir.join(".oauth_refresh.lock");
        std::fs::create_dir(&lock).unwrap();
        let main = p.main.clone();
        let session = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(400));
            if rt(&main) == "AR" {
                let new = json!({"accessToken": "A2", "refreshToken": "AR2"});
                main.set_oauth(Some(&new)).unwrap();
            }
            std::fs::remove_dir(&lock).unwrap();
        });
        switch(&p, &list, "b").unwrap();
        session.join().unwrap();
        assert_eq!(custody(&p), ["BR", "b@x.io", "AR2", ""]);
        // One that lasts: nothing changes, and the error says that it can be tried again.
        let lock = p.account_slot("a").dir.join(".oauth_refresh.lock");
        std::fs::create_dir(&lock).unwrap();
        let e = switch_within(&p, &list, "a", std::time::Duration::from_millis(100)).unwrap_err();
        assert!(crate::claude_locks::busy(&e), "{e:#}");
        assert_eq!(custody(&p), ["BR", "b@x.io", "AR2", ""]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn no_change_of_claude_json_is_lost() {
        let (p, list, root) = setup("conf");
        let lock = p.main.conf_lock().0;
        std::fs::create_dir(&lock).unwrap();
        let mut conf: Value =
            serde_json::from_slice(&std::fs::read(&p.main.conf).unwrap()).unwrap();
        conf["projects"] = json!({"/w": {"hasTrustDialogAccepted": true}});
        let main = p.main.clone();
        let session = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(400));
            atomic_write(&main.conf, &conf).unwrap();
            std::fs::remove_dir(&lock).unwrap();
        });
        switch(&p, &list, "b").unwrap();
        session.join().unwrap();
        let conf: Value = serde_json::from_slice(&std::fs::read(&p.main.conf).unwrap()).unwrap();
        assert_eq!(conf["oauthAccount"]["emailAddress"], "b@x.io");
        assert_eq!(conf["projects"]["/w"]["hasTrustDialogAccepted"], true);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn two_switches_in_a_row_under_a_session_that_puts_the_older_name_back() {
        for ids in [true, false] {
            let (p, mut list, root) = setup(&format!("row-{ids}"));
            also_c(&p, &mut list);
            if ids {
                with_ids(&p);
            }
            let older = std::fs::read(&p.main.conf).unwrap();
            switch(&p, &list, "b").unwrap();
            // The session writes the whole file from its copy: "a" again, over b's tokens.
            std::fs::write(&p.main.conf, &older).unwrap();
            assert_eq!(p.main.email().as_deref(), Some("a@x.io"));
            assert_eq!(active_account(&p, &list).unwrap().name, "b");
            let s = states(&p, &list).unwrap();
            assert_eq!(
                (&s[0].place, &s[1].place),
                (&Where::Resting, &Where::Active)
            );
            let r = switch(&p, &list, "c").unwrap();
            assert_eq!(r.from.as_deref(), Some("b"));
            assert_eq!(custody(&p), ["CR", "c@x.io", "AR", "BR"]);
            assert_eq!(rt(&p.account_slot("c")), "");
            // Each entry kept its own account's name.
            for n in ["a", "b", "c"] {
                let named = p.account_slot(n).email();
                assert_eq!(named, Some(format!("{n}@x.io")));
            }
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn an_older_recheck_leaves_a_newer_switch_alone() {
        let (p, mut list, root) = setup("recheck2");
        also_c(&p, &mut list);
        switch(&p, &list, "b").unwrap();
        switch(&p, &list, "c").unwrap();
        assert!(!recheck_account(&p, &list, "b").unwrap());
        assert_eq!(p.main.email().as_deref(), Some("c@x.io"));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// `.claude.json` cannot be written: a link (dotfiles in a repository), a file held or mounted.
    #[cfg(unix)]
    #[test]
    fn a_claude_json_that_cannot_be_written_loses_no_sign_in() {
        let (p, mut list, root) = setup("link");
        also_c(&p, &mut list);
        let real = root.join("dotfiles.json");
        std::fs::rename(&p.main.conf, &real).unwrap();
        std::os::unix::fs::symlink(&real, &p.main.conf).unwrap();
        // The sessions go by the tokens: they move, and the name waits.
        let r = switch(&p, &list, "b").unwrap();
        assert!(!r.account_written && r.name_error.unwrap().contains("symlink"));
        assert_eq!(custody(&p), ["BR", "a@x.io", "AR", ""]);
        assert_eq!(active_account(&p, &list).unwrap().name, "b");
        let r = switch(&p, &list, "c").unwrap();
        assert_eq!(r.from.as_deref(), Some("b"));
        assert_eq!(custody(&p), ["CR", "a@x.io", "AR", "BR"]);
        // Once it can be written, it names the account in place.
        assert!(misnamed(&p, &list));
        std::fs::remove_file(&p.main.conf).unwrap();
        std::fs::rename(&real, &p.main.conf).unwrap();
        assert_eq!(heal(&p, &list).unwrap().renamed.as_deref(), Some("c"));
        assert_eq!(p.main.email().as_deref(), Some("c@x.io"));
        assert!(!misnamed(&p, &list));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_switch_of_an_older_version_cut_halfway_is_finished_not_mislabelled() {
        // 0.18.1, stopped between the credentials and `.claude.json`: b's tokens under a's name.
        let (p, list, root) = setup("older");
        p.account_slot("a")
            .set_oauth(Some(&json!({"accessToken": "A1", "refreshToken": "AR"})))
            .unwrap();
        p.main
            .set_oauth(Some(&json!({"accessToken": "B1", "refreshToken": "BR"})))
            .unwrap();
        let healed = heal(&p, &list).unwrap();
        assert_eq!(healed.removed_copies, ["b"]);
        assert_eq!(healed.renamed.as_deref(), Some("b"));
        assert_eq!(custody(&p), ["BR", "b@x.io", "AR", ""]);
        assert!(heal(&p, &list).unwrap().is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_sign_in_filed_under_another_account_goes_back_to_its_own() {
        // What 0.18.1 left once it had mixed them up: b's tokens in a's entry, c in use.
        let (p, mut list, root) = setup("refile");
        with_ids(&p);
        also_c(&p, &mut list);
        switch(&p, &list, "c").unwrap();
        let (a, b) = (p.account_slot("a"), p.account_slot("b"));
        let theirs = b.oauth().unwrap();
        a.set_oauth(theirs.as_ref()).unwrap();
        b.set_oauth(None).unwrap();
        let s = states(&p, &list).unwrap();
        assert_eq!(s[0].place, Where::SignedOut, "b's sign-in is not a's");
        let e = switch(&p, &list, "a").unwrap_err().to_string();
        assert!(e.contains("holds the sign-in of 'b'"), "{e}");
        let healed = heal(&p, &list).unwrap();
        assert_eq!(healed.refiled, [("a".to_string(), "b".to_string())]);
        assert_eq!(custody(&p), ["CR", "c@x.io", "", "BR"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_entry_without_its_account_object_gets_one_from_its_tokens() {
        // Claude Code killed at the end of a sign-in leaves the tokens and no `oauthAccount`.
        let (p, list, root) = setup("noname");
        with_ids(&p);
        p.account_slot("b").set_account(None).unwrap();
        let r = switch(&p, &list, "b").unwrap();
        assert!(r.account_written);
        let named = p.main.account().unwrap().unwrap();
        assert_eq!(named["emailAddress"], "b@x.io");
        assert_eq!(named["accountUuid"], "u-b");
        assert_eq!(named["organizationUuid"], "o-b");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_account_whose_address_changed_at_anthropic_stays_in_use() {
        let (p, list, root) = setup("address");
        with_ids(&p);
        assert!(heal(&p, &list).unwrap().is_empty());
        // Claude Code read the profile again: a new address, the same ids.
        let mut object = p.main.account().unwrap().unwrap();
        object["emailAddress"] = json!("new-a@x.io");
        p.main.set_account(Some(&object)).unwrap();
        assert_eq!(active_account(&p, &list).unwrap().name, "a");
        assert_eq!(states(&p, &list).unwrap()[0].place, Where::Active);
        assert!(heal(&p, &list).unwrap().is_empty() && !misnamed(&p, &list));
        let new = new_address(&p, &list).unwrap();
        assert_eq!(
            (&new.0[..], &new.1["emailAddress"]),
            ("a", &json!("new-a@x.io"))
        );
        // It can be left, and taken again.
        switch(&p, &list, "b").unwrap();
        switch(&p, &list, "a").unwrap();
        assert_eq!(custody(&p), ["AR", "a@x.io", "", "BR"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn never_switches_to_an_entry_signed_in_as_someone_else() {
        let (p, list, root) = setup("someone-else");
        p.account_slot("b")
            .set_account(Some(&json!({"emailAddress": "z@x.io"})))
            .unwrap();
        let e = switch(&p, &list, "b").unwrap_err().to_string();
        assert!(e.contains("signed in as z@x.io"), "{e}");
        assert_eq!(custody(&p), ["AR", "a@x.io", "", "BR"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn one_unreadable_entry_leaves_the_others_as_they_are() {
        let (p, mut list, root) = setup("unreadable");
        also_c(&p, &mut list);
        let b = p.account_slot("b");
        for cut in ["{\"claudeAiOauth\": {", "", "\0\0\0"] {
            std::fs::write(&b.creds, cut).unwrap();
            let s = states(&p, &list).unwrap();
            assert_eq!(s[0].place, Where::Active);
            assert_eq!(s[1].place, Where::SignedOut);
            assert_eq!(s[1].ended.as_deref(), Some("unreadable"), "{cut:?}");
            assert_eq!(s[2].place, Where::Resting);
        }
        switch(&p, &list, "c").unwrap();
        switch(&p, &list, "a").unwrap();
        // A new sign-in goes over it.
        b.set_oauth(Some(&json!({"accessToken": "B2", "refreshToken": "BR2"})))
            .unwrap();
        switch(&p, &list, "b").unwrap();
        assert_eq!(custody(&p), ["BR2", "b@x.io", "AR", ""]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_empty_claude_json_is_left_to_claude_code() {
        let (p, list, root) = setup("empty");
        with_ids(&p);
        // The service's start: from then on a's sign-in is known without that file.
        assert!(heal(&p, &list).unwrap().is_empty());
        std::fs::write(&p.main.conf, "").unwrap();
        assert_eq!(active_account(&p, &list).unwrap().name, "a");
        assert!(approve_moves(&p, &list).is_err());
        let r = switch(&p, &list, "b").unwrap();
        assert!(!r.account_written);
        assert_eq!(
            std::fs::read(&p.main.conf).unwrap(),
            b"",
            "not ours to start"
        );
        assert_eq!(rt(&p.main), "BR");
        // Claude Code put its backup back.
        std::fs::write(
            &p.main.conf,
            r#"{"oauthAccount": {"emailAddress": "a@x.io"}, "mcpServers": {"x": 1}}"#,
        )
        .unwrap();
        assert_eq!(heal(&p, &list).unwrap().renamed.as_deref(), Some("b"));
        let conf: Value = serde_json::from_slice(&std::fs::read(&p.main.conf).unwrap()).unwrap();
        assert_eq!(conf["mcpServers"]["x"], 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_new_sign_in_of_the_active_account_is_found_in_its_entry_and_moved_in() {
        let (p, list, root) = setup("waiting");
        with_ids(&p);
        let ends = |at: i64, o: &Value| {
            let mut o = o.clone();
            o["refreshTokenExpiresAt"] = json!(at);
            o
        };
        let now = p.main.oauth().unwrap().unwrap();
        p.main
            .set_oauth(Some(&ends(4_000_000_000_000, &now)))
            .unwrap();
        assert_eq!(waiting(&p, &list), None);
        let a = p.account_slot("a");
        let mut new = ends(4_002_000_000_000, &now);
        new["refreshToken"] = json!("AR2");
        a.set_oauth(Some(&new)).unwrap();
        a.set_account(p.main.account().unwrap().as_ref()).unwrap();
        // It is no second copy, and heal leaves it.
        assert!(heal(&p, &list).unwrap().is_empty());
        assert_eq!(waiting(&p, &list).as_deref(), Some("a"));
        let placed = place(&p, &list, "a", &a, PATIENCE, false).unwrap();
        assert!(placed.active);
        assert_eq!(custody(&p), ["AR2", "a@x.io", "", "BR"]);
        assert_eq!(waiting(&p, &list), None);
        // Another account's never takes its place.
        let mut other = p.account_slot("b").oauth().unwrap().unwrap();
        other["refreshToken"] = json!("ZR");
        other["accountUuid"] = json!("u-z");
        let aside = p.account_slot(".aside");
        aside.set_oauth(Some(&other)).unwrap();
        aside
            .set_account(Some(
                &json!({"emailAddress": "z@x.io", "accountUuid": "u-z",
                "organizationUuid": "o-b"}),
            ))
            .unwrap();
        let e = place(&p, &list, "a", &aside, PATIENCE, false).unwrap_err();
        assert!(e.to_string().contains("signed in as z@x.io"), "{e:#}");
        assert_eq!(custody(&p), ["AR2", "a@x.io", "", "BR"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_start_removes_what_a_killed_program_left() {
        let (p, _, root) = setup("left");
        let age = |path: &std::path::Path| {
            let old = std::time::SystemTime::now() - std::time::Duration::from_secs(600);
            let f = std::fs::OpenOptions::new().write(true).open(path).unwrap();
            f.set_modified(old).unwrap();
        };
        let b = p.account_slot("b");
        let left = [
            p.main.dir.join("..credentials.json.bascule.4242.tmp"),
            b.dir.join("..credentials.json.bascule.4242.7.tmp"),
            b.dir.join(".web-session.json.bascule.4242.9.tmp"),
            p.state.join(".snapshot.json.bascule.4242.8.tmp"),
        ];
        for f in &left {
            std::fs::write(f, "{\"claudeAiOauth\": {\"refreshToken\": \"AR\"}}").unwrap();
            age(f);
        }
        let fresh = b.dir.join("..credentials.json.bascule.4243.8.tmp");
        std::fs::write(&fresh, "").unwrap();
        assert!(clean(&p));
        assert!(left.iter().all(|f| !f.exists()));
        assert!(fresh.exists(), "another program may be writing it");
        assert_eq!(custody(&p), ["AR", "a@x.io", "", "BR"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The same moves with the sign-ins in the login keychain, where Claude Code keeps them on a Mac.
    /// It adds and removes items there (their names come from the temporary folders): for a runner
    /// (`cargo test -p bascule-core --lib on_a_mac -- --ignored`).
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn on_a_mac_sign_ins_move_between_keychain_items() {
        use crate::platform::{keychain_delete, keychain_read, keychain_write};
        let (mut p, list, root) = setup("keychain");
        p.files_only = false;
        p.main = Slot::config_dir(root.join("main"));
        for n in ["a", "b"] {
            std::fs::remove_file(p.account_slot(n).creds).ok();
        }
        std::fs::remove_file(&p.main.creds).unwrap();
        let item = |s: &Slot| s.keychain.clone().unwrap();
        let slots = [p.main.clone(), p.account_slot("a"), p.account_slot("b")];
        let (service, user) = item(&p.main);
        // As Claude Code writes it: the accent of an MCP server's name escaped.
        let text = r#"{"mcpOAuth":{"Caf\u00e9":{"x":1}},"claudeAiOauth":{"accessToken":"A1","refreshToken":"AR"}}"#;
        keychain_write(&service, &user, text).unwrap();
        p.account_slot("b")
            .set_oauth(Some(&json!({"accessToken": "B1", "refreshToken": "BR"})))
            .unwrap();
        let run = || -> Result<()> {
            switch(&p, &list, "b")?;
            assert_eq!(custody(&p), ["BR", "b@x.io", "AR", ""]);
            let now = keychain_read(&service, &user)?.unwrap();
            assert!(now.contains(r"Caf\u00e9") && now.is_ascii(), "{now}");
            assert!(
                slots.iter().all(|s| !s.creds.exists()),
                "no token in a file"
            );
            switch(&p, &list, "a")?;
            assert_eq!(custody(&p), ["AR", "a@x.io", "", "BR"]);
            // An item 0.18.1 wrote with the letter itself: `security` prints it in hexadecimal.
            keychain_write(&service, &user, &text.replace("\\u00e9", "\u{e9}"))?;
            assert_eq!(rt(&p.main), "AR");
            switch(&p, &list, "b")?;
            assert_eq!(custody(&p), ["BR", "b@x.io", "AR", ""]);
            assert!(keychain_read(&service, &user)?
                .unwrap()
                .contains(r"Caf\u00e9"));
            assert!(heal(&p, &list)?.is_empty());
            Ok(())
        };
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
        for s in &slots {
            let (service, user) = item(s);
            keychain_delete(&service, &user);
        }
        std::fs::remove_dir_all(root).unwrap();
        r.unwrap().unwrap();
    }
}
