//! The accounts: their quota reads, the choice of the next one, the switch.

use super::strings::{hhmm, tr};
use super::{Daemon, EntryState, SwitchInfo};
use crate::claude_locks::{Busy, Guards};
use crate::claude_mod::Session;
use crate::credman::Credman;
use crate::engine::{self, Candidate, Exhausted};
use crate::observe::{now_ms, AccountView};
use crate::usage::{self, Usage};
use crate::vault::{self, Where};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// A token that ends within this is renewed before the account's quotas are read.
const REFRESH_MARGIN_MS: i64 = 10 * 60 * 1000;

impl Daemon {
    // ---- accounts -------------------------------------------------------------------------

    pub(super) fn read_account(&mut self, name: &str) {
        let Ok(Some(st)) = vault::state_of(&self.paths, &self.list, name) else {
            return;
        };
        if let Some(e) = &st.error {
            // A locked keychain, a disk error: what was known of it holds, until the next read; but
            // nothing goes to it meanwhile.
            self.event(
                "error",
                json!({"where": "states", "account": name, "error": e}),
            );
            if let Some(v) = self.accounts.get_mut(name) {
                v.state.error = Some(e.clone());
            }
            self.read_at.insert(name.to_string(), Instant::now());
            return;
        }
        let mut renewed = false;
        let (usage, usage_error) = match st.place {
            Where::SignedOut => (None, Some("signed out".to_string())),
            // Out of reach: its numbers cannot be read, which is no failure to try again.
            _ if st.credential_manager.is_some() => (None, None),
            ref place => {
                let is_main = *place == Where::Active;
                let slot = if is_main {
                    self.paths.main.clone()
                } else {
                    self.paths.account_slot(name)
                };
                // A token to renew first: Claude Code sends the refresh token, which serves no more
                // from then on. Never where the answer may not come back.
                let due = vault::due(&slot, REFRESH_MARGIN_MS);
                renewed = due.as_ref().is_ok_and(|d| *d);
                let token = match due {
                    Ok(true) if !crate::net::answers() => {
                        Err(anyhow::anyhow!("network: Anthropic does not answer"))
                    }
                    _ => vault::fresh_access(&slot, is_main, REFRESH_MARGIN_MS),
                };
                match token.and_then(|tok| match tok {
                    Some(tok) => usage::fetch(&tok, self.settings.read_resets),
                    None => anyhow::bail!("no token"),
                }) {
                    Ok(u) => (Some(u), None),
                    Err(e) => (None, Some(format!("{e:#}"))),
                }
            }
        };
        // A network failure (no connection yet, a proxy, a certificate) is retried soon, with a
        // growing delay, rather than at the next regular read.
        match usage_error.as_deref() {
            // Claude Code did not refresh the token: try again at the next regular read (each try
            // runs Claude Code), never with the expired token, which Anthropic answers with 429s.
            Some(e) if e.starts_with("refresh:") => {
                self.failures.remove(name);
                self.retry_at.remove(name);
            }
            Some(e) if usage::retry_after(e).is_none() && e != "signed out" => {
                let n = self.failures.entry(name.to_string()).or_insert(0);
                *n += 1;
                let delay = (30u64 << (*n - 1).min(4)).min(300);
                self.retry_at.insert(
                    name.to_string(),
                    Instant::now() + Duration::from_secs(delay),
                );
            }
            _ => {
                self.failures.remove(name);
                self.retry_at.remove(name);
            }
        }
        if let Some(wait) = usage_error.as_deref().and_then(usage::retry_after) {
            let wait = wait.max(self.settings.rate_limit_backoff_minutes.max(1) * 60);
            self.backoff
                .insert(name.to_string(), Instant::now() + Duration::from_secs(wait));
            self.event(
                "usage.rate_limited",
                json!({"account": name, "retry_after_s": wait}),
            );
        }
        // Its token is another one only if it was renewed.
        let again = renewed.then(|| vault::state_of(&self.paths, &self.list, name));
        let state = again.and_then(Result::ok).flatten().unwrap_or(st);
        if let Some(t) = state.token.as_ref().and_then(|t| t.tier.clone()) {
            self.tiers.insert(name.to_string(), t);
        }
        // Keep the last good numbers when a read fails, unless the account has no usable sign-in here
        // (none, one that ended, one out of reach): its numbers will not move.
        let usage = match state.place {
            Where::SignedOut => None,
            _ if state.credential_manager.is_some() => None,
            _ => usage.or_else(|| self.accounts.get(name).and_then(|v| v.usage.clone())),
        };
        self.accounts.insert(
            name.to_string(),
            AccountView {
                state,
                usage,
                usage_error,
            },
        );
        self.read_at.insert(name.to_string(), Instant::now());
    }

