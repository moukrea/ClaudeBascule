//! What Claude Code works with when it is not the sign-in Claude Bascule moves, and which accounts a
//! company lets it use on this computer (`crate::claude_auth`).

use super::Daemon;
use crate::claude_auth;
use crate::observe::now_ms;
use crate::paths::Paths;
use crate::sync::Mutex;
use serde_json::Value;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// Not with a token this close to its end (ms): Claude Code would renew it, and end before the
/// answer came.
const TOKEN_LEAST_MS: i64 = 15 * 60_000;
const COMPANY_EVERY: Duration = Duration::from_secs(600);

type Ask = dyn Fn(&Paths) -> Option<String> + Send + Sync;

pub(super) struct Auth {
    /// How Claude Code is asked; the tests put their own.
    pub ask: Arc<Ask>,
    /// The date of its settings when it was last asked.
    asked: Option<Option<SystemTime>>,
    /// What it uses in place of the sign-in.
    pub other: Arc<Mutex<Option<String>>>,
    /// The company's settings, when they were read, and the accounts they leave out.
    pub company: PathBuf,
    company_read: Option<Instant>,
    pub barred: HashSet<String>,
}

impl Default for Auth {
    fn default() -> Self {
        Auth {
            // Never the real Claude Code from a test of the whole service.
            ask: Arc::new(|paths| (!paths.files_only).then(|| claude_auth::ask(paths))?),
            asked: None,
            other: Default::default(),
            company: claude_auth::managed_settings(),
            company_read: None,
            barred: Default::default(),
        }
    }
}

impl Daemon {
    /// At the start, and when Claude Code's settings changed.
    pub(super) fn auth_tick(&mut self) {
        let read = self.auth.company_read;
        if read.is_none_or(|t| t.elapsed() >= COMPANY_EVERY) {
            self.auth.company_read = Some(Instant::now());
            self.auth.barred = self.barred_accounts();
        }
        let file = self.paths.main.dir.join("settings.json");
        let changed = std::fs::metadata(file).and_then(|m| m.modified()).ok();
        let token = (self.active())
            .and_then(|a| self.accounts.get(&a)?.state.token.as_ref()?.expires_at)
            .unwrap_or(0);
        let short = token - now_ms() < TOKEN_LEAST_MS;
        if self.observe_only || short || self.auth.asked == Some(changed) {
            return;
        }
        self.auth.asked = Some(changed);
        let (paths, ask) = (self.paths.clone(), self.auth.ask.clone());
        let other = self.auth.other.clone();
        let _ = crate::alive::spawn("auth", move || {
            let answer = ask(&paths);
            *other.lock().unwrap() = answer;
        });
    }

    /// The accounts of an organization this computer's company does not accept.
    fn barred_accounts(&self) -> HashSet<String> {
        let Some(allowed) = claude_auth::organizations(&self.auth.company) else {
            return HashSet::new();
        };
        let active = self.active();
        let org = |v: Option<Value>| {
            let id = v?.get("organizationUuid")?.as_str()?.to_lowercase();
            (!id.is_empty()).then_some(id)
        };
        self.list
            .accounts
            .iter()
            .filter(|a| {
                let slot = if active.as_ref() == Some(&a.name) {
                    self.paths.main.clone()
                } else {
                    self.paths.account_slot(&a.name)
                };
                let id =
                    org(slot.oauth().ok().flatten()).or_else(|| org(slot.account().ok().flatten()));
                id.is_some_and(|id| !allowed.contains(&id))
            })
            .map(|a| a.name.clone())
            .collect()
    }
}
