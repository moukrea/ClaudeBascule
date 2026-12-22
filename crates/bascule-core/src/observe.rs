//! Shared observation helpers: the event log and account quota reads. The observing loop itself
//! is the daemon (`daemon/`); `bascule observe` runs it without acting.

use crate::config::AccountList;
use crate::paths::Paths;
use crate::usage::{self, Usage};
use crate::vault::{self, AccountState, Where};
use anyhow::Result;
use serde::Serialize;
use serde_json::{json, Value};
use std::fs::OpenOptions;
use std::io::Write;

const LOG_MAX_BYTES: u64 = 10 * 1024 * 1024;

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Append one event to `events.jsonl` (0600, rotated at 10 MB). Never holds a token.
pub fn log(paths: &Paths, kind: &str, data: Value) {
    let file = paths.log_file();
    if std::fs::metadata(&file)
        .map(|m| m.len() > LOG_MAX_BYTES)
        .unwrap_or(false)
    {
        let _ = std::fs::rename(&file, file.with_extension("jsonl.1"));
    }
    // Written in one piece: several threads and programs append at the same moment.
    let line = format!(
        "{}\n",
        json!({"at": chrono::Local::now().to_rfc3339(), "kind": kind, "data": data})
    );
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    if let Ok(mut f) = opts.open(&file) {
        let _ = f.write_all(line.as_bytes());
    }
}

/// The journal's last event of one of these kinds (`{at, kind, data}`), from both its files.
pub fn last_event(paths: &Paths, kinds: &[&str]) -> Option<Value> {
    let file = paths.log_file();
    let marks: Vec<String> = kinds
        .iter()
        .map(|k| format!("\"kind\":{}", json!(k)))
        .collect();
    [file.clone(), file.with_extension("jsonl.1")]
        .iter()
        .filter_map(|f| std::fs::read(f).ok())
        .find_map(|bytes| {
            let text = String::from_utf8_lossy(&bytes);
            let found = text
                .lines()
                .rev()
                .filter(|l| marks.iter().any(|m| l.contains(m.as_str())))
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                .find(|v| v["kind"].as_str().is_some_and(|k| kinds.contains(&k)));
            found
        })
}

/// The last switch in the journal: to which account, and when (ms).
pub fn last_switch(paths: &Paths) -> Option<(String, i64)> {
    let file = paths.log_file();
    let of = |file: &std::path::Path| -> Option<(String, i64)> {
        let bytes = std::fs::read(file).ok()?;
        let text = String::from_utf8_lossy(&bytes);
        let mut lines = text.lines().rev();
        lines.find_map(|l| {
            let e: Value = l
                .contains("\"kind\":\"switch\"")
                .then(|| serde_json::from_str(l).ok())??;
            // The command line's own, without the service, has it in its report.
            let to = e["data"]["to"]
                .as_str()
                .or(e["data"]["report"]["to"].as_str())?;
            let at = chrono::DateTime::parse_from_rfc3339(e["at"].as_str()?).ok()?;
            (e["kind"] == "switch").then(|| (to.to_string(), at.timestamp_millis()))
        })
    };
    of(&file).or_else(|| of(&file.with_extension("jsonl.1")))
}

#[derive(Clone, Debug, Serialize)]
pub struct AccountView {
    #[serde(flatten)]
    pub state: AccountState,
    pub usage: Option<Usage>,
    pub usage_error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub at: i64,
    pub active: Option<String>,
    pub accounts: Vec<AccountView>,
    pub sessions: Vec<Value>,
}

/// Read every account's quotas: the active one with the main token, resting ones with their
/// vault token (refreshed by Claude Code first when it expires within 10 minutes).
pub fn read_accounts(
    paths: &Paths,
    list: &AccountList,
    with_resets: bool,
) -> Result<Vec<AccountView>> {
    let mut out = vec![];
    for st in vault::states(paths, list)? {
        let (usage, usage_error) = match st.place {
            Where::SignedOut => (None, Some("signed out".to_string())),
            ref place => {
                let (slot, is_main) = if *place == Where::Active {
                    (paths.main.clone(), true)
                } else {
                    (paths.account_slot(&st.name), false)
                };
                match vault::fresh_access(&slot, is_main, 10 * 60 * 1000).and_then(|t| match t {
                    Some(t) => usage::fetch(&t, with_resets),
                    None => anyhow::bail!("no token"),
                }) {
                    Ok(u) => (Some(u), None),
                    Err(e) => (None, Some(format!("{e:#}"))),
                }
            }
        };
        // Token info may have changed with a refresh: read it again.
        let state = vault::states(paths, list)?
            .into_iter()
            .find(|s| s.name == st.name)
            .unwrap_or(st);
        out.push(AccountView {
            state,
            usage,
            usage_error,
        });
    }
    Ok(out)
}
