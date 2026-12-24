//! A request refused in the middle of a turn (`steps.rs`): when it can be made again, and what the session's mod
//! is answered meanwhile.

use super::*;
use crate::claude_mod::Step;
use std::sync::mpsc::Receiver;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;

type Answer = Receiver<Result<Value, String>>;

/// A request that went just now, and was refused at once.
fn step(by: LastTurn) -> Step {
    Step {
        agent: false,
        sent_ms: later(),
        tries: 0,
        by,
        stale: false,
        retried: false,
    }
}

/// The mod asks about it, for this session at work.
fn asks_about(d: &mut Daemon, id: &str, step: Step) -> Answer {
    stands(d, id, json!({"status": "busy", "turn_end": null}));
    turn(d);
    let (reply, answer) = std::sync::mpsc::channel();
    std::thread::sleep(Duration::from_millis(2));
    let session = id.to_string();
    d.handle(Cmd::ModStep {
        session,
        step,
        reply,
    });
    answer
}

fn asks(d: &mut Daemon, id: &str, by: LastTurn) -> Answer {
    asks_about(d, id, step(by))
}

/// The figures of the session say that the account's five hours are used up.
fn five_hours() -> LastTurn {
    let its = LastTurn::limit(Some("five_hour".into()), Some(now_ms() + HOUR), now_ms());
    LastTurn {
        model: Some("claude-opus-5-5".into()),
        ..its
    }
}

/// They say nothing.
fn unknown(model: &str) -> LastTurn {
    LastTurn {
        model: Some(model.into()),
        ..LastTurn::limit(None, None, now_ms())
    }
}

/// One turn of the loop, as far as this goes: what the mod is answered, if anything.
fn one_turn(d: &mut Daemon, answer: &Answer) -> Option<Value> {
    d.accounts_tick();
    d.steps_tick();
    std::thread::sleep(Duration::from_millis(3));
    answer.try_recv().ok().map(Result::unwrap)
}

/// The mod's answer, once it comes.
fn told_so_far(d: &mut Daemon, answer: &Answer) -> Option<Value> {
    let until = Instant::now() + Duration::from_secs(20);
    while Instant::now() < until {
        if let Some(a) = one_turn(d, answer) {
            return Some(a);
        }
    }
    None
}

fn again(d: &mut Daemon, answer: &Answer) -> Option<bool> {
    told_so_far(d, answer).map(|a| a["again"] == true)
}

/// The request is still held after some turns.
fn is_held(d: &mut Daemon, answer: &Answer) -> bool {
    (0..12).all(|_| one_turn(d, answer).is_none())
}

fn active(d: &Daemon) -> String {
    d.active().unwrap()
}

/// The accounts are read when asked, and have these windows; the profiles say `plan`.
fn answer_with(d: &mut Daemon, of: fn(&str) -> anyhow::Result<Usage>, plan: &'static str) {
    d.backoff.clear();
    d.reader.source.fetch = Arc::new(move |token, _| of(token));
    d.reader.source.plan = Arc::new(move |_| Ok(plan.into()));
}

const ROOM: [(&str, f64); 2] = [("five_hour", 40.0), ("seven_day", 20.0)];

/// Room on both by the last read, perso in use.
fn both(tag: &str) -> (Daemon, Tmp) {
    let (mut d, t) = daemon(&format!("steps-{tag}"), true);
    numbers(&mut d, "perso", &ROOM);
    numbers(&mut d, "pro", &ROOM);
    (d, t)
}

/// The account in use is at its limit: another one takes over, and the request goes again there. So do those of the
/// others, refused before the switch. Nobody was stopped: there is nobody to resume.
#[test]
fn a_limit_in_a_turn_goes_on_elsewhere() {
    let (mut d, _t) = daemon("steps-limit", true);
    let first = asks(&mut d, "s1", five_hours());
    let said = told_so_far(&mut d, &first).unwrap();
    assert_eq!(said["again"], true);
    assert!(said["message"].as_str().unwrap().contains("pro"), "{said}");
    assert_eq!(active(&d), "pro");
    // It went on the account just left.
    let before = Step {
        agent: true,
        sent_ms: now_ms() - MINUTE,
        ..step(five_hours())
    };
    let second = asks_about(&mut d, "s2", before);
    let said = told_so_far(&mut d, &second).unwrap();
    assert_eq!(
        (&said["again"], &said["message"]),
        (&json!(true), &json!(null))
    );
    assert_eq!(events_of(&d, "switch").len(), 1);
    assert!(
        events_of(&d, "session.limit").is_empty(),
        "nobody was stopped"
    );
    assert!(d.resume.is_empty());
    assert!(!d.exhausted.contains_key("pro"));
}

