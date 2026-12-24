//! A sitting: the user signs in to claude.ai for each account whose Claude Code sign-in ends, one
//! after the other in one window, and Claude Bascule does the rest (`renew.rs`). One click starts it,
//! from a notification, a card, the window's or the popup's banner, or `bascule renew`; closing the
//! window ends it, and nothing is said about that. It takes place in one browser, the one whose
//! Connector is in charge (`WebHub::heard`).

use super::strings::tr;
use super::{Daemon, Reply};
use crate::opener::Not;
use crate::renew::{self, Bar, Show, Stop, Turn, Way};
use serde_json::{json, Value};
use std::collections::HashSet;

/// The browser and its Connector are there within this time, or the user is told what to look at. The
/// sitting goes on if they come later, until the second one.
const SILENT_MS: i64 = 90_000;
const BROWSER_MS: i64 = 10 * 60_000;
/// Opening the browser takes no longer.
const OPENING_MS: i64 = 30_000;

pub(super) struct Sitting {
    /// The accounts still to do, in order, and how many there are in all.
    pub queue: Vec<String>,
    pub of: usize,
    /// The one whose turn it is.
    pub current: Option<String>,
    pub done: Vec<String>,
    /// Those the user went past, and those that could not be signed in, with why.
    pub skipped: Vec<String>,
    pub failed: Vec<(String, String)>,
    /// Given a second try.
    again: HashSet<String>,
    /// Its window was opened.
    shown: bool,
    /// Since when it waits for the browser, and whether the user was told what to look at.
    pub waits_ms: i64,
    silent: bool,
}

/// The browser is being opened for a sitting: how it was asked for, and who waits for the answer.
pub(super) struct Opening {
    first: Option<String>,
    only: bool,
    by: String,
    replies: Vec<Reply>,
    since_ms: i64,
}

impl Sitting {
    fn new(queue: Vec<String>, now: i64) -> Self {
        Sitting {
            of: queue.len(),
            queue,
            current: None,
            done: vec![],
            skipped: vec![],
            failed: vec![],
            again: HashSet::new(),
            shown: false,
            waits_ms: now,
            silent: false,
        }
    }

    /// `name` goes next, whether it was to come or not.
    fn next(&mut self, name: &str) {
        let n = self.queue.len();
        self.queue.retain(|q| q != name);
        if self.queue.len() == n {
            self.of += 1;
        }
        self.queue.insert(0, name.to_string());
    }

    /// The turn of `name` is over: signed in, or why not. It then has one more: a machine too slow, a
    /// page that did not load, another account signed in to.
    fn over(&mut self, name: &str, r: Result<(), String>, now: i64) {
        self.current = None;
        self.waits_ms = now;
        match r {
            Ok(()) => self.done.push(name.to_string()),
            Err(_) if self.again.insert(name.to_string()) => self.queue.insert(0, name.to_string()),
            Err(e) => self.failed.push((name.to_string(), e)),
        }
    }
}

impl Daemon {
    /// The accounts of a sitting started now (`renew::sitting`).
    pub(super) fn to_come(&self, first: Option<&str>, only: bool, now: i64) -> Vec<String> {
        let active = self.active();
        let asked = |a: &crate::config::Account| first == Some(a.name.as_str());
        let there = |a: &&crate::config::Account| {
            !self.on_its_way(&a.name) && (asked(a) || !self.plan_is_over(&a.name))
        };
        let all: Vec<Turn> = self
            .list
            .accounts
            .iter()
            .filter(there)
            .map(|a| Turn {
                name: &a.name,
                active: active.as_deref() == Some(a.name.as_str()),
                ends_ms: self.ends_ms(&a.name),
                ended: self.ended(&a.name).is_some() || self.is_refused(&a.name),
                aside: self.aside(&a.name),
                ready: false,
                failures: 0,
            })
            .collect();
        // Its new sign-in is on its way already: it needs nothing more.
        let first = first.filter(|n| !self.on_its_way(n));
        renew::sitting(&all, first, only, self.settings.refresh_days_before, now)
    }

