//! What an import (`backup.rs`) leaves to the service: Claude Code put on an account when it has none,
//! and the sign-ins an import that did not end left aside.

use super::{Cmd, Daemon};
use crate::backup;
use crate::usage::Usage;
use serde_json::json;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// How often the sign-ins left aside are looked for, and how old they are then: an import settles
/// its own within a few minutes.
const LOOK: Duration = Duration::from_secs(60);
const LEFT: Duration = Duration::from_secs(600);

impl Daemon {
    /// An import put the sign-ins of these accounts in place. When nobody was signed in to Claude Code,
    /// it uses one of them (`first_sign_in`). Returns the account in use.
    pub(super) fn imported(
        &mut self,
        names: &[String],
        usages: BTreeMap<String, Usage>,
    ) -> Option<String> {
        self.handle(Cmd::Restate);
        for name in names {
            self.refused.remove(name);
        }
        for (name, usage) in usages {
            // Read a moment ago, to try the sign-in: it needs no other read now.
            if let Some(v) = self.accounts.get_mut(&name) {
                (v.usage, v.usage_error) = (Some(usage), None);
                self.failures.remove(&name);
                self.retry_at.remove(&name);
                self.backoff.remove(&name);
                self.read_at.insert(name, Instant::now());
            }
        }
        // At once rather than at the next turn: the import says which one it is.
        if backup::nobody_signed_in(&self.paths) && !self.observe_only {
            self.first_sign_in();
        }
        self.publish();
        self.active()
    }

    /// The sign-ins an import left aside (this service stopped in the middle, the account's place was
    /// held): tried and put in place, in the background.
    pub(super) fn imports_tick(&mut self) {
        if self.observe_only || self.imports_at.is_some_and(|t| t.elapsed() < LOOK) {
            return;
        }
        self.imports_at = Some(Instant::now());
        let mut report = backup::left_aside(&self.paths, &self.list, LEFT);
        if report.accounts.is_empty() {
            return;
        }
        let (paths, web) = (self.paths.clone(), self.web.clone());
        let work = move || {
            let _ = backup::settle(&paths, None, &mut report, &backup::check);
            let note = ("accounts.settled".to_string(), json!(report));
            web.lock().unwrap().notes.push_back(note);
        };
        let _ = std::thread::Builder::new()
            .name("imports".into())
            .spawn(work);
    }
}