/// It went before a switch, to an account that cannot answer it by now: it would only be refused again.
#[test]
fn the_account_in_use_must_have_room() {
    for ends in [false, true] {
        let (mut d, _t) = both(&format!("no-room-{ends}"));
        d.do_switch("pro", "manual", true).unwrap();
        numbers(
            &mut d,
            "perso",
            &[("five_hour", 100.0), ("seven_day", 100.0)],
        );
        if ends {
            for slot in [d.paths.main.clone(), d.paths.account_slot("perso")] {
                slot.set_oauth(Some(&ended())).unwrap();
            }
            d.handle(Cmd::Restate);
        } else {
            numbers(&mut d, "pro", &[("five_hour", 100.0), ("seven_day", 20.0)]);
        }
        let before = Step {
            sent_ms: now_ms() - MINUTE,
            ..step(five_hours())
        };
        let answer = asks_about(&mut d, "s1", before);
        assert_eq!(again(&mut d, &answer), Some(false), "signed out: {ends}");
    }
}

/// Nobody can take over, or nobody may: the refusal goes its way at once.
#[test]
fn with_nowhere_to_go_the_refusal_is_not_held() {
    let (mut d, _t) = daemon("steps-nowhere", true);
    all_out(&mut d);
    let answer = asks(&mut d, "s1", five_hours());
    assert_eq!(answer.try_recv().unwrap().unwrap()["again"], false);
    for (tag, set) in [
        (
            "auto",
            (|d: &mut Daemon| d.settings.auto_switch = false) as fn(&mut Daemon),
        ),
        ("limit", |d| d.settings.switch_on_limit = false),
        ("asks", |d| d.settings.auto_send = false),
        ("key", |d| {
            *d.auth.other.lock().unwrap() = Some("oauth_token".into())
        }),
    ] {
        let (mut d, _t) = daemon(&format!("steps-off-{tag}"), true);
        set(&mut d);
        let answer = asks(&mut d, "s1", five_hours());
        assert_eq!(answer.try_recv().unwrap().unwrap()["again"], false, "{tag}");
        assert!(d.steps.is_empty(), "{tag}");
    }
    // An agent is no session to resume: it goes on, though the person wants to be asked.
    let (mut d, _t) = daemon("steps-agent", false);
    let agent = Step {
        agent: true,
        ..step(five_hours())
    };
    let answer = asks_about(&mut d, "s1", agent);
    assert_eq!(again(&mut d, &answer), Some(true));
    // Nor has a script anybody to ask.
    let (mut d, _t) = daemon("steps-script", false);
    let run = json!({"status": "busy", "turn_end": null, "interactive": false});
    stands(&d, "p1", run);
    turn(&mut d);
    let (reply, answer) = std::sync::mpsc::channel();
    d.handle(Cmd::ModStep {
        session: "p1".into(),
        step: step(five_hours()),
        reply,
    });
    assert_eq!(again(&mut d, &answer), Some(true));
    // A session nobody knows.
    let (mut d, _t) = daemon("steps-stranger", true);
    let (reply, answer) = std::sync::mpsc::channel();
    d.handle(Cmd::ModStep {
        session: "nobody".into(),
        step: step(five_hours()),
        reply,
    });
    assert_eq!(answer.try_recv().unwrap().unwrap()["again"], false);
}

/// Claude Code holds the switch up (it renews a token there): the request waits for it, two minutes at most.
#[test]
fn a_request_waits_for_the_switch() {
    for ends in [true, false] {
        let (mut d, _t) = daemon(&format!("steps-held-{ends}"), true);
        let lock = renews(&d, "pro");
        let answer = at_once(|| asks(&mut d, "s1", five_hours()));
        assert!(at_once(|| is_held(&mut d, &answer)));
        if ends {
            std::fs::remove_dir(&lock).unwrap();
            waited(&mut d, 1);
        } else {
            d.steps_age(111_000);
        }
        assert_eq!(at_once(|| again(&mut d, &answer)), Some(ends));
        assert_eq!(active(&d) == "pro", ends);
    }
}

