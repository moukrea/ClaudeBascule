//! What the service tells the person about its accounts: a switch and why, nobody left and who comes
//! back, a limit that nears with nowhere to go, an account whose numbers stopped. Each says what
//! happens next, once per situation, and names what the person can do only when there is something.

use super::plans::NO_PLAN;
use super::resets::Offered;
use super::strings::{tr, when};
use super::Daemon;
use crate::engine::{self, Cause, Room, Stuck, Trust};
use crate::observe::now_ms;
use crate::question::{Asks, Question};
use crate::vault::Where;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 24 * HOUR_MS;

/// Why Claude Code changed account. Its text is what the journal and the state keep.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Why {
    /// The person chose it in Claude Bascule.
    Manual,
    /// Somebody signed in with another account of the list in Claude Code itself.
    InClaudeCode,
    /// Nobody was signed in to Claude Code.
    FirstSignIn,
    /// The sign-in of the account it left ended.
    SignedOut(String),
    /// The account everyone waited for is back.
    Return,
    /// These windows were read at their wall, or over their threshold.
    Wall(Vec<String>),
    Over(Vec<(String, f64)>),
    /// A limit was met: by a session, or as another program (`source`) reports. The window it names, and
    /// those the account is out on; none when nothing says it.
    Limit {
        source: Option<String>,
        claim: Option<String>,
        windows: Vec<String>,
    },
}

impl Why {
    /// The windows a limit was met on, as far as it says.
    pub fn windows(&self) -> &[String] {
        match self {
            Why::Limit { windows, .. } | Why::Wall(windows) => windows,
            _ => &[],
        }
    }
}

impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Why::Manual => write!(f, "manual"),
            Why::InClaudeCode => write!(f, "changed in Claude Code"),
            Why::FirstSignIn => write!(f, "first sign-in"),
            Why::SignedOut(why) => write!(f, "signed_out: {why}"),
            Why::Return => write!(f, "return after reset"),
            Why::Wall(w) => write!(f, "wall: {}", w.join(", ")),
            Why::Over(over) => {
                let all = over.iter().map(|(w, p)| format!("{w} {p:.0}%"));
                write!(f, "anticipate: {}", all.collect::<Vec<_>>().join(", "))
            }
            Why::Limit {
                source,
                claim,
                windows,
            } => {
                let what = match claim {
                    Some(c) => c.clone(),
                    None if windows.is_empty() => "unknown".into(),
                    None => windows.join(", "),
                };
                match source {
                    Some(s) => write!(f, "limit ({s}): {what}"),
                    None => write!(f, "limit: {what}"),
                }
            }
        }
    }
}

/// What was already told, under a key per situation; a service that restarts does not say it again
/// (`memory.rs`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Said(BTreeMap<String, Told>);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Told {
    what: String,
    /// The time it spoke of (ms), 0 for none.
    of_ms: i64,
    at_ms: i64,
}

/// A time told this close to the one told before is the same: Anthropic gives a reset a fraction of
/// a second apart at each read.
const SAME_TIME_MS: i64 = 5 * 60_000;
/// Told again after this, whatever it was.
const KEPT_MS: i64 = 30 * DAY_MS;

impl Said {
    /// Whether `what` is news under this key, and that it is told now.
    pub fn first(&mut self, key: &str, what: &str, of_ms: i64) -> bool {
        self.again_after(key, what, of_ms, KEPT_MS)
    }

    /// The same, told again once `every_ms` went by.
    pub fn again_after(&mut self, key: &str, what: &str, of_ms: i64, every_ms: i64) -> bool {
        let now = now_ms();
        if self.0.get(key).is_some_and(|t| {
            t.what == what && (t.of_ms - of_ms).abs() <= SAME_TIME_MS && now - t.at_ms < every_ms
        }) {
            return false;
        }
        self.0.insert(
            key.to_string(),
            Told {
                what: what.to_string(),
                of_ms,
                at_ms: now,
            },
        );
        true
    }

    /// Whether something was told under this key, and still holds.
    pub fn has(&self, key: &str) -> bool {
        self.0.contains_key(key)
    }

    /// Whether something was told under this key less than `ms` ago.
    pub fn lately(&self, key: &str, ms: i64) -> bool {
        self.0.get(key).is_some_and(|t| now_ms() - t.at_ms < ms)
    }

    /// The situation is over: the next one is told.
    pub fn forget(&mut self, key: &str) {
        self.0.remove(key);
    }

