//! An offered reset, used for the person (docs/internals.md, « Using an offered reset »).
//!
//! The request is the one Claude Code sends for `/limit-reset`. A reset cannot be given back, and an answer
//! can be lost on its way. So each claim has an id of its own, on the disk before anything is sent and the
//! same each time it goes again: Anthropic uses one reset for it, however often it hears it. After an
//! answer that is missing or says nothing, the account's numbers are read, and they say whether it went
//! through. One claim at a time; what a service that stopped had under way, the next one finishes.
//!
//! Which reset, and when with nobody asking, is `engine`'s; the daemon applies all this
//! (`daemon/resets.rs`).

use crate::config::{AccountList, Settings};
use crate::paths::Paths;
use crate::store::{access_token, sign_in_ended};
use crate::usage::{can_be_sent, Grant, Usage};
use crate::vault::{self, Where};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

/// When a reset is used with nobody asking (the setting `use_resets`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Never,
    /// No account has quota left for the sessions.
    NoneLeft,
    /// The account in use reaches its limit, before another one takes over; and as `NoneLeft`.
    AtLimit,
}

/// The setting's values. `ask`: only on the person's word.
pub const MODES: [(&str, Mode); 3] = [
    ("ask", Mode::Never),
    ("none_left", Mode::NoneLeft),
    ("at_limit", Mode::AtLimit),
];

impl Mode {
    /// Nothing is spent on a word this version does not know.
    pub fn of(s: &Settings) -> Mode {
        let known = MODES.iter().find(|(word, _)| *word == s.use_resets);
        known.map_or(Mode::Never, |(_, mode)| *mode)
    }
}

/// A claim that never went waits this long for the numbers it needs.
const UNREAD_MS: i64 = 3 * 60_000;
/// One that went, and whose account cannot be read since, holds the others up for this long.
const LOST_MS: i64 = 3_600_000;
/// One a service that stopped had not sent yet is still wanted for this long.
const WANTED_MS: i64 = 10 * 60_000;
/// How long after a try that said nothing it goes again, the same request: this many times at most.
const AGAIN_MS: [i64; 3] = [15_000, 60_000, 300_000];
/// Numbers read this short a time before it was asked for are of then: read twice in a row, an account may
/// be refused to us for minutes.
pub const JUST_MS: i64 = 5_000;
/// The window it refills may have moved by this much (points) since it was asked for: less full than
/// that, it started again by itself, and the reset would be wasted.
const SAME: f64 = 10.0;
/// Claude Code waits 25 s for the answer (2.1.352): the later one is heard, the less there is to find out.
const ANSWER: Duration = Duration::from_secs(60);

/// One use of an offered reset, from the word that asked for it to its end.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Claim {
    pub account: String,
    /// The offer (`Grant::id`), and what it refills.
    pub grant: String,
    pub clears: Vec<String>,
    /// The request's id, the same each time it is sent.
    pub request: String,
    /// Who asked for it: `person`, `notice` (the button of a notification), else why it was used by itself
    /// (`engine::Refill::why`).
    pub by: String,
    pub asked_ms: i64,
    /// What the numbers said as it was asked for: how many resets were left of that offer, and how full
    /// the fullest window it refills was.
    pub left: u64,
    pub full: f64,
    /// How many times it was sent, and since when nothing more is known of the last time.
    pub sent: u32,
    pub back_ms: i64,
    /// It does not go again before this.
    pub next_ms: i64,
    /// Anthropic refused it, and why. The account may have been refilled all the same: by the time before
    /// this one, or by another computer signed in with it.
    pub refused: Option<String>,
    /// Why the last try said nothing.
    pub error: Option<String>,
}

/// What Anthropic answered.
#[derive(Clone, Debug, PartialEq)]
pub enum Said {
    Used,
    /// This one was used before.
    Already,
    /// Nothing was used, and why.
    Refused(String),
    /// Nothing that says whether it was used.
    Unclear(String),
    /// It never left, and why.
    NotSent(String),
}

/// What a claim needs now.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Wait,
    /// Its account's numbers of now.
    Read,
    Send,
    /// It went through.
    Used,
    /// It is not asked for any more, and why.
    Over(String),
}

