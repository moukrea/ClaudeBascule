//! The turns the API failed with no limit involved: which sessions they cut, and what has them go on.

use super::resume::{closes, dismiss, due, look_again, requests, send, shown, wait};
use super::*;
use crate::resume::Cut;

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;

/// The turn of s1 ends on this row, after minutes of Claude Code's own tries.
fn cut_by(d: &mut Daemon, end: Value) {
    let began = now_ms() - 200_000;
    writes(d, "abc", &[prompt("human", began - 10), end]);
    let its = json!({"conversation": "abc", "turn_at_ms": began, "turn_end": "error"});
    stands(d, "s1", its);
    turn(d);
}

fn failure(name: &str, status: Option<u16>) -> Value {
    let mut row = api_error(now_ms(), name);
    row["apiErrorStatus"] = json!(status);
    row
}

/// A 401 in Anthropic's own words.
fn unauthorized() -> Value {
    let mut row = failure("authentication_failed", Some(401));
    row["apiErrorType"] = json!("authentication_error");
    row
}

/// The wait before the next try, in seconds.
fn next_in(d: &mut Daemon) -> i64 {
    (wait(d, "s1") + 500) / 1000
}

/// What the quotas' reads bring from now on, and one of the account in use.
fn reads(d: &mut Daemon, error: Option<&'static str>) {
    let u = usage(&[("five_hour", 40.0), ("seven_day", 20.0)]);
    d.reader.source.fetch = Arc::new(move |_, _| match error {
        Some(e) => Err(anyhow::anyhow!(e)),
        None => Ok(u.clone()),
    });
    d.backoff.clear();
    d.read_at.clear();
    d.read_account("perso");
}

const NOBODY: Option<&str> = Some("usage: request failed: no route");
const OVERLOADED: Option<&str> = Some("usage: HTTP 529");

/// The mod says that the message went, or why not.
fn answers(d: &mut Daemon, id: &str, request: &Value, outcome: &str, note: Option<&str>) {
    let turn_at_ms = d.sessions[id].turn_at_ms;
    let request = json!({"id": request, "outcome": outcome, "note": note});
    let its = json!({"conversation": "abc", "turn_at_ms": turn_at_ms, "turn_end": "error", "request": request});
    stands(d, id, its);
    d.mod_tick();
}

/// The message went, and its turn runs.
fn goes(d: &mut Daemon) -> i64 {
    due(d, "s1");
    let id = asked(d, "s1")["id"].clone();
    answers(d, "s1", &id, "sent", None);
    let at = later();
    writes(d, "abc", &[prompt("plugin", at)]);
    let its = json!({"conversation": "abc", "turn_at_ms": at, "turn_end": null, "status": "busy"});
    stands(d, "s1", its);
    turn(d);
    at
}

/// That turn ends on this row.
fn ends_on(d: &mut Daemon, began: i64, end: Value) {
    std::thread::sleep(Duration::from_millis(3));
    let mut end = end;
    end["timestamp"] = row("x", now_ms(), json!({}))["timestamp"].clone();
    writes(d, "abc", &[end]);
    let its = json!({"conversation": "abc", "turn_at_ms": began, "turn_end": "error"});
    stands(d, "s1", its);
    turn(d);
}

/// A cut session with room on both accounts.
fn cut(tag: &str, end: Value) -> (Daemon, Tmp) {
    let (mut d, t) = daemon(tag, true);
    numbers(&mut d, "perso", &[("five_hour", 40.0), ("seven_day", 20.0)]);
    d.backoff.clear();
    cut_by(&mut d, end);
    (d, t)
}

/// The message went, and the turn it started ends on this row.
fn fails_again(d: &mut Daemon, end: Value) {
    let began = goes(d);
    ends_on(d, began, end);
}

/// Time passes for a cut that waits.
fn passes(d: &mut Daemon, ms: i64) {
    let e = listed(d, "s1");
    e.cut_ms = e.cut_ms.map(|t| t - ms);
}

/// Seen in the lab: the network goes for longer than Claude Code's own tries, or the API, and the session
/// stays at « Send a message to try again » for ever.
#[test]
fn a_session_an_outage_cut_goes_on_by_itself() {
    for (tag, name, status) in [
        ("overloaded", "server_error", Some(529)),
        ("network", "server_error", None),
        ("portal", "unknown", None),
        ("gateway", "unknown", Some(502)),
        // A page of the network's, not a word of Anthropic's on the sign-in.
        ("filter", "authentication_failed", Some(403)),
    ] {
        let (mut d, _t) = cut(&format!("cut-{tag}"), failure(name, status));
        assert_eq!(state(&mut d, "s1"), EntryState::Pending, "{tag}");
        assert!((10_000..=15_000).contains(&wait(&mut d, "s1")), "{tag}");
        due(&mut d, "s1");
        let c = asked(&d, "s1");
        // No limit cut it: its message says what did.
        let text = c["text"].as_str().unwrap();
        assert!(text.contains("an API error cut you off"), "{tag}: {text}");
        answers(&mut d, "s1", &c["id"], "sent", None);
        let at = later();
        writes(&d, "abc", &[prompt("plugin", at), answer(at + 2)]);
        stands(
            &d,
            "s1",
            json!({"conversation": "abc", "turn_at_ms": at, "turn_end": null}),
        );
        look_again(&mut d);
        assert_eq!(state(&mut d, "s1"), EntryState::Resumed, "{tag}");
        assert_eq!(events_of(&d, "resume.cut").len(), 1, "{tag}");
        assert!(told(&d).is_empty(), "{tag}");
    }
}

