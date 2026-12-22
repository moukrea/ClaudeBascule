//! Claude Code credential files: read and write `claudeAiOauth` and `oauthAccount` only.
//!
//! Rules (docs/internals.md): every other key is preserved (`mcpOAuth`...), writes are atomic
//! (temp file in the same directory, fsync, rename) with mode 0600, never through a symlink.
//! Tokens are only ever shown as a short fingerprint.

use anyhow::{bail, Context, Result};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Where one Claude Code identity lives: its credentials and its global config file.
/// For `~/.claude` the config is `~/.claude.json`; for a `CLAUDE_CONFIG_DIR` it is inside the dir.
/// Credentials are a file (`.credentials.json`) on Linux and Windows; on macOS Claude Code keeps
/// them in the login keychain (service, account), with the file as a fallback.
#[derive(Clone, Debug)]
pub struct Slot {
    pub dir: PathBuf,
    pub creds: PathBuf,
    pub conf: PathBuf,
    pub keychain: Option<(String, String)>,
}

impl Slot {
    /// A `CLAUDE_CONFIG_DIR`-style directory (vault entries, test dirs).
    pub fn config_dir(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        let keychain = cfg!(target_os = "macos").then(|| {
            (
                crate::platform::keychain_service(Some(&dir)),
                crate::platform::keychain_account(),
            )
        });
        Slot {
            creds: dir.join(".credentials.json"),
            conf: dir.join(".claude.json"),
            dir,
            keychain,
        }
    }

    /// A slot that only uses files (tests, and test dirs on any platform).
    pub fn files_only(mut self) -> Self {
        self.keychain = None;
        self
    }

    /// How long a running Claude Code may go on with the sign-in it had (ms): with a file it sees the
    /// change at its next request; it keeps the keychain's answer for 30 s (2.1.337 for macOS).
    pub fn keeps_ms(&self) -> i64 {
        if self.keychain.is_some() {
            31_000
        } else {
            0
        }
    }

    /// The default Claude Code home: `~/.claude` with `~/.claude.json` next to it.
    pub fn main(home: &Path) -> Self {
        Slot {
            dir: home.join(".claude"),
            creds: home.join(".claude").join(".credentials.json"),
            conf: home.join(".claude.json"),
            keychain: cfg!(target_os = "macos").then(|| {
                (
                    crate::platform::keychain_service(None),
                    crate::platform::keychain_account(),
                )
            }),
        }
    }

    /// The whole credentials document (keychain item or file).
    fn read_creds(&self) -> Result<Option<Map<String, Value>>> {
        if let Some((service, account)) = &self.keychain {
            if let Some(text) = crate::platform::keychain_read(service, account)? {
                return match serde_json::from_str::<Value>(&text)? {
                    Value::Object(m) => Ok(Some(m)),
                    _ => bail!("the keychain item is not a JSON object"),
                };
            }
        }
        read_object(&self.creds)
    }

    fn write_creds(&self, map: Map<String, Value>) -> Result<()> {
        if let Some((service, account)) = &self.keychain {
            // Where Claude Code keeps it: the keychain when the item exists or no file does.
            if crate::platform::keychain_read(service, account)?.is_some() || !self.creds.exists() {
                return crate::platform::keychain_write(
                    service,
                    account,
                    &serde_json::to_string(&Value::Object(map))?,
                );
            }
        }
        atomic_write(&self.creds, &Value::Object(map))
    }

    pub fn oauth(&self) -> Result<Option<Value>> {
        Ok(self
            .read_creds()?
            .and_then(|m| m.get("claudeAiOauth").cloned())
            .filter(|v| !v.is_null()))
    }

    pub fn set_oauth(&self, oauth: Option<&Value>) -> Result<()> {
        let mut map = self.read_creds()?.unwrap_or_default();
        match oauth {
            Some(v) => {
                map.insert("claudeAiOauth".into(), v.clone());
            }
            None => {
                if map.remove("claudeAiOauth").is_none() {
                    return Ok(());
                }
            }
        }
        self.write_creds(map)
    }

    pub fn account(&self) -> Result<Option<Value>> {
        Ok(read_object(&self.conf)?
            .and_then(|m| m.get("oauthAccount").cloned())
            .filter(|v| !v.is_null()))
    }

    pub fn set_account(&self, account: Option<&Value>) -> Result<()> {
        update_key(&self.conf, "oauthAccount", account)
    }

