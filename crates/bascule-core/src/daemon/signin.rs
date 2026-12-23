//! A finished sign-in on its way to its account's place (`login.rs`): checked in the background, since
//! Anthropic may take its time to answer, then put there in the service's loop.

use super::{Cmd, Daemon, Reply};
use crate::login::{self, Proof, Settled};
use crate::observe::now_ms;
use crate::renew;
use crate::store::Slot;
use crate::sync::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a new sign-in is left alone by the service before it takes it from its folder on its own:
/// whoever made it (a renewal, the app, `bascule login`) asks for it right away.
const SETTLED_MS: i64 = 60_000;
/// How long the loop waits for Claude Code's locks at once; it comes back a moment later.
const PLACE_WAIT: Duration = Duration::from_millis(500);
/// A sign-in folder nobody wrote in for this long is no longer being signed in from.
const TERMINAL_MS: i64 = 15 * 60_000;
/// A proof is made again after this long.
const PROOF_LASTS: Duration = Duration::from_secs(300);

/// What goes on once a new sign-in took its place, or did not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Then {
    #[default]
    Nothing,
    /// It is a renewal's, made by itself.
    Renewal,
    /// It is the sitting's: the next account's turn.
    Sitting,
}

/// Who waits for it.
#[derive(Default)]
pub(super) struct Waiter {
    replies: Vec<Reply>,
    then: Then,
}

/// A new sign-in that was checked: which one, and what Anthropic said.
#[derive(Clone)]
pub(super) struct Proved {
    account: String,
    from: Slot,
    which: String,
    proof: Proof,
    at: Instant,
}

/// A check always answers: one stopped by a panic, or that no thread could be started for, says that
/// nobody knows, and is made again later.
struct Answer {
    proofs: Arc<Mutex<Vec<Proved>>>,
    proved: Option<Proved>,
}

impl Drop for Answer {
    fn drop(&mut self) {
        if let Some(p) = self.proved.take() {
            self.proofs.lock().unwrap().push(p);
        }
    }
}

/// One that could not take its place yet: how many tries it had, when the next one is, and its proof
/// when it is only a matter of a moment.
pub(super) struct Kept {
    tries: u32,
    pub(super) next_ms: i64,
    proved: Option<Proved>,
}

impl Daemon {
    /// Whether a new sign-in of `account` is on its way to its place: nothing else is made for it
    /// meanwhile, and nothing asked.
    pub(super) fn on_its_way(&self, account: &str) -> bool {
        self.signins.contains_key(account) || self.proving.contains_key(account)
    }

    /// Whether `bascule login` is signing `account` in from a terminal: its folder is there, and it is
    /// not the service's. A renewal would start by emptying it.
    pub(super) fn in_a_terminal(&self, account: &str) -> bool {
        let made = age_ms(&self.paths.signin_slot(account).dir);
        made.is_some_and(|t| t < TERMINAL_MS)
            && self.web.lock().unwrap().signing.busy().as_deref() != Some(account)
    }

    /// A sign-in of `account` finished in its sign-in folder (by hand, renewed, or with
    /// `bascule login`): it takes the account's place once it has worked. When nobody can say yet, it
    /// waits aside and is tried again (`adopt_tick`), the account going on with the one it has.
    pub(super) fn take_in(&mut self, account: &str, then: Then, reply: Option<Reply>) {
        let waiter = Waiter {
            replies: reply.into_iter().collect(),
            then,
        };
        if let Some(w) = self.proving.get_mut(account) {
            w.replies.extend(waiter.replies);
            if waiter.then != Then::Nothing {
                w.then = waiter.then;
            }
            return;
        }
        let found = match self.list.by_name(account) {
            Some(a) => login::found(&self.paths, &self.list, a),
            None => Err(anyhow::anyhow!("unknown account '{account}'")),
        };
        let from = match found {
            Ok(Some(from)) => from,
            Ok(None) => return self.taken(account, waiter, Ok(Settled::Nothing), false),
            Err(e) => return self.taken(account, waiter, Err(e), false),
        };
        self.proving.insert(account.to_string(), waiter);
        let (prove, resets) = (self.hands.prove.clone(), self.settings.read_resets);
        let (account, proofs) = (account.to_string(), self.proofs.clone());
        let mut answer = Answer {
            proofs,
            proved: Some(Proved {
                account,
                from,
                which: String::new(),
                proof: Proof::Unknown("an internal error".into()),
                at: Instant::now(),
            }),
        };
        (self.hands.run)(Box::new(move || {
            if let Some(p) = answer.proved.as_mut() {
                p.proof = prove(&p.from, resets);
                p.which = login::which(&p.from);
                p.at = Instant::now();
            }
        }));
        self.proofs_tick();
    }