/// An offer of an account, in a word: two accounts may be offered the same one.
pub fn key(account: &str, grant: &str) -> String {
    format!("{account} {grant}")
}

/// Whether the account is at a limit, and this reset refills another one.
fn misses(u: &Usage, g: &Grant) -> bool {
    let full = crate::engine::at_wall(u, |_| false);
    !full.is_empty() && !full.iter().any(|(w, _)| g.refills(w))
}

/// How full the fullest of the windows an offer refills is. One whose reset has passed is empty.
pub fn fullest(u: &Usage, g: &Grant, now: i64) -> f64 {
    let over = |at: &Option<String>| {
        let at = at.as_deref().and_then(crate::engine::parse_ms);
        at.is_some_and(|t| t <= now)
    };
    let its = u.windows.iter().filter(|w| g.refills(&w.name));
    let left = its.filter(|w| !over(&w.resets_at)).map(|w| w.percent);
    left.fold(0.0, f64::max)
}

/// The offer to use on an account when none is named: one that refills what is fullest there, then the
/// first to end.
pub fn first(u: &Usage, now: i64) -> Option<&Grant> {
    let most = u.windows.iter().map(|w| w.percent).fold(0.0, f64::max);
    let resets = u.resets.iter().flat_map(|r| &r.grants);
    let can = resets.filter(|g| !g.id.is_empty() && g.barred(now).is_none());
    can.min_by_key(|g| {
        let less = fullest(u, g, now) < most;
        (less, g.ends_ms().unwrap_or(i64::MAX))
    })
}

impl Claim {
    pub fn new(account: &str, g: &Grant, by: &str, u: &Usage, now: i64) -> Claim {
        Claim {
            account: account.into(),
            grant: g.id.clone(),
            clears: g.clears.clone(),
            request: new_id(),
            by: by.into(),
            asked_ms: now,
            left: g.resets_left,
            full: fullest(u, g, now),
            ..Default::default()
        }
    }

    /// Whether Anthropic may have heard of it.
    pub fn went(&self) -> bool {
        self.sent > 0
    }

    pub fn offer<'a>(&self, u: &'a Usage) -> Option<&'a Grant> {
        let all = u.resets.iter().flat_map(|r| &r.grants);
        all.into_iter().find(|g| g.id == self.grant)
    }

    /// Whether these numbers, read since it was sent, show that it went through.
    pub fn went_through(&self, u: &Usage, now: i64) -> bool {
        match self.offer(u) {
            Some(g) => g.resets_left < self.left,
            // Used up and listed no more: what it refills says it.
            None => {
                let its = Grant {
                    clears: self.clears.clone(),
                    ..Default::default()
                };
                self.full > 0.0 && fullest(u, &its, now) <= self.full / 2.0
            }
        }
    }

    /// It is about to be sent, on these numbers: noted before it goes.
    pub fn goes(&mut self, u: &Usage, now: i64) {
        if !self.went() {
            self.left = self.offer(u).map_or(self.left, |g| g.resets_left);
        }
        self.sent += 1;
        self.back_ms = now;
    }

    /// An answer came, or none: what it settles at once; None when the account's numbers have to say.
    pub fn heard(&mut self, said: Said, now: i64) -> Option<Step> {
        let first = self.sent <= 1;
        self.back_ms = now;
        self.error = None;
        match said {
            Said::Used => Some(Step::Used),
            // The one before went through, and its answer was lost.
            Said::Already if !first => Some(Step::Used),
            // Its numbers of a moment ago had it: used elsewhere since. « Another reset was just started »
            // can be that one, or this very one sent again.
            Said::Already | Said::Refused(_) => {
                self.refused = Some(match said {
                    Said::Refused(why) => why,
                    _ => "already_used".into(),
                });
                self.next_ms = now + AGAIN_MS[0];
                None
            }
            Said::Unclear(why) => {
                self.error = Some(why);
                let i = (self.sent.max(1) as usize - 1).min(AGAIN_MS.len() - 1);
                self.next_ms = now + AGAIN_MS[i];
                None
            }
            Said::NotSent(why) if first => {
                self.sent = 0;
                Some(Step::Over(why))
            }
            Said::NotSent(why) => {
                self.sent -= 1;
                self.error = Some(why);
                self.next_ms = now + AGAIN_MS[0];
                None
            }
        }
    }

    /// What it needs now. `u`: its account's last good numbers. Nothing is sent but on numbers read when it
    /// was asked for or since, and since the last time it went: they say whether that time went through, and
    /// whether there is still something to refill.
    pub fn next(&self, u: Option<&Usage>, now: i64) -> Step {
        let over = |why: &str| Step::Over(why.into());
        let since = (self.asked_ms - JUST_MS).max(self.back_ms);
        let Some(u) = u.filter(|u| u.fetched_at >= since) else {
            return match &self.refused {
                // Nothing of its own can have gone through.
                Some(why) if self.sent <= 1 && now - self.back_ms >= UNREAD_MS => over(why),
                _ if !self.went() && now - self.asked_ms >= UNREAD_MS => over("unread"),
                _ if self.went() && now - self.back_ms >= LOST_MS => over("unsure"),
                _ => Step::Read,
            };
        };
        if self.went() && self.went_through(u, now) {
            return Step::Used;
        }
        if now < self.next_ms {
            return Step::Wait;
        }
        if u.fetched_at < self.next_ms {
            return Step::Read;
        }
        if let Some(why) = &self.refused {
            return over(why);
        }
        let Some(g) = self.offer(u) else {
            return over("gone");
        };
        let cooling = u.resets.as_ref().is_some_and(|r| r.cooling(now));
        let barred = g.barred(now).or(cooling.then_some("cooldown"));
        if let Some(why) = barred.or((!g.usable_now).then_some("not_now")) {
            return over(why);
        }
        if fullest(u, g, now) + SAME < self.full {
            return over("refilled");
        }
        // About to be lost, it is used all the same.
        if self.by != crate::engine::WOULD_BE_LOST && misses(u, g) {
            return over("other_limit");
        }
        if self.sent as usize > AGAIN_MS.len() {
            return over("unsure");
        }
        Step::Send
    }
}

