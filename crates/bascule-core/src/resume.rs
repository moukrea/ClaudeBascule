//! The conversations a usage limit stopped, or an outage or an ended sign-in cut (`Cut`), until each one
//! goes on again: what the list keeps of each, and what it needs next (`next`). Only decisions are here:
//! the service applies them (`daemon/resume.rs`), and the session's mod sends the message.
//!
//! A stop ends with an answer of Claude's, or by the person's hand: a prompt, Escape, « Dismiss ».
//! Until then the message is asked for again whenever it came to nothing: a lost request, a
//! refusal, a prompt that started nothing, a turn the API failed.

use crate::paths::Paths;
use crate::transcript::Stop;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum EntryState {
    /// No account has room: waits for one.
    Waiting,
    /// An account has room: goes at `ready_at_ms` (this session may go on by itself, or a try that
    /// came to nothing is made again).
    #[default]
    Pending,
    /// Ready to be sent the resume message, when the person says so.
    Ready,
    /// Asked for: the session's mod has not said yet that the message went.
    Sending,
    /// The message went, or a turn started by itself: Claude's answer is waited for.
    Sent,
    /// Claude answered.
    Resumed,
    /// A dialog Claude Bascule must not answer holds the session.
    NeedsYou,
    /// Given up.
    Failed,
    /// The person dismissed it: kept, and never shown, so that nothing brings that stop back.
    Dismissed,
}

/// What failed a turn when no limit did, once Claude Code gave up trying by itself: another try can get
/// over it.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Cut {
    /// Nobody of Anthropic's answered: no connection, or a page of the network's in its place.
    Network,
    /// Anthropic's servers failed.
    Outage,
    /// The sign-in ended, or was refused, or the account's plan (`daemon/plans.rs`).
    SignIn,
}

impl Cut {
    /// It ends by itself.
    pub fn is_outage(self) -> bool {
        self != Cut::SignIn
    }
}

/// One stopped conversation.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Entry {
    pub conversation: String,
    /// The session that answers for it: several can show the same conversation.
    pub session: String,
    pub title: String,
    pub cwd: Option<String>,
    /// The limit's answer: when, its row in the transcript, what Claude Code said of it, and the
    /// account in use then.
    pub blocked_at_ms: i64,
    pub stop_id: Option<String>,
    pub limit_kind: Option<String>,
    pub resets_at_ms: Option<i64>,
    pub message: Option<String>,
    pub account: Option<String>,
    /// What last failed it, when that is no limit, and since when such failures follow one another.
    #[serde(deserialize_with = "known")]
    pub cut: Option<Cut>,
    pub cut_ms: Option<i64>,
    /// Claude Code does not continue it by itself (its usage-limit menu ran).
    pub menu: bool,
    pub state: EntryState,
    /// Why it is only shown, and not sent anything by itself (`why_only_shown`).
    pub shown: Option<String>,
    /// The person's own message for this stop, in place of the one in the settings.
    pub text: Option<String>,
    /// The person said to send it: it goes without asking again, whatever the settings say.
    pub go: bool,
    /// The person put it on the list themselves: no limit stopped it.
    pub by_hand: bool,
    pub ready_at_ms: i64,
    pub updated_ms: i64,
    pub note: Option<String>,
    /// The last request (the mod submits one message per stop), when it was made, and when it was
    /// last given to the session's mod.
    pub request: Option<String>,
    pub asked_ms: i64,
    pub given_ms: i64,
    /// The mod holds the request: it goes by itself as soon as it can.
    pub held: bool,
    /// Claude Code took the message.
    pub taken: bool,
    /// Tries that came to nothing while an account had room, and when the last one did: only what
    /// comes after it counts.
    pub tries: u32,
    pub failed_ms: Option<i64>,
    /// The number of the try that was brought forward last (`Daemon::works_again`).
    pub hurried: Option<u32>,
    /// Given up on what can change (a limit, an outage, a sign-in), not on a fault of the session's:
    /// another account, the reset its limit named, or what failed once it works, takes it up again.
    pub refused: bool,
    /// The person was told that it is ready, held or given up.
    pub told: bool,
    /// Since when no session shows it.
    pub gone_ms: Option<i64>,
    /// When its transcript was last read.
    #[serde(skip)]
    pub looked_ms: i64,
    /// Since when its last turn is known to have failed, with no row yet that says why.
    #[serde(skip)]
    pub untold_ms: Option<i64>,
}