    /// The sign-ins that were checked since: each goes where its account's tokens belong now.
    pub(super) fn proofs_tick(&mut self) {
        let all = std::mem::take(&mut *self.proofs.lock().unwrap());
        for p in all {
            let Some(waiter) = self.proving.remove(&p.account) else {
                continue;
            };
            self.put_in(p, waiter);
        }
    }

    fn put_in(&mut self, p: Proved, waiter: Waiter) {
        let r = match self.list.by_name(&p.account) {
            Some(a) => login::place(
                &self.paths,
                &self.list,
                a,
                &p.from,
                &p.which,
                p.proof.clone(),
                PLACE_WAIT,
            ),
            None => Err(anyhow::anyhow!("unknown account '{}'", p.account)),
        };
        let first = !self.signins.contains_key(&p.account);
        if matches!(r, Ok(Settled::Waits { soon: true, .. })) {
            // Claude Code holds the place for a moment: no need to ask Anthropic again.
            let kept = Kept {
                tries: self.signins.get(&p.account).map_or(0, |k| k.tries),
                next_ms: now_ms() + 2_000,
                proved: Some(p.clone()),
            };
            self.signins.insert(p.account.clone(), kept);
        }
        self.taken(&p.account, waiter, r, first);
    }

    /// It took its place, waits (for the first time: `first`), or was refused: the accounts are looked at
    /// again whatever happened, and those who wait hear it.
    fn taken(&mut self, account: &str, waiter: Waiter, r: anyhow::Result<Settled>, first: bool) {
        let now = now_ms();
        let answer: Result<Value, String> = match r {
            Ok(Settled::Nothing) => {
                self.signins.remove(account);
                Ok(json!({"adopted": false}))
            }
            Ok(Settled::Placed { active, usage }) => {
                self.signins.remove(account);
                self.refused.remove(account);
                self.event(
                    "login.adopted",
                    json!({"account": account, "ok": true, "active": active, "checked": usage.is_some()}),
                );
                // Where each account stands now: its card no longer asks to sign in, and what a read
                // that began before says of it is of the former one.
                self.switched_at = Some(Instant::now());
                self.handle(Cmd::Restate);
                let ends_ms = self.ends_ms(account);
                let done = renew::Done {
                    at_ms: now,
                    ends_ms,
                };
                self.kept.done.insert(account.to_string(), done);
                match (usage, self.accounts.get_mut(account)) {
                    // The check was a read of its quotas: it need not be read again.
                    (Some(u), Some(v)) => {
                        v.usage = Some(*u);
                        v.usage_error = None;
                        self.failures.remove(account);
                        self.retry_at.remove(account);
                        self.backoff.remove(account);
                        self.read_at.insert(account.to_string(), Instant::now());
                    }
                    _ => {
                        self.read_at.remove(account);
                    }
                }
                Ok(json!({"adopted": if active { json!(account) } else { json!(false) }}))
            }
            Ok(Settled::Waits { why, soon }) => {
                if first {
                    self.event("login.waits", json!({"account": account, "why": why}));
                }
                if !soon {
                    self.adopt_later(account, now);
                }
                Ok(json!({"adopted": false, "waits": why}))
            }
            Err(e) => {
                let e = format!("{e:#}");
                self.event(
                    "login.adopted",
                    json!({"account": account, "ok": false, "error": e}),
                );
                self.handle(Cmd::Restate);
                // Still in its folder (it could not be written): tried again.
                if self.paths.signin_slot(account).dir.exists() && self.in_list(account) {
                    self.adopt_later(account, now);
                } else {
                    self.signins.remove(account);
                }
                Err(e)
            }
        };
        if !waiter.replies.is_empty() {
            self.publish();
        }
        for reply in waiter.replies {
            let _ = reply.send(answer.clone());
        }
        match waiter.then {
            Then::Nothing => {}
            Then::Renewal => self.renewal_taken(account, answer, now),
            Then::Sitting => {
                // Kept aside, it comes by itself: nothing failed, and nobody signs in twice for it.
                let r = if self.on_its_way(account) {
                    Ok(())
                } else {
                    answer.map(|_| ())
                };
                self.sitting_turn(account, r, now);
            }
        }
    }

