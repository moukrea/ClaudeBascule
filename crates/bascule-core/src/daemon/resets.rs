//! The resets Anthropic offers, used: on the person's word, or by itself as they set it. What is used by
//! itself is the engine's choice, the life of a claim is `crate::resets`'s; this reads the numbers it
//! asks for, sends it, and says what came of it.

use super::strings::{tr, when};
use super::Daemon;
use crate::engine::{self, Refill};
use crate::observe::now_ms;
use crate::paths::Paths;
use crate::resets::{first, fullest, key, Claim, Kept, Mode, Said, Step};
use crate::sync::Mutex;
use crate::usage::{Grant, Usage};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

/// How often an account is read for a claim: at first, then for as long as it takes.
const READ_MS: i64 = 10_000;
const READ_LATER_MS: i64 = 60_000;
/// The sessions wait this long for a reset rather than go to another account.
const HOLDS_MS: i64 = 60_000;
/// Once one was used, numbers that do not show it yet are of before, for this long.
const LATE_MS: i64 = 120_000;
/// An offer that came to nothing is not tried again by itself for this long: for a reason that can pass
/// (its quotas could not be read, another reset was just used), and when Anthropic does not have it any more.
const PASSES_MS: i64 = 5 * 60_000;
const LEFT_OUT_MS: i64 = 6 * 3_600_000;

type Heard = Arc<Mutex<Option<(String, Said)>>>;

#[derive(Default)]
pub(super) struct Claims {
    /// As on the disk (`resets.json`).
    pub kept: Kept,
    /// The answer to the request that is out, with its id.
    heard: Heard,
    out: bool,
    /// When the account was last read for a claim.
    read_ms: i64,
    /// The last one that went through, and when.
    pub used: Option<(Claim, i64)>,
}

impl Claims {
    /// What the last service left under way goes on.
    pub fn load(paths: &Paths) -> Claims {
        Claims {
            kept: Kept::load(paths, now_ms()),
            ..Default::default()
        }
    }
}

/// The thread that asks always answers: what stopped it says nothing of the reset.
struct Answer {
    heard: Heard,
    request: String,
    said: Option<Said>,
}

impl Answer {
    fn give(mut self, said: Said) {
        self.said = Some(said);
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        let none = || Said::Unclear("the request stopped on an error of its own".into());
        let said = self.said.take().unwrap_or_else(none);
        *self.heard.lock().unwrap() = Some((std::mem::take(&mut self.request), said));
    }
}

/// What an offer that would help is: whose, which one, until when.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Offered {
    pub account: String,
    pub grant: String,
    pub ends: Option<i64>,
}

fn by_itself(by: &str) -> bool {
    matches!(
        by,
        engine::AT_LIMIT | engine::NONE_LEFT | engine::WOULD_BE_LOST
    )
}

impl Daemon {
    /// The person uses an offered reset (`by`: from the window or the command line, or with a
    /// notification's button), the one named or the first that serves there.
    pub(super) fn use_reset(&mut self, name: &str, grant: Option<&str>, by: &str) -> Result<Value> {
        ensure!(!self.observe_only, "it only observes: no reset is used");
        ensure!(
            self.claims.kept.now.is_none(),
            "a reset is being used already"
        );
        ensure!(
            !self.updating(),
            "an update is being installed: try again in a minute"
        );
        let now = now_ms();
        ensure!(
            self.list.by_name(name).is_some(),
            "unknown account '{name}'"
        );
        ensure!(!self.no_plan(name), "reset: no_plan");
        let u = self.usage_of(name).cloned();
        let u = u.context("reset: the account's quotas are not known yet")?;
        let named = |g: &&Grant| Some(g.id.as_str()) == grant;
        let of = u.resets.iter().flat_map(|r| &r.grants);
        let g = match grant {
            Some(_) => of.into_iter().find(named),
            None => first(&u, now),
        };
        let Some(g) = g.filter(|g| !g.id.is_empty()) else {
            bail!("reset: gone")
        };
        if let Some(why) = g.barred(now) {
            bail!("reset: {why}");
        }
        // A notification can be answered hours later: only while it is true.
        let still = |o: &Offered| o.account == name && o.grant == g.id;
        if by == "notice" && !self.offered().iter().any(still) {
            let c = Claim::new(name, g, by, &u, now);
            self.reset_not_used(&c, "refilled");
            return Ok(json!({"started": false}));
        }
        // Nothing goes but on numbers of now, which Anthropic refuses for a while.
        ensure!(!self.read_held(name), "reset: unread");
        let claim = self.claims.kept.claim(name, g, by, &u, now);
        self.start_claim(claim)?;
        Ok(json!({"started": true}))
    }

