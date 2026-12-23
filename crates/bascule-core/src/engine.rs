//! Decisions, as pure functions (no I/O): what holds the sessions on an account, which account they
//! go on with, which one comes back first, and how soon the account in use is read again. See
//! docs/internals.md, "Switching rules".

use crate::config::Settings;
use crate::usage::{Usage, Window};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Windows shared by every model. Model-scoped windows are named `model:<display name>`, and a limit
/// of a kind this version does not know `limit:<kind>` (`usage::parse`).
pub const GLOBAL_WINDOWS: [&str; 2] = ["five_hour", "seven_day"];

/// A window at this level is at its wall.
const WALL: f64 = 100.0;
/// This close to its wall (points), the account in use is left for any that has clearly more room.
const NEAR_WALL: f64 = 2.0;
/// Clearly more room: a switch made before a limit gains at least this many points, or the next one
/// brings the sessions back.
const GAIN: f64 = 3.0;
/// Every session follows the ones of one model to an account where it lasts this long (minutes of
/// steady work).
const WORTH: f64 = 30.0;
/// An account that lasts this long (minutes of steady work) is worth a switch by itself…
const LASTS: f64 = 180.0;
/// …and goes before the others when its week ends within this: what is left of it is lost then.
const SOON_MS: i64 = 3 * 24 * 3_600_000;
const HOUR_MS: i64 = 3_600_000;

/// How far the numbers of an account can be trusted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Trust {
    /// None: whether it has room is only known once the sessions are there.
    #[default]
    Unknown,
    /// The last good ones, from a while ago.
    Old,
    /// Read lately.
    Fresh,
}

/// How far to trust numbers read at `usage.fetched_at`. `doubtful`: its last read failed for a reason
/// of its own (its token was not renewed, or was refused).
pub fn trust(
    usage: Option<&Usage>,
    subscription: Option<&str>,
    doubtful: bool,
    now: i64,
    fresh_ms: i64,
) -> Trust {
    let Some(u) = usage else {
        return Trust::Unknown;
    };
    // An account billed by use has no window at all: that is not room.
    if u.windows.is_empty() && !matches!(subscription, Some("pro" | "max")) {
        return Trust::Unknown;
    }
    if !doubtful && now - u.fetched_at <= fresh_ms {
        Trust::Fresh
    } else {
        Trust::Old
    }
}

/// An account as the choice sees it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Candidate {
    pub name: String,
    /// Its sign-in rests in the vault and can be used, and it is in the rotation.
    pub available: bool,
    pub usage: Option<Usage>,
    pub trust: Trust,
    /// How many times a Pro's its plan is (`plan_size`).
    pub size: f64,
    /// When its Claude Code sign-in ends (ms).
    pub ends: Option<i64>,
}

/// A window a limit was met on: until when, and when that was learnt (ms).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct Mark {
    pub until_ms: i64,
    pub at_ms: i64,
}

/// The windows of an account a limit was met on, each until it comes back.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Exhausted {
    /// Their names, and when the last of them comes back (ms).
    pub windows: Vec<String>,
    pub until_ms: i64,
    pub ends: BTreeMap<String, Mark>,
}

pub type ExhaustedMap = BTreeMap<String, Exhausted>;

impl Exhausted {
    pub fn mark(&mut self, window: &str, until_ms: i64, now: i64) {
        let until_ms = self
            .ends
            .get(window)
            .map_or(until_ms, |m| m.until_ms.max(until_ms));
        self.ends.insert(
            window.to_string(),
            Mark {
                until_ms,
                at_ms: now,
            },
        );
        self.sum_up();
    }

    /// Keep the marks `keep` says, with the end it gives.
    pub fn keep(&mut self, keep: impl Fn(&str, &Mark) -> Option<i64>) {
        self.ends.retain(|w, m| match keep(w, m) {
            Some(until) => {
                m.until_ms = until;
                true
            }
            None => false,
        });
        self.sum_up();
    }

    fn sum_up(&mut self) {
        self.windows = self.ends.keys().cloned().collect();
        self.until_ms = self.ends.values().map(|m| m.until_ms).max().unwrap_or(0);
    }
}

fn is_global(w: &str) -> bool {
    GLOBAL_WINDOWS.contains(&w)
}