    pub fn email(&self) -> Option<String> {
        self.account().ok().flatten().and_then(|a| {
            a.get("emailAddress")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
    }

    /// Record in `approvedAccountMoves` that a session started on any of `logins` (`login_key`)
    /// may go on with any other, both ways: Claude Code's own "Continue, and don't ask again"
    /// answer (docs/internals.md). Writes only when an entry is missing; other entries and keys
    /// are kept. Returns how many entries were added.
    pub fn approve_moves(&self, logins: &[String]) -> Result<usize> {
        let Some(mut map) = read_object(&self.conf)? else {
            return Ok(0);
        };
        let moves = map
            .entry("approvedAccountMoves")
            .or_insert_with(|| Value::Object(Map::new()));
        // A shape this version does not know: leave it to Claude Code.
        let Some(moves) = moves.as_object_mut() else {
            return Ok(0);
        };
        let mut added = 0;
        for from in logins {
            for to in logins {
                let key = format!("{from}>{to}");
                if from != to && moves.get(&key) != Some(&Value::Bool(true)) {
                    moves.insert(key, Value::Bool(true));
                    added += 1;
                }
            }
        }
        if added > 0 {
            atomic_write(&self.conf, &Value::Object(map))?;
        }
        Ok(added)
    }
}

/// Claude Code's name for a sign-in in `approvedAccountMoves`:
/// `login:<accountUuid>:<organizationUuid>`, from an `oauthAccount` object.
pub fn login_key(account: &Value) -> Option<String> {
    let s = |k: &str| {
        account
            .get(k)
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty() && !v.contains([':', '>']))
    };
    Some(format!(
        "login:{}:{}",
        s("accountUuid")?,
        s("organizationUuid")?
    ))
}

/// A token's fingerprint: the first 10 hex digits of its SHA-256.
pub fn fp(token: &str) -> String {
    if token.is_empty() {
        return "-".into();
    }
    let digest = Sha256::digest(token.as_bytes());
    digest.iter().take(5).map(|b| format!("{b:02x}")).collect()
}

/// What can be said about an OAuth block without showing a token.
#[derive(Clone, Debug, serde::Serialize, PartialEq)]
pub struct TokenInfo {
    pub access: String,
    pub refresh: String,
    pub expires_at: Option<i64>,
    pub refresh_expires_at: Option<i64>,
    pub subscription: Option<String>,
    pub tier: Option<String>,
}

impl TokenInfo {
    pub fn of(oauth: &Value) -> Self {
        let s = |k: &str| {
            oauth
                .get(k)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let o = |k: &str| oauth.get(k).and_then(Value::as_str).map(str::to_string);
        TokenInfo {
            access: fp(&s("accessToken")),
            refresh: fp(&s("refreshToken")),
            expires_at: oauth.get("expiresAt").and_then(Value::as_i64),
            refresh_expires_at: oauth.get("refreshTokenExpiresAt").and_then(Value::as_i64),
            subscription: o("subscriptionType"),
            tier: o("rateLimitTier"),
        }
    }
}

/// Why a `claudeAiOauth` block is no usable sign-in any more, or None when it is one.
///
/// A Claude Code sign-in lasts 30 days: `refreshTokenExpiresAt` is the sign-in time plus 30 days
/// and a refresh keeps it. Past it, Claude Code (2.1.352) rewrites the block without its tokens,
/// `expiresAt: 0` and `loginEnded: "time_limit"`, keeping the plan and account fields
/// (docs/internals.md). The reason is `loginEnded`'s value, `time_limit` when the refresh expiry
/// passed before Claude Code said so, or `no_refresh_token`.
pub fn sign_in_ended(oauth: &Value, now_ms: i64) -> Option<String> {
    match oauth.get("loginEnded") {
        None | Some(Value::Null) => {}
        Some(Value::String(r)) if !r.is_empty() => return Some(r.clone()),
        Some(_) => return Some("ended".into()),
    }
    if oauth
        .get("refreshToken")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
    {
        return Some("no_refresh_token".into());
    }
    if oauth
        .get("refreshTokenExpiresAt")
        .and_then(Value::as_i64)
        .is_some_and(|t| t > 0 && t <= now_ms)
    {
        return Some("time_limit".into());
    }
    None
}

pub fn access_token(oauth: &Value) -> Option<&str> {
    oauth
        .get("accessToken")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
}

fn read_object(path: &Path) -> Result<Option<Map<String, Value>>> {
    match fs::read(path) {
        Ok(bytes) if bytes.iter().all(u8::is_ascii_whitespace) => Ok(Some(Map::new())),
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes)
            .with_context(|| format!("parse {}", path.display()))?
        {
            Value::Object(m) => Ok(Some(m)),
            _ => bail!("{} is not a JSON object", path.display()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
    }
}

fn update_key(path: &Path, key: &str, value: Option<&Value>) -> Result<()> {
    let mut map = read_object(path)?.unwrap_or_default();
    match value {
        Some(v) => {
            map.insert(key.to_string(), v.clone());
        }
        None => {
            if map.remove(key).is_none() && !path.exists() {
                return Ok(());
            }
        }
    }
    atomic_write(path, &Value::Object(map))
}

/// Write JSON atomically with mode 0600; refuses a symlink target.
pub fn atomic_write(path: &Path, value: &Value) -> Result<()> {
    atomic_write_mode(path, value, 0o600)
}

fn atomic_write_mode(path: &Path, value: &Value, mode: u32) -> Result<()> {
    let mut text = serde_json::to_string_pretty(value)?;
    text.push('\n');
    atomic_write_text(path, &text, mode)
}

/// Write text atomically (temporary file, then rename) with the given Unix mode, never through a
/// symlink.
pub fn atomic_write_text(path: &Path, text: &str, mode: u32) -> Result<()> {
    if fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
    {
        bail!("refusing to write through a symlink: {}", path.display());
    }
    let dir = path.parent().context("no parent directory")?;
    fs::create_dir_all(dir)?;
    let name = path.file_name().context("no file name")?.to_string_lossy();
    let tmp = dir.join(format!(".{name}.bascule.{}.tmp", std::process::id()));
    let result = (|| -> Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(mode);
        }
        #[cfg(not(unix))]
        let _ = mode;
        let mut f = opts.open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        fs::rename(&tmp, path)?;
        #[cfg(unix)]
        fs::File::open(dir)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.with_context(|| format!("write {}", path.display()))
}

/// Create a private directory (0700 on Unix; on Windows the user's profile already is).
pub fn private_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bascule-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn set_oauth_keeps_other_keys_and_mode() {
        let d = tmpdir("store");
        let slot = Slot::config_dir(&d).files_only();
        atomic_write(
            &slot.creds,
            &json!({"mcpOAuth": {"x": 1}, "claudeAiOauth": {"accessToken": "a"}}),
        )
        .unwrap();
        slot.set_oauth(Some(&json!({"accessToken": "b"}))).unwrap();
        let all: Value = serde_json::from_slice(&fs::read(&slot.creds).unwrap()).unwrap();
        assert_eq!(all["mcpOAuth"]["x"], 1);
        assert_eq!(all["claudeAiOauth"]["accessToken"], "b");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&slot.creds).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        slot.set_oauth(None).unwrap();
        assert!(slot.oauth().unwrap().is_none());
        let all: Value = serde_json::from_slice(&fs::read(&slot.creds).unwrap()).unwrap();
        assert_eq!(all["mcpOAuth"]["x"], 1);
        fs::remove_dir_all(d).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlink() {
        let d = tmpdir("symlink");
        let real = d.join("real.json");
        atomic_write(&real, &json!({})).unwrap();
        let link = d.join("link.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(atomic_write(&link, &json!({"a": 1})).is_err());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn an_ended_sign_in_is_no_usable_one() {
        let now = 1_800_000_000_000_i64;
        // What Claude Code 2.1.352 left once the 30 days were over (values made up).
        let ended = json!({"expiresAt": 0, "loginEnded": "time_limit", "refreshTokenExpiresAt": now - 1000,
            "subscriptionType": "max", "rateLimitTier": "default_claude_max_20x", "scopes": ["user:inference"],
            "accountUuid": "u", "organizationUuid": "o"});
        assert_eq!(sign_in_ended(&ended, now).as_deref(), Some("time_limit"));
        let live = json!({"accessToken": "a", "refreshToken": "r", "expiresAt": now + 1000,
            "refreshTokenExpiresAt": now + 86_400_000});
        assert_eq!(sign_in_ended(&live, now), None);
        // No refresh expiry known (older blocks): usable while it has a refresh token.
        assert_eq!(
            sign_in_ended(&json!({"accessToken": "a", "refreshToken": "r"}), now),
            None
        );
        assert_eq!(
            sign_in_ended(&json!({"accessToken": "a", "refreshToken": ""}), now).as_deref(),
            Some("no_refresh_token")
        );
        // The 30 days are over, Claude Code has not said so yet.
        let mut late = live.clone();
        late["refreshTokenExpiresAt"] = json!(now);
        assert_eq!(sign_in_ended(&late, now).as_deref(), Some("time_limit"));
        let mut other = live;
        other["loginEnded"] = json!("revoked");
        assert_eq!(sign_in_ended(&other, now).as_deref(), Some("revoked"));
        // Its fingerprints say nothing either.
        assert_eq!(TokenInfo::of(&ended).refresh, "-");
        assert_eq!(
            TokenInfo::of(&ended).tier.as_deref(),
            Some("default_claude_max_20x")
        );
    }

    #[test]
    fn fingerprint_hides_token() {
        let f = fp("sk-ant-oat01-secret");
        assert_eq!(f.len(), 10);
        assert!(!f.contains("secret"));
        assert_eq!(fp(""), "-");
    }
}
