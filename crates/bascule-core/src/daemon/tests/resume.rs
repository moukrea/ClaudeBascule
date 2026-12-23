//! The resume of the conversations a limit stopped.

use super::*;
use crate::resume::{DAY_MS, OWN_CONTINUE_WAIT_MS};

const HOUR: i64 = 3_600_000;

fn dismiss(d: &mut Daemon, id: &str) -> Value {
    let (tx, rx) = std::sync::mpsc::channel();
    d.handle(Cmd::Dismiss {
        sessions: vec![id.into()],
        reply: tx,
    });
    rx.recv().unwrap().unwrap()
}

fn send(d: &mut Daemon, id: &str, text: Option<&str>) -> Value {
    let (tx, rx) = std::sync::mpsc::channel();
    let texts = text.map(|t| (id.to_string(), t.to_string()));
    d.handle(Cmd::Send {
        sessions: vec![id.into()],
        texts: texts.into_iter().collect(),
        reply: tx,
    });
    rx.recv().unwrap().unwrap()
}

/// The mod says what became of a request.
fn answers(d: &mut Daemon, id: &str, request: &Value, outcome: &str, note: Option<&str>) {
    let request = json!({"id": request, "outcome": outcome, "note": note});
    stands(d, id, json!({"request": request}));
    d.mod_tick();
}

/// The delay before the conversation goes, from now.
fn wait(d: &mut Daemon, id: &str) -> i64 {
    listed(d, id).ready_at_ms - now_ms()
}

/// The time comes for the next try.
fn due(d: &mut Daemon, id: &str) {
    listed(d, id).ready_at_ms = 0;
    d.process_resume();
}

/// The account comes back.
fn back(d: &mut Daemon) {
    d.exhausted.clear();
    d.waiting_return = None;
    // Read since: a new window.
    let read = usage(&[("five_hour", 0.0), ("seven_day", 40.0)]);
    d.accounts.get_mut("perso").unwrap().usage = Some(read);
}

/// The transcript is read at the next turn.
fn look_again(d: &mut Daemon) {
    d.resume.values_mut().for_each(|e| e.looked_ms = 0);
    turn(d);
}

/// The sessions the window shows on the list.
fn shown(d: &Daemon) -> Vec<String> {
    d.publish();
    let v = d.shared.lock().unwrap().clone();
    let all = v["resume"].as_array().unwrap().iter();
    all.map(|e| e["session"].as_str().unwrap().to_string())
        .collect()
}

/// What the session's mod was asked, all of it.
fn requests(d: &Daemon, id: &str) -> usize {
    let all = std::iter::from_fn(|| next(d, id));
    all.filter(|c| c["type"] == "resume").count()
}

/// s1 stopped on a weekly limit with no account left, an hour ago.
fn waits(tag: &str) -> (Daemon, Tmp, i64) {
    let (mut d, t) = daemon(tag, true);
    all_out(&mut d);
    let at = now_ms() - HOUR;
    writes(&d, "c-s1", &[prompt("human", at - 100), refusal(at)]);
    stands(&d, "s1", json!({"stop": week(at)}));
    turn(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Waiting);
    told(&d);
    (d, t, at)
}

/// A mod starts in a process that shows a stopped conversation: `--resume`, a move to the
/// background, a reload.
fn opens(d: &Daemon, id: &str, conversation: &str, more: Value) {
    let stop = json!({"at_ms": now_ms(), "how": "start", "claim": null, "resets_at_ms": null,
        "message": "You've hit your weekly limit", "menu": true});
    let mut hello = json!({"kind": "hello", "conversation": conversation, "turn_at_ms": null,
        "turn_end": null, "started_ms": now_ms(), "stop": stop});
    for (k, v) in more.as_object().unwrap() {
        hello[k] = v.clone();
    }
    stands(d, id, hello);
}

fn closes(d: &Daemon, id: &str) {
    let mut hub = d.mods.lock().unwrap();
    hub.sessions.remove(id);
    hub.queue.remove(id);
}

// ---- a turn the API failed ----------------------------------------------------------------------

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

/// A cut session with room on both accounts.
fn cut(tag: &str, end: Value) -> (Daemon, Tmp) {
    let (mut d, t) = daemon(tag, true);
    numbers(&mut d, "perso", &[("five_hour", 40.0), ("seven_day", 20.0)]);
    cut_by(&mut d, end);
    (d, t)
}