/// What a later version noted, which this one has no word for, is nothing: the conversation stays on the list.
fn known<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(
    d: D,
) -> Result<Option<T>, D::Error> {
    let said = Option::<Value>::deserialize(d)?;
    Ok(said.and_then(|v| serde_json::from_value(v).ok()))
}

/// A row of the transcript and the mod's word for the same stop are this close.
const NEAR_MS: i64 = 60_000;

impl Entry {
    /// What the app and the popup show of it.
    pub fn view(&self) -> Value {
        json!({
            "session": self.session, "title": self.title, "cwd": self.cwd, "blocked_at_ms": self.blocked_at_ms,
            "limit_kind": self.limit_kind, "state": self.state, "text": self.text, "ready_at_ms": self.ready_at_ms,
            "updated_ms": self.updated_ms, "note": self.note, "tries": self.tries,
        })
    }

    pub fn dismissed(&self) -> bool {
        self.state == EntryState::Dismissed
    }

    /// Whether it has still to go on.
    pub fn waits(&self) -> bool {
        use EntryState::{Dismissed, Failed, Resumed};
        !matches!(self.state, Resumed | Failed | Dismissed)
    }

    /// Whether a request may still be in the session's mod.
    pub fn asked(&self) -> bool {
        self.request.is_some() && matches!(self.state, EntryState::Sending | EntryState::NeedsYou)
    }

    /// The tries before say nothing of the next one: another account, a sign-in, what failed works again.
    pub fn starts_over(&mut self) {
        self.tries = 0;
        self.hurried = None;
        self.cut_ms = None;
        self.note = None;
    }

    /// An outage has lasted for as long as it is waited for.
    pub fn outlasted(&self, now: i64) -> bool {
        self.cut_ms.is_some_and(|t| now - t >= DAY_MS)
    }

    /// Whether Claude Code named the limit that stopped it (« You've hit your weekly limit »); it does not
    /// when the server refuses for a moment (« not your usage limit »).
    pub fn names_a_limit(&self) -> bool {
        let words = self.message.as_deref().unwrap_or_default();
        self.limit_kind.is_some() || words.starts_with("You've hit your ")
    }

    /// A turn or a failure after this is news.
    pub fn since_ms(&self) -> i64 {
        self.blocked_at_ms.max(self.failed_ms.unwrap_or(0))
    }

    /// The same limit as another entry's: the same window, with the same reset.
    pub fn same_limit(&self, other: &Entry) -> bool {
        let near = match (self.resets_at_ms, other.resets_at_ms) {
            (Some(a), Some(b)) => (a - b).abs() < NEAR_MS,
            (a, b) => a == b,
        };
        self.limit_kind == other.limit_kind && near
    }

    /// Whether the transcript's stop is the one this entry is about.
    pub fn is(&self, stop: &Stop) -> bool {
        match &self.stop_id {
            Some(id) => *id == stop.id,
            None => (self.blocked_at_ms - stop.at_ms).abs() < NEAR_MS,
        }
    }
}