/// Only what Claude Code itself says was cut: never a turn the person stopped, a session that had
/// finished, one with nobody at its prompt, or a request that would be refused again.
#[test]
fn what_no_outage_cut_is_left_alone() {
    let ago = |ms: i64| api_error(now_ms() - ms, "server_error");
    let bare = json!({});
    for (tag, end, more) in [
        (
            "escape",
            row(
                "user",
                now_ms(),
                json!({"rowSource": "harness", "message": {"content": "[Request interrupted by user]"}}),
            ),
            json!({"turn_end": "aborted"}),
        ),
        ("finished", answer(now_ms()), json!({"turn_end": "answer"})),
        (
            "runs",
            failure("server_error", None),
            json!({"turn_end": null}),
        ),
        (
            "headless",
            failure("server_error", None),
            json!({"interactive": false}),
        ),
        (
            "too-long",
            failure("invalid_request", Some(400)),
            bare.clone(),
        ),
        ("bad-request", failure("unknown", Some(400)), bare.clone()),
        (
            "no-credit",
            failure("billing_error", Some(400)),
            bare.clone(),
        ),
        (
            "long-ago",
            ago(2 * HOUR),
            json!({"turn_at_ms": now_ms() - 3 * HOUR}),
        ),
        ("before-this-turn", ago(300_000), bare.clone()),
        (
            "older-mod",
            failure("server_error", None),
            json!({"kind": "hello", "protocol": 1}),
        ),
        ("nothing-said", answer(now_ms() - 300_000), bare.clone()),
        // In the middle of an answer: no status, but a word of its own.
        (
            "filtered",
            {
                let mut row = failure("unknown", None);
                row["apiErrorType"] = json!("invalid_request_error");
                row
            },
            bare,
        ),
    ] {
        let (mut d, _t) = daemon(&format!("not-cut-{tag}"), true);
        numbers(&mut d, "perso", &[("five_hour", 40.0)]);
        let began = now_ms() - 200_000;
        writes(&d, "abc", &[prompt("human", began - 10), end]);
        let mut its = json!({"conversation": "abc", "turn_at_ms": began, "turn_end": "error"});
        for (k, v) in more.as_object().unwrap() {
            its[k] = v.clone();
        }
        for _ in 0..3 {
            stands(&d, "s1", its.clone());
            turn(&mut d);
        }
        assert!(d.resume.is_empty(), "{tag}: {:?}", d.resume);
    }
    // Claude Code works with an API key: no sign-in made here changes anything. An outage is one all the same.
    for (name, taken) in [("authentication_failed", false), ("server_error", true)] {
        let (mut d, _t) = daemon(&format!("not-cut-key-{taken}"), true);
        *d.auth.other.lock().unwrap() = Some("an API key".into());
        numbers(&mut d, "perso", &[("five_hour", 40.0)]);
        let row = if taken {
            failure(name, Some(529))
        } else {
            unauthorized()
        };
        cut_by(&mut d, row);
        assert_eq!(d.resume.len(), usize::from(taken), "{name}");
    }
    // The person typed since: their prompt is what counts.
    let (mut d, _t) = daemon("not-cut-typed", true);
    writes(
        &d,
        "abc",
        &[failure("server_error", None), prompt("human", now_ms() + 5)],
    );
    let its = json!({"conversation": "abc", "turn_at_ms": now_ms() - 9_000, "turn_end": "error"});
    stands(&d, "s1", its);
    turn(&mut d);
    assert!(d.resume.is_empty());
}

/// An outage can last a night: tried each hour then, and given up a day after the cut, however many tries that
/// makes. The person is told, once.
#[test]
fn an_outage_is_tried_for_a_day_and_its_end_is_told() {
    let (mut d, _t) = cut("cut-long", failure("server_error", Some(529)));
    assert_eq!(events_of(&d, "resume.cut").len(), 1);
    d.events.clear();
    let mut waits = vec![];
    while state(&mut d, "s1") == EntryState::Pending && waits.len() < 60 {
        let next = next_in(&mut d);
        waits.push(next);
        // Claude Code's own tries take three minutes more.
        passes(&mut d, next * 1000 + 180_000);
        assert!(told(&d).is_empty(), "{waits:?}");
        fails_again(&mut d, failure("server_error", None));
    }
    assert_eq!(waits[..6], [15, 60, 300, 900, 1_800, 3_600]);
    assert!(waits[6..].iter().all(|w| *w == 3_600), "{waits:?}");
    let hours = waits.iter().sum::<i64>() / 3_600;
    assert!((21..=24).contains(&hours), "{hours} h: {waits:?}");
    assert_eq!(state(&mut d, "s1"), EntryState::Failed);
    assert_eq!(told(&d).len(), 1);
    assert_eq!(events_of(&d, "resume.cut").len(), 0, "one cut, all along");
}