    pub fn forget_all(&mut self, over: impl Fn(&str) -> bool) {
        self.0.retain(|k, _| !over(k));
    }
}

/// The model a window is for, as people name it.
fn window_model(w: &str) -> Option<&str> {
    match w {
        "seven_day_opus" => Some("Opus"),
        "seven_day_sonnet" => Some("Sonnet"),
        w => w.strip_prefix("model:"),
    }
}

/// A window in words, after « of » (`w_*` in `tr`): `the week`, `the Fable week`.
fn window_words(lang: &str, w: &str) -> Option<String> {
    match w {
        "five_hour" => Some(tr(lang, "w_five_hour")),
        "seven_day" => Some(tr(lang, "w_seven_day")),
        w => Some(tr(lang, "w_model").replace("{m}", window_model(w)?)),
    }
}

/// Sentences one after the other, without the empty ones.
pub(super) fn sentences(all: &[String]) -> String {
    let said: Vec<&str> = all
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    said.join(" ")
}

impl Daemon {
    /// Why `from` was left for `to`, in a sentence.
    fn why_words(&self, lang: &str, why: &Why, from: &str, to: &str) -> String {
        let a = self.label(from);
        let limit = |windows: &[String]| {
            match windows.iter().find_map(|w| window_words(lang, w)) {
                Some(w) => tr(lang, "why_wall").replace("{w}", &w),
                None => tr(lang, "why_limit"),
            }
            .replace("{a}", &a)
        };
        match why {
            Why::Manual | Why::InClaudeCode => String::new(),
            Why::FirstSignIn => tr(lang, "why_first").replace("{a}", &self.label(to)),
            Why::Return => tr(lang, "why_return").replace("{a}", &self.label(to)),
            Why::SignedOut(why) if why == NO_PLAN => tr(lang, "why_no_plan").replace("{a}", &a),
            // Else the person is asked for it, with a button (`renewal.rs`).
            Why::SignedOut(_) => {
                let alone = self.renews_alone(from);
                let next = alone.then(|| tr(lang, "signed_out_alone"));
                let said = [tr(lang, "why_signed_out"), next.unwrap_or_default()];
                sentences(&said).replace("{a}", &a)
            }
            Why::Wall(w) => limit(w),
            Why::Limit { windows, .. } => limit(windows),
            Why::Over(over) => match over
                .iter()
                .find_map(|(w, p)| Some((window_words(lang, w)?, p)))
            {
                Some((w, p)) => tr(lang, "why_over")
                    .replace("{p}", &format!("{p:.0}"))
                    .replace("{w}", &w)
                    .replace("{a}", &a),
                None => tr(lang, "why_near").replace("{a}", &a),
            },
        }
    }

    /// What becomes of the sessions a limit stopped: they go on by themselves, or the person says
    /// when. `now`: an account has room; else they wait for one. (Those the person resumes now have a
    /// notice of their own.)
    fn sessions_words(&self, lang: &str, now: bool) -> String {
        let active = self.active().unwrap_or_default();
        let goes = |e: &super::Entry| {
            let named: Vec<String> = e.limit_kind.iter().cloned().collect();
            let room = || self.room_for(&active, self.model_of(e).as_deref(), &named);
            e.waits() && (!now || !matches!(room(), Room::Until(_)))
        };
        if !self.resume.values().any(goes) {
            return String::new();
        }
        // Without their number: a notice goes out with the first one's report, and more stop meanwhile.
        match (now, self.settings.auto_send && !self.observe_only) {
            (true, true) => tr(lang, "sessions_now_go"),
            (true, false) => String::new(),
            (false, true) => tr(lang, "sessions_later_go"),
            (false, false) => tr(lang, "sessions_later_ask"),
        }
    }

    /// A switch, whose reason the person did not give.
    /// `asks`: Claude Code's own file could not be written, each open session has a question first.
    pub(super) fn tell_switch(
        &mut self,
        from: Option<&str>,
        to: &str,
        why: &Why,
        trust: Trust,
        asks: bool,
    ) {
        // Other computers use the account up, and nobody works here: it is in the journal.
        let by_numbers = matches!(why, Why::Wall(_) | Why::Over(_) | Why::Return);
        if by_numbers && !asks && !self.used_lately() {
            return;
        }
        let lang = self.lang();
        let title = tr(&lang, "switched").replace("{a}", &self.label(to));
        let unread = match trust {
            Trust::Fresh => String::new(),
            _ => match self.usage_of(to).map(|u| u.fetched_at) {
                Some(t) => tr(&lang, "numbers_old").replace("{t}", &when(&lang, t)),
                None => tr(&lang, "numbers_none"),
            },
        };
        let body = sentences(&[
            self.why_words(&lang, why, from.unwrap_or_default(), to),
            unread,
            if asks {
                tr(&lang, "switched_asks")
            } else {
                self.sessions_words(&lang, true)
            },
        ]);
        self.notify(&title, &body, false);
    }