/// The model a model-scoped window concerns, lowercase: `model:Fable` → `fable`,
/// `seven_day_opus` → `opus`, `seven_day_sonnet` → `sonnet`; None for the others.
pub fn window_model(w: &str) -> Option<String> {
    if let Some(m) = w.strip_prefix("model:") {
        return Some(m.to_lowercase());
    }
    match w {
        "seven_day_opus" => Some("opus".into()),
        "seven_day_sonnet" => Some("sonnet".into()),
        _ => None,
    }
}

/// Whether one of these models (ids such as `claude-fable-5-2`, or a refusal's words, « You've hit
/// your Fable limit ») falls in this window. The usage API names a model as people do (`Fable`, maybe
/// `Opus 5.5`): letters and digits are compared.
pub fn window_in_use(w: &str, models: &[String]) -> bool {
    let plain = |s: &str| -> String {
        s.chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect()
    };
    match window_model(w) {
        None => true,
        Some(m) => {
            let m = plain(&m);
            models.iter().any(|id| plain(id).contains(&m))
        }
    }
}

/// Settings key of a window for per-window thresholds.
pub fn threshold_key(w: &str) -> &str {
    if window_model(w).is_some() {
        "model"
    } else {
        w
    }
}

/// Windows at their wall (100 %), with their reset time in ms when known; from 98 % on, one that a refusal
/// `named`: the usage API lags behind the last points when several computers use them.
pub fn at_wall(usage: &Usage, named: impl Fn(&str) -> bool) -> Vec<(String, Option<i64>)> {
    let late = |w: &Window| w.percent >= WALL - NEAR_WALL && named(&w.name);
    usage
        .windows
        .iter()
        .filter(|w| w.percent >= WALL || late(w))
        .map(|w| (w.name.clone(), reset_of(w)))
        .collect()
}

pub fn parse_ms(iso: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(iso)
        .ok()
        .map(|t| t.timestamp_millis())
}

fn reset_of(w: &Window) -> Option<i64> {
    w.resets_at.as_deref().and_then(parse_ms)
}

/// The window a limit names (`five_hour`, `seven_day`; `seven_day_opus` and `seven_day_sonnet` from a
/// proxy's header), for an account whose own numbers cannot be had; anything else counts as the week.
pub fn window_of_claim(claim: Option<&str>) -> &str {
    match claim {
        Some(w @ ("five_hour" | "seven_day" | "seven_day_opus" | "seven_day_sonnet")) => w,
        _ => "seven_day",
    }
}

/// How many times a Pro's an account's plan is, from the names Anthropic gives it (`rateLimitTier`,
/// such as `default_claude_max_20x`, and `subscriptionType`).
pub fn plan_size(tier: Option<&str>, subscription: Option<&str>) -> f64 {
    tier.and_then(|t| t.rsplit('_').next())
        .and_then(|n| n.strip_suffix('x'))
        .and_then(|n| n.parse::<f64>().ok())
        .filter(|n| (1.0..=1000.0).contains(n))
        .unwrap_or(if subscription == Some("max") {
            5.0
        } else {
            1.0
        })
}

/// How long a window lasts (minutes), and how many points a minute of steady work of a few sessions
/// takes from it on a plan of this size. A rough measure, the same for every account: only the order
/// it gives matters. A larger plan has its five hours as large as its name says, its week less so.
fn pace(w: &str, size: f64) -> (f64, f64) {
    let size = size.max(1.0);
    if w == "five_hour" {
        (300.0, 1.2 / size)
    } else {
        (7.0 * 1440.0, 0.24 / size.powf(0.6))
    }
}

/// One window of an account at a moment.
struct Gauge<'a> {
    name: &'a str,
    percent: f64,
    reset: Option<i64>,
    /// Until when it holds the sessions, None while it has room.
    held: Option<i64>,
    /// A session met its limit.
    met: bool,
    /// The server says it is the limit that applies.
    applies: bool,
}