    /// The user asks to sign in: `first` (the card they clicked), then the other accounts that end soon,
    /// unless `only`; `by`: where they asked, for the journal. The answer: {"mode": "auto"} when the
    /// window opens, `opens` with the browser; {"mode": "manual", "account", "why"} when this browser
    /// cannot do it: they sign that account in by hand; {"mode": "none"} when nothing ends soon. It
    /// comes once the browser was opened, which is not waited for here.
    pub(super) fn sit(
        &mut self,
        first: Option<&str>,
        only: bool,
        by: &str,
        reply: Option<Reply>,
        now: i64,
    ) {
        let asked = Opening {
            first: first.map(str::to_string),
            only,
            by: by.to_string(),
            replies: reply.into_iter().collect(),
            since_ms: now,
        };
        if let Some(n) = first.filter(|n| self.list.by_name(n).is_none()) {
            return asked.answer(Err(format!("unknown account '{n}'")));
        }
        // It restarts the service: the window would close under their hands.
        if self.updating() {
            let why = "an update is being installed: try again in a minute";
            return asked.answer(Err(why.into()));
        }
        if let Some(s) = self.sitting.as_mut() {
            // Asked again: the account joins, and the window comes to the front.
            if let Some(n) = first.filter(|n| {
                s.current.as_deref() != Some(*n) && !s.queue.iter().chain(&s.done).any(|q| q == n)
            }) {
                s.next(n);
            }
            let of = s.of;
            let there = {
                let mut hub = self.web.lock().unwrap();
                hub.queue.push_front(json!({"type": "renew_show"}));
                hub.connected(now)
            };
            // The browser never came: it is opened again.
            if !there && !s.shown && (now - s.waits_ms).abs() > OPENING_MS {
                (s.waits_ms, s.silent) = (now, false);
                self.open_browser();
            }
            return asked.answer(Ok(json!({"mode": "auto", "accounts": of})));
        }
        if let Some(o) = self.opening.as_mut() {
            o.first = o.first.take().or(asked.first);
            o.only &= asked.only;
            o.replies.extend(asked.replies);
            return;
        }
        let queue = self.to_come(first, only, now);
        let Some(head) = queue.first().cloned() else {
            return asked.answer(Ok(json!({"mode": "none"})));
        };
        if self.observe_only {
            return asked.answer(Ok(by_hand(&head, "observe")));
        }
        let (connected, old) = {
            let folder = crate::web::folder_version();
            let hub = self.web.lock().unwrap();
            let known = hub.settled(now, folder.as_deref());
            (hub.connected(now), known && !hub.can(renew::SIGN_IN))
        };
        if old {
            // A Connector from before this, in a folder no update reaches.
            return asked.answer(Ok(by_hand(&head, "connector")));
        }
        if connected {
            let r = self.begin_sitting(queue, by, false, now);
            // Who asked looks at the state as soon as it has the answer.
            self.publish();
            return asked.answer(Ok(r));
        }
        self.opening = Some(asked);
        // Said from now on: the window may be there before the program that opens it has ended.
        self.web.lock().unwrap().sitting = true;
        self.open_browser();
        self.opening_tick(now);
    }

    /// Open the browser beside the loop; how it went comes back in `opened`.
    fn open_browser(&self) {
        *self.opened.lock().unwrap() = None;
        let (open, paths, opened) = (
            self.hands.open.clone(),
            self.paths.clone(),
            self.opened.clone(),
        );
        (self.hands.run)(Box::new(move || {
            let r = open(&paths);
            *opened.lock().unwrap() = Some(r);
        }));
    }

