//! Shared observation helpers: the event log and account quota reads. The observing loop itself
//! is the daemon (`daemon/`); `bascule observe` runs it without acting.

use crate::config::AccountList;
use crate::paths::Paths;
use crate::sync::Mutex;
use crate::usage::{self, Usage};
use crate::vault::{self, AccountState, Where};
use anyhow::Result;
use serde::Serialize;
use serde_json::{json, Value};
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{Duration, Instant};

const LOG_MAX_BYTES: u64 = 10 * 1024 * 1024;

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// One writer at a time among a program's threads: lines stay whole, and the journal is set aside
/// once when it is full.
static JOURNAL: Mutex<()> = Mutex::new(());

/// Append one event to `events.jsonl` (0600, rotated at 10 MB). Never holds a token.
pub fn log(paths: &Paths, kind: &str, data: Value) {
    let _one = JOURNAL.lock().unwrap();
    append(&paths.log_file(), kind, data);
}

/// `log`, waiting at most `wait` for its turn, then writing without it: for what must be said when
/// the thread that writes may be the one that is stuck.
pub fn log_within(paths: &Paths, kind: &str, data: Value, wait: Duration) {
    let until = Instant::now() + wait;
    let _one = loop {
        match JOURNAL.try_lock() {
            Ok(g) => break Some(g),
            Err(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => break None,
        }
    };
    append(&paths.log_file(), kind, data);
}

fn append(file: &Path, kind: &str, data: Value) {
    // Other programs append at the same moment (the command line): a line is one write.
    let mut line = format!(
        "{}\n",
        json!({"at": chrono::Local::now().to_rfc3339(), "kind": kind, "data": data})
    );
    let open = || {
        let mut opts = OpenOptions::new();
        opts.create(true).append(true).read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        opts.open(file)
    };
    let Ok(mut f) = open() else { return };
    if f.metadata().is_ok_and(|m| m.len() > LOG_MAX_BYTES) {
        drop(f);
        let _ = std::fs::rename(file, file.with_extension("jsonl.1"));
        let Ok(new) = open() else { return };
        f = new;
    }
    // A line cut short (a full disk, a kill) costs itself only: it is ended first.
    let mut last = *b"\n";
    if f.seek(SeekFrom::End(-1)).is_ok() {
        let _ = f.read_exact(&mut last);
    }
    if last != *b"\n" {
        line.insert(0, '\n');
    }
    let _ = f.write_all(line.as_bytes());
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

#[cfg(test)]
mod tests {
    use super::*;

    struct Tmp(Paths);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0.state);
        }
    }

    fn folder(tag: &str) -> Tmp {
        let mut p = Paths::from_env();
        p.state = std::env::temp_dir().join(format!("bascule-log-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p.state);
        std::fs::create_dir_all(&p.state).unwrap();
        Tmp(p)
    }

    /// The events that can be read, and how many lines cannot.
    fn read(file: &Path) -> (Vec<Value>, usize) {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let all: Vec<_> = text.lines().map(serde_json::from_str::<Value>).collect();
        let bad = all.iter().filter(|v| v.is_err()).count();
        (all.into_iter().filter_map(Result::ok).collect(), bad)
    }

    /// The service's threads write at the same moment: a line is whole or absent, never two mixed.
    #[test]
    fn events_written_at_the_same_moment_stay_whole() {
        let t = folder("threads");
        // Full: set aside once, whoever sees it first.
        let old = format!("{}\n", json!({"kind": "old", "data": "x".repeat(1000)}));
        std::fs::write(
            t.0.log_file(),
            old.repeat(LOG_MAX_BYTES as usize / old.len() + 1),
        )
        .unwrap();
        let writers: Vec<_> = (0..4)
            .map(|w| {
                let p = t.0.clone();
                std::thread::spawn(move || {
                    for i in 0..100 {
                        let data = json!({"writer": w, "i": i, "text": "x".repeat(300)});
                        if w == 0 {
                            log_within(&p, "test", data, Duration::from_secs(20));
                        } else {
                            log(&p, "test", data);
                        }
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        let (events, bad) = read(&t.0.log_file());
        assert_eq!((events.len(), bad), (400, 0));
        let aside = t.0.log_file().with_extension("jsonl.1");
        assert!(std::fs::metadata(aside).unwrap().len() > LOG_MAX_BYTES);
    }

    /// The disk was full, or the service was killed, in the middle of a line: the next event is on a
    /// line of its own.
    #[test]
    fn a_line_cut_short_costs_itself_only() {
        let t = folder("cut");
        std::fs::write(t.0.log_file(), "{\"at\":\"2026-12-01\",\"kind\":\"ses").unwrap();
        log(&t.0, "switch", json!({"from": "a", "to": "b"}));
        log(&t.0, "usage", json!({}));
        let (events, bad) = read(&t.0.log_file());
        let kinds: Vec<_> = events.iter().map(|e| e["kind"].as_str().unwrap()).collect();
        assert_eq!((kinds, bad), (vec!["switch", "usage"], 1));
        assert_eq!(crate::artifacts::timeline(&t.0).len(), 1);
    }
}
