//! Claude Code sign-ins: what is renewed without the user, and when they are asked (`renew.rs`
//! decides). A finished one takes its place in `signin.rs`.

use super::signin::Then;
use super::strings::{day, tr};
use super::Daemon;
use crate::alive;
use crate::observe::now_ms;
use crate::question::{Asks, Question};
use crate::renew::{self, Decision, Means, Show, Situation, Stage, Standing, Stop, Try, Turn, Way};
use crate::sync::Raised;
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// How long the Connector may take to put claude.ai back, behind the command it runs.
const RESTORE_MS: i64 = 150_000;
/// How old a look at who is at the computer may be: to ask them something, and to start what must not
/// happen under their hands.
pub(super) const SEEN_MS: i64 = 180_000;
pub(super) const JUST_MS: i64 = 5_000;

/// Where an account's sign-in stands, worked out once a turn (`renew_drive_at`): how close its end is,
/// what can be tried without the user, and whether it is theirs to do.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Stood {
    pub stage: Option<Stage>,
    pub own: Option<Try>,
    pub asks: bool,
}

impl Daemon {
    // ---- a renewal ended --------------------------------------------------------------------

    /// A renewal's `claude auth login` finished with the right account (`renew.done`): its sign-in takes
    /// its place once it has worked. The journal says how old the claude.ai sign-in it took was.
    pub(super) fn renewal_done(&mut self, data: &Value) {
        let Some(account) = data["account"].as_str().map(str::to_string) else {
            return;
        };
        let now = now_ms();
        let age = self.web_age(&account, data);
        self.event("renew.done", with_age(data, age));
        // The sign-in it took is recent enough, whatever was noted before.
        self.learned(&account, age, true, own_try(data), now);
        let then = if data["sitting"] == true {
            Then::Sitting
        } else {
            Then::Renewal
        };
        self.take_in(&account, then, None);
    }

    /// The new sign-in of a renewal made by itself was checked: it is in its place, waits, or does not
    /// work.
    pub(super) fn renewal_taken(&mut self, account: &str, r: Result<Value, String>, now: i64) {
        match r {
            // They were asked for it: it needs nothing more.
            Ok(v) if v["waits"].is_null() => {
                if self.kept.told.contains_key(account) {
                    self.say_renewed(&[account.to_string()], now);
                }
            }
            Ok(_) => {}
            // Still in its folder (it could not be written): `adopt_tick` tries again.
            Err(_) if self.on_its_way(account) => {}
            // A failed renewal, tried again later and later. What the account had is untouched.
            Err(e) => {
                let failed = self.refused.entry(account.to_string()).or_insert(0);
                let mut hub = self.web.lock().unwrap();
                let p = hub
                    .renew_pending
                    .entry(account.to_string())
                    .or_insert_with(|| crate::cic::Pending::new(account, now));
                p.failures = p.failures.max(*failed);
                renew::fail(p, crate::cic::Cause::Other, &e, now);
                *failed = p.failures;
            }
        }
    }

    /// A renewal failed (what is tried again was updated by `renew::start`). Anthropic asked for a more
    /// recent sign-in to claude.ai: nothing is tried again before there is one, and the session stays,
    /// which works for claude.ai itself.
    pub(super) fn renewal_failed(&mut self, data: &Value) {
        let Some(account) = data["account"].as_str().map(str::to_string) else {
            return;
        };
        let now = now_ms();
        let error = data["error"].as_str().unwrap_or("").to_string();
        if error.contains(renew::OTHER_ORG) {
            self.name_org.insert(account.clone());
        }
        if let Ok(stop) = serde_json::from_value::<Stop>(data["stop"].clone()) {
            self.event("sitting.stop", json!({"account": account, "why": stop}));
            self.sitting_stopped(&account, stop, now);
            return;
        }
        if data["cause"] == "reauth" {
            let age = self.web_age(&account, data);
            self.event("renew.again", with_age(data, age));
            self.learned(&account, age, false, own_try(data), now);
        } else {
            self.event("renew.failed", data.clone());
            if own_try(data) == Some(Try::Quiet) && !error.contains(renew::OFFLINE) {
                // One try only: the user is asked at its end anyway.
                let at = self.web_sign_in(&account).and_then(|s| s.at_ms);
                crate::web::note(&self.paths, &account, at, |s| s.quiet_ms = Some(now));
            }
            // By itself, it would only bring that check back.
            if data["cause"] == "check" {
                let at = self.web_sign_in(&account).and_then(|s| s.at_ms);
                crate::web::note(&self.paths, &account, at, |s| s.check_ms = Some(now));
            }
        }
        if data["sitting"] == true {
            self.sitting_turn(&account, Err(error), now);
        }
    }

