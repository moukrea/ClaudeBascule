//! Windows' Credential Manager, the second place where Claude Code for Windows can keep a sign-in
//! (docs/internals.md). Once it is turned on, Claude Code still reads `.credentials.json`, until its next
//! token refresh: that one moves the sign-in there and removes the file, and a sign-in written to the
//! file from then on reaches nobody. Claude Bascule does not write the Credential Manager. This tells
//! where a sign-in can still be put, and where a run of Claude Code would take one out of reach.

use crate::store::Slot;
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

/// Claude Code's own switch for it, in the environment or in the `env` of its settings.
const FORCED: &str = "CLAUDE_CODE_FORCE_WINDOWS_CREDMAN";
/// The flag of Anthropic's servers, as Claude Code keeps it in its config.
const FLAG: &str = "tengu_windows_credman";

/// Who turned it on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Credman {
    Person,
    Anthropic,
}

impl std::fmt::Display for Credman {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Credman::Person => write!(f, "{FORCED} is set"),
            Credman::Anthropic => f.write_str("turned on by Anthropic"),
        }
    }
}

/// Whether it is turned on for the Claude Code of `slot`, from its next start or already. None on the
/// other systems.
pub fn turned_on(slot: &Slot) -> Option<Credman> {
    if !on_windows(slot) {
        return None;
    }
    let read =
        |file: &Path| -> Option<Value> { serde_json::from_slice(&std::fs::read(file).ok()?).ok() };
    decided(
        std::env::var(FORCED).ok().as_deref(),
        read(&slot.dir.join("settings.json")).as_ref(),
        read(&slot.conf).as_ref(),
    )
}

/// Whether Claude Code has moved the sign-in of `slot` there: it is turned on, and the file holds none.
pub fn took(slot: &Slot) -> Option<Credman> {
    let gone = on_windows(slot) && matches!(slot.oauth(), Ok(None));
    gone.then(|| turned_on(slot)).flatten()
}

fn on_windows(_slot: &Slot) -> bool {
    #[cfg(test)]
    if tests::as_on_windows().contains(&_slot.dir) {
        return true;
    }
    cfg!(windows)
}

/// Refuse to write a sign-in where Claude Code would not read it.
pub fn refuse_write(slot: &Slot) -> Result<()> {
    match took(slot) {
        None => Ok(()),
        Some(who) => bail!("Claude Code keeps its sign-in in Windows' Credential Manager ({who}), where Claude Bascule cannot change it"),
    }
}

/// Refuse to run Claude Code where it would take a sign-in out of reach.
pub fn refuse_run(slot: &Slot) -> Result<()> {
    match turned_on(slot) {
        None => Ok(()),
        Some(who) => bail!("Claude Code would put this sign-in in Windows' Credential Manager ({who}), where Claude Bascule cannot read it"),
    }
}

