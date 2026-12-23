//! Whose sign-in a place holds: the tokens say it themselves.
//!
//! Claude Code writes the person and the organization in the token block at each sign-in, and keeps
//! them at each refresh. `.claude.json` names an account too, but any session can write an older one
//! back there: the name only counts when the tokens say nothing.

use super::moves;
use crate::config::{is_email, Account, AccountList};
use crate::paths::Paths;
use crate::platform::KeychainLocked;
use crate::store::{email_of, fp, sign_in_ended, Slot, TokenInfo};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The person and the organization, under the names Claude Code gives them in the token block and
/// in `oauthAccount` alike. Hashed: they are only ever compared.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Who {
    person: String,
    org: Option<String>,
}

impl Who {
    pub fn of(v: &Value) -> Option<Who> {
        let id = |k: &str| {
            v.get(k)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(fp)
        };
        Some(Who {
            person: id("accountUuid")?,
            org: id("organizationUuid"),
        })
    }

    /// The same person, in the same organization as far as both say one.
    pub fn is(&self, other: &Who) -> bool {
        self.person == other.person
            && match (&self.org, &other.org) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            }
    }

    pub fn same_person(&self, other: &Who) -> bool {
        self.person == other.person
    }
}

const NEAR_MS: i64 = 5_000;

/// A sign-in told by what it is, without its tokens: this can be kept in a file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    /// The refresh token's fingerprint ("-": none).
    pub refresh: String,
    /// When the sign-in ends (ms): each refresh keeps it.
    pub ends: Option<i64>,
    /// When its access token ends (ms): each refresh moves it on.
    pub expires: Option<i64>,
    pub who: Option<Who>,
}

impl Mark {
    pub fn of(oauth: &Value) -> Mark {
        let t = TokenInfo::of(oauth);
        Mark {
            refresh: t.refresh,
            ends: t.refresh_expires_at,
            expires: t.expires_at,
            who: Who::of(oauth),
        }
    }

    /// Whether it has a refresh token at all.
    pub fn live(&self) -> bool {
        self.refresh != "-"
    }

    /// Whether both are one sign-in, refreshed in between or not. None when they do not say.
    pub fn same_sign_in(&self, other: &Mark) -> Option<bool> {
        if self.live() && self.refresh == other.refresh {
            return Some(true);
        }
        let known = match (&self.who, &other.who) {
            (Some(a), Some(b)) if !a.is(b) => return Some(false),
            (Some(_), Some(_)) => true,
            _ => false,
        };
        // A refresh keeps the end, give or take the time its answer took; the same account is not
        // signed in twice within two minutes, nor two accounts within the same few seconds.
        Some((self.ends? - other.ends?).abs() <= if known { 120_000 } else { NEAR_MS })
    }

    /// Whether both end at the same time, or nearly: when they do not say whose they are, that time
    /// does not tell them apart.
    pub fn ends_with(&self, other: &Mark) -> bool {
        self.ends
            .zip(other.ends)
            .is_none_or(|(a, b)| (a - b).abs() <= 2 * NEAR_MS)
    }

    /// Whether this one is to be kept rather than `other`, both of one account: the sign-in that ends
    /// later, then the last refreshed.
    pub fn outlives(&self, other: &Mark) -> bool {
        if self.same_sign_in(other) == Some(true) {
            return self.expires > other.expires;
        }
        (self.live(), self.ends) > (other.live(), other.ends)
    }
}

/// The sign-in a folder holds.
pub(super) fn mark(slot: &Slot) -> Result<Option<Mark>> {
    Ok(slot.oauth()?.as_ref().map(Mark::of))
}

pub(super) fn usable(oauth: &Value) -> bool {
    sign_in_ended(oauth, chrono::Utc::now().timestamp_millis()).is_none()
}

/// The account object kept in an account's vault entry, when it is that account's.
pub fn kept_account(paths: &Paths, account: &Account) -> Option<Value> {
    let kept = paths.account_slot(&account.name).account_seen();
    kept.ok().flatten().filter(|v| addressed(v, account))
}

fn addressed(object: &Value, account: &Account) -> bool {
    email_of(object).is_some_and(|e| e.eq_ignore_ascii_case(&account.email))
}

/// Who a listed account is, as its vault entry remembers it.
pub(super) fn known(paths: &Paths, account: &Account) -> Option<Who> {
    kept_account(paths, account).as_ref().and_then(Who::of)
}