/// An id no other claim has, in the form Claude Code gives its own (a random UUID).
fn new_id() -> String {
    let k = crate::platform::random_key();
    let (a, b, c, d, e) = (&k[..8], &k[8..12], &k[13..16], &k[17..20], &k[20..32]);
    format!("{a}-{b}-4{c}-a{d}-{e}")
}

// ---- the request ----------------------------------------------------------------------------

/// Where it goes and what it says, as Claude Code 2.1.352 and 2.1.355 send it.
pub fn request(org: &str, c: &Claim) -> (String, Value) {
    let url = format!("https://api.anthropic.com/api/organizations/{org}/reset_rate_limits");
    let body = json!({"program": "cedar_ember", "grant_id": c.grant, "request_id": c.request});
    (url, body)
}

/// Read an answer. Claude Code takes nine results; any other one, and any error, says nothing of what
/// was used.
pub fn said(body: &Value) -> Said {
    match body["result"].as_str() {
        Some("reset") => Said::Used,
        Some("already_used") => Said::Already,
        Some(why @ ("not_limited" | "ineligible" | "cooldown")) => Said::Refused(why.into()),
        Some(other) => Said::Unclear(other.chars().take(40).collect()),
        None => Said::Unclear("unknown answer".into()),
    }
}

/// Send it with the account's own sign-in, wherever that is now. Slow: on a thread of its own.
pub fn send(paths: &Paths, list: &AccountList, c: &Claim) -> Said {
    let not = |why: &str| Said::NotSent(why.into());
    let (Some(account), true) = (list.by_name(&c.account), can_be_sent(&c.grant)) else {
        return not("gone");
    };
    let slot = match vault::state_of(paths, list, &c.account) {
        Ok(Some(s)) if s.place == Where::Active => paths.main.clone(),
        Ok(Some(s)) if s.place == Where::Resting => paths.account_slot(&c.account),
        Ok(Some(_)) => return not("signed_out"),
        _ => return not("unread"),
    };
    let now = crate::observe::now_ms();
    let oauth = slot.oauth().ok().flatten();
    let oauth = oauth.filter(|o| sign_in_ended(o, now).is_none());
    let Some(oauth) = oauth else {
        return not("signed_out");
    };
    let good = oauth["expiresAt"].as_i64().is_none_or(|t| t > now);
    let (Some(token), true) = (access_token(&oauth), good) else {
        return not("unread");
    };
    let org = vault::organization(paths, account, &oauth);
    let (Some(org), Some(version)) = (org, crate::usage::claude_version()) else {
        return not("unread");
    };
    let (url, body) = request(&org, c);
    let answer = crate::net::agent()
        .post(&crate::net::address(&url))
        .set("Authorization", &format!("Bearer {token}"))
        .set("anthropic-beta", "oauth-2025-04-20")
        .set("Accept", "application/json")
        .set("Content-Type", "application/json")
        .set(
            "User-Agent",
            &format!("claude-cli/{version} (external, cli)"),
        )
        .timeout(ANSWER)
        .send_string(&body.to_string());
    match answer {
        Ok(r) => {
            let mut text = String::new();
            let read = r.into_reader().take(64 * 1024).read_to_string(&mut text);
            match serde_json::from_str(&text) {
                Ok(v) if read.is_ok() => said(&v),
                _ => Said::Unclear("an answer that cannot be read".into()),
            }
        }
        Err(ureq::Error::Status(code, _)) => Said::Unclear(format!("HTTP {code}")),
        Err(ureq::Error::Transport(t)) => Said::Unclear(format!("no answer ({})", t.kind())),
    }
}

