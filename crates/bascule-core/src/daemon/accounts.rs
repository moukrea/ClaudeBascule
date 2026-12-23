//! The accounts: their quota reads, the choice of the next one, the switch.

use super::strings::{hhmm, tr};
use super::{Daemon, EntryState, SwitchInfo, Wanted};
use crate::claude_locks::{Busy, Guards};
use crate::claude_mod::Session;
use crate::credman::Credman;
use crate::engine::{self, Candidate, Exhausted};
use crate::observe::now_ms;
use crate::usage::Usage;
use crate::vault::{self, Where};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

impl Daemon {
    // ---- accounts -------------------------------------------------------------------------

    /// The accounts the switch may take, with the numbers known.
    fn known(&self) -> Vec<Candidate> {
        let all: Vec<String> = self.list.accounts.iter().map(|a| a.name.clone()).collect();
        engine::rotation(&self.settings, &all)
            .iter()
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

    /// The same, those whose numbers are older than `fresh_within` read first, all at once (a few
    /// seconds at most: `read_now`).
    pub(super) fn candidates(&mut self, fresh_within: Duration) -> Vec<Candidate> {
        let known = self.known();
        let old: Vec<String> = known
            .iter()
            .filter(|c| self.is_old(&c.name, fresh_within))
            .map(|c| c.name.clone())
            .collect();
        if old.is_empty() {
            return known;
        }
        self.read_now(&old);
        self.known()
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
        let known = self.transcripts.get(conversation).filter(|p| p.is_file());
        let file = match known {
            Some(p) => p.clone(),
            None => {
                let projects = self.paths.main.dir.join("projects");
                let p = std::fs::read_dir(&projects)
                    .ok()?
                    .flatten()
                    .map(|d| d.path().join(format!("{conversation}.jsonl")))
                    .find(|p| p.is_file())?;
                self.transcripts.insert(conversation.to_string(), p.clone());
                p
            }
        };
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
    ///
    /// The numbers known choose, and the one chosen is looked at first when its own are old: the
    /// others are read after the switch. Only when nobody fits are they all asked, at once; whoever
    /// answers later is looked at then (`wanted`).
    pub(super) fn switch_away(
        &mut self,
        active: &str,
        needed: &[String],
        ceiling: &dyn Fn(&str) -> f64,
        reason: &str,
    ) -> bool {
        const FRESH: Duration = Duration::from_secs(120);
        let ahead = reason.starts_with("anticipate");
        // Those that turned out not to do now: their sign-in cannot be read, say.
        let mut not_now: Vec<String> = vec![];
        let (mut looked, mut all_asked, mut failed) = (0, false, false);
        let mut cands;
        let pick = loop {
            cands = self.known();
            for c in cands.iter_mut().filter(|c| not_now.contains(&c.name)) {
                c.available = false;
            }
            let pick = engine::pick_next(
                &self.settings,
                &cands,
                Some(active),
                &self.exhausted,
                needed,
                ceiling,
                now_ms(),
            );
            let Some(to) = pick else {
                if all_asked {
                    break None;
                }
                // Before the limit nothing hurries: only those never read are asked.
                all_asked = true;
                self.candidates(if ahead { Duration::MAX } else { FRESH });
                continue;
            };
            if looked < 3 && self.is_old(&to, FRESH) {
                looked += 1;
                self.read_account(&to);
                continue;
            }
            match self.do_switch(&to, reason, false) {
                Ok(_) => break Some(true),
                // It goes on by itself in a moment.
                Err(e) if crate::claude_locks::busy(&e) => break Some(false),
                // Nothing about that account: the approvals cannot be written.
                Err(_) if self.moves_error.is_some() && ahead => break Some(false),
                // Not that one now: the next best.
                Err(_) => {
                    failed = true;
                    not_now.push(to);
                }
            }
        };
        self.wanted = pick.is_none().then(|| Wanted {
            from: active.to_string(),
            needed: needed.to_vec(),
            ahead,
            reason: reason.to_string(),
            at: Instant::now(),
        });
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
        let both: Vec<&str> = from.iter().map(String::as_str).chain([to]).collect();
        self.wait_for_renewals(&both);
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
                self.switched_at = Some(Instant::now());
                self.wanted = None;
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

    /// Another account's numbers came after a switch found nobody: look again.
    pub(super) fn switch_away_again(&mut self, w: Wanted) {
        let settings = self.settings.clone();
        let ceiling = move |k: &str| {
            if w.ahead {
                settings.threshold_for(engine::threshold_key(k))
            } else {
                100.0
            }
        };
        if self.switch_away(&w.from, &w.needed, &ceiling, &w.reason) {
            return;
        }
        // It does not start again for ever: what was wanted keeps its time.
        if let Some(next) = self.wanted.as_mut() {
            next.at = w.at;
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