/// The listed account a sign-in belongs to by its own ids.
pub(super) fn by_ids<'a>(paths: &Paths, list: &'a AccountList, m: &Mark) -> Option<&'a Account> {
    let who = m.who.as_ref()?;
    list.accounts
        .iter()
        .find(|a| known(paths, a).is_some_and(|k| k.is(who)))
}

/// The listed account whose sign-in `m` is, in Claude Code's place.
pub(super) fn owner<'a>(
    paths: &Paths,
    list: &'a AccountList,
    m: Option<&Mark>,
) -> Option<&'a Account> {
    let object = paths.main.account_seen().ok().flatten();
    let named = object.as_ref().and_then(email_of);
    let named = named.and_then(|e| list.by_email(&e));
    if let Some(m) = m {
        if let Some(a) = by_ids(paths, list, m) {
            return Some(a);
        }
        // The tokens do not say (an older sign-in): what Claude Bascule put there last does.
        if let Some(a) = moves::put_there(paths, m).and_then(|n| list.by_name(&n)) {
            return Some(a);
        }
        // Neither does it: a switch of an older version, cut halfway, left them in their own
        // entry as well.
        if let Some(a) = twin(paths, list, m, named) {
            return Some(a);
        }
    }
    let (object, named) = (object?, named?);
    if let Some(who) = m.and_then(|m| m.who.as_ref()) {
        // An older name, over somebody else's tokens; or one that says nothing, when it is known here
        // who that account is.
        let says = Who::of(&object).or_else(|| known(paths, named));
        if says.is_some_and(|n| !n.is(who)) {
            return None;
        }
        // The address of a listed account, in another organization, while that account has a sign-in
        // of its own in the vault: not the same account.
        let other = known(paths, named).is_some_and(|k| !k.is(who));
        if other && has_own(paths, named) {
            return None;
        }
    }
    Some(named)
}

/// The account whose vault entry holds this very sign-in too. Refreshed in between (its access token
/// ends later), it is told by its end alone: it must be the only one, and the account `.claude.json`
/// names must have one of its own back in its entry (that switch put it there first).
fn twin<'a>(
    paths: &Paths,
    list: &'a AccountList,
    m: &Mark,
    named: Option<&Account>,
) -> Option<&'a Account> {
    if !m.live() {
        return None;
    }
    let kept = |a: &Account| mark(&paths.account_slot(&a.name)).ok().flatten();
    let kept: Vec<(&Account, Mark)> = list
        .accounts
        .iter()
        .filter_map(|a| Some((a, kept(a)?)))
        .collect();
    if let Some((a, _)) = kept.iter().find(|(_, k)| k.refresh == m.refresh) {
        return Some(a);
    }
    if named.is_some_and(|n| !kept.iter().any(|(a, _)| a.name == n.name)) {
        return None;
    }
    let mut same = kept
        .iter()
        .filter(|(_, k)| k.live() && k.expires < m.expires && k.same_sign_in(m) == Some(true));
    let first = same.next()?;
    same.next().is_none().then_some(first.0)
}

fn has_own(paths: &Paths, a: &Account) -> bool {
    let kept = paths.account_slot(&a.name).oauth().ok().flatten();
    kept.as_ref().is_some_and(usable)
}

/// The account Claude Code uses: the one whose tokens are in its place, whatever `.claude.json`
/// says; the one it names when there are none.
pub fn active_account<'a>(paths: &Paths, list: &'a AccountList) -> Option<&'a Account> {
    owner(paths, list, main_mark(&paths.main).as_ref())
}

/// The keychain item in Claude Code's place, as last read.
struct Seen {
    service: String,
    at: Instant,
    /// When it was written, and whether it was read long enough after that second: it may have been
    /// written twice in it.
    stamp: Option<String>,
    sure: bool,
    mark: Option<Mark>,
}
static SEEN: Mutex<Option<Seen>> = Mutex::new(None);

impl Seen {
    /// What was just read of the item, written at `stamp`; `before`: a time a little before now. One
    /// that could not be read is read again in a moment, written since or not.
    fn new(service: &str, stamp: Option<String>, read: Result<Option<Mark>>, before: &str) -> Seen {
        Seen {
            service: service.to_string(),
            at: Instant::now(),
            sure: read.is_ok() && stamp.as_ref().is_some_and(|s| s.as_str() < before),
            stamp,
            mark: read.ok().flatten(),
        }
    }

