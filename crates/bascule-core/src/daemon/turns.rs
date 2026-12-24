//! The loop itself: one turn a second, made of steps. No step holds the others for long (what is
//! slow runs on threads of its own), a panic in one costs that step only, and a clock set back
//! changes nothing for them.

use super::strings::tr;
use super::{Cmd, Daemon};
use crate::alive;
use crate::config::AccountList;
use crate::observe::now_ms;
use crate::sync::Mutex;
use crate::vault;
use serde_json::json;
use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

/// The steps that panicked: how many times in a row, and when each is tried again.
pub(super) type Failing = BTreeMap<&'static str, (u32, Instant)>;

/// What is done once the service was asked to end: the state it leaves to the next one.
pub(super) const LAST: &str = "final state";

/// A clock set back by less changes nothing worth a word (a correction of the network's time).
const SET_BACK_MS: i64 = 5_000;

/// The computer's clock against the time that goes by.
pub(super) struct Clock {
    at_ms: i64,
    at: Instant,
}

impl Clock {
    pub(super) fn new(now_ms: i64) -> Self {
        Clock {
            at_ms: now_ms,
            at: Instant::now(),
        }
    }

    /// By how much the clock was set back since the last look, in ms. A computer that slept finds
    /// it ahead: that is no setting.
    fn set_back(&mut self, now_ms: i64, now: Instant) -> Option<i64> {
        let went = now.duration_since(self.at).as_millis() as i64;
        let back = went - (now_ms - self.at_ms);
        (self.at_ms, self.at) = (now_ms, now);
        (back > SET_BACK_MS).then_some(back)
    }
}

impl Daemon {
    /// One step of the loop, by its name. A panic in it is in the journal (`alive::journal_panics`),
    /// and the step is left out for a minute, then longer and longer while it goes on; the others
    /// do not notice. Once the service is asked to end, none begins but the last one.
    pub(super) fn step(&mut self, name: &'static str, run: impl FnOnce(&mut Daemon)) {
        if crate::stop::asked() && name != LAST {
            return;
        }
        alive::pulse().step(name);
        alive::feed_systemd(&mut self.fed);
        let failing = self.failing.get(name);
        if failing.is_some_and(|(_, again)| Instant::now() < *again) {
            return;
        }
        if catch_unwind(AssertUnwindSafe(|| run(self))).is_ok() {
            self.failing.remove(name);
            return;
        }
        let (times, again) = self.failing.entry(name).or_insert((0, Instant::now()));
        *times += 1;
        *again = Instant::now() + alive::again_after(*times);
        // Once: something of the service does not work here, and the person is not told by silence.
        if *times == 3 {
            self.event("step.failing", json!({"step": name}));
            let lang = self.lang();
            self.notify(
                &tr(&lang, "failing_title"),
                &tr(&lang, "failing_body"),
                true,
            );
        }
    }

    /// What was asked of the loop since the last turn.
    pub(super) fn commands(&mut self) {
        while let Ok(cmd) = self.rx.try_recv() {
            self.command(cmd);
        }
    }

    pub(super) fn command(&mut self, cmd: Cmd) {
        alive::pulse().step(cmd.what());
        // Who asked learns that it failed: its answer never comes, and its channel is closed. What
        // was asked for this switch only does not outlive it.
        if catch_unwind(AssertUnwindSafe(|| self.handle(cmd))).is_err() {
            self.follow_override = None;
        }
    }

