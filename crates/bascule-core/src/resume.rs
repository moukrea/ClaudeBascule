//! The sessions a usage limit stopped, until each one goes on again: what the list keeps of each,
//! and what it needs next (`next`). Only decisions are here: the service applies them
//! (`daemon/resume.rs`), and the session's mod sends the message.
//!
//! A stop is named by its session and its time. It ends with an answer of Claude's, whoever asked
//! for it. Until then the message is asked for again whenever it came to nothing: a lost request,
//! a refusal, a prompt that started nothing, a turn that failed at once.

use crate::claude_mod::LastTurn;
use crate::paths::Paths;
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
    /// Ready to be sent the resume message: the person confirms, unless it goes by itself.
    Ready,
    /// Asked for: the session's mod has not said yet that the message went.
    Sending,
    /// Claude Code took the message: its turn confirms it.
    Sent,
    /// A turn started since the stop (`proven`: it lasted, or got an answer).
    Resumed,
    /// A dialog Claude Bascule must not answer holds the session.
    NeedsYou,
    /// Given up.
    Failed,
}

/// One stopped session.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Entry {
    pub session: String,
    pub conversation: Option<String>,
    pub title: String,
    pub cwd: Option<String>,
    /// When the limit stopped it (the session's clock), and what Claude Code said of it.
    pub blocked_at_ms: i64,
    pub limit_kind: Option<String>,
    pub resets_at_ms: Option<i64>,
    pub message: Option<String>,
    /// Claude Code does not continue it by itself (its usage-limit menu ran).
    pub menu: bool,
    pub state: EntryState,
    /// The person's own message for this stop, in place of the one in the settings.
    pub text: Option<String>,
    pub ready_at_ms: i64,
    pub updated_ms: i64,
    pub note: Option<String>,
    /// The account in use when the limit stopped it.
    pub account: Option<String>,
    /// The person put it on the list themselves: no limit stopped it.
    pub by_hand: bool,
    /// The person said to send it: it goes without asking again, whatever the settings say.
    pub go: bool,
    /// The last request (the mod submits one message per stop), when it was made, and when it was
    /// last given to the session's mod.
    pub request: Option<String>,
    pub asked_ms: i64,
    pub given_ms: i64,
    /// The mod holds the request: it goes by itself as soon as it can.
    pub held: bool,
    /// Claude Code took the message.
    pub taken: bool,
    /// Tries that came to nothing, one after the other.
    pub tries: u32,
    /// The person was told that it is ready, held or given up.
    pub told: bool,
    pub proven: bool,
    /// Since when its mod is silent; `closed` once that lasts: not shown, and kept for a day in
    /// case its conversation is opened again.
    pub gone_ms: Option<i64>,
    pub closed: bool,
}

impl Entry {
    /// What the app and the popup show of it.
    pub fn view(&self) -> Value {
        json!({
            "session": self.session, "title": self.title, "cwd": self.cwd, "blocked_at_ms": self.blocked_at_ms,
            "limit_kind": self.limit_kind, "state": self.state, "text": self.text, "ready_at_ms": self.ready_at_ms,
            "updated_ms": self.updated_ms, "note": self.note, "tries": self.tries,
        })
    }

    /// Whether a request may still be in the session's mod.
    pub fn asked(&self) -> bool {
        self.request.is_some() && matches!(self.state, EntryState::Sending | EntryState::NeedsYou)
    }

    /// The same limit as another entry's: the same window, with the same reset.
    pub fn same_limit(&self, other: &Entry) -> bool {
        let near = match (self.resets_at_ms, other.resets_at_ms) {
            (Some(a), Some(b)) => (a - b).abs() < 60_000,
            (a, b) => a == b,
        };
        self.limit_kind == other.limit_kind && near
    }
}

