//! Claude Code at work here without Claude Bascule seeing it: sessions with no mod (never installed,
//! turned off, opened before it, or with another configuration). A limit stops them and nobody
//! resumes them; their transcripts tell that they are there, and the model they use.

use super::accounts::model_in;
use super::strings::tr;
use super::Daemon;
use crate::observe::now_ms;
use crate::transcript::written_here;
use serde_json::json;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

/// How often the transcripts are looked at (their dates; the end of the ones that count).
const EVERY: Duration = Duration::from_secs(300);
/// A conversation written to this lately is at work.
const AT_WORK: Duration = Duration::from_secs(600);
/// Told once they have been there for this long, and again a week later at most.
const TOLD_AFTER_MS: i64 = 3_600_000;
const TOLD_AGAIN_MS: i64 = 7 * 24 * 3_600_000;

#[derive(Default)]
pub(super) struct Unseen {
    /// The conversations connected sessions showed, and when last: one just closed, or left with
    /// `/clear`, was written to lately too.
    shown: HashMap<String, Instant>,
    looked: Option<Instant>,
    /// How many conversations at work no connected session shows.
    pub count: usize,
    /// The models they use.
    pub models: Vec<String>,
    since_ms: Option<i64>,
    logged: bool,
}

/// The conversations written to here since `since`, with their transcripts.
fn at_work(claude: &std::path::Path, since: SystemTime) -> Vec<(String, PathBuf)> {
    let Ok(projects) = std::fs::read_dir(claude.join("projects")) else {
        return vec![];
    };
    projects
        .flatten()
        .filter_map(|d| std::fs::read_dir(d.path()).ok())
        .flat_map(|files| files.flatten())
        .filter_map(|f| {
            let path = f.path();
            let id = path.file_stem()?.to_str()?.to_string();
            // A subagent's transcript is named otherwise.
            if !id.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
                return None;
            }
            let transcript = path.extension().is_some_and(|e| e == "jsonl");
            let file = f.metadata().ok()?;
            let lately = file.modified().ok()? >= since && written_here(&file);
            (transcript && lately).then_some((id, path))
        })
        .collect()
}

impl Daemon {
    pub(super) fn look_for_unseen(&mut self) {
        let now = Instant::now();
        let shown = self.sessions.values().map(|s| s.conversation().to_string());
        self.unseen.shown.extend(shown.map(|c| (c, now)));
        self.unseen
            .shown
            .retain(|_, t| t.elapsed() < AT_WORK + EVERY);
        if self.unseen.looked.is_some_and(|t| t.elapsed() < EVERY) {
            return;
        }
        self.unseen.looked = Some(Instant::now());
        self.count_unseen();
    }

    pub(super) fn count_unseen(&mut self) {
        let now = now_ms();
        let mut models = vec![];
        let mut count = 0;
        for (id, file) in at_work(&self.paths.main.dir, SystemTime::now() - AT_WORK) {
            if self.unseen.shown.contains_key(&id) {
                continue;
            }
            // A file that holds no answer of Claude is no conversation at work.
            if let Some(m) = model_in(&file) {
                count += 1;
                models.push(m);
            }
        }
        let u = &mut self.unseen;
        u.models = models;
        u.count = count;
        if count == 0 {
            u.since_ms = None;
            u.logged = false;
            return;
        }
        let since = *u.since_ms.get_or_insert(now);
        if now - since < TOLD_AFTER_MS || u.logged {
            return;
        }
        u.logged = true;
        let status = self.mods.lock().unwrap().status.clone();
        self.event("sessions.unseen", json!({"count": count, "mod": status}));
        if self.said.again_after("unseen", "", 0, TOLD_AGAIN_MS) {
            let lang = self.lang();
            let body = tr(&lang, "unseen_body").replace("{n}", &count.to_string());
            self.notify(&tr(&lang, "unseen_title"), &body, true);
        }
    }
}

#[cfg(test)]
impl Unseen {
    pub fn first_seen(&mut self, at: i64) {
        self.since_ms = Some(at);
    }
}
