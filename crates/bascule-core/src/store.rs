//! Claude Code credential files: read and write `claudeAiOauth` and `oauthAccount` only.
//!
//! Rules (docs/internals.md): every other key keeps its very text (`mcpOAuth`...), changes are made
//! under Claude Code's own locks (`claude_locks`), writes are atomic (temp file in the same
//! directory, fsync, rename) with mode 0600, never through a symlink. Tokens are only ever shown as
//! a short fingerprint.

use crate::claude_locks::{Guards, Held};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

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
    /// Claude Code is told of this folder (`CLAUDE_CONFIG_DIR`); its default one it knows.
    pub told: bool,
    /// A folder of the vault: nothing of the user's is in its files.
    pub ours: bool,
}

/// How long a change waits for Claude Code's lock on the same file: it holds one for a few
/// milliseconds, some seconds on a computer that is overloaded.
const LOCK_WAIT: Duration = Duration::from_secs(12);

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
            told: true,
            ours: false,
        }
    }

    /// The same, where Claude Code still keeps its global config in an older version's file: it reads
    /// `<dir>/.config.json` before any other when it is there (2.1.337).
    pub fn with_its_config(mut self) -> Self {
        let old = self.dir.join(".config.json");
        let size = |p: &Path| {
            let m = fs::metadata(p).ok().filter(|m| m.is_file());
            m.map(|m| m.len())
        };
        if size(&old).is_some_and(|n| n > 0 || size(&self.conf).is_none()) {
            self.conf = old;
        }
        self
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
            told: false,
            ours: false,
        }
    }

    // ---- Claude Code's locks for this folder (docs/internals.md) ----------------------------

    /// Held while Claude Code renews the token here: this folder's lock and the one older versions
    /// know, next to the folder's real place.
    pub fn renewal_locks(&self) -> Vec<(PathBuf, Guards)> {
        let real = fs::canonicalize(&self.dir).unwrap_or_else(|_| self.dir.clone());
        vec![
            (self.dir.join(".oauth_refresh.lock"), Guards::Renewal),
            (beside(&real, ".lock"), Guards::OldRenewal),
        ]
    }

    /// Held around each change of the credentials.
    pub fn creds_lock(&self) -> (PathBuf, Guards) {
        (self.dir.join(".storage-write.lock"), Guards::Credentials)
    }

    /// Held around each change of the global config.
    pub fn conf_lock(&self) -> (PathBuf, Guards) {
        (beside(&self.conf, ".lock"), Guards::Config)
    }

    // ---- the files --------------------------------------------------------------------------

    /// The whole credentials document (keychain item or file).
    fn read_creds(&self) -> Result<Option<Doc>> {
        step(Step::Read(&self.creds))?;
        if let Some((service, account)) = &self.keychain {
            if let Some(text) = crate::platform::keychain_read(service, account)? {
                // Not in a form this version knows: never taken for an empty one.
                let doc = Doc::parse(&text).map_err(|e| Unreadable(e.to_string()));
                return Ok(Some(doc.context("the keychain item is not a JSON object")?));
            }
        }
        read_doc(&self.creds)
    }

    /// The credentials for a change of them. A file that is no JSON (cut short by a power cut) holds
    /// nothing to keep: Claude Code writes over it too.
    fn creds_to_change(&self) -> Result<Doc> {
        match self.read_creds() {
            Err(e) if self.keychain.is_none() && unreadable(&e) => Ok(Doc::default()),
            r => Ok(r?.unwrap_or_default()),
        }
    }

    /// The credentials with this sign-in in them (none: without one), on the disk next to the
    /// others and only to be put in their place (`Ready::put`): a full disk is found here, before
    /// anything changes. The caller holds `creds_lock`.
    pub(crate) fn ready_oauth(&self, oauth: Option<&Value>) -> Result<Ready> {
        if oauth.is_some() && !self.ours {
            crate::credman::refuse_write(self)?;
        }
        let mut doc = self.creds_to_change()?;
        doc.set("claudeAiOauth", oauth)?;
        if let Some((service, account)) = &self.keychain {
            // Where Claude Code keeps it: the keychain when the item exists or no file does.
            if crate::platform::keychain_read(service, account)?.is_some() || !self.creds.exists() {
                return Ok(Ready::Item {
                    service: service.clone(),
                    account: account.clone(),
                    text: ascii(&doc.text(false)),
                });
            }
        }
        Ready::file(&self.creds, &doc.text(true), 0o600)
    }

    pub fn oauth(&self) -> Result<Option<Value>> {
        match self.read_creds()? {
            Some(doc) => doc.get("claudeAiOauth"),
            None => Ok(None),
        }
    }

    /// Replace the sign-in kept here, or remove it, under Claude Code's lock.
    pub fn set_oauth(&self, oauth: Option<&Value>) -> Result<()> {
        if oauth.is_none() && self.is_empty()? {
            return Ok(());
        }
        let _held = Held::take(&[self.creds_lock()], LOCK_WAIT)?;
        self.put_oauth(oauth)
    }

    /// `set_oauth` for a caller that holds the lock.
    pub(crate) fn put_oauth(&self, oauth: Option<&Value>) -> Result<()> {
        if oauth.is_none() && self.is_empty()? {
            return Ok(());
        }
        self.ready_oauth(oauth)?.put()
    }

    /// Remove the sign-in kept here if its refresh token is still `refresh` (a fingerprint): another
    /// one is a newer sign-in, which stays. Returns whether it went. The caller holds the lock.
    pub(crate) fn drop_oauth(&self, refresh: &str) -> Result<bool> {
        let there = self.oauth()?.map(|o| TokenInfo::of(&o).refresh);
        if refresh == "-" || there.as_deref() != Some(refresh) {
            return Ok(false);
        }
        // Without room for the file without it: one of ours holds nothing else, and goes whole. Two
        // places with one token that serves once would be two programs that renew it.
        self.put_oauth(None).or_else(|e| match self.keychain {
            None if self.ours => self.remove_creds().map_err(|_| e),
            _ => Err(e),
        })?;
        Ok(true)
    }

    fn remove_creds(&self) -> Result<()> {
        step(Step::Replace(&self.creds))?;
        fs::remove_file(&self.creds)?;
        self.settle();
        Ok(())
    }

    fn is_empty(&self) -> Result<bool> {
        match self.oauth() {
            Err(e) if unreadable(&e) => Ok(true),
            r => Ok(r?.is_none()),
        }
    }

    pub fn account(&self) -> Result<Option<Value>> {
        step(Step::Read(&self.conf))?;
        match read_doc(&self.conf)? {
            Some(doc) => doc.get("oauthAccount"),
            None => Ok(None),
        }
    }

    /// `account`, parsed again only when the file changed: it is asked several times a second, and
    /// this file holds much more.
    pub(crate) fn account_seen(&self) -> Result<Option<Value>> {
        type Kept = HashMap<PathBuf, (SystemTime, u64, Option<Value>)>;
        static SEEN: Mutex<Option<Kept>> = Mutex::new(None);
        // A file changed a moment ago may change again within the same tick of its clock.
        let settled = fs::metadata(&self.conf).ok().and_then(|m| {
            let t = m.modified().ok()?;
            let old = SystemTime::now().duration_since(t).ok()? > Duration::from_secs(2);
            old.then_some((t, m.len()))
        });
        let Some((t, len)) = settled else {
            return self.account();
        };
        let kept =
            |m: &mut Option<Kept>| m.get_or_insert_with(HashMap::new).get(&self.conf).cloned();
        if let Some((t0, len0, v)) = kept(&mut SEEN.lock().unwrap_or_else(|e| e.into_inner())) {
            if (t0, len0) == (t, len) {
                return Ok(v);
            }
        }
        let v = self.account()?;
        SEEN.lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(HashMap::new)
            .insert(self.conf.clone(), (t, len, v.clone()));
        Ok(v)
    }

    pub fn set_account(&self, account: Option<&Value>) -> Result<()> {
        self.set_account_within(account, LOCK_WAIT)
    }

    /// `set_account`, waiting for Claude Code's lock at most `wait`.
    pub(crate) fn set_account_within(&self, account: Option<&Value>, wait: Duration) -> Result<()> {
        self.set_account_if(account, wait, &|| Ok(true)).map(drop)
    }

    /// The same, only when `still` says so once the lock is taken. Returns whether it was written.
    pub(crate) fn set_account_if(
        &self,
        account: Option<&Value>,
        wait: Duration,
        still: &dyn Fn() -> Result<bool>,
    ) -> Result<bool> {
        if account.is_none() && !self.conf.exists() {
            return Ok(true);
        }
        let _held = Held::take(&[self.conf_lock()], wait)?;
        if !still()? {
            return Ok(false);
        }
        step(Step::Read(&self.conf))?;
        let mut doc = match read_doc(&self.conf) {
            Err(e) if self.ours && unreadable(&e) => Doc::default(),
            // The user's own (projects, MCP servers), empty or cut short: Claude Code says so and
            // names its last backup; written over, it would start as if new.
            r => r?.unwrap_or_default(),
        };
        doc.set("oauthAccount", account)?;
        Ready::file(&self.conf, &doc.text(true), 0o600)?.put()?;
        Ok(true)
    }

    pub fn email(&self) -> Option<String> {
        self.account().ok().flatten().as_ref().and_then(email_of)
    }

    /// Record in `approvedAccountMoves` that a session started on any of `logins` (`login_key`)
    /// may go on with any other, both ways: Claude Code's own "Continue, and don't ask again"
    /// answer (docs/internals.md). Writes only when an entry is missing; other entries and keys
    /// are kept. Returns how many entries were added.
    pub fn approve_moves(&self, logins: &[String]) -> Result<usize> {
        let missing = |doc: &Doc| -> Result<Option<(Map<String, Value>, usize)>> {
            let mut moves = match doc.get("approvedAccountMoves")? {
                None => Map::new(),
                Some(Value::Object(m)) => m,
                // A shape this version does not know: leave it to Claude Code.
                Some(_) => return Ok(None),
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
            Ok((added > 0).then_some((moves, added)))
        };
        let look = || -> Result<Option<Doc>> {
            step(Step::Read(&self.conf))?;
            read_doc(&self.conf)
        };
        let needed = match look()? {
            Some(doc) => missing(&doc)?.is_some(),
            None => false,
        };
        if !needed {
            return Ok(0);
        }
        // Read again under the lock: a session may have written since.
        let _held = Held::take(&[self.conf_lock()], Duration::from_secs(2))?;
        let Some(mut doc) = look()? else {
            return Ok(0);
        };
        let Some((moves, added)) = missing(&doc)? else {
            return Ok(0);
        };
        doc.set("approvedAccountMoves", Some(&Value::Object(moves)))?;
        Ready::file(&self.conf, &doc.text(true), 0o600)?.put()?;
        Ok(added)
    }

    /// Whether Claude Code could save here what a refresh gives it: it sends the refresh token,
    /// which ends it, without looking first.
    pub(crate) fn can_save(&self) -> Result<()> {
        takes(&self.dir).context("nothing can be saved in the account's folder")
    }

    /// Claude Code syncs the credentials it saves, not their folder: a power cut just after a refresh
    /// could bring back the file with the token that has served.
    pub(crate) fn settle(&self) {
        #[cfg(unix)]
        if let Ok(dir) = fs::File::open(&self.dir) {
            let _ = sync(&dir);
        }
    }
}

