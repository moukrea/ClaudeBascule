//! An account whose plan Claude Code cannot use any more (`plans.rs`): what says so, who takes over, when it is
//! taken again, and what is said of it.

use super::resume::{due, requests};
use super::*;
use crate::daemon::signin::Then;
use std::sync::atomic::AtomicUsize;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;

/// The refusal, as Claude Code wrote it on 1 and 8 December 2026.
fn refusal(at_ms: i64) -> Value {
    let mut row = api_error(at_ms, "oauth_org_not_allowed");
    row["apiErrorStatus"] = json!(403);
    row["apiErrorType"] = json!("permission_error");
    row
}

/// A turn of this session, begun just now by `by`, is refused; the service has not looked further yet.
fn just_refused(d: &mut Daemon, id: &str, by: &str) {
    let began = later();
    std::thread::sleep(Duration::from_millis(3));
    let rows = [prompt(by, began), refusal(began + 2)];
    writes(d, &format!("c-{id}"), &rows);
    stands(d, id, json!({"turn_at_ms": began, "turn_end": "error"}));
    turn(d);
}

fn refused_by(d: &mut Daemon, id: &str, by: &str) {
    just_refused(d, id, by);
    settles(d);
}

fn refused(d: &mut Daemon, id: &str) {
    refused_by(d, id, "human");
}

/// The profiles that are asked answer, however long that takes, and the loop goes on.
fn settles(d: &mut Daemon) {
    let until = Instant::now() + Duration::from_secs(20);
    let mut turns = 8;
    while turns > 0 && Instant::now() < until {
        d.accounts_tick();
        std::thread::sleep(Duration::from_millis(2));
        turns = if d.asks_a_profile() { 8 } else { turns - 1 };
    }
}

/// Claude's message goes to this session, and its turn is refused too. False when it is sent none.
fn tried_and_refused(d: &mut Daemon, id: &str) -> bool {
    if d.resume.is_empty() {
        return false;
    }
    d.cuts_wait_no_more();
    due(d, id);
    let Some(c) = std::iter::from_fn(|| next(d, id)).find(|c| c["type"] == "resume") else {
        return false;
    };
    let request = json!({"id": c["id"], "outcome": "sent", "note": null});
    let at = later();
    let rows = [prompt("plugin", at), refusal(at + 2)];
    writes(d, &format!("c-{id}"), &rows);
    std::thread::sleep(Duration::from_millis(5));
    let over = json!({"turn_at_ms": at, "turn_end": "error", "request": request});
    stands(d, id, over);
    turn(d);
    settles(d);
    true
}

/// The figures of a session, from an account's windows.
fn figures(d: &Daemon, name: &str) -> Value {
    let u = d.usage_of(name).unwrap();
    let its = |w: &Window| {
        let ends = w.resets_at.as_deref().and_then(crate::engine::parse_ms);
        json!({"kind": w.name, "percent": w.percent, "resets_at_ms": ends})
    };
    u.windows.iter().map(its).collect()
}

/// Those of a session whose shell has the token of an account that is not in the list.
fn own_figures() -> Value {
    json!([{"kind": "five_hour", "percent": 40.0, "resets_at_ms": now_ms() + HOUR},
        {"kind": "seven_day", "percent": 40.0, "resets_at_ms": now_ms() + 100 * HOUR}])
}

/// Claude answered this session a turn begun a moment ago, on the account in use.
fn answered(d: &mut Daemon, id: &str) {
    let its =
        json!({"turn_at_ms": later(), "turn_end": "answer", "limits": figures(d, &active(d))});
    stands(d, id, its);
    turn(d);
}

/// It is in the middle of a turn begun `ago`: its mod reports nothing meanwhile.
fn works(d: &mut Daemon, id: &str, ago: i64) {
    let limits = figures(d, &active(d));
    let at = now_ms() - ago;
    let its = json!({"turn_at_ms": at, "turn_end": null, "status": "busy", "limits": limits, "limits_at_ms": at});
    stands(d, id, its);
    turn(d);
}

/// An agent of a session at work is refused.
fn agent_refused(d: &mut Daemon, id: &str) -> Value {
    let by = LastTurn {
        plan: true,
        ..LastTurn::limit(None, None, now_ms())
    };
    d.mod_limit(id, by, true)
}

/// A `claude -p` run begun just now is refused; the service has not looked further yet.
fn script_refused(d: &mut Daemon, id: &str) {
    let began = later();
    std::thread::sleep(Duration::from_millis(3));
    let rows = [prompt("sdk", began), refusal(began + 2)];
    writes(d, &format!("c-{id}"), &rows);
    let its = json!({"turn_at_ms": began, "turn_end": "error", "interactive": false});
    stands(d, id, its);
    turn(d);
}

/// The sign-in of this session is refused (401), as a turn begun just now ends.
fn sign_in_refused(d: &mut Daemon, id: &str) {
    let began = later();
    std::thread::sleep(Duration::from_millis(3));
    let mut end = api_error(began + 2, "authentication_failed");
    end["apiErrorStatus"] = json!(401);
    end["apiErrorType"] = json!("authentication_error");
    writes(d, &format!("c-{id}"), &[prompt("human", began), end]);
    stands(d, id, json!({"turn_at_ms": began, "turn_end": "error"}));
    turn(d);
    settles(d);
}

/// Each account's windows end at a time of their own.
fn with_resets(d: &mut Daemon) {
    for (i, v) in d.accounts.values_mut().enumerate() {
        let hours = [3 + i as i64, 60 + 7 * i as i64];
        for (w, h) in v.usage.as_mut().unwrap().windows.iter_mut().zip(hours) {
            let at = now_ms() + h * HOUR + HOUR / 2;
            let at = chrono::DateTime::from_timestamp_millis(at).unwrap();
            w.resets_at = Some(at.to_rfc3339());
        }
    }
}

const ROOM: [(&str, f64); 2] = [("five_hour", 40.0), ("seven_day", 20.0)];
const FULL: [(&str, f64); 2] = [("five_hour", 40.0), ("seven_day", 100.0)];

/// Room on both accounts, perso in use. Their profiles cannot be read.
fn both(tag: &str) -> (Daemon, Tmp) {
    let (mut d, t) = daemon(&format!("plan-{tag}"), true);
    for name in ["perso", "pro"] {
        numbers(&mut d, name, &ROOM);
    }
    with_resets(&mut d);
    (d, t)
}

fn three(tag: &str) -> (Daemon, Tmp) {
    let (mut d, t) = both(tag);
    with_a_third(&mut d);
    numbers(&mut d, "third", &ROOM);
    with_resets(&mut d);
    (d, t)
}