/// The message went, and the turn it started ends on this row.
fn fails_again(d: &mut Daemon, end: Value) {
    due(d, "s1");
    let id = asked(d, "s1")["id"].clone();
    answers(d, "s1", &id, "sent", None);
    let at = later();
    let mut end = end;
    end["timestamp"] = row("x", at + 1, json!({}))["timestamp"].clone();
    writes(d, "abc", &[prompt("plugin", at), end]);
    std::thread::sleep(Duration::from_millis(3));
    let its = json!({"conversation": "abc", "turn_at_ms": at, "turn_end": "error"});
    stands(d, "s1", its);
    turn(d);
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
        ("nothing-said", answer(now_ms() - 300_000), bare),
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
        cut_by(&mut d, failure(name, Some(401 + 100 * u16::from(taken))));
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

/// An outage can last a night: tried each hour then, and the person is told at the end, a day later.
#[test]
fn an_outage_is_tried_for_a_day_and_its_end_is_told() {
    let (mut d, _t) = cut("cut-long", failure("server_error", Some(529)));
    assert_eq!(events_of(&d, "resume.cut").len(), 1);
    d.events.clear();
    let mut waits = vec![(wait(&mut d, "s1") + 500) / 1000];
    while waits.len() < 24 {
        fails_again(&mut d, failure("server_error", None));
        assert_eq!(state(&mut d, "s1"), EntryState::Pending, "{waits:?}");
        waits.push((wait(&mut d, "s1") + 500) / 1000);
    }
    assert_eq!(waits[..6], [15, 60, 300, 900, 1_800, 3_600]);
    assert!(waits[6..].iter().all(|w| *w == 3_600), "{waits:?}");
    assert!(told(&d).is_empty());
    fails_again(&mut d, failure("server_error", None));
    assert_eq!(state(&mut d, "s1"), EntryState::Failed);
    assert_eq!(told(&d).len(), 1);
    assert_eq!(events_of(&d, "resume.cut").len(), 0, "one cut, all along");
}

/// It works for a moment, and is cut again at the same place, for ever: later each time, or a night of that
/// takes a week's quota.
#[test]
fn a_cut_that_comes_back_each_time_waits_longer_each_time() {
    let (mut d, _t) = cut("cut-again", failure("server_error", Some(500)));
    let mut waits = vec![(wait(&mut d, "s1") + 500) / 1000];
    for _ in 0..3 {
        due(&mut d, "s1");
        let id = asked(&d, "s1")["id"].clone();
        answers(&mut d, "s1", &id, "sent", None);
        let at = later();
        let its = |end: Value| json!({"conversation": "abc", "turn_at_ms": at, "turn_end": end});
        writes(&d, "abc", &[prompt("plugin", at), answer(at + 1)]);
        stands(&d, "s1", its(Value::Null));
        look_again(&mut d);
        assert_eq!(state(&mut d, "s1"), EntryState::Resumed);
        std::thread::sleep(Duration::from_millis(5));
        writes(&d, "abc", &[failure("server_error", Some(500))]);
        stands(&d, "s1", its(json!("error")));
        turn(&mut d);
        assert_eq!(state(&mut d, "s1"), EntryState::Pending);
        waits.push((wait(&mut d, "s1") + 500) / 1000);
    }
    assert_eq!(waits, [15, 60, 300, 900]);
    // A turn that ends well: the next cut is a new one.
    d.resume.clear();
    stands(
        &d,
        "s1",
        json!({"conversation": "abc", "turn_end": "answer"}),
    );
    turn(&mut d);
    cut_by(&mut d, failure("server_error", None));
    assert_eq!((wait(&mut d, "s1") + 500) / 1000, 15);
}

/// A night without a network: nobody would answer, and each message would stay in the conversation with its
/// error. The service's own reads say when it is back.
#[test]
fn without_a_network_nothing_is_sent_until_it_is_back() {
    let (mut d, _t) = cut("cut-offline", failure("server_error", None));
    assert!(!d.read_at.contains_key("perso"), "looked at now");
    d.backoff.clear();
    d.read_account("perso");
    assert!(d.offline("perso"));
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
    d.read_at.clear();
    d.read_account("perso");
    let next = d.retry_at["perso"] - Instant::now();
    assert!(next <= Duration::from_secs(60), "{next:?}");
    let u = usage(&[("five_hour", 40.0)]);
    d.reader.source.fetch = Arc::new(move |_, _| Ok(u.clone()));
    d.read_account("perso");
    assert!(wait(&mut d, "s1") <= 5_000);
    due(&mut d, "s1");
    asked(&d, "s1");
}

/// Where the service is no judge of it, the tries go on: Anthropic answers it with an error, it could not read
/// the account before either (a proxy only Claude Code knows), or a session was answered since.
#[test]
fn what_the_service_cannot_reach_claude_code_may() {
    for tag in ["server", "never-read", "answered"] {
        let (mut d, _t) = cut(&format!("cut-reach-{tag}"), failure("server_error", None));
        d.backoff.clear();
        match tag {
            "server" => {
                let down = |_: &str, _| anyhow::bail!("usage: HTTP 529");
                d.reader.source.fetch = Arc::new(down);
            }
            "never-read" => {
                let old = now_ms() - 2 * HOUR;
                let u = d.accounts.get_mut("perso").unwrap();
                u.usage.as_mut().unwrap().fetched_at = old;
            }
            _ => {}
        }
        d.read_account("perso");
        if tag == "answered" {
            assert!(d.offline("perso"));
            let its = json!({"conversation": "abd", "turn_at_ms": later(), "turn_end": "answer"});
            stands(&d, "s2", its);
            d.mod_tick();
        }
        assert!(!d.offline("perso"), "{tag}");
        due(&mut d, "s1");
        asked(&d, "s1");
    }
}

/// The service reads the accounts again: the next try is not an hour away.
#[test]
fn when_the_accounts_can_be_read_again_a_cut_session_does_not_wait_its_hour() {
    let (mut d, _t) = cut("cut-back", failure("server_error", Some(529)));
    d.backoff.clear();
    d.reader.source.fetch = Arc::new(|_, _| anyhow::bail!("usage: HTTP 529"));
    d.read_account("perso");
    listed(&mut d, "s1").ready_at_ms = now_ms() + HOUR;
    let u = usage(&[("five_hour", 40.0)]);
    d.reader.source.fetch = Arc::new(move |_, _| Ok(u.clone()));
    d.read_account("perso");
    assert!(wait(&mut d, "s1") <= 5_000, "{}", wait(&mut d, "s1"));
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

// ---- what ends a stop -----------------------------------------------------------------------

/// The order Claude Code 2.1.352 raises, recorded with a weekly limit: after the turn, it runs
/// `/rate-limit-options` by itself, which makes the session busy for a moment, no turn started.
#[test]
fn the_usage_limit_menu_after_a_limit_is_no_new_turn() {
    let (mut d, _t) = daemon("menu-busy", true);
    hello(&d, "s1", true);
    d.mod_tick();
    let at = now_ms();
    writes(&d, "s1", &[prompt("human", at - 100), refusal(at)]);
    let r = limit(&mut d, "s1", at);
    assert_eq!(r["switched"], true, "{r}");
    for (status, ms) in [("busy", 181), ("idle", 1_000)] {
        report(
            &d,
            json!({"kind": "state", "session": "s1", "status": status, "at_ms": at + ms}),
        );
    }
    turn(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Sending);
    assert_eq!(asked(&d, "s1")["type"], "resume");
}

#[test]
fn an_answer_ends_a_stop() {
    let (mut d, _t, at) = waits("answer-ends");
    // /usage, a background agent: busy, for as long as they like.
    let busy = json!({"status": "busy", "busy_at_ms": now_ms() - 5_000, "stop": week(at)});
    stands(&d, "s1", busy);
    turn(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Waiting);
    // The person tries again, and the API refuses at once: the same limit still.
    for i in 1..=8 {
        let t = at + i * 1_000;
        writes(&d, "c-s1", &[prompt("human", t), refusal(t + 80)]);
        stands(&d, "s1", json!({"turn_at_ms": t, "turn_end": null}));
        turn(&mut d);
        let mut again = week(at);
        again["at_ms"] = json!(t + 80);
        stands(&d, "s1", json!({"turn_at_ms": t, "stop": again}));
        turn(&mut d);
        assert_eq!(state(&mut d, "s1"), EntryState::Waiting);
        // No failure of ours.
        assert_eq!(listed(&mut d, "s1").tries, 0);
    }
    assert_eq!(events_of(&d, "session.limit").len(), 1);
    assert!(events_of(&d, "resume.resumed").is_empty());
    // A turn that gets an answer.
    let t = now_ms();
    stands(&d, "s1", json!({"turn_at_ms": t, "turn_end": null}));
    turn(&mut d);
    assert!(events_of(&d, "resume.resumed").is_empty());
    stands(&d, "s1", json!({"turn_at_ms": t, "turn_end": "answer"}));
    turn(&mut d);
    turn(&mut d);
    let ev = events_of(&d, "resume.resumed");
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0]["data"]["by"], "itself");
    // Shown for a minute, then forgotten.
    listed(&mut d, "s1").updated_ms -= 60_000;
    turn(&mut d);
    assert!(d.resume.is_empty());
}

/// The account comes back after the person tried in vain: the first real failure is the first.
#[test]
fn tries_made_with_no_account_left_are_no_failures() {
    let (mut d, _t, at) = waits("tries");
    // A message of ours met the limit too, twice.
    listed(&mut d, "s1").tries = 6;
    back(&mut d);
    turn(&mut d);
    turn(&mut d);
    let id = asked(&d, "s1")["id"].clone();
    answers(&mut d, "s1", &id, "refused", Some("blocked by a hook"));
    assert_eq!(state(&mut d, "s1"), EntryState::Pending);
    assert!((10_000..=15_000).contains(&wait(&mut d, "s1")));
    // The same after a switch.
    let (mut d2, _t2, _) = waits("tries-switch");
    listed(&mut d2, "s1").tries = 6;
    d2.do_switch("pro", "manual", true).unwrap();
    assert_eq!(listed(&mut d2, "s1").tries, 0);
    let _ = at;
}