/// An account's windows at `now`. One whose reset has passed is empty, whatever was read before
/// (numbers move with a request, a reset comes without one); one that was at its wall is back
/// `margin` after its reset, and when that was not told, after the time such a window lasts.
fn gauges<'a>(
    c: &'a Candidate,
    marks: Option<&'a Exhausted>,
    now: i64,
    margin: i64,
) -> Vec<Gauge<'a>> {
    let mark = |w: &str| {
        marks
            .and_then(|e| e.ends.get(w))
            .map(|m| m.until_ms.saturating_add(margin))
            .filter(|t| *t > now)
    };
    let read = c.usage.as_ref().map_or(0, |u| u.fetched_at);
    let mut out: Vec<Gauge> = c
        .usage
        .iter()
        .flat_map(|u| &u.windows)
        .map(|w| {
            let reset = reset_of(w);
            let latest = read + pace(&w.name, c.size).0 as i64 * 60_000;
            let wall = (w.percent >= WALL)
                .then(|| reset.unwrap_or(latest).saturating_add(margin))
                .filter(|t| *t > now);
            let met = mark(&w.name);
            Gauge {
                name: &w.name,
                percent: if reset.is_some_and(|t| t <= now) {
                    0.0
                } else {
                    w.percent
                },
                reset: reset.filter(|t| *t > now),
                // The mark says when it comes back, where the read does not.
                held: if reset.is_none() && met.is_some() {
                    met
                } else {
                    wall.max(met)
                },
                met: met.is_some(),
                applies: w.active,
            }
        })
        .collect();
    let marked = marks.into_iter().flat_map(|e| e.ends.keys());
    for w in marked {
        if out.iter().all(|g| g.name != w) {
            let held = mark(w);
            out.push(Gauge {
                name: w,
                percent: if held.is_some() { WALL } else { 0.0 },
                reset: held.map(|t| t - margin),
                held,
                met: held.is_some(),
                applies: false,
            });
        }
    }
    out
}

/// What the sessions ask of an account, besides its windows for every model: the windows a report
/// named, and the models of the sessions at work, of the ones a limit stopped, and of the ones that
/// worked lately. These last ones are no reason to leave an account, but one that has no room for
/// them comes after the others: Claude Code does not go back and forth as sessions pause.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Need {
    pub windows: Vec<String>,
    pub working: Vec<String>,
    pub waiting: Vec<String>,
    pub lately: Vec<String>,
}

/// A need, or a part of it.
struct Level<'a> {
    windows: &'a [String],
    models: Vec<String>,
    waiting: &'a [String],
}

impl Need {
    /// From the most these sessions ask to the least, each one a part of the one before: with the
    /// models that worked lately (never a reason to leave), all of it, the sessions at work, what every
    /// model needs.
    fn levels(&self) -> Vec<Level<'_>> {
        let all = [self.working.clone(), self.waiting.clone()].concat();
        let wish = [all.clone(), self.lately.clone()].concat();
        let level = |windows, models, waiting| Level {
            windows,
            models,
            waiting,
        };
        let mut out = vec![
            level(&self.windows[..], wish, &self.waiting[..]),
            level(&self.windows[..], all, &self.waiting[..]),
        ];
        if !self.waiting.is_empty() || !self.windows.is_empty() {
            out.push(level(&[], self.working.clone(), &[]));
        }
        if !self.working.is_empty() {
            out.push(level(&[], vec![], &[]));
        }
        out
    }
}

impl Level<'_> {
    /// Whether a window can stop these sessions: one of every model, one named, one of their models',
    /// or a limit of a kind this version does not know, when it is the one that applies, or one that
    /// stopped a session.
    fn counts(&self, g: &Gauge) -> bool {
        if is_global(g.name) || self.windows.iter().any(|w| w == g.name) {
            return true;
        }
        match window_model(g.name) {
            Some(_) => window_in_use(g.name, &self.models),
            None => g.applies || g.met,
        }
    }
}

/// What is around a decision.
pub struct Situation<'a> {
    pub now: i64,
    pub settings: &'a Settings,
    /// The account in use, in the rotation or not. None: nobody is signed in to Claude Code.
    pub active: Option<&'a Candidate>,
    /// Its sign-in ended: Claude Code is signed out.
    pub signed_out: bool,
    /// The other accounts of the rotation, the next one in its order first.
    pub others: &'a [Candidate],
    pub marks: &'a ExhaustedMap,
    pub need: &'a Need,
    /// The windows already over their threshold when the person chose the account in use: no reason
    /// to leave it before their wall.
    pub accepted: &'a [String],
    /// Claude Bascule may switch by itself.
    pub automatic: bool,
    /// The last switch is recent (`min_switch_gap_seconds`): only a limit makes another one.
    pub just_switched: bool,
}

/// Why Claude Code leaves an account.
#[derive(Clone, Debug, PartialEq)]
pub enum Cause {
    /// Its sign-in ended.
    SignedOut,
    /// These windows are at their wall.
    Wall(Vec<String>),
    /// These are over their threshold (percent).
    Over(Vec<(String, f64)>),
}