/// On macOS, Claude Code keeps the sign-in it had for half a minute: the request would be refused again.
#[test]
fn a_request_waits_for_the_new_sign_in_to_be_used() {
    let (mut d, _t) = daemon("steps-mac", true);
    let answer = asks(&mut d, "s1", five_hours());
    d.paths.main.keychain = Some(("service".into(), "account".into()));
    let made = d.steps_waiting();
    assert_eq!(made, 1);
    d.steps_tick();
    assert!(answer.try_recv().is_err());
    d.last_switch.as_mut().unwrap().at_ms -= 32_000;
    d.steps_tick();
    assert_eq!(answer.try_recv().unwrap().unwrap()["again"], true);
    d.paths.main.keychain = None;
}

/// The session's figures do not say what refused it. The account does: the week of that model is over there, or its
/// plan is, and the request goes on elsewhere. It has room, or cannot be read: nobody knows, and nothing is held
/// against it.
#[test]
fn the_account_says_what_refused_it() {
    let fable = |token: &str| match token {
        "A-RT-perso" => Ok(usage(&[
            ("five_hour", 40.0),
            ("seven_day", 20.0),
            ("model:Fable", 100.0),
        ])),
        _ => Ok(usage(&ROOM)),
    };
    let room = |_: &str| Ok(usage(&ROOM));
    let no_plan = |token: &str| match token {
        "A-RT-perso" => anyhow::bail!("usage: no plan (HTTP 403)"),
        _ => Ok(usage(&ROOM)),
    };
    let nothing = |_: &str| anyhow::bail!("usage: request failed: no route");
    type Reads = fn(&str) -> anyhow::Result<Usage>;
    for (tag, reads, plan, goes) in [
        ("model", fable as Reads, "active", true),
        ("plan", no_plan, "past_due", true),
        // Its quotas can still be read.
        ("plan-read", room, "past_due", true),
        ("room", room, "active", false),
        ("outage", nothing, "active", false),
    ] {
        let (mut d, _t) = both(&format!("says-{tag}"));
        answer_with(&mut d, reads, plan);
        // Its last answer was another model's: the person took this one since.
        writes(&d, "c-s1", &[answer(now_ms() - MINUTE)]);
        let its = asks(&mut d, "s1", unknown("claude-fable-5-1"));
        assert_eq!(again(&mut d, &its), Some(goes), "{tag}");
        assert_eq!(active(&d) == "pro", goes, "{tag}");
        let why = events_of(&d, "switch").pop();
        let why = why.map_or("", |e| e["data"]["reason"].as_str().unwrap());
        let said = match (goes, plan) {
            (false, _) => "",
            (_, "past_due") => "signed_out: no_plan",
            _ => "limit: model:Fable",
        };
        assert_eq!(why, said, "{tag}");
        assert!(goes || d.exhausted.is_empty(), "{tag}");
        assert_eq!(d.plans.contains_key("perso"), plan != "active", "{tag}");
    }
}

/// It is read once for the requests refused together, and given up when that takes too long.
#[test]
fn the_account_is_read_once_for_all() {
    let (mut d, _t) = both("once");
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (n, gate) = (reads.clone(), Gate::default());
    let g = gate.clone();
    d.backoff.clear();
    d.reader.source.fetch = Arc::new(move |token, _| {
        n.fetch_add(usize::from(token == "A-RT-perso"), Ordering::SeqCst);
        g.pass();
        Ok(usage(&ROOM))
    });
    let all: Vec<Answer> = (0..6)
        .map(|i| asks(&mut d, &format!("s{i}"), unknown("claude-opus-5-5")))
        .collect();
    assert!(is_held(&mut d, &all[0]));
    gate.open();
    for a in &all {
        assert_eq!(again(&mut d, a), Some(false));
    }
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    // Then less and less often, as long as nothing is found.
    for (secs, n) in [(5, 1), (6, 2), (12, 2), (9, 3)] {
        d.steps_age(secs * 1000);
        let answer = asks(&mut d, "s1", unknown("claude-opus-5-5"));
        assert_eq!(again(&mut d, &answer), Some(false));
        assert_eq!(reads.load(Ordering::SeqCst), n);
    }
    d.steps_looked = None;
    let answer = asks(&mut d, "s1", unknown("claude-opus-5-5"));
    d.steps_age(9_000);
    d.steps_tick();
    assert_eq!(answer.try_recv().unwrap().unwrap()["again"], false);
}