    /// The browser was opened, or could not be: those who asked hear it.
    pub(super) fn opening_tick(&mut self, now: i64) {
        let Some(since) = self.opening.as_ref().map(|o| o.since_ms) else {
            return;
        };
        let r = match self.opened.lock().unwrap().take() {
            Some(r) => r,
            None if (now - since).abs() > OPENING_MS => Err(Not::Failed("no answer".into())),
            None => return,
        };
        let Some(o) = self.opening.take() else { return };
        let queue = self.to_come(o.first.as_deref(), o.only, now);
        let answer = match (r, queue.first().cloned()) {
            (_, None) => json!({"mode": "none"}),
            (Ok(()), Some(_)) => self.begin_sitting(queue, &o.by, true, now),
            (Err(e), Some(head)) => {
                self.event(
                    "sitting.refused",
                    json!({"account": head, "by": o.by, "why": e.word(), "error": format!("{e:?}")}),
                );
                by_hand(&head, e.word())
            }
        };
        self.web.lock().unwrap().sitting = self.sitting.is_some();
        self.publish();
        o.answer(Ok(answer));
    }

    fn begin_sitting(&mut self, queue: Vec<String>, by: &str, opens: bool, now: i64) -> Value {
        // A sign-in by hand nobody finished gives way: the user is here now.
        if let Some(l) = self.login.lock().unwrap().as_mut() {
            let _ = l.child.kill();
        }
        self.event(
            "sitting.start",
            json!({"accounts": queue, "by": by, "opens": opens}),
        );
        // They know: closing the window is not answered by the question.
        self.stood = self.stand(now);
        for name in &queue {
            if let Some(st) = self.stood.get(name).and_then(|s| s.stage) {
                self.kept.tell(name, &st.key(self.sign_in_end(name)));
            }
        }
        let n = queue.len();
        self.web.lock().unwrap().sitting = true;
        self.sitting = Some(Sitting::new(queue, now));
        self.sitting_tick(now);
        json!({"mode": "auto", "accounts": n, "opens": opens})
    }

    /// The next account's turn, once the browser is there and nothing else drives it.
    pub(super) fn sitting_tick(&mut self, now: i64) {
        let Some(s) = self.sitting.as_ref().filter(|s| s.current.is_none()) else {
            return;
        };
        let Some(name) = s.queue.first().cloned() else {
            self.sitting_over("done", now);
            return;
        };
        let n = s.of - s.queue.len() + 1;
        let (of, open, waits) = (s.of, !s.shown, s.waits_ms);
        let (ready, there, closed) = {
            let folder = crate::web::folder_version();
            let hub = self.web.lock().unwrap();
            let ready = hub.settled(now, folder.as_deref())
                && hub.can(renew::SIGN_IN)
                && !Self::browser_busy(&hub);
            (ready, hub.connected(now), hub.seen_ms == 0)
        };
        if !ready {
            let waited = (now - waits).abs();
            if closed && !open && waited > 5_000 {
                // Between two accounts: they closed it (a Connector that starts again takes a moment).
                self.sitting_over("closed", now);
            } else if waited > BROWSER_MS {
                self.sitting_over("no_answer", now);
            } else if waited > SILENT_MS && !there {
                self.say_silent();
            }
            return;
        }
        let show = Show {
            n,
            of,
            done: s.done.iter().map(|d| self.label(d)).collect(),
            open,
            bar: Some(self.bar(&name, n, of)),
            label: self.label(&name),
            lang: self.lang(),
        };
        if let Some(s) = self.sitting.as_mut() {
            s.queue.remove(0);
            s.current = Some(name.clone());
            s.shown = true;
        }
        if let Err(e) = self.start_renewal(&name, vec![Way::Connector], None, Some(show), now) {
            self.sitting_turn(&name, Err(format!("{e:#}")), now);
        }
    }

    /// What the bar on claude.ai's sign-in page says.
    fn bar(&self, name: &str, n: usize, of: usize) -> Bar {
        let lang = self.lang();
        let who = tr(&lang, if of > 1 { "bar_who_of" } else { "bar_who" });
        Bar {
            who: who
                .replace("{a}", &self.label(name))
                .replace("{n}", &n.to_string())
                .replace("{of}", &of.to_string()),
            wait: tr(&lang, "bar_wait"),
            skip: (of > 1).then(|| tr(&lang, "bar_skip")),
        }
    }