    /// Use the reset the engine chose. Whether its claim could begin: else that offer is left out for a
    /// while.
    pub(super) fn use_by_itself(&mut self, r: &Refill) -> bool {
        let now = now_ms();
        let u = self.usage_of(&r.account).cloned().unwrap_or_default();
        let mut of = u.resets.iter().flat_map(|x| &x.grants);
        let g = of.find(|g| g.id == r.grant);
        let begun = !self.read_held(&r.account)
            && g.is_some_and(|g| {
                let claim = self.claims.kept.claim(&r.account, g, r.why, &u, now);
                self.start_claim(claim).is_ok()
            });
        if !begun {
            let kept = &mut self.claims.kept;
            kept.leave_out(&r.account, &r.grant, now + PASSES_MS);
        }
        begun
    }

    /// What is asked is on the disk before anything else.
    fn start_claim(&mut self, c: Claim) -> Result<()> {
        let said = json!({"account": c.account, "by": c.by, "clears": c.clears, "full": c.full,
            "request": c.request});
        self.claims.kept.now = Some(c);
        if let Err(e) = self.claims.kept.save(&self.paths) {
            self.claims.kept.now = None;
            return Err(e);
        }
        self.claims.read_ms = 0;
        self.event("reset.asked", said);
        Ok(())
    }

    fn save_claims(&mut self) {
        if let Err(e) = self.claims.kept.save(&self.paths) {
            let error = format!("{e:#}");
            if self.said.first("resets.json", &error, 0) {
                self.event("error", json!({"where": "resets.json", "error": error}));
            }
        }
    }

    /// At each turn: the answer that came, then what the claim under way needs.
    pub(super) fn claims_tick(&mut self) {
        let now = now_ms();
        let heard = self.claims.heard.lock().unwrap().take();
        if let Some((id, said)) = heard {
            self.claims.out = false;
            let c = self.claims.kept.now.as_mut();
            if let Some(c) = c.filter(|c| c.request == id) {
                let step = c.heard(said, now);
                let (name, error) = (c.account.clone(), c.error.clone().or(c.refused.clone()));
                let unclear = c.error.is_some() || c.sent > 1;
                match step {
                    Some(step) => return self.claim_ends(step),
                    None => {
                        if unclear {
                            let said = json!({"account": name, "error": error});
                            self.event("reset.unclear", said);
                        }
                        self.claims.read_ms = 0;
                        self.save_claims();
                    }
                }
            }
        }
        // Nothing begins that the end of the service would cut: the next one goes on with it.
        if self.claims.out || self.updating() || crate::stop::asked() {
            return;
        }
        let Some(c) = self.claims.kept.now.clone() else {
            return self.look_at_doubts(now);
        };
        let u = self.usage_of(&c.account).cloned();
        match c.next(u.as_ref(), now) {
            Step::Wait => {}
            Step::Read => self.read_for_claim(&c, now),
            // It would be lost: nobody can use what it refills.
            Step::Send if self.no_plan(&c.account) => {
                self.claim_ends(Step::Over("no_plan".into()));
            }
            Step::Send => self.send_claim(&u.unwrap_or_default(), now),
            step => self.claim_ends(step),
        }
    }

    fn read_for_claim(&mut self, c: &Claim, now: i64) {
        let long = now - c.asked_ms.max(c.back_ms) > READ_LATER_MS;
        let every = if long { READ_LATER_MS } else { READ_MS };
        let name = &c.account;
        if now - self.claims.read_ms < every || self.read_held(name) || self.reader.reading(name) {
            return;
        }
        self.claims.read_ms = now;
        self.read_at.remove(name);
        self.read_within(name, Duration::ZERO);
    }

    /// Off it goes, once the disk says so. The service does not end before the answer.
    fn send_claim(&mut self, u: &Usage, now: i64) {
        let Some(c) = self.claims.kept.now.as_mut() else {
            return;
        };
        let before = c.clone();
        c.goes(u, now);
        let c = c.clone();
        if self.claims.kept.save(&self.paths).is_err() {
            self.claims.kept.now = Some(before);
            return self.claim_ends(Step::Over("disk".into()));
        }
        self.claims.out = true;
        let (paths, list) = (self.paths.clone(), self.list.clone());
        let answer = Answer {
            heard: self.claims.heard.clone(),
            request: c.request.clone(),
            said: None,
        };
        let claim = self.hands.claim.clone();
        (self.hands.run)(Box::new(move || {
            let _until_it_is_known = crate::stop::hold();
            answer.give(claim(&paths, &list, &c));
        }));
    }

