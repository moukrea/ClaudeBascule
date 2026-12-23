//! What a restart must not forget (`state.json`): every update restarts the service, and what was
//! said once, or learned of an account, must not be said or found out again each time.

use super::Daemon;
use crate::credman::Credman;
use crate::engine::ExhaustedMap;
use crate::observe::now_ms;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Memory {
    /// The accounts at their limit, and until when.
    exhausted: ExhaustedMap,
    /// « No account left » was said: the first account to come back, and when.
    waiting_return: Option<(String, i64)>,
    /// The accounts the user was asked to sign in to claude.ai, once each.
    sign_in_asked: BTreeSet<String>,
    /// macOS: the version the Accessibility permission was asked for.
    permission_asked: Option<String>,
    /// Windows: Claude Code's sign-in is out of reach, and the user was told.
    credman: Option<Credman>,
}

impl Daemon {
    /// At start: what the last run knew and what still holds of it.
    pub(super) fn recall(&mut self) {
        if self.observe_only {
            return;
        }
        let file = self.paths.state_file();
        let Some(m) = std::fs::read(file)
            .ok()
            .and_then(|t| serde_json::from_slice::<Memory>(&t).ok())
        else {
            return;
        };
        let now = now_ms();
        let here = |n: &String| self.list.by_name(n).is_some();
        self.remembered = m.clone();
        self.exhausted = m.exhausted;
        self.exhausted.retain(|n, e| here(n) && e.until_ms > now);
        // One that came back while the service was down is switched to at the first turn.
        self.waiting_return = m.waiting_return.filter(|(n, _)| here(n));
        self.sign_in_asked = m.sign_in_asked.into_iter().filter(here).collect();
        self.permission_asked = m.permission_asked;
        self.credman = m.credman;
    }

    /// At each turn of the loop: written when it changed.
    pub(super) fn remember(&mut self) {
        let m = Memory {
            exhausted: self.exhausted.clone(),
            waiting_return: self.waiting_return.clone(),
            sign_in_asked: self.sign_in_asked.iter().cloned().collect(),
            permission_asked: self.permission_asked.clone(),
            credman: self.credman,
        };
        if !self.observe_only && m != self.remembered {
            let _ = crate::store::atomic_write(&self.paths.state_file(), &json!(m));
            self.remembered = m;
        }
    }
}