    pub(super) fn in_list(&self, account: &str) -> bool {
        self.list.by_name(account).is_some()
    }

    fn adopt_later(&mut self, account: &str, now: i64) {
        let tries = self.signins.get(account).map_or(0, |k| k.tries) + 1;
        // Like a failed renewal, an hour at most.
        let wait = crate::cic::retry_in(tries).min(3_600_000);
        let kept = Kept {
            tries,
            next_ms: now + wait,
            proved: None,
        };
        self.signins.insert(account.to_string(), kept);
    }

    /// New sign-ins still in their folders: those that wait, tried again; one a service that stopped or
    /// `bascule login` left, taken a minute after it was made. One at a time. An unfinished one is
    /// cleared after an hour, and that of an account no longer listed at once.
    pub(super) fn adopt_tick(&mut self, now: i64) {
        self.proofs_tick();
        let busy = self.web.lock().unwrap().signing.busy();
        // What others left is looked for once a minute: on a Mac each look at a sign-in runs a program.
        let look = now / 60_000 != self.look_minute;
        self.look_minute = now / 60_000;
        if look {
            self.clear_unlisted(busy.as_deref());
        }
        let accounts = self.list.accounts.clone();
        for a in &accounts {
            if busy.as_deref() == Some(a.name.as_str()) || self.proving.contains_key(&a.name) {
                continue;
            }
            if let Some(k) = self.signins.get_mut(&a.name) {
                if now < k.next_ms {
                    continue;
                }
                let proved = k.proved.take();
                k.tries += u32::from(proved.is_some());
                match proved.filter(|p| p.at.elapsed() < PROOF_LASTS) {
                    Some(p) => self.put_in(p, Waiter::default()),
                    None if self.proving.is_empty() => self.take_in(&a.name, Then::Nothing, None),
                    None => {}
                }
                continue;
            }
            if !look || !self.proving.is_empty() {
                continue;
            }
            let dir = self.paths.signin_slot(&a.name).dir;
            let Some(age) = age_ms(&dir).filter(|t| *t > SETTLED_MS) else {
                continue;
            };
            self.take_in(&a.name, Then::Nothing, None);
            if age > 3_600_000 && !self.on_its_way(&a.name) && dir.exists() {
                login::forget(&self.paths.signin_slot(&a.name));
            }
        }
        let listed = |n: &String| accounts.iter().any(|a| a.name == *n);
        self.signins.retain(|n, _| listed(n));
        self.kept.done.retain(|n, _| listed(n));
        self.kept.told.retain(|n, _| listed(n));
    }

    /// The sign-in folders of accounts no longer listed: their tokens go with them.
    fn clear_unlisted(&self, busy: Option<&str>) {
        let Ok(dirs) = std::fs::read_dir(&self.paths.vault) else {
            return;
        };
        for d in dirs.flatten() {
            let name = d.file_name();
            let Some(name) = name.to_str().and_then(|n| n.strip_prefix(".signin-")) else {
                continue;
            };
            // Not a lock next to one, nor a file.
            let folder = d.file_type().is_ok_and(|t| t.is_dir()) && !name.ends_with(".lock");
            if folder && !self.in_list(name) && busy != Some(name) {
                login::forget(&self.paths.signin_slot(name));
            }
        }
    }
}

fn age_ms(dir: &std::path::Path) -> Option<i64> {
    let made = std::fs::metadata(dir).and_then(|m| m.modified()).ok()?;
    Some(made.elapsed().ok()?.as_millis() as i64)
}