/// Nobody but perso, which is in use.
fn alone(tag: &str) -> (Daemon, Tmp) {
    let (mut d, t) = both(tag);
    d.list.accounts.retain(|a| a.name == "perso");
    d.list.save(&d.paths.accounts_file()).unwrap();
    d.handle(Cmd::Restate);
    (d, t)
}

fn active(d: &Daemon) -> String {
    d.active().unwrap()
}

fn left_out(d: &Daemon) -> Vec<String> {
    let all = d.list.accounts.iter().map(|a| a.name.clone());
    all.filter(|n| d.no_plan(n)).collect()
}

fn passes(d: &mut Daemon, ms: i64) {
    if let Some(ls) = d.last_switch.as_mut() {
        ls.at_ms -= ms;
    }
    d.plan_ages(ms);
    settles(d);
}

/// What the profiles answer from now on, by token; how many times they were asked.
fn profiles(
    d: &mut Daemon,
    says: impl Fn(&str) -> anyhow::Result<String> + Send + Sync + 'static,
) -> Arc<AtomicUsize> {
    let n = Arc::new(AtomicUsize::new(0));
    let asked = n.clone();
    d.reader.source.plan = Arc::new(move |token| {
        assert!(token.starts_with("A-RT-"), "the token itself: {token}");
        asked.fetch_add(1, Ordering::SeqCst);
        says(token)
    });
    n
}

/// They are asked now.
fn asked_now(d: &mut Daemon) {
    d.plans_are_asked_now();
    settles(d);
}

/// The profiles say this of a plan, and are asked now.
fn profile_says(d: &mut Daemon, state: &'static str) {
    profiles(d, move |_| Ok(state.into()));
    asked_now(d);
}

/// The biller says that the plan of this account is not active, as its quotas are read.
fn over(d: &mut Daemon, name: &str, state: &'static str) {
    d.plan_refused_to_a_read(name);
    profile_says(d, state);
    assert!(d.no_plan(name));
}

// ---- what says so -------------------------------------------------------------------------------

/// Seen for real: every session of the computer refused, one after the other, until its person came back.
#[test]
fn the_sessions_a_plan_stopped_go_on_with_another_account() {
    let (mut d, _t) = both("left");
    profiles(&mut d, |_| Ok("past_due".into()));
    for id in ["s1", "s2", "s3"] {
        just_refused(&mut d, id, "human");
    }
    settles(&mut d);
    assert_eq!(active(&d), "pro");
    assert_eq!(events_of(&d, "plan.refused").len(), 1);
    let switch = &events_of(&d, "switch")[0];
    assert_eq!(switch["data"]["reason"], "signed_out: no_plan");
    for id in ["s1", "s2", "s3"] {
        d.cuts_wait_no_more();
        due(&mut d, id);
        let text = asked(&d, id)["text"].clone();
        assert!(text.as_str().unwrap().contains("an API error cut you off"));
    }
    let told = told(&d);
    assert_eq!(
        told.len(),
        2,
        "the switch, and what there is to do: {told:?}"
    );
    assert!(
        told[1].contains("a payment of perso@example.com is late"),
        "{told:?}"
    );
    assert!(told[0].contains("perso@example.com's plan"), "{told:?}");
    assert_eq!(published(&d, "perso")["no_plan"], "late");
    assert_eq!(published(&d, "pro")["no_plan"], Value::Null);
    // No new sign-in helps, and none is asked for.
    assert!(!d.is_refused("perso"));
}

/// Anthropic refuses one request of a paying account at times (anthropics/claude-code#90875), whose other sessions
/// are answered all along. Moved to an account at its limit, they would all stop.
#[test]
fn one_refusal_moves_nobody() {
    for says in ["active", "nothing"] {
        let (mut d, _t) = both(&format!("one-{says}"));
        all_out(&mut d);
        if says == "active" {
            profiles(&mut d, |_| Ok("active".into()));
        }
        works(&mut d, "w1", HOUR);
        refused(&mut d, "s1");
        assert_eq!(active(&d), "perso");
        assert!(told(&d).is_empty() && left_out(&d).is_empty());
        assert_eq!(published(&d, "perso")["no_plan"], Value::Null);
        due(&mut d, "s1");
        asked(&d, "s1");
    }
}

/// Refused once more, with nobody served there meanwhile: it is left for a while, longer each time, though its
/// profile has nothing against it, or cannot be read.
#[test]
fn refused_again_and_again_an_account_is_left_for_a_while() {
    for says in ["active", "nothing"] {
        let (mut d, _t) = both(&format!("again-{says}"));
        if says == "active" {
            profiles(&mut d, |_| Ok("active".into()));
        }
        refused(&mut d, "s1");
        passes(&mut d, 30_000);
        refused(&mut d, "s2");
        assert_eq!(active(&d), "perso", "too soon to tell");
        passes(&mut d, 20_000);
        for pause in [15 * MINUTE, HOUR, 6 * HOUR] {
            numbers(&mut d, "pro", &ROOM);
            refused(&mut d, "s1");
            assert_eq!(active(&d), "pro", "{says} {pause}");
            assert_eq!(published(&d, "perso")["no_plan"], "refused");
            // The one that took over is full in its turn: no way back before the end of the pause.
            numbers(&mut d, "pro", &[("five_hour", 100.0), ("seven_day", 20.0)]);
            passes(&mut d, pause - MINUTE);
            assert_eq!(active(&d), "pro", "{says} {pause}");
            passes(&mut d, 2 * MINUTE);
            assert_eq!(active(&d), "perso", "{says} {pause}");
        }
    }
}

/// Somebody is served on the account: the one that is refused has a trouble of its own.
#[test]
fn who_is_served_there_speaks_for_the_account() {
    let (mut d, _t) = both("served");
    refused(&mut d, "s1");
    for _ in 0..3 {
        passes(&mut d, 5 * MINUTE);
        works(&mut d, "s2", 20 * MINUTE);
        refused(&mut d, "s1");
        assert!(left_out(&d).is_empty());
    }
    passes(&mut d, 5 * MINUTE);
    answered(&mut d, "s2");
    refused(&mut d, "s1");
    assert!(left_out(&d).is_empty());
    // Nobody is any more.
    let its = json!({"turn_at_ms": now_ms() - HOUR, "turn_end": "answer"});
    stands(&d, "s2", its);
    turn(&mut d);
    passes(&mut d, MINUTE);
    refused(&mut d, "s1");
    assert_eq!(left_out(&d), ["perso"]);
}