/// A resumed turn Claude Code tries again by itself for minutes, then gives up: an outage.
#[test]
fn an_outage_keeps_the_stop_until_claude_answers() {
    let (mut d, _t) = daemon("outage", true);
    let at = now_ms() - 10_000;
    writes(&d, "c-s1", &[prompt("human", at - 100), refusal(at)]);
    stands(&d, "s1", json!({"stop": week(at)}));
    turn(&mut d);
    let id = asked(&d, "s1")["id"].clone();
    let t = now_ms();
    writes(&d, "c-s1", &[prompt("plugin", t)]);
    let sent = json!({"id": id, "outcome": "sent", "note": null});
    let runs = json!({"status": "busy", "turn_at_ms": t, "turn_end": null, "request": sent});
    stands(&d, "s1", runs);
    turn(&mut d);
    // Three minutes, or an hour: no answer, nothing certain.
    listed(&mut d, "s1").updated_ms -= HOUR;
    look_again(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Sent);
    assert!(events_of(&d, "resume.resumed").is_empty());
    // It is kept across a restart too.
    assert!(crate::resume::load(&d.paths, 0).contains_key("c-s1"));
    let t2 = later();
    writes(&d, "c-s1", &[api_error(t2, "server_error")]);
    let failed = json!({"turn_at_ms": t, "turn_end": "error", "request": sent});
    stands(&d, "s1", failed);
    look_again(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Pending);
    assert_eq!(events_of(&d, "resume.retry").len(), 1);
    // The failure is not counted again, and the next message gets an answer.
    look_again(&mut d);
    assert_eq!(listed(&mut d, "s1").tries, 1);
    due(&mut d, "s1");
    let id = asked(&d, "s1")["id"].clone();
    let t = later();
    writes(&d, "c-s1", &[prompt("plugin", t), answer(t + 500)]);
    let sent = json!({"id": id, "outcome": "sent", "note": null});
    stands(
        &d,
        "s1",
        json!({"turn_at_ms": t, "turn_end": null, "request": sent}),
    );
    turn(&mut d);
    look_again(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Resumed);
    assert_eq!(events_of(&d, "resume.resumed")[0]["data"]["by"], "message");
}

/// The turn worked for a while, then the API failed it: that is no usage limit's doing any more, and a cut
/// of its own.
#[test]
fn an_answer_before_the_api_failed_is_one_all_the_same() {
    let (mut d, _t) = daemon("answer-first", true);
    let at = now_ms() - 10_000;
    writes(&d, "c-s1", &[refusal(at)]);
    stands(&d, "s1", json!({"stop": week(at)}));
    turn(&mut d);
    let t = later();
    writes(
        &d,
        "c-s1",
        &[prompt("plugin", t), answer(t), api_error(t, "server_error")],
    );
    stands(&d, "s1", json!({"turn_at_ms": t, "turn_end": "error"}));
    turn(&mut d);
    assert_eq!(events_of(&d, "resume.resumed").len(), 1);
    assert_eq!(events_of(&d, "resume.cut").len(), 1);
    let e = listed(&mut d, "s1");
    assert_eq!((e.state.clone(), e.tries), (EntryState::Pending, 1));
    assert_eq!(e.limit_kind, None);
}

#[test]
fn an_error_no_try_can_cure_is_told_at_once() {
    let (mut d, _t) = daemon("too-long", true);
    let at = now_ms() - 10_000;
    writes(&d, "c-s1", &[refusal(at)]);
    stands(&d, "s1", json!({"stop": week(at)}));
    turn(&mut d);
    let t = now_ms();
    let rows = [prompt("plugin", t), api_error(t + 100, "invalid_request")];
    writes(&d, "c-s1", &rows);
    stands(&d, "s1", json!({"turn_at_ms": t, "turn_end": "error"}));
    turn(&mut d);
    turn(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Failed);
    let said = told(&d).pop().unwrap();
    assert!(said.contains("Fix the login"), "{said}");
    assert!(said.contains(&tr(&d.lang(), "cannot_go_on")), "{said}");
}

#[test]
fn another_conversation_ends_it_too() {
    let (mut d, _t, _) = waits("clear");
    // /clear: the mod names the conversation that goes on.
    let cleared = json!({"conversation": "c-other", "title": "w", "titled": false});
    stands(&d, "s1", cleared);
    turn(&mut d);
    assert!(d.resume.is_empty());
    let ev = events_of(&d, "resume.dropped");
    assert_eq!(ev[0]["data"]["why"], "another conversation");
}

// ---- the person's hand ----------------------------------------------------------------------

/// They went on, from this session or another, or stopped what did: nothing goes, then or when the
/// conversation opens again.
#[test]
fn the_persons_hand_ends_a_stop_for_good() {
    let escape = |at| {
        let mut r = prompt("human", at);
        (r["origin"], r["rowSource"]) = (Value::Null, json!("harness"));
        r["message"]["content"] =
            json!([{"type": "text", "text": "[Request interrupted by user]"}]);
        r
    };
    let since: [(&str, Vec<Value>); 3] = [
        ("prompt", vec![prompt("human", now_ms() - 2_000)]),
        (
            "escape",
            vec![prompt("plugin", now_ms() - 2_000), escape(now_ms() - 1_000)],
        ),
        (
            "answered",
            vec![prompt("human", now_ms() - 2_000), answer(now_ms() - 1_000)],
        ),
    ];
    for (what, rows) in since {
        let (mut d, _t, _) = waits(&format!("hand-{what}"));
        writes(&d, "c-s1", &rows);
        back(&mut d);
        turn(&mut d);
        turn(&mut d);
        assert_eq!(requests(&d, "s1"), 0, "{what}");
        assert!(
            d.resume.values().all(|e| e.state == EntryState::Resumed),
            "{what}"
        );
        d.resume.clear();
        // `--resume`, to read it.
        closes(&d, "s1");
        opens(&d, "s2", "c-s1", json!({}));
        turn(&mut d);
        turn(&mut d);
        assert!(d.resume.is_empty(), "{what}");
        assert_eq!(requests(&d, "s2"), 0, "{what}");
    }
    // Escape as the mod says it, before the transcript was read.
    let (mut d, _t) = daemon("hand-aborted", true);
    let at = now_ms() - 10_000;
    stands(&d, "s1", json!({"stop": week(at)}));
    turn(&mut d);
    stands(
        &d,
        "s1",
        json!({"turn_at_ms": now_ms(), "turn_end": "aborted"}),
    );
    turn(&mut d);
    assert!(d.resume.is_empty());
    let why = &events_of(&d, "resume.dropped")[0]["data"]["why"];
    assert_eq!(why, "the person went on");
}

/// Seen on a fast machine: the switch was over a tenth of a second after the limit, before Claude Code
/// had written it. The transcript still ended on the prompt that was refused, or on what followed an
/// earlier stop.
#[test]
fn what_came_before_the_limit_is_not_the_persons_hand() {
    let now = now_ms();
    let first = [refusal(now - 60_000), cancels(now - 50_000)];
    let refused = prompt("human", now - 20_000);
    let before = [
        ("prompt", vec![answer(now - 30_000), refused.clone()]),
        ("again", vec![first[0].clone(), refused.clone()]),
        (
            "cancelled",
            vec![first[0].clone(), first[1].clone(), refused],
        ),
    ];
    for (what, rows) in before {
        let (mut d, _t) = daemon(&format!("unwritten-{what}"), true);
        stands(&d, "s1", json!({}));
        writes(&d, "c-s1", &rows);
        turn(&mut d);
        stands(&d, "s1", json!({"stop": week(now)}));
        turn(&mut d);
        assert_eq!(asked(&d, "s1")["type"], "resume", "{what}");
        // Written a moment later, and then they go on by themselves.
        writes(&d, "c-s1", &[refusal(now), prompt("human", now + 500)]);
        listed(&mut d, "s1").state = EntryState::Pending;
        due(&mut d, "s1");
        assert!(d.resume.is_empty(), "{what}");
    }
}

/// Escape on « set to continue automatically · esc to cancel »: they do not want it to go on.
#[test]
fn a_cancelled_continue_is_shown_and_sent_on_their_word_only() {
    let (mut d, _t, at) = waits("cancelled");
    writes(&d, "c-s1", &[cancels(at + 5_000)]);
    back(&mut d);
    turn(&mut d);
    due(&mut d, "s1");
    due(&mut d, "s1");
    assert_eq!(state(&mut d, "s1"), EntryState::Ready);
    assert_eq!(requests(&d, "s1"), 0);
    let note = tr(&d.lang(), "shown_cancelled");
    assert_eq!(listed(&mut d, "s1").note.as_ref(), Some(&note));
    assert_eq!(told(&d).len(), 1);
    send(&mut d, "s1", None);
    assert_eq!(asked(&d, "s1")["type"], "resume");
}

