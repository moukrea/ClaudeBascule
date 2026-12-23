//! What a restart must not forget (`state.json`): every update restarts the service, and what was
//! said once, or learned of an account, must not be said or found out again each time.

use super::notices::Said;
use super::Daemon;
use crate::credman::Credman;
use crate::engine::ExhaustedMap;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Memory {
    /// The windows a limit was met on, and until when.
    exhausted: ExhaustedMap,
    said: Said,
    /// The accounts 0.19.0 and 0.20.0 had asked the user to sign in to claude.ai: in `cic::Kept` since.
    #[serde(skip_serializing)]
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
        let here = |n: &String| self.list.by_name(n).is_some();
        self.remembered = Memory {
            sign_in_asked: BTreeSet::new(),
            ..m.clone()
        };
        self.exhausted = m.exhausted;
        self.exhausted.retain(|n, _| here(n));
        self.said = m.said;
        // An older version left one there after they had signed in: waited for, it would be for good.
        let waits = |n: &String| here(n) && !self.has_web_session(n, None);
        let asked: Vec<String> = m.sign_in_asked.into_iter().filter(waits).collect();
        self.web.lock().unwrap().keep_cic(&self.paths, |k| {
            k.sign_in_told.extend(asked);
        });
        self.permission_asked = m.permission_asked;
        self.credman = m.credman;
    }

    /// At each turn of the loop: written when it changed.
    pub(super) fn remember(&mut self) {
        let m = Memory {
            exhausted: self.exhausted.clone(),
            said: self.said.clone(),
            sign_in_asked: BTreeSet::new(),
            permission_asked: self.permission_asked.clone(),
            credman: self.credman,
        };
        if !self.observe_only && m != self.remembered {
            let _ = crate::store::atomic_write(&self.paths.state_file(), &json!(m));
            self.remembered = m;
        }
    }
}
