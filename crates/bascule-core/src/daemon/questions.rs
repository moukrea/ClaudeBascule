//! The questions on the screen (`question.rs`): one leaves it as soon as it no longer stands, or when a newer
//! one on the same subject takes its place. The desktop keeps them until somebody answers.

use super::Daemon;
use crate::paths::Paths;
use crate::question::{self, Asks, Open};
use crate::sync::Mutex;
use serde_json::json;
use std::time::{Duration, Instant};

/// How long a question must have stopped standing: an account can be unknown for a turn or two, in the
/// middle of a `/login` say, and it is not put twice.
pub(super) const SURE: Duration = Duration::from_secs(10);
/// Taken off once a second, this many times at most: a `notify-send` from before libnotify 0.8 cannot be.
const TRIES: u32 = 30;

/// One that was put, and what is known of it.
pub(super) struct Put {
    q: Open,
    /// Since when it no longer stands.
    pub since: Option<Instant>,
    /// It is to go, and how many times that was asked.
    over: bool,
    tries: u32,
}

impl From<Open> for Put {
    fn from(q: Open) -> Put {
        Put {
            q,
            since: None,
            over: false,
            tries: 0,
        }
    }
}

/// Those there are now that one was put, or at the start: an update restarts the service, not them.
pub(super) fn look(paths: &Paths, all: &Mutex<Vec<Put>>) {
    let there = question::open(paths);
    let mut all = all.lock().unwrap();
    for q in there {
        if !all.iter().any(|p| p.q.file == q.file) {
            all.push(q.into());
        }
    }
}

impl Daemon {
    /// A new one takes the place of those on the same subject.
    pub(super) fn replaces(&self, asks: &Asks) {
        let same = |q: &Asks| match (q, asks) {
            // Each account has its own.
            (Asks::OneSignIn { account: old }, Asks::OneSignIn { account: new }) => old == new,
            _ => std::mem::discriminant(q) == std::mem::discriminant(asks),
        };
        for p in self.questions.lock().unwrap().iter_mut() {
            p.over |= p.q.asks.as_ref().is_some_and(same);
        }
    }

    /// At each turn, while there is one.
    pub(super) fn questions_tick(&mut self) {
        let all = self.questions.clone();
        all.lock().unwrap().retain_mut(|p| {
            if !p.over {
                if self.stands(p.q.asks.as_ref()) {
                    p.since = None;
                    return true;
                }
                p.over = p.since.get_or_insert_with(Instant::now).elapsed() >= SURE;
                if !p.over {
                    return true;
                }
            }
            // Answered or closed by hand, it left nothing.
            let gone = question::close(&p.q);
            if p.tries == 0 && !gone {
                self.event("question.over", json!({"asks": p.q.asks}));
            }
            p.tries += 1;
            !gone && p.tries < TRIES
        });
    }

    fn stands(&self, asks: Option<&Asks>) -> bool {
        match asks {
            Some(Asks::SignIn) => self.sign_in_stands(),
            // What waits for it does until then, whatever is saved for that account (`cic_drive`).
            Some(Asks::OneSignIn { account }) => {
                self.list.by_name(account).is_some()
                    && self.web.lock().unwrap().cic.sign_in_told.contains(account)
            }
            Some(Asks::Check { account }) => {
                let hub = self.web.lock().unwrap();
                match hub.cic_flow.as_ref().filter(|f| crate::web::moving(f)) {
                    // Its page is open, and waits for them.
                    Some(f) => f.stage == "check" && f.to == *account,
                    // Forgotten once it is no longer wanted (`cic_drive`).
                    None => hub.cic.check.as_ref() == Some(account),
                }
            }
            Some(Asks::Reset { account, grant }) => self.reset_stands(Some((account, grant))),
            // That very run of the browser is there, and cannot be reached.
            Some(Asks::Restart { run }) => {
                crate::opener::still(run) && self.web.lock().unwrap().a11y_state != "ready"
            }
            // Nobody knows which: for as long as there is anything to ask.
            None => self.sign_in_stands() || self.reset_stands(None),
        }
    }

    /// One of the accounts last asked for has still to be signed in: its new sign-in is not there, or has
    /// yet to be tried.
    fn sign_in_stands(&self) -> bool {
        let asked = self.kept.asked.as_ref().map_or(&[][..], |a| &a.accounts);
        let waits = |n: &String| self.stood.get(n).is_some_and(|s| s.stage.is_some());
        // Not known yet at the start.
        self.stood.is_empty() || asked.iter().any(|n| waits(n) || self.on_its_way(n))
    }

    /// That offered reset can still be used, and would give the sessions somewhere to go: nobody has room, or
    /// the account in use nears its limit with nobody to go to.
    fn reset_stands(&self, which: Option<(&String, &String)>) -> bool {
        if self.rules.looked.is_none() {
            return true;
        }
        let stuck = |a: &String| self.rules.stuck.is_some() && !self.theirs_to_choose(a);
        let wanted = self.active().is_some_and(|a| self.rules.alone || stuck(&a));
        let its = |o: &super::resets::Offered| which.is_none_or(|w| w == (&o.account, &o.grant));
        wanted && self.offered().iter().any(|o| its(o) && !self.uses_alone(o))
    }
}