#[test]
fn a_dismissed_stop_never_comes_back() {
    let (mut d, _t, at) = waits("dismissed");
    dismiss(&mut d, "s1");
    // The mod takes back the message it may hold, and forgets the stop.
    let cancel = json!({"type": "cancel", "id": null, "at_ms": at});
    assert_eq!(next(&d, "s1"), Some(cancel));
    assert!(shown(&d).is_empty());
    let quiet = |d: &mut Daemon, id: &str, what: &str| {
        back(d);
        for _ in 0..3 {
            turn(d);
        }
        assert_eq!(requests(d, id), 0, "{what}");
        assert!(shown(d).is_empty(), "{what}");
    };
    // A report that crossed it still has the stop.
    stands(&d, "s1", json!({"stop": week(at)}));
    quiet(&mut d, "s1", "a late report");
    // An update: the service starts again, then has the session load the new mod, whose first look
    // finds the limit as the last answer.
    let mut d = restarted(d);
    stands(&d, "s1", json!({"kind": "hello", "code": "older"}));
    quiet(&mut d, "s1", "after a restart");
    opens(&d, "s1", "c-s1", json!({}));
    quiet(&mut d, "s1", "the mod loaded again");
    // The conversation closed, and opened again days later.
    closes(&d, "s1");
    let mut d = restarted(d);
    opens(&d, "s2", "c-s1", json!({}));
    quiet(&mut d, "s2", "opened again");
    // The next limit is another stop.
    let t = now_ms() + 5_000;
    writes(&d, "c-s1", &[prompt("human", t), refusal(t + 80)]);
    let later = json!({"conversation": "c-s1", "turn_at_ms": t, "stop": week(t + 80)});
    stands(&d, "s2", later);
    turn(&mut d);
    assert_eq!(shown(&d), ["s2"]);
}

// ---- waiting for an account -----------------------------------------------------------------

#[test]
fn claude_codes_own_continue_comes_first_when_it_has_one() {
    let five_hours = |tag: &str, last: i64| {
        let (mut d, t) = daemon(tag, true);
        all_out(&mut d);
        let at = now_ms();
        let stop =
            json!({"at_ms": at, "claim": "five_hour", "resets_at_ms": at + last, "menu": false});
        stands(&d, "s1", json!({"stop": stop}));
        turn(&mut d);
        assert_eq!(state(&mut d, "s1"), EntryState::Waiting);
        (d, t)
    };
    // There is room long before their end (an offered reset was used): Claude Code does not know.
    let (mut d, _t) = five_hours("own-early", HOUR);
    back(&mut d);
    turn(&mut d);
    turn(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Sending);
    // Its five hours are over: Claude Code continues it by itself.
    let (mut d, _t) = five_hours("own", 100);
    std::thread::sleep(Duration::from_millis(110));
    back(&mut d);
    turn(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Pending);
    assert!(wait(&mut d, "s1") > OWN_CONTINUE_WAIT_MS - 5_000);
    // It does: nothing more is said.
    let t = later();
    writes(
        &d,
        "c-s1",
        &[prompt("auto-continuation", t), answer(t + 50)],
    );
    due(&mut d, "s1");
    assert_eq!(state(&mut d, "s1"), EntryState::Resumed);
    assert_eq!(requests(&d, "s1"), 0);
    // After a weekly limit it never does.
    let (mut d, _t2, at) = waits("own-week");
    let mut stop = week(at);
    stop["menu"] = json!(false);
    stands(&d, "s1", json!({"stop": stop}));
    back(&mut d);
    turn(&mut d);
    turn(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Sending);
}

#[test]
fn nothing_goes_on_an_account_that_is_out_again() {
    let (mut d, _t) = daemon("out-again", true);
    stands(&d, "s1", json!({"stop": week(now_ms() - 10_000)}));
    turn(&mut d);
    let first = asked(&d, "s1");
    // A dialog holds the message; meanwhile the new account reaches its limit too.
    answers(&mut d, "s1", &first["id"], "needs_you", Some("dialog open"));
    d.mark_exhausted("pro", vec!["seven_day".into()], now_ms() + HOUR);
    d.process_resume();
    assert_eq!(state(&mut d, "s1"), EntryState::Waiting);
    // The request is taken back; the stop is not.
    let cancel = next(&d, "s1").unwrap();
    let its = json!({"type": "cancel", "id": first["id"], "at_ms": null});
    assert_eq!(cancel, its);
    d.exhausted.clear();
    turn(&mut d);
    turn(&mut d);
    assert_ne!(asked(&d, "s1")["id"], first["id"]);
}

#[test]
fn a_limit_on_an_account_that_is_not_listed_does_not_loop() {
    let (mut d, _t) = daemon("unlisted", true);
    // Signed in by hand: with tokens of its own, whatever `.claude.json` says (`vault::active_account`).
    let other = json!({"emailAddress": "other@example.com"});
    d.paths.main.set_oauth(Some(&oauth("RT-other"))).unwrap();
    d.paths.main.set_account(Some(&other)).unwrap();
    let mut tokens = oauth("RT-other");
    tokens["refreshTokenExpiresAt"] = json!(4102444700000_i64);
    d.paths.main.set_oauth(Some(&tokens)).unwrap();
    d.handle(Cmd::Restate);
    assert_eq!(d.active(), None);
    let at = now_ms();
    stands(&d, "s1", json!({"stop": week(at)}));
    for _ in 0..3 {
        turn(&mut d);
    }
    assert_eq!(state(&mut d, "s1"), EntryState::Waiting);
    // It goes once that limit is over.
    listed(&mut d, "s1").resets_at_ms = Some(at - HOUR);
    turn(&mut d);
    turn(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Sending);
}

#[test]
fn an_account_changed_by_hand_frees_the_waiting_sessions() {
    let (mut d, _t, _) = waits("login");
    assert!(d.waiting_return.is_some());
    // /login in a session, to another listed account, on a new week.
    d.accounts.get_mut("pro").unwrap().usage = Some(usage(&[("seven_day", 1.0)]));
    let pro = json!({"emailAddress": "pro@example.com"});
    d.paths.main.set_account(Some(&pro)).unwrap();
    turn(&mut d);
    turn(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Sending);
}

/// Where Claude Code keeps its sign-in in the keychain, an open session goes on with the previous
/// one for 30 seconds.
#[test]
fn a_message_waits_until_claude_code_has_the_new_sign_in() {
    let (mut d, _t, _) = waits("keychain");
    d.paths.main.keychain = Some(("service".into(), "account".into()));
    d.collect_after_switch(now_ms());
    assert!((30_000..=31_000).contains(&wait(&mut d, "s1")));
    d.paths.main.keychain = None;
    d.collect_after_switch(now_ms());
    assert!(wait(&mut d, "s1") <= 0);
}

// ---- what outlives the service, a sleep, a process ------------------------------------------

/// The service restarts while a session waits for an account: its mod introduces it again and
/// says that a limit stopped it.
#[test]
fn a_session_stopped_on_a_limit_is_known_again_after_a_restart() {
    let (mut d, _t, at) = waits("restart");
    for lost in [false, true] {
        // The mod alone is enough.
        if lost {
            std::fs::remove_file(crate::resume::file(&d.paths)).unwrap();
        }
        d = restarted(d);
        all_out(&mut d);
        stands(&d, "s1", json!({"kind": "hello", "stop": week(at)}));
        turn(&mut d);
        assert_eq!(state(&mut d, "s1"), EntryState::Waiting);
        // Its limit is news only when the list does not have it.
        let told = events_of(&d, "session.limit").len();
        assert_eq!(told, usize::from(lost));
    }
}