/// It works for a moment, or for ten minutes, and is cut again at the same step, for ever: later each time, or a
/// night of that takes a week's quota.
#[test]
fn a_cut_that_comes_back_each_time_waits_longer_each_time() {
    let (mut d, _t) = cut("cut-again", failure("server_error", Some(500)));
    let mut waits = vec![next_in(&mut d)];
    for _ in 0..3 {
        let at = goes(&mut d);
        writes(&d, "abc", &[answer(at + 1)]);
        look_again(&mut d);
        assert_eq!(state(&mut d, "s1"), EntryState::Resumed);
        // Eleven minutes of work: it left the list.
        d.resume.clear();
        turn(&mut d);
        ends_on(&mut d, at, failure("server_error", Some(500)));
        assert_eq!(state(&mut d, "s1"), EntryState::Pending);
        waits.push(next_in(&mut d));
    }
    assert_eq!(waits, [15, 60, 300, 900]);
    // The day runs from the first cut.
    let at = goes(&mut d);
    listed(&mut d, "s1").cut_ms = Some(now_ms() - DAY);
    writes(&d, "abc", &[answer(at + 1)]);
    look_again(&mut d);
    ends_on(&mut d, at, failure("server_error", Some(500)));
    assert_eq!(state(&mut d, "s1"), EntryState::Failed);
    // A turn that ends well, or that the person stops: the next cut is a new one.
    for how in ["answer", "aborted"] {
        let (mut d, _t) = cut(
            &format!("cut-well-{how}"),
            failure("server_error", Some(500)),
        );
        let at = goes(&mut d);
        writes(&d, "abc", &[answer(at + 1)]);
        look_again(&mut d);
        let its = json!({"conversation": "abc", "turn_at_ms": at, "turn_end": how});
        stands(&d, "s1", its);
        turn(&mut d);
        d.resume.clear();
        let began = later();
        writes(&d, "abc", &[prompt("human", began)]);
        ends_on(&mut d, began, failure("server_error", None));
        assert_eq!(next_in(&mut d), 15, "{how}");
    }
}

/// A night without a network: nobody would answer, and each message would stay in the conversation with its
/// error. The service's own reads say when it is back.
#[test]
fn without_a_network_nothing_is_sent_until_it_is_back() {
    let (mut d, _t) = cut("cut-offline", failure("server_error", None));
    assert!(!d.read_at.contains_key("perso"), "looked at now");
    reads(&mut d, NOBODY);
    assert!(d.offline());
    for _ in 0..3 {
        due(&mut d, "s1");
        assert_eq!(requests(&d, "s1"), 0);
        assert!((200_000..=300_000).contains(&wait(&mut d, "s1")));
        let e = listed(&mut d, "s1");
        assert_eq!((e.state.clone(), e.tries), (EntryState::Pending, 1));
        assert!(e.note.as_ref().unwrap().contains("next try: "));
    }
    // The next read is not five minutes away, however long that lasted.
    d.failures.insert("perso".into(), 20);
    reads(&mut d, NOBODY);
    let next = d.retry_at["perso"] - Instant::now();
    assert!(next <= Duration::from_secs(60), "{next:?}");
    reads(&mut d, None);
    assert!(wait(&mut d, "s1") <= 5_000);
    due(&mut d, "s1");
    asked(&d, "s1");
    // It never came back: a last try, in case the service is wrong, and the end.
    let (mut d, _t) = cut("cut-offline-day", failure("server_error", None));
    reads(&mut d, NOBODY);
    passes(&mut d, DAY);
    fails_again(&mut d, failure("server_error", None));
    assert_eq!(state(&mut d, "s1"), EntryState::Failed);
}

