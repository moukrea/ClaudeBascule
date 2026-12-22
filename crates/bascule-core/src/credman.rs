//! Windows' Credential Manager, the second place where Claude Code for Windows can keep a sign-in
//! (docs/internals.md). Once it is turned on, Claude Code reads it before `.credentials.json` and removes
//! that file: a switch written there reaches nobody, and the sign-in it moved is in no use. Claude
//! Bascule does not write the Credential Manager: this tells when Claude Code uses it, and nothing is
//! then moved.

use crate::store::Slot;
use serde::Serialize;
use serde_json::Value;
use std::path::Path;

/// Claude Code's own switch for it, in the environment or in the `env` of its settings.
const FORCED: &str = "CLAUDE_CODE_FORCE_WINDOWS_CREDMAN";
/// The flag of Anthropic's servers, as Claude Code keeps it in its config.
const FLAG: &str = "tengu_windows_credman";

/// Who turned it on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Credman {
    Person,
    Anthropic,
}

/// Why an account is shown signed out when its sign-in is only out of reach (`AccountState::ended`).
pub const REASON: &str = "credential_manager";

/// Whether Claude Code keeps the sign-in of `slot` in the Credential Manager, from its next start or
/// already. None on the other systems.
pub fn in_use(slot: &Slot) -> Option<Credman> {
    if !cfg!(windows) {
        return None;
    }
    let read =
        |file: &Path| -> Option<Value> { serde_json::from_slice(&std::fs::read(file).ok()?).ok() };
    turned_on(
        std::env::var(FORCED).ok().as_deref(),
        read(&slot.dir.join("settings.json")).as_ref(),
        read(&slot.conf).as_ref(),
    )
}

/// Refuse to write a sign-in where Claude Code would not read it, or to run Claude Code where it would
/// put one out of reach.
pub fn refuse(slot: &Slot) -> anyhow::Result<()> {
    let who = match in_use(slot) {
        None => return Ok(()),
        Some(Credman::Person) => format!("{FORCED} is set"),
        Some(Credman::Anthropic) => "turned on by Anthropic".into(),
    };
    anyhow::bail!("Claude Code keeps its sign-in in Windows' Credential Manager ({who}), where Claude Bascule cannot change it")
}

/// As Claude Code decides it at its start (2.1.337 and 2.1.352 for Windows).
fn turned_on(env: Option<&str>, settings: Option<&Value>, conf: Option<&Value>) -> Option<Credman> {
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
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn claude_code_says_when_it_uses_it() {
        let on = |env, settings: Value, conf: Value| turned_on(env, Some(&settings), Some(&conf));
        assert_eq!(turned_on(None, None, None), None);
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

    /// The whole way on Windows: what a session of Claude Code left in its folder.
    #[cfg(windows)]
    #[test]
    fn a_folder_whose_sign_in_is_out_of_reach_is_refused() {
        let d = std::env::temp_dir().join(format!("bascule-credman-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let slot = Slot::config_dir(&d);
        assert!(refuse(&slot).is_ok());
        let kept = json!({"cachedGrowthBookFeatures": {"tengu_windows_credman": true}});
        std::fs::write(&slot.conf, kept.to_string()).unwrap();
        let why = refuse(&slot).unwrap_err().to_string();
        assert!(why.contains("turned on by Anthropic"), "{why}");
        std::fs::remove_dir_all(d).unwrap();
    }
}