/// As Claude Code decides it at its start (2.1.337 and 2.1.352 for Windows).
fn decided(env: Option<&str>, settings: Option<&Value>, conf: Option<&Value>) -> Option<Credman> {
    let set = |v: Option<&str>| v == Some("1");
    let in_settings = settings.and_then(|s| s.pointer(&format!("/env/{FORCED}")));
    if set(env) || set(in_settings.and_then(Value::as_str)) {
        return Some(Credman::Person);
    }
    let flags = conf.and_then(|c| {
        let kept = |k: &str| c.get(k).filter(|v| !v.is_null());
        kept("cachedGrowthBookFeatures").or_else(|| kept("cachedFeatureFlags"))
    })?;
    (flags.get(FLAG) == Some(&Value::Bool(true))).then_some(Credman::Anthropic)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeSet;
    use std::path::PathBuf;
    use std::sync::{Mutex, MutexGuard};

    /// The folders a test looks at as on Windows, so that every system checks what holds there.
    static AS_ON_WINDOWS: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

    pub fn as_on_windows() -> MutexGuard<'static, BTreeSet<PathBuf>> {
        AS_ON_WINDOWS.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Run `f` as on Windows, in a folder where a session learned that the servers turned it on; they turn
    /// it off again afterwards.
    pub fn turned_on_in<T>(slot: &Slot, f: impl FnOnce() -> T) -> T {
        let turn = |on: bool| {
            let mut conf: Value = std::fs::read(&slot.conf)
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_else(|| json!({}));
            conf["cachedGrowthBookFeatures"] = json!({FLAG: on});
            std::fs::write(&slot.conf, conf.to_string()).unwrap();
        };
        turn(true);
        as_on_windows().insert(slot.dir.clone());
        let r = f();
        turn(false);
        as_on_windows().remove(&slot.dir);
        r
    }

    #[test]
    fn claude_code_says_when_it_uses_it() {
        let on = |env, settings: Value, conf: Value| decided(env, Some(&settings), Some(&conf));
        assert_eq!(decided(None, None, None), None);
        assert_eq!(on(None, json!({}), json!({})), None);
        // By hand, in either place; only « 1 » counts.
        assert_eq!(on(Some("1"), json!({}), json!({})), Some(Credman::Person));
        assert_eq!(on(Some("0"), json!({}), json!({})), None);
        let set = json!({"env": {"CLAUDE_CODE_FORCE_WINDOWS_CREDMAN": "1"}});
        assert_eq!(on(None, set, json!({})), Some(Credman::Person));
        // By the servers; the older name counts only without the newer one.
        let flag = |v: bool| json!({"tengu_windows_credman": v, "other": true});
        for (kept, want) in [
            (json!({"cachedGrowthBookFeatures": flag(true)}), true),
            (json!({"cachedGrowthBookFeatures": flag(false)}), false),
            (json!({"cachedFeatureFlags": flag(true)}), true),
            (
                json!({"cachedGrowthBookFeatures": flag(false), "cachedFeatureFlags": flag(true)}),
                false,
            ),
        ] {
            let who = on(None, json!({}), kept);
            assert_eq!(who, want.then_some(Credman::Anthropic));
        }
    }

    /// The whole way: what a session of Claude Code left in its folder. It counts on Windows only.
    #[test]
    fn a_sign_in_can_be_put_in_the_file_until_claude_code_moved_it() {
        let d = std::env::temp_dir().join(format!("bascule-credman-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let slot = Slot::config_dir(&d).files_only();
        let sign_in = json!({"accessToken": "a", "refreshToken": "r"});
        slot.set_oauth(Some(&sign_in)).unwrap();
        assert!(refuse_run(&slot).is_ok() && refuse_write(&slot).is_ok());
        turned_on_in(&slot, || {
            // Read from the file still; the next refresh of a Claude Code started there moves it.
            assert!(refuse_write(&slot).is_ok());
            let why = refuse_run(&slot).unwrap_err().to_string();
            assert!(why.contains("(turned on by Anthropic)"), "{why}");
            std::fs::remove_file(&slot.creds).unwrap();
            assert_eq!(took(&slot), Some(Credman::Anthropic));
            let why = refuse_write(&slot).unwrap_err().to_string();
            assert!(why.contains("(turned on by Anthropic)"), "{why}");
            // Whoever writes it; not in a folder of the vault, which only Claude Bascule reads.
            assert!(slot.set_oauth(Some(&sign_in)).is_err());
            assert!(!slot.creds.exists());
            let mut ours = slot.clone();
            ours.ours = true;
            ours.set_oauth(Some(&sign_in)).unwrap();
            std::fs::remove_file(&slot.creds).unwrap();
        });
        // Nothing remembers it once it is off again.
        assert_eq!(took(&slot), None);
        assert!(refuse_run(&slot).is_ok() && refuse_write(&slot).is_ok());
        let on = json!({"cachedGrowthBookFeatures": {FLAG: true}});
        std::fs::write(&slot.conf, on.to_string()).unwrap();
        assert_eq!(took(&slot).is_some(), cfg!(windows));
        std::fs::remove_dir_all(d).unwrap();
    }
}