    /// Its profile says why the plan of an account is refused: `late`, a payment is awaited, or it is over.
    /// Only they can do something about it. Not once more after « nobody left », which says it; and only its card
    /// says it of an account they keep out of the rotation.
    pub(super) fn tell_plan(&self, name: &str, late: bool) {
        let said = self.said.has("nowhere no_plan");
        let quiet = match self.active().as_deref() == Some(name) {
            true => said,
            false => self.aside(name),
        };
        if quiet {
            return;
        }
        let (title, body) = match late {
            true => ("plan_late_title", "plan_late_body"),
            false => ("plan_over_title", "plan_over_body"),
        };
        let lang = self.lang();
        let title = tr(&lang, title).replace("{a}", &self.label(name));
        self.notify_you(&title, &tr(&lang, body), true);
    }

    /// The model nobody has room for, when the sessions of the others go on.
    fn model_out(&self) -> Option<String> {
        let s = self.rules.stuck.as_ref().filter(|s| s.partly)?;
        let Cause::Wall(windows) = &s.cause else {
            return None;
        };
        let model = windows.iter().find_map(|w| window_model(w));
        model.map(str::to_string)
    }

    /// Nobody has room, for all the sessions or for a model's, and who comes back first.
    fn no_account_words(&self, lang: &str) -> String {
        let out = match self.model_out() {
            Some(m) => tr(lang, "all_out_model").replace("{m}", &m),
            None => tr(lang, "all_out"),
        };
        sentences(&[out, self.back_words(lang)])
    }

    fn back_words(&self, lang: &str) -> String {
        let back = self.waiting_return.as_ref().map(|(n, at)| {
            tr(lang, "back_at")
                .replace("{a}", &self.label(n))
                .replace("{t}", &when(lang, *at))
        });
        back.unwrap_or_default()
    }

    /// The same, in the session a limit just stopped, with what would get it going now (the person may be
    /// far from this computer) and what becomes of it: nothing after an `agent`'s, which left it at work.
    pub(super) fn no_account_text(&self, lang: &str, agent: bool) -> String {
        let goes = self.settings.auto_send && !self.observe_only;
        let next = match (agent, goes) {
            (true, _) => String::new(),
            (_, true) => tr(lang, "limit_waits_auto"),
            (_, false) => tr(lang, "limit_waits_app"),
        };
        let help = self.help_words(lang, true, false).0;
        sentences(&[self.no_account_words(lang), help, next])
    }

    /// What would give the sessions somewhere to go: a sign-in only the person can make, a reset
    /// Anthropic offers.
    /// `nobody_left`: said once no account has room; `button`: in a notice, which has one. And whether
    /// there is something for the person to do.
    pub(super) fn help_words(&self, lang: &str, nobody_left: bool, button: bool) -> (String, bool) {
        let all: Vec<String> = self.list.accounts.iter().map(|a| a.name.clone()).collect();
        let rotation = engine::rotation(&self.settings, &all);
        let out = |n: &&String| {
            let v = self.accounts.get(*n);
            let out = v.is_some_and(|v| v.state.place == Where::SignedOut);
            out && !self.renews_alone(n) && !self.no_plan(n)
        };
        let names: Vec<String> = rotation.iter().filter(out).map(|n| self.label(n)).collect();
        let sign_in = if names.is_empty() {
            String::new()
        } else {
            tr(lang, "help_sign_in").replace("{a}", &names.join(", "))
        };
        let mut said = vec![sign_in];
        // With nobody left, one that is used by itself waits for a reason of its own (an account is back in a
        // moment, no session needs it): nothing the person can do.
        let mut offered = self.offered();
        offered.retain(|o| !(nobody_left && self.uses_alone(o)));
        let theirs = !names.is_empty() || offered.iter().any(|o| !self.uses_alone(o));
        said.extend(offered.iter().map(|o| self.offered_words(lang, o, button)));
        (sentences(&said), theirs)
    }