/// The lid closed for the night, a pause Anthropic asked for: the last numbers are hours old, and the reads
/// worked until then all the same.
#[test]
fn however_old_the_last_numbers_are_the_network_is_missed() {
    let old = |d: &mut Daemon| {
        for v in d.accounts.values_mut() {
            v.usage.as_mut().unwrap().fetched_at = now_ms() - 9 * HOUR;
        }
    };
    let (mut d, _t) = daemon("cut-asleep", true);
    old(&mut d);
    d.ticked_ms = now_ms() - 8 * HOUR;
    cut_by(&mut d, failure("server_error", None));
    reads(&mut d, NOBODY);
    due(&mut d, "s1");
    assert_eq!((d.offline(), requests(&d, "s1")), (true, 0));
    // The account in use is paused: another one says it.
    let (mut d, _t) = daemon("cut-paused", true);
    old(&mut d);
    let hour = Instant::now() + Duration::from_secs(3600);
    d.backoff = [("perso".to_string(), hour)].into();
    d.reader.source.fetch = Arc::new(|_, _| anyhow::bail!("usage: request failed: no route"));
    cut_by(&mut d, failure("server_error", None));
    d.read_due(false);
    read_all(&mut d);
    due(&mut d, "s1");
    assert_eq!((d.offline(), requests(&d, "s1")), (true, 0));
}

/// Where the service is no judge of it, the tries go on: Anthropic answers it, with an error or a 429; it could
/// never read an account either (a proxy only Claude Code knows); a session was answered since; or Claude Code
/// itself was, by a server in trouble.
#[test]
fn what_the_service_cannot_reach_claude_code_may() {
    for tag in ["server", "paused", "never-read", "answered", "heard"] {
        let status = (tag == "heard").then_some(529);
        let (mut d, _t) = cut(&format!("cut-reach-{tag}"), failure("server_error", status));
        if tag == "never-read" {
            d.accounts.values_mut().for_each(|v| v.usage = None);
        }
        let said = match tag {
            "server" => OVERLOADED,
            "paused" => Some("usage: HTTP 429, retry after 600s"),
            _ => NOBODY,
        };
        reads(&mut d, said);
        if tag == "answered" {
            assert!(d.offline());
            let its = json!({"conversation": "abd", "turn_at_ms": later(), "turn_end": "answer"});
            stands(&d, "s2", its);
            d.mod_tick();
        }
        assert_eq!(d.offline(), tag == "heard", "{tag}");
        due(&mut d, "s1");
        asked(&d, "s1");
    }
}

/// The service reads the accounts again: the next try is not an hour away. In an incident, the reads come and go:
/// one that was brought forward and failed all the same is followed by one that waits its own time, and the
/// session is not given up the sooner.
#[test]
fn when_the_accounts_can_be_read_again_a_cut_session_does_not_wait_its_hour() {
    let (mut d, _t) = cut("cut-back", failure("server_error", Some(529)));
    let mut waits = vec![];
    for _ in 0..30 {
        reads(&mut d, OVERLOADED);
        reads(&mut d, None);
        // Again: the same try is brought forward once.
        let next = next_in(&mut d);
        reads(&mut d, OVERLOADED);
        reads(&mut d, None);
        assert_eq!(next_in(&mut d), next);
        waits.push(next);
        fails_again(&mut d, failure("server_error", Some(529)));
        assert_eq!(state(&mut d, "s1"), EntryState::Pending, "{waits:?}");
    }
    assert_eq!(waits[..7], [5, 60, 5, 900, 5, 3_600, 5], "{waits:?}");
}

/// What failed works again: what was given up meanwhile goes on too, as after a limit (#72). Not a conversation
/// the API refuses for good.
#[test]
fn what_was_given_up_goes_on_when_what_failed_works_again() {
    for way in ["reads", "sign-in", "switch", "refused-for-good"] {
        let outage = matches!(way, "reads" | "refused-for-good");
        let row = || {
            if outage {
                failure("server_error", None)
            } else {
                unauthorized()
            }
        };
        let (mut d, _t) = daemon(&format!("cut-given-up-{way}"), true);
        numbers(&mut d, "perso", &[("five_hour", 40.0), ("seven_day", 20.0)]);
        let its = json!([{"kind": "five_hour", "percent": 40.0, "resets_at_ms": null}]);
        stands(&d, "s1", json!({"conversation": "abc", "limits": its}));
        d.mod_tick();
        cut_by(&mut d, row());
        if way == "refused-for-good" {
            fails_again(&mut d, failure("unknown", Some(400)));
        } else if outage {
            passes(&mut d, DAY);
            fails_again(&mut d, row());
        } else {
            let mut waits = vec![];
            while state(&mut d, "s1") == EntryState::Pending && waits.len() < 9 {
                waits.push(next_in(&mut d));
                fails_again(&mut d, row());
            }
            assert_eq!(waits, [15, 60, 300, 900, 1_800, 3_600]);
        }
        assert_eq!(state(&mut d, "s1"), EntryState::Failed, "{way}");
        assert_eq!(told(&d).len(), 1, "{way}");
        match way {
            "sign-in" => {
                let again = oauth("RT-perso-again");
                d.paths.main.set_oauth(Some(&again)).unwrap();
                d.handle(Cmd::Restate);
            }
            "switch" => drop(d.do_switch("pro", "", false).unwrap()),
            _ => {
                reads(&mut d, NOBODY);
                reads(&mut d, None);
            }
        }
        if way == "refused-for-good" {
            turn(&mut d);
            assert_eq!(state(&mut d, "s1"), EntryState::Failed);
            continue;
        }
        due(&mut d, "s1");
        asked(&d, "s1");
        let e = listed(&mut d, "s1");
        assert_eq!(
            (e.tries, e.cut_ms, e.note.clone()),
            (0, None, None),
            "{way}"
        );
    }
}