    /// The browser takes its time, or its Connector is off: what to look at, once.
    fn say_silent(&mut self) {
        let Some(s) = self.sitting.as_mut().filter(|s| !s.silent) else {
            return;
        };
        s.silent = true;
        let lang = self.lang();
        self.notify_you(
            &tr(&lang, "connector_silent_title"),
            &tr(&lang, "connector_silent"),
            true,
        );
    }

    /// The turn of `name` is over: signed in, or why not.
    pub(super) fn sitting_turn(&mut self, name: &str, r: Result<(), String>, now: i64) {
        if let Some(s) = self.sitting.as_mut() {
            s.over(name, r, now);
            self.sitting_tick(now);
        }
    }

    /// The turn of `name` ended with the user: nothing went wrong.
    pub(super) fn sitting_stopped(&mut self, name: &str, stop: Stop, now: i64) {
        match stop {
            Stop::Closed => self.sitting_over("closed", now),
            Stop::Late => self.sitting_over("late", now),
            Stop::Skipped => {
                if let Some(s) = self.sitting.as_mut() {
                    s.current = None;
                    s.waits_ms = now;
                    s.skipped.push(name.to_string());
                }
                self.sitting_tick(now);
            }
            Stop::Other => {
                // They signed in with another account of theirs: it goes next, which asks nothing
                // more of them, then this one again.
                let other = self.web.lock().unwrap().account.clone();
                let other = other.filter(|o| {
                    o != name
                        && self
                            .standing(o, now)
                            .is_some_and(|s| renew::by_itself(&s).is_some())
                });
                if let Some(s) = self.sitting.as_mut() {
                    s.over(name, Err(stop.to_string()), now);
                    if let Some(o) = other {
                        s.next(&o);
                    }
                }
                self.sitting_tick(now);
            }
        }
    }

    /// The sitting is over: claude.ai goes back to what it was, the window closes, and the user hears
    /// which accounts are signed in again. `why`: "done", "closed" (they closed the window), "late"
    /// (nobody went on), "no_answer" (the browser's Connector did not).
    pub(super) fn sitting_over(&mut self, why: &str, now: i64) {
        let Some(s) = self.sitting.take() else {
            return;
        };
        let left: Vec<&String> = s.current.iter().chain(&s.queue).collect();
        let failed = |(n, e): &(String, String)| json!({"account": n, "error": e});
        self.event(
            "sitting.end",
            json!({"why": why, "done": s.done, "left": left, "skipped": s.skipped,
                "failed": s.failed.iter().map(failed).collect::<Vec<_>>()}),
        );
        let labels: Vec<String> = s.done.iter().map(|d| self.label(d)).collect();
        {
            let mut hub = self.web.lock().unwrap();
            hub.sitting = false;
            // Without the browser, claude.ai goes back when it is there again (`batch_tick`).
            if hub.connected(now) {
                let done = Show {
                    of: s.of,
                    done: labels,
                    lang: self.lang(),
                    ..Show::default()
                };
                renew::finish_batch(&mut hub, &self.paths, Some(&done), now);
            }
        }
        self.say_renewed(&s.done, now);
        if !s.failed.is_empty() {
            let lang = self.lang();
            let names: Vec<String> = s.failed.iter().map(|(n, _)| self.label(n)).collect();
            self.notify_you(
                &tr(&lang, "sitting_failed_title"),
                &tr(&lang, "sitting_failed_body")
                    .replace("{a}", &names.join(", "))
                    .replace("{e}", &s.failed[0].1),
                true,
            );
        }
    }

    /// The sitting as the window, the popup and `bascule status` show it.
    pub(super) fn sitting_view(&self) -> Value {
        match &self.sitting {
            None => Value::Null,
            Some(s) => json!({"account": s.current, "of": s.of,
                "n": (s.of - s.queue.len()).max(1)}),
        }
    }
}

impl Opening {
    fn answer(self, r: Result<Value, String>) {
        for reply in self.replies {
            let _ = reply.send(r.clone());
        }
    }
}

fn by_hand(account: &str, why: &str) -> Value {
    json!({"mode": "manual", "account": account, "why": why})
}
