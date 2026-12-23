//! What Claude Code works with, as it says itself: the claude.ai sign-in Claude Bascule moves, or what
//! its settings put in its place (an API key, a helper that gives one, another provider), and then
//! changing account changes nothing. And the organizations a company allows on this computer.

use crate::paths::Paths;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

/// The ways to work without the sign-in (`claude auth status`, 2.1.352: `authMethod`). One this list
/// does not have changes nothing: a new name must not be taken for one of them.
const OTHERS: [&str; 4] = ["api_key", "api_key_helper", "oauth_token", "third_party"];

fn other_in(status: &Value) -> Option<String> {
    let method = status.get("authMethod")?.as_str()?;
    OTHERS.contains(&method).then(|| method.to_string())
}

/// Ask Claude Code, in its own place. It sends nothing while the token there is good for more than a
/// few minutes: the caller makes sure of it. None when it uses the sign-in, or does not say.
pub fn ask(paths: &Paths) -> Option<String> {
    let mut cmd = crate::platform::claude();
    cmd.args(["auth", "status"])
        .env("DISABLE_AUTOUPDATER", "1")
        .stdin(Stdio::null());
    match &paths.claude_config {
        Some(dir) => cmd.env("CLAUDE_CONFIG_DIR", dir),
        None => cmd.env_remove("CLAUDE_CONFIG_DIR"),
    };
    let out = crate::platform::output_within(&mut cmd, Duration::from_secs(20)).ok()?;
    other_in(&serde_json::from_slice(&out.stdout).ok()?)
}

/// Where a company puts the settings nobody can change on this computer.
pub fn managed_settings() -> PathBuf {
    let dir = if cfg!(target_os = "macos") {
        "/Library/Application Support/ClaudeCode"
    } else if cfg!(windows) {
        r"C:\Program Files\ClaudeCode"
    } else {
        "/etc/claude-code"
    };
    Path::new(dir).join("managed-settings.json")
}

/// The organizations Claude Code accepts here (`forceLoginOrgUUID`, one or several); None: all. With
/// the sign-in of another one in its place, every new session stops (2.1.352: « This machine requires
/// organization … »).
pub fn organizations(file: &Path) -> Option<Vec<String>> {
    let settings: Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    let of = |v: &Value| v.as_str().map(|s| s.trim().to_lowercase());
    let all: Vec<String> = match settings.get("forceLoginOrgUUID")? {
        Value::Array(a) => a.iter().filter_map(of).collect(),
        one => of(one).into_iter().collect(),
    };
    Some(all).filter(|a| !a.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_what_is_known_to_replace_the_sign_in_does() {
        for (says, other) in [
            (json!({"loggedIn": true, "authMethod": "claude.ai"}), None),
            (
                json!({"authMethod": "api_key_helper"}),
                Some("api_key_helper"),
            ),
            (json!({"authMethod": "something_new"}), None),
            (json!({}), None),
        ] {
            assert_eq!(other_in(&says).as_deref(), other, "{says}");
        }
    }

    #[test]
    fn a_companys_organizations_are_read() {
        let dir = std::env::temp_dir().join(format!("bascule-managed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("managed-settings.json");
        assert_eq!(organizations(&file), None);
        for (settings, orgs) in [
            (json!({"forceLoginOrgUUID": "AA-1"}), Some(vec!["aa-1"])),
            (
                json!({"forceLoginOrgUUID": ["aa-1", "bb-2"]}),
                Some(vec!["aa-1", "bb-2"]),
            ),
            (json!({"forceLoginOrgUUID": []}), None),
            (json!({"forceLoginMethod": "claudeai"}), None),
        ] {
            std::fs::write(&file, settings.to_string()).unwrap();
            let orgs = orgs.map(|o| o.into_iter().map(str::to_string).collect::<Vec<_>>());
            assert_eq!(organizations(&file), orgs, "{settings}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
