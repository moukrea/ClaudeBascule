//! The service's own files. What a power cut, a full disk, a hand or an older version left in one
//! never stops the service: a file that cannot be read is set aside (`<name>.bad`), said once, and
//! made again when it can be: the account list from the vault's folders, the settings from the last
//! state the service wrote (`snapshot.json`).

use crate::config::{Account, AccountList, Settings};
use crate::observe::log;
use crate::paths::Paths;
use anyhow::{Context, Result};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::path::Path;
use std::time::{Duration, SystemTime};

/// What tells one version of a file from the next without reading it: a program that replaces the
/// file changes its inode, one that writes in place its time or its size.
#[derive(Clone, Debug, PartialEq)]
pub struct Stamp(Option<(SystemTime, u64, u64)>);

pub fn stamp(path: &Path) -> Stamp {
    Stamp(std::fs::metadata(path).ok().and_then(|m| {
        #[cfg(unix)]
        let ino = std::os::unix::fs::MetadataExt::ino(&m);
        #[cfg(not(unix))]
        let ino = 0;
        Some((m.modified().ok()?, m.len(), ino))
    }))
}

/// Nothing in it: never written, or lost by a power cut (some disks give back a file of zeros).
fn blank(bytes: &[u8]) -> bool {
    bytes.iter().all(|b| b.is_ascii_whitespace() || *b == 0)
}

