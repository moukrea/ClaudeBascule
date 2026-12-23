//! Account backups: one JSON file with each account's identity, its preferences in Claude Bascule
//! (display name, icon, rotation), its claude.ai session (the browser cookies Claude Bascule keeps
//! for it) and its Claude Code sign-in.
//!
//! The file holds live sign-ins: whoever has it can use these accounts.
//!
//! An import puts a backup's Claude Code sign-in back for an account that has none here (deleted
//! since, signed out, or new on this computer); a sign-in already here is never replaced. Claude
//! Code renews a sign-in every few hours and each renewal retires the previous refresh token
//! (observed: the refresh token changes at every refresh). So a backup's sign-in works as long as
//! nothing renewed it since the export, and when two computers hold the same one, the first to
//! renew keeps it and the other must sign in again. The report says when it came from another
//! computer.
//!
//! An import has two halves. `import` checks the file, writes the account list, then what each account
//! lacks, its sign-in aside, in a folder of its own. `settle` tries that sign-in, and puts it in the
//! account's place when it works: what the report says is what was seen. Each account goes on its own:
//! one that fails stops no other, and none leaves a sign-in that no listed account owns.

use crate::config::{Account, AccountList, Settings};
use crate::login::{forget, which};
use crate::paths::Paths;
use crate::store::{private_dir, sign_in_ended, Slot};
use crate::usage::{self, Usage};
use crate::vault::{self, Who};
use crate::web::{self, WebSession};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

pub const FORMAT: &str = "claude-bascule-accounts";
pub const VERSION: u32 = 1;
/// A backup is a few kilobytes for a few accounts; anything far bigger is not one.
const MAX_BYTES: usize = 4 << 20;
const MAX_ACCOUNTS: usize = 200;

#[derive(Debug, Serialize, Deserialize)]
pub struct Backup {
    pub format: String,
    pub version: u32,
    #[serde(default)]
    pub exported_at: String,
    #[serde(default)]
    pub app_version: String,
    /// Which computer and user made it (`platform::machine_key`): a claude.ai session is only restored
    /// there, and the report says when a Claude Code sign-in comes from somewhere else.
    #[serde(default)]
    pub machine: String,
    pub accounts: Vec<Entry>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Entry {
    pub email: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default = "yes")]
    pub in_rotation: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_ai: Option<WebPart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_code: Option<CliPart>,
}

/// Claude Code's sign-in: its `claudeAiOauth` and `oauthAccount`, as Claude Code writes them.
#[derive(Debug, Serialize, Deserialize)]
pub struct CliPart {
    pub oauth: Value,
    pub account: Value,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WebPart {
    /// Cookies as the browser extension's `chrome.cookies` API gives them.
    pub cookies: Vec<Value>,
    #[serde(default)]
    pub saved_at: i64,
}

/// What became of the file's Claude Code sign-in for one account.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Cli {
    /// It works (Anthropic answered), and is in the account's place.
    Restored,
    /// The same, from another computer's backup: both hold it, and the first to renew it keeps it.
    RestoredElsewhere,
    /// Put back, but nobody could say yet whether it works (no network): read again soon.
    Unchecked,
    /// The same, from another computer's backup: both hold it (`RestoredElsewhere`).
    UncheckedElsewhere,
    /// Set aside, to be checked (`settle`).
    Waits,
    /// This computer already has one, never replaced.
    Here,
    /// It was renewed since the backup was made: that ended it.
    Retired,
    /// Its 30 days are over.
    Expired,
    /// It is another account's than the file says: not kept.
    NotTheirs,
    /// The file has none.
    None,
    /// It could not be written (`Item::error`).
    Error,
}

impl Cli {
    /// The account has a sign-in it did not have.
    pub fn brought(self) -> bool {
        matches!(
            self,
            Cli::Restored | Cli::RestoredElsewhere | Cli::Unchecked | Cli::UncheckedElsewhere
        )
    }
}

/// What Anthropic says of a sign-in from a backup.
#[derive(Clone, Debug)]
pub enum Checked {
    /// It works, and it is this account's: its quotas, just read.
    Works(Box<Usage>),
    /// It was renewed since: its tokens are worth nothing.
    Retired,
    /// It belongs to somebody else (who).
    NotTheirs(String),
    /// No answer to go by: the network, a proxy, a server in trouble.
    Unknown(String),
}