/// The service dies while it reads the accounts or switches: a mod up to 0.18.1 tells its stop
/// once.
#[test]
fn a_stop_is_on_disk_before_anything_else_is_done_about_it() {
    let (mut d, _t) = daemon("on-disk", true);
    hello(&d, "s1", true);
    d.mod_tick();
    let at = now_ms();
    limit(&mut d, "s1", at);
    let mut d = restarted(d);
    assert_eq!(d.resume.keys().collect::<Vec<_>>(), ["s1"]);
    writes(&d, "s1", &[refusal(at)]);
    hello(&d, "s1", true);
    turn(&mut d);
    due(&mut d, "s1");
    assert_eq!(asked(&d, "s1")["type"], "resume");
}

/// Seen in a sandbox: perso's week comes back in two minutes, Claude Code is on pro, which is out
/// for hours. A service that restarted waited for pro.
#[test]
fn after_a_restart_the_first_account_to_come_back_is_still_known() {
    let (d, _t, _) = waits("restart-return");
    let mut d = restarted(d);
    let reset = |ms: i64| {
        chrono::DateTime::from_timestamp_millis(ms)
            .unwrap()
            .to_rfc3339()
    };
    let (soon, late) = (now_ms() + 120_000, now_ms() + 3 * HOUR);
    for (name, at) in [("perso", soon), ("pro", late)] {
        numbers(&mut d, name, &[("five_hour", 100.0)]);
        let u = d.accounts.get_mut(name).unwrap().usage.as_mut().unwrap();
        u.windows[0].resets_at = Some(reset(at));
    }
    // Nothing but the numbers says it.
    d.exhausted.clear();
    d.do_switch("pro", "limit", false).unwrap();
    d.review();
    let (account, back) = d.waiting_return.clone().unwrap();
    assert_eq!(account, "perso");
    assert!(back < soon + 300_000);
}

/// An update replaces 0.18.1, which had told nobody of the sessions it stopped looking after: the
/// transcripts say which ones a limit stopped.
#[test]
fn sessions_an_older_version_left_stopped_are_found_by_their_transcript() {
    let (mut d, _t) = daemon("left", true);
    d.do_switch("pro", "manual", true).unwrap();
    told(&d);
    let now = now_ms();
    let hour = [prompt("human", now - HOUR - 50), refusal(now - HOUR)];
    writes(&d, "recent", &hour);
    writes(&d, "old", &[refusal(now - 3 * DAY_MS)]);
    writes(
        &d,
        "went-on",
        &[refusal(now - HOUR), prompt("human", now - 100)],
    );
    writes(
        &d,
        "works",
        &[prompt("human", now - HOUR), answer(now - 100)],
    );
    for id in ["recent", "old", "went-on", "works", "no-file"] {
        hello(&d, id, true);
    }
    for _ in 0..3 {
        turn(&mut d);
    }
    assert_eq!(shown(&d), ["old", "recent"]);
    assert_eq!(state(&mut d, "recent"), EntryState::Sending);
    // More than a day: theirs to go on, and told once.
    assert_eq!(state(&mut d, "old"), EntryState::Ready);
    assert_eq!(
        told(&d),
        [format!("Claude Bascule: {}", tr(&d.lang(), "resume_one"))]
    );
    let mut d = restarted(d);
    for id in ["recent", "old"] {
        hello(&d, id, true);
    }
    turn(&mut d);
    turn(&mut d);
    assert_eq!(state(&mut d, "old"), EntryState::Ready);
    assert!(told(&d).is_empty());
}

#[test]
fn an_older_mods_session_goes_by_its_transcript() {
    let (mut d, _t) = daemon("older", true);
    let old = |d: &Daemon, status: &str| {
        report(
            d,
            json!({"kind": "state", "session": "s1", "status": status, "at_ms": now_ms()}),
        )
    };
    hello(&d, "s1", true);
    d.mod_tick();
    let at = now_ms() - 1_000;
    writes(&d, "s1", &[prompt("human", at - 100), refusal(at)]);
    limit(&mut d, "s1", at);
    turn(&mut d);
    let id = asked(&d, "s1")["id"].clone();
    report(
        &d,
        json!({"kind": "resume", "session": "s1", "id": id, "outcome": "sent"}),
    );
    turn(&mut d);
    // Its turn runs for as long as it wants; the API fails it; the next message is answered.
    let t = later();
    writes(&d, "s1", &[prompt("plugin", t)]);
    old(&d, "busy");
    listed(&mut d, "s1").updated_ms -= HOUR;
    look_again(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Sent);
    writes(&d, "s1", &[api_error(t + 200, "server_error")]);
    old(&d, "idle");
    look_again(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Pending);
    due(&mut d, "s1");
    let second = asked(&d, "s1")["id"].clone();
    assert_ne!(second, id);
    report(
        &d,
        json!({"kind": "resume", "session": "s1", "id": second, "outcome": "sent"}),
    );
    turn(&mut d);
    let t = later();
    writes(&d, "s1", &[prompt("plugin", t), answer(t + 50)]);
    look_again(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Resumed);
    // With no transcript, nobody knows what became of the stop: the person decides.
    let (mut d, _t) = daemon("older-blind", true);
    hello(&d, "s1", true);
    d.mod_tick();
    limit(&mut d, "s1", now_ms());
    turn(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Ready);
    assert_eq!(requests(&d, "s1"), 0);
}

#[test]
fn a_request_under_way_when_the_service_stops_is_not_sent_twice() {
    let (mut d, _t) = daemon("restart-sent", true);
    let at = now_ms() - 10_000;
    stands(&d, "s1", json!({"stop": week(at)}));
    turn(&mut d);
    let first = asked(&d, "s1");
    let mut d = restarted(d);
    // It had not reached the mod: the same request goes again.
    listed(&mut d, "s1").given_ms -= 6_000;
    stands(&d, "s1", json!({"kind": "hello", "stop": week(at)}));
    turn(&mut d);
    assert_eq!(asked(&d, "s1")["id"], first["id"]);
    // The mod took it while the service restarted, and its turn runs.
    let mut d = restarted(d);
    let request = json!({"id": first["id"], "outcome": "sent", "note": null});
    let runs = json!({"kind": "hello", "status": "busy", "turn_at_ms": at + 5_000, "turn_end": null, "request": request});
    stands(&d, "s1", runs);
    turn(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Sent);
    assert_eq!(requests(&d, "s1"), 0);
}

#[test]
fn a_sleep_is_no_silence() {
    let (mut d, _t, _) = waits("sleep");
    let older = |d: &Daemon| {
        let mut hub = d.mods.lock().unwrap();
        hub.sessions.get_mut("s1").unwrap().seen_ms -= HOUR;
    };
    // The service's turn comes before the links poll again.
    older(&d);
    d.ticked_ms -= HOUR;
    turn(&mut d);
    assert!(d.sessions.contains_key("s1"));
    // Silent while the computer is awake: two minutes later the session is closed.
    older(&d);
    turn(&mut d);
    assert!(!d.sessions.contains_key("s1"));
    assert_eq!(state(&mut d, "s1"), EntryState::Waiting);
    listed(&mut d, "s1").gone_ms = Some(now_ms() - 120_000);
    turn(&mut d);
    assert!(d.resume.is_empty());
    assert_eq!(events_of(&d, "resume.dropped")[0]["data"]["why"], "closed");
}

// ---- several processes, several conversations -----------------------------------------------

