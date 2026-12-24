//! What a restart must not forget (`state.json`): every update restarts the service, and what was
//! said once, or learned of an account, must not be said or found out again each time.

use super::notices::Said;
use super::plans::Plans;
use super::strings::tr;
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
    plans: Plans,
    said: Said,
    /// The accounts 0.19.0 and 0.20.0 had asked the user to sign in to claude.ai: in `cic::Kept` since.
    #[serde(skip_serializing)]
    sign_in_asked: BTreeSet<String>,
    /// macOS: the version the Accessibility permission was asked for.
    permission_asked: Option<String>,
    /// Windows: Claude Code's sign-in is out of reach, and the user was told.
    credman: Option<Credman>,
    /// The folder of the Claude Code that is switched, and the account in use there: another one may be
    /// signed in while no service runs.
    folder: Option<String>,
    in_use: Option<String>,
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
        self.plans = m.plans;
        self.plans.retain(|n, _| here(n));
        self.said = m.said;
        // An older version left one there after they had signed in: waited for, it would be for good.
        let waits = |n: &String| here(n) && !self.has_web_session(n, None);
        let asked: Vec<String> = m.sign_in_asked.into_iter().filter(waits).collect();
        self.web.lock().unwrap().keep_cic(&self.paths, |k| {
            k.sign_in_told.extend(asked);
        });
        self.permission_asked = m.permission_asked;
        self.credman = m.credman;
        // In another folder, it is where it was in the former one (`look_at_folder`).
        let here = self.paths.main.dir.display().to_string();
        if m.folder == Some(here) && m.in_use != self.active() {
            self.look_for(m.in_use);
        }
    }

    /// At the start, once each account's place is known: the folder of the Claude Code to switch was changed
    /// in the settings. The account that was in use stays signed in in the former one, the only place its
    /// sign-in is, and the person hears of it; the mod leaves that Claude Code, whose sessions are followed
    /// no more.
    pub(super) fn look_at_folder(&mut self) {
        let here = self.paths.main.dir.display().to_string();
        let former = self.remembered.folder.clone().filter(|f| *f != here);
        let Some(former) = former else { return };
        let default = std::path::Path::new(&former) == self.paths.home.join(".claude");
        let set = if default { "" } else { &former[..] };
        let there = std::path::Path::new(&former).is_dir();
        self.former = there.then(|| self.paths.clone().with_claude_in(set));
        let left = |n: &String| {
            let v = self.accounts.get(n);
            v.is_some_and(|v| v.state.place == crate::vault::Where::SignedOut)
        };
        let stays = self.remembered.in_use.clone().filter(left);
        self.event(
            "claude.folder",
            json!({"folder": here, "former": former, "account": stays}),
        );
        if let Some(name) = stays {
            let lang = self.lang();
            let body = tr(&lang, "folder_body")
                .replace("{a}", &self.label(&name))
                .replace("{f}", &former);
            self.notify_you(&tr(&lang, "folder_title"), &body, true);
        }
    }

    /// At each turn of the loop: written when it changed.
    pub(super) fn remember(&mut self) {
        let m = Memory {
            exhausted: self.exhausted.clone(),
            plans: self.plans.clone(),
            said: self.said.clone(),
            sign_in_asked: BTreeSet::new(),
            permission_asked: self.permission_asked.clone(),
            credman: self.credman,
            folder: Some(self.paths.main.dir.display().to_string()),
            in_use: self.rules.seen.clone(),
        };
        if !self.observe_only && m != self.remembered {
            let _ = crate::store::atomic_write(&self.paths.state_file(), &json!(m));
            self.remembered = m;
        }
    }
}