/// The account to go to.
#[derive(Clone, Debug, PartialEq)]
pub struct Pick {
    pub to: String,
    pub cause: Cause,
    pub trust: Trust,
}

/// Sessions no account can take now.
#[derive(Clone, Debug, PartialEq)]
pub struct Stuck {
    pub cause: Cause,
    /// Other sessions go on with the account in use: only a model is out.
    pub partly: bool,
    /// The first account back for them, and when (ms).
    pub back: Option<(String, i64)>,
}

/// What to do now. Nothing in it: the account in use has room for everything.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Decision {
    pub go: Option<Pick>,
    pub stuck: Option<Stuck>,
    /// The account in use is over its threshold on these windows, and no other has clearly more room.
    pub near: Vec<(String, f64)>,
}

/// Where an account stands for a level of need.
struct Standing {
    /// How far it is under the thresholds (points, the least of its windows): negative over one.
    slack: f64,
    /// How far it is from its first wall (points).
    room: f64,
    /// Until when one of its windows holds these sessions.
    held: Option<i64>,
}

impl Standing {
    /// The higher, the more it does for these sessions.
    fn rank(&self) -> f64 {
        if self.held.is_some() {
            f64::NEG_INFINITY
        } else {
            self.slack
        }
    }
}

impl Situation<'_> {
    fn margin(&self) -> i64 {
        self.settings.reset_margin_seconds as i64 * 1000
    }

    fn gauges<'b>(&'b self, c: &'b Candidate) -> Vec<Gauge<'b>> {
        gauges(c, self.marks.get(&c.name), self.now, self.margin())
    }

    fn ceiling(&self, w: &str) -> f64 {
        self.settings.threshold_for(threshold_key(w))
    }

    fn standing(&self, c: &Candidate, level: &Level) -> Standing {
        let mut st = Standing {
            slack: f64::INFINITY,
            room: f64::INFINITY,
            held: None,
        };
        for g in self.gauges(c).iter().filter(|g| level.counts(g)) {
            st.slack = st.slack.min(self.ceiling(g.name) - g.percent);
            st.room = st.room.min(WALL - g.percent);
            st.held = st.held.max(g.held);
        }
        st
    }

    /// Whether an account has room for some of the sessions at work.
    fn serves_some(&self, c: &Candidate) -> bool {
        self.need.working.iter().any(|m| {
            let level = Level {
                windows: &[],
                models: vec![m.clone()],
                waiting: &[],
            };
            self.standing(c, &level).held.is_none()
        })
    }

    /// Whether the account in use is out for a model only: with the others, sessions go on there.
    fn only_a_model_is_out(&self) -> bool {
        let every = Level {
            windows: &[],
            models: vec![],
            waiting: &[],
        };
        let here = self.active.filter(|_| !self.signed_out);
        here.is_some_and(|here| self.standing(here, &every).held.is_none())
    }

    /// What makes Claude Code leave the account in use at this level; None: it can stay. A model's
    /// window nobody met the limit of is left before it, as the settings say.
    fn cause(&self, level: &Level) -> Option<Cause> {
        let Some(active) = self.active.filter(|_| !self.signed_out) else {
            return Some(Cause::SignedOut);
        };
        let mut wall = vec![];
        let mut over = vec![];
        for g in self.gauges(active).iter().filter(|g| level.counts(g)) {
            // Full when the person chose it (they may be about to use its offered reset): theirs until
            // a session meets the limit there.
            if g.held.is_some() && !g.met && self.accepted.iter().any(|w| w == g.name) {
                continue;
            }
            let model = window_model(g.name).is_some();
            let met = g.met
                || !model
                || level.windows.iter().any(|w| w == g.name)
                || window_in_use(g.name, level.waiting);
            if g.held.is_some() && met {
                wall.push(g.name.to_string());
            } else if g.percent >= self.ceiling(g.name)
                && (!model || self.settings.anticipate_model_windows)
                && (WALL - g.percent <= NEAR_WALL || self.accepted.iter().all(|w| w != g.name))
            {
                over.push((g.name.to_string(), g.percent));
            }
        }
        if !wall.is_empty() {
            Some(Cause::Wall(wall))
        } else if !over.is_empty() {
            Some(Cause::Over(over))
        } else {
            None
        }
    }

    /// About how long the sessions can go on with an account, in minutes of steady work: until the
    /// first of its windows is full, a reset on the way counted, or its sign-in ends.
    fn lasts(&self, c: &Candidate, level: &Level, to_the_wall: bool) -> f64 {
        let until = |t: i64| (t - self.now) as f64 / 60_000.0;
        let windows = self.gauges(c);
        let mut least = c.ends.map_or(f64::INFINITY, until);
        for g in windows.iter().filter(|g| level.counts(g)) {
            let (period, speed) = pace(g.name, c.size);
            let ceiling = if to_the_wall {
                WALL
            } else {
                self.ceiling(g.name)
            };
            let left = (ceiling - g.percent).max(0.0) / speed;
            let reset = g.reset.map_or(period, until);
            least = least.min(match () {
                _ if left < reset => left,
                // It starts again before it is full; the next one may never fill up.
                _ if ceiling / speed >= period => f64::INFINITY,
                _ => reset + ceiling / speed,
            });
        }
        least
    }

    /// The best of these accounts: the next one in the rotation's order, or the one the sessions
    /// can go on with for longest. A week that ends soon goes first when what is left of it is worth
    /// a switch: its reset would lose it.
    fn best<'b>(
        &self,
        of: &[&'b Candidate],
        level: &Level,
        to_the_wall: bool,
    ) -> Option<&'b Candidate> {
        if self.settings.next_account_rule == "order" {
            return of.first().copied();
        }
        let rank = |c: &Candidate| -> (i64, f64) {
            let lasts = self.lasts(c, level, to_the_wall);
            let week = c.usage.as_ref().and_then(|u| u.window("seven_day"));
            let ends = week
                .and_then(reset_of)
                .filter(|t| *t > self.now && t - self.now <= SOON_MS)
                .filter(|_| lasts >= LASTS);
            // Hours left, the same for resets told a fraction of a second apart.
            let hours = ends.map_or(i64::MAX, |t| (t - self.now + HOUR_MS / 2) / HOUR_MS);
            (hours, lasts)
        };
        let mut best: Option<(&Candidate, (i64, f64))> = None;
        for c in of {
            let r = rank(c);
            if best.is_none_or(|(_, b)| r.0 < b.0 || (r.0 == b.0 && r.1 > b.1)) {
                best = Some((c, r));
            }
        }
        best.map(|(c, _)| c)
    }

    /// The account to go to at one of the levels, for this cause: one that does clearly more there, and
    /// not less for a level above. Each switch then climbs, and Claude Code never goes back and forth
    /// on the same numbers.
    fn pick(&self, levels: &[Level], at: usize, cause: &Cause) -> Option<Pick> {
        let level = &levels[at];
        let over = matches!(cause, Cause::Over(_));
        // About to be full: the sessions go on where they can before it stops them, as they would
        // right after.
        let near = match cause {
            Cause::Over(over) => over.iter().any(|(_, p)| WALL - p <= NEAR_WALL),
            _ => true,
        };
        let here = self.active.filter(|_| !self.signed_out);
        let better = |st: &Standing, c: &Candidate| match (cause, here) {
            (Cause::Over(over), Some(here)) => {
                let least = |of: &dyn Fn(&str, f64) -> f64| {
                    let all = over.iter().map(|(w, p)| of(w, *p));
                    all.fold(f64::INFINITY, f64::min)
                };
                if near {
                    st.room >= least(&|_, p| WALL - p) + GAIN
                } else {
                    // Three points of a large plan's week are hours, of a small one's five hours minutes.
                    let lasts = self.lasts(c, level, true);
                    st.slack >= least(&|w, p| self.ceiling(w) - p) + GAIN
                        && (lasts >= LASTS || lasts > self.lasts(here, level, true))
                }
            }
            _ => true,
        };
        let no_less = |c: &Candidate, l: &Level| {
            let Some(here) = here else { return true };
            let (there, here) = (self.standing(c, l), self.standing(here, l));
            // About to be full for these sessions, it would send them back here.
            let brief =
                here.held.is_none() && there.room <= NEAR_WALL && here.room >= there.room + GAIN;
            there.rank() >= here.rank() && !brief
        };
        // For one model's sake, nobody comes back for the last points of an account, and the sessions
        // at work with another are not moved, and stopped a moment later, for next to nothing.
        let others_work = here.is_some_and(|here| self.serves_some(here));
        let worth = |st: &Standing, c: &Candidate| {
            let long = !others_work || self.lasts(c, level, true) >= WORTH;
            st.room >= GAIN && long || !self.only_a_model_is_out()
        };
        struct Place<'c> {
            of: &'c Candidate,
            level: Standing,
            wish: Standing,
        }
        let rooms: Vec<Place> = self
            .others
            .iter()
            .filter(|c| c.available && self.active.is_none_or(|a| a.name != c.name))
            .map(|of| Place {
                of,
                level: self.standing(of, level),
                wish: self.standing(of, &levels[0]),
            })
            .filter(|p| p.level.held.is_none())
            .filter(|p| better(&p.level, p.of) && worth(&p.level, p.of))
            .filter(|p| {
                let before = near && over && (at == 1 || self.serves_some(p.of));
                before || levels[..at].iter().all(|l| no_less(p.of, l))
            })
            .collect();
        // Before a limit, only on numbers read lately; about to reach it, on those it would go by at the
        // limit.
        let trusts: &[Trust] = if near {
            &[Trust::Fresh, Trust::Old]
        } else {
            &[Trust::Fresh]
        };
        // Under every threshold, for the models that worked lately too, then without them; then to
        // the wall.
        for pass in 0..3 {
            let to_the_wall = pass == 2;
            if to_the_wall && !near {
                break;
            }
            for trust in trusts {
                let of: Vec<&Candidate> = rooms
                    .iter()
                    .filter(|p| p.of.trust == *trust)
                    .filter(|p| match pass {
                        0 => p.wish.held.is_none() && p.wish.slack > 0.0,
                        1 => p.level.slack > 0.0,
                        _ => true,
                    })
                    .map(|p| p.of)
                    .collect();
                if let Some(c) = self.best(&of, level, to_the_wall) {
                    return Some(Pick {
                        to: c.name.clone(),
                        cause: cause.clone(),
                        trust: *trust,
                    });
                }
            }
        }
        None
    }

    /// The first account back for this level, the one in use included: when the last of the windows
    /// that hold these sessions there comes back. One whose sign-in ends before that comes after the
    /// others.
    fn first_back(&self, level: &Level) -> Option<(String, i64)> {
        let active = self.active.filter(|_| !self.signed_out);
        let others_work = active.is_some_and(|here| self.serves_some(here));
        let little = |c: &Candidate, st: &Standing| {
            let brief = others_work && self.lasts(c, level, true) < WORTH;
            self.only_a_model_is_out() && (st.room < GAIN || brief)
        };
        // When the window that fills up first there starts again.
        let refilled = |c: &Candidate| {
            let gauges = self.gauges(c);
            let left = |g: &&Gauge| (WALL - g.percent).max(0.0) / pace(g.name, c.size).1;
            let all = gauges.iter().filter(|g| level.counts(g));
            let first = all.min_by(|a, b| left(a).total_cmp(&left(b)))?;
            Some(first.reset? + self.margin())
        };
        self.others
            .iter()
            .filter(|c| c.available)
            .chain(active)
            .filter_map(|c| {
                let st = self.standing(c, level);
                // Not worth a switch now (`pick`), it is once that window starts again.
                let at = match st.held {
                    None if little(c, &st) => refilled(c),
                    held => held,
                }?;
                Some((c.ends.is_some_and(|e| e < at), at, c.name.clone()))
            })
            .min_by_key(|(ended, at, _)| (*ended, *at))
            .map(|(_, at, name)| (name, at))
    }
}