/// Opened again (`--resume`): it goes on there, when the limit is less than a day old.
#[test]
fn a_closed_conversation_goes_on_where_it_is_opened_again() {
    let (mut d, _t, _) = waits("opened-again");
    closes(&d, "s1");
    listed(&mut d, "s1").gone_ms = Some(0);
    turn(&mut d);
    assert!(d.resume.is_empty());
    opens(&d, "s2", "c-s1", json!({}));
    let stop = d.mods.lock().unwrap().sessions["s2"].last_turn.clone();
    // Claude Code opens its menu for it as it opens: Claude Bascule takes it on.
    let r = d.mod_limit("s2", stop, false);
    assert!(r["menu"].is_string(), "{r}");
    turn(&mut d);
    assert_eq!(state(&mut d, "s2"), EntryState::Waiting);
    back(&mut d);
    turn(&mut d);
    turn(&mut d);
    assert_eq!(asked(&d, "s2")["conversation"], "c-s1");
    // A limit of two weeks ago: shown, whatever the list had of it, and the menu is the person's.
    let (mut d, _t) = daemon("opened-late", true);
    d.do_switch("pro", "manual", true).unwrap();
    writes(&d, "c-old", &[refusal(now_ms() - 14 * DAY_MS)]);
    opens(&d, "s3", "c-old", json!({}));
    let stop = d.mods.lock().unwrap().sessions["s3"].last_turn.clone();
    assert_eq!(d.mod_limit("s3", stop, false)["menu"], Value::Null);
    turn(&mut d);
    turn(&mut d);
    assert_eq!(state(&mut d, "s3"), EntryState::Ready);
    assert_eq!(requests(&d, "s3"), 0);
}

/// The same conversation in two terminals: one message, to the first one that says the stop.
#[test]
fn one_conversation_gets_one_message_however_many_sessions_show_it() {
    let (mut d, _t, at) = waits("two-terminals");
    opens(&d, "s2", "c-s1", json!({}));
    opens(&d, "p1", "c-s1", json!({"interactive": false}));
    turn(&mut d);
    assert_eq!(shown(&d), ["s1"]);
    // An update: both say it again, the later one first.
    let mut d = restarted(d);
    all_out(&mut d);
    opens(&d, "s2", "c-s1", json!({}));
    turn(&mut d);
    turn(&mut d);
    let first = json!({"kind": "hello", "stop": week(at)});
    stands(&d, "s1", first.clone());
    turn(&mut d);
    back(&mut d);
    turn(&mut d);
    turn(&mut d);
    assert_eq!((requests(&d, "s1"), requests(&d, "s2")), (1, 0));
    // The first terminal is closed: the other one goes on.
    closes(&d, "s1");
    turn(&mut d);
    listed(&mut d, "c-s1").gone_ms = Some(now_ms() - 15_000);
    turn(&mut d);
    turn(&mut d);
    assert_eq!(asked(&d, "s2")["conversation"], "c-s1");
    // Claude answers there. The first one, still open and restarted with everything else, says its
    // stop again: that conversation went on.
    let t = later();
    writes(&d, "c-s1", &[prompt("plugin", t), answer(t + 50)]);
    let mut d = restarted(d);
    std::fs::remove_file(crate::resume::file(&d.paths)).unwrap();
    d.resume.clear();
    stands(&d, "s1", first);
    for _ in 0..3 {
        turn(&mut d);
        due_if_listed(&mut d);
    }
    assert_eq!(requests(&d, "s1"), 0);
}

fn due_if_listed(d: &mut Daemon) {
    d.resume.values_mut().for_each(|e| e.ready_at_ms = 0);
    d.process_resume();
}

/// Claude Code's agents view moves a conversation to another process, under another id, and says so
/// in its transcript. Every session stopped by one limit has the same last words.
#[test]
fn a_conversation_moved_to_the_background_keeps_what_is_its_own() {
    let (mut d, _t) = daemon("moved", true);
    all_out(&mut d);
    let at = now_ms() - 10_000;
    for (i, id) in ["s0", "s1", "s2"].into_iter().enumerate() {
        writes(&d, &format!("c-{id}"), &[refusal(at + i as i64)]);
        let title = format!("task {i}");
        stands(&d, id, json!({"title": title, "stop": week(at + i as i64)}));
    }
    turn(&mut d);
    listed(&mut d, "s0").text = Some("Drop the old table.".into());
    listed(&mut d, "s2").text = Some("Run the tests.".into());
    let moved = json!({"continuedInSessionId": "c-bg"});
    writes(&d, "c-s2", &[row("continued-in", at + 100, moved)]);
    // The new one's transcript comes later.
    opens(&d, "bg", "c-bg", json!({"title": "w", "titled": false}));
    turn(&mut d);
    assert_eq!(shown(&d), ["bg", "s0", "s1"]);
    assert_eq!(listed(&mut d, "bg").title, "task 2");
    back(&mut d);
    turn(&mut d);
    turn(&mut d);
    assert_eq!(asked(&d, "bg")["text"], "Run the tests.");
    assert_eq!(asked(&d, "s0")["text"], "Drop the old table.");
    // The terminal it left is sent nothing.
    assert_eq!(requests(&d, "s2"), 0);
    // Dismissed, it stays so wherever it goes.
    dismiss(&mut d, "s1");
    let moved = json!({"continuedInSessionId": "c-bg1"});
    writes(&d, "c-s1", &[row("continued-in", at + 100, moved)]);
    opens(&d, "bg1", "c-bg1", json!({}));
    for _ in 0..3 {
        turn(&mut d);
    }
    assert_eq!(requests(&d, "bg1"), 0);
    assert!(!shown(&d).contains(&"bg1".to_string()));
}

/// `--fork-session`: a copy the person opens to try something else.
#[test]
fn a_copy_waits_for_the_person_and_the_original_goes_on() {
    let (mut d, _t, at) = waits("fork");
    opens(&d, "s2", "c-copy", json!({}));
    turn(&mut d);
    // Its transcript is written a moment later.
    assert_eq!(shown(&d), ["s1"]);
    writes(&d, "c-copy", &[refusal(at)]);
    turn(&mut d);
    assert_eq!(shown(&d), ["s2", "s1"]);
    back(&mut d);
    turn(&mut d);
    turn(&mut d);
    assert_eq!((requests(&d, "s1"), requests(&d, "s2")), (1, 0));
    assert_eq!(state(&mut d, "s2"), EntryState::Ready);
    // Claude Code writes no transcript for it before its first turn.
    let (mut d, _t, _) = waits("fork-unwritten");
    opens(&d, "s2", "c-copy", json!({}));
    turn(&mut d);
    assert_eq!(shown(&d), ["s1"]);
    let stop = json!({"at_ms": now_ms() - 10_000, "how": "start", "menu": true});
    opens(&d, "s2", "c-copy", json!({"stop": stop}));
    turn(&mut d);
    back(&mut d);
    turn(&mut d);
    turn(&mut d);
    assert_eq!((requests(&d, "s1"), requests(&d, "s2")), (1, 0));
    assert_eq!(state(&mut d, "s2"), EntryState::Ready);
    let note = tr(&d.lang(), "shown_copy");
    assert_eq!(listed(&mut d, "s2").note.as_ref(), Some(&note));
    // The original closed: the only one left goes on by itself.
    let (mut d, _t, at) = waits("fork-alone");
    closes(&d, "s1");
    turn(&mut d);
    writes(&d, "c-copy", &[refusal(at)]);
    opens(&d, "s2", "c-copy", json!({}));
    turn(&mut d);
    back(&mut d);
    turn(&mut d);
    turn(&mut d);
    assert_eq!(requests(&d, "s2"), 1);
}

#[test]
fn a_session_its_conversation_left_is_not_asked_again() {
    let (mut d, _t) = daemon("gone", true);
    stands(&d, "s1", json!({"stop": week(now_ms() - 10_000)}));
    turn(&mut d);
    let id = asked(&d, "s1")["id"].clone();
    answers(&mut d, "s1", &id, "gone", None);
    for _ in 0..3 {
        turn(&mut d);
    }
    assert_eq!(requests(&d, "s1"), 0);
    listed(&mut d, "c-s1").gone_ms = Some(0);
    turn(&mut d);
    assert!(d.resume.is_empty());
}

// ---- until it is certain --------------------------------------------------------------------