/// An agent refused at once though its account has room (« not your usage limit »): the request goes again there, a
/// moment later, twice. A main loop's refusal shows: it is tried again as after any failure. So does what fails once
/// Claude Code tried for minutes.
#[test]
fn an_agent_told_to_slow_down_goes_again_later() {
    let agent = |tries| Step {
        agent: true,
        tries,
        ..step(unknown("claude-opus-5-5"))
    };
    let (mut d, _t) = both("slow");
    answer_with(&mut d, |_| Ok(usage(&ROOM)), "active");
    for (tries, secs) in [(0, 5), (1, 15)] {
        let answer = asks_about(&mut d, "s1", agent(tries));
        assert!(is_held(&mut d, &answer));
        d.steps_age(secs * 1000);
        assert_eq!(again(&mut d, &answer), Some(true));
    }
    let long = Step {
        sent_ms: now_ms() - 3 * MINUTE,
        ..agent(0)
    };
    // It has another model to go to, once Claude Code tried this one by itself.
    let retried = Step {
        retried: true,
        ..agent(0)
    };
    for step in [agent(2), step(unknown("claude-opus-5-5")), long, retried] {
        let answer = asks_about(&mut d, "s1", step);
        assert_eq!(again(&mut d, &answer), Some(false));
    }
    assert_eq!(active(&d), "perso");
    assert!(d.exhausted.is_empty() && d.resume.is_empty());
}

/// The figures of a session are the former account's until the new one answers. Whatever fails there meanwhile, they
/// say nothing of it: the network goes, and no healthy account is left for it.
#[test]
fn figures_of_the_account_just_left_blame_nobody() {
    let (mut d, _t) = daemon("steps-stale", true);
    with_a_third(&mut d);
    let by = five_hours();
    let first = asks(&mut d, "s1", by.clone());
    assert_eq!(again(&mut d, &first), Some(true));
    assert_eq!(active(&d), "pro");
    d.backoff.clear();
    for (tries, goes) in [(1, true), (2, false), (3, false)] {
        let stale = Step {
            tries,
            stale: true,
            ..step(by.clone())
        };
        let answer = asks_about(&mut d, "s1", stale);
        d.steps_age(2_000);
        assert_eq!(again(&mut d, &answer), Some(goes), "{tries}");
    }
    assert_eq!(active(&d), "pro");
    assert!(d.exhausted.keys().eq(["perso"]), "{:?}", d.exhausted.keys());
    assert_eq!(events_of(&d, "switch").len(), 1);
}

/// The account that took over cannot answer either: its plan has ended, or the week of that model is over there. The
/// session's figures say nothing of it: it is found out at the third refusal, and the turn goes on on another one.
#[test]
fn the_next_account_may_be_no_better() {
    type Reads = fn(&str) -> anyhow::Result<Usage>;
    let fable = |token: &str| match token {
        "A-RT-pro" => Ok(usage(&[("five_hour", 5.0), ("model:Fable", 100.0)])),
        _ => Ok(usage(&ROOM)),
    };
    let room = |_: &str| Ok(usage(&ROOM));
    for (tag, reads, plan, why_left) in [
        ("plan", room as Reads, "canceled", "signed_out: no_plan"),
        ("model", fable, "active", "limit: model:Fable"),
    ] {
        let (mut d, _t) = daemon(&format!("steps-worse-{tag}"), true);
        with_a_third(&mut d);
        let by = LastTurn {
            model: Some("claude-fable-5-1".into()),
            ..five_hours()
        };
        // These are perso's own, whatever refuses the next request.
        let ends = by
            .resets_at_ms
            .and_then(chrono::DateTime::from_timestamp_millis);
        let u = d.accounts.get_mut("perso").unwrap().usage.as_mut().unwrap();
        u.windows[0].resets_at = Some(ends.unwrap().to_rfc3339());
        let first = asks(&mut d, "s1", by.clone());
        assert_eq!(again(&mut d, &first), Some(true));
        assert_eq!(active(&d), "pro");
        answer_with(&mut d, reads, plan);
        let stale = Step {
            tries: 2,
            stale: true,
            ..step(by)
        };
        let answer = asks_about(&mut d, "s1", stale);
        assert_eq!(again(&mut d, &answer), Some(true), "{tag}");
        assert_eq!(active(&d), "third", "{tag}");
        let went = events_of(&d, "switch");
        let why = went[1]["data"]["reason"].as_str().unwrap();
        assert_eq!(why, why_left, "{tag}");
    }
}