/// The API is back, and refuses the conversation: no other try can help, and the person hears of it now, in
/// words.
#[test]
fn a_conversation_refused_for_good_behind_an_outage_is_told_at_once() {
    for (name, status) in [
        ("unknown", 400),
        ("model_not_found", 404),
        ("max_output_tokens", 0),
    ] {
        let (mut d, _t) = cut(
            &format!("cut-then-{status}"),
            failure("server_error", Some(529)),
        );
        let status = Some(status).filter(|s| *s > 0);
        fails_again(&mut d, failure(name, status));
        assert_eq!(state(&mut d, "s1"), EntryState::Failed, "{name}");
        let said = told(&d);
        assert_eq!(said.len(), 1, "{name}");
        assert!(said[0].contains("cannot go on from there"), "{said:?}");
    }
}

/// « Dismiss », while Claude Code still tries for minutes: that turn's failure is no new cut. Nor when the
/// conversation is opened again on it.
#[test]
fn dismissed_while_a_try_is_under_way_it_stays_so() {
    let (mut d, _t) = cut("cut-dismissed", failure("server_error", Some(529)));
    let at = goes(&mut d);
    dismiss(&mut d, "s1");
    ends_on(&mut d, at, failure("server_error", Some(529)));
    turn(&mut d);
    assert!(shown(&d).is_empty());
    closes(&d, "s1");
    opens_again(&d, "s2", "abc");
    turn(&mut d);
    assert!(shown(&d).is_empty());
    // A prompt of theirs since: another turn, another cut.
    let began = later();
    writes(
        &d,
        "abc",
        &[prompt("human", began), failure("server_error", None)],
    );
    let its = json!({"conversation": "abc", "turn_at_ms": began, "turn_end": "error"});
    stands(&d, "s2", its);
    turn(&mut d);
    assert_eq!(shown(&d), ["s2"]);
}

/// The person stopped the session, then a command in the background ended, and the turn that says so failed.
/// Claude Code takes no message after a stop of theirs: it is theirs to go on, and nobody is told.
#[test]
fn a_session_the_person_stopped_leaves_the_list() {
    let (mut d, _t) = cut("cut-stopped", failure("server_error", Some(529)));
    due(&mut d, "s1");
    let id = asked(&d, "s1")["id"].clone();
    let words = "the session was stopped and nobody has sent input since";
    answers(&mut d, "s1", &id, "refused", Some(words));
    for _ in 0..3 {
        turn(&mut d);
        assert!(d.resume.is_empty() && told(&d).is_empty());
    }
}

/// Thirty sessions the same outage cut, due together: one after the other, however late the service turns, or
/// Anthropic would refuse them. The person's own « Send » waits for nobody.
#[test]
fn the_sessions_of_one_outage_do_not_go_all_at_once() {
    let (mut d, _t) = daemon("cut-many", true);
    numbers(&mut d, "perso", &[("five_hour", 40.0), ("seven_day", 20.0)]);
    let began = now_ms() - 200_000;
    let ids: Vec<String> = (0..30).map(|n| format!("s{n}")).collect();
    for id in &ids {
        let row = failure("server_error", None);
        writes(&d, &format!("c-{id}"), &[prompt("human", began - 10), row]);
        stands(&d, id, json!({"turn_at_ms": began, "turn_end": "error"}));
    }
    turn(&mut d);
    let went = |d: &Daemon| {
        let asked = |e: &&Entry| e.state == EntryState::Sending;
        d.resume.values().filter(asked).count()
    };
    for n in 1..=3 {
        // The service was held up: every one of them is due.
        for id in &ids {
            listed(&mut d, id).ready_at_ms -= HOUR;
        }
        d.process_resume();
        d.process_resume();
        assert_eq!(went(&d), n);
        d.cuts.next_ms -= 2_000;
    }
    let left = d.resume.values().find(|e| e.state == EntryState::Pending);
    let theirs = left.unwrap().session.clone();
    d.process_resume();
    send(&mut d, &theirs, None);
    assert_eq!(listed(&mut d, &theirs).state, EntryState::Sending);
}