#[test]
fn a_request_is_given_again_until_the_mod_answers() {
    let (mut d, _t) = daemon("given-again", true);
    stands(&d, "s1", json!({"stop": week(now_ms() - 10_000)}));
    turn(&mut d);
    let first = asked(&d, "s1");
    // The link died with it: the mod says nothing of it.
    listed(&mut d, "s1").given_ms -= 5_000;
    turn(&mut d);
    assert_eq!(asked(&d, "s1")["id"], first["id"]);
    // Nothing for a minute: that try is over, and another one is due.
    listed(&mut d, "s1").asked_ms -= 60_000;
    turn(&mut d);
    let note = listed(&mut d, "s1").note.clone().unwrap();
    assert!(note.contains(&tr(&d.lang(), "no_answer")), "{note}");
    assert!((10_000..=15_000).contains(&wait(&mut d, "s1")));
    due(&mut d, "s1");
    let second = asked(&d, "s1");
    assert_ne!(second["id"], first["id"]);
    // An answer to the first one, late, changes nothing.
    answers(&mut d, "s1", &first["id"], "refused", Some("late"));
    assert_eq!(state(&mut d, "s1"), EntryState::Sending);
    answers(&mut d, "s1", &second["id"], "sent", None);
    assert_eq!(state(&mut d, "s1"), EntryState::Sent);
    let t = later();
    stands(&d, "s1", json!({"turn_at_ms": t, "turn_end": "answer"}));
    turn(&mut d);
    let all = d.events.iter().map(|e| e["kind"].as_str().unwrap());
    let story: Vec<&str> = all.filter(|k| k.starts_with("resume")).collect();
    let want = "resume.asked resume.retry resume.asked resume.sent resume.resumed";
    assert_eq!(story.join(" "), want);
    assert_eq!(events_of(&d, "resume.resumed")[0]["data"]["by"], "message");
}

#[test]
fn a_message_that_comes_to_nothing_is_tried_again_then_told() {
    let (mut d, _t) = daemon("retries", true);
    d.settings.notify = false;
    stands(&d, "s1", json!({"stop": week(now_ms() - 10_000)}));
    turn(&mut d);
    let (mut waits, mut ids) = (vec![], vec![]);
    // Refused, then gone nowhere, then a turn the API failed.
    for round in 0..6 {
        let id = asked(&d, "s1")["id"].clone();
        ids.push(id.as_str().unwrap().to_string());
        match round {
            0 => {
                answers(&mut d, "s1", &id, "sent", None);
                listed(&mut d, "s1").updated_ms -= 20_000;
                d.process_resume();
            }
            1 => {
                answers(&mut d, "s1", &id, "sent", None);
                let failed = json!({"turn_at_ms": later(), "turn_end": "error"});
                stands(&d, "s1", failed);
                turn(&mut d);
            }
            _ => answers(&mut d, "s1", &id, "refused", Some("blocked by a hook")),
        }
        assert_eq!(state(&mut d, "s1"), EntryState::Pending, "round {round}");
        waits.push(wait(&mut d, "s1"));
        assert!(told(&d).iter().all(|t| !t.contains("Fix the login")));
        due(&mut d, "s1");
    }
    assert!(waits.windows(2).all(|w| w[0] < w[1]), "{waits:?}");
    assert!(ids.windows(2).all(|w| w[0] != w[1]), "{ids:?}");
    let id = asked(&d, "s1")["id"].clone();
    answers(&mut d, "s1", &id, "refused", Some("blocked by a hook"));
    assert_eq!(state(&mut d, "s1"), EntryState::Failed);
    // Told once, and left to the person.
    d.process_resume();
    d.process_resume();
    let said = told(&d);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("blocked by a hook"), "{said:?}");
    assert_eq!(events_of(&d, "resume.failed").len(), 1);
    assert_eq!(requests(&d, "s1"), 0);
    // « Send » starts over.
    send(&mut d, "s1", None);
    assert_eq!(state(&mut d, "s1"), EntryState::Sending);
    assert_eq!(listed(&mut d, "s1").tries, 0);
}

/// Asked again within a millisecond, or once the clock was set back.
/// Six tries refused on an account whose numbers show room (they lag behind, or it was no usage limit): the
/// session is given up. Another account takes it on, or the reset its limit named; else it would stay stopped
/// for days beside an account with room.
#[test]
fn a_session_given_up_on_refusals_goes_on_once_that_can_help() {
    for way in ["switch", "reset", "a-models-reset"] {
        let (mut d, _t) = daemon(&format!("given-up-{way}"), true);
        d.settings.reset_margin_seconds = 0;
        numbers(&mut d, "perso", &[("five_hour", 40.0), ("seven_day", 20.0)]);
        let resets = now_ms() + HOUR;
        let refused = |d: &mut Daemon| {
            let at = later();
            let mut stop =
                json!({"at_ms": at, "claim": "five_hour", "resets_at_ms": resets, "menu": true});
            // Only the transcript says when a model's week starts again.
            if way == "a-models-reset" {
                (stop["claim"], stop["resets_at_ms"]) = (Value::Null, Value::Null);
                writes(d, "abc", &[refusal(at)]);
            }
            stands(d, "s1", json!({"conversation": "abc", "stop": stop}));
            turn(d);
        };
        for _ in 0..6 {
            refused(&mut d);
            due(&mut d, "s1");
            asked(&d, "s1");
        }
        refused(&mut d);
        assert_eq!(state(&mut d, "s1"), EntryState::Failed);
        assert_eq!(told(&d).len(), 1);
        assert!(listed(&mut d, "s1").resets_at_ms > Some(now_ms()), "{way}");
        // Nothing has changed: it is left to the person.
        turn(&mut d);
        assert_eq!(requests(&d, "s1"), 0);
        if way == "switch" {
            d.do_switch("pro", "", false).unwrap();
            told(&d);
        } else {
            listed(&mut d, "s1").resets_at_ms = Some(now_ms() - 1);
        }
        turn(&mut d);
        turn(&mut d);
        asked(&d, "s1");
        let e = listed(&mut d, "s1");
        assert_eq!((e.tries, e.note.clone()), (0, None), "{way}");
        assert!(told(&d).is_empty(), "{way}");
    }
}

#[test]
fn each_request_has_a_name_of_its_own() {
    let (mut d, _t) = daemon("names", true);
    stands(&d, "s1", json!({"stop": week(now_ms() - 10_000)}));
    turn(&mut d);
    let mut names = vec![asked(&d, "s1")["id"].clone()];
    for _ in 0..5 {
        let e = listed(&mut d, "s1");
        (e.request, e.state) = (None, EntryState::Pending);
        due(&mut d, "s1");
        names.push(asked(&d, "s1")["id"].clone());
    }
    let all: std::collections::HashSet<_> = names.iter().map(Value::to_string).collect();
    assert_eq!(all.len(), names.len(), "{names:?}");
}

// ---- in the window --------------------------------------------------------------------------

/// What the person typed is for the stop they saw: not for the next one, on whichever account.
#[test]
fn a_message_typed_for_one_stop_is_not_sent_at_the_next() {
    let (mut d, _t) = daemon("old-text", true);
    let at = now_ms() - 10_000;
    stands(&d, "s1", json!({"stop": week(at)}));
    turn(&mut d);
    send(&mut d, "s1", Some("Yes, drop the old table."));
    assert_eq!(asked(&d, "s1")["text"], "Yes, drop the old table.");
    // They answer the session themselves, and it stops again: that message never went.
    let t = later();
    stands(&d, "s1", json!({"turn_at_ms": t, "stop": week(t + 90)}));
    // The new account is out, and the first one has room again.
    d.handle(Cmd::Restate);
    numbers(&mut d, "pro", &[("five_hour", 100.0)]);
    numbers(&mut d, "perso", &[("five_hour", 1.0), ("seven_day", 40.0)]);
    d.exhausted.clear();
    turn(&mut d);
    assert_eq!(d.active().as_deref(), Some("perso"));
    assert_eq!(asked(&d, "s1")["text"], d.settings.resume_text());
}