    /// The accounts where a reset Anthropic offers would give the sessions room, the first to end first:
    /// it refills every window that is full there, or about to be. One that cannot be used now says so
    /// itself (`Grant::barred`).
    pub(super) fn offered(&self) -> Vec<Offered> {
        let now = now_ms();
        let need = self.need(&[]);
        let used = [&need.working[..], &need.waiting[..]].concat();
        let full = |w: &&crate::usage::Window| {
            engine::window_in_use(&w.name, &used)
                && w.percent >= self.settings.threshold_for(engine::threshold_key(&w.name))
        };
        let active = self.active();
        let mut out: Vec<Offered> = self
            .accounts
            .values()
            .filter(|v| !self.signed_out(&v.state.name))
            .filter_map(|v| {
                let in_use = active.as_ref() == Some(&v.state.name);
                let mut u = self.numbers(&v.state.name, in_use)?;
                u.expire_resets(now);
                let full: Vec<&str> = u.windows.iter().filter(full).map(|w| &w.name[..]).collect();
                let grants = &u.resets.as_ref()?.grants;
                let g = grants
                    .iter()
                    .filter(|g| g.barred(now).is_none())
                    .filter(|g| !full.is_empty() && full.iter().all(|w| g.refills(w)))
                    .min_by_key(|g| g.ends_ms().unwrap_or(i64::MAX))?;
                Some(Offered {
                    account: v.state.name.clone(),
                    grant: g.id.clone(),
                    ends: g.ends_ms(),
                })
            })
            .collect();
        out.sort_by_key(|o| o.ends.unwrap_or(i64::MAX));
        out
    }

    /// A notice that says what would help: what the person can do about it (`theirs`) goes out even with
    /// the notices turned off, and an offered reset with the button that uses it. Not one Claude Bascule
    /// uses by itself.
    fn tell_help(&self, title: &str, body: &str, theirs: bool) {
        let mut offered = self.offered();
        offered.retain(|o| !o.grant.is_empty() && !self.uses_alone(o));
        let Some(o) = offered.first() else {
            return if theirs {
                self.notify_you(title, body, true)
            } else {
                self.notify(title, body, true)
            };
        };
        let lang = self.lang();
        let button = match offered.len() {
            1 => tr(&lang, "use_reset"),
            _ => tr(&lang, "use_reset_of").replace("{a}", &self.label(&o.account)),
        };
        self.put_question(Question {
            title: title.into(),
            body: body.into(),
            button,
            asks: Asks::Reset {
                account: o.account.clone(),
                grant: o.grant.clone(),
            },
        });
    }

    /// Nobody can take some sessions: once, and again only when another account comes back first.
    pub(super) fn tell_nowhere(&mut self, active: &str, s: &Stuck) {
        let at = s.back.as_ref().map_or(0, |(_, at)| *at);
        // A model out for days, and meanwhile everybody for an hour: two situations.
        let no_plan = s.cause == Cause::SignedOut && self.no_plan(active);
        let kind = match &s.cause {
            Cause::SignedOut if no_plan => NO_PLAN.to_string(),
            Cause::SignedOut => "signed_out".to_string(),
            Cause::Wall(w) if s.partly => w.join(","),
            _ => "all".to_string(),
        };
        // The time counts, not the name: two accounts can come back at the same minute.
        if !self.said.first(&format!("nowhere {kind}"), "", at) {
            return;
        }
        let lang = self.lang();
        let offered = self.offered();
        let shown: Vec<String> = offered.iter().map(|o| self.label(&o.account)).collect();
        self.event(
            "all_exhausted",
            serde_json::json!({"return": s.back, "offered_resets": shown, "account": active,
                "why": kind, "partly": s.partly}),
        );
        if s.cause == Cause::SignedOut {
            // One notice for one thing: the question that asks for this sign-in says it too.
            if !no_plan && self.asks_about(active) {
                return;
            }
            let (title, why) = match no_plan {
                true => ("no_plan_title", NO_PLAN),
                false => ("signed_out_title", ""),
            };
            let title = tr(&lang, title).replace("{a}", &self.label(active));
            let body = self.why_words(&lang, &Why::SignedOut(why.into()), active, "");
            // With the automatic switch off, another account may have room.
            let others = if self.can_auto() {
                "nobody_else"
            } else {
                "choose_another"
            };
            self.notify_you(&title, &sentences(&[body, tr(&lang, others)]), true);
            return;
        }
        let (help, theirs) = self.help_words(&lang, true, true);
        let body = sentences(&[
            self.no_account_words(&lang),
            self.sessions_words(&lang, false),
            help,
        ]);
        let title = match self.model_out() {
            Some(m) => tr(&lang, "all_out_model_title").replace("{m}", &m),
            None => tr(&lang, "all_out_title"),
        };
        self.tell_help(&title, &body, theirs);
    }