// ---- kept on disk ---------------------------------------------------------------------------

/// What is kept of the claims (`resets.json`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Kept {
    /// The one under way.
    pub now: Option<Claim>,
    /// Those nobody knows the end of: asked for again, each goes with the id it had.
    pub unsure: Vec<Claim>,
    /// The offers that came to nothing lately (`key`): nothing asks for them by itself until then (ms).
    pub out: BTreeMap<String, i64>,
}

impl Kept {
    fn file(paths: &Paths) -> PathBuf {
        paths.state.join("resets.json")
    }

    /// What the last service left. What it had sent may have gone through: numbers read from now on say.
    /// What it had not sent goes on, unless that was a while ago.
    pub fn load(paths: &Paths, now: i64) -> Kept {
        let mut k: Kept = crate::kept::read(paths, &Kept::file(paths)).unwrap_or_default();
        k.now = k.now.filter(|c| c.went() || now - c.asked_ms < WANTED_MS);
        if let Some(c) = &mut k.now {
            c.back_ms = now;
        }
        k
    }

    pub fn save(&self, paths: &Paths) -> Result<()> {
        crate::store::atomic_write(&Kept::file(paths), &json!(self))
    }

    /// The claim for this offer: the one nobody knows the end of when there is one, with its id.
    pub fn claim(&mut self, account: &str, g: &Grant, by: &str, u: &Usage, now: i64) -> Claim {
        let new = Claim::new(account, g, by, u, now);
        let same = |c: &Claim| c.account == new.account && c.grant == new.grant;
        let Some(i) = self.unsure.iter().position(same) else {
            return new;
        };
        let old = self.unsure.remove(i);
        Claim {
            request: old.request,
            left: old.left,
            sent: old.sent.min(1),
            back_ms: now,
            ..new
        }
    }

    /// The offers nothing asks for by itself now (`key`).
    pub fn left_out(&self, now: i64) -> Vec<String> {
        let out = self.out.iter().filter(|(_, until)| **until > now);
        let unsure = self.unsure.iter().map(|c| key(&c.account, &c.grant));
        out.map(|(k, _)| k.clone()).chain(unsure).collect()
    }