/// What to do now: stay, go to an account, or wait for one.
pub fn decide(s: &Situation) -> Decision {
    let mut d = Decision::default();
    let levels = s.need.levels();
    // The last level at which nobody can take the sessions, and why.
    let mut stuck: Option<(&Level, Cause)> = None;
    let mut serves = false;
    for (at, level) in levels.iter().enumerate().skip(1) {
        let Some(cause) = s.cause(level) else {
            serves = true;
            break;
        };
        let wanted = s.automatic
            && match &cause {
                Cause::SignedOut => true,
                Cause::Wall(_) => s.settings.switch_on_limit,
                Cause::Over(_) => s.settings.anticipate && !s.just_switched,
            };
        if wanted {
            if let Some(pick) = s.pick(&levels, at, &cause) {
                d.go = Some(pick);
                return d;
            }
        }
        match cause {
            // Over a threshold only: the sessions of this level go on where they are.
            Cause::Over(over) => {
                serves = true;
                if wanted {
                    d.near = over;
                }
            }
            wall => stuck = Some((level, wall)),
        }
    }
    let Some((level, cause)) = stuck else {
        return d;
    };
    let may = s.automatic && (s.settings.switch_on_limit || cause == Cause::SignedOut);
    if !may {
        // Claude Code stays where it is: the sessions wait for this account's own return.
        let own = s.active.filter(|_| !s.signed_out);
        let at = own.and_then(|c| s.standing(c, level).held);
        d.stuck = Some(Stuck {
            cause,
            partly: serves,
            back: own.zip(at).map(|(c, at)| (c.name.clone(), at)),
        });
        return d;
    }
    let back = s.first_back(level);
    if !serves {
        let go = |to: &str, trust| {
            Some(Pick {
                to: to.to_string(),
                cause: cause.clone(),
                trust,
            })
        };
        // Nobody is known to have room, and nothing works here: an account without numbers may
        // have some, and the sessions say so if it has not.
        let blind = s
            .others
            .iter()
            .filter(|c| c.available && c.trust == Trust::Unknown)
            .find(|c| s.standing(c, level).held.is_none());
        if let Some(c) = blind {
            d.go = go(&c.name, Trust::Unknown);
            return d;
        }
        // Signed out, Claude Code asks for a sign-in; on an account at its limit, its sessions wait
        // for the reset and go on.
        if let (Cause::SignedOut, Some((to, _))) = (&cause, &back) {
            d.go = go(to, Trust::Old);
            return d;
        }
    }
    d.stuck = Some(Stuck {
        cause,
        partly: serves,
        back,
    });
    d
}