    fn web_sign_in(&self, account: &str) -> Option<crate::web::SignIn> {
        crate::web::saved(&self.paths, account).map(|s| s.sign_in)
    }

    /// How old the claude.ai sign-in a try relied on was when it started (0: made during it); None when
    /// nobody noted it.
    fn web_age(&self, account: &str, data: &Value) -> Option<i64> {
        let at = self.web_sign_in(account)?.at_ms?;
        Some((data["started_ms"].as_i64()? - at).max(0))
    }

    /// What a try taught about the claude.ai sign-in it relied on, and about how old one may be.
    fn learned(&mut self, account: &str, age: Option<i64>, ok: bool, own: Option<Try>, now: i64) {
        if let Some(a) = age.filter(|a| *a > 0) {
            self.kept.recent.learn(a, ok);
        }
        let at = self.web_sign_in(account).and_then(|s| s.at_ms);
        crate::web::note(&self.paths, account, at, |s| {
            s.old_ms = (!ok).then_some(now);
            s.check_ms = s.check_ms.filter(|_| !ok);
            if own == Some(Try::Quiet) {
                s.quiet_ms = Some(now);
            }
        });
    }

    // ---- where each account stands ----------------------------------------------------------

    /// When the account's sign-in ends (None once it ended, or without one).
    pub(super) fn ends_ms(&self, name: &str) -> Option<i64> {
        let st = &self.accounts.get(name)?.state;
        let over = st.ended.is_some() || self.is_refused(name);
        if st.place == crate::vault::Where::SignedOut || over {
            return None;
        }
        st.token.as_ref()?.refresh_expires_at
    }

    /// Why the account's sign-in ended: by what is left of it, or as it was seen.
    pub(super) fn ended(&self, name: &str) -> Option<&str> {
        let v = self.accounts.get(name)?;
        let replaced = || self.kept.replaced.contains(name).then_some(renew::REPLACED);
        v.state.ended.as_deref().or_else(replaced)
    }