    /// The rest of the turn: a second, or less when something is asked. An error when nobody can
    /// ask anything any more (the endpoint's threads are gone): the service then starts again.
    pub(super) fn wait(&mut self) -> anyhow::Result<()> {
        // What wakes it may have come before this turn's commands were taken.
        if crate::stop::asked() {
            return Ok(());
        }
        alive::pulse().step("rest");
        alive::feed_systemd(&mut self.fed);
        let rest = if self.asks_a_profile() || !self.steps.is_empty() {
            50
        } else {
            1_000
        };
        match self.rx.recv_timeout(Duration::from_millis(rest)) {
            Ok(cmd) => self.command(cmd),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                anyhow::bail!("the service's endpoint is gone")
            }
        }
        Ok(())
    }

    /// What an earlier run left, and what this one starts with. Each part on its own: what fails
    /// in one stops neither the others nor the service.
    pub(super) fn begin(&mut self) {
        // Before anything looks at the accounts: a switch that was cut short is finished or undone, and
        // what a killed write left is removed.
        self.step("sign-ins", |d| d.custody_tick());
        self.event("daemon.start", json!({"version": env!("CARGO_PKG_VERSION"), "observe_only": self.observe_only, "settings": self.settings}));
        self.step("last update", |d| {
            d.recall();
            d.update_start();
            if !d.observe_only {
                d.end_keeper();
            }
        });
        if let Some(why) = crate::proxy::current().unusable() {
            self.event("error", json!({"where": "proxy", "error": why}));
        }
        if !crate::platform::has_claude() {
            crate::observe::log(&self.paths, "claude.missing", json!({}));
        }
        // First run: the account Claude Code is signed in with becomes the first account. One of
        // Anthropic's console works with an API key: there is no sign-in to move.
        self.step("first account", |d| {
            let file = d.paths.accounts_file();
            // A list that is there and cannot be read (its rights, a disk's error) is not written over.
            if !d.list.accounts.is_empty() || AccountList::load(&file).is_err() {
                return;
            }
            if d.paths.main.oauth().ok().flatten().is_none() {
                return;
            }
            let _one = crate::config::editing();
            if let Some(email) = d.paths.main.email() {
                if d.list.add(&email).is_ok() && d.list.save(&file).is_ok() {
                    d.event("accounts.imported", json!({"email": email}));
                    d.custody_at = None;
                }
            }
        });
        self.step("last state", |d| {
            d.start_accounts();
            d.followed_so_far();
        });
        self.step("questions", |d| {
            super::questions::look(&d.paths, &d.questions)
        });
        self.step("last sessions", |d| {
            if !d.resume.is_empty() {
                let ids: Vec<String> = d.resume.keys().cloned().collect();
                d.event("resume.restored", json!({"sessions": ids}));
            }
            d.resume_by_default();
        });
        self.step("mod", |d| d.look_after_mod());
        // The app can show the accounts at once, before the first (possibly slow) quota reads.
        self.step("state", |d| d.publish());
    }

    /// macOS's keychain, where the sign-ins are, waits for its password: said once, since nothing can
    /// be read nor switched until somebody types it.
    pub(super) fn look_at_keychain(&mut self, locked: bool) {
        if locked == self.keychain_said {
            return;
        }
        self.keychain_said = locked;
        self.event("keychain", json!({"locked": locked}));
        if locked {
            let lang = self.lang();
            let body = tr(&lang, "keychain_locked");
            self.notify_you("Claude Bascule", &body, false);
        }
    }

    /// Before the service ends: a token being renewed is saved first (a minute at most), or the
    /// account would lose its sign-in.
    pub(super) fn finish_renewals(&mut self) {
        let until = Instant::now() + crate::stop::GRACE;
        while crate::stop::held() && Instant::now() < until {
            alive::pulse().step("last renewals");
            alive::feed_systemd(&mut self.fed);
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// A few seconds after a switch: a session may have written its older copy of the account over
    /// the new one.
    pub(super) fn recheck(&mut self) {
        let due: Vec<String> = self
            .rechecks
            .iter()
            .filter(|(t, _)| Instant::now() >= *t)
            .map(|(_, n)| n.clone())
            .collect();
        self.rechecks.retain(|(t, _)| Instant::now() < *t);
        for n in due {
            if let Ok(true) = vault::recheck_account(&self.paths, &self.list, &n) {
                self.event("switch.account_rewritten", json!({"to": n}));
            }
            // A session that rewrote `.claude.json` from an older copy may have dropped them.
            let _ = self.approve_moves(true);
        }
    }

    /// The computer's clock was set back (a clock kept in local time by another system, put right by
    /// the network some seconds after the start): the times noted before are ahead of now. One that
    /// would hold something for as long, « at least an hour since », is brought back by the same step.
    pub(super) fn look_at_clock(&mut self) {
        let now = now_ms();
        let Some(back) = self.clock.set_back(now, Instant::now()) else {
            return;
        };
        self.event("clock.set", json!({"back_s": back / 1000}));
        // A limit reached since would be taken for one of before the switch.
        let switch = self.last_switch.as_mut().map(|s| &mut s.at_ms);
        // And numbers read since for older than a limit's mark.
        let marks = self
            .exhausted
            .values_mut()
            .flat_map(|e| e.ends.values_mut());
        for t in switch
            .into_iter()
            .chain(marks.map(|m| &mut m.at_ms))
            .filter(|t| **t > now)
        {
            *t -= back;
        }
        self.plans_set_back(now, back);
        // What the browser owes is tried now rather than so much later.
        self.web.lock().unwrap().nudge(now);
    }
}

/// The window was started at this moment: not again for a few seconds, whoever asks.
pub(super) fn may_open_window() -> bool {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap();
    if last.is_some_and(|t| t.elapsed() < Duration::from_secs(5)) {
        return false;
    }
    *last = Some(Instant::now());
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_clock_set_back_is_one() {
        let start = Instant::now();
        let mut c = Clock {
            at_ms: 1_000_000,
            at: start,
        };
        let mut look = |ms: i64, s: u64| c.set_back(ms, start + Duration::from_secs(s));
        assert_eq!(look(1_001_000, 1), None);
        // A night asleep: the clock went on, the time that goes by did not.
        assert_eq!(look(30_001_000, 2), None);
        // The network puts it right by an hour, then by two seconds.
        assert_eq!(look(30_001_000 - 3_599_000, 3), Some(3_600_000));
        assert_eq!(look(26_403_000 - 1_000 - 2_000, 4), None);
        assert_eq!(look(26_401_000, 5), None);
    }
}