/// The switch went elsewhere than first said: the session is told where it is.
#[test]
fn the_session_is_told_where_it_goes() {
    let (mut d, _t) = daemon("steps-where", true);
    with_a_third(&mut d);
    let _lock = renews(&d, "pro");
    let answer = at_once(|| asks(&mut d, "s1", five_hours()));
    assert_eq!(d.switching_to(), Some("pro"));
    waited(&mut d, 11);
    let said = told_so_far(&mut d, &answer).unwrap();
    assert!(
        said["message"].as_str().unwrap().contains("third"),
        "{said}"
    );
}

/// A main loop's model is known by its answers, not by what refused it: once the person takes another, nobody
/// switches for the first one.
#[test]
fn a_refused_model_is_not_at_work() {
    let (mut d, _t) = both("model");
    answer_with(&mut d, |_| Ok(usage(&ROOM)), "active");
    let answer = asks(&mut d, "s1", unknown("claude-fable-5-1"));
    assert_eq!(again(&mut d, &answer), Some(false));
    assert!(d.need(&[]).working.is_empty());
}

/// Nobody is left: that is said once the session has stopped, with what becomes of it.
#[test]
fn nobody_left_is_said_with_what_becomes_of_the_session() {
    let (mut d, _t) = daemon("steps-said", true);
    all_out(&mut d);
    let answer = asks(&mut d, "s1", five_hours());
    assert_eq!(answer.try_recv().unwrap().unwrap()["again"], false);
    assert!(told(&d).is_empty() && d.resume.is_empty());
    limit(&mut d, "s1", now_ms());
    let said = told(&d);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("go on by themselves"), "{said:?}");
}

/// An account left once for its plan, a week ago at most, is asked about again.
#[test]
fn a_plan_refused_once_is_asked_about_again() {
    let (mut d, _t) = both("plan-again");
    d.plan_refused_to_a_read("perso");
    d.plan_ages(HOUR);
    let entry = d.plans.get("perso").cloned();
    d.plans_tick();
    // It was left then, and is kept in mind.
    let mut entry = entry.unwrap();
    entry.left_before(3);
    d.plans.insert("perso".into(), entry);
    answer_with(&mut d, |_| Ok(usage(&ROOM)), "past_due");
    let answer = asks(&mut d, "s1", unknown("claude-opus-5-5"));
    assert_eq!(again(&mut d, &answer), Some(true));
    assert_eq!(active(&d), "pro");
}

/// Anthropic wants no read of the account for now: nobody waits for one. That its sign-in ended is seen all the same.
#[test]
fn nobody_waits_for_a_read_that_cannot_be() {
    for ends in [false, true] {
        let (mut d, _t) = both(&format!("paused-{ends}"));
        d.backoff
            .insert("perso".into(), Instant::now() + Duration::from_secs(600));
        if ends {
            d.paths.main.set_oauth(Some(&ended())).unwrap();
        }
        let answer = asks(&mut d, "s1", unknown("claude-opus-5-5"));
        assert_eq!(again(&mut d, &answer), Some(ends));
        assert_eq!(active(&d) == "pro", ends);
        assert!(d.exhausted.is_empty());
    }
}

/// Claude Code tried for minutes before it gave up: an outage says nothing of a plan.
#[test]
fn an_outage_has_no_profile_asked() {
    for (took, n) in [(3 * MINUTE, 0), (0, 1)] {
        let (mut d, _t) = both(&format!("outage-{n}"));
        answer_with(&mut d, |_| Ok(usage(&ROOM)), "active");
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let a = asked.clone();
        d.reader.source.plan = Arc::new(move |_| {
            a.fetch_add(1, Ordering::SeqCst);
            Ok("past_due".into())
        });
        let long = Step {
            sent_ms: later() - took,
            ..step(unknown("claude-opus-5-5"))
        };
        let answer = asks_about(&mut d, "s1", long);
        assert_eq!(again(&mut d, &answer), Some(n > 0));
        assert_eq!(asked.load(Ordering::SeqCst), n);
    }
}