    /// Whether the item is still as it was read, now that macOS says it was written at `stamp`. Where it
    /// says nothing, what was read counts for a few seconds.
    fn holds(&self, service: &str, stamp: Option<&str>) -> bool {
        self.service == service
            && self.stamp.as_deref() == stamp
            && (self.sure || self.at.elapsed() < Duration::from_secs(10))
    }
}

/// The sign-in in Claude Code's place. This is asked at each turn of the service: in the keychain,
/// which another program reads (`security`), it is read again once it was written.
fn main_mark(main: &Slot) -> Option<Mark> {
    let Some((service, account)) = &main.keychain else {
        return mark(main).ok().flatten();
    };
    let stamp = crate::platform::keychain_stamp(service, account);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = seen.as_ref().filter(|s| s.holds(service, stamp.as_deref())) {
        return s.mark.clone();
    }
    let before = chrono::Utc::now() - chrono::Duration::seconds(2);
    let before = before.format("%Y%m%d%H%M%SZ").to_string();
    let read = mark(main);
    // Asked again at the next turn: a locked keychain costs nothing and nobody's time, and what it
    // holds has not changed when it opens.
    if read.as_ref().is_err_and(|e| e.is::<KeychainLocked>()) {
        *seen = None;
        return None;
    }
    let now = Seen::new(service, stamp, read, &before);
    let mark = now.mark.clone();
    *seen = Some(now);
    mark
}