    /// The account in use, where the sessions waited, has room again.
    pub(super) fn tell_back(&mut self, active: &str) {
        let lang = self.lang();
        let a = self.label(active);
        let title = tr(&lang, "back_title").replace("{a}", &a);
        let body = sentences(&[
            tr(&lang, "why_return").replace("{a}", &a),
            self.sessions_words(&lang, true),
        ]);
        self.notify(&title, &body, false);
    }

    /// A limit was met where Claude Bascule does not switch by itself, and others have room: once per
    /// limit.
    pub(super) fn tell_choose(&mut self, active: &str, s: &Stuck) {
        let Cause::Wall(windows) = &s.cause else {
            return;
        };
        let end = s.back.as_ref().map_or(0, |(_, at)| *at);
        if !self.said.first("choose", active, end) {
            return;
        }
        let lang = self.lang();
        let body = sentences(&[
            self.why_words(&lang, &Why::Wall(windows.clone()), active, ""),
            tr(&lang, "choose_another"),
        ]);
        let title = tr(&lang, "limit_title").replace("{a}", &self.label(active));
        self.notify_you(&title, &body, true);
    }

    /// Claude Code holds the sign-in of an account that is not in the list, under the name of one that
    /// is: another organization of the same address, or a name an older session wrote back.
    pub(super) fn tell_unlisted(&mut self, name: &str) {
        let lang = self.lang();
        let body = tr(&lang, "unlisted_body").replace("{a}", &self.label(name));
        self.notify_you(&tr(&lang, "unlisted_title"), &body, true);
    }

    /// The account in use nears its limit and nobody else has more room: once per window, until it
    /// resets, with what would help before the sessions stop.
    pub(super) fn tell_near(&mut self, active: &str, over: &[(String, f64)]) {
        let Some((w, p)) = over.first() else { return };
        let reset = self
            .usage_of(active)
            .and_then(|u| u.window(w))
            .and_then(|w| w.resets_at.as_deref())
            .and_then(engine::parse_ms)
            .unwrap_or(0);
        if !self.said.first(&format!("near {active} {w}"), "", reset) {
            return;
        }
        let lang = self.lang();
        let why = Why::Over(vec![(w.clone(), *p)]);
        let (help, theirs) = self.help_words(&lang, false, true);
        let next = match (&help[..], reset) {
            ("", t) if t > 0 => tr(&lang, "near_resets").replace("{t}", &when(&lang, t)),
            _ => help,
        };
        let body = sentences(&[
            self.why_words(&lang, &why, active, ""),
            tr(&lang, "nobody_else"),
            next,
        ]);
        let title = tr(&lang, "near_title").replace("{a}", &self.label(active));
        self.tell_help(&title, &body, theirs);
    }

    /// Accounts that have room could not be taken: each once, and once more, with who comes back first,
    /// when nobody else can take over.
    pub(super) fn tell_unfit(&mut self, out: &[(String, String)]) {
        let lang = self.lang();
        let nobody = self.rules.stuck.is_some();
        for (name, error) in out {
            let what = format!("{error}{}", if nobody { " (nobody else)" } else { "" });
            if !self
                .said
                .again_after(&format!("unfit {name}"), &what, 0, DAY_MS)
            {
                continue;
            }
            let mut body = vec![tr(&lang, "unfit_body")];
            if nobody {
                body.extend([tr(&lang, "nobody_else"), self.back_words(&lang)]);
            }
            let title = tr(&lang, "unfit_title").replace("{a}", &self.label(name));
            self.notify_you(&title, &sentences(&body), true);
        }
    }

    /// Claude Code's own file cannot say that the open sessions may change account: they would stop, so
    /// none is moved before a limit has stopped them. Returns whether it is news.
    pub(super) fn tell_no_switch(&mut self, error: &str) -> bool {
        if !self.said.again_after("no switch", error, 0, DAY_MS) {
            return false;
        }
        let lang = self.lang();
        let title = tr(&lang, "no_switch_title");
        self.notify_you(&title, &tr(&lang, "no_switch_body"), true);
        true
    }