/// Ten sessions cut one after the other: the account in use is not read ten times in ten seconds.
#[test]
fn sessions_cut_one_after_the_other_read_the_account_once() {
    let (mut d, _t) = daemon("cut-reads", true);
    numbers(&mut d, "perso", &[("five_hour", 40.0), ("seven_day", 20.0)]);
    d.reader.apart = Duration::from_secs(20);
    d.backoff.clear();
    let asked = Arc::new(Mutex::new(vec![]));
    let names = asked.clone();
    d.reader.how = Arc::new(move |job: &crate::daemon::reads::Job| {
        names.lock().unwrap().push(job.name().to_string());
        let u = usage(&[("five_hour", 40.0), ("seven_day", 20.0)]);
        crate::daemon::reads::Read::made(job, Ok(u))
    });
    let long_ago = Instant::now().checked_sub(Duration::from_secs(60));
    for name in ["perso", "pro"] {
        d.read_at.insert(name.into(), long_ago.unwrap());
    }
    let began = now_ms() - 200_000;
    for n in 0..10 {
        let row = failure("server_error", Some(529));
        writes(&d, &format!("c-s{n}"), &[prompt("human", began - 10), row]);
        stands(
            &d,
            &format!("s{n}"),
            json!({"turn_at_ms": began, "turn_end": "error"}),
        );
        turn(&mut d);
        d.accounts_tick();
        read_all(&mut d);
    }
    assert_eq!(d.resume.len(), 10);
    let of = |name: &str| asked.lock().unwrap().iter().filter(|n| *n == name).count();
    assert_eq!(of("perso"), 1, "{:?}", asked.lock().unwrap());
    let left = d.retry_at["perso"] - Instant::now();
    assert!(left <= Duration::from_secs(20), "{left:?}");
}

/// A key of its shell's, which the service does not see, is refused: the account in use has nothing to do with
/// it. A session on a subscription has usage windows in its reports.
#[test]
fn a_sign_in_that_is_not_ours_is_left_alone() {
    for (tag, limits, taken) in [
        ("key", json!([]), false),
        (
            "ours",
            json!([{"kind": "five_hour", "percent": 40.0, "resets_at_ms": null}]),
            true,
        ),
    ] {
        let (mut d, _t) = daemon(&format!("cut-of-{tag}"), true);
        numbers(&mut d, "perso", &[("five_hour", 40.0)]);
        stands(&d, "s1", json!({"conversation": "abc", "limits": limits}));
        d.mod_tick();
        cut_by(&mut d, unauthorized());
        assert_eq!(d.resume.len(), usize::from(taken), "{tag}");
    }
    // Claude Code on a key, by its settings, and the account of the list signed out: an outage is over for it
    // when it is.
    let (mut d, _t) = daemon("cut-on-a-key", true);
    *d.auth.other.lock().unwrap() = Some("an API key".into());
    d.paths.main.set_oauth(Some(&ended())).unwrap();
    d.handle(Cmd::Restate);
    cut_by(&mut d, failure("server_error", Some(529)));
    due(&mut d, "s1");
    asked(&d, "s1");
}

/// A process that opens a conversation (`--resume`), with no turn of its own there.
fn opens_again(d: &Daemon, id: &str, conversation: &str) {
    let its = json!({"kind": "hello", "conversation": conversation, "turn_at_ms": null, "turn_end": null,
        "started_ms": later()});
    stands(d, id, its);
}

/// The terminal is closed on a cut conversation, which is opened again: the list has it, or it had left.
#[test]
fn a_cut_conversation_goes_on_where_it_is_opened_again() {
    for (tag, left, under_way) in [
        ("known", false, false),
        ("left", true, false),
        ("sent", false, true),
    ] {
        let (mut d, _t) = cut(
            &format!("cut-reopened-{tag}"),
            failure("server_error", Some(529)),
        );
        if under_way {
            // Killed in the middle of a try: it ends on our message.
            goes(&mut d);
        }
        std::thread::sleep(Duration::from_millis(5));
        closes(&d, "s1");
        turn(&mut d);
        if left {
            listed(&mut d, "s1").gone_ms = Some(now_ms() - 130_000);
            turn(&mut d);
            assert!(d.resume.is_empty());
        } else {
            listed(&mut d, "s1").gone_ms = Some(now_ms() - 20_000);
        }
        opens_again(&d, "s2", "abc");
        turn(&mut d);
        assert_eq!(listed(&mut d, "s2").session, "s2", "{tag}");
        due(&mut d, "s2");
        let c = asked(&d, "s2");
        assert!(c["text"]
            .as_str()
            .unwrap()
            .contains("an API error cut you off"));
    }
}

/// `/resume` in a session that worked in another conversation since: that turn says nothing of this one.
#[test]
fn a_cut_conversation_goes_on_in_a_session_that_had_turns_of_its_own() {
    let (mut d, _t) = cut("cut-inside", failure("server_error", Some(529)));
    closes(&d, "s1");
    d.resume.clear();
    let worked = json!({"conversation": "abd", "turn_at_ms": later(), "turn_end": "answer"});
    stands(&d, "s2", worked.clone());
    turn(&mut d);
    std::thread::sleep(Duration::from_millis(5));
    let mut shows = worked;
    shows["conversation"] = json!("abc");
    stands(&d, "s2", shows.clone());
    turn(&mut d);
    due(&mut d, "s2");
    let c = asked(&d, "s2");
    // The mod compares the turns it saw with that time.
    assert!(c["at_ms"].as_i64() > shows["turn_at_ms"].as_i64(), "{c}");
}