/// Whether a folder takes as much as a credentials file with many MCP sign-ins: known by trying.
pub(crate) fn takes(dir: &Path) -> Result<()> {
    Ready::file(&dir.join(".room"), &" ".repeat(64 * 1024), 0o600).map(drop)
}

/// Remove what a program that was killed left in a folder: a temporary file (`Ready::file`), which may
/// hold a sign-in, or a lock on its way to its place. Not a recent one: another program may be at it.
pub(crate) fn sweep(dir: &Path) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !(name.starts_with('.') && name.contains(".bascule.") && name.ends_with(".tmp")) {
            continue;
        }
        let made = e.metadata().and_then(|m| m.modified()).ok();
        let age = made.and_then(|t| t.elapsed().ok());
        if age.is_some_and(|a| a > Duration::from_secs(120)) {
            let _ = fs::remove_file(e.path()).or_else(|_| fs::remove_dir(e.path()));
        }
    }
}

/// `<path><end>`.
fn beside(path: &Path, end: &str) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(end);
    PathBuf::from(s)
}

/// The email of an `oauthAccount` object.
pub fn email_of(account: &Value) -> Option<String> {
    account
        .get("emailAddress")
        .and_then(Value::as_str)
        .map(str::to_string)
}

// ---- a JSON file of Claude Code's ------------------------------------------------------------