    /// Nothing asks for this one by itself before `until`.
    pub fn leave_out(&mut self, account: &str, grant: &str, until: i64) {
        self.out.insert(key(account, grant), until);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::{Resets, Window};

    const T: i64 = 1_798_000_000_000;

    fn iso(ms: i64) -> String {
        let t = chrono::DateTime::from_timestamp_millis(ms).unwrap();
        t.to_rfc3339()
    }

    fn weekly(left: u64) -> Grant {
        Grant {
            id: "g-1".into(),
            resets_left: left,
            resets_total: 2,
            usable_now: true,
            clears: vec!["seven_day".into(), "seven_day_overage_included".into()],
            ends_at: Some(iso(T + 2 * 86_400_000)),
            ..Default::default()
        }
    }

    /// The account's numbers, read at `at`: its week this full, and the offer.
    fn numbers(at: i64, week: f64, g: Option<Grant>) -> Usage {
        let window = |name: &str, percent| Window {
            name: name.into(),
            percent,
            resets_at: Some(iso(T + 86_400_000)),
            active: false,
            severity: None,
        };
        Usage {
            fetched_at: at,
            windows: vec![window("five_hour", 30.0), window("seven_day", week)],
            resets: Some(Resets {
                grants: g.into_iter().collect(),
                ..Default::default()
            }),
        }
    }

    fn asked(left: u64) -> Claim {
        let u = numbers(T - 1000, 100.0, Some(weekly(left)));
        Claim::new("pro", &weekly(left), "person", &u, T)
    }

    /// One that went once, at T + 1 s, and whose try ended a second later.
    fn unanswered(left: u64) -> Claim {
        let mut c = asked(left);
        c.goes(&numbers(T + 500, 100.0, Some(weekly(left))), T + 1000);
        assert_eq!(c.heard(Said::Unclear("HTTP 500".into()), T + 2000), None);
        c
    }

    fn over(why: &str) -> Step {
        Step::Over(why.into())
    }

    #[test]
    fn with_none_named_the_one_that_refills_what_is_full_is_used() {
        let offer = |id: &str, clears: &[&str], days: i64| Grant {
            id: id.into(),
            clears: clears.iter().map(|c| c.to_string()).collect(),
            ends_at: Some(iso(T + days * 86_400_000)),
            ..weekly(1)
        };
        let five = offer("five", &["five_hour"], 1);
        let (later, sooner) = (offer("b", &["seven_day"], 9), offer("a", &["seven_day"], 5));
        let pick = |week: f64, of: &[&Grant]| {
            let mut u = numbers(T, week, None);
            u.resets.as_mut().unwrap().grants = of.iter().map(|g| (*g).clone()).collect();
            first(&u, T).map(|g| g.id.clone())
        };
        let picked = |id: &str| Some(id.to_string());
        assert_eq!(pick(97.0, &[&five, &later, &sooner]), picked("a"));
        assert_eq!(pick(10.0, &[&later, &sooner, &five]), picked("five"));
        assert_eq!(pick(97.0, &[&five]), picked("five"));
        let none = Grant {
            id: String::new(),
            ..weekly(1)
        };
        assert_eq!(pick(97.0, &[&none, &weekly(0)]), None);
    }

    #[test]
    fn nothing_goes_but_on_numbers_of_the_moment() {
        let c = asked(1);
        let full = |at| numbers(at, 100.0, Some(weekly(1)));
        assert_eq!(c.next(None, T + 1000), Step::Read);
        let before = full(T - JUST_MS - 1);
        assert_eq!(c.next(Some(&before), T + 1000), Step::Read);
        assert_eq!(c.next(Some(&full(T - JUST_MS)), T + 1000), Step::Send);
        assert_eq!(c.next(Some(&full(T + 500)), T + 1000), Step::Send);
        // Nobody can say: nothing was used, and it is over.
        assert_eq!(c.next(None, T + UNREAD_MS), over("unread"));
    }

    #[test]
    fn what_cannot_be_used_or_would_be_wasted_is_not_asked_for() {
        let c = asked(1);
        let says = |change: &dyn Fn(&mut Grant), week: f64| {
            let mut g = weekly(1);
            change(&mut g);
            c.next(Some(&numbers(T, week, Some(g))), T + 1000)
        };
        assert_eq!(says(&|_| {}, 100.0), Step::Send);
        assert_eq!(says(&|_| {}, 91.0), Step::Send);
        // The week began again meanwhile.
        assert_eq!(says(&|_| {}, 3.0), over("refilled"));
        assert_eq!(says(&|g| g.paused = true, 100.0), over("paused"));
        assert_eq!(says(&|g| g.resets_left = 0, 100.0), over("used"));
        assert_eq!(says(&|g| g.ends_at = Some(iso(T)), 100.0), over("ended"));
        assert_eq!(says(&|g| g.usable_now = false, 100.0), over("not_now"));
        // Kept for a limit, and none is reached.
        let kept = |g: &mut Grant| (g.usable_now, g.use_requires_limit) = (false, true);
        assert_eq!(says(&kept, 100.0), over("not_now"));
        assert_eq!(says(&|g| g.id = "g-2".into(), 100.0), over("gone"));
        // The account is at another limit than the one it refills: only one about to be lost is used.
        let five = Grant {
            clears: vec!["five_hour".into()],
            ..weekly(1)
        };
        for (week, by, step) in [
            (80.0, "person", Step::Send),
            (100.0, "person", over("other_limit")),
            (100.0, crate::engine::WOULD_BE_LOST, Step::Send),
        ] {
            let u = numbers(T, week, Some(five.clone()));
            let c = Claim::new("pro", &five, by, &u, T);
            assert_eq!(c.next(Some(&u), T + 1000), step, "{week} {by}");
        }
        let mut cooling = numbers(T, 100.0, Some(weekly(1)));
        cooling.resets.as_mut().unwrap().cooldown_until = Some(iso(T + 60_000));
        assert_eq!(c.next(Some(&cooling), T + 1000), over("cooldown"));
        // A window whose reset has passed holds nothing.
        let mut passed = numbers(T, 100.0, Some(weekly(1)));
        passed.windows[1].resets_at = Some(iso(T));
        assert_eq!(c.next(Some(&passed), T + 1000), over("refilled"));
    }

    #[test]
    fn a_first_answer_says_all() {
        let hears = |said: Said| {
            let mut c = asked(1);
            c.goes(&numbers(T, 100.0, Some(weekly(1))), T);
            c.heard(said, T + 1000)
        };
        assert_eq!(hears(Said::Used), Some(Step::Used));
        assert_eq!(
            hears(Said::NotSent("signed_out".into())),
            Some(over("signed_out"))
        );
        assert_eq!(hears(Said::Unclear("HTTP 503".into())), None);
    }

    /// Refused the first time, although its numbers had it: another computer may have used it since. The
    /// account's numbers say so, at once or a moment later; nothing goes again either way.
    #[test]
    fn a_first_refusal_is_settled_by_the_numbers() {
        for (said, why) in [
            (Said::Already, "already_used"),
            (Said::Refused("cooldown".into()), "cooldown"),
            (Said::Refused("not_limited".into()), "not_limited"),
            (Said::Refused("ineligible".into()), "ineligible"),
        ] {
            let mut c = asked(1);
            c.goes(&numbers(T, 100.0, Some(weekly(1))), T);
            assert_eq!(c.heard(said, T + 1000), None);
            let (at, later) = (T + 2000, T + 1000 + AGAIN_MS[0]);
            let read = |t, week, left| numbers(t, week, Some(weekly(left)));
            // Numbers of before the answer say nothing.
            assert_eq!(c.next(Some(&read(T + 500, 100.0, 1)), at), Step::Read);
            assert_eq!(c.next(Some(&read(at, 0.0, 0)), at), Step::Used, "{why}");
            assert_eq!(c.next(Some(&read(at, 100.0, 1)), at), Step::Wait);
            assert_eq!(c.next(Some(&read(later, 0.0, 0)), later), Step::Used);
            assert_eq!(c.next(Some(&read(later, 100.0, 1)), later), over(why));
            // Nobody can read the account: nothing of this one is in doubt.
            assert_eq!(c.next(None, later), Step::Read);
            assert_eq!(c.next(None, T + 1000 + UNREAD_MS), over(why));
        }
    }

    /// The answer is lost: the numbers say whether the reset was used, and nothing goes before they do.
    #[test]
    fn after_a_lost_answer_the_numbers_decide() {
        let c = unanswered(2);
        let (at, later) = (T + 3000, T + 2000 + AGAIN_MS[0]);
        let read = |t, week, left| numbers(t, week, Some(weekly(left)));
        // Numbers of before it went say nothing.
        assert_eq!(c.next(Some(&read(T + 1500, 100.0, 2)), at), Step::Read);
        // One less: it went through.
        assert_eq!(c.next(Some(&read(at, 0.0, 1)), at), Step::Used);
        assert_eq!(c.next(Some(&read(at, 100.0, 1)), at), Step::Used);
        // As many: it goes again, later, on numbers of then.
        assert_eq!(c.next(Some(&read(at, 100.0, 2)), at), Step::Wait);
        assert_eq!(c.next(Some(&read(at, 100.0, 2)), later), Step::Read);
        assert_eq!(c.next(Some(&read(later, 100.0, 2)), later), Step::Send);
        assert_eq!(c.next(Some(&read(later, 0.0, 1)), later), Step::Used);
        // Listed no more: what it refills says it.
        assert_eq!(c.next(Some(&numbers(at, 1.0, None)), at), Step::Used);
        assert_eq!(
            c.next(Some(&numbers(later, 100.0, None)), later),
            over("gone")
        );
        // Nobody can read the account: it is not asked for again, for as long as it takes.
        assert_eq!(c.next(None, later), Step::Read);
        assert_eq!(c.next(None, T + 2000 + LOST_MS), over("unsure"));
    }

    #[test]
    fn sent_again_it_is_the_same_request_and_uses_one_reset() {
        let mut c = unanswered(2);
        let first = c.request.clone();
        let later = c.next_ms;
        c.goes(&numbers(later, 100.0, Some(weekly(2))), later);
        assert_eq!((&c.request, c.sent, c.left), (&first, 2, 2));
        // « Already used »: the first time went through.
        assert_eq!(c.clone().heard(Said::Already, later + 1), Some(Step::Used));
        // Refused this time: the first one may be why.
        for why in ["cooldown", "not_limited", "ineligible"] {
            let mut c = c.clone();
            assert_eq!(c.heard(Said::Refused(why.into()), later + 1), None);
            let at = c.next_ms;
            let read = |left| numbers(at, 100.0, Some(weekly(left)));
            assert_eq!(c.next(Some(&read(1)), at), Step::Used, "{why}");
            assert_eq!(c.next(Some(&read(2)), at), over(why), "{why}");
        }
        // It could not leave this time: the first one still counts.
        let mut kept = c.clone();
        assert_eq!(kept.heard(Said::NotSent("unread".into()), later + 1), None);
        assert_eq!(kept.sent, 1);
        // Later each time, and not for ever.
        for wait in [AGAIN_MS[1], AGAIN_MS[2]] {
            let now = c.next_ms + 1;
            assert_eq!(c.heard(Said::Unclear("HTTP 500".into()), now), None);
            assert_eq!(c.next_ms, now + wait);
            let at = c.next_ms;
            let u = numbers(at, 100.0, Some(weekly(2)));
            assert_eq!(c.next(Some(&u), at), Step::Send);
            c.goes(&u, at);
        }
        assert_eq!(c.heard(Said::Unclear("HTTP 500".into()), T), None);
        let at = c.next_ms;
        let u = numbers(at, 100.0, Some(weekly(2)));
        assert_eq!(c.next(Some(&u), at), over("unsure"));
        assert_eq!(c.request, first);
    }

    /// What Claude Code takes for an answer (2.1.352, tools/claude-lab).
    #[test]
    fn an_answer_is_read_as_claude_code_reads_it() {
        let says = |v: Value| said(&v);
        assert_eq!(says(json!({"result": "reset"})), Said::Used);
        assert_eq!(says(json!({"result": "already_used"})), Said::Already);
        for why in ["not_limited", "ineligible", "cooldown"] {
            let all = json!({"result": why, "reason": "no_grant"});
            assert_eq!(says(all), Said::Refused(why.into()));
        }
        for other in [
            json!({"result": "unavailable"}),
            json!({"result": "error"}),
            json!({"result": "rate_limited"}),
            json!({"result": "auth_error"}),
            json!({"result": "a word to come"}),
            json!({"reset": true}),
            json!({}),
            json!([]),
        ] {
            assert!(matches!(says(other.clone()), Said::Unclear(_)), "{other}");
        }
    }

    #[test]
    fn the_request_is_the_one_claude_code_sends() {
        let c = asked(1);
        let (url, body) = request("11111111-1111-4111-9111-111111111111", &c);
        assert_eq!(url, "https://api.anthropic.com/api/organizations/11111111-1111-4111-9111-111111111111/reset_rate_limits");
        assert_eq!(
            body,
            json!({"program": "cedar_ember", "grant_id": "g-1", "request_id": c.request})
        );
        // A random UUID (version 4), another one for each claim.
        let shape = |s: &str| -> String {
            let one = |c: char| if c.is_ascii_hexdigit() { 'x' } else { c };
            s.chars().map(one).collect()
        };
        assert_eq!(shape(&c.request), "xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx");
        assert_eq!((&c.request[14..15], &c.request[19..20]), ("4", "a"));
        assert_ne!(c.request, asked(1).request);
    }

    #[test]
    fn a_restart_takes_a_claim_up_where_it_was() {
        let root = std::env::temp_dir().join(format!("bascule-resets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let mut paths = Paths::from_env();
        paths.state = root.clone();
        let load = |k: &Kept, now| {
            k.save(&paths).unwrap();
            Kept::load(&paths, now)
        };
        assert_eq!(Kept::load(&paths, T), Kept::default());
        // Sent, and the service was killed before the answer: the numbers of now decide, the id stays.
        let mut sent = asked(1);
        sent.goes(&numbers(T, 100.0, Some(weekly(1))), T);
        let k = Kept {
            now: Some(sent.clone()),
            ..Default::default()
        };
        let day = T + 86_000_000;
        let c = load(&k, day).now.unwrap();
        assert_eq!((c.request.clone(), c.sent), (sent.request.clone(), 1));
        let before = numbers(day - 1, 100.0, Some(weekly(1)));
        assert_eq!(c.next(Some(&before), day), Step::Read);
        let used = numbers(day, 0.0, Some(weekly(0)));
        assert_eq!(c.next(Some(&used), day), Step::Used);
        // Not sent yet: it goes on, on numbers of now; not a while later.
        let k = Kept {
            now: Some(asked(1)),
            ..Default::default()
        };
        let c = load(&k, T + 60_000).now.unwrap();
        assert_eq!(c.next(Some(&before), T + 60_000), Step::Send);
        assert_eq!(load(&k, T + WANTED_MS).now, None);
        // A file that cannot be read is set aside.
        std::fs::write(Kept::file(&paths), "{").unwrap();
        assert_eq!(Kept::load(&paths, T), Kept::default());
        assert!(root.join("resets.json.bad").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Nobody knows whether it was used, and the person asks for the same offer once more: the same
    /// request goes, as from an open Claude Code.
    #[test]
    fn an_offer_in_doubt_is_asked_for_with_the_id_it_had() {
        let old = unanswered(2);
        let mut k = Kept {
            unsure: vec![old.clone()],
            ..Default::default()
        };
        k.leave_out("perso", "g-9", T + 10);
        assert_eq!(k.left_out(T), ["perso g-9", "pro g-1"]);
        assert_eq!(k.left_out(T + 10), ["pro g-1"]);
        let u = numbers(T + 9000, 100.0, Some(weekly(2)));
        let other = k.claim("perso", &weekly(2), "person", &u, T + 9000);
        assert!(other.request != old.request && !other.went());
        let c = k.claim("pro", &weekly(2), "person", &u, T + 9000);
        assert_eq!((c.request, c.sent, c.left), (old.request, 1, 2));
        assert!(k.unsure.is_empty());
    }

    #[test]
    fn nothing_is_used_by_itself_unless_the_setting_says_so() {
        let mode = |word: &str| {
            Mode::of(&Settings {
                use_resets: word.into(),
                ..Default::default()
            })
        };
        assert_eq!(Mode::of(&Settings::default()), Mode::Never);
        assert_eq!(mode("none_left"), Mode::NoneLeft);
        assert_eq!(mode("at_limit"), Mode::AtLimit);
        for other in ["ask", "", "always", "AT_LIMIT"] {
            assert_eq!(mode(other), Mode::Never, "{other}");
        }
    }
}
