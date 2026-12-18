//! The vault: one isolated `CLAUDE_CONFIG_DIR` per account, and the switch.
//!
//! One live copy of each refresh token (docs/internals.md): the active account's tokens live in the
//! main slot (`~/.claude`), where Claude Code refreshes them; its vault entry holds no token
//! ("checked out"). A switch checks the outgoing tokens in, then writes the incoming ones.

use crate::config::{Account, AccountList};
use crate::paths::Paths;
use crate::store::{fp, login_key, private_dir, sign_in_ended, Slot, TokenInfo};
use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::Value;
use std::process::Stdio;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Where {
    /// Its tokens are in the main slot: Claude Code uses it now.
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
    /// when the block Claude Code left is no usable sign-in. The place is then `SignedOut`, the
    /// active account's included: Claude Code is signed out.
    pub ended: Option<String>,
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

/// The account whose email is in the main slot's `oauthAccount`.
pub fn active_account<'a>(paths: &Paths, list: &'a AccountList) -> Option<&'a Account> {
    paths.main.email().and_then(|e| list.by_email(&e))
}

pub fn states(paths: &Paths, list: &AccountList) -> Result<Vec<AccountState>> {
    let active = active_account(paths, list).map(|a| a.name.clone());
    let main_oauth = paths.main.oauth()?;
    let now = chrono::Utc::now().timestamp_millis();
    let mut out = vec![];
    for a in &list.accounts {
        let (oauth, place) = match &main_oauth {
            Some(o) if Some(&a.name) == active.as_ref() => (Some(o.clone()), Where::Active),
            _ => (paths.account_slot(&a.name).oauth()?, Where::Resting),
        };
        let ended = oauth.as_ref().and_then(|o| sign_in_ended(o, now));
        let place = match (&oauth, &ended) {
            (Some(_), None) => place,
            _ => Where::SignedOut,
        };
        out.push(AccountState {
            name: a.name.clone(),
            email: a.email.clone(),
            place,
            token: oauth.as_ref().map(TokenInfo::of),
            ended,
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
        .and_then(|a| a.get("emailAddress"))
        .and_then(Value::as_str)
        .is_some_and(|e| list.by_email(e).is_some());
    if main_listed {
        add(main);
    }
    for a in &list.accounts {
        let acct = paths.account_slot(&a.name).account().ok().flatten();
        let same = acct
            .as_ref()
            .and_then(|v| v.get("emailAddress"))
            .and_then(Value::as_str)
            .is_some_and(|e| e.eq_ignore_ascii_case(&a.email));
        if same {
            add(acct);
        }
    }
    if logins.len() < 2 {
        return Ok(0);
    }
    paths.main.approve_moves(&logins)
}

/// Remove a vault copy of the live tokens (left by an interrupted switch): one live copy.
pub fn heal(paths: &Paths, list: &AccountList) -> Result<Vec<String>> {
    let mut fixed = vec![];
    let Some(main) = paths.main.oauth()? else {
        return Ok(fixed);
    };
    // A block without a refresh token holds nothing live (and its "-" would match every other one).
    if main
        .get("refreshToken")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
    {
        return Ok(fixed);
    }
    let live = TokenInfo::of(&main).refresh;
    for a in &list.accounts {
        let slot = paths.account_slot(&a.name);
        if let Some(o) = slot.oauth()? {
            if TokenInfo::of(&o).refresh == live {
                slot.set_oauth(None)?;
                fixed.push(a.name.clone());
            }
        }
    }
    Ok(fixed)
}

#[derive(Clone, Debug, Serialize)]
pub struct SwitchReport {
    pub from: Option<String>,
    pub to: String,
    pub checked_in: Option<String>,
    pub now_live: String,
    pub account_written: bool,
}

/// Switch the main slot to `to`. Order: check the outgoing tokens in, write the incoming ones
/// (credentials, then `oauthAccount`), empty the incoming vault entry, verify.
pub fn switch(paths: &Paths, list: &AccountList, to: &str) -> Result<SwitchReport> {
    let target = list
        .by_name(to)
        .with_context(|| format!("unknown account '{to}' (accounts.toml)"))?;
    let from = active_account(paths, list).map(|a| a.name.clone());
    let outgoing = paths.main.oauth()?;
    if from.is_none() && outgoing.is_some() {
        bail!(
            "the account signed in to Claude Code ({}) is not in accounts.toml: add it before switching, or its tokens would be lost",
            paths.main.email().unwrap_or_else(|| "unknown".into())
        );
    }
    if from.as_deref() == Some(to) {
        bail!("{to} is already the active account");
    }
    let to_slot = paths.account_slot(to);
    let incoming = to_slot.oauth()?.with_context(|| {
        format!("{to} has no tokens in the vault: sign in first (bascule login {to})")
    })?;
    // A block Claude Code emptied would sign Claude Code out.
    if let Some(why) = sign_in_ended(&incoming, chrono::Utc::now().timestamp_millis()) {
        bail!("{to}'s Claude Code sign-in ended ({why}): sign in again first (bascule login {to})");
    }
    let incoming_account = to_slot.account()?;
    if let Some(email) = incoming_account
        .as_ref()
        .and_then(|a| a.get("emailAddress"))
        .and_then(Value::as_str)
    {
        if !email.eq_ignore_ascii_case(&target.email) {
            bail!(
                "the vault entry '{to}' is signed in as {email}, not {}",
                target.email
            );
        }
    }

    let mut checked_in = None;
    if let (Some(name), Some(out)) = (&from, &outgoing) {
        let slot = paths.account_slot(name);
        private_dir(&slot.dir)?;
        // A new sign-in that landed in the vault entry and was not yet moved into Claude Code's
        // place (a renewal, `daemon::Cmd::AdoptLogin`) stays there: an ended block, or an older
        // sign-in (it ends first), never replaces it.
        let now = chrono::Utc::now().timestamp_millis();
        let kept = slot.oauth()?.filter(|o| sign_in_ended(o, now).is_none());
        let ends = |o: &Value| TokenInfo::of(o).refresh_expires_at.unwrap_or(0);
        let newer = kept.as_ref().filter(|k| ends(k) > ends(out));
        let usable = sign_in_ended(out, now).is_none();
        if kept.is_none() || (usable && newer.is_none()) {
            slot.set_oauth(Some(out))?;
            checked_in = Some(TokenInfo::of(out).refresh);
        } else {
            checked_in = kept.as_ref().map(|k| TokenInfo::of(k).refresh);
        }
        if let Some(acct) = paths.main.account()? {
            slot.set_account(Some(&acct))?;
        }
    }
    paths.main.set_oauth(Some(&incoming))?;
    let account_written = match &incoming_account {
        Some(a) => {
            paths.main.set_account(Some(a))?;
            true
        }
        None => false,
    };
    to_slot.set_oauth(None)?;

    let live = paths
        .main
        .oauth()?
        .context("main slot empty after the switch")?;
    let want = TokenInfo::of(&incoming).refresh;
    if TokenInfo::of(&live).refresh != want {
        bail!("verification failed: the main slot holds another token than the one written (Claude Code wrote meanwhile?)");
    }
    Ok(SwitchReport {
        from,
        to: to.to_string(),
        checked_in,
        now_live: want,
        account_written,
    })
}

/// After a switch, sessions rewrite `.claude.json` often: put `oauthAccount` back if it was reverted.
pub fn recheck_account(paths: &Paths, list: &AccountList, to: &str) -> Result<bool> {
    let target = list.by_name(to).context("unknown account")?;
    if paths
        .main
        .email()
        .map(|e| e.eq_ignore_ascii_case(&target.email))
        .unwrap_or(false)
    {
        return Ok(false);
    }
    // The vault entry keeps the account object (only its tokens are checked out).
    let acct = paths
        .account_slot(to)
        .account()?
        .context("no oauthAccount kept for this account")?;
    paths.main.set_account(Some(&acct))?;
    Ok(true)
}

/// When the slot's access token expires (Unix ms; 0 without tokens).
fn expires_at(slot: &Slot) -> Result<i64> {
    Ok(slot
        .oauth()?
        .and_then(|o| o.get("expiresAt").and_then(Value::as_i64))
        .unwrap_or(0))
}

/// Run `claude <args>` on the slot (its directory as `CLAUDE_CONFIG_DIR` and working directory;
/// for the main slot no `CLAUDE_CONFIG_DIR` is set unless it is a test dir), output discarded.
fn run_claude(slot: &Slot, is_main: bool, args: &[&str], secs: u64) -> Result<()> {
    let mut cmd = crate::platform::claude();
    cmd.args(args)
        .env("DISABLE_AUTOUPDATER", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if !is_main || std::env::var_os("BASCULE_CLAUDE_DIR").is_some() {
        cmd.env("CLAUDE_CONFIG_DIR", &slot.dir)
            .current_dir(&slot.dir);
    } else {
        cmd.env_remove("CLAUDE_CONFIG_DIR");
    }
    let mut child = cmd
        .spawn()
        .with_context(|| format!("run claude {}", args.join(" ")))?;
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            bail!("claude {} did not finish in {secs} s", args.join(" "));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Have Claude Code refresh the slot's access token when it expires within `margin_ms`, and check
/// that it did (docs/internals.md). `claude auth status` refreshed an expired token until Claude
/// Code 2.1.33x; `claude mcp list` still does, as it lists the account's claude.ai connectors
/// first. That one runs in vault entries only: in the main slot it would start the user's own MCP
/// servers, and Claude Code refreshes the active account's token itself while its sessions run.
/// An error starts with `refresh:` when the token stayed expired.
pub fn refresh(slot: &Slot, is_main: bool, margin_ms: i64) -> Result<()> {
    let left =
        |s: &Slot| -> Result<i64> { Ok(expires_at(s)? - chrono::Utc::now().timestamp_millis()) };
    // Nothing to refresh: no sign-in, or one that ended (only a new sign-in helps).
    match slot.oauth()? {
        None => return Ok(()),
        Some(o) if sign_in_ended(&o, chrono::Utc::now().timestamp_millis()).is_some() => {
            return Ok(())
        }
        Some(_) if left(slot)? >= margin_ms => return Ok(()),
        Some(_) => {}
    }
    let mut tries: Vec<(&[&str], u64)> = vec![(&["auth", "status"], 60)];
    if !is_main || std::env::var_os("BASCULE_CLAUDE_DIR").is_some() {
        tries.push((&["mcp", "list"], 120));
    }
    for (args, secs) in tries {
        run_claude(slot, is_main, args, secs)?;
        if left(slot)? >= margin_ms {
            return Ok(());
        }
    }
    // Claude Code refreshes only shortly before expiry: a token still valid for a minute is used.
    if left(slot)? > 60_000 {
        return Ok(());
    }
    bail!("refresh: Claude Code did not refresh the token")
}

/// The slot's access token, refreshed first when it expires within `margin_ms`; None without a
/// usable sign-in.
pub fn fresh_access(slot: &Slot, is_main: bool, margin_ms: i64) -> Result<Option<String>> {
    refresh(slot, is_main, margin_ms)?;
    let now = chrono::Utc::now().timestamp_millis();
    Ok(slot
        .oauth()?
        .filter(|o| sign_in_ended(o, now).is_none())
        .as_ref()
        .and_then(crate::store::access_token)
        .map(str::to_string))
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
    fn heal_removes_duplicate_copy() {
        let (p, list, root) = setup("heal");
        let a = p.account_slot("a");
        a.set_oauth(Some(&json!({"accessToken": "A1", "refreshToken": "AR"})))
            .unwrap();
        assert_eq!(heal(&p, &list).unwrap(), vec!["a".to_string()]);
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
}