    pub(super) fn read_due(&mut self, force_all: bool) {
        let active = self.active();
        let names: Vec<String> = self.list.accounts.iter().map(|a| a.name.clone()).collect();
        // A sign-in runs in a resting account's vault entry: a read could refresh its tokens
        // there meanwhile; it is read once the sign-in ends.
        let signing = crate::login::busy().filter(|n| Some(n) != active.as_ref());
        for name in names {
            if signing.as_ref() == Some(&name) {
                continue;
            }
            let period = if Some(&name) == active.as_ref() {
                Duration::from_secs(self.settings.active_poll_seconds.max(15))
            } else {
                Duration::from_secs(self.settings.reread_resting_minutes.max(1) * 60)
            };
            let held = self
                .backoff
                .get(&name)
                .map(|t| Instant::now() < *t)
                .unwrap_or(false);
            let retry = self
                .retry_at
                .get(&name)
                .map(|t| Instant::now() >= *t)
                .unwrap_or(false);
            let due = !held
                && (force_all
                    || retry
                    || self
                        .read_at
                        .get(&name)
                        .map(|t| t.elapsed() >= period)
                        .unwrap_or(true));
            if due {
                self.read_account(&name);
                if Some(&name) == active.as_ref() {
                    self.after_active_read(&name);
                }
            }
        }
    }

    pub(super) fn candidates(&mut self, fresh_within: Duration) -> Vec<Candidate> {
        let all: Vec<String> = self.list.accounts.iter().map(|a| a.name.clone()).collect();
        let rot = engine::rotation(&self.settings, &all);
        for n in &rot {
            let held = self
                .backoff
                .get(n)
                .map(|t| Instant::now() < *t)
                .unwrap_or(false);
            if !held
                && self
                    .read_at
                    .get(n)
                    .map(|t| t.elapsed() > fresh_within)
                    .unwrap_or(true)
            {
                self.read_account(n);
            }
        }
        rot.iter()
            .map(|n| {
                let v = self.accounts.get(n);
                Candidate {
                    name: n.clone(),
                    available: v.is_some_and(|v| {
                        v.state.place == Where::Resting && v.state.error.is_none()
                    }),
                    usage: v.and_then(|v| v.usage.clone()).map(|mut u| {
                        u.expire_resets(now_ms());
                        u
                    }),
                }
            })
            .collect()
    }

    pub(super) fn mark_exhausted(&mut self, name: &str, windows: Vec<String>, until_ms: i64) {
        let e = self.exhausted.entry(name.to_string()).or_insert(Exhausted {
            windows: vec![],
            until_ms,
        });
        for w in windows {
            if !e.windows.contains(&w) {
                e.windows.push(w);
            }
        }
        e.until_ms = e.until_ms.max(until_ms);
    }

    pub(super) fn usage_of(&self, name: &str) -> Option<&Usage> {
        self.accounts.get(name).and_then(|v| v.usage.as_ref())
    }