/// A JSON object key by key, each value kept as its text: a change of one key leaves every other one
/// as Claude Code wrote it (order, numbers, escapes, half an emoji JavaScript cut a text in).
#[derive(Default)]
struct Doc(Vec<(String, Box<RawValue>)>);

impl<'de> Deserialize<'de> for Doc {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct Pairs;
        impl<'de> serde::de::Visitor<'de> for Pairs {
            type Value = Doc;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Doc, A::Error> {
                let mut out = vec![];
                while let Some(pair) = map.next_entry()? {
                    out.push(pair);
                }
                Ok(Doc(out))
            }
        }
        d.deserialize_map(Pairs)
    }
}

impl Doc {
    fn parse(text: &str) -> serde_json::Result<Doc> {
        serde_json::from_str(text)
    }

    /// The value of `key`, None when it is absent or null.
    fn get(&self, key: &str) -> Result<Option<Value>> {
        // Written twice: the last one counts, as in JavaScript.
        let Some((_, raw)) = self.0.iter().rev().find(|(k, _)| k == key) else {
            return Ok(None);
        };
        let v: Value = serde_json::from_str(raw.get())
            .or_else(|_| serde_json::from_str(&whole_escapes(raw.get())))
            .with_context(|| format!("read {key}"))?;
        Ok(Some(v).filter(|v| !v.is_null()))
    }