/// Four sessions are tried two seconds apart, and each refusal takes longer than that: the next one, asked a moment
/// ago, is not being served.
#[test]
fn sessions_tried_one_behind_the_other_are_not_served() {
    let (mut d, _t) = both("waves");
    profiles(&mut d, |_| Ok("active".into()));
    let all = ["s1", "s2", "s3", "s4"];
    for (wave, wait) in [0, 15, 60].into_iter().enumerate() {
        passes(&mut d, wait * 1000);
        for (i, id) in all.iter().enumerate() {
            if let Some(next) = all.get(i + 1).filter(|_| wave > 0) {
                let at = now_ms() - 1_000;
                let its = json!({"turn_at_ms": at, "turn_end": null, "status": "busy"});
                stands(&d, next, its);
            }
            refused_by(&mut d, id, "plugin");
            passes(&mut d, 2_000);
        }
    }
    assert_eq!(left_out(&d), ["perso"]);
}

/// The one that took over answers, is full in its turn, and Claude Code comes back: those answers were not the refused
/// account's, whose first refusal is one more.
#[test]
fn answers_given_elsewhere_do_not_speak_for_it() {
    let (mut d, _t) = both("elsewhere");
    profiles(&mut d, |_| Ok("active".into()));
    refused(&mut d, "s1");
    passes(&mut d, MINUTE);
    refused(&mut d, "s1");
    assert_eq!(active(&d), "pro");
    answered(&mut d, "s2");
    numbers(&mut d, "pro", &[("five_hour", 100.0), ("seven_day", 20.0)]);
    passes(&mut d, 16 * MINUTE);
    assert_eq!(active(&d), "perso");
    refused(&mut d, "s1");
    assert_eq!(left_out(&d), ["perso"]);
}

/// One session is refused wherever it goes (an incident, or a token of its own in its shell): three healthy
/// accounts are not left one after the other.
#[test]
fn refused_everywhere_a_session_leaves_one_account_at_most() {
    let (mut d, _t) = three("everywhere");
    profiles(&mut d, |_| Ok("active".into()));
    refused(&mut d, "s1");
    for _ in 0..40 {
        passes(&mut d, MINUTE);
        tried_and_refused(&mut d, "s1");
        assert!(left_out(&d).len() < 2, "{:?}", left_out(&d));
    }
    assert_eq!(events_of(&d, "switch").len(), 1);
    assert!(told(&d).len() <= 2);
}

/// The figures of a session whose shell has a token of its own are no account's of the list: what refuses it says
/// nothing of them, nor what answers it.
#[test]
fn a_session_with_a_sign_in_of_its_own_says_nothing() {
    let (mut d, _t) = three("own");
    profiles(&mut d, |_| Ok("active".into()));
    let its = json!({"turn_at_ms": now_ms() - HOUR, "turn_end": "answer", "limits": own_figures()});
    stands(&d, "s1", its);
    turn(&mut d);
    for _ in 0..3 {
        refused(&mut d, "s1");
        passes(&mut d, MINUTE);
        assert!(!tried_and_refused(&mut d, "s1"));
    }
    assert!(left_out(&d).is_empty() && told(&d).is_empty());
    // Its answers do not end the wait of those the account in use refuses.
    let (mut d, _t) = alone("own-answers");
    profiles(&mut d, |_| Ok("past_due".into()));
    refused(&mut d, "s1");
    for _ in 0..3 {
        passes(&mut d, MINUTE);
        let its = json!({"turn_at_ms": later(), "turn_end": "answer", "limits": own_figures()});
        stands(&d, "own", its);
        turn(&mut d);
        assert_eq!(state(&mut d, "s1"), EntryState::Waiting);
        // Nobody uses the account: its five hours do not run any more.
        let u = d.accounts.get_mut("perso").unwrap().usage.as_mut().unwrap();
        u.windows[0].resets_at = None;
        u.fetched_at = now_ms() + HOUR;
    }
    assert_eq!(told(&d).len(), 1);
}

/// Its account has new windows since its last answer (a new plan, a reset that was used), or left the list: a session
/// is no less one of ours, whatever stops it.
#[test]
fn a_session_told_of_windows_that_are_gone_is_still_ours() {
    let new_windows = |u: &mut Usage| {
        for (w, hours) in u.windows.iter_mut().zip([2, 167]) {
            let at = chrono::DateTime::from_timestamp_millis(now_ms() + hours * HOUR);
            w.resets_at = Some(at.unwrap().to_rfc3339());
        }
        u.fetched_at = now_ms() + 1;
    };
    for (tag, plan) in [
        ("sign-in", false),
        ("plan", true),
        ("sign-in-gone", false),
        ("plan-gone", true),
        ("plan-day", true),
        ("sign-in-unknown", false),
    ] {
        let (mut d, _t) = three(&format!("gone-{tag}"));
        profiles(&mut d, move |_| {
            Ok(if plan { "past_due" } else { "active" }.into())
        });
        let mut its = match tag {
            "sign-in-unknown" => own_figures(),
            _ => figures(&d, "third"),
        };
        if tag == "plan-day" {
            // Its last answer was yesterday's: only the week still runs.
            its[0]["resets_at_ms"] = json!(now_ms() - 20 * HOUR);
        }
        let its = json!({"turn_at_ms": later(), "turn_end": "answer", "limits": its});
        stands(&d, "s1", its);
        turn(&mut d);
        if tag.ends_with("gone") {
            d.list.accounts.retain(|a| a.name != "third");
            d.list.save(&d.paths.accounts_file()).unwrap();
            d.handle(Cmd::Restate);
        } else {
            new_windows(d.accounts.get_mut("third").unwrap().usage.as_mut().unwrap());
        }
        match plan {
            true => refused(&mut d, "s1"),
            false => sign_in_refused(&mut d, "s1"),
        }
        assert!(d.resume.contains_key("c-s1"), "{tag}");
        assert_eq!(active(&d) != "perso", plan, "{tag}");
    }
}

/// The accounts' numbers do not say whose a session's figures are: an account that was idle when it was read, or that
/// has none. It is taken for one of ours.
#[test]
fn a_session_nobody_can_place_is_ours() {
    for tag in ["idle", "unread"] {
        let (mut d, _t) = both(&format!("doubt-{tag}"));
        profiles(&mut d, |_| Ok("past_due".into()));
        let usage = &mut d.accounts.get_mut("perso").unwrap().usage;
        match tag {
            "unread" => *usage = None,
            _ => {
                let u = usage.as_mut().unwrap();
                u.windows.iter_mut().for_each(|w| w.resets_at = None);
                u.fetched_at = now_ms() - MINUTE;
            }
        }
        let its = json!({"turn_at_ms": later(), "turn_end": "answer", "limits": own_figures()});
        stands(&d, "s1", its);
        turn(&mut d);
        refused(&mut d, "s1");
        assert!(d.resume.contains_key("c-s1"), "{tag}");
        assert_eq!(active(&d), "pro", "{tag}");
    }
}