    /// The model a conversation last answered with, read from the end of its transcript
    /// (`<claude dir>/projects/*/<conversation>.jsonl`, assistant entries carry `message.model`).
    pub(super) fn session_model(&mut self, conversation: &str) -> Option<String> {
        if conversation.is_empty()
            || !conversation
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == '-')
        {
            return None;
        }
        let projects = self.paths.main.dir.join("projects");
        let file = std::fs::read_dir(&projects)
            .ok()?
            .flatten()
            .map(|d| d.path().join(format!("{conversation}.jsonl")))
            .find(|p| p.is_file())?;
        let mtime = std::fs::metadata(&file).and_then(|m| m.modified()).ok()?;
        if let Some((t, m)) = self.models.get(conversation) {
            if *t == mtime {
                return Some(m.clone());
            }
        }
        use std::io::{Read, Seek, SeekFrom};
        let mut f = std::fs::File::open(&file).ok()?;
        let len = f.metadata().ok()?.len();
        let from = len.saturating_sub(512 * 1024);
        f.seek(SeekFrom::Start(from)).ok()?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).ok()?;
        let text = String::from_utf8_lossy(&buf);
        let model = text
            .lines()
            .rev()
            .filter(|l| l.contains("\"assistant\""))
            .find_map(|l| {
                let v: Value = serde_json::from_str(l).ok()?;
                let m = v.pointer("/message/model")?.as_str()?;
                (v.get("type").and_then(Value::as_str) == Some("assistant")
                    && m.starts_with("claude"))
                .then(|| m.to_string())
            })?;
        self.models
            .insert(conversation.to_string(), (mtime, model.clone()));
        Some(model)
    }

    /// Models of the sessions working now (busy, or waiting in the middle of a turn).
    fn working_models(&mut self) -> Vec<String> {
        let convs: Vec<String> = self
            .sessions
            .values()
            .filter(|s| matches!(s.status.as_str(), "busy" | "waiting"))
            .map(|s| s.session.clone())
            .collect();
        let mut out: Vec<String> = convs.iter().filter_map(|c| self.session_model(c)).collect();
        out.sort();
        out.dedup();
        out
    }

    /// After each read of the active account: global walls, anticipation.
    pub(super) fn after_active_read(&mut self, active: &str) {
        self.look_at_credman(crate::credman::took(&self.paths.main));
        // Its sign-in ended in Claude Code's place (Claude Code's 30 days): Claude Code is signed
        // out, so the automatic switch moves it to another account.
        let ended = self
            .accounts
            .get(active)
            .and_then(|v| v.state.ended.clone());
        if let Some(why) = ended {
            if self.can_auto() {
                self.switch_away(active, &[], &|_| 100.0, &format!("signed_out: {why}"));
            }
            return;
        }
        let Some(mut u) = self.usage_of(active).cloned() else {
            return;
        };
        u.expire_resets(now_ms());
        // A global window at its wall (5 h, week): the account is exhausted, whatever the sessions say.
        let walls: Vec<(String, Option<i64>)> = engine::at_wall(&u)
            .into_iter()
            .filter(|(w, _)| engine::GLOBAL_WINDOWS.contains(&w.as_str()))
            .collect();
        if !walls.is_empty() {
            let until = walls
                .iter()
                .filter_map(|(_, r)| *r)
                .max()
                .unwrap_or(now_ms() + 5 * 3600 * 1000);
            let names: Vec<String> = walls.iter().map(|(w, _)| w.clone()).collect();
            self.mark_exhausted(active, names.clone(), until);
            if self.can_auto() && self.settings.switch_on_limit {
                self.switch_away(
                    active,
                    &names,
                    &|_| 100.0,
                    &format!("wall: {}", names.join(", ")),
                );
            }
            return;
        }
        if !(self.can_auto() && self.settings.anticipate) {
            return;
        }
        if let Some(ls) = &self.last_switch {
            if now_ms() - ls.at_ms < self.settings.min_switch_gap_seconds as i64 * 1000 {
                return;
            }
        }
        let working = self.working_models();
        let over = engine::over_threshold(&self.settings, &u, &working);
        if self.settings.anticipate_model_windows {
            let idle: Vec<String> = u
                .windows
                .iter()
                .filter(|w| {
                    engine::window_model(&w.name).is_some()
                        && !engine::window_in_use(&w.name, &working)
                })
                .filter(|w| {
                    w.percent >= self.settings.threshold_for(engine::threshold_key(&w.name))
                })
                .map(|w| format!("{} {:.0}%", w.name, w.percent))
                .collect();
            if !idle.is_empty()
                && self
                    .anticipation_idle_logged
                    .map(|t| t.elapsed() > Duration::from_secs(1800))
                    .unwrap_or(true)
            {
                self.anticipation_idle_logged = Some(Instant::now());
                self.event(
                    "anticipate.model_idle",
                    json!({"active": active, "over": idle.join(", "), "working_models": working}),
                );
            }
        }
        if over.is_empty() {
            return;
        }
        let names: Vec<String> = over.iter().map(|(w, _)| w.clone()).collect();
        let settings = self.settings.clone();
        let reason = over
            .iter()
            .map(|(w, p)| format!("{w} {p:.0}%"))
            .collect::<Vec<_>>()
            .join(", ");
        let switched = self.switch_away(
            active,
            &names,
            &move |w| settings.threshold_for(engine::threshold_key(w)),
            &format!("anticipate: {reason}"),
        );
        if !switched
            && self
                .anticipation_miss_logged
                .map(|t| t.elapsed() > Duration::from_secs(1800))
                .unwrap_or(true)
        {
            self.anticipation_miss_logged = Some(Instant::now());
            self.event(
                "anticipate.no_room",
                json!({"active": active, "over": reason}),
            );
        }
    }

    /// Claude Code for Windows may move its sign-in where Claude Bascule cannot change it: said once, and
    /// nothing is switched until it is over.
    pub(super) fn look_at_credman(&mut self, how: Option<Credman>) {
        if self.credman == how {
            return;
        }
        let was = std::mem::replace(&mut self.credman, how);
        self.event("credential_manager", json!({"in_use": how}));
        if let (Some(how), None) = (how, was) {
            let lang = self.lang();
            let mut body = tr(&lang, "credman_body");
            if how == Credman::Person {
                body = format!("{body} {}", tr(&lang, "credman_chosen"));
            }
            self.notify(&tr(&lang, "credman_title"), &body, true);
        }
    }

    /// Pick an account with room on `needed` and switch to it. Returns whether it switched.
    pub(super) fn switch_away(
        &mut self,
        active: &str,
        needed: &[String],
        ceiling: &dyn Fn(&str) -> f64,
        reason: &str,
    ) -> bool {
        let mut cands = self.candidates(Duration::from_secs(120));
        let mut failed = false;
        let pick = loop {
            let pick = engine::pick_next(
                &self.settings,
                &cands,
                Some(active),
                &self.exhausted,
                needed,
                ceiling,
                now_ms(),
            );
            let Some(to) = pick else { break None };
            match self.do_switch(&to, reason, false) {
                Ok(_) => break Some(true),
                // It goes on by itself in a moment.
                Err(e) if crate::claude_locks::busy(&e) => break Some(false),
                // Nothing about that account: the approvals cannot be written.
                Err(_) if self.moves_error.is_some() && reason.starts_with("anticipate") => {
                    break Some(false)
                }
                // Not that one now (its sign-in cannot be read, say): the next best.
                Err(_) => {
                    failed = true;
                    for c in cands.iter_mut().filter(|c| c.name == to) {
                        c.available = false;
                    }
                }
            }
        };
        match pick {
            Some(switched) => switched,
            // One has room, and could not be taken (`switch_error`).
            None if failed => false,
            None => {
                if reason.starts_with("anticipate") {
                    return false;
                }
                let ret = engine::next_return(&self.settings, &self.exhausted, &cands);
                if self.waiting_return != ret {
                    self.waiting_return = ret.clone();
                    let lang = self.lang();
                    let body = match &ret {
                        Some((n, at)) => format!(
                            "{} {}",
                            tr(&lang, "all_out"),
                            tr(&lang, "back_at")
                                .replace("{a}", &self.label(n))
                                .replace("{t}", &hhmm(*at))
                        ),
                        None => tr(&lang, "all_out"),
                    };
                    let offered: Vec<String> = self
                        .accounts
                        .values()
                        .filter_map(|v| {
                            let r = v.usage.as_ref()?.resets.as_ref()?;
                            let n = r
                                .available()
                                .filter(|g| g.usable_now || g.use_requires_limit)
                                .count();
                            (n > 0).then(|| self.label(&v.state.name))
                        })
                        .collect();
                    let body = if offered.is_empty() {
                        body
                    } else {
                        format!(
                            "{body} {}",
                            tr(&lang, "offered").replace("{a}", &offered.join(", "))
                        )
                    };
                    self.event(
                        "all_exhausted",
                        json!({"return": ret, "offered_resets": offered}),
                    );
                    self.notify("Claude Bascule", &body, false);
                }
                false
            }
        }
    }

    pub(super) fn do_switch(
        &mut self,
        to: &str,
        reason: &str,
        manual: bool,
    ) -> anyhow::Result<Value> {
        let from = self.active();
        self.switch_error = None;
        // Before the sign-in changes: no session is held by "belongs to another account". Where that
        // cannot be written (a link), every open one would be: nothing is touched. At a limit, or once
        // the sign-in ended, they are stopped already: a question in each is better than an account
        // that answers nobody.
        let stopped = !manual && !reason.starts_with("anticipate");
        let mut asks = None;
        let approved = self.approve_moves(true).or_else(|e| {
            // Held just now; or empty, or cut short: the next session that saves anything writes it
            // whole again.
            let soon = crate::claude_locks::busy(&e) || crate::store::unreadable(&e);
            if soon && !(stopped && self.switch_held_for() > Duration::from_secs(10)) {
                return Err(Busy(Guards::Config).into());
            }
            if stopped {
                asks = Some(format!("{e:#}"));
                return Ok(());
            }
            Err(e.context("open sessions would stop on \"This session belongs to another account\": nothing was changed"))
        });
        let patience = self.switch_patience();
        match approved.and_then(|()| vault::switch_within(&self.paths, &self.list, to, patience)) {
            Ok(report) => {
                let now = now_ms();
                if manual {
                    self.exhausted.remove(to);
                }
                self.last_switch = Some(SwitchInfo {
                    at_ms: now,
                    from: from.clone(),
                    to: to.to_string(),
                    reason: reason.to_string(),
                    manual,
                });
                self.waiting_return = None;
                // Those of an older switch are about an account Claude Code has left.
                self.rechecks.clear();
                self.rechecks
                    .push((Instant::now() + Duration::from_secs(3), to.to_string()));
                self.rechecks
                    .push((Instant::now() + Duration::from_secs(10), to.to_string()));
                let mut said = json!({"from": from, "to": to, "reason": reason, "manual": manual});
                if let Some(e) = &report.name_error {
                    said["name_error"] = json!(e);
                }
                if let Some(e) = &asks {
                    said["approvals_error"] = json!(e);
                }
                self.event("switch", said);
                self.web_follow(to);
                if self.settings.republish_artifacts && from.as_deref() != Some(to) {
                    self.queue_artifacts(from.clone(), to);
                }
                let lang = self.lang();
                let mut body = format!(
                    "{} → {} ({reason})",
                    from.as_deref().map(|f| self.label(f)).unwrap_or_default(),
                    self.label(to)
                );
                if asks.is_some() {
                    body = format!("{body}. {}", tr(&lang, "switched_asks"));
                }
                self.notify(&tr(&lang, "switched"), &body, false);
                // Re-read both sides soon; collect the sessions this account change concerns.
                self.read_at.remove(to);
                if let Some(f) = &from {
                    self.read_at.remove(f);
                }
                let ready_at = now + self.settings.collect_seconds as i64 * 1000;
                let blocked: Vec<Session> = self
                    .sessions
                    .values()
                    .filter(|s| s.interactive && s.hit_limit())
                    .cloned()
                    .collect();
                for s in blocked {
                    self.add_entry(&s, ready_at);
                }
                for e in self.resume.values_mut() {
                    if e.state == EntryState::Waiting {
                        e.state = EntryState::Pending;
                        e.ready_at_ms = ready_at;
                    }
                }
                let report = serde_json::to_value(report)?;
                let asked = self.switching_to().is_none_or(|n| n == to);
                self.end_held_switch(if asked {
                    Ok(report.clone())
                } else {
                    Err("another switch was made".into())
                });
                Ok(report)
            }
            // Nothing changed: it goes on as soon as Claude Code has finished.
            Err(e) if crate::claude_locks::busy(&e) => {
                self.hold_switch(to, reason, manual, &format!("{e:#}"));
                Err(e)
            }
            Err(e) => {
                let why = format!("{e:#}");
                self.event(
                    "switch.failed",
                    json!({"to": to, "reason": reason, "error": why}),
                );
                self.switch_error = Some(why);
                Err(e)
            }
        }
    }

    /// Keep Claude Code's "Continue, and don't ask again" answer written for every pair of the
    /// listed accounts (`vault::approve_moves`): at once when `now`, else once a minute, since a
    /// session that rewrites `.claude.json` from an older copy, a new account or a new sign-in
    /// can each leave one missing.
    pub(super) fn approve_moves(&mut self, now: bool) -> anyhow::Result<()> {
        if !self.settings.continue_sessions || self.observe_only {
            return Ok(());
        }
        if !now
            && self
                .moves_at
                .is_some_and(|t| t.elapsed() < Duration::from_secs(60))
        {
            return Ok(());
        }
        self.moves_at = Some(Instant::now());
        let done = vault::approve_moves(&self.paths, &self.list);
        match &done {
            Ok(added) => {
                self.moves_error = None;
                if *added > 0 {
                    self.event("moves.approved", json!({"added": added}));
                }
            }
            // At the next look.
            Err(e) if crate::claude_locks::busy(e) => {}
            Err(e) => {
                let e = format!("{e:#}");
                if self.moves_error.as_deref() != Some(e.as_str()) {
                    self.event("error", json!({"where": "approve_moves", "error": e}));
                    self.moves_error = Some(e);
                }
            }
        }
        done.map(drop)
    }
}