/// What the service sees around an entry.
#[derive(Clone, Debug, Default)]
pub struct Look {
    pub now: i64,
    /// A session shows the conversation.
    pub connected: bool,
    /// Since the stop, or the last try that failed: a turn started; Claude answered; the person went
    /// on, or stopped what did; the API failed the turn, and Claude Code's name for it.
    pub went_on: bool,
    pub answered: bool,
    pub touched: bool,
    pub error: Option<String>,
    /// What that error was, when another try can get over it; the transcript says that none can; when it came.
    pub cut: Option<Cut>,
    pub hopeless: bool,
    pub failed_ms: i64,
    /// It is the refusal of the account's plan.
    pub plan: bool,
    /// The person cancelled Claude Code's own continue.
    pub cancelled: bool,
    /// Nothing says what became of it: an older mod, and a transcript that cannot be read.
    pub unsure: bool,
    /// An older mod (up to 0.18.1) does not tell a turn from a command: its session is busy.
    pub busy: bool,
    /// The account in use has no room.
    pub out: bool,
    /// The reset its limit named has passed.
    pub reset: bool,
    /// Nobody of Anthropic's answered its last try, nor answers the service now.
    pub offline: bool,
    /// The account in use is the one the session stopped on.
    pub same_account: bool,
    /// Settings: send without asking, and the delays.
    pub auto_send: bool,
    pub spontaneous_ms: i64,
    pub confirm_ms: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step<'a> {
    Stay,
    /// A turn started by itself; then Claude answered.
    WentOn,
    Proven,
    /// Out of the list, and why.
    Leaves(&'static str),
    /// No account for it: it waits for one. Then: it goes at this time.
    Wait,
    At(i64),
    /// Offered to the person, and why it does not go by itself when the settings would send it.
    Offer(Option<&'static str>),
    /// Ask its mod for the message: a new request, or the last one again.
    Ask,
    AskAgain,
    /// No try now: nobody would answer, and each one leaves its marks in the conversation.
    Offline,
    /// This try came to nothing, and why: another one later, or none.
    Failed(&'a str),
    GivesUp(&'a str),
    Forget,
}

pub const DAY_MS: i64 = 24 * 3_600_000;
/// When the account a session stopped on comes back with no switch, Claude Code continues the
/// session by itself after the reset, after a random delay (50 to 93 s in four tests), and a mod's
/// prompt does not cancel it. Claude Bascule waits this long for that turn before sending its own
/// message, so the session is not continued twice. Claude Code does it only when the reset was less
/// than a day away and its usage-limit menu did not run, and drops it when the login changes (a
/// switch).
pub const OWN_CONTINUE_WAIT_MS: i64 = 300_000;
/// A request its mod has not answered is given again after this (its link died with it), and has
/// come to nothing after this.
const GIVE_AGAIN_MS: i64 = 5_000;
const NO_ANSWER_MS: i64 = 60_000;
/// A request the mod holds is given again now and then: a mod that was reloaded forgot it.
const HELD_AGAIN_MS: i64 = 60_000;
/// How long a dismissal is kept: Claude Code deletes its transcripts after a month.
const KEPT_MS: i64 = 40 * DAY_MS;
/// How long a session that went on stays in the list.
const SHOWN_MS: i64 = 60_000;
/// A conversation no session shows for this long is closed (one that lives comes back in seconds).
/// Opened again later, its transcript says all there is to know.
const CLOSED_MS: i64 = 120_000;

/// The delay before the next try, after `tries` that came to nothing one after the other; None
/// when it is time to give up (two hours) and tell the person. An `outage` ends by itself, sometimes after a
/// night: it is tried each hour then, and given up by the time it lasts (`Entry::outlasted`).
pub fn retry_in(tries: u32, outage: bool) -> Option<i64> {
    let seconds = [15, 60, 300, 900, 1800, 3600];
    let i = tries.saturating_sub(1) as usize;
    let last = outage.then_some(3600);
    seconds.get(i).copied().or(last).map(|s| s * 1000)
}

/// Why a stop found in a conversation that opens is only shown: the person said no to its going on,
/// it is another one's copy (`copy`), or it is more than a day old. None: it goes by itself.
pub fn why_only_shown(at_ms: i64, cancelled: bool, copy: bool, now: i64) -> Option<&'static str> {
    if cancelled {
        Some("cancelled")
    } else if copy {
        Some("copy")
    } else {
        (now - at_ms > DAY_MS).then_some("old")
    }
}

/// What a stopped conversation needs now.
pub fn next<'a>(e: &Entry, l: &'a Look) -> Step<'a> {
    use EntryState::*;
    let since = |t: i64| l.now - t;
    match e.state {
        Dismissed if since(e.updated_ms) >= KEPT_MS => return Step::Forget,
        Resumed if since(e.updated_ms) >= SHOWN_MS => return Step::Forget,
        Dismissed | Resumed => return Step::Stay,
        _ => {}
    }
    if !l.connected {
        return match e.gone_ms.map_or(0, since) {
            t if t >= CLOSED_MS => Step::Leaves("closed"),
            _ => Step::Stay,
        };
    }
    if l.answered {
        return Step::Proven;
    }
    if l.touched {
        return Step::Leaves("the person went on");
    }
    if l.went_on || e.state == Sent {
        return match l.error.as_deref() {
            Some(why) if l.hopeless => Step::GivesUp(why),
            Some(why) => Step::Failed(why),
            // Claude Code tries a failing request again by itself, for minutes.
            None if e.state != Sent => Step::WentOn,
            None if l.went_on || l.busy || since(e.updated_ms) < l.confirm_ms => Step::Stay,
            None => Step::Failed("not restarted"),
        };
    }
    // Never on an account that is still out, but for the person's own « Send ».
    if l.out && (matches!(e.state, Pending | Ready) || (e.asked() && !e.go)) {
        return Step::Wait;
    }
    let again = |after: i64| {
        if since(e.given_ms) >= after {
            Step::AskAgain
        } else {
            Step::Stay
        }
    };
    let by_itself = l.auto_send && e.shown.is_none();
    // It waits for an account; or it was given up on a limit that is over.
    let limit = e.refused && e.cut.is_none();
    let back = e.state == Waiting || (e.state == Failed && limit && l.reset);
    match e.state {
        _ if back && !l.out => {
            // Before the time its limit was said to end (an offered reset was used), Claude Code
            // does not know that there is room.
            let told = |t: i64| t - e.blocked_at_ms < DAY_MS && t <= l.now;
            let soon = e.resets_at_ms.is_none_or(told);
            let limit = e.cut.is_none() && !e.by_hand;
            let own = l.same_account && soon && !e.menu && limit && !l.cancelled;
            let wait = if own { OWN_CONTINUE_WAIT_MS } else { 0 };
            Step::At(l.now + wait.max(l.spontaneous_ms))
        }
        Pending if l.now < e.ready_at_ms || l.busy => Step::Stay,
        Pending if l.offline => Step::Offline,
        Pending | Ready if e.go => Step::Ask,
        // In doubt, the person decides.
        Pending | Ready if by_itself && l.cancelled => Step::Offer(Some("cancelled")),
        Pending | Ready if by_itself && l.unsure => Step::Offer(Some("unsure")),
        Pending | Ready if by_itself => Step::Ask,
        Pending => Step::Offer(None),
        Sending if e.request.is_none() => Step::Ask,
        Sending if e.held => again(HELD_AGAIN_MS),
        Sending if since(e.asked_ms) >= NO_ANSWER_MS => Step::Failed("no answer"),
        Sending => again(GIVE_AGAIN_MS),
        NeedsYou => again(HELD_AGAIN_MS),
        _ => Step::Stay,
    }
}

// ---- kept on disk ---------------------------------------------------------------------------

/// The list survives the service: an update, a crash, a restart of the computer. The mods tell
/// their stop again too; one up to 0.18.1 does not.
pub fn file(paths: &Paths) -> PathBuf {
    paths.state.join("resume.json")
}

pub fn load(paths: &Paths, now: i64) -> BTreeMap<String, Entry> {
    let text = std::fs::read(file(paths)).unwrap_or_default();
    let all: Vec<Value> = serde_json::from_slice(&text).unwrap_or_default();
    all.into_iter()
        .filter_map(|e| serde_json::from_value::<Entry>(e).ok())
        .filter(|e| !e.conversation.is_empty())
        .map(|mut e| {
            // Its session is not back yet.
            e.gone_ms = Some(now);
            (e.conversation.clone(), e)
        })
        .collect()
}

/// The list as written to disk: what went on already is left out.
pub fn to_disk(list: &BTreeMap<String, Entry>) -> Value {
    let kept = list.values().filter(|e| e.state != EntryState::Resumed);
    json!(kept.collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use EntryState::*;

    fn entry(state: EntryState) -> Entry {
        Entry {
            conversation: "c1".into(),
            session: "s1".into(),
            blocked_at_ms: 1_000,
            state,
            ready_at_ms: 10_000,
            updated_ms: 10_000,
            asked_ms: 10_000,
            given_ms: 10_000,
            ..Default::default()
        }
    }

    fn asked(state: EntryState) -> Entry {
        Entry {
            request: Some("1000.1".into()),
            ..entry(state)
        }
    }

    fn look(now: i64) -> Look {
        Look {
            now,
            connected: true,
            auto_send: true,
            spontaneous_ms: 10_000,
            confirm_ms: 20_000,
            ..Default::default()
        }
    }

    const OPEN: [EntryState; 7] = [Waiting, Pending, Ready, Sending, Sent, NeedsYou, Failed];

    #[test]
    fn waits_for_an_account_then_goes() {
        let out = Look {
            out: true,
            ..look(20_000)
        };
        assert_eq!(next(&entry(Pending), &out), Step::Wait);
        assert_eq!(next(&entry(Ready), &out), Step::Wait);
        assert_eq!(next(&entry(Waiting), &out), Step::Stay);
        // A request still in the mod is withdrawn; the person's own « Send » is not.
        assert_eq!(next(&asked(NeedsYou), &out), Step::Wait);
        let by_hand = Entry {
            go: true,
            ..asked(Sending)
        };
        assert_eq!(next(&by_hand, &out), Step::AskAgain);
        // After a switch: a moment, in case it goes on by itself.
        assert_eq!(next(&entry(Waiting), &look(20_000)), Step::At(30_000));
        // Its own account came back: Claude Code continues it…
        let same = Look {
            same_account: true,
            ..look(20_000)
        };
        let own = Step::At(20_000 + OWN_CONTINUE_WAIT_MS);
        assert_eq!(next(&entry(Waiting), &same), own.clone());
        // …unless its menu ran, the reset was more than a day away, the person cancelled it, or an error
        // of the API stopped the session: it does not try again after its own few minutes.
        let menu = Entry {
            menu: true,
            ..entry(Waiting)
        };
        assert_eq!(next(&menu, &same), Step::At(30_000));
        let weekly = Entry {
            resets_at_ms: Some(1_000 + 3 * DAY_MS),
            ..entry(Waiting)
        };
        assert_eq!(next(&weekly, &same), Step::At(30_000));
        // …or there is room before the time it was given: it only knows of that one.
        for (at, step) in [(20_000, own), (20_001, Step::At(30_000))] {
            let told = Entry {
                resets_at_ms: Some(at),
                ..entry(Waiting)
            };
            assert_eq!(next(&told, &same), step, "{at}");
        }
        let cut = Entry {
            cut: Some(Cut::SignIn),
            ..entry(Waiting)
        };
        assert_eq!(next(&cut, &same), Step::At(30_000), "no limit stopped it");
        let cancelled = Look {
            cancelled: true,
            ..same
        };
        assert_eq!(next(&entry(Waiting), &cancelled), Step::At(30_000));
    }

    #[test]
    fn given_up_on_a_limit_it_goes_again_once_that_limit_is_over() {
        let e = Entry {
            refused: true,
            ..entry(Failed)
        };
        let over = Look {
            reset: true,
            ..look(20_000)
        };
        assert_eq!(next(&e, &over), Step::At(30_000));
        assert_eq!(next(&e, &look(20_000)), Step::Stay);
        // On an account with room; and a session of which something else is wrong stays the person's.
        let out = Look {
            out: true,
            ..over.clone()
        };
        assert_eq!(next(&e, &out), Step::Stay);
        assert_eq!(next(&entry(Failed), &over), Step::Stay);
    }

    #[test]
    fn asks_when_ready_or_offers_it() {
        let e = entry(Pending);
        assert_eq!(next(&e, &look(9_999)), Step::Stay);
        assert_eq!(next(&e, &look(10_000)), Step::Ask);
        let by_hand = Look {
            auto_send: false,
            ..look(10_000)
        };
        assert_eq!(next(&e, &by_hand), Step::Offer(None));
        assert_eq!(next(&entry(Ready), &by_hand), Step::Stay);
        // « Resume without asking » turned on while it waits for the click.
        assert_eq!(next(&entry(Ready), &look(10_000)), Step::Ask);
        // Sent by the person once, tried again without asking them.
        let go = Entry {
            go: true,
            ..entry(Pending)
        };
        assert_eq!(next(&go, &by_hand), Step::Ask);
        let old = Look {
            busy: true,
            ..look(10_000)
        };
        assert_eq!(next(&e, &old), Step::Stay);
    }

    #[test]
    fn in_doubt_the_person_decides() {
        let doubt = |cancelled, unsure| Look {
            cancelled,
            unsure,
            ..look(10_000)
        };
        for (l, why) in [
            (doubt(true, false), "cancelled"),
            (doubt(false, true), "unsure"),
        ] {
            assert_eq!(next(&entry(Pending), &l), Step::Offer(Some(why)));
            // It is sent when they say so.
            let go = Entry {
                go: true,
                ..entry(Pending)
            };
            assert_eq!(next(&go, &l), Step::Ask);
        }
        let shown = |state| Entry {
            shown: Some("old".into()),
            ..entry(state)
        };
        assert_eq!(next(&shown(Pending), &look(10_000)), Step::Offer(None));
        assert_eq!(next(&shown(Ready), &look(10_000)), Step::Stay);
        // Opened again: less than a day after the limit, by itself; later, a copy, or after they
        // said no, never.
        let now = 10 * DAY_MS;
        assert_eq!(why_only_shown(now - DAY_MS, false, false, now), None);
        let old = why_only_shown(now - DAY_MS - 1, false, false, now);
        assert_eq!(old, Some("old"));
        assert_eq!(why_only_shown(now, false, true, now), Some("copy"));
        assert_eq!(why_only_shown(now, true, false, now), Some("cancelled"));
    }

    #[test]
    fn a_request_is_given_again_until_the_mod_answers() {
        let mut e = asked(Sending);
        assert_eq!(next(&e, &look(14_000)), Step::Stay);
        assert_eq!(next(&e, &look(15_000)), Step::AskAgain);
        e.given_ms = 68_000;
        assert_eq!(next(&e, &look(69_000)), Step::Stay);
        assert_eq!(next(&e, &look(70_000)), Step::Failed("no answer"));
        // One the mod holds waits as long as it takes, given again in case it was forgotten.
        for state in [Sending, NeedsYou] {
            let held = Entry {
                held: true,
                ..asked(state)
            };
            assert_eq!(next(&held, &look(69_000)), Step::Stay);
            assert_eq!(next(&held, &look(70_000)), Step::AskAgain);
        }
    }

    #[test]
    fn only_claudes_answer_or_the_persons_hand_ends_a_stop() {
        for state in OPEN {
            let e = asked(state.clone());
            let l = |f: &dyn Fn(&mut Look)| {
                let mut l = look(12_000);
                f(&mut l);
                l
            };
            assert_eq!(next(&e, &l(&|l| l.answered = true)), Step::Proven);
            let hand = Step::Leaves("the person went on");
            assert_eq!(next(&e, &l(&|l| l.touched = true)), hand);
            // A turn runs: nothing is certain, for as long as it lasts.
            let runs = if state == Sent {
                Step::Stay
            } else {
                Step::WentOn
            };
            assert_eq!(next(&e, &l(&|l| l.went_on = true)), runs);
            let days = Look {
                went_on: true,
                ..look(DAY_MS)
            };
            assert_eq!(next(&e, &days), runs);
            // The API failed it: another try, unless none can help.
            let failed = |name: &str| Look {
                went_on: true,
                error: Some(name.into()),
                ..look(12_000)
            };
            let l = failed("server_error");
            assert_eq!(next(&e, &l), Step::Failed("server_error"));
            for name in ["invalid_request", "unknown"] {
                let refused = Look {
                    hopeless: true,
                    ..failed(name)
                };
                assert_eq!(next(&e, &refused), Step::GivesUp(name));
            }
        }
        assert_eq!(next(&entry(Resumed), &look(69_000)), Step::Stay);
        assert_eq!(next(&entry(Resumed), &look(70_000)), Step::Forget);
    }

    #[test]
    fn a_message_with_no_turn_is_asked_for_again() {
        let e = asked(Sent);
        assert_eq!(next(&e, &look(29_000)), Step::Stay);
        assert_eq!(next(&e, &look(30_000)), Step::Failed("not restarted"));
        // An older mod does not say that a turn runs: its session is busy.
        let old = Look {
            busy: true,
            ..look(30_000)
        };
        assert_eq!(next(&e, &old), Step::Stay);
    }

    #[test]
    fn a_conversation_no_session_shows_is_closed_after_two_minutes() {
        let silent = |now| Look {
            connected: false,
            ..look(now)
        };
        for state in OPEN {
            let e = Entry {
                gone_ms: Some(0),
                ..asked(state)
            };
            assert_eq!(next(&e, &silent(119_000)), Step::Stay);
            assert_eq!(next(&e, &silent(120_000)), Step::Leaves("closed"));
        }
        // What the person dismissed is kept for as long as its transcript.
        let e = entry(Dismissed);
        assert_eq!(next(&e, &silent(39 * DAY_MS)), Step::Stay);
        assert_eq!(next(&e, &look(39 * DAY_MS)), Step::Stay);
        assert_eq!(next(&e, &silent(41 * DAY_MS)), Step::Forget);
    }

    #[test]
    fn the_delays_grow_and_end() {
        let all: Vec<_> = (1..=7).map(|n| retry_in(n, false)).collect();
        assert_eq!(all[0], Some(15_000));
        assert!(all[..6].windows(2).all(|w| w[0] < w[1]));
        assert_eq!(all[6], None);
        // An outage goes on for longer than two hours: each hour then.
        let outage: Vec<_> = (1..=60).map(|n| retry_in(n, true)).collect();
        assert_eq!(outage[..6], all[..6]);
        assert!(outage[6..].iter().all(|d| *d == Some(3_600_000)));
    }

    #[test]
    fn a_stop_is_known_by_its_row_else_by_its_time() {
        let row = |id: &str, at_ms| Stop {
            id: id.into(),
            at_ms,
            ..Default::default()
        };
        let mut e = entry(Waiting);
        assert!(e.is(&row("a", 3_000)));
        assert!(!e.is(&row("a", 90_000)));
        e.stop_id = Some("a".into());
        assert!(e.is(&row("a", 90_000)));
        assert!(!e.is(&row("b", 1_000)));
    }

    #[test]
    fn the_list_comes_back_from_disk() {
        let root = std::env::temp_dir().join(format!("bascule-resume-{}", std::process::id()));
        let mut p = Paths::from_env();
        p.state = root.clone();
        std::fs::create_dir_all(&root).unwrap();
        assert!(load(&p, 5).is_empty());
        let mut list = BTreeMap::new();
        for (id, state) in [
            ("a", Waiting),
            ("b", Resumed),
            ("c", Dismissed),
            ("d", Sent),
        ] {
            let e = Entry {
                conversation: id.into(),
                ..asked(state)
            };
            list.insert(id.to_string(), e);
        }
        crate::store::atomic_write(&file(&p), &to_disk(&list)).unwrap();
        let back = load(&p, 5);
        assert_eq!(back.keys().collect::<Vec<_>>(), ["a", "c", "d"]);
        assert_eq!(back["a"].gone_ms, Some(5));
        assert_eq!(back["a"].state, Waiting);
        // What cannot be read is left out, and does not stop the service.
        for broken in [
            "",
            "{",
            "[{\"conversation\": 1}, 3, {\"conversation\": \"c\"}]",
        ] {
            std::fs::write(file(&p), broken).unwrap();
            assert!(load(&p, 5).len() <= 1);
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