    fn claim_ends(&mut self, step: Step) {
        let Some(c) = self.claims.kept.now.take() else {
            return;
        };
        match step {
            Step::Used => self.reset_used(c),
            Step::Over(why) => {
                let lasts = [
                    "already_used",
                    "ineligible",
                    "gone",
                    "used",
                    "ended",
                    "paused",
                ];
                let lasts = lasts.contains(&why.as_str());
                let out = if lasts { LEFT_OUT_MS } else { PASSES_MS };
                let until = now_ms() + out;
                self.claims.kept.leave_out(&c.account, &c.grant, until);
                self.reset_not_used(&c, &why);
                if why == "unsure" {
                    self.claims.kept.unsure.push(c);
                }
            }
            _ => self.claims.kept.now = Some(c),
        }
        let now = now_ms();
        self.claims.kept.out.retain(|_, until| *until > now);
        self.save_claims();
        self.rules.look_again = true;
    }

    /// The account has room again, before its next read says so: Anthropic takes its requests from the
    /// moment it says that the reset was used.
    fn reset_used(&mut self, c: Claim) {
        let now = now_ms();
        let its = Grant {
            clears: c.clears.clone(),
            ..Default::default()
        };
        let mut left = 0;
        if let Some(u) = self
            .accounts
            .get_mut(&c.account)
            .and_then(|v| v.usage.as_mut())
        {
            for w in u.windows.iter_mut().filter(|w| its.refills(&w.name)) {
                w.percent = 0.0;
                w.active = false;
            }
            let of = u.resets.iter_mut().flat_map(|r| &mut r.grants);
            for g in of.filter(|g| g.id == c.grant) {
                g.resets_left = g.resets_left.min(c.left.saturating_sub(1));
            }
            let all = u.resets.iter().flat_map(|r| &r.grants);
            left = all.map(|g| g.resets_left).sum();
            u.fetched_at = now;
        }
        if let Some(e) = self.exhausted.get_mut(&c.account) {
            e.keep(|w, m| (!its.refills(w)).then_some(m.until_ms));
        }
        self.exhausted.retain(|_, e| !e.ends.is_empty());
        // The window is the same until its day: close to its limit once more, that is news again.
        let near = format!("near {} ", c.account);
        self.said.forget_all(|k| k.starts_with(&near));
        // That the account is back is what this says.
        self.said.forget("nowhere all");
        self.read_at.remove(&c.account);
        self.event(
            "reset.used",
            json!({"account": c.account, "by": c.by, "clears": c.clears, "left": left, "tries": c.sent,
                "refused": c.refused}),
        );
        if c.by != "person" {
            self.tell_reset_used(&c, left);
        }
        self.claims.used = Some((c, now));
    }

    /// Nothing was used, or nobody knows. The person who asked in the window reads it there.
    fn reset_not_used(&mut self, c: &Claim, why: &str) {
        self.event(
            "reset.failed",
            json!({"account": c.account, "by": c.by, "clears": c.clears, "why": why, "error": c.error}),
        );
        if c.by == "notice" || (why == "unsure" && by_itself(&c.by)) {
            self.tell_reset_not_used(c, why);
        }
    }

    /// The claims nobody knew the end of: the account's numbers may say it since.
    fn look_at_doubts(&mut self, now: i64) {
        let mut over = vec![];
        for (i, c) in self.claims.kept.unsure.iter().enumerate() {
            let u = self.usage_of(&c.account);
            let Some(u) = u.filter(|u| u.fetched_at > c.back_ms) else {
                continue;
            };
            let open = c.offer(u).is_some_and(|g| g.barred(now).is_none());
            if c.went_through(u, now) || !open {
                over.push((i, c.went_through(u, now)));
            }
        }
        for (i, used) in over.iter().rev() {
            let c = self.claims.kept.unsure.remove(*i);
            if *used {
                let said =
                    json!({"account": c.account, "by": c.by, "clears": c.clears, "late": true});
                self.event("reset.used", said);
            }
        }
        if !over.is_empty() {
            self.save_claims();
        }
    }

    /// Numbers of an account whose reset was just used that do not show it: of before, and read again
    /// in a moment.
    pub(super) fn of_before(&self, name: &str, u: &Usage) -> bool {
        self.claims.used.as_ref().is_some_and(|(c, at)| {
            let its = Grant {
                clears: c.clears.clone(),
                ..Default::default()
            };
            let now = now_ms();
            c.account == name && now - at < LATE_MS && fullest(u, &its, now) > c.full / 2.0
        })
    }

    /// Whether a reset gave the account room after a session stopped there: Claude Code does not know,
    /// and does not continue that session by itself.
    pub(super) fn refilled_since(&self, account: &str, at_ms: i64) -> bool {
        let used = self.claims.used.as_ref();
        used.is_some_and(|(c, at)| c.account == account && *at > at_ms)
    }