/// The agents view moves it to a process of its own, under another id, with or without its rows.
#[test]
fn a_cut_conversation_goes_on_in_the_background() {
    let (mut d, _t) = cut("cut-moved", failure("server_error", Some(529)));
    let moved = json!({"type": "continued-in", "timestamp": row("x", later(), json!({}))["timestamp"],
        "continuedInSessionId": "abe"});
    closes(&d, "s1");
    opens_again(&d, "s2", "abe");
    turn(&mut d);
    // The row comes a moment after the process.
    writes(&d, "abc", &[moved]);
    turn(&mut d);
    let e = listed(&mut d, "s2");
    assert_eq!((e.conversation.as_str(), e.tries), ("abe", 1));
    due(&mut d, "s2");
    asked(&d, "s2");
}

/// An update: the service starts, then has the mods of the open sessions load again, and those forget their
/// turns. A session left on an old error is not one the person opens.
#[test]
fn an_update_wakes_no_old_failure() {
    let pid = std::process::id();
    let named = format!("abc.{pid}");
    for (before, protocol) in [("abc", 1), (named.as_str(), 2)] {
        let (mut d, _t) = daemon(&format!("cut-update-{protocol}"), true);
        numbers(&mut d, "perso", &[("five_hour", 40.0)]);
        let at = now_ms() - 10 * HOUR;
        let end = api_error(at, "server_error");
        writes(&d, "abc", &[prompt("human", at - 200_000), end]);
        let its = json!({"kind": "hello", "protocol": protocol, "conversation": "abc", "pid": pid,
            "started_ms": at - HOUR, "turn_at_ms": at - 200_000, "turn_end": "error"});
        stands(&d, before, its);
        turn(&mut d);
        assert!(d.resume.is_empty(), "{protocol}: before");
        let again = json!({"kind": "hello", "conversation": "abc", "pid": pid, "started_ms": later(),
            "turn_at_ms": null, "turn_end": null});
        stands(&d, &named, again);
        turn(&mut d);
        assert!(d.resume.is_empty(), "{protocol}: {:?}", d.resume);
    }
}

/// By the rules a limit has: one's copy waits for the person, and so does one opened more than a day later. One
/// that stood there since before the service is of the past after an hour.
#[test]
fn an_opened_conversation_follows_the_rules_of_a_limit() {
    for (tag, ago, before, expect) in [
        ("yesterday", 20 * HOUR, false, Some(None)),
        ("old", 30 * HOUR, false, Some(Some("old"))),
        ("stood-there", 2 * HOUR, true, None),
        ("just-before", HOUR / 2, true, Some(None)),
    ] {
        let (mut d, _t) = daemon(&format!("cut-opened-{tag}"), true);
        numbers(&mut d, "perso", &[("five_hour", 40.0)]);
        let at = now_ms() - ago;
        writes(
            &d,
            "abc",
            &[prompt("human", at - 10), api_error(at, "server_error")],
        );
        opens_again(&d, "s1", "abc");
        if before {
            // The service started after it.
            d.started_ms = now_ms() + 5;
        }
        turn(&mut d);
        let shown = d.resume.get("abc").map(|e| e.shown.clone());
        assert_eq!(shown, expect.map(|s| s.map(str::to_string)), "{tag}");
    }
    let (mut d, _t) = cut("cut-copied", failure("server_error", Some(529)));
    let rows = std::fs::read(d.paths.main.dir.join("projects/-w/abc.jsonl")).unwrap();
    // The same row, in every copy.
    let row = d.resume["abc"].stop_id.clone().unwrap();
    assert!(String::from_utf8_lossy(&rows).contains(&row));
    std::fs::write(d.paths.main.dir.join("projects/-w/abf.jsonl"), rows).unwrap();
    opens_again(&d, "s2", "abf");
    turn(&mut d);
    assert_eq!(d.resume["abf"].shown.as_deref(), Some("copy"));
    assert_eq!(d.resume["abc"].shown, None);
}

/// An outage, then a try that meets a model's limit: a limit stopped it, and its message says so. « Not your usage
/// limit » is the outage still.
#[test]
fn a_limit_met_behind_an_outage_is_a_limit() {
    for (words, cut_still) in [
        ("You've hit your Fable limit · resets Dec 26", false),
        (
            "API Error: Server is temporarily limiting requests (not your usage limit)",
            true,
        ),
    ] {
        let (mut d, _t) = cut(
            &format!("cut-limit-{cut_still}"),
            failure("server_error", Some(529)),
        );
        let at = goes(&mut d);
        let stop = json!({"at_ms": later(), "claim": null, "resets_at_ms": null, "message": words, "menu": true});
        let its =
            json!({"conversation": "abc", "turn_at_ms": at, "turn_end": "error", "stop": stop});
        stands(&d, "s1", its);
        turn(&mut d);
        let e = listed(&mut d, "s1").clone();
        assert_eq!(e.cut, cut_still.then_some(Cut::Outage), "{words}");
        assert_eq!(d.usual_text(&e).contains("limit"), !cut_still, "{words}");
        assert_eq!(e.tries, 2, "{words}");
    }
}