/// What an import did to one account.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Item {
    pub name: String,
    /// `added`, `completed` (it received something it lacked), `unchanged`, or `refused` (this entry
    /// of the file is damaged: `error`).
    pub status: &'static str,
    /// Claude Code's sign-in.
    pub cli: Cli,
    /// The claude.ai session: `restored`, `here` (one is already saved here), `other_machine`
    /// (made in another computer's browser: claude.ai refuses a session copied to another browser,
    /// so it is not restored) or `none`.
    pub web: &'static str,
    /// What could not be done, and why.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The sign-in to try is the one an earlier import set aside, not the file's (`set_aside`).
    #[serde(skip)]
    pub earlier: bool,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Report {
    pub accounts: Vec<Item>,
    /// Nobody was signed in to Claude Code: it uses this account now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<String>,
    /// The names, icons and rotation could not be written.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The accounts named (every account when `names` is empty), in the order Claude Bascule shows them.
pub fn export(
    paths: &Paths,
    names: &[String],
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Backup> {
    let list = AccountList::load(&paths.accounts_file())?;
    let active = crate::vault::active_account(paths, &list).map(|a| a.name.clone());
    let settings = Settings::load(&paths.settings_file())?;
    for n in names {
        if list.by_name(n).is_none() {
            bail!("unknown account: {n}");
        }
    }
    let rotation: Vec<String> = if settings.rotation.is_empty() {
        list.accounts.iter().map(|a| a.name.clone()).collect()
    } else {
        settings.rotation.clone()
    };
    let mut ordered: Vec<_> = list
        .accounts
        .iter()
        .filter(|a| names.is_empty() || names.contains(&a.name))
        .collect();
    ordered.sort_by_key(|a| {
        rotation
            .iter()
            .position(|n| n == &a.name)
            .unwrap_or(rotation.len())
    });
    let accounts = ordered
        .into_iter()
        .map(|a| Entry {
            email: a.email.clone(),
            display_name: settings
                .display_names
                .get(&a.name)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            icon: settings.avatar_icons.get(&a.name).cloned(),
            in_rotation: rotation.contains(&a.name),
            claude_ai: web::load(paths, &a.name)
                .map(|s| WebPart {
                    cookies: web::session_cookies(&s.cookies),
                    saved_at: s.saved_at,
                })
                .filter(|w| !w.cookies.is_empty()),
            claude_code: {
                let slot = if active.as_deref() == Some(a.name.as_str()) {
                    paths.main.clone()
                } else {
                    paths.account_slot(&a.name)
                };
                // A sign-in that ended holds nothing to restore.
                let now_ms = now.timestamp_millis();
                let oauth = slot.oauth().ok().flatten();
                oauth
                    .filter(|o| crate::store::sign_in_ended(o, now_ms).is_none())
                    .map(|oauth| CliPart {
                        account: crate::vault::account_object(paths, a, &oauth),
                        oauth,
                    })
            },
        })
        .collect();
    Ok(Backup {
        format: FORMAT.into(),
        version: VERSION,
        exported_at: now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        app_version: env!("CARGO_PKG_VERSION").into(),
        machine: crate::platform::machine_key(&paths.home),
        accounts,
    })
}

/// `claude-bascule-<account id, or "accounts">-<date>.json`, not yet used in `dir`.
pub fn free_path(dir: &Path, names: &[String], now: chrono::DateTime<chrono::Local>) -> PathBuf {
    let what = match names {
        [one] => one.clone(),
        _ => "accounts".into(),
    };
    let base = format!("claude-bascule-{what}-{}", now.format("%Y-%m-%d"));
    let mut path = dir.join(format!("{base}.json"));
    let mut i = 2;
    while path.symlink_metadata().is_ok() {
        path = dir.join(format!("{base}-{i}.json"));
        i += 1;
    }
    path
}

/// Write the backup privately (0600 on Unix), atomically, never through a symlink.
pub fn write(path: &Path, backup: &Backup) -> Result<()> {
    // Field order as declared (format first), for a file people may open.
    let mut text = serde_json::to_string_pretty(backup)?;
    text.push('\n');
    crate::store::atomic_write_text(path, &text, 0o600)
}

/// Read a backup file's text and check it is one this version understands.
pub fn parse(text: &str) -> Result<Backup> {
    if text.len() > MAX_BYTES {
        bail!("this file is not a Claude Bascule backup (too big)");
    }
    let b: Backup = serde_json::from_str(text)
        .ok()
        .filter(|b: &Backup| b.format == FORMAT)
        .context("this file is not a Claude Bascule backup")?;
    if b.version > VERSION {
        bail!("this backup comes from a newer Claude Bascule: update this one first");
    }
    if b.accounts.len() > MAX_ACCOUNTS {
        bail!("this file is not a Claude Bascule backup (too many accounts)");
    }
    Ok(b)
}

/// A name from the file, as it can be shown.
fn shown(text: &str) -> String {
    let plain = text.chars().filter(|c| !c.is_control()).take(80);
    plain.collect::<String>().trim().to_string()
}

fn icon_ok(icon: &str) -> bool {
    !icon.is_empty()
        && icon.len() <= 40
        && icon
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Where the sign-in of an account waits to be tried: a folder of the vault that is no account's.
fn aside(paths: &Paths, name: &str) -> Slot {
    paths.account_slot(&format!("{ASIDE}{name}"))
}

const ASIDE: &str = ".import-";
/// How long a sign-in waits for Claude Code to let go of the account's place.
const PLACE_WAIT: Duration = Duration::from_secs(20);
/// In that folder: the sign-in comes from another computer's backup.
const ELSEWHERE: &str = "from-another-computer";

/// Where the account's own sign-in is: Claude Code's place for the active one, else its vault entry.
fn own(paths: &Paths, name: &str, active: bool) -> Slot {
    if active {
        paths.main.clone()
    } else {
        paths.account_slot(name)
    }
}

/// Nobody is signed in to Claude Code. No when that cannot be told (a locked keychain).
pub fn nobody_signed_in(paths: &Paths) -> bool {
    matches!(usable(&paths.main), Ok(false))
}

fn usable(slot: &Slot) -> Result<bool> {
    let now = crate::observe::now_ms();
    Ok(slot
        .oauth()?
        .is_some_and(|o| sign_in_ended(&o, now).is_none()))
}

/// Whether an earlier import that was cut left a good sign-in of this account aside.
fn already_aside(paths: &Paths, account: &Account) -> Result<bool> {
    let slot = aside(paths, &account.name);
    Ok(usable(&slot)? && vault::not_theirs(paths, account, &slot).is_none())
}

/// Set the file's Claude Code sign-in aside for an account that has none here.
fn set_aside(
    paths: &Paths,
    e: &Entry,
    name: &str,
    active: bool,
    same_machine: bool,
) -> Result<Cli> {
    let Some(c) = &e.claude_code else {
        return Ok(Cli::None);
    };
    // A sign-in that ended here is no sign-in: the backup's may take its place.
    if usable(&own(paths, name, active))? {
        return Ok(Cli::Here);
    }
    match sign_in_ended(&c.oauth, crate::observe::now_ms()).as_deref() {
        None => {}
        Some("time_limit") => return Ok(Cli::Expired),
        Some(_) => return Ok(Cli::None),
    }
    // The file must say one thing: whose the tokens are, whose the account is, whose the entry is.
    let named = crate::store::email_of(&c.account);
    let one = named.is_some_and(|m| m.eq_ignore_ascii_case(&e.email))
        && Who::of(&c.oauth)
            .zip(Who::of(&c.account))
            .is_none_or(|(a, b)| a.is(&b));
    if !one {
        return Ok(Cli::NotTheirs);
    }
    let to = aside(paths, name);
    forget(&to);
    private_dir(&to.dir)?;
    let mut oauth = c.oauth.clone();
    // Nobody else holds it: having it renewed is the one way to know that nothing renewed it since. A
    // sign-in of another computer is left as it is, or this one would take it from there.
    if same_machine {
        oauth["expiresAt"] = json!(1);
    } else {
        std::fs::write(to.dir.join(ELSEWHERE), "")?;
    }
    to.set_oauth(Some(&oauth))?;
    to.set_account(Some(&c.account))?;
    Ok(Cli::Waits)
}

/// The backup was made on this computer, by this user.
fn made_here(paths: &Paths, backup: &Backup) -> bool {
    !backup.machine.is_empty() && backup.machine == crate::platform::machine_key(&paths.home)
}

/// One import at a time.
static ONE: Mutex<()> = Mutex::new(());

/// Add the backup's accounts that are not here, and give the ones already here what they lack.
/// What this computer already has (a sign-in, a claude.ai session, a name, an icon) is never
/// overwritten. The sign-ins it brings are only set aside (`Cli::Waits`): `settle` tries them.
pub fn import(paths: &Paths, backup: &Backup) -> Result<Report> {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut list = AccountList::load(&paths.accounts_file())?;
    let mut settings = Settings::load(&paths.settings_file())?;
    let mut rotation = if settings.rotation.is_empty() {
        list.accounts.iter().map(|a| a.name.clone()).collect()
    } else {
        settings.rotation.clone()
    };
    let mut report = Report::default();
    let same_machine = made_here(paths, backup);
    // The list first: nothing of an account is written before it is there, so an import that stops
    // leaves nothing that nobody owns.
    let mut here: Vec<(&Entry, String, bool)> = vec![];
    for e in &backup.accounts {
        let known = list.by_email(&e.email).map(|a| a.name.clone());
        if here.iter().any(|(_, n, _)| Some(n) == known.as_ref()) {
            continue;
        }
        let free = |n: &str| vault::folder_free(paths, n, &e.email);
        let (name, added) = match known {
            Some(n) => (n, false),
            None => match list.add_where(&e.email, free) {
                Ok(n) => (n, true),
                Err(_) => {
                    report.accounts.push(Item {
                        name: shown(&e.email),
                        status: "refused",
                        cli: Cli::None,
                        web: "none",
                        error: Some("this entry has no valid address".into()),
                        earlier: false,
                    });
                    continue;
                }
            },
        };
        here.push((e, name, added));
    }
    if here.iter().any(|(_, _, added)| *added) {
        list.save(&paths.accounts_file())?;
    }
    let active = vault::active_account(paths, &list).map(|a| a.name.clone());
    let before = settings.clone();
    for (e, name, added) in here {
        let mut errors: Vec<String> = vec![];
        let mut changed = false;
        let is_active = active.as_deref() == Some(name.as_str());
        let account = list.by_name(&name).cloned();
        let mut earlier = false;
        let mut bring = || {
            let given = usable(&own(paths, &name, is_active))?;
            if let Some(a) = account.as_ref().filter(|_| !given) {
                // Claude Code may have renewed it since, which ended the file's: that one is tried first.
                earlier = already_aside(paths, a)?;
            }
            if earlier {
                return Ok(Cli::Waits);
            }
            set_aside(paths, e, &name, is_active, same_machine)
        };
        let cli = bring().unwrap_or_else(|e: anyhow::Error| {
            errors.push(format!("Claude Code: {e:#}"));
            Cli::Error
        });
        let mut web_done = "none";
        let cookies = e
            .claude_ai
            .as_ref()
            .map(|w| web::session_cookies(&w.cookies));
        if let (Some(w), Some(cookies)) = (&e.claude_ai, cookies.filter(|c| !c.is_empty())) {
            if web::has(paths, &name) {
                web_done = "here";
            } else if !same_machine {
                // claude.ai ties a session to the browser that signed in: put in another browser,
                // it is refused, and that browser ends up signed out.
                web_done = "other_machine";
            } else {
                let session = WebSession {
                    email: list
                        .by_name(&name)
                        .map(|a| a.email.clone())
                        .unwrap_or_default(),
                    cookies,
                    saved_at: w.saved_at,
                    sign_in: Default::default(),
                    client: None,
                };
                match web::save(paths, &name, &session) {
                    Ok(()) => (web_done, changed) = ("restored", true),
                    Err(e) => errors.push(format!("claude.ai: {e:#}")),
                }
            }
        }
        let called = e.display_name.as_deref().map(shown).unwrap_or_default();
        if !called.is_empty() && !settings.display_names.contains_key(&name) {
            settings.display_names.insert(name.clone(), called);
            changed = true;
        }
        if let Some(i) = e.icon.as_deref().filter(|i| icon_ok(i)) {
            if !settings.avatar_icons.contains_key(&name) {
                settings.avatar_icons.insert(name.clone(), i.to_string());
                changed = true;
            }
        }
        if added && e.in_rotation {
            rotation.push(name.clone());
        }
        report.accounts.push(Item {
            name,
            status: match (added, changed) {
                (true, _) => "added",
                (false, true) => "completed",
                (false, false) => "unchanged",
            },
            cli,
            web: web_done,
            error: (!errors.is_empty()).then(|| errors.join("; ")),
            earlier,
        });
    }
    if report.accounts.iter().any(|i| i.status == "added") {
        // Every account in the list's order is written as "every account" (an empty rotation).
        let all: Vec<String> = list.accounts.iter().map(|a| a.name.clone()).collect();
        settings.rotation = if rotation == all { vec![] } else { rotation };
    }
    if settings != before {
        if let Err(e) = settings.save(&paths.settings_file()) {
            report.error = Some(format!("{e:#}"));
        }
    }
    Ok(report)
}

/// Try a sign-in set aside: whether it works, and for whom. Its token is renewed first when it is over.
pub fn check(slot: &Slot, account: &Account) -> Checked {
    let ended = || !usable(slot).unwrap_or(true);
    let token = match vault::fresh_access(slot, false, 60_000) {
        Ok(Some(t)) => t,
        // Claude Code empties a sign-in whose renewal was refused.
        Ok(None) => return Checked::Retired,
        Err(_) if ended() => return Checked::Retired,
        Err(e) => return Checked::Unknown(format!("{e:#}")),
    };
    let refused = |e: &anyhow::Error| format!("{e:#}").contains("HTTP 401");
    match usage::whose(&token) {
        Ok(who) if !who.eq_ignore_ascii_case(&account.email) => return Checked::NotTheirs(who),
        Err(e) if refused(&e) => return Checked::Retired,
        // Not answered: its quotas say whether it works.
        _ => {}
    }
    match usage::fetch(&token, false) {
        Ok(u) => Checked::Works(Box::new(u)),
        Err(e) if refused(&e) => Checked::Retired,
        Err(e) => Checked::Unknown(format!("{e:#}")),
    }
}

/// The second half of an import: each sign-in set aside is tried (`check`, a few at once), then takes its
/// account's place when it works, or when nobody can say (the account has none: nothing is lost). The
/// report then says what is so. Returns the quotas read on the way. `file`: where another one comes from
/// when what an earlier import had left aside is worth nothing.
pub fn settle(
    paths: &Paths,
    file: Option<&Backup>,
    report: &mut Report,
    check: &(dyn Fn(&Slot, &Account) -> Checked + Sync),
) -> Result<BTreeMap<String, Usage>> {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let list = AccountList::load(&paths.accounts_file())?;
    let mut read = settle_all(paths, &list, report, check);
    let Some(file) = file else {
        return Ok(read);
    };
    let active = vault::active_account(paths, &list).map(|a| a.name.clone());
    for i in &mut report.accounts {
        if !(i.earlier && i.cli == Cli::Retired) {
            continue;
        }
        let account = list.by_name(&i.name);
        let theirs = |e: &&Entry| account.is_some_and(|a| a.email.eq_ignore_ascii_case(&e.email));
        if let Some(e) = file.accounts.iter().find(theirs) {
            let in_use = active.as_ref() == Some(&i.name);
            i.earlier = false;
            i.cli = set_aside(paths, e, &i.name, in_use, made_here(paths, file))?;
        }
    }
    read.extend(settle_all(paths, &list, report, check));
    Ok(read)
}

/// Sign-ins tried at the same time: each may need a Claude Code of its own, to be renewed.
const AT_ONCE: usize = 4;

fn settle_all(
    paths: &Paths,
    list: &AccountList,
    report: &mut Report,
    check: &(dyn Fn(&Slot, &Account) -> Checked + Sync),
) -> BTreeMap<String, Usage> {
    let mut read = BTreeMap::new();
    let mut waiting: Vec<(&mut Item, &Account)> = report
        .accounts
        .iter_mut()
        .filter(|i| i.cli == Cli::Waits)
        .filter_map(|i| {
            let a = list.by_name(&i.name)?;
            Some((i, a))
        })
        .collect();
    for some in waiting.chunks_mut(AT_ONCE) {
        let checked: Vec<Checked> = std::thread::scope(|s| {
            let one = |a: &Account| {
                let (slot, a) = (aside(paths, &a.name), a.clone());
                s.spawn(move || check(&slot, &a))
            };
            let all: Vec<_> = some.iter().map(|(_, a)| one(a)).collect();
            let lost = |_| Checked::Unknown("the check failed".into());
            all.into_iter()
                .map(|t| t.join().unwrap_or_else(lost))
                .collect()
        });
        for ((item, account), checked) in some.iter_mut().zip(checked) {
            read.extend(settle_one(paths, list, item, account, checked));
        }
    }
    read
}

/// What was found of one sign-in set aside, and what follows; its quotas when it is in place.
fn settle_one(
    paths: &Paths,
    list: &AccountList,
    item: &mut Item,
    account: &Account,
    checked: Checked,
) -> Option<(String, Usage)> {
    let from = aside(paths, &account.name);
    let elsewhere = from.dir.join(ELSEWHERE).exists();
    let mut usage = None;
    item.cli = match checked {
        Checked::Works(u) => {
            usage = Some(*u);
            if elsewhere {
                Cli::RestoredElsewhere
            } else {
                Cli::Restored
            }
        }
        Checked::Unknown(why) => {
            item.error = Some(why);
            if elsewhere {
                Cli::UncheckedElsewhere
            } else {
                Cli::Unchecked
            }
        }
        Checked::Retired => Cli::Retired,
        Checked::NotTheirs(who) => {
            item.error = Some(format!("signed in as {}", shown(&who)));
            Cli::NotTheirs
        }
    };
    if !item.cli.brought() {
        forget(&from);
        return None;
    }
    // It was given one meanwhile (signed in again, renewed): never replaced, whatever this one is.
    let active = vault::active_account(paths, list).is_some_and(|a| a.name == account.name);
    let (given, this) = (own(paths, &account.name, active), which(&from));
    let placed = match usable(&given) {
        Ok(true) => Ok(None),
        _ => vault::place(paths, list, &account.name, &from, PLACE_WAIT, false).map(Some),
    };
    match placed {
        Ok(p) => {
            forget(&from);
            if p.is_none_or(|p| p.now_live != this) {
                (item.cli, item.error) = (Cli::Here, None);
                return None;
            }
            if item.status == "unchanged" {
                item.status = "completed";
            }
            usage.map(|u| (account.name.clone(), u))
        }
        // It stays aside: the service puts it in place when it can (`left_aside`).
        Err(e) => {
            item.cli = Cli::Error;
            item.error = Some(format!("{e:#}"));
            None
        }
    }
}

/// The accounts whose sign-in was set aside more than `age` ago by an import that did not end (the
/// service stopped, the place was held), for `settle`. One whose account is gone, or has a sign-in
/// again, is dropped.
pub fn left_aside(paths: &Paths, list: &AccountList, age: Duration) -> Report {
    let mut report = Report::default();
    let active = vault::active_account(paths, list).map(|a| a.name.clone());
    let folders = std::fs::read_dir(&paths.vault);
    for f in folders.into_iter().flatten().flatten() {
        let folder = f.file_name().to_string_lossy().into_owned();
        // Not a lock next to one.
        let name = folder.strip_prefix(ASIDE);
        let Some(name) = name.filter(|n| !n.ends_with(".lock")) else {
            continue;
        };
        let made = f.metadata().and_then(|m| m.modified());
        if made.is_ok_and(|t| t.elapsed().unwrap_or_default() < age) {
            continue;
        }
        let slot = aside(paths, name);
        let here = own(paths, name, active.as_deref() == Some(name));
        match (usable(&here), usable(&slot)) {
            _ if list.by_name(name).is_none() => forget(&slot),
            (Ok(false), Ok(true)) => report.accounts.push(Item {
                name: name.to_string(),
                status: "unchanged",
                cli: Cli::Waits,
                web: "none",
                error: None,
                earlier: true,
            }),
            // It cannot be told for the moment (a locked keychain): at the next look.
            (Err(_), _) | (_, Err(_)) => {}
            _ => forget(&slot),
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A scratch folder removed at the end of the test.
    struct Tmp(PathBuf);
    impl Tmp {
        fn new(tag: &str) -> Tmp {
            let root =
                std::env::temp_dir().join(format!("bascule-backup-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            Tmp(root)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn paths(dir: &Path) -> Paths {
        let mut p = Paths::from_env();
        p.state = dir.join("state");
        p.vault = dir.join("state/accounts");
        p.config_dir = dir.join("config");
        p.files_only = true;
        p.main = crate::store::Slot::config_dir(dir.join("main")).files_only();
        p
    }

    fn cookie(name: &str, value: &str) -> Value {
        json!({"name": name, "value": value, "domain": ".claude.ai", "path": "/", "secure": true, "httpOnly": true})
    }

    fn oauth(rt: &str) -> Value {
        json!({"accessToken": format!("A-{rt}"), "refreshToken": rt, "refreshTokenExpiresAt": 4102444800000_i64})
    }

    fn setup(p: &Paths) {
        let mut l = AccountList::default();
        l.add("pro@example.com").unwrap();
        l.add("perso@example.com").unwrap();
        l.add("spare@example.com").unwrap();
        l.save(&p.accounts_file()).unwrap();
        let mut s = Settings {
            rotation: vec!["perso".into(), "pro".into()],
            ..Default::default()
        };
        s.display_names.insert("pro".into(), "Work".into());
        s.avatar_icons.insert("pro".into(), "briefcase".into());
        s.save(&p.settings_file()).unwrap();
        web::save(
            p,
            "pro",
            &WebSession {
                email: "pro@example.com".into(),
                cookies: vec![cookie("sessionKey", "s1"), cookie("_ga", "tracking")],
                saved_at: 7,
                sign_in: Default::default(),
                client: None,
            },
        )
        .unwrap();
        // perso is the active account, pro rests in the vault, spare is signed out.
        p.main.set_oauth(Some(&oauth("RT-perso"))).unwrap();
        p.main
            .set_account(Some(&json!({"emailAddress": "perso@example.com"})))
            .unwrap();
        let pro = p.account_slot("pro");
        pro.set_oauth(Some(&oauth("RT-pro"))).unwrap();
        pro.set_account(Some(&json!({"emailAddress": "pro@example.com"})))
            .unwrap();
    }

    fn item<'a>(r: &'a Report, name: &str) -> &'a Item {
        r.accounts.iter().find(|i| i.name == name).unwrap()
    }

    #[test]
    fn export_carries_preferences_session_and_sign_in() {
        let t = Tmp::new("export");
        let p = paths(t.path());
        setup(&p);
        let b = export(&p, &[], chrono::Utc::now()).unwrap();
        let emails: Vec<_> = b.accounts.iter().map(|e| e.email.as_str()).collect();
        assert_eq!(
            emails,
            ["perso@example.com", "pro@example.com", "spare@example.com"]
        );
        assert_eq!(b.machine, crate::platform::machine_key(&p.home));
        let pro = &b.accounts[1];
        assert_eq!(pro.display_name.as_deref(), Some("Work"));
        assert_eq!(pro.icon.as_deref(), Some("briefcase"));
        let w = pro.claude_ai.as_ref().unwrap();
        assert_eq!(w.cookies.len(), 1, "only session cookies");
        assert_eq!(
            pro.claude_code.as_ref().unwrap().oauth["refreshToken"],
            "RT-pro"
        );
        // The active account's sign-in comes from Claude Code's own place.
        assert_eq!(
            b.accounts[0].claude_code.as_ref().unwrap().oauth["refreshToken"],
            "RT-perso"
        );
        assert!(b.accounts[2].claude_code.is_none());
        assert!(!b.accounts[2].in_rotation);
        assert!(b.accounts[0].claude_ai.is_none());
        assert!(export(&p, &["nobody".into()], chrono::Utc::now()).is_err());
        let one = export(&p, &["pro".into()], chrono::Utc::now()).unwrap();
        assert_eq!(one.accounts.len(), 1);
    }

    /// Anthropic's answer to every sign-in tried, and what the tokens were then.
    type Answer = fn(&Account) -> Checked;

    fn works(_: &Account) -> Checked {
        Checked::Works(Box::default())
    }

    /// A whole import, every sign-in tried getting this answer.
    fn import_with(p: &Paths, b: &Backup, answer: Answer) -> Report {
        let mut r = import(p, b).unwrap();
        settle(p, None, &mut r, &|_, a| answer(a)).unwrap();
        // Whatever it said, nothing is left aside.
        let left = |f: std::fs::DirEntry| f.file_name().to_string_lossy().starts_with(ASIDE);
        let folders = std::fs::read_dir(&p.vault).into_iter().flatten().flatten();
        assert_eq!(folders.filter_map(|f| left(f).then_some(())).count(), 0);
        r
    }

    fn held(slot: &Slot) -> Option<String> {
        let o = slot.oauth().unwrap()?;
        o["refreshToken"].as_str().map(str::to_string)
    }

    fn remove(p: &Paths, name: &str) {
        let _ = std::fs::remove_dir_all(&p.account_slot(name).dir);
        let mut l = AccountList::load(&p.accounts_file()).unwrap();
        l.remove(name);
        l.save(&p.accounts_file()).unwrap();
    }

    #[test]
    fn delete_then_import_restores_everything_here() {
        let t = Tmp::new("restore");
        let p = paths(t.path());
        setup(&p);
        let text = serde_json::to_string(&export(&p, &[], chrono::Utc::now()).unwrap()).unwrap();
        // pro is deleted (its vault entry goes with it), then the backup is imported.
        remove(&p, "pro");
        let r = import_with(&p, &parse(&text).unwrap(), works);
        let pro = item(&r, "pro");
        assert_eq!(
            (pro.status, pro.cli, pro.web),
            ("added", Cli::Restored, "restored")
        );
        let slot = p.account_slot("pro");
        assert_eq!(held(&slot).as_deref(), Some("RT-pro"));
        assert_eq!(slot.email().as_deref(), Some("pro@example.com"));
        // The active account is never touched; nothing is overwritten.
        assert_eq!(item(&r, "perso").cli, Cli::Here);
        assert_eq!(held(&p.main).as_deref(), Some("RT-perso"));
        let spare = item(&r, "spare");
        assert_eq!(
            (spare.status, spare.cli, spare.web),
            ("unchanged", Cli::None, "none")
        );
        let s = Settings::load(&p.settings_file()).unwrap();
        assert_eq!(s.avatar_icons["pro"], "briefcase");
        assert_eq!(s.display_names["pro"], "Work");
        // A second import changes nothing.
        let r = import_with(&p, &parse(&text).unwrap(), works);
        assert!(r.accounts.iter().all(|i| i.status == "unchanged"));
        assert_eq!(item(&r, "pro").cli, Cli::Here);
    }

    /// The report says what was seen, not what was hoped; and a sign-in that is no good is not kept.
    #[test]
    fn a_sign_in_is_told_as_it_is_found() {
        let t = Tmp::new("tried");
        let p = paths(t.path());
        setup(&p);
        let b = export(&p, &["pro".into()], chrono::Utc::now()).unwrap();
        let cases: [(Answer, Cli, bool); 4] = [
            (works, Cli::Restored, true),
            (
                |_| Checked::Unknown("no network".into()),
                Cli::Unchecked,
                true,
            ),
            (|_| Checked::Retired, Cli::Retired, false),
            (
                |_| Checked::NotTheirs("z@x.io".into()),
                Cli::NotTheirs,
                false,
            ),
        ];
        for (answer, cli, kept) in cases {
            remove(&p, "pro");
            let r = import_with(&p, &b, answer);
            assert_eq!(item(&r, "pro").cli, cli);
            assert_eq!(held(&p.account_slot("pro")).is_some(), kept, "{cli:?}");
        }
        // Tried with a token that has to be renewed: one still good for hours says nothing of a
        // renewal made since. Another computer's is left as it is.
        for (machine, expires) in [(b.machine.clone(), json!(1)), ("other".into(), Value::Null)] {
            remove(&p, "pro");
            let from = Backup {
                machine,
                ..export(&p, &[], chrono::Utc::now()).unwrap()
            };
            let mut b2 = from;
            b2.accounts = parse(&serde_json::to_string(&b).unwrap()).unwrap().accounts;
            let mut r = import(&p, &b2).unwrap();
            let seen = Mutex::new(Value::Null);
            settle(&p, None, &mut r, &|slot, a| {
                *seen.lock().unwrap() = slot.oauth().unwrap().unwrap()["expiresAt"].clone();
                works(a)
            })
            .unwrap();
            assert_eq!(*seen.lock().unwrap(), expires);
        }
    }

    #[test]
    fn another_computer_takes_the_sign_in_when_it_has_none() {
        let src = Tmp::new("src");
        let sp = paths(src.path());
        setup(&sp);
        let mut b = export(&sp, &[], chrono::Utc::now()).unwrap();
        b.machine = "another-computer".into();
        let text = serde_json::to_string(&b).unwrap();

        let dst = Tmp::new("dst");
        let dp = paths(dst.path());
        let mut l = AccountList::default();
        l.add("pro@example.com").unwrap();
        l.save(&dp.accounts_file()).unwrap();
        let mut s = Settings::default();
        s.display_names.insert("pro".into(), "Mine".into());
        s.save(&dp.settings_file()).unwrap();

        let r = import_with(&dp, &parse(&text).unwrap(), works);
        let added: Vec<_> = r
            .accounts
            .iter()
            .filter(|i| i.status == "added")
            .map(|i| i.name.as_str())
            .collect();
        assert_eq!(added, ["perso", "spare"]);
        let pro = item(&r, "pro");
        assert_eq!(
            (pro.status, pro.cli, pro.web),
            ("completed", Cli::RestoredElsewhere, "other_machine")
        );
        assert_eq!(item(&r, "perso").cli, Cli::RestoredElsewhere);
        assert_eq!(held(&dp.account_slot("pro")).as_deref(), Some("RT-pro"));
        assert_eq!(held(&dp.account_slot("perso")).as_deref(), Some("RT-perso"));
        // A sign-in already on this computer is never replaced.
        let pro = dp.account_slot("pro");
        pro.set_oauth(Some(&oauth("RT-local"))).unwrap();
        let r = import_with(&dp, &parse(&text).unwrap(), works);
        assert_eq!(item(&r, "pro").cli, Cli::Here);
        assert_eq!(held(&pro).as_deref(), Some("RT-local"));
        let s = Settings::load(&dp.settings_file()).unwrap();
        assert_eq!(s.display_names["pro"], "Mine", "local name kept");
        assert_eq!(s.avatar_icons["pro"], "briefcase");
        // pro and perso were in rotation, spare was not.
        assert_eq!(s.rotation, ["pro", "perso"]);
        // claude.ai refuses a session copied into another browser: it stays behind.
        assert!(web::load(&dp, "pro").is_none());
    }

    #[test]
    fn a_sign_in_whose_30_days_are_over_is_not_restored() {
        let t = Tmp::new("expired");
        let p = paths(t.path());
        setup(&p);
        let mut b = export(&p, &["pro".into()], chrono::Utc::now()).unwrap();
        b.accounts[0].claude_code.as_mut().unwrap().oauth["refreshTokenExpiresAt"] = json!(1000);
        std::fs::remove_dir_all(&p.account_slot("pro").dir).unwrap();
        let r = import_with(&p, &b, works);
        assert_eq!(item(&r, "pro").cli, Cli::Expired);
        assert!(p.account_slot("pro").oauth().unwrap().is_none());
    }

    #[test]
    fn an_ended_sign_in_is_not_exported_and_a_backup_may_replace_it() {
        let t = Tmp::new("ended");
        let p = paths(t.path());
        setup(&p);
        let saved = export(&p, &[], chrono::Utc::now()).unwrap();
        // Claude Code ended both sign-ins after their 30 days (Claude Code 2.1.352): pro's at rest,
        // and perso's, which it uses.
        let ended = json!({"expiresAt": 0, "loginEnded": "time_limit",
            "refreshTokenExpiresAt": 1000, "subscriptionType": "max"});
        let pro = p.account_slot("pro");
        pro.set_oauth(Some(&ended)).unwrap();
        p.main.set_oauth(Some(&ended)).unwrap();
        let b = export(&p, &[], chrono::Utc::now()).unwrap();
        assert!(b.accounts.iter().all(|a| a.claude_code.is_none()));
        // A backup with sign-ins still valid takes their place, Claude Code's own included.
        let r = import_with(&p, &saved, works);
        assert_eq!(item(&r, "pro").cli, Cli::Restored);
        assert_eq!(item(&r, "perso").cli, Cli::Restored);
        assert_eq!(held(&pro).as_deref(), Some("RT-pro"));
        assert_eq!(held(&p.main).as_deref(), Some("RT-perso"));
        // And a backup whose sign-in ended restores nothing.
        let mut over = saved;
        over.accounts.retain(|a| a.email == "pro@example.com");
        over.accounts[0].claude_code.as_mut().unwrap().oauth["loginEnded"] = json!("time_limit");
        pro.set_oauth(None).unwrap();
        let r = import_with(&p, &over, works);
        assert_eq!(item(&r, "pro").cli, Cli::Expired);
        assert!(pro.oauth().unwrap().is_none());
    }

    /// An entry that is damaged or made to deceive is told and left out; the others go on.
    #[test]
    fn a_crafted_entry_is_refused_and_stops_no_other() {
        let t = Tmp::new("crafted");
        let p = paths(t.path());
        setup(&p);
        let good = export(&p, &["pro".into()], chrono::Utc::now()).unwrap();
        remove(&p, "pro");
        let entry = |email: &str, account: Value, oauth: Value| Entry {
            email: email.into(),
            display_name: Some(format!("a\u{1b}[31m{}", "x".repeat(500))),
            icon: Some("../../x".into()),
            in_rotation: true,
            claude_ai: None,
            claude_code: Some(CliPart { oauth, account }),
        };
        let mine = json!({"emailAddress": "v@x.io", "accountUuid": "u1"});
        let mut b = Backup {
            accounts: vec![
                entry("not an address", mine.clone(), oauth("RT-1")),
                // Whose account it is, by the file itself, or by the tokens.
                entry("w@x.io", mine.clone(), oauth("RT-2")),
                entry("v@x.io", mine, {
                    let mut o = oauth("RT-3");
                    o["accountUuid"] = json!("u2");
                    o
                }),
                entry("n@x.io", json!("text"), json!("text")),
            ],
            ..export(&p, &[], chrono::Utc::now()).unwrap()
        };
        b.accounts.extend(good.accounts);
        // The same account twice: the first one counts.
        b.accounts.push(entry(
            "PRO@example.com",
            json!({"emailAddress": "pro@example.com"}),
            oauth("RT-4"),
        ));
        let r = import_with(&p, &b, works);
        let said: Vec<_> = r
            .accounts
            .iter()
            .map(|i| (i.name.as_str(), i.status, i.cli))
            .collect();
        assert_eq!(
            said,
            [
                ("not an address", "refused", Cli::None),
                ("w", "added", Cli::NotTheirs),
                ("v", "added", Cli::NotTheirs),
                ("n", "added", Cli::None),
                ("pro", "added", Cli::Restored),
            ]
        );
        assert_eq!(held(&p.account_slot("pro")).as_deref(), Some("RT-pro"));
        for n in ["w", "v", "n"] {
            assert_eq!(held(&p.account_slot(n)), None);
        }
        let s = Settings::load(&p.settings_file()).unwrap();
        assert_eq!(s.display_names["w"], format!("a[31m{}", "x".repeat(75)));
        assert!(!s.avatar_icons.contains_key("w"));
    }

    /// Two people, the same first part of the address: what an earlier account left is not the new
    /// one's.
    #[test]
    fn an_account_never_takes_the_sign_in_another_address_left() {
        let t = Tmp::new("mix");
        let p = paths(t.path());
        setup(&p);
        let mut b = export(&p, &["pro".into()], chrono::Utc::now()).unwrap();
        remove(&p, "pro");
        let left = p.account_slot("pro");
        private_dir(&left.dir).unwrap();
        left.set_oauth(Some(&oauth("RT-other"))).unwrap();
        left.set_account(Some(&json!({"emailAddress": "pro@other.example"})))
            .unwrap();
        b.accounts[0].display_name = None;
        let r = import_with(&p, &b, works);
        assert_eq!(r.accounts[0].name, "pro-2");
        assert_eq!(held(&p.account_slot("pro-2")).as_deref(), Some("RT-pro"));
        assert_eq!(held(&left).as_deref(), Some("RT-other"));
    }

    /// The service stopped between the two halves: the next one finishes, once it is sure that no
    /// import is at work.
    #[test]
    fn an_import_that_stops_is_finished_later() {
        let t = Tmp::new("half");
        let p = paths(t.path());
        setup(&p);
        let b = export(&p, &["pro".into()], chrono::Utc::now()).unwrap();
        remove(&p, "pro");
        let r = import(&p, &b).unwrap();
        assert_eq!(item(&r, "pro").cli, Cli::Waits);
        let list = AccountList::load(&p.accounts_file()).unwrap();
        assert!(list.by_name("pro").is_some(), "no sign-in without an owner");
        assert_eq!(held(&p.account_slot("pro")), None, "not tried yet");
        let now = Duration::ZERO;
        assert_eq!(
            left_aside(&p, &list, Duration::from_secs(60)).accounts,
            vec![]
        );
        let mut left = left_aside(&p, &list, now);
        assert_eq!(item(&left, "pro").cli, Cli::Waits);
        settle(&p, None, &mut left, &|_, a| works(a)).unwrap();
        assert_eq!(held(&p.account_slot("pro")).as_deref(), Some("RT-pro"));
        assert_eq!(left_aside(&p, &list, now).accounts, vec![]);
        // Its account removed meanwhile, it goes too.
        remove(&p, "pro");
        import(&p, &b).unwrap();
        remove(&p, "pro");
        let list = AccountList::load(&p.accounts_file()).unwrap();
        assert_eq!(left_aside(&p, &list, now).accounts, vec![]);
        assert!(!aside(&p, "pro").dir.exists());
    }

    /// The first import was cut after Claude Code had renewed the sign-in, which ended the file's: the
    /// person imports the file again.
    #[test]
    fn a_second_import_goes_on_with_what_the_first_one_left() {
        let t = Tmp::new("twice");
        let p = paths(t.path());
        setup(&p);
        let b = export(&p, &["pro".into()], chrono::Utc::now()).unwrap();
        // Which sign-in works: the renewed one, or the file's (a newer backup than the first one).
        for good in ["RT-renewed", "RT-pro"] {
            remove(&p, "pro");
            forget(&aside(&p, "pro"));
            import(&p, &b).unwrap();
            let mut renewed = aside(&p, "pro").oauth().unwrap().unwrap();
            renewed["refreshToken"] = json!("RT-renewed");
            aside(&p, "pro").set_oauth(Some(&renewed)).unwrap();
            let mut r = import(&p, &b).unwrap();
            assert_eq!(item(&r, "pro").cli, Cli::Waits);
            assert_eq!(held(&aside(&p, "pro")).as_deref(), Some("RT-renewed"));
            let check = |slot: &Slot, _: &Account| match held(slot).as_deref() == Some(good) {
                true => Checked::Works(Box::default()),
                false => Checked::Retired,
            };
            settle(&p, Some(&b), &mut r, &check).unwrap();
            assert_eq!(item(&r, "pro").cli, Cli::Restored, "{good}");
            assert_eq!(held(&p.account_slot("pro")).as_deref(), Some(good));
            assert!(!aside(&p, "pro").dir.exists());
        }
    }

    /// Two computers hold it, whether it could be tried or not: that is said.
    #[test]
    fn an_unchecked_sign_in_from_another_computer_says_where_it_comes_from() {
        let t = Tmp::new("unchecked");
        let p = paths(t.path());
        setup(&p);
        let mut b = export(&p, &["pro".into()], chrono::Utc::now()).unwrap();
        for (machine, cli) in [
            (b.machine.clone(), Cli::Unchecked),
            ("another".into(), Cli::UncheckedElsewhere),
        ] {
            remove(&p, "pro");
            b.machine = machine;
            let r = import_with(&p, &b, |_| Checked::Unknown("usage: HTTP 503".into()));
            assert_eq!(item(&r, "pro").cli, cli);
            assert_eq!(item(&r, "pro").error.as_deref(), Some("usage: HTTP 503"));
            assert_eq!(held(&p.account_slot("pro")).as_deref(), Some("RT-pro"));
        }
    }

    /// Each may need a Claude Code of its own.
    #[test]
    fn a_large_file_is_tried_a_few_accounts_at_a_time() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let t = Tmp::new("many");
        let p = paths(t.path());
        let accounts: Vec<Value> = (0..11)
            .map(|i| {
                let email = format!("n{i}@example.com");
                json!({"email": email, "claude_code": {"oauth": oauth(&format!("RT-{i}")),
                    "account": {"emailAddress": email}}})
            })
            .collect();
        let file = json!({"format": FORMAT, "version": 1, "accounts": accounts});
        let mut r = import(&p, &parse(&file.to_string()).unwrap()).unwrap();
        let (now, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        settle(&p, None, &mut r, &|_, a| {
            most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(20));
            now.fetch_sub(1, Ordering::SeqCst);
            works(a)
        })
        .unwrap();
        let brought = r.accounts.iter().filter(|i| i.cli.brought()).count();
        assert_eq!((brought, most.load(Ordering::SeqCst)), (11, AT_ONCE));
    }

    /// The person signs in, or the service renews, while the backup's sign-in is being tried.
    #[test]
    fn a_sign_in_the_account_was_given_meanwhile_stays() {
        let t = Tmp::new("meanwhile");
        let p = paths(t.path());
        setup(&p);
        let b = export(&p, &["pro".into()], chrono::Utc::now()).unwrap();
        remove(&p, "pro");
        let mut r = import(&p, &b).unwrap();
        // It ends before the backup's: whatever the dates say, it is what this computer has.
        let mut own = oauth("RT-new");
        own["refreshTokenExpiresAt"] = json!(crate::observe::now_ms() + 86_400_000);
        p.account_slot("pro").set_oauth(Some(&own)).unwrap();
        settle(&p, None, &mut r, &|_, a| works(a)).unwrap();
        assert_eq!(item(&r, "pro").cli, Cli::Here);
        assert_eq!(held(&p.account_slot("pro")).as_deref(), Some("RT-new"));
        assert!(!aside(&p, "pro").dir.exists());
    }

    /// A keychain that is locked for a moment, a file cut short: nothing is thrown away for it.
    #[test]
    fn what_cannot_be_read_yet_stays_aside() {
        let t = Tmp::new("unread");
        let p = paths(t.path());
        setup(&p);
        let b = export(&p, &["pro".into()], chrono::Utc::now()).unwrap();
        remove(&p, "pro");
        import(&p, &b).unwrap();
        let list = AccountList::load(&p.accounts_file()).unwrap();
        let own = p.account_slot("pro");
        std::fs::create_dir_all(&own.dir).unwrap();
        std::fs::write(&own.creds, "{").unwrap();
        assert_eq!(left_aside(&p, &list, Duration::ZERO).accounts, vec![]);
        assert_eq!(held(&aside(&p, "pro")).as_deref(), Some("RT-pro"));
        std::fs::remove_file(&own.creds).unwrap();
        assert_eq!(left_aside(&p, &list, Duration::ZERO).accounts.len(), 1);
    }

    #[test]
    fn parse_refuses_other_files() {
        assert!(parse("{}").is_err());
        assert!(parse("not json").is_err());
        assert!(
            parse(r#"{"format":"claude-bascule-accounts","version":99,"accounts":[]}"#).is_err()
        );
        assert!(parse(r#"{"format":"claude-bascule-accounts","version":1,"accounts":[]}"#).is_ok());
        let many = vec![json!({"email": "a@b.c"}); MAX_ACCOUNTS + 1];
        let many = json!({"format": FORMAT, "version": 1, "accounts": many}).to_string();
        assert!(parse(&many).is_err());
    }

    #[test]
    fn file_names() {
        let t = Tmp::new("names");
        let now = chrono::Local::now();
        let p = free_path(t.path(), &["pro".into()], now);
        assert!(p
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("claude-bascule-pro-"));
        std::fs::write(&p, "x").unwrap();
        let q = free_path(t.path(), &["pro".into()], now);
        assert!(q.to_string_lossy().ends_with("-2.json"));
        let all = free_path(t.path(), &[], now);
        assert!(all.to_string_lossy().contains("claude-bascule-accounts-"));
    }
}