/// A session whose shell has a token of its own: its refusals are no account's of the list.
#[test]
fn a_session_with_a_token_of_its_own_is_left_alone() {
    let (mut d, _t) = both("own");
    let ends = |hours: i64| {
        let at = chrono::DateTime::from_timestamp_millis(now_ms() + hours * HOUR);
        Some(at.unwrap().to_rfc3339())
    };
    for v in d.accounts.values_mut() {
        for (w, hours) in v.usage.as_mut().unwrap().windows.iter_mut().zip([3, 70]) {
            w.resets_at = ends(hours);
        }
    }
    let its = json!([{"kind": "five_hour", "percent": 100.0, "resets_at_ms": now_ms() + HOUR}]);
    let own = json!({"status": "busy", "turn_end": null, "limits": its});
    stands(&d, "s1", own.clone());
    turn(&mut d);
    let (reply, answer) = std::sync::mpsc::channel();
    d.handle(Cmd::ModStep {
        session: "s1".into(),
        step: step(five_hours()),
        reply,
    });
    assert_eq!(answer.try_recv().unwrap().unwrap()["again"], false);
    assert_eq!(active(&d), "perso");
}

/// Claude Code's sign-in ended in the middle of a turn: another account takes over, and the request goes there.
#[test]
fn a_sign_in_that_ended_has_the_request_go_elsewhere() {
    let (mut d, _t) = both("ended");
    answer_with(&mut d, |_| Ok(usage(&ROOM)), "active");
    d.paths.main.set_oauth(Some(&ended())).unwrap();
    let answer = asks(&mut d, "s1", unknown("claude-opus-5-5"));
    assert_eq!(again(&mut d, &answer), Some(true));
    assert_eq!(active(&d), "pro");
}

/// Anthropic refuses the token of the account in use, whose renewal is under way: it is waited for, then the read with
/// the new one, and the request goes again on the same account.
#[test]
fn a_renewed_token_has_the_request_go_again() {
    let (mut d, _t) = both("renewed");
    let main = d.paths.main.clone();
    let (renewal, read) = (Gate::default(), Gate::default());
    let (g, r) = (renewal.clone(), read.clone());
    d.backoff.clear();
    d.reader.source.fetch = Arc::new(move |token, _| match token {
        "A-RT-perso" => anyhow::bail!("usage: refused (HTTP 401)"),
        "A-RT-perso-2" => {
            r.pass();
            Ok(usage(&ROOM))
        }
        _ => Ok(usage(&ROOM)),
    });
    d.reader.source.plan = Arc::new(|_| Ok("active".into()));
    d.reader.source.renew = Arc::new(move |_, _| {
        g.pass();
        main.set_oauth(Some(&oauth("RT-perso-2")))
    });
    // A refusal can pass: its token is renewed at the second one.
    d.read_at.clear();
    d.read_account("perso");
    let answer = asks(&mut d, "s1", unknown("claude-opus-5-5"));
    assert!(is_held(&mut d, &answer));
    d.steps_age(9_000);
    assert!(is_held(&mut d, &answer), "it takes its time");
    renewal.open();
    assert!(is_held(&mut d, &answer), "it is read with the new one");
    read.open();
    assert_eq!(again(&mut d, &answer), Some(true));
    assert_eq!(active(&d), "perso");
}

/// An update waits for the requests that are held.
#[test]
fn an_update_waits_for_a_held_request() {
    let (mut d, _t) = both("update");
    assert_eq!(d.update_blocker(), None);
    let gate = Gate::default();
    let g = gate.clone();
    d.reader.source.fetch = Arc::new(move |_, _| {
        g.pass();
        Ok(usage(&ROOM))
    });
    d.backoff.clear();
    let answer = asks(&mut d, "s1", unknown("claude-opus-5-5"));
    assert!(is_held(&mut d, &answer));
    assert_eq!(d.update_blocker(), Some("switch"));
    gate.open();
    assert_eq!(again(&mut d, &answer), Some(false));
    assert_eq!(d.update_blocker(), None);
}