    /// Claude Code was signed out by hand: the person may have meant it.
    pub(super) fn tell_signed_out(&mut self, before: &str) {
        let lang = self.lang();
        let body = tr(&lang, "logged_out_body").replace("{a}", &self.label(before));
        self.notify_you(&tr(&lang, "signed_out_title"), &body, true);
    }

    /// An account signed in from Claude Code itself joined the list.
    pub(super) fn tell_adopted(&mut self, name: &str, out_of_rotation: bool) {
        let lang = self.lang();
        let title = tr(&lang, "adopted_title").replace("{a}", &self.label(name));
        let body = tr(
            &lang,
            if out_of_rotation {
                "adopted_out"
            } else {
                "adopted_in"
            },
        );
        self.notify(&title, &body, true);
    }

    /// The numbers of an account stopped coming and it matters: Anthropic refuses its sign-in, Claude
    /// Code is not found, the account in use is unread for an hour while sessions work, or every
    /// resting account for six.
    pub(super) fn tell_unread(&mut self) {
        let now = now_ms();
        let active = self.active();
        let lang = self.lang();
        let unread: Vec<(String, super::reads::Unread)> = self
            .reader
            .unread
            .iter()
            .map(|(n, u)| (n.clone(), u.clone()))
            .collect();
        for (name, v) in &self.accounts {
            let read = self.read_at.contains_key(name) && v.usage_error.is_none();
            if read && !self.reader.unread.contains_key(name) {
                self.said.forget(&format!("unread {name}"));
            }
        }
        let since = |u: &super::reads::Unread, ms: i64| now - u.since_ms >= ms;
        let mut old = 0;
        for (name, u) in &unread {
            let is_active = active.as_ref() == Some(name);
            let key = format!("unread {name}");
            if u.kind == "claude_missing" {
                if self.said.again_after("claude_missing", "", 0, DAY_MS) {
                    let title = tr(&lang, "claude_missing_title");
                    self.notify_you(&title, &tr(&lang, "claude_missing_body"), true);
                }
            } else if self.is_refused(name) || self.no_plan(name) {
                // Its sign-in is asked for as one that ended (`renewal.rs`); its plan is told (`tell_plan`).
            } else if is_active && since(u, HOUR_MS) && self.at_work() {
                if self.said.first(&key, "active", 0) {
                    let title = tr(&lang, "unread_title").replace("{a}", &self.label(name));
                    self.notify(&title, &tr(&lang, "unread_body"), true);
                }
            } else if !is_active && since(u, 6 * HOUR_MS) {
                old += 1;
            }
        }
        let resting = self
            .accounts
            .iter()
            .filter(|(n, v)| v.state.place == Where::Resting && active.as_ref() != Some(*n))
            .filter(|(n, _)| !self.no_plan(n))
            .count();
        if old == 0 || old < resting {
            self.said.forget("unread_all");
        } else if self.said.first("unread_all", "", 0) {
            let title = tr(&lang, "unread_all_title");
            self.notify(&title, &tr(&lang, "unread_all_body"), true);
        }
    }

    /// Whether the account's sign-in comes back without the person: a new one is on its way, or is about
    /// to be made (`renew::asks`).
    pub(super) fn renews_alone(&self, name: &str) -> bool {
        let alone = |s: &super::renewal::Stood| s.stage.is_some() && !s.asks;
        self.on_its_way(name) || self.stood.get(name).is_some_and(alone)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No code of the service in what a person reads, in any language.
    #[test]
    fn a_notice_is_made_of_words() {
        for lang in crate::config::LANGUAGES {
            for w in [
                "five_hour",
                "seven_day",
                "seven_day_opus",
                "model:Fable",
                "limit:x",
            ] {
                let words = window_words(lang, w);
                assert_eq!(words.is_none(), w == "limit:x");
                let words = words.unwrap_or_default();
                assert!(
                    !words.contains('_') && !words.contains(':'),
                    "{lang}: {words}"
                );
            }
            for key in [
                "switched",
                "why_over",
                "why_near",
                "why_wall",
                "why_limit",
                "why_signed_out",
                "why_return",
                "why_first",
                "all_out",
                "all_out_model",
                "back_at",
                "near_title",
                "offered_until",
                "help_sign_in",
                "sessions_now_go",
                "sessions_later_go",
                "sessions_later_ask",
                "unseen_body",
            ] {
                assert_ne!(tr(lang, key), key, "{lang}: no words for {key}");
            }
        }
    }
}