/// A request under way as Claude Code changed account is the former one's, half a minute after on macOS. A refusal
/// from before this service is of nobody knows whom: Claude Code may have been signed in with another account since.
#[test]
fn a_refusal_nobody_can_place_blames_nobody() {
    let (mut d, _t) = both("around");
    profiles(&mut d, |_| Ok("past_due".into()));
    let began = later();
    d.do_switch("pro", "manual", true).unwrap();
    std::thread::sleep(Duration::from_millis(3));
    let rows = [prompt("human", began), refusal(now_ms())];
    writes(&d, "c-s1", &rows);
    let its = json!({"turn_at_ms": began, "turn_end": "error"});
    stands(&d, "s1", its);
    turn(&mut d);
    settles(&mut d);
    assert!(d.plans.is_empty());
    d.paths.main.keychain = Some(("service".into(), "account".into()));
    let its = d.sessions["s1"].clone();
    for after in [100, 30_500, 40_900] {
        let switched = now_ms() - after - 5;
        d.last_switch.as_mut().unwrap().at_ms = switched;
        let s = crate::claude_mod::Session {
            turn_at_ms: Some(switched + after.min(30_000)),
            ..its.clone()
        };
        d.plan_refused(&s, false, switched + after);
        assert!(d.plans.is_empty(), "{after} ms after");
    }
    d.paths.main.keychain = None;
    let (mut d, _t) = both("before");
    d.started_ms = now_ms() + HOUR;
    refused(&mut d, "s1");
    assert!(d.plans.is_empty());
}

/// `--resume` of a conversation that ends on a refusal: that one is not of now, and may have been answered since.
#[test]
fn a_conversation_opened_again_blames_no_plan() {
    let (mut d, _t) = both("opened");
    profiles(&mut d, |_| Ok("past_due".into()));
    d.started_ms = 0;
    let at = now_ms() - 5 * MINUTE;
    writes(&d, "c-s1", &[prompt("human", at - 100), refusal(at)]);
    let opens =
        json!({"kind": "hello", "turn_at_ms": null, "turn_end": null, "started_ms": now_ms()});
    stands(&d, "s1", opens);
    turn(&mut d);
    settles(&mut d);
    assert!(d.plans.is_empty());
}

/// Claude Code works with a key, or a token, by its settings: the accounts have nothing to do with what refuses it.
#[test]
fn a_key_has_no_plan() {
    let (mut d, _t) = both("key");
    profiles(&mut d, |_| Ok("past_due".into()));
    *d.auth.other.lock().unwrap() = Some("oauth_token".into());
    refused(&mut d, "s1");
    assert!(d.plans.is_empty());
}

/// Only scripts work here (`claude -p`): each run is refused, and nothing waits for them.
#[test]
fn a_plan_refused_to_a_script_is_known() {
    let (mut d, _t) = both("script");
    profiles(&mut d, |_| Ok("past_due".into()));
    script_refused(&mut d, "p1");
    settles(&mut d);
    assert_eq!(active(&d), "pro");
    assert!(d.resume.is_empty());
}

/// One with a token of its own, whose plan is over, runs every five minutes: nothing tells whose it is, and the
/// profiles have nothing against the accounts of the list.
#[test]
fn a_script_refused_all_night_leaves_no_account() {
    let (mut d, _t) = three("script-own");
    profiles(&mut d, |_| Ok("active".into()));
    for run in 0..20 {
        passes(&mut d, 5 * MINUTE);
        script_refused(&mut d, &format!("p{run}"));
        settles(&mut d);
        assert!(left_out(&d).is_empty(), "at run {run}");
    }
    assert!(told(&d).is_empty());
}

/// A mod up to 0.18.1 does not say how a turn ended: its session comes to rest, and the transcript says.
#[test]
fn a_session_of_an_older_mod_tells_it_too() {
    let (mut d, _t) = both("older");
    profiles(&mut d, |_| Ok("past_due".into()));
    hello(&d, "s1", true);
    turn(&mut d);
    let is = |d: &mut Daemon, status: &str| {
        report(
            d,
            json!({"kind": "state", "session": "s1", "status": status, "at_ms": now_ms()}),
        );
        turn(d);
    };
    is(&mut d, "busy");
    is(&mut d, "idle");
    // Claude Code writes it a moment later.
    let at = later();
    writes(&d, "s1", &[prompt("human", at - 100), refusal(at)]);
    d.started_ms = 0;
    turn(&mut d);
    settles(&mut d);
    assert_eq!(active(&d), "pro");
}

/// An agent is refused: its profile is asked at once, and those that start from then on work with the account that
/// takes over.
#[test]
fn an_agent_refused_has_the_profile_asked() {
    for (says, moves) in [("past_due", true), ("active", false)] {
        let (mut d, _t) = both(&format!("agent-{says}"));
        profiles(&mut d, move |_| Ok(says.into()));
        works(&mut d, "s1", MINUTE);
        assert_eq!(agent_refused(&mut d, "s1")["reason"], "no_plan");
        settles(&mut d);
        assert_eq!(active(&d) == "pro", moves);
        assert!(d.resume.is_empty(), "nobody stopped the session");
    }
    // Of a session that has not introduced itself yet: no limit was met.
    let (mut d, _t) = both("agent-unknown");
    profiles(&mut d, |_| Ok("active".into()));
    assert_eq!(agent_refused(&mut d, "s9")["reason"], "no_plan");
    settles(&mut d);
    assert!(d.exhausted.is_empty() && active(&d) == "perso");
}

/// Twelve are refused together, one after the other, and their profile takes its time: it is not asked for each, and the
/// loop goes on for the other sessions, without a rest until the answer.
#[test]
fn agents_refused_together_do_not_hold_the_loop() {
    let (mut d, _t) = both("agents");
    let gate = Gate::default();
    let g = gate.clone();
    let asked = profiles(&mut d, move |_| {
        g.pass();
        Ok("past_due".into())
    });
    works(&mut d, "s1", MINUTE);
    works(&mut d, "s2", MINUTE);
    let start = Instant::now();
    for _ in 0..12 {
        agent_refused(&mut d, "s1");
        d.accounts_tick();
        std::thread::sleep(Duration::from_millis(5));
    }
    let held = start.elapsed();
    assert!(held < Duration::from_secs(20), "it waited: {held:?}");
    assert!(d.asks_a_profile() && active(&d) == "perso");
    gate.open();
    let until = Instant::now() + Duration::from_secs(20);
    while active(&d) == "perso" && Instant::now() < until {
        settles(&mut d);
    }
    assert_eq!(active(&d), "pro");
    let n = asked.load(Ordering::SeqCst);
    assert!(n < 4, "{n} times");
}