    fn set(&mut self, key: &str, value: Option<&Value>) -> Result<()> {
        let at = self.0.iter().rposition(|(k, _)| k == key);
        match (value, at) {
            (Some(v), at) => {
                let raw = serde_json::value::to_raw_value(v)?;
                match at {
                    Some(i) => self.0[i].1 = raw,
                    None => self.0.push((key.to_string(), raw)),
                }
            }
            (None, Some(_)) => self.0.retain(|(k, _)| k != key),
            (None, None) => {}
        }
        Ok(())
    }

    fn text(&self, lines: bool) -> String {
        let (open, between, close) = if lines {
            ("{\n  ", ",\n  ", "\n}\n")
        } else {
            ("{", ",", "}")
        };
        if self.0.is_empty() {
            return if lines { "{}\n".into() } else { "{}".into() };
        }
        let pairs: Vec<String> = self
            .0
            .iter()
            .map(|(k, v)| {
                let k = Value::from(k.as_str());
                format!("{k}:{}{}", if lines { " " } else { "" }, v.get())
            })
            .collect();
        format!("{open}{}{close}", pairs.join(between))
    }
}

/// JSON text with each half of an emoji (`\ud83d` alone: a text JavaScript cut in the middle)
/// replaced, for reading only: Rust's strings cannot hold one.
fn whole_escapes(text: &str) -> String {
    let unit = |s: &str| {
        s.strip_prefix("\\u")
            .and_then(|h| h.get(..4))
            .and_then(|h| u16::from_str_radix(h, 16).ok())
    };
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find('\\') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let len = match unit(rest) {
            Some(0xd800..=0xdbff)
                if unit(&rest[6..]).is_some_and(|u| (0xdc00..=0xdfff).contains(&u)) =>
            {
                12
            }
            Some(0xd800..=0xdfff) => {
                out.push_str("\\ufffd");
                rest = &rest[6..];
                continue;
            }
            Some(_) => 6,
            None => 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
        };
        out.push_str(&rest[..len]);
        rest = &rest[len..];
    }
    out + rest
}

/// JSON text on one line, with every character above `~` escaped, as Claude Code writes its keychain
/// item: `security` prints an item that holds any other character in hexadecimal, which neither
/// side reads back.
fn ascii(json: &str) -> String {
    let (mut out, mut inside, mut escaped) = (String::with_capacity(json.len()), false, false);
    for c in json.chars() {
        if inside {
            if c > '~' {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            } else {
                out.push(c);
            }
            inside = escaped || c != '"';
            escaped = !escaped && c == '\\';
        } else if !c.is_ascii_whitespace() {
            inside = c == '"';
            out.push(c);
        }
    }
    out
}