    /// The account whose reset is being used, when the sessions of the one in use wait for it rather
    /// than go elsewhere: for a moment, while nothing went wrong.
    pub(super) fn refilling(&self, active: &str) -> Option<String> {
        let c = self.claims.kept.now.as_ref()?;
        let for_them = c.account == active || matches!(&c.by[..], engine::NONE_LEFT);
        let well = c.sent <= 1 && c.error.is_none() && now_ms() - c.asked_ms < HOLDS_MS;
        (for_them && well).then(|| c.account.clone())
    }

    /// What may be used by itself now: nothing while one is being used, or an update is installed.
    pub(super) fn use_mode(&self) -> Mode {
        if self.claims.kept.now.is_some() || self.updating() {
            Mode::Never
        } else {
            Mode::of(&self.settings)
        }
    }

    /// Whether Claude Bascule uses this offer by itself once the sessions need it.
    pub(super) fn uses_alone(&self, o: &Offered) -> bool {
        let out = || self.claims.kept.left_out(now_ms());
        let may = self.can_auto() && self.settings.switch_on_limit;
        let set = may && Mode::of(&self.settings) != Mode::Never;
        set && !out().contains(&key(&o.account, &o.grant))
    }

    /// A reset under way on an account, or one nobody knows the end of, for its card.
    pub(super) fn claim_view(&self, name: &str) -> Option<Value> {
        let kept = &self.claims.kept;
        let now = kept.now.as_ref().filter(|c| c.account == name);
        let doubt = kept.unsure.iter().rfind(|c| c.account == name);
        let c = now.or(doubt)?;
        Some(json!({
            "running": now.is_some(),
            // It went, and what came of it is being found out.
            "checking": c.error.is_some() || c.refused.is_some(),
            "next_ms": c.next_ms,
        }))
    }

    // ---- what is told ---------------------------------------------------------------------------

    /// What a reset refills, in words.
    fn refilled_words(&self, lang: &str, clears: &[String]) -> String {
        let word = |c: &String| match c.as_str() {
            "five_hour" => Some(tr(lang, "clears_five_hour")),
            "seven_day" => Some(tr(lang, "clears_seven_day")),
            crate::usage::MODELS_WEEK => Some(tr(lang, "clears_models")),
            _ => None,
        };
        let all: Vec<String> = clears.iter().filter_map(word).collect();
        if all.is_empty() {
            return String::new();
        }
        tr(lang, "reset_refilled").replace("{w}", &all.join(", "))
    }

    fn tell_reset_used(&mut self, c: &Claim, left: u64) {
        let lang = self.lang();
        let title = tr(&lang, "reset_used_title").replace("{a}", &self.label(&c.account));
        let why = match &c.by[..] {
            engine::NONE_LEFT => tr(&lang, "reset_why_none_left"),
            engine::AT_LIMIT => tr(&lang, "reset_why_limit"),
            engine::WOULD_BE_LOST => tr(&lang, "reset_why_ending"),
            _ => String::new(),
        };
        let left = match left {
            0 => tr(&lang, "resets_left_none"),
            1 => tr(&lang, "resets_left_one"),
            n => tr(&lang, "resets_left_other").replace("{n}", &n.to_string()),
        };
        let words = [why, self.refilled_words(&lang, &c.clears), left];
        self.notify(&title, &super::notices::sentences(&words), true);
    }

    fn tell_reset_not_used(&mut self, c: &Claim, why: &str) {
        let lang = self.lang();
        let title = match why {
            "unsure" => tr(&lang, "reset_unsure_title"),
            _ => tr(&lang, "reset_kept_title"),
        };
        let title = title.replace("{a}", &self.label(&c.account));
        let body = match why {
            "unsure" => tr(&lang, "reset_unsure_body"),
            "refilled" | "not_limited" => tr(&lang, "reset_kept_refilled"),
            "unread" => tr(&lang, "reset_kept_unread"),
            _ => tr(&lang, "reset_kept_body"),
        };
        self.notify_you(&title, &body, true);
    }

    /// An offer in a sentence: whose, until when, and who uses it, or where (`button`: here).
    pub(super) fn offered_words(&self, lang: &str, o: &Offered, button: bool) -> String {
        let of = match o.ends {
            Some(t) => tr(lang, "offered_until").replace("{t}", &when(lang, t)),
            None => tr(lang, "offered"),
        };
        let of = of.replace("{a}", &self.label(&o.account));
        // Only Linux's notifications take a click here.
        let how = match self.uses_alone(o) {
            true => tr(lang, "offered_alone"),
            false if button && cfg!(target_os = "linux") => String::new(),
            false => tr(lang, "offered_where"),
        };
        super::notices::sentences(&[of, how])
    }
}

#[cfg(test)]
impl Claims {
    /// The account is read again as soon as a claim asks for it.
    pub fn hurry(&mut self) {
        self.read_ms = 0;
    }
}