/// « Server is temporarily limiting requests (not your usage limit) »: an incident that answers 429 instead of 529
/// is one, and is tried for as long.
#[test]
fn a_passing_429_is_an_outage() {
    let (mut d, _t) = daemon("cut-429", true);
    numbers(&mut d, "perso", &[("five_hour", 40.0), ("seven_day", 20.0)]);
    let mut waits = vec![];
    for _ in 0..8 {
        let words = "API Error: Server is temporarily limiting requests (not your usage limit)";
        let stop = json!({"at_ms": later(), "claim": null, "resets_at_ms": null, "message": words, "menu": true});
        stands(&d, "s1", json!({"conversation": "abc", "stop": stop}));
        turn(&mut d);
        assert_eq!(state(&mut d, "s1"), EntryState::Pending, "{waits:?}");
        waits.push(next_in(&mut d));
        due(&mut d, "s1");
        asked(&d, "s1");
    }
    assert_eq!(waits, [15, 60, 300, 900, 1_800, 3_600, 3_600, 3_600]);
    assert!(told(&d).is_empty());
}

/// The account's sign-in ends in the middle of a turn: the service sees it at once, not at its next read.
#[test]
fn a_session_a_sign_in_that_ended_cut_goes_on_with_another_account() {
    let (mut d, _t) = daemon("cut-login", true);
    numbers(&mut d, "perso", &[("five_hour", 40.0), ("seven_day", 20.0)]);
    d.paths.main.set_oauth(Some(&ended())).unwrap();
    d.switched_at = None;
    cut_by(&mut d, failure("authentication_failed", None));
    d.accounts_tick();
    assert_eq!(d.active().as_deref(), Some("pro"));
    turn(&mut d);
    let text = asked(&d, "s1")["text"].clone();
    assert!(text.as_str().unwrap().contains("an API error cut you off"));
}

/// Nobody else has room: it waits for a sign-in, without a try, and goes on once there is one.
#[test]
fn a_session_a_sign_in_that_ended_cut_waits_for_the_next_one() {
    let (mut d, _t) = daemon("cut-login-none", true);
    all_out(&mut d);
    numbers(&mut d, "perso", &[("five_hour", 40.0), ("seven_day", 20.0)]);
    d.settings.auto_switch = false;
    d.paths.main.set_oauth(Some(&ended())).unwrap();
    d.switched_at = None;
    cut_by(&mut d, failure("authentication_failed", None));
    for _ in 0..3 {
        d.accounts_tick();
        due(&mut d, "s1");
        assert_eq!(state(&mut d, "s1"), EntryState::Waiting);
    }
    assert_eq!(requests(&d, "s1"), 0);
    d.paths
        .main
        .set_oauth(Some(&oauth("RT-perso-again")))
        .unwrap();
    d.handle(Cmd::Restate);
    turn(&mut d);
    turn(&mut d);
    asked(&d, "s1");
    assert_eq!(listed(&mut d, "s1").tries, 0);
}

/// One stop, one entry, whatever starts again: what the person dismissed, or what was given up, stays so.
#[test]
fn a_cut_is_taken_once() {
    let (mut d, _t) = cut("cut-once", failure("server_error", None));
    listed(&mut d, "s1").tries = 3;
    d.save_resume();
    let again = json!({"kind": "hello", "conversation": "abc", "turn_at_ms": now_ms() - 200_000, "turn_end": "error"});
    let mut d = restarted(d);
    stands(&d, "s1", again.clone());
    turn(&mut d);
    assert_eq!((d.resume.len(), listed(&mut d, "s1").tries), (1, 3));
    dismiss(&mut d, "s1");
    for _ in 0..2 {
        d = restarted(d);
        stands(&d, "s1", again.clone());
        turn(&mut d);
        assert!(shown(&d).is_empty());
        assert_eq!(requests(&d, "s1"), 0);
    }
}

/// « Resume without asking » off: offered, as after a limit.
#[test]
fn without_auto_send_a_cut_session_is_offered() {
    let (mut d, _t) = daemon("cut-ask", false);
    numbers(&mut d, "perso", &[("five_hour", 40.0)]);
    cut_by(&mut d, failure("server_error", None));
    due(&mut d, "s1");
    assert_eq!(state(&mut d, "s1"), EntryState::Ready);
    assert_eq!(requests(&d, "s1"), 0);
    d.publish();
    let v = d.shared.lock().unwrap().clone();
    let usual = v["resume"][0]["usual"].as_str().unwrap_or_default();
    assert!(usual.contains("an API error cut you off"), "{usual}");
}