/// What the service sees around an entry.
#[derive(Clone, Debug, Default)]
pub struct Look<'a> {
    pub now: i64,
    pub connected: bool,
    /// A turn started since the stop, and how it ended (`answer`, `error`…; None while it runs, or
    /// when its mod does not say).
    pub went_on: bool,
    pub turn_end: Option<&'a str>,
    /// The session shows another conversation than the one the limit stopped.
    pub elsewhere: bool,
    /// Its mod says less (up to 0.18.1): no turn, only `busy`.
    pub older_mod: bool,
    pub busy: bool,
    /// The account in use has no room.
    pub out: bool,
    /// The account in use is the one the session stopped on.
    pub same_account: bool,
    /// Settings: send without asking, and the delays.
    pub auto_send: bool,
    pub spontaneous_ms: i64,
    pub confirm_ms: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Stay,
    /// A turn started; then it is certain that the session goes on.
    WentOn,
    Proven,
    /// Out of the list, and why.
    Leaves(&'static str),
    /// No account for it: it waits for one. Then: it goes at this time.
    Wait,
    At(i64),
    /// Offered to the person.
    Offer,
    /// Ask its mod for the message: a new request, or the last one again.
    Ask,
    AskAgain,
    /// This try came to nothing, and why: another one later, or none.
    Failed(&'static str),
    GivesUp(&'static str),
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
/// A turn that lasted this long with no word of its end is no refusal: those come within a second.
const PROVEN_MS: i64 = 15_000;
/// How long a session that went on stays in the list.
const SHOWN_MS: i64 = 60_000;
/// A session whose mod is silent for this long is closed (one that lives comes back in seconds).
const CLOSED_MS: i64 = 120_000;

/// The delay before the next try, after `tries` that came to nothing one after the other; None
/// when it is time to give up (two hours) and tell the person.
pub fn retry_in(tries: u32) -> Option<i64> {
    let seconds = [15, 60, 300, 900, 1800, 3600];
    let i = tries.saturating_sub(1) as usize;
    seconds.get(i).map(|s| s * 1000)
}

/// What a stopped session needs now.
pub fn next(e: &Entry, l: &Look) -> Step {
    use EntryState::*;
    let since = |t: i64| l.now - t;
    if !l.connected {
        // A sleep, a reload, a service that just started: its mod comes back within seconds.
        return match e.gone_ms.map_or(0, since) {
            t if t >= DAY_MS => Step::Forget,
            t if t >= CLOSED_MS && !e.closed => Step::Leaves("closed"),
            _ => Step::Stay,
        };
    }
    if e.state == Resumed {
        return match l.turn_end {
            _ if e.proven && since(e.updated_ms) >= SHOWN_MS => Step::Forget,
            _ if e.proven => Step::Stay,
            // Not a limit (that would be another stop): the network, an overloaded API.
            Some("error") => Step::Failed("api error"),
            None if since(e.updated_ms) < PROVEN_MS => Step::Stay,
            _ => Step::Proven,
        };
    }
    if l.went_on {
        return Step::WentOn;
    }
    if l.elsewhere {
        return Step::Leaves("another conversation");
    }
    // Never on an account that is still out, but for the person's own « Send ».
    if l.out && (e.state == Pending || e.state == Ready || (e.asked() && !e.go)) {
        return Step::Wait;
    }
    let again = |after: i64| {
        if since(e.given_ms) >= after {
            Step::AskAgain
        } else {
            Step::Stay
        }
    };
    match e.state {
        Waiting if !l.out => {
            let soon = e.resets_at_ms.is_none_or(|t| t - e.blocked_at_ms < DAY_MS);
            let own = l.same_account && soon && !e.menu && !e.by_hand;
            let wait = if own { OWN_CONTINUE_WAIT_MS } else { 0 };
            Step::At(l.now + wait.max(l.spontaneous_ms))
        }
        Pending if l.now < e.ready_at_ms => Step::Stay,
        // An older mod does not tell a turn from a command: asked once it is idle.
        Pending if l.older_mod && l.busy => Step::Stay,
        Pending | Ready if l.auto_send || e.go => Step::Ask,
        Pending => Step::Offer,
        Sending if e.request.is_none() => Step::Ask,
        Sending if e.held => again(HELD_AGAIN_MS),
        Sending if since(e.asked_ms) >= NO_ANSWER_MS => Step::Failed("no answer"),
        Sending => again(GIVE_AGAIN_MS),
        NeedsYou => again(HELD_AGAIN_MS),
        Sent if since(e.updated_ms) < l.confirm_ms => Step::Stay,
        // Without word of its turns, a second message could follow a first one that did go.
        Sent if l.older_mod => Step::GivesUp("not restarted"),
        Sent => Step::Failed("not restarted"),
        Waiting | Ready | Failed | Resumed => Step::Stay,
    }
}

/// The limit a conversation stopped on, from the end of its transcript: its last answer, when that
/// is one. Rows as Claude Code 2.1.341 to 2.1.352 writes them; another shape says nothing.
pub fn last_stop(transcript: &str) -> Option<LastTurn> {
    let rows = transcript.lines().rev();
    let rows = rows.filter_map(|l| serde_json::from_str::<Value>(l).ok());
    // Claude Code adds an answer of its own when it opens the conversation again.
    let own =
        |r: &Value| r.pointer("/message/content/0/text") == Some(&json!("No response requested."));
    let main = |r: &Value| r["type"] == "assistant" && r["isSidechain"] != true && !own(r);
    let row = rows.into_iter().find(main)?;
    let info = row.pointer("/apiErrorParams/rate_limit_info")?;
    let at = chrono::DateTime::parse_from_rfc3339(row["timestamp"].as_str()?).ok()?;
    let kind = info["rateLimitType"].as_str();
    let kind = kind.filter(|k| matches!(*k, "five_hour" | "seven_day"));
    let resets = info["resetsAt"].as_i64().map(|s| s * 1000);
    (row["apiError"] == "usage_limit_reached")
        .then(|| LastTurn::limit(kind.map(str::to_string), resets, at.timestamp_millis()))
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
        .filter(|e| !e.session.is_empty())
        .map(|mut e| {
            // Its mod is not back yet.
            e.gone_ms = Some(now);
            (e.session.clone(), e)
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

    fn look(now: i64) -> Look<'static> {
        Look {
            now,
            connected: true,
            auto_send: true,
            spontaneous_ms: 10_000,
            confirm_ms: 20_000,
            ..Default::default()
        }
    }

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
        assert_eq!(next(&entry(Waiting), &same), own);
        // …unless its menu ran, or the reset was more than a day away.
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
        assert_eq!(next(&e, &by_hand), Step::Offer);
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
            older_mod: true,
            busy: true,
            ..look(10_000)
        };
        assert_eq!(next(&e, &old), Step::Stay);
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
    fn a_message_with_no_turn_is_asked_for_again() {
        let e = asked(Sent);
        assert_eq!(next(&e, &look(29_000)), Step::Stay);
        assert_eq!(next(&e, &look(30_000)), Step::Failed("not restarted"));
        // An older mod does not say that a turn started: never a second message then.
        let old = Look {
            older_mod: true,
            ..look(30_000)
        };
        assert_eq!(next(&e, &old), Step::GivesUp("not restarted"));
    }

    #[test]
    fn an_answer_ends_a_stop_a_turn_that_fails_does_not() {
        for state in [Waiting, Pending, Ready, Sending, Sent, NeedsYou, Failed] {
            let turn = Look {
                went_on: true,
                ..look(12_000)
            };
            assert_eq!(next(&asked(state.clone()), &turn), Step::WentOn);
            let elsewhere = Look {
                elsewhere: true,
                ..look(12_000)
            };
            let gone = Step::Leaves("another conversation");
            assert_eq!(next(&asked(state), &elsewhere), gone);
        }
        let mut e = entry(Resumed);
        let ends = |now, turn_end| Look {
            turn_end,
            ..look(now)
        };
        assert_eq!(next(&e, &ends(11_000, None)), Step::Stay);
        assert_eq!(next(&e, &ends(11_000, Some("answer"))), Step::Proven);
        assert_eq!(next(&e, &ends(11_000, Some("aborted"))), Step::Proven);
        let failed = Step::Failed("api error");
        assert_eq!(next(&e, &ends(11_000, Some("error"))), failed);
        assert_eq!(next(&e, &ends(25_000, None)), Step::Proven);
        e.proven = true;
        assert_eq!(next(&e, &ends(69_000, Some("error"))), Step::Stay);
        assert_eq!(next(&e, &ends(70_000, None)), Step::Forget);
    }

    #[test]
    fn a_silent_mod_loses_nothing_for_a_day() {
        let e = Entry {
            gone_ms: Some(0),
            ..asked(Sending)
        };
        let silent = |now| Look {
            connected: false,
            ..look(now)
        };
        assert_eq!(next(&e, &silent(119_000)), Step::Stay);
        assert_eq!(next(&e, &silent(120_000)), Step::Leaves("closed"));
        let closed = Entry { closed: true, ..e };
        assert_eq!(next(&closed, &silent(DAY_MS - 1)), Step::Stay);
        assert_eq!(next(&closed, &silent(DAY_MS)), Step::Forget);
    }

    #[test]
    fn the_delays_grow_and_end() {
        let all: Vec<_> = (1..=7).map(retry_in).collect();
        assert_eq!(all[0], Some(15_000));
        assert!(all[..6].windows(2).all(|w| w[0] < w[1]));
        assert_eq!(all[6], None);
    }

    /// Rows Claude Code 2.1.352 wrote in a sandbox, with fake data: a five-hour limit, a server
    /// error, a model's weekly limit, a weekly limit, a passing refusal, an answer.
    #[test]
    fn a_transcript_says_what_stopped_a_conversation() {
        let rows = include_str!("../tests/fixtures/transcript-stops.jsonl");
        let rows: Vec<&str> = rows.lines().collect();
        let stop = |n: usize| last_stop(&rows[..n].join("\n"));
        let five = stop(1).unwrap();
        assert_eq!(five.limit_kind.as_deref(), Some("five_hour"));
        assert_eq!(five.resets_at_ms, Some(1_797_947_694_000));
        assert_eq!(five.ended_at_ms, Some(1_797_940_495_124));
        assert_eq!(stop(2), None);
        // A model's week is no window of the session: the service reads the account for it.
        assert_eq!(stop(3).unwrap().limit_kind, None);
        assert_eq!(stop(4).unwrap().limit_kind.as_deref(), Some("seven_day"));
        assert_eq!(stop(5), None);
        assert_eq!(stop(6), None);
        // The rows Claude Code adds after it, and a subagent's.
        let opened = r#"{"type":"assistant","message":{"model":"<synthetic>","content":[{"type":"text","text":"No response requested."}]}}"#;
        let agent = r#"{"type":"assistant","isSidechain":true,"message":{"model":"claude-opus-5-5","content":[]}}"#;
        let more = [rows[3], opened, agent, "{\"type\":\"user\"}", "cut sh"];
        assert!(last_stop(&more.join("\n")).is_some());
        assert_eq!(last_stop(""), None);
    }

    #[test]
    fn the_list_comes_back_from_disk() {
        let root = std::env::temp_dir().join(format!("bascule-resume-{}", std::process::id()));
        let mut p = Paths::from_env();
        p.state = root.clone();
        std::fs::create_dir_all(&root).unwrap();
        assert!(load(&p, 5).is_empty());
        let mut list = BTreeMap::new();
        for (id, state) in [("a", Waiting), ("b", Resumed)] {
            let e = Entry {
                session: id.into(),
                ..asked(state)
            };
            list.insert(id.to_string(), e);
        }
        crate::store::atomic_write(&file(&p), &to_disk(&list)).unwrap();
        let back = load(&p, 5);
        assert_eq!(back.keys().collect::<Vec<_>>(), ["a"]);
        assert_eq!(back["a"].gone_ms, Some(5));
        assert_eq!(back["a"].state, Waiting);
        // What cannot be read is left out, and does not stop the service.
        for broken in ["", "{", "[{\"session\": 1}, 3, {\"session\": \"c\"}]"] {
            std::fs::write(file(&p), broken).unwrap();
            assert!(load(&p, 5).len() <= 1);
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