/// Claude Code's place was just changed here.
pub(super) fn look_again() {
    *SEEN.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// The account object to go with these tokens of `account`: the one Claude Code wrote last when it is
/// this account's, else the one its vault entry keeps, else what the tokens say (Claude Code
/// completes it).
pub fn account_object(paths: &Paths, account: &Account, tokens: &Value) -> Value {
    let who = Who::of(tokens);
    let theirs = |v: &Value| {
        let same = who.as_ref().zip(Who::of(v)).is_none_or(|(a, b)| a.is(&b));
        same && addressed(v, account)
    };
    let main = paths.main.account_seen().ok().flatten().filter(theirs);
    if let Some(v) = main.or_else(|| kept_account(paths, account).filter(theirs)) {
        return v;
    }
    let mut v = json!({"emailAddress": account.email});
    for k in ["accountUuid", "organizationUuid"] {
        if let Some(id) = tokens.get(k).filter(|id| id.is_string()) {
            v[k] = id.clone();
        }
    }
    v
}

/// The organization these tokens of `account` are for, as Anthropic names it: a request about its limits
/// goes to its address.
pub fn organization(paths: &Paths, account: &Account, tokens: &Value) -> Option<String> {
    let of = |v: &Value| {
        let id = v.get("organizationUuid").and_then(Value::as_str)?;
        crate::usage::can_be_sent(id).then(|| id.to_string())
    };
    of(tokens).or_else(|| of(&account_object(paths, account, tokens)))
}

/// A listed account whose address changed at Anthropic, and Claude Code's own object, which has its ids
/// and an address nobody has here.
pub fn new_address(paths: &Paths, list: &AccountList) -> Option<(String, Value)> {
    let object = paths.main.account_seen().ok().flatten()?;
    let who = Who::of(&object)?;
    let email = email_of(&object).filter(|e| is_email(e))?;
    if list.by_email(&email).is_some() {
        return None;
    }
    let is = |a: &&Account| known(paths, a).is_some_and(|k| k.is(&who));
    let account = list.accounts.iter().find(is)?;
    Some((account.name.clone(), object))
}

/// The account goes by the address of `object`, its own, from now on: in the list first, which is
/// returned, then in its vault entry, which tells who it is by it. Cut short in between, what brought the
/// address (Claude Code's place, a new sign-in in its folder) is there still, and mends it.
pub fn readdress(paths: &Paths, name: &str, object: &Value) -> Result<AccountList> {
    let email = email_of(object).unwrap_or_default();
    let _one = crate::config::editing();
    let file = paths.accounts_file();
    let mut list = AccountList::load(&file)?;
    let before = list.by_name(name).map(|a| a.email.clone());
    let before = before.with_context(|| format!("unknown account '{name}'"))?;
    if !list.set_email(name, &email) {
        bail!("the address of {before} is now {email} at Anthropic (remove the account and add it again)");
    }
    list.save(&file)?;
    paths.account_slot(name).set_account(Some(object))?;
    Ok(list)
}

/// Whether `.claude.json` names the account these tokens belong to.
pub(super) fn named_right(paths: &Paths, account: &Account, tokens: &Mark) -> bool {
    let Ok(object) = paths.main.account_seen() else {
        // It cannot be read: Claude Code mends it, or says so.
        return true;
    };
    let Some(object) = object else { return false };
    // An older sign-in does not say who it is for: what is known of the account does.
    let theirs = tokens.who.clone().or_else(|| known(paths, account));
    match (Who::of(&object), theirs) {
        (Some(a), Some(b)) => a.is(&b),
        _ => addressed(&object, account),
    }
}

/// Whether `.claude.json` names another account than the one whose tokens Claude Code has: a session
/// wrote an older copy back, or a `/login` is under way (it writes the name first).
pub fn misnamed(paths: &Paths, list: &AccountList) -> bool {
    main_mark(&paths.main)
        .filter(Mark::live)
        .is_some_and(|m| owner(paths, list, Some(&m)).is_some_and(|a| !named_right(paths, a, &m)))
}

/// In what `not_theirs` says of the same person's sign-in in another organization.
pub const OTHER_ORG: &str = "signed in to another organization";

/// What is wrong with a sign-in just made for `account`, found in `slot` (its tokens and its account
/// object); None when it is that account's.
pub fn not_theirs(paths: &Paths, account: &Account, slot: &Slot) -> Option<String> {
    let object = slot.account().ok().flatten();
    let tokens = slot.oauth().ok().flatten();
    let who = [&tokens, &object]
        .into_iter()
        .find_map(|v| v.as_ref().and_then(Who::of));
    let email = object.as_ref().and_then(email_of);
    match (known(paths, account), who) {
        // The same one, even when its address changed at Anthropic.
        (Some(k), Some(w)) if k.is(&w) => return None,
        // The same person in another organization: another plan, and other people who may read what
        // its sessions send.
        (Some(k), Some(w)) if k.same_person(&w) => {
            let name = object
                .as_ref()
                .and_then(|o| o.get("organizationName"))
                .and_then(Value::as_str)
                .map_or_else(String::new, |n| format!(" ({n})"));
            return Some(format!(
                "{OTHER_ORG}{name} than the one {} uses here (to use it instead, remove the account and add it again)",
                account.email
            ));
        }
        _ => {}
    }
    let same = email
        .as_deref()
        .is_some_and(|e| e.eq_ignore_ascii_case(&account.email));
    (!same).then(|| {
        format!(
            "signed in as {} instead of {}",
            email.unwrap_or_else(|| "an unknown account".into()),
            account.email
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_keychain_item_is_read_again_once_it_was_written() {
        let long_ago = Instant::now().checked_sub(Duration::from_secs(60));
        let (then, later) = (Some("20261222184416Z"), Some("20261222184419Z"));
        let seen = |stamp: Option<&str>, sure, at: Option<Instant>| Seen {
            service: "s".into(),
            at: at.unwrap_or_else(Instant::now),
            stamp: stamp.map(str::to_string),
            sure,
            mark: None,
        };
        // Not written since: nothing to read, however long ago that was.
        assert!(seen(then, true, long_ago).holds("s", then));
        assert!(!seen(then, true, None).holds("s", later));
        assert!(!seen(then, true, None).holds("another", then));
        assert!(!seen(then, true, None).holds("s", None), "it is gone");
        // Read within the second it was written in: it may have been written again since.
        assert!(seen(then, false, None).holds("s", then));
        if long_ago.is_some() {
            assert!(!seen(then, false, long_ago).holds("s", then));
            // No item (Claude Code signed out, or in its file).
            assert!(!seen(None, false, long_ago).holds("s", None));
        }
        assert!(seen(None, false, None).holds("s", None));
        // Not read at all, or in the second it was written: that is not all of it.
        let read = |r: Result<Option<Mark>>, stamp: &str| {
            Seen::new("s", Some(stamp.into()), r, "20261222184417Z").sure
        };
        assert!(read(Ok(None), "20261222184416Z"));
        assert!(!read(Ok(None), "20261222184417Z"));
        assert!(!read(Err(anyhow::anyhow!("no answer")), "20261222184416Z"));
    }
}