/// A page drawn a moment ago can name a session that left the list since: who asked is told.
#[test]
fn a_session_that_left_the_list_is_said_so() {
    let (mut d, _t, _) = waits("left-the-list");
    assert_eq!(send(&mut d, "none", None)["unknown"], json!(["none"]));
    let r = send(&mut d, "s1", None);
    assert_eq!((&r["sent"], &r["unknown"]), (&json!(["s1"]), &json!([])));
    assert_eq!(dismiss(&mut d, "s1")["dismissed"], json!(["s1"]));
    // Dismissed: no longer there for either.
    assert_eq!(dismiss(&mut d, "s1")["unknown"], json!(["s1"]));
    assert_eq!(send(&mut d, "s1", None)["unknown"], json!(["s1"]));
    assert_eq!(state(&mut d, "s1"), EntryState::Dismissed);
}

#[test]
fn without_auto_send_the_user_resumes_it_by_hand() {
    let (mut d, _t) = daemon("manual", false);
    let at = now_ms() - 10_000;
    stands(&d, "s1", json!({"stop": week(at)}));
    turn(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Ready);
    assert_eq!(told(&d).len(), 2, "the switch, and the session");
    turn(&mut d);
    assert_eq!(next(&d, "s1"), None);
    send(&mut d, "s1", Some("Drop the old table."));
    let cmd = asked(&d, "s1");
    assert_eq!(cmd["text"], "Drop the old table.");
    // A prompt waits on the person: the mod holds the message and says so.
    let asks = Some("permission prompt");
    answers(&mut d, "s1", &cmd["id"], "needs_you", asks);
    assert_eq!(state(&mut d, "s1"), EntryState::NeedsYou);
    assert_eq!(listed(&mut d, "s1").note.as_deref(), asks);
    // Refused after all: tried again without asking the person a second time.
    answers(&mut d, "s1", &cmd["id"], "refused", Some("stopped"));
    due(&mut d, "s1");
    let again = asked(&d, "s1");
    assert_eq!(again["text"], "Drop the old table.");
    // It goes, and is in the conversation: what follows an API error is the usual message.
    answers(&mut d, "s1", &again["id"], "sent", None);
    let failed = json!({"turn_at_ms": later(), "turn_end": "error"});
    stands(&d, "s1", failed);
    turn(&mut d);
    due(&mut d, "s1");
    assert_eq!(asked(&d, "s1")["text"], d.settings.resume_text());
}

#[test]
fn turning_resume_without_asking_on_sends_what_was_ready() {
    let (mut d, _t) = daemon("turned-on", false);
    stands(&d, "s1", json!({"stop": week(now_ms() - 10_000)}));
    turn(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Ready);
    told(&d);
    // A settings file of an older version, off with nobody having chosen it.
    d.resume_by_default();
    assert!(d.settings.auto_send);
    turn(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Sending);
    // Said once the mod is there to do it, and once.
    assert!(told(&d).is_empty());
    d.mods.lock().unwrap().status = Some(crate::claude_mod::ModStatus {
        installed: Some("1".into()),
        enabled: true,
        current: true,
        ..Default::default()
    });
    turn(&mut d);
    turn(&mut d);
    let title = tr(&d.lang(), "auto_send_title");
    let said = told(&d);
    assert!(said.len() == 1 && said[0].starts_with(&title), "{said:?}");
    // Turned off by the person since: it stays off.
    let mut s = Settings::load(&d.paths.settings_file()).unwrap();
    assert!(s.auto_send && Settings::default().auto_send);
    (s.auto_send, s.auto_send_chosen) = (false, true);
    d.settings = s;
    d.resume_by_default();
    assert!(!d.settings.auto_send);
}

#[test]
fn a_dialog_that_stays_open_is_told_once() {
    let (mut d, _t) = daemon("menu", true);
    // Notices are off: what waits for the person is said all the same.
    d.settings.notify = false;
    stands(&d, "s1", json!({"stop": week(now_ms() - 10_000)}));
    turn(&mut d);
    told(&d);
    let id = asked(&d, "s1")["id"].clone();
    answers(&mut d, "s1", &id, "needs_you", Some("limit_menu"));
    let note = tr(&d.lang(), "limit_menu_open");
    assert_eq!(listed(&mut d, "s1").note.as_ref(), Some(&note));
    assert_eq!(events_of(&d, "resume.needs_you").len(), 1);
    d.process_resume();
    assert!(told(&d).is_empty());
    // Nothing times out while it waits on the person, who is told once it lasts.
    listed(&mut d, "s1").updated_ms = 0;
    d.process_resume();
    d.process_resume();
    assert_eq!(state(&mut d, "s1"), EntryState::NeedsYou);
    let said = told(&d);
    assert!(said.len() == 1 && said[0].contains(&note), "{said:?}");
    answers(&mut d, "s1", &id, "sent", None);
    assert_eq!(state(&mut d, "s1"), EntryState::Sent);
}

#[test]
fn a_session_put_on_the_list_by_hand_marks_no_account() {
    let (mut d, _t) = daemon("by-hand", false);
    stands(&d, "s1", json!({}));
    stands(&d, "p1", json!({"interactive": false}));
    d.mod_tick();
    let (tx, rx) = std::sync::mpsc::channel();
    d.handle(Cmd::Add {
        sessions: vec!["s1".into(), "p1".into(), "none".into()],
        reply: tx,
    });
    assert_eq!(rx.recv().unwrap().unwrap()["added"], json!(["s1"]));
    let mut d = restarted(d);
    back(&mut d);
    stands(&d, "s1", json!({"kind": "hello"}));
    turn(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Ready);
    assert!(d.exhausted.is_empty());
    send(&mut d, "s1", None);
    let at = json!(listed(&mut d, "s1").blocked_at_ms);
    assert_eq!(asked(&d, "s1")["at_ms"], at);
}

#[test]
fn sessions_stopped_together_go_at_once_or_are_offered_together() {
    for auto in [true, false] {
        let (mut d, _t) = daemon(if auto { "both-auto" } else { "both" }, auto);
        d.settings.collect_seconds = 30;
        d.settings.spontaneous_restart_seconds = 10;
        let at = now_ms() - 10_000;
        for id in ["s1", "s2"] {
            stands(&d, id, json!({"stop": week(at)}));
        }
        turn(&mut d);
        // One switch for both.
        assert_eq!(events_of(&d, "switch").len(), 1);
        for id in ["s1", "s2"] {
            if auto {
                assert_eq!(asked(&d, id)["at_ms"], at);
            } else {
                assert_eq!(state(&mut d, id), EntryState::Pending);
                assert!((25_000..=30_000).contains(&wait(&mut d, id)));
            }
        }
    }
}

#[test]
fn the_journal_does_not_keep_what_was_typed() {
    let (mut d, _t) = daemon("journal", true);
    let title = "deploy with hunter2";
    let stop = week(now_ms() - 10_000);
    stands(&d, "s1", json!({"title": title, "stop": stop}));
    turn(&mut d);
    send(&mut d, "s1", Some("the key is hunter2"));
    dismiss(&mut d, "s1");
    let file = std::fs::read_to_string(d.paths.log_file()).unwrap();
    assert!(file.contains("session.limit") && file.contains("resume.asked"));
    assert!(!file.contains("hunter2"), "{file}");
    // The window shows which session it was, and where.
    assert!(!file.contains("\"/w\""), "{file}");
    let shown = &events_of(&d, "session.limit")[0]["data"];
    assert_eq!(
        (&shown["title"], &shown["cwd"]),
        (&json!(title), &json!("/w"))
    );
}