    pub(super) fn standing(&self, name: &str, now: i64) -> Option<Standing<'_>> {
        self.accounts.get(name)?;
        let (placing, client) = {
            let hub = self.web.lock().unwrap();
            // Just renewed: its new sign-in is on its way to its place.
            let done = |f: &renew::Flow| f.account == name && f.stage == "done";
            (
                hub.renew_flow.as_ref().is_some_and(done),
                hub.client.clone(),
            )
        };
        Some(Standing {
            now_ms: now,
            auto: self.settings.auto_renew,
            days: self.settings.refresh_days_before,
            ends_ms: self.ends_ms(name),
            // One Anthropic refuses for good has ended, whatever its own date says.
            ended: self
                .ended(name)
                .or(self.is_refused(name).then_some("refused")),
            web: crate::web::has_for(&self.paths, name, client.as_deref())
                .then(|| self.web_sign_in(name))
                .flatten(),
            done: self.kept.done.get(name).copied(),
            checking: placing || self.on_its_way(name),
            recent: self.kept.recent,
        })
    }

    pub(super) fn stand(&self, now: i64) -> BTreeMap<String, Stood> {
        let failures = |n: &str| {
            let hub = self.web.lock().unwrap();
            hub.renew_pending.get(n).map_or(0, |p| p.failures)
        };
        let all = self.list.accounts.iter().filter_map(|a| {
            let s = self.standing(&a.name, now)?;
            // A plan that is over needs no sign-in: its card has the button all the same.
            if self.plan_is_over(&a.name) {
                return Some((a.name.clone(), Stood::default()));
            }
            let stage = renew::stage(&s);
            let own = renew::by_itself(&s).filter(|_| !self.in_a_terminal(&a.name));
            let ago = self.web_sign_in(&a.name).and_then(|w| w.at_ms);
            let ago = ago.map(|t| now - t);
            let asks = renew::asks(stage, own, failures(&a.name), ago);
            Some((a.name.clone(), Stood { stage, own, asks }))
        });
        all.collect()
    }

    /// Whether the user keeps the account out of the rotation: it is asked for on its own card only,
    /// unless Claude Code is on it.
    pub(super) fn aside(&self, name: &str) -> bool {
        let names: Vec<String> = self.list.accounts.iter().map(|a| a.name.clone()).collect();
        !crate::engine::rotation(&self.settings, &names)
            .iter()
            .any(|n| n == name)
    }

    /// Whether nothing may start in the browser now: something else drives it, or claude.ai is on its way
    /// to an account, or goes back first.
    pub(super) fn browser_busy(hub: &crate::web::WebHub) -> bool {
        Self::browser_driven(hub)
            || hub.web_goes
            || hub.restoring.is_some()
            || hub.restore_first
            || hub.restarting
    }

    /// Whether something drives the browser or signs in now.
    fn browser_driven(hub: &crate::web::WebHub) -> bool {
        hub.renew_flow.as_ref().is_some_and(renew::running)
            || hub.cic_flow.as_ref().is_some_and(crate::web::moving)
            || hub.signing.busy().is_some()
    }

    // ---- each turn ------------------------------------------------------------------------

    /// Claude Code sign-ins: what can be renewed without the user is (`renew::by_itself`), in an open
    /// browser, one at a time; the sitting goes on; and the user is asked for what is left when its end
    /// is close (`renew::asks`), once for each moment.
    pub(super) fn renew_drive(&mut self) {
        self.renew_drive_at(now_ms());
    }

    pub(super) fn renew_drive_at(&mut self, now: i64) {
        // An update installing stops the service soon: nothing starts that it would cut halfway. Nor does
        // a sign-in that could not be saved.
        if self.observe_only || self.updating() || self.obstacle.is_some() {
            return;
        }
        self.adopt_tick(now);
        self.renew_flow_tick(now);
        self.opening_tick(now);
        self.sitting_tick(now);
        self.stood = self.stand(now);
        let own: Vec<(String, Try)> = self
            .stood
            .iter()
            .filter_map(|(n, s)| Some((n.clone(), s.own?)))
            .collect();
        let started = self.start_by_itself(&own, now);
        self.batch_tick(now, started);
        self.ask_to_sign_in(now);
        self.keep();
    }

    /// Start one of the renewals `own` that need nobody. Whether one runs.
    fn start_by_itself(&mut self, own: &[(String, Try)], now: i64) -> bool {
        let folder = (!own.is_empty()).then(crate::web::folder_version).flatten();
        let here = if own.is_empty() {
            None
        } else {
            self.somebody(now, SEEN_MS)
        };
        let active = self.active();
        let mut said = vec![];
        let start = {
            let mut hub = self.web.lock().unwrap();
            hub.renew_pending
                .retain(|k, _| own.iter().any(|(n, _)| n == k));
            let settled = hub.settled(now, folder.as_deref());
            let connected = hub.connected(now);
            let means = Means {
                extension: settled,
                presses: hub.can(renew::SIGN_IN),
                // These bring the page in view: only when nobody is there.
                access: hub.a11y_state == "ready" && here == Some(false),
            };
            if connected && !self.renew_linked {
                // The browser is back: a chance for what waited.
                for p in hub.renew_pending.values_mut() {
                    p.nudge(now);
                }
            }
            self.renew_linked = connected;
            // A Connector that has just connected is waited for: its first report says where
            // claude.ai goes back afterwards.
            let busy =
                Self::browser_busy(&hub) || self.sitting.is_some() || (connected && !settled);
            // Where the user has claude.ai: a renewal may have put it elsewhere for a moment.
            let theirs = match &hub.renew_back {
                Some(b) => b.account.clone(),
                None => hub.account.clone(),
            };
            let decide = |n: &str, own: Try| {
                renew::decide(&Situation {
                    now_ms: now,
                    own: Some(own),
                    busy,
                    calm: here == Some(false) || theirs.as_deref() == Some(n),
                    means,
                    pending: hub.renew_pending.get(n),
                })
            };
            let turns: Vec<(Turn, Decision)> = own
                .iter()
                .map(|(n, own)| {
                    let d = decide(n, *own);
                    let t = Turn {
                        name: n,
                        active: active.as_deref() == Some(n.as_str()),
                        ends_ms: self.ends_ms(n),
                        ended: false,
                        aside: false,
                        ready: matches!(d, Decision::Start(_)),
                        failures: hub.renew_pending.get(n).map_or(0, |p| p.failures),
                    };
                    (t, d)
                })
                .collect();
            let all: Vec<Turn> = turns.iter().map(|(t, _)| t.clone()).collect();
            let first = renew::next(&all).map(|t| t.name.to_string());
            for ((n, own), (_, d)) in own.iter().zip(&turns) {
                if let Decision::Hold(why) = d {
                    said.push((n.clone(), *own, *why));
                }
            }
            turns.into_iter().find_map(|(t, d)| match d {
                Decision::Start(ways) if Some(t.name) == first.as_deref() => {
                    let alone = here == Some(false);
                    Some((t.name.to_string(), ways, alone))
                }
                _ => None,
            })
        };
        self.say_holds(own, &said);
        let Some((name, ways, alone)) = start else {
            return false;
        };
        // It takes claude.ai from its account, or shows a page: they may be back since the last look.
        if alone && self.somebody(now, JUST_MS) != Some(false) {
            return false;
        }
        if self.cannot_save() {
            return false;
        }
        let why = own.iter().find(|(n, _)| *n == name).map(|(_, t)| *t);
        self.start_renewal(&name, ways, why, None, now).is_ok()
    }

    /// Why what could be renewed by itself is not: the journal has each change.
    fn say_holds(&mut self, own: &[(String, Try)], holds: &[(String, Try, &'static str)]) {
        self.hold_said
            .retain(|n, _| own.iter().any(|(o, _)| o == n));
        for (n, own, why) in holds {
            let key = format!("{own:?} {why}");
            if self.hold_said.get(n) != Some(&key) {
                self.hold_said.insert(n.clone(), key);
                let p = self.web.lock().unwrap().renew_pending.get(n).cloned();
                let later = p.filter(|_| *why == "later");
                self.event(
                    "renew.hold",
                    json!({"account": n, "why": own, "hold": why,
                        "error": later.as_ref().and_then(|p| p.error.clone()),
                        "next_ms": later.and_then(|p| p.next_ms)}),
                );
            }
        }
    }

    /// A renewal ended a while ago is forgotten (its outcome was shown); one stuck past every deadline
    /// of its steps counts as failed.
    fn renew_flow_tick(&mut self, now: i64) {
        let mut hub = self.web.lock().unwrap();
        let Some(f) = hub.renew_flow.clone() else {
            return;
        };
        let limit = if f.sitting { 40 * 60_000 } else { 900_000 };
        if f.ended_ms.is_some_and(|t| (now - t).abs() > 30_000) {
            hub.renew_flow = None;
        } else if renew::running(&f) && (now - f.started_ms).abs() > limit {
            if let Some(rf) = hub.renew_flow.as_mut() {
                rf.stage = "failed".into();
                rf.ended_ms = Some(now);
            }
            hub.renew_pending
                .entry(f.account.clone())
                .or_insert_with(|| crate::cic::Pending::new(&f.account, now))
                .failed(crate::cic::Cause::Slow, "timeout", now);
            hub.notes.push_back((
                "renew.failed".into(),
                json!({"account": f.account, "error": "timeout", "cause": "slow", "sitting": f.sitting}),
            ));
        }
    }

    pub(super) fn start_renewal(
        &mut self,
        name: &str,
        ways: Vec<Way>,
        own: Option<Try>,
        show: Option<Show>,
        now: i64,
    ) -> anyhow::Result<()> {
        let account = self
            .list
            .by_name(name)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("unknown account '{name}'"))?;
        self.event(
            "renew.start",
            json!({"account": name, "ways": ways, "why": own, "sitting": show.is_some()}),
        );
        // The organization its sign-in is for: named in the address once a try ended in another one.
        let org = self.name_org.contains(name).then(|| {
            crate::vault::kept_account(&self.paths, &account)
                .or_else(|| self.paths.main.account().ok().flatten())
                .and_then(|a| renew::organization(&a))
        });
        let plan = renew::Plan {
            ways,
            own,
            show,
            org: org.flatten(),
            program: self.hands.program.clone(),
        };
        let r = renew::start(&self.web, &self.paths, &account, plan, now);
        match &r {
            // Written at once: a service that stops now puts claude.ai back at its next start.
            Ok(()) => self.keep(),
            Err(e) => {
                let e = format!("{e:#}");
                if own.is_some() {
                    let mut hub = self.web.lock().unwrap();
                    let p = hub
                        .renew_pending
                        .entry(name.to_string())
                        .or_insert_with(|| crate::cic::Pending::new(name, now));
                    renew::fail(p, crate::cic::Cause::Other, &e, now);
                }
                self.event(
                    "renew.failed",
                    json!({"account": name, "error": e, "why": own}),
                );
            }
        }
        r
    }

    /// Nothing runs and nothing starts: claude.ai goes back to what it was. Asked again when the
    /// Connector does not say it did, three times at most.
    fn batch_tick(&mut self, now: i64, started: bool) {
        let mut hub = self.web.lock().unwrap();
        if let Some(r) = hub.restoring.as_ref() {
            if (now - r.since_ms).abs() < RESTORE_MS {
                return;
            }
            hub.restoring = None;
        }
        if hub.restores >= 3 {
            hub.renew_back = None;
            hub.restores = 0;
        }
        // What was to begin did not: nothing was opened nor changed.
        if !started && !Self::browser_driven(&hub) {
            hub.renew_back.take_if(|b| b.untouched);
        }
        if hub.renew_back.is_none() {
            hub.restore_first = false;
            // The pages of a move are closed. Long after, they have gone on to something else.
            let over = !Self::browser_driven(&hub);
            let front = hub.front.take_if(|_| over);
            if let Some((was, _)) = front.filter(|(_, at)| (now - at).abs() < 300_000) {
                let _ = alive::spawn("the program in front", move || crate::a11y::back_to(was));
            }
            return;
        }
        // Without the Connector there is nobody to ask, nor with that of another browser: it is done
        // when it is back.
        let there = |b: &renew::Back| b.client.is_none() || b.client == hub.client;
        let theirs = hub.renew_back.as_ref().is_some_and(there);
        let sitting = self.sitting.is_some() && !hub.restore_first;
        if started || sitting || !theirs || Self::browser_driven(&hub) {
            return;
        }
        if hub.settled(now, crate::web::folder_version().as_deref()) {
            hub.restore_first = false;
            renew::finish_batch(&mut hub, &self.paths, None, now);
        }
    }

    // ---- what is said ---------------------------------------------------------------------

    /// Whether somebody is at the computer, looked at in the background, once a minute while it matters;
    /// None until a look less than `within` old.
    pub(super) fn somebody(&mut self, now: i64, within: i64) -> Option<bool> {
        let last = *self.here.lock().unwrap();
        let age = last.map_or(i64::MAX, |(at, _)| (now - at).abs());
        if age > within.min(60_000) {
            if let Some(busy) = Raised::take(&self.here_busy) {
                let (here, look) = (self.here.clone(), self.hands.here.clone());
                let _ = alive::spawn("who is there", move || {
                    let _busy = busy;
                    let seen = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| look()));
                    *here.lock().unwrap() = Some((now_ms(), seen.unwrap_or(true)));
                });
            }
        }
        last.filter(|_| age <= within).map(|(_, h)| h)
    }

    /// Ask the user to sign in, with one notification for all the accounts of the sitting it offers:
    /// once when the first of them ends within the days set, once on its last day, once when it ended.
    /// Only they can do it: it is asked with the notifications off too.
    fn ask_to_sign_in(&mut self, now: i64) {
        // Right after a start the browser may still be connecting: what it lets renew comes first.
        if self.sitting.is_some()
            || self.opening.is_some()
            || (now - self.started_ms).abs() < self.quiet_start_ms
        {
            return;
        }
        let due: Vec<(String, Stage, String)> = self
            .theirs()
            .into_iter()
            .map(|(n, st)| {
                let key = st.key(self.sign_in_end(&n));
                (n, st, key)
            })
            .collect();
        let new: Vec<&(String, Stage, String)> = due
            .iter()
            .filter(|(n, _, key)| !self.kept.was_told(n, key))
            .collect();
        let Some(worst) = new.iter().map(|(_, st, _)| *st).max() else {
            self.ask_since = None;
            return;
        };
        let names: Vec<String> = new.iter().map(|(n, _, _)| n.clone()).collect();
        // One question for all of them: it named them a moment ago.
        let said = self.kept.asked.as_ref();
        let said = said.is_some_and(|a| a.covers(&names, worst, now));
        if !said {
            let since = now - *self.ask_since.get_or_insert(now);
            let left = names.iter().filter_map(|n| self.ends_ms(n)).min();
            let Some(here) = self.somebody(now, SEEN_MS) else {
                return;
            };
            if !renew::may_ask(worst, here, left.map(|l| l - now), since) {
                return;
            }
        }
        self.ask_since = None;
        for (n, _, key) in &due {
            self.kept.tell(n, key);
        }
        if said {
            return;
        }
        let all = self.to_come(None, false, now);
        self.kept.asked = Some(renew::Asked {
            at_ms: now,
            stage: worst,
            accounts: all.clone(),
        });
        self.keep();
        self.event("renew.ask", json!({"accounts": all, "stage": worst}));
        let lang = self.lang();
        let labels: Vec<String> = all.iter().map(|n| self.label(n)).collect();
        let replaced = all.iter().all(|n| self.kept.replaced.contains(n));
        let key = if replaced { "ask_replaced" } else { "ask_body" };
        let body = tr(&lang, key).replace("{a}", &labels.join(", "));
        self.put_question(Question {
            title: self.ask_title(&all, now),
            // Only Linux's notifications take a click here.
            body: if cfg!(target_os = "linux") {
                body
            } else {
                format!("{body} {}", tr(&lang, "ask_where"))
            },
            button: tr(&lang, "ask_action"),
            asks: Asks::SignIn,
        });
    }

    /// The accounts whose next sign-in is the user's to make, and how close the end of each is. One they
    /// keep out of the rotation only says so on its own card.
    fn theirs(&self) -> Vec<(String, Stage)> {
        let active = self.active();
        self.stood
            .iter()
            .filter(|(_, s)| s.asks)
            .filter_map(|(n, s)| Some((n.clone(), s.stage?)))
            .filter(|(n, _)| active.as_deref() == Some(n) || !self.aside(n))
            .collect()
    }

    /// Whether the question about this account's sign-in was just put, or is about to be.
    pub(super) fn asks_about(&self, name: &str) -> bool {
        let told = |st: &Stage| self.kept.was_told(name, &st.key(self.sign_in_end(name)));
        let due = |(n, st): &(String, Stage)| n == name && !told(st);
        let just = |a: &renew::Asked| {
            (now_ms() - a.at_ms).abs() < 600_000 && a.accounts.iter().any(|n| n == name)
        };
        self.theirs().iter().any(due) || self.kept.asked.as_ref().is_some_and(just)
    }

    /// « 2 accounts to sign in again on this computer before 25/12: a minute each. »
    fn ask_title(&self, all: &[String], now: i64) -> String {
        let lang = self.lang();
        let (n, ended, before) = self.asked(all);
        let key = match (n, ended, before) {
            (1, _, None) => "ask_one",
            (_, _, None) => "ask_other",
            (1, _, Some(_)) => "ask_before_one",
            (_, 0, Some(_)) => "ask_before_other",
            (_, 1, Some(_)) => "ask_mixed_one",
            _ => "ask_mixed_other",
        };
        let t = before.map(|t| day(&lang, t, now)).unwrap_or_default();
        tr(&lang, key)
            .replace("{n}", &n.to_string())
            .replace("{e}", &ended.to_string())
            .replace("{t}", &t)
    }

    /// How many accounts, how many of them ended, and when the next one does.
    pub(super) fn asked(&self, all: &[String]) -> (usize, usize, Option<i64>) {
        let ends: Vec<i64> = all.iter().filter_map(|n| self.ends_ms(n)).collect();
        (all.len(), all.len() - ends.len(), ends.into_iter().min())
    }

    /// The end of the account's sign-in, passed or not: what makes it this one.
    pub(super) fn sign_in_end(&self, name: &str) -> Option<i64> {
        self.accounts
            .get(name)?
            .state
            .token
            .as_ref()?
            .refresh_expires_at
    }

    /// What is left for the user to do, for the window's and the popup's banner: the accounts of the
    /// sitting one click starts; None when nothing asks for it.
    pub(super) fn to_sign_in(&self, now: i64) -> Option<Vec<String>> {
        (!self.theirs().is_empty()).then(|| self.to_come(None, false, now))
    }

    /// The accounts signed in again, in one notice.
    pub(super) fn say_renewed(&mut self, names: &[String], now: i64) {
        for n in names {
            self.kept.told.remove(n);
        }
        if names.is_empty() {
            return;
        }
        // One that is still being checked ends when the former one does, for now.
        let placed = !names.iter().any(|n| self.on_its_way(n));
        let days = names
            .iter()
            .filter_map(|n| self.ends_ms(n))
            .min()
            .filter(|_| placed)
            .map(|e| ((e - now) as f64 / 86_400_000.0).round() as i64);
        let labels: Vec<String> = names.iter().map(|n| self.label(n)).collect();
        let lang = self.lang();
        let body = match days {
            Some(d) if d > 1 => tr(&lang, "renewed_body").replace("{d}", &d.to_string()),
            _ => tr(&lang, "renewed_body_plain"),
        };
        self.notify(
            &tr(&lang, "renewed_title"),
            &body.replace("{a}", &labels.join(", ")),
            false,
        );
    }

    /// Write what the renewals keep, when it changed.
    pub(super) fn keep(&mut self) {
        {
            let hub = self.web.lock().unwrap();
            (self.kept.back, self.kept.owed) = (hub.renew_back.clone(), hub.owed.clone());
        }
        if self.kept == self.kept_written {
            return;
        }
        match self.kept.save(&self.paths) {
            Ok(()) => self.kept_written = self.kept.clone(),
            Err(e) => {
                let e = format!("{e:#}");
                if self.keep_error.as_deref() != Some(e.as_str()) {
                    self.event("error", json!({"where": "renewals", "error": e}));
                    self.keep_error = Some(e);
                }
            }
        }
    }
}

/// What a note says of why the renewal was started: by itself, or not.
fn own_try(data: &Value) -> Option<Try> {
    serde_json::from_value(data["why"].clone()).ok()
}

/// A note with the age of the claude.ai sign-in, in hours: how old one may be is not known, the
/// journals tell.
fn with_age(data: &Value, age_ms: Option<i64>) -> Value {
    let mut v = data.clone();
    v["web_age_h"] = json!(age_ms.map(|a| (a as f64 / 360_000.0).round() / 10.0));
    if let Some(o) = v.as_object_mut() {
        o.remove("started_ms");
        o.remove("stop");
    }
    v
}