/// The file is there and holds no JSON object: it is empty, was cut short, or is not Claude Code's.
#[derive(Debug)]
struct Unreadable(String);

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unreadable {}

/// Whether an error says that a file holds no JSON object (not that it could not be read).
pub(crate) fn unreadable(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Unreadable>().is_some()
}

fn read_doc(path: &Path) -> Result<Option<Doc>> {
    match fs::read(path) {
        Ok(bytes) => {
            // As JavaScript reads a file: bytes that are no text are replaced, and the mark some
            // editors put first is skipped.
            let text = String::from_utf8_lossy(&bytes);
            let text = text.trim_start_matches('\u{feff}');
            let doc = if text.trim().is_empty() {
                Err(Unreadable("it is empty".into()))
            } else {
                Doc::parse(text).map_err(|e| Unreadable(e.to_string()))
            };
            doc.map(Some)
                .with_context(|| format!("parse {}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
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

/// Write JSON atomically with mode 0600; refuses a symlink target.
pub fn atomic_write(path: &Path, value: &Value) -> Result<()> {
    let mut text = serde_json::to_string_pretty(value)?;
    text.push('\n');
    atomic_write_text(path, &text, 0o600)
}

/// Write text atomically (temporary file, then rename) with the given Unix mode, never through a
/// symlink.
pub fn atomic_write_text(path: &Path, text: &str, mode: u32) -> Result<()> {
    Ready::file(path, text, mode)?.put()
}

/// A new version of a file, already on the disk next to it, that only remains to be put in its
/// place; or of a keychain item, written when it is put.
pub(crate) enum Ready {
    File {
        tmp: PathBuf,
        path: PathBuf,
    },
    Item {
        service: String,
        account: String,
        text: String,
    },
}

impl Ready {
    fn file(path: &Path, text: &str, mode: u32) -> Result<Ready> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        if fs::symlink_metadata(path)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
        {
            bail!("refusing to write through a symlink: {}", path.display());
        }
        let dir = path.parent().context("no parent directory")?;
        fs::create_dir_all(dir)?;
        let name = path.file_name().context("no file name")?.to_string_lossy();
        let ready = Ready::File {
            tmp: dir.join(format!(
                ".{name}.bascule.{}.{}.tmp",
                std::process::id(),
                COUNT.fetch_add(1, Ordering::Relaxed)
            )),
            path: path.to_path_buf(),
        };
        let Ready::File { tmp, .. } = &ready else {
            unreachable!("just made");
        };
        (|| -> std::io::Result<()> {
            step(Step::Write(path))?;
            let mut f = create(tmp, mode)?;
            f.write_all(text.as_bytes())?;
            sync(&f)
        })()
        .with_context(|| format!("write {}", path.display()))?;
        Ok(ready)
    }

    pub(crate) fn put(self) -> Result<()> {
        match &self {
            Ready::File { tmp, path } => (|| -> std::io::Result<()> {
                step(Step::Replace(path))?;
                replace(tmp, path)?;
                #[cfg(unix)]
                if let Some(dir) = path.parent() {
                    sync(&fs::File::open(dir)?)?;
                }
                Ok(())
            })()
            .with_context(|| format!("write {}", path.display())),
            Ready::Item {
                service,
                account,
                text,
            } => {
                step(Step::Replace(Path::new(service)))?;
                crate::platform::keychain_write(service, account, text)
            }
        }
    }
}

impl Drop for Ready {
    fn drop(&mut self) {
        // Gone already once it was put.
        if let (Ready::File { tmp, .. }, false) = (&self, stopped()) {
            let _ = fs::remove_file(tmp);
        }
    }
}

/// A new private file (never one that is there, which may be a link).
fn create(tmp: &Path, mode: u32) -> std::io::Result<fs::File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = mode;
    opts.open(tmp).or_else(|e| {
        // Left by a program that was killed and had the same number.
        if e.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(e);
        }
        fs::remove_file(tmp)?;
        opts.open(tmp)
    })
}

/// Put `tmp` in the place of `path`. On Windows another program that has the file open for an instant
/// (an antivirus, the search index, a backup) refuses it: tried again for two seconds, as Claude
/// Code does.
fn replace(tmp: &Path, path: &Path) -> std::io::Result<()> {
    let mut wait = Duration::from_millis(20);
    let mut waited = Duration::ZERO;
    loop {
        match fs::rename(tmp, path) {
            Err(e)
                if cfg!(windows)
                    && matches!(e.raw_os_error(), Some(5 | 32 | 33))
                    && waited < Duration::from_secs(2) =>
            {
                waited += pause(wait);
                wait = (wait * 2).min(Duration::from_millis(400));
            }
            r => return r,
        }
    }
}

/// On the disk for good, a power cut included. The unit tests write thousands of files.
fn sync(f: &fs::File) -> std::io::Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    f.sync_all()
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

// ---- what the tests of the vault see and decide (`vault::sim`) ----------------------------------

/// One thing done to a file. In the tests another program can take its turn before it, make it
/// fail, or stop this one there.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
pub(crate) enum Step<'a> {
    Read(&'a Path),
    Write(&'a Path),
    Replace(&'a Path),
    Lock(&'a Path),
    Unlock(&'a Path),
    Wait(Duration),
}

#[cfg(not(test))]
#[inline]
pub(crate) fn step(_: Step) -> std::io::Result<()> {
    Ok(())
}

/// Sleep; returns how long it took.
#[cfg(not(test))]
pub(crate) fn pause(d: Duration) -> Duration {
    let t = std::time::Instant::now();
    std::thread::sleep(d);
    t.elapsed()
}

/// The time. It does not pass in the model, however long the computer takes.
#[cfg(not(test))]
#[inline]
pub(crate) fn now() -> SystemTime {
    SystemTime::now()
}

/// Whether the simulated program was killed: it cleans nothing up.
#[cfg(not(test))]
#[inline]
pub(crate) fn stopped() -> bool {
    false
}

#[cfg(test)]
pub(crate) use sim::{now, pause, simulated, step, stopped};

#[cfg(test)]
pub(crate) mod sim {
    use super::Step;
    use std::cell::{Cell, RefCell};
    use std::io;
    use std::time::{Duration, SystemTime};

    type Hook = Box<dyn FnMut(Step) -> io::Result<()>>;

    thread_local! {
        static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
        static STOPPED: Cell<bool> = const { Cell::new(false) };
        static DEAD: RefCell<Vec<u32>> = const { RefCell::new(vec![]) };
        static CLOCK: Cell<Option<SystemTime>> = const { Cell::new(None) };
    }

    /// The model's time from now on, until the next world.
    pub fn stop_the_clock() {
        CLOCK.set(Some(SystemTime::now()));
    }

    /// Where the model's clock stopped: what is made since is new.
    pub fn clock() -> SystemTime {
        CLOCK.get().expect("no world yet")
    }

    pub fn now() -> SystemTime {
        match CLOCK.get().filter(|_| simulated()) {
            Some(t) => t,
            None => SystemTime::now(),
        }
    }

    /// The other programs that were killed, by number: one more, or none yet.
    pub fn died(pid: Option<u32>) {
        DEAD.with_borrow_mut(|d| match pid {
            Some(pid) => d.push(pid),
            None => d.clear(),
        });
    }

    pub fn has_died(pid: u32) -> bool {
        DEAD.with_borrow(|d| d.contains(&pid))
    }

    /// The program was killed at a step.
    pub struct Killed;

    /// Run `f` with `hook` called before each step. `Err(Killed)` when the hook called `kill`.
    pub fn run<T>(
        hook: impl FnMut(Step) -> io::Result<()> + 'static,
        f: impl FnOnce() -> T,
    ) -> Result<T, Killed> {
        HOOK.set(Some(Box::new(hook)));
        STOPPED.set(false);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        HOOK.set(None);
        STOPPED.set(false);
        r.map_err(|e| {
            if !e.is::<Killed>() {
                std::panic::resume_unwind(e);
            }
            Killed
        })
    }

    /// From a hook: the program stops here, and cleans nothing up.
    pub fn kill() -> ! {
        STOPPED.set(true);
        std::panic::resume_unwind(Box::new(Killed))
    }

    pub fn simulated() -> bool {
        STOPPED.get() || HOOK.with(|h| h.try_borrow().map_or(true, |h| h.is_some()))
    }

    pub fn stopped() -> bool {
        STOPPED.get()
    }

    pub fn step(s: Step) -> io::Result<()> {
        if stopped() {
            return Err(io::Error::other("killed"));
        }
        // The hook is out while it runs: what it does itself is no step.
        let Some(mut hook) = HOOK.take() else {
            return Ok(());
        };
        let r = hook(s);
        HOOK.set(Some(hook));
        r
    }

    pub fn pause(d: Duration) -> Duration {
        if !simulated() {
            std::thread::sleep(d);
        }
        let _ = step(Step::Wait(d));
        d
    }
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

    #[test]
    fn a_change_of_one_key_leaves_the_others_as_they_were_written() {
        let d = tmpdir("keys");
        let slot = Slot::config_dir(&d).files_only();
        // As JavaScript wrote it: the order, a number Rust would round, half an emoji.
        let text = r#"{"zebra": 1.0, "oauthAccount": {"emailAddress": "a@x.io"}, "big": 12345678901234567890123, "last": "cut \ud83d", "é": "\u00e9"}"#;
        fs::write(&slot.conf, text).unwrap();
        assert_eq!(slot.email().as_deref(), Some("a@x.io"));
        slot.set_account(Some(&json!({"emailAddress": "b@x.io"})))
            .unwrap();
        let after = fs::read_to_string(&slot.conf).unwrap();
        for kept in [
            r#""zebra": 1.0"#,
            r#""big": 12345678901234567890123"#,
            r#""last": "cut \ud83d""#,
            r#""é": "\u00e9""#,
        ] {
            assert!(after.contains(kept), "{kept} in {after}");
        }
        assert!(after.find("zebra") < after.find("oauthAccount"));
        assert_eq!(slot.email().as_deref(), Some("b@x.io"));
        // A byte order mark, as some editors on Windows put first; half an emoji in the account.
        fs::write(
            &slot.conf,
            "\u{feff}{\"oauthAccount\": {\"emailAddress\": \"c@x.io\", \"displayName\": \"x \\ud83d\"}}",
        )
        .unwrap();
        assert_eq!(slot.email().as_deref(), Some("c@x.io"));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn text_for_the_keychain_is_plain_and_on_one_line() {
        let v = json!({"mcpOAuth": {"Café \"x\"": "\u{1f600} \\"}, "n": 1});
        let text = ascii(&serde_json::to_string_pretty(&v).unwrap());
        assert!(text.bytes().all(|b| (0x20..0x7f).contains(&b)), "{text}");
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), v);
        assert!(text.starts_with(r#"{"mcpOAuth":{"Caf\u00e9 \"x\"":"\ud83d\ude00 \\"}"#));
    }

    #[test]
    fn a_leftover_of_a_killed_write_stops_none() {
        let d = tmpdir("leftover");
        let tmp = d.join("..credentials.json.bascule.4242.0.tmp");
        fs::write(&tmp, "a sign-in").unwrap();
        create(&tmp, 0o600).unwrap();
        assert_eq!(fs::read(&tmp).unwrap(), b"");
        fs::remove_dir_all(d).unwrap();
    }

    /// Another program reads the file for a moment without sharing its deletion (an antivirus, the
    /// search index, a backup): Windows refuses to replace it until then.
    #[cfg(windows)]
    #[test]
    fn a_file_held_for_an_instant_is_written_all_the_same() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = tmpdir("held");
        let path = d.join("x.json");
        atomic_write(&path, &json!({"a": 1})).unwrap();
        let hold = |ms: u64| {
            let f = OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open(&path)
                .unwrap();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(ms));
                drop(f);
            })
        };
        let other = hold(300);
        atomic_write(&path, &json!({"a": 2})).unwrap();
        other.join().unwrap();
        let other = hold(4000);
        assert!(atomic_write(&path, &json!({"a": 3})).is_err());
        assert_eq!(fs::read_dir(&d).unwrap().count(), 1, "nothing left behind");
        other.join().unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains('2'));
        fs::remove_dir_all(d).unwrap();
    }
}