/// Whether a file is gone, or has nothing in it. Lost, or being written by hand at this very moment:
/// `cat new > config.toml` empties it first. A running service gives it `LEFT` before it writes there.
pub fn gone(file: &Path) -> bool {
    match std::fs::read(file) {
        Ok(b) => blank(&b),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

pub const LEFT: Duration = Duration::from_secs(10);

fn name_of(file: &Path) -> String {
    file.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Put a file that cannot be read next to its place, where nothing reads it any more, and say so.
/// The last one is kept. `why` never quotes the file: it may hold a session.
fn set_aside(paths: &Paths, file: &Path, why: &str) {
    let name = name_of(file);
    let to = file.with_file_name(format!("{name}.bad"));
    let _ = std::fs::remove_file(&to);
    let moved = std::fs::rename(file, &to).is_ok();
    log(
        paths,
        "file.unreadable",
        json!({"file": name, "error": why, "kept_as": moved.then(|| name_of(&to))}),
    );
}

/// A JSON file of the service's own, or None: there is none, or it cannot be read (it is then set
/// aside, and the journal says so).
pub fn read<T: DeserializeOwned>(paths: &Paths, file: &Path) -> Option<T> {
    let bytes = std::fs::read(file).ok()?;
    if blank(&bytes) {
        set_aside(paths, file, "empty");
        return None;
    }
    match serde_json::from_slice(&bytes) {
        Ok(v) => Some(v),
        Err(e) => {
            let why = format!("{:?} error at line {}", e.classify(), e.line());
            set_aside(paths, file, &why);
            None
        }
    }
}

/// Write a file that can be made again at any time: whole or not at all for a reader (temporary
/// file, then rename), private, but not flushed to the disk.
pub fn write_cache(path: &Path, value: &Value) -> Result<()> {
    let tmp = path.with_file_name(format!(
        ".{}.bascule.{}.tmp",
        name_of(path),
        std::process::id()
    ));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let r = (|| -> Result<()> {
        use std::io::Write;
        let mut f = opts.open(&tmp)?;
        f.write_all(format!("{value}\n").as_bytes())?;
        drop(f);
        Ok(std::fs::rename(&tmp, path)?)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r.with_context(|| format!("write {}", path.display()))
}

/// The last state the service wrote, on this machine: None before its first run.
pub fn last_state(paths: &Paths) -> Option<Value> {
    let bytes = std::fs::read(paths.snapshot_file()).ok()?;
    serde_json::from_slice(&bytes).ok().filter(Value::is_object)
}

// ---- the settings ----------------------------------------------------------------------------

/// What is said of a settings file that was gone or empty.
pub const LOST: &str = "lost";

/// What a file gave, and what was wrong with it, when something was.
#[derive(Debug, PartialEq)]
pub struct Found<T> {
    pub value: T,
    pub wrong: Option<String>,
}

/// The settings the service last had, and whether they were in a file (`snapshot.json`). A state of
/// 0.18 does not say: they are then taken for the defaults of that version, which are not to be
/// written for good.
fn last_settings(paths: &Paths) -> Option<(Settings, bool)> {
    let last = last_state(paths)?;
    let settings = serde_json::from_value(last.get("settings")?.clone()).ok()?;
    Some((settings, last["settings_file"] == true))
}

/// The settings in `config.toml`; nothing is written. `known`: those the service has, or None at its
/// start (the last state it wrote then counts). A key with a value that cannot be read keeps the
/// known one, and only that key. A file that was there and is not any more, or has nothing in it, is
/// `LOST`: the known settings hold, so that a pause is not undone (`Settings::save` writes them
/// again). One that never was means the defaults.
pub fn settings(paths: &Paths, known: Option<&Settings>) -> Found<Settings> {
    let file = paths.settings_file();
    let known = known
        .map(|k| (k.clone(), true))
        .or_else(|| last_settings(paths));
    let bytes = match std::fs::read(&file) {
        Ok(b) => Some(b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            return Found {
                value: known.unwrap_or_default().0,
                wrong: Some(e.to_string()),
            }
        }
    };
    let there = bytes.is_some();
    let Some(bytes) = bytes.filter(|b| !blank(b)) else {
        let lost = known.filter(|(_, had_file)| *had_file || there);
        return Found {
            wrong: lost.is_some().then(|| LOST.into()),
            value: lost.unwrap_or_default().0,
        };
    };
    let text = String::from_utf8_lossy(&bytes);
    let (value, wrong) = parse_settings(&text, &known.unwrap_or_default().0);
    Found {
        value,
        wrong: (!wrong.is_empty()).then(|| wrong.join(", ")),
    }
}

/// The settings a text holds, and the keys (or the lines) it gives that cannot be read: those keep
/// `known`'s value.
fn parse_settings(text: &str, known: &Settings) -> (Settings, Vec<String>) {
    if let Ok(s) = toml::from_str::<Settings>(text) {
        return (s, vec![]);
    }
    let mut wrong: Vec<String> = vec![];
    let mut text = text.to_string();
    // A line that is no TOML costs the lines around it nothing.
    let table = loop {
        match toml::from_str::<toml::Table>(&text) {
            Ok(t) => break t,
            Err(e) => {
                let at = e.span().map_or(0, |s| s.start);
                let line = text.get(..at).and_then(|before| {
                    let start = before.rfind('\n').map_or(0, |i| i + 1);
                    let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
                    (end > start).then_some(start..end)
                });
                let Some(line) = line.filter(|_| wrong.len() < 50) else {
                    return (known.clone(), vec!["the whole file".into()]);
                };
                let key = text[line.clone()].split('=').next().unwrap_or("").trim();
                wrong.push(key.chars().take(40).collect());
                text.replace_range(line, "");
            }
        }
    };
    if table.is_empty() {
        return (known.clone(), wrong);
    }
    let object = |s: &Settings| match serde_json::to_value(s) {
        Ok(Value::Object(m)) => m,
        _ => Default::default(),
    };
    let known = object(known);
    let mut all = object(&Settings::default());
    for (k, v) in table {
        let before = all.clone();
        all.insert(k.clone(), serde_json::to_value(v).unwrap_or(Value::Null));
        if serde_json::from_value::<Settings>(Value::Object(all.clone())).is_err() {
            all = before;
            wrong.push(k);
        }
    }
    for k in &wrong {
        if let Some(v) = known.get(k) {
            all.insert(k.clone(), v.clone());
        }
    }
    let s = serde_json::from_value(Value::Object(all)).unwrap_or_default();
    (s, wrong)
}

// ---- the accounts ----------------------------------------------------------------------------

/// The accounts in `accounts.toml`. `known`: those the service has (none at its start). A list
/// that is gone, empty or cannot be read is made again from them, else from the vault, and saved.
/// Before the first run there is none anywhere.
pub fn accounts(paths: &Paths, known: &AccountList) -> Found<AccountList> {
    let file = paths.accounts_file();
    let (wrong, there) = match std::fs::read(&file) {
        Ok(b) if blank(&b) => ("empty".to_string(), false),
        Ok(b) => match toml::from_str::<AccountList>(&String::from_utf8_lossy(&b)) {
            Ok(value) => return Found { value, wrong: None },
            Err(e) => {
                let line = |s: std::ops::Range<usize>| {
                    1 + b.iter().take(s.start).filter(|c| **c == b'\n').count()
                };
                let at = e.span().map(line).unwrap_or(1);
                (format!("not a list of accounts (line {at})"), true)
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => ("missing".to_string(), false),
        // Its rights, an error of the disk: it may hold everything, and stays as it is.
        Err(e) => {
            return Found {
                value: known_or_kept(paths, known),
                wrong: Some(e.to_string()),
            }
        }
    };
    let value = known_or_kept(paths, known);
    if there {
        set_aside(paths, &file, &wrong);
    } else if value.accounts.is_empty() {
        return Found { value, wrong: None };
    }
    let _ = value.save(&file);
    Found {
        value,
        wrong: Some(wrong),
    }
}

fn known_or_kept(paths: &Paths, known: &AccountList) -> AccountList {
    if known.accounts.is_empty() {
        from_vault(paths)
    } else {
        known.clone()
    }
}

/// The accounts the vault has a folder for, each known by the address Claude Code wrote there, in
/// the order the service last showed them; and the one Claude Code is signed in with. An account
/// removed on purpose has no folder left.
fn from_vault(paths: &Paths) -> AccountList {
    let last = last_state(paths).unwrap_or_default();
    let shown: Vec<(&str, &str)> = last["accounts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| Some((a["name"].as_str()?, a["email"].as_str()?)))
        .collect();
    let mut found: Vec<Account> = std::fs::read_dir(&paths.vault)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|d| {
            let name = d.file_name().into_string().ok()?;
            if name.starts_with('.') {
                return None;
            }
            let slot = paths.account_slot(&name);
            // Its own file was lost too: a sign-in without an address is the account shown there.
            let email = slot.email().or_else(|| {
                let had = shown.iter().find(|(n, _)| *n == name)?.1;
                let signed_in = slot.oauth().is_ok_and(|o| o.is_some());
                (signed_in && had.contains('@')).then(|| had.to_string())
            })?;
            Some(Account { name, email })
        })
        .collect();
    // Before the first run there is no folder: the service takes Claude Code's account by itself.
    if found.is_empty() {
        return AccountList::default();
    }
    let mut list = AccountList::default();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    for a in found {
        if list.by_email(&a.email).is_none() {
            list.accounts.push(a);
        }
    }
    // The one in use may never have rested: it has no folder, and the name it had then.
    if let Some(email) = paths.main.email().filter(|e| list.by_email(e).is_none()) {
        let had = shown.iter().find(|(_, e)| e.eq_ignore_ascii_case(&email));
        match had.filter(|(n, _)| list.by_name(n).is_none()) {
            Some((name, _)) => list.accounts.push(Account {
                name: name.to_string(),
                email,
            }),
            None => {
                let _ = list.add(&email);
            }
        }
    }
    let place = |n: &str| shown.iter().position(|(s, _)| *s == n);
    list.accounts
        .sort_by_key(|a| place(&a.name).unwrap_or(usize::MAX));
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{atomic_write, Slot};
    use std::path::PathBuf;

    struct Tmp(Paths, PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.1);
        }
    }

    fn folders(tag: &str) -> Tmp {
        let root = std::env::temp_dir().join(format!("bascule-kept-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut p = Paths::from_env();
        p.home = root.join("home");
        p.state = root.join("state");
        p.vault = root.join("state/accounts");
        p.config_dir = root.join("config");
        p.files_only = true;
        p.main = Slot::config_dir(root.join("main")).files_only();
        for d in [&p.state, &p.config_dir, &p.main.dir] {
            std::fs::create_dir_all(d).unwrap();
        }
        Tmp(p, root)
    }

    fn signed_in(slot: &Slot, email: &str) {
        slot.set_account(Some(&json!({"emailAddress": email})))
            .unwrap();
    }

    fn names(l: &AccountList) -> Vec<&str> {
        l.accounts.iter().map(|a| a.name.as_str()).collect()
    }

    fn unreadable(p: &Paths) -> Vec<Value> {
        std::fs::read_to_string(p.log_file())
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|e| e["kind"] == "file.unreadable")
            .map(|e| e["data"].clone())
            .collect()
    }

    /// Four accounts in the vault, and a list that was lost: every one of them comes back, in the
    /// order they were shown. One removed on purpose does not.
    #[test]
    fn a_lost_list_is_made_again_from_the_vault() {
        let mut nul = vec![0u8; 512];
        nul.push(b'\n');
        for (tag, left) in [
            ("missing", None),
            ("empty", Some(vec![])),
            ("zeros", Some(nul)),
            ("cut", Some(b"[[account]]\nname = \"per".to_vec())),
        ] {
            let t = folders(tag);
            let p = &t.0;
            signed_in(&p.main, "perso@example.com");
            for (n, e) in [
                ("alt", "alt@x.io"),
                ("perso", "Perso@example.com"),
                ("pro", "pro@x.io"),
            ] {
                signed_in(&p.account_slot(n), e);
            }
            // A sign-in under way has a folder of its own.
            signed_in(&p.account_slot(".signin-pro"), "pro@x.io");
            let shown = json!({"accounts": [{"name": "pro", "email": "pro@x.io"},
                {"name": "perso", "email": "perso@example.com"}]});
            atomic_write(&p.snapshot_file(), &shown).unwrap();
            if let Some(b) = &left {
                std::fs::write(p.accounts_file(), b).unwrap();
            }
            let f = accounts(p, &AccountList::default());
            assert_eq!(names(&f.value), ["pro", "perso", "alt"], "{tag}");
            assert!(f.wrong.is_some(), "{tag}");
            // Saved: the next look has nothing to say. What could not be read is kept aside.
            let again = accounts(p, &AccountList::default());
            assert_eq!((names(&again.value).len(), again.wrong), (3, None), "{tag}");
            let aside = p.config_dir.join("accounts.toml.bad");
            assert_eq!(aside.exists(), tag == "cut", "{tag}");
            assert_eq!(unreadable(p).len(), usize::from(tag == "cut"), "{tag}");
            // Removed: its folder went with it.
            std::fs::remove_dir_all(p.account_slot("alt").dir).unwrap();
            std::fs::write(p.accounts_file(), "").unwrap();
            let f = accounts(p, &AccountList::default());
            assert_eq!(names(&f.value), ["pro", "perso"], "{tag}");
        }
    }

    /// The account in use never rested: it has no folder, and keeps the name it had.
    #[test]
    fn the_account_in_use_keeps_its_name() {
        let t = folders("in-use");
        signed_in(&t.0.main, "some.one@other.org");
        signed_in(&t.0.account_slot("some-one"), "some.one@x.io");
        let of = |email: &str| {
            json!({"accounts": [{"name": "some-one-2", "email": email},
                {"name": "some-one", "email": "some.one@x.io"}]})
        };
        atomic_write(&t.0.snapshot_file(), &of("some.one@other.org")).unwrap();
        let l = accounts(&t.0, &AccountList::default()).value;
        assert_eq!(names(&l), ["some-one-2", "some-one"]);
        assert_eq!(l.accounts[0].email, "some.one@other.org");
        // Demo mode wrote no address: a name of its own.
        std::fs::remove_file(t.0.accounts_file()).unwrap();
        atomic_write(&t.0.snapshot_file(), &of("s•••@o•••.org")).unwrap();
        let l = accounts(&t.0, &AccountList::default()).value;
        assert_eq!(l.accounts.len(), 2);
        assert!(l.by_email("some.one@other.org").is_some());
    }

    /// A power cut took the list and one account's own file: its sign-in is there, so is the account.
    #[test]
    fn an_account_whose_address_was_lost_too_is_not_forgotten() {
        let t = folders("no-address");
        let p = &t.0;
        signed_in(&p.account_slot("pro"), "pro@x.io");
        for n in ["alt", "left"] {
            std::fs::create_dir_all(p.account_slot(n).dir).unwrap();
            std::fs::write(&p.account_slot(n).conf, "").unwrap();
        }
        let tokens =
            json!({"claudeAiOauth": {"accessToken": "AT", "refreshToken": "RT", "expiresAt": 1}});
        atomic_write(&p.account_slot("alt").creds, &tokens).unwrap();
        // One without a sign-in has nothing to lose.
        let shown = json!({"accounts": [{"name": "alt", "email": "alt@x.io"},
            {"name": "left", "email": "left@x.io"}, {"name": "pro", "email": "pro@x.io"}]});
        atomic_write(&p.snapshot_file(), &shown).unwrap();
        let l = accounts(p, &AccountList::default()).value;
        assert_eq!(names(&l), ["alt", "pro"]);
        assert_eq!(l.accounts[0].email, "alt@x.io");
    }

    #[test]
    fn a_running_service_keeps_the_list_it_has() {
        let t = folders("running");
        let mut known = AccountList::default();
        known.add("a@x.io").unwrap();
        known.add("b@x.io").unwrap();
        std::fs::write(t.0.accounts_file(), "").unwrap();
        let f = accounts(&t.0, &known);
        assert_eq!(names(&f.value), ["a", "b"]);
        assert_eq!(f.wrong.as_deref(), Some("empty"));
        assert_eq!(
            AccountList::load(&t.0.accounts_file())
                .unwrap()
                .accounts
                .len(),
            2
        );
        // An account taken off the list, the last one too, is no loss.
        known.remove("a");
        known.remove("b");
        known.save(&t.0.accounts_file()).unwrap();
        let mut two = AccountList::default();
        two.add("a@x.io").unwrap();
        let f = accounts(&t.0, &two);
        assert_eq!((f.value.accounts.len(), f.wrong), (0, None));
    }

    #[test]
    fn a_first_run_finds_nothing_and_says_nothing() {
        let t = folders("first");
        let f = accounts(&t.0, &AccountList::default());
        assert_eq!((f.value.accounts.len(), f.wrong), (0, None));
        assert!(!t.0.accounts_file().exists());
        let s = settings(&t.0, None);
        assert_eq!((s.value, s.wrong), (Settings::default(), None));
        assert!(!t.0.settings_file().exists());
        // Claude Code is signed in: `Daemon::run` takes that account by itself.
        signed_in(&t.0.main, "a@x.io");
        let f = accounts(&t.0, &AccountList::default());
        assert_eq!((f.value.accounts.len(), f.wrong), (0, None));
    }

    #[test]
    fn one_wrong_value_costs_its_own_key_only() {
        let known = Settings {
            auto_switch: false,
            threshold_percent: 80.0,
            rotation: vec!["perso".into()],
            collect_seconds: 7,
            ..Default::default()
        };
        // A typing mistake that is no TOML, a value of another kind, a key of another version.
        let text = "threshold_percent = 9O\ncollect_seconds = \"soon\"\nauto_send = true\n\
                    a_new_one = 3\nlanguage = \"fr\"\n[thresholds]\nseven_day = 97\n";
        let (s, wrong) = parse_settings(text, &known);
        assert_eq!(wrong, ["threshold_percent", "collect_seconds"]);
        assert_eq!((s.threshold_percent, s.collect_seconds), (80.0, 7));
        assert!(s.auto_send && s.language == "fr");
        assert_eq!(s.threshold_for("seven_day"), 97.0);
        // What the file does not name has its default, as ever.
        assert!(s.auto_switch && s.rotation.is_empty());
        // Nothing of it can be read: nothing changes.
        let (s, wrong) = parse_settings("[[[[", &known);
        assert_eq!((s, wrong.len()), (known.clone(), 1));
        let (_, wrong) = parse_settings("rotation = [\n", &known);
        assert!(!wrong.is_empty());
        assert_eq!(parse_settings("auto_switch = false", &known).1.len(), 0);
    }

    /// The person paused the automatic switch; the file is lost, at a start or while it runs.
    #[test]
    fn a_lost_settings_file_does_not_undo_a_pause() {
        let paused = Settings {
            auto_switch: false,
            rotation: vec!["perso".into()],
            ..Default::default()
        };
        for (tag, left) in [
            ("gone", None),
            ("blank", Some("")),
            ("bad", Some("\u{0}\u{0}\n")),
        ] {
            let t = folders(&format!("pause-{tag}"));
            let state = json!({"settings": paused, "settings_file": true, "at": 1});
            write_cache(&t.0.snapshot_file(), &state).unwrap();
            if let Some(text) = left {
                std::fs::write(t.0.settings_file(), text).unwrap();
            }
            assert!(gone(&t.0.settings_file()));
            let f = settings(&t.0, None);
            assert_eq!(f.value, paused, "{tag}");
            assert_eq!(f.wrong.as_deref(), Some(LOST), "{tag}");
            f.value.save(&t.0.settings_file()).unwrap();
            assert_eq!(settings(&t.0, None).wrong, None, "written again");
            std::fs::remove_file(t.0.snapshot_file()).unwrap();
            std::fs::write(t.0.settings_file(), "").unwrap();
            assert_eq!(settings(&t.0, Some(&paused)).value, paused, "{tag}");
        }
    }

    /// Nobody ever changed a setting here: there is no file, and nothing was lost. The defaults of
    /// this version count, not those the version before had (0.18's state does not say whether there
    /// was a file).
    #[test]
    fn defaults_nobody_chose_are_not_taken_for_a_choice() {
        let before = Settings {
            auto_send: true,
            collect_seconds: 1,
            ..Default::default()
        };
        for said in [json!(null), json!(false)] {
            let t = folders("defaults");
            let state = json!({"settings": before, "settings_file": said});
            write_cache(&t.0.snapshot_file(), &state).unwrap();
            let f = settings(&t.0, None);
            assert_eq!((f.value, f.wrong), (Settings::default(), None));
            assert!(!t.0.settings_file().exists());
            // One that is there and cannot be read keeps what the service had.
            std::fs::write(t.0.settings_file(), "collect_seconds = \"soon\"\n").unwrap();
            let f = settings(&t.0, None);
            assert_eq!((f.value.collect_seconds, f.wrong.is_some()), (1, true));
        }
    }

    #[test]
    fn a_file_that_cannot_be_read_is_set_aside_and_said_once() {
        let t = folders("aside");
        let file = t.0.state.join("artifacts.json");
        assert_eq!(read::<Value>(&t.0, &file), None);
        std::fs::write(&file, "{\"copies\": [{\"url\": \"https://exam").unwrap();
        assert_eq!(read::<Value>(&t.0, &file), None);
        assert_eq!(read::<Value>(&t.0, &file), None);
        let said = unreadable(&t.0);
        assert_eq!(said.len(), 1);
        assert_eq!(said[0]["kept_as"], "artifacts.json.bad");
        assert!(!said[0].to_string().contains("exam"));
        assert!(t.0.state.join("artifacts.json.bad").exists());
        std::fs::write(&file, "{\"copies\": []}").unwrap();
        assert_eq!(read(&t.0, &file), Some(json!({"copies": []})));
    }

    #[test]
    fn a_stamp_tells_a_file_that_changed() {
        let t = folders("stamp");
        let file = t.0.state.join("x");
        let none = stamp(&file);
        std::fs::write(&file, "1").unwrap();
        let one = stamp(&file);
        assert_ne!(none, one);
        assert_eq!(one, stamp(&file));
        let new = t.0.state.join("y");
        std::fs::write(&new, "12").unwrap();
        std::fs::rename(&new, &file).unwrap();
        assert_ne!(one, stamp(&file));
    }
}