/// Two requests of a long workflow are refused a minute apart, though its other agents are answered all along: only
/// the profile can speak against the account.
#[test]
fn agents_refused_now_and_then_leave_no_account() {
    let (mut d, _t) = both("workflow");
    profiles(&mut d, |_| Ok("active".into()));
    works(&mut d, "s1", 20 * MINUTE);
    for _ in 0..3 {
        agent_refused(&mut d, "s1");
        passes(&mut d, MINUTE);
    }
    assert!(left_out(&d).is_empty());
}

/// Its quotas are refused too: its profile says before any session finds out, and no sign-in is asked for or
/// renewed. Anthropic did answer, all the same.
#[test]
fn a_plan_refused_to_a_read_is_known_before_any_session() {
    let (mut d, _t) = both("read");
    let renewed = Arc::new(AtomicUsize::new(0));
    let r = renewed.clone();
    d.reader.source.renew = Arc::new(move |_, _| {
        r.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    let read = |d: &mut Daemon, name: &str, says: &'static str| {
        d.reader.source.fetch = Arc::new(move |_, _| anyhow::bail!(says));
        d.backoff.clear();
        d.read_at.clear();
        d.read_account(name);
    };
    read(&mut d, "perso", "usage: request failed: no route");
    assert!(d.offline());
    read(&mut d, "perso", "usage: no plan (HTTP 403)");
    assert!(!d.offline());
    settles(&mut d);
    assert!(left_out(&d).is_empty(), "its profile says nothing");
    profiles(&mut d, |_| Ok("canceled".into()));
    read(&mut d, "pro", "usage: no plan (HTTP 403)");
    asked_now(&mut d);
    assert!(d.no_plan("pro"));
    // In other words of Anthropic's from then on.
    for _ in 0..4 {
        read(&mut d, "pro", "usage: refused (HTTP 403)");
    }
    assert!(!d.is_refused("pro") && renewed.load(Ordering::SeqCst) == 0);
}

// ---- who takes over, and when it is taken again -------------------------------------------------

/// Chosen by the person, who may have just paid, it is used; refused again, it is left again.
#[test]
fn the_person_can_choose_it_all_the_same() {
    let (mut d, _t) = both("chosen");
    profiles(&mut d, |_| Ok("past_due".into()));
    refused(&mut d, "s1");
    assert_eq!(active(&d), "pro");
    d.do_switch("perso", "manual", true).unwrap();
    for _ in 0..3 {
        d.review();
        assert_eq!(active(&d), "perso");
    }
    assert_eq!(published(&d, "perso")["no_plan"], Value::Null);
    refused(&mut d, "s1");
    assert_eq!(active(&d), "pro");
}

/// An update restarts the service: the account stays left out, and nothing is said again.
#[test]
fn a_restart_remembers_it() {
    let (mut d, _t) = both("restart");
    profiles(&mut d, |_| Ok("past_due".into()));
    refused(&mut d, "s1");
    told(&d);
    let mut d = restarted(d);
    numbers(&mut d, "perso", &[("five_hour", 0.0), ("seven_day", 0.0)]);
    numbers(&mut d, "pro", &[("five_hour", 100.0), ("seven_day", 20.0)]);
    profile_says(&mut d, "past_due");
    assert_eq!(active(&d), "pro");
    let said = told(&d);
    assert!(said.iter().all(|t| !t.contains("payment")), "{said:?}");
}

/// Nobody else has room: said once, the sessions wait without a try, and all go on as soon as Claude answers
/// there again (the person paid, and wrote in one of them).
#[test]
fn with_nobody_else_the_sessions_wait_for_its_first_answer() {
    for long in [false, true] {
        let (mut d, _t) = alone(&format!("alone-{long}"));
        profiles(&mut d, |_| Ok("past_due".into()));
        for id in ["s1", "s2"] {
            refused(&mut d, id);
            turn(&mut d);
        }
        let said = told(&d);
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(state(&mut d, "s1"), EntryState::Waiting);
        assert_eq!(requests(&d, "s1") + requests(&d, "s2"), 0);
        profiles(&mut d, |_| anyhow::bail!("profile: HTTP 503"));
        passes(&mut d, 20 * MINUTE);
        match long {
            false => answered(&mut d, "s3"),
            // Its turn is not over yet: a refused one would be, within seconds.
            true => works(&mut d, "s3", 6 * MINUTE),
        }
        settles(&mut d);
        assert_eq!(events_of(&d, "plan.works").len(), 1);
        assert_eq!(published(&d, "perso")["no_plan"], Value::Null);
        for id in ["s1", "s2"] {
            turn(&mut d);
            d.cuts_wait_no_more();
            due(&mut d, id);
            asked(&d, id);
        }
    }
}

/// Given up after its last try, a session goes on all the same once Claude answers there again.
#[test]
fn a_session_given_up_goes_on_once_the_plan_works() {
    let (mut d, _t) = alone("given-up");
    profiles(&mut d, |_| Ok("active".into()));
    refused(&mut d, "s1");
    for _ in 0..40 {
        let pause = if d.no_plan("perso") {
            25 * HOUR
        } else {
            MINUTE
        };
        passes(&mut d, pause);
        turn(&mut d);
        tried_and_refused(&mut d, "s1");
        if state(&mut d, "s1") == EntryState::Failed {
            break;
        }
    }
    assert_eq!(state(&mut d, "s1"), EntryState::Failed);
    assert!(d.no_plan("perso"));
    answered(&mut d, "s2");
    settles(&mut d);
    turn(&mut d);
    d.cuts_wait_no_more();
    due(&mut d, "s1");
    asked(&d, "s1");
}

/// Its profile says that a payment is late: nobody goes there until it says otherwise. The session that waits for it
/// then goes on by itself.
#[test]
fn a_plan_that_is_paid_again_is_used_again() {
    let (mut d, _t) = both("paid");
    all_out(&mut d);
    profiles(&mut d, |_| Ok("past_due".into()));
    refused(&mut d, "s1");
    for _ in 0..4 {
        passes(&mut d, 20 * HOUR);
        asked_now(&mut d);
        turn(&mut d);
    }
    assert_eq!(state(&mut d, "s1"), EntryState::Waiting);
    let mut d = restarted(d);
    numbers(&mut d, "perso", &ROOM);
    all_out(&mut d);
    with_resets(&mut d);
    stands(&d, "s1", json!({"kind": "hello", "turn_end": "error"}));
    assert_eq!(published(&d, "perso")["no_plan"], "late");
    profile_says(&mut d, "active");
    assert_eq!(events_of(&d, "plan.works").len(), 1);
    for _ in 0..3 {
        d.review();
        turn(&mut d);
    }
    d.cuts_wait_no_more();
    due(&mut d, "s1");
    asked(&d, "s1");
}

/// The profile has no word on the plan any more (it cannot be read, or the field is gone): the last one does not
/// hold for ever.
#[test]
fn the_billers_word_holds_for_a_day() {
    let (mut d, _t) = both("word");
    over(&mut d, "pro", "canceled");
    profiles(&mut d, |_| anyhow::bail!("profile: nothing on the plan"));
    passes(&mut d, 23 * HOUR);
    assert!(d.no_plan("pro"));
    for _ in 0..2 {
        passes(&mut d, 2 * HOUR);
    }
    assert!(!d.no_plan("pro"));
}

/// The computer was off for two days: the profile is asked again before anybody goes there.
#[test]
fn a_weekend_off_does_not_make_a_plan_good() {
    let (mut d, _t) = both("weekend");
    over(&mut d, "pro", "past_due");
    d.plan_ages(50 * HOUR);
    numbers(&mut d, "perso", &FULL);
    let mut d = restarted(d);
    let asked = profiles(&mut d, |_| Ok("past_due".into()));
    d.rules.look_again = true;
    settles(&mut d);
    assert_eq!(active(&d), "perso");
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    d.plan_ages(20 * HOUR);
    settles(&mut d);
    assert!(d.no_plan("pro"), "that was news of today");
}

/// Signed in again from its card: with another organization's plan, maybe. The biller's word stands until the profile
/// has another one, with the new sign-in; without a word, it starts over.
#[test]
fn a_new_sign_in_has_the_profile_asked() {
    for resting in [true, false] {
        let (mut d, _t) = match resting {
            true => both("signed-in"),
            false => alone("signed-in-alone"),
        };
        d.rules.started = Some(Instant::now());
        profiles(&mut d, |token| match token {
            "A-RT-perso" => Ok("canceled".into()),
            _ => Ok("active".into()),
        });
        refused(&mut d, "s1");
        assert!(d.no_plan("perso"));
        signs_in(&d, "perso", "RT-perso-2");
        d.take_in("perso", Then::Nothing, None);
        assert_eq!(events_of(&d, "login.adopted").len(), 1);
        assert!(d.no_plan("perso"), "nothing says that it works yet");
        settles(&mut d);
        assert!(!d.no_plan("perso"), "resting: {resting}");
    }
    let left = |d: &mut Daemon| {
        refused(d, "s1");
        passes(d, MINUTE);
        refused(d, "s1");
        assert!(d.no_plan("perso"));
    };
    let (mut d, _t) = both("signed-in-unknown");
    left(&mut d);
    signs_in(&d, "perso", "RT-perso-2");
    d.take_in("perso", Then::Nothing, None);
    assert!(!d.no_plan("perso"));
    // Signed out meanwhile, then in from anywhere.
    let (mut d, _t) = both("signed-in-again");
    d.rules.started = Some(Instant::now());
    left(&mut d);
    let perso = d.paths.account_slot("perso");
    for (its, out) in [(ended(), true), (oauth("RT-perso-2"), false)] {
        perso.set_oauth(Some(&its)).unwrap();
        d.handle(Cmd::Restate);
        assert_eq!(d.no_plan("perso"), out);
    }
    // `/login` in Claude Code, with the same account.
    let (mut d, _t) = alone("signed-in-there");
    d.rules.started = Some(Instant::now());
    let mut its = oauth("RT-perso");
    its["refreshTokenExpiresAt"] = json!(now_ms() + 20 * 24 * HOUR);
    d.paths.main.set_oauth(Some(&its)).unwrap();
    d.handle(Cmd::Restate);
    left(&mut d);
    turn(&mut d);
    its = oauth("RT-perso-2");
    its["refreshTokenExpiresAt"] = json!(now_ms() + 30 * 24 * HOUR);
    d.paths.main.set_oauth(Some(&its)).unwrap();
    d.handle(Cmd::Restate);
    turn(&mut d);
    assert!(!d.no_plan("perso"));
}

/// A plan that is over needs no sign-in: nobody is asked for one, whenever it ends or ended.
#[test]
fn nobody_is_asked_to_sign_in_for_a_plan_that_is_over() {
    let (mut d, _t) = both("no-sign-in");
    let mut o = oauth("RT-pro");
    o["refreshTokenExpiresAt"] = json!(now_ms() + 48 * HOUR);
    let pro = d.paths.account_slot("pro");
    pro.set_oauth(Some(&o)).unwrap();
    d.handle(Cmd::Restate);
    let look = |d: &mut Daemon| {
        for _ in 0..5 {
            d.renew_drive_at(now_ms());
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    look(&mut d);
    assert_eq!(d.to_sign_in(now_ms()), Some(vec!["pro".to_string()]));
    let sitting = |d: &Daemon, first| d.to_come(first, false, now_ms());
    assert_eq!(sitting(&d, None), ["pro"]);
    over(&mut d, "pro", "canceled");
    look(&mut d);
    assert_eq!(d.to_sign_in(now_ms()), None);
    assert!(sitting(&d, None).is_empty());
    assert_eq!(sitting(&d, Some("pro")), ["pro"], "from its card");
    pro.set_oauth(Some(&ended())).unwrap();
    d.handle(Cmd::Restate);
    numbers(&mut d, "perso", &FULL);
    assert_eq!(d.help_words("en", true, false).0, "");
}

/// It is the only account: the question about its sign-in, put before, leaves the screen.
#[test]
fn the_question_of_an_only_account_leaves_with_its_plan() {
    let (mut d, _t) = alone("only");
    let mut o = oauth("RT-perso");
    o["refreshTokenExpiresAt"] = json!(now_ms() + 48 * HOUR);
    d.paths.main.set_oauth(Some(&o)).unwrap();
    d.handle(Cmd::Restate);
    for _ in 0..5 {
        d.renew_drive_at(now_ms());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(on_screen(&mut d), 1);
    over(&mut d, "perso", "canceled");
    d.renew_drive_at(now_ms());
    assert_eq!(on_screen(&mut d), 0);
}

/// `/logout` in Claude Code, then `/login` with the same account, which is at its limit: that is why it is left.
#[test]
fn signed_in_again_at_its_limit_it_is_left_for_that() {
    let (mut d, _t) = both("relogin");
    d.mark_exhausted("perso", vec!["seven_day".into()], now_ms() + 30 * HOUR);
    d.accounts.get_mut("perso").unwrap().state.place = Where::SignedOut;
    d.review();
    let went = &events_of(&d, "switch")[0]["data"]["reason"];
    assert!(went.as_str().unwrap().starts_with("wall"), "{went}");
}

/// A session refused with no account left is woken by what ends in the background, and refused each time: these are
/// no tries. It is not given up, and goes on when the pause is over.
#[test]
fn a_session_woken_while_it_waits_is_not_given_up() {
    let (mut d, _t) = alone("woken");
    refused(&mut d, "s1");
    passes(&mut d, MINUTE);
    refused(&mut d, "s1");
    assert!(d.no_plan("perso"));
    for _ in 0..9 {
        refused_by(&mut d, "s1", "task-notification");
    }
    turn(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Waiting);
    assert_eq!(told(&d).len(), 1);
    passes(&mut d, 16 * MINUTE);
    turn(&mut d);
    due(&mut d, "s1");
    asked(&d, "s1");
}

/// The person signs out in Claude Code before they sign in with another account: a message could only fail.
#[test]
fn signed_out_by_the_person_nothing_goes() {
    let (mut d, _t) = alone("logout");
    profiles(&mut d, |_| Ok("past_due".into()));
    refused(&mut d, "s1");
    d.paths.main.set_oauth(None).unwrap();
    d.paths.main.set_account(None).unwrap();
    d.handle(Cmd::Restate);
    for _ in 0..3 {
        d.accounts_tick();
        due(&mut d, "s1");
        turn(&mut d);
    }
    assert_eq!(requests(&d, "s1"), 0);
}

/// The mod's word on a turn can come before Claude Code wrote what failed it: that is waited for.
#[test]
fn the_row_of_a_try_can_come_after_the_mods_word() {
    let (mut d, _t) = three("late-row");
    profiles(&mut d, |token| match token {
        "A-RT-pro" => Ok("canceled".into()),
        _ => Ok("active".into()),
    });
    numbers(&mut d, "perso", &FULL);
    numbers(&mut d, "pro", &[("five_hour", 1.0), ("seven_day", 1.0)]);
    let at = now_ms();
    writes(&d, "c-s1", &[prompt("human", at - 100), super::refusal(at)]);
    stands(&d, "s1", json!({"stop": week(at)}));
    turn(&mut d);
    assert_eq!(active(&d), "pro");
    due(&mut d, "s1");
    let request = json!({"id": asked(&d, "s1")["id"], "outcome": "sent", "note": null});
    let at = later();
    writes(&d, "c-s1", &[prompt("plugin", at)]);
    let failed = later();
    let its = json!({"turn_at_ms": at, "turn_end": "error", "request": request});
    stands(&d, "s1", its);
    turn(&mut d);
    writes(&d, "c-s1", &[refusal(failed)]);
    turn(&mut d);
    settles(&mut d);
    assert_eq!(active(&d), "third");
}

/// Before a limit, a switch waits for Claude Code. The account in use has no plan any more meanwhile: its sessions
/// are stopped, and another account is looked for. Nor does it go where the plan is over.
#[test]
fn a_switch_that_waits_hears_of_the_plans() {
    let (mut d, _t) = three("held");
    numbers(&mut d, "perso", &[("five_hour", 97.0), ("seven_day", 20.0)]);
    numbers(&mut d, "pro", &[("five_hour", 1.0), ("seven_day", 1.0)]);
    profiles(&mut d, |_| Ok("past_due".into()));
    let lock = renews(&d, "pro");
    at_once(|| d.review());
    assert_eq!(d.switching_to(), Some("pro"));
    at_once(|| refused(&mut d, "s1"));
    waited(&mut d, 11);
    assert_eq!(active(&d), "third");
    drop(lock);
    let (mut d, _t) = three("held-to");
    numbers(&mut d, "pro", &[("five_hour", 1.0), ("seven_day", 1.0)]);
    profiles(&mut d, |_| Ok("past_due".into()));
    let lock = renews(&d, "pro");
    at_once(|| refused(&mut d, "s1"));
    assert_eq!(d.switching_to(), Some("pro"));
    at_once(|| over(&mut d, "pro", "canceled"));
    std::fs::remove_dir(&lock).unwrap();
    waited(&mut d, 1);
    at_once(|| settles(&mut d));
    assert_eq!(active(&d), "third");
    let went = events_of(&d, "switch");
    assert_eq!(went.len(), 1, "{went:?}");
}

/// The computer's clock was an hour ahead, and the network puts it right.
#[test]
fn a_clock_set_back_is_taken_off_its_times() {
    let (mut d, _t) = alone("clock");
    refused(&mut d, "s1");
    passes(&mut d, MINUTE);
    refused(&mut d, "s1");
    assert!(d.no_plan("perso"));
    d.clock = crate::daemon::turns::Clock::new(now_ms() + HOUR);
    d.plan_ages(-HOUR);
    d.look_at_clock();
    passes(&mut d, 16 * MINUTE);
    assert!(!d.no_plan("perso"));
}

/// The profile was asked before the person chose that account, and answers after it was refused again: it is no word
/// on that new doubt.
#[test]
fn an_old_answer_of_the_profile_is_not_used_later() {
    let (mut d, _t) = both("old-answer");
    over(&mut d, "pro", "past_due");
    let gate = Arc::new(AtomicUsize::new(0));
    let (g, calls) = (gate.clone(), Arc::new(AtomicUsize::new(0)));
    let n = calls.clone();
    profiles(&mut d, move |_| {
        if n.fetch_add(1, Ordering::SeqCst) > 0 {
            return Ok("active".into());
        }
        while g.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok("past_due".into())
    });
    d.plans_are_asked_now();
    d.plans_tick();
    while calls.load(Ordering::SeqCst) == 0 {
        std::thread::sleep(Duration::from_millis(1));
    }
    d.do_switch("pro", "manual", true).unwrap();
    refused(&mut d, "s1");
    gate.store(1, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(30));
    settles(&mut d);
    assert_eq!(active(&d), "pro");
    assert!(left_out(&d).is_empty());
}

// ---- what is said, and spent --------------------------------------------------------------------

/// Its profile says what there is to do: told once, on the card for as long as it lasts.
#[test]
fn what_its_profile_says_is_told_once() {
    for (state, card, title) in [
        ("past_due", "late", "a payment of pro@example.com is late"),
        ("canceled", "over", "pro@example.com's plan has ended"),
    ] {
        let (mut d, _t) = both(&format!("told-{state}"));
        over(&mut d, "pro", state);
        let said = told(&d);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains(title), "{said:?}");
        assert_eq!(published(&d, "pro")["no_plan"], card);
        for _ in 0..3 {
            asked_now(&mut d);
        }
        assert!(told(&d).is_empty());
    }
    // One they keep out of the rotation has its card.
    let (mut d, _t) = both("told-aside");
    d.settings.rotation = vec!["perso".into()];
    over(&mut d, "pro", "past_due");
    assert!(told(&d).is_empty());
}

/// While an account is left out, nothing is written at each turn, nor at each look at its profile.
#[test]
fn the_disk_is_left_alone_meanwhile() {
    let (mut d, _t) = both("disk");
    over(&mut d, "pro", "past_due");
    d.remember();
    let files = [d.paths.state_file(), d.paths.log_file()];
    let seen = |p: &PathBuf| {
        std::fs::metadata(p)
            .and_then(|m| Ok((m.modified()?, m.len())))
            .unwrap()
    };
    let before = files.each_ref().map(seen);
    for _ in 0..5 {
        asked_now(&mut d);
        d.remember();
    }
    assert_eq!(files.each_ref().map(seen), before);
}

/// The pause is over: the account is shown, and gone to, from that very turn on.
#[test]
fn a_pause_that_ends_is_seen_at_once() {
    let (mut d, _t) = alone("pause");
    refused(&mut d, "s1");
    passes(&mut d, MINUTE);
    refused(&mut d, "s1");
    d.publish();
    assert_eq!(d.shared.lock().unwrap()["nowhere"]["windows"], "");
    d.plan_ages(HOUR);
    d.accounts_tick();
    d.publish();
    assert_eq!(d.shared.lock().unwrap()["nowhere"], Value::Null);
    assert_eq!(published(&d, "perso")["no_plan"], Value::Null);
}

/// A spare account refused once is not asked about for weeks.
#[test]
fn its_profile_is_asked_only_while_that_serves() {
    let (mut d, _t) = both("asked");
    let asked = profiles(&mut d, |_| Ok("active".into()));
    refused(&mut d, "s1");
    let before = asked.load(Ordering::SeqCst);
    assert!(before > 0);
    d.plan_ages(HOUR);
    for _ in 0..3 {
        asked_now(&mut d);
    }
    assert_eq!(asked.load(Ordering::SeqCst), before);
    assert!(d.plans.is_empty());
}

#[test]
fn a_profile_that_cannot_be_read_is_in_the_journal_once() {
    let (mut d, _t) = both("unread");
    profiles(&mut d, |token| match token {
        "A-RT-perso" => anyhow::bail!("profile: HTTP 403"),
        _ => Ok("past_due".into()),
    });
    for name in ["perso", "pro"] {
        d.plan_refused_to_a_read(name);
    }
    for _ in 0..5 {
        asked_now(&mut d);
    }
    let all = events_of(&d, "plan.state");
    let errors = all.iter().filter(|e| e["data"]["error"].is_string());
    assert_eq!(errors.count(), 1, "{all:?}");
}

/// The quotas of the account in use are refused for its plan though its sessions are answered: a limit may come
/// before the service sees it, which is told as for any other failure.
#[test]
fn quotas_nobody_reads_are_told_whatever_refuses_them() {
    let (mut d, _t) = both("silent");
    d.reader.source.fetch = Arc::new(|token, _| match token {
        "A-RT-perso" => anyhow::bail!("usage: no plan (HTTP 403)"),
        _ => Ok(usage(&ROOM)),
    });
    profiles(&mut d, |_| Ok("active".into()));
    for i in 0..3 {
        d.backoff.clear();
        d.read_at.clear();
        d.read_account("perso");
        asked_now(&mut d);
        if i == 0 {
            d.reader.unread.get_mut("perso").unwrap().since_ms -= 3 * HOUR;
        }
        works(&mut d, "s2", MINUTE);
        d.accounts_tick();
        d.tell_unread();
    }
    assert_eq!(active(&d), "perso");
    let said = told(&d);
    assert_eq!(said.len(), 1, "{said:?}");
}

/// Anthropic offers this account a reset.
fn offered(d: &mut Daemon, name: &str) {
    let at = |days: i64| (chrono::Utc::now() + chrono::Duration::days(days)).to_rfc3339();
    let mut u = usage(&FULL);
    u.fetched_at = now_ms() + HOUR;
    u.windows[1].resets_at = Some(at(3));
    u.resets = Some(crate::usage::Resets {
        eligible: true,
        grants: vec![crate::usage::Grant {
            id: "g-1".into(),
            resets_total: 1,
            resets_left: 1,
            clears: vec!["seven_day".into()],
            usable_now: true,
            ends_at: Some(at(2)),
            ..Default::default()
        }],
        ..Default::default()
    });
    d.accounts.get_mut(name).unwrap().usage = Some(u);
}

/// No reset is offered, used by itself, or spent by hand on an account nobody can use; nor does one that was asked
/// for go, once that is known.
#[test]
fn no_reset_is_spent_on_a_plan_that_is_refused() {
    let sent = Arc::new(AtomicUsize::new(0));
    let world = |tag: &str, plan: &str| {
        let (mut d, t) = both(&format!("reset-{tag}-{plan}"));
        let s = sent.clone();
        d.hands.claim = Arc::new(move |_, _, _| {
            s.fetch_add(1, Ordering::SeqCst);
            crate::resets::Said::Used
        });
        d.backoff.clear();
        d.settings.use_resets = "none_left".into();
        offered(&mut d, "pro");
        numbers(&mut d, "perso", &FULL);
        with_resets(&mut d);
        (d, t)
    };
    for (plan, uses) in [("canceled", 0), ("active", 1)] {
        let (mut d, _t) = world("alone", plan);
        assert_eq!(d.offered().len(), 1);
        d.plan_refused_to_a_read("pro");
        // Before a session needs it.
        profiles(&mut d, move |_| Ok(plan.into()));
        d.settings.use_resets = "never".into();
        asked_now(&mut d);
        assert_eq!(d.offered().len(), uses);
        d.settings.use_resets = "none_left".into();
        works(&mut d, "s2", 1_000);
        d.rules.look_again = true;
        settles(&mut d);
        assert_eq!(events_of(&d, "reset.asked").len(), uses, "{plan}");
    }
    let (mut d, _t) = world("by-hand", "canceled");
    d.settings.use_resets = "never".into();
    over(&mut d, "pro", "canceled");
    let e = d.use_reset("pro", None, "person").unwrap_err().to_string();
    assert_eq!(e, "reset: no_plan");
    let (mut d, _t) = world("under-way", "canceled");
    d.settings.use_resets = "never".into();
    sent.store(0, Ordering::SeqCst);
    let u = d.accounts.get_mut("pro").unwrap().usage.as_mut().unwrap();
    u.fetched_at = now_ms() - MINUTE;
    let refill = crate::engine::Refill {
        account: "pro".into(),
        grant: "g-1".into(),
        why: "limit",
    };
    assert!(d.use_by_itself(&refill));
    d.claims_tick();
    over(&mut d, "pro", "canceled");
    offered(&mut d, "pro");
    for _ in 0..5 {
        d.claims_tick();
    }
    assert_eq!(sent.load(Ordering::SeqCst), 0);
    assert_eq!(events_of(&d, "reset.failed")[0]["data"]["why"], "no_plan");
}