/// Whether an account can take a session.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Room {
    Yes,
    /// Not before this time (ms).
    Until(i64),
    /// It has no numbers.
    Unknown,
}

/// Whether `c` can take a session that uses `model` and stopped on `windows`.
pub fn room_for(
    c: &Candidate,
    marks: Option<&Exhausted>,
    model: Option<&str>,
    windows: &[String],
    now: i64,
    margin: i64,
) -> Room {
    let models: Vec<String> = model.iter().map(|m| m.to_string()).collect();
    let level = Level {
        windows,
        models,
        waiting: &[],
    };
    let held = gauges(c, marks, now, margin)
        .iter()
        .filter(|g| level.counts(g))
        .filter_map(|g| g.held)
        .max();
    match held {
        Some(t) => Room::Until(t),
        None if c.usage.is_none() => Room::Unknown,
        None => Room::Yes,
    }
}

/// How full a window of the account in use is, and how fast it fills.
#[derive(Clone, Debug, PartialEq)]
pub struct Fill {
    pub window: String,
    pub percent: f64,
    pub threshold: f64,
    /// Points a minute between its last two reads.
    pub speed: Option<f64>,
}

/// How soon the account in use is read again (seconds), so that no window goes from under its
/// threshold to its wall unseen: half the time the fastest one needs to its threshold (its wall once
/// over it), a minute at least, `every` at most. `working`: sessions are at work, so a window can
/// start to move before two reads show it. `elsewhere`: another account could take the sessions;
/// with nowhere to go, nothing is gained by knowing sooner.
pub fn next_read_in(fills: &[Fill], size: f64, every: u64, working: bool, elsewhere: bool) -> u64 {
    const SOONEST: u64 = 60;
    if !elsewhere {
        return every;
    }
    let mut next = every as f64;
    for f in fills {
        let goal = if f.percent < f.threshold {
            f.threshold
        } else {
            WALL
        };
        let usual = if working {
            pace(&f.window, size).1
        } else {
            0.0
        };
        let speed = f.speed.unwrap_or(0.0).max(usual);
        if speed > 0.0 {
            next = next.min((goal - f.percent).max(0.0) / speed * 60.0 / 2.0);
        }
    }
    (next as u64).max(SOONEST).min(every.max(SOONEST))
}

/// The rotation: `settings.rotation` in its order, else every account in list order.
pub fn rotation(settings: &Settings, all: &[String]) -> Vec<String> {
    if settings.rotation.is_empty() {
        all.to_vec()
    } else {
        settings
            .rotation
            .iter()
            .filter(|n| all.contains(n))
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests;
