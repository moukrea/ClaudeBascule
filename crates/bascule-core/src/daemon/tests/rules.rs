//! The service follows the rules (`crate::engine`, whose tests have the situations): when it looks,
//! what it does, what it remembers and what it says.

use super::*;
use crate::daemon::reads::{Job, Read, Unread};
use crate::daemon::rules::Moved;
use crate::engine::Room;
use std::sync::atomic::{AtomicUsize, Ordering};

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;

fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap()
        .to_rfc3339()
}

/// Windows as (name, percent, reset in ms from now), read now.
pub(super) fn windows(ws: &[(&str, f64, i64)]) -> Usage {
    let now = now_ms();
    let mut u = usage(&ws.iter().map(|(n, p, _)| (*n, *p)).collect::<Vec<_>>());
    for (w, (_, _, r)) in u.windows.iter_mut().zip(ws) {
        w.resets_at = Some(iso(now + r));
    }
    u
}

/// Its last read was ten minutes ago.
fn not_read_lately(d: &mut Daemon, name: &str) {
    let then = Instant::now().checked_sub(Duration::from_secs(600));
    d.read_at.insert(name.into(), then.unwrap());
}

fn has(d: &mut Daemon, name: &str, u: Usage) {
    d.accounts.get_mut(name).unwrap().usage = Some(u);
}

/// perso is active; pro and third rest. Nobody reads their quotas. Somebody worked here a moment ago.
pub(super) fn three(tag: &str, perso: Usage, pro: Usage, third: Usage) -> (Daemon, Tmp) {
    let (mut d, t) = daemon(&format!("rules-{tag}"), true);
    d.settings.collect_seconds = 30;
    d.rules.worked_ms = now_ms();
    third_account(&mut d, "third");
    for (n, u) in [("perso", perso), ("pro", pro), ("third", third)] {
        has(&mut d, n, u);
    }
    (d, t)
}

/// One more account, signed in and resting.
fn third_account(d: &mut Daemon, name: &str) {
    let email = format!("{name}@example.com");
    d.list.add(&email).unwrap();
    d.list.save(&d.paths.accounts_file()).unwrap();
    let slot = d.paths.account_slot(name);
    slot.set_oauth(Some(&oauth(&format!("RT-{name}")))).unwrap();
    slot.set_account(Some(&json!({"emailAddress": email})))
        .unwrap();
    d.handle(Cmd::Restate);
    d.read_at.insert(name.into(), Instant::now());
    d.backoff
        .insert(name.into(), Instant::now() + Duration::from_secs(3600));
}

/// Anthropic offers a reset there, for two days.
fn with_a_reset(mut u: Usage) -> Usage {
    u.resets = Some(crate::usage::Resets {
        grants: vec![crate::usage::Grant {
            resets_left: 1,
            usable_now: true,
            ends_at: Some(iso(now_ms() + 2 * DAY)),
            ..Default::default()
        }],
        ..Default::default()
    });
    u
}

/// An account as Claude Code writes it.
fn who(name: &str) -> Value {
    json!({"emailAddress": format!("{name}@example.com"), "accountUuid": format!("u-{name}"),
        "organizationUuid": format!("o-{name}")})
}

fn full(ms: i64) -> Usage {
    windows(&[("seven_day", 100.0, ms)])
}

fn roomy() -> Usage {
    windows(&[("five_hour", 5.0, 3 * HOUR), ("seven_day", 20.0, 5 * DAY)])
}

/// A limit stops a session, as its mod tells it.
fn stopped(
    d: &mut Daemon,
    id: &str,
    claim: Option<&str>,
    resets_at_ms: Option<i64>,
    at: i64,
) -> Value {
    report(
        d,
        json!({"kind": "limit", "session": id, "claim": claim, "resets_at_ms": resets_at_ms, "at_ms": at}),
    );
    let (tx, rx) = std::sync::mpsc::channel();
    d.handle(Cmd::ModLimit {
        session: id.into(),
        agent: false,
        by: LastTurn::limit(claim.map(str::to_string), resets_at_ms, at),
        reply: tx,
    });
    rx.recv().unwrap().unwrap()
}

/// A session starts a turn, and works.
pub(super) fn works(d: &Daemon, id: &str) {
    assert!(report(
        d,
        json!({"kind": "state", "session": id, "status": "busy", "at_ms": now_ms() - 60_000})
    ));
}

/// The last switch happened `ms` ago, and both accounts were looked at since.
fn switched_ago(d: &mut Daemon, ms: i64) {
    d.last_switch.as_mut().unwrap().at_ms -= ms;
    d.handle(Cmd::Restate);
}

fn switches(d: &Daemon) -> Vec<String> {
    events_of(d, "switch")
        .iter()
        .map(|e| {
            let of = |k: &str| e["data"][k].as_str().unwrap_or("?").to_string();
            format!("{} → {} ({})", of("from"), of("to"), of("reason"))
        })
        .collect()
}

/// Every notice so far: title, body. « ! »: one that waits for the person.
pub(super) fn told(d: &Daemon) -> Vec<String> {
    let mark = |n: &crate::platform::Notice| if n.for_you { "! " } else { "" };
    let all = d.told.borrow();
    all.iter()
        .map(|n| format!("{}{} | {}", mark(n), n.title, n.body))
        .collect()
}

fn active(d: &Daemon) -> String {
    d.active().unwrap_or_default()
}

/// What a conversation last answered with.
fn answered_with(d: &Daemon, conversation: &str, model: &str) {
    let dir = d.paths.main.dir.join("projects/w");
    std::fs::create_dir_all(&dir).unwrap();
    let line = json!({"type": "assistant", "message": {"model": model}});
    std::fs::write(
        dir.join(format!("{conversation}.jsonl")),
        format!("{line}\n"),
    )
    .unwrap();
}

/// A session of this conversation works with this model.
fn works_with(d: &mut Daemon, conversation: &str, model: &str) {
    answered_with(d, conversation, model);
    hello(d, conversation, true);
    works(d, conversation);
    d.models_read = None;
    d.mod_tick();
    d.session_model(conversation);
}

// ---- switches --------------------------------------------------------------------------------

/// Seen for real on 27 November: from an account whose week was over the threshold to one whose five
/// hours soon were, and back, five minutes apart.
#[test]
fn an_anticipated_switch_does_not_bounce_between_two_accounts() {
    let (mut d, _t) = three(
        "bounce",
        windows(&[("five_hour", 96.0, 3 * HOUR), ("seven_day", 50.0, 4 * DAY)]),
        windows(&[("five_hour", 10.0, 3 * HOUR), ("seven_day", 97.0, 4 * DAY)]),
        full(4 * DAY),
    );
    for _ in 0..4 {
        assert_eq!(d.review(), Moved::Stays);
    }
    assert!(switches(&d).is_empty(), "{:?}", switches(&d));
    // Said once, with the window; again when a point more is used.
    assert_eq!(events_of(&d, "anticipate.no_room").len(), 1);
    has(
        &mut d,
        "perso",
        windows(&[("five_hour", 97.0, 3 * HOUR), ("seven_day", 50.0, 4 * DAY)]),
    );
    d.review();
    assert_eq!(events_of(&d, "anticipate.no_room").len(), 2);
    // At its limit pro takes over: nobody is told the contrary.
    assert!(told(&d).is_empty(), "{:?}", told(&d));
}

#[test]
fn a_limit_avoids_an_account_whose_window_for_the_model_in_use_is_full() {
    let with_fable = |five: f64, week: f64, fable: f64| {
        windows(&[
            ("five_hour", five, HOUR),
            ("seven_day", week, 4 * DAY),
            ("model:Fable", fable, 4 * DAY),
        ])
    };
    let (mut d, _t) = three(
        "model-in-use",
        with_fable(100.0, 40.0, 30.0),
        with_fable(0.0, 20.0, 100.0),
        with_fable(20.0, 30.0, 10.0),
    );
    works_with(&mut d, "aaaa-1111", "claude-fable-5-2");
    assert_eq!(d.need(&[]).working, ["claude-fable-5-2"]);
    assert_eq!(d.review(), Moved::To("third".into()));
    // Fable's week is not in the way of an Opus session.
    let week = [String::from("five_hour")];
    let room = |model: &str| d.room_for("pro", Some(model), &week);
    assert_eq!(room("claude-opus-5-5"), Room::Yes);
    let fable = room("claude-fable-5-2");
    assert!(
        matches!(fable, Room::Until(t) if t > now_ms() + 3 * DAY),
        "{fable:?}"
    );
}

/// The person types /model, and the first prompt after it is refused, everywhere: the session waits for
/// room for the model its refusal names, not for its last answer's.
#[test]
fn a_session_waits_for_the_model_its_refusal_names() {
    let fable = |percent: f64, reset: i64| {
        windows(&[
            ("five_hour", 5.0, 3 * HOUR),
            ("seven_day", 20.0, 5 * DAY),
            ("model:Fable", percent, reset),
        ])
    };
    let (mut d, _t) = three(
        "named-waits",
        fable(100.0, 5 * DAY),
        fable(100.0, 4 * DAY),
        fable(100.0, 3 * DAY),
    );
    works_with(&mut d, "aaaa-1111", "claude-opus-5-5");
    let stop = json!({"at_ms": now_ms(), "claim": null, "resets_at_ms": null, "menu": true,
        "message": "You've hit your Fable limit · resets Dec 28"});
    let its = json!({"conversation": "aaaa-1111", "stop": stop});
    stands(&d, "aaaa-1111", its);
    turn(&mut d);
    assert_eq!(d.waiting_return.as_ref().unwrap().0, "third");
    assert_eq!(state(&mut d, "aaaa-1111"), EntryState::Waiting);
    has(&mut d, "pro", fable(0.0, 7 * DAY));
    assert_eq!(d.review(), Moved::To("pro".into()));
}

/// Seen for real on 21 November: an account whose Fable week was full, with room in its five hours
/// and its week, was left out for 4 h 48 while the sessions worked with Opus.
#[test]
fn a_model_limit_leaves_the_account_to_the_other_models() {
    let (mut d, _t) = three(
        "model-mark",
        windows(&[
            ("five_hour", 20.0, 3 * HOUR),
            ("seven_day", 56.0, 3 * DAY),
            ("model:Fable", 100.0, 3 * DAY),
        ]),
        windows(&[
            ("five_hour", 10.0, 3 * HOUR),
            ("seven_day", 60.0, 2 * DAY),
            ("model:Fable", 10.0, 2 * DAY),
        ]),
        full(2 * DAY),
    );
    hello(&d, "s1", true);
    d.mod_tick();
    assert_eq!(stopped(&mut d, "s1", None, None, now_ms())["to"], "pro");
    assert_eq!(d.exhausted["perso"].windows, ["model:Fable"]);
    let said = told(&d);
    assert!(
        said[0].contains("perso@example.com reached its limit for the Fable week."),
        "{said:?}"
    );
    switched_ago(&mut d, 600_000);
    // Hours later pro's week is full. No session uses Fable now.
    has(
        &mut d,
        "pro",
        windows(&[
            ("five_hour", 30.0, 3 * HOUR),
            ("seven_day", 100.0, 2 * DAY),
            ("model:Fable", 50.0, 2 * DAY),
        ]),
    );
    d.review();
    assert_eq!(active(&d), "perso", "marks {:?}", d.exhausted);
}

#[test]
fn an_account_that_cannot_be_taken_does_not_stop_the_switch() {
    let (mut d, _t) = three(
        "bad-candidate",
        full(3 * DAY),
        windows(&[("seven_day", 0.0, 7 * DAY)]),
        windows(&[("seven_day", 40.0, 5 * DAY)]),
    );
    // Its address changed at Anthropic: `vault::switch` refuses the entry.
    d.paths
        .account_slot("pro")
        .set_account(Some(&json!({"emailAddress": "pro-new@example.com"})))
        .unwrap();
    assert_eq!(d.review(), Moved::To("third".into()));
    assert_eq!(events_of(&d, "switch.failed").len(), 1);
    let said = told(&d);
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(
        said[1].contains("pro@example.com cannot be used"),
        "{said:?}"
    );
    // Left out for a while: not tried at each look, and not forgotten either.
    has(&mut d, "third", full(DAY));
    for _ in 0..3 {
        assert!(matches!(d.review(), Moved::Failed(out) if out[0].0 == "pro"));
    }
    assert_eq!(events_of(&d, "switch.failed").len(), 1);
    assert!(events_of(&d, "all_exhausted").is_empty());
    let said = told(&d);
    assert_eq!(said.len(), 3, "{said:?}");
    assert!(
        said[2].contains("No other account can take over. Next back: "),
        "{said:?}"
    );
    // Full in its turn, it is one of those that wait.
    has(&mut d, "pro", full(DAY));
    assert_eq!(d.review(), Moved::Nowhere);
}

#[test]
fn a_switch_that_fails_is_not_no_account_left() {
    let (mut d, _t) = three("fails", full(3 * DAY), roomy(), full(3 * DAY));
    d.paths
        .account_slot("pro")
        .set_account(Some(&json!({"emailAddress": "z@example.com"})))
        .unwrap();
    hello(&d, "s1", true);
    d.mod_tick();
    let r = stopped(
        &mut d,
        "s1",
        Some("seven_day"),
        Some(now_ms() + 3 * DAY),
        now_ms(),
    );
    assert_eq!(r["reason"], "failed", "{r}");
    assert_eq!(r["tried"], json!(["pro"]));
    assert!(
        r["error"].as_str().unwrap().contains("z@example.com"),
        "{r}"
    );
    let menu = r["menu"].as_str().unwrap_or_default();
    assert!(menu.contains("another account has room (pro@"), "{r}");
    // One notice says it all, and the next looks add nothing: it is not « no account left ».
    d.review();
    let said = told(&d);
    assert_eq!(said.len(), 1, "{said:?}");
    for words in [
        "pro@example.com cannot be used",
        "It has room, but",
        "No other account can take over.",
        "Next back: ",
    ] {
        assert!(said[0].contains(words), "{words}: {said:?}");
    }
    assert!(events_of(&d, "all_exhausted").is_empty());
    // Signed in again, it is taken at once.
    let slot = d.paths.account_slot("pro");
    slot.set_oauth(None).unwrap();
    d.handle(Cmd::Restate);
    slot.set_oauth(Some(&oauth("RT-pro-2"))).unwrap();
    slot.set_account(Some(&json!({"emailAddress": "pro@example.com"})))
        .unwrap();
    d.handle(Cmd::Restate);
    assert!(d.rules.look_again);
    assert!(!d.read_at.contains_key("pro"), "read at the next turn");
    has(&mut d, "pro", roomy());
    assert_eq!(d.review(), Moved::To("pro".into()));
}

#[test]
fn a_switch_by_hand_is_kept_until_a_limit() {
    let (mut d, _t) = three(
        "by-hand",
        windows(&[("five_hour", 5.0, 3 * HOUR), ("seven_day", 50.0, 4 * DAY)]),
        windows(&[("five_hour", 5.0, 3 * HOUR), ("seven_day", 96.0, 5 * HOUR)]),
        full(4 * DAY),
    );
    d.do_switch("pro", "manual", true).unwrap();
    assert!(told(&d).is_empty(), "the person has just done it");
    switched_ago(&mut d, 301_000);
    d.review();
    assert_eq!(active(&d), "pro", "{:?}", switches(&d));
    has(
        &mut d,
        "pro",
        windows(&[("five_hour", 5.0, 3 * HOUR), ("seven_day", 99.0, 5 * HOUR)]),
    );
    d.review();
    assert_eq!(active(&d), "perso", "before its sessions stop");
}

/// The notice says « Offered reset: pro », which can be used in Claude Code too, on that account: the
/// person goes there, and is left there until a session meets the limit. So is the choice of an account
/// over its threshold, when an update starts the service again.
#[test]
fn an_account_chosen_by_hand_is_kept_for_its_offered_reset_and_across_an_update() {
    let week = |percent: f64| windows(&[("seven_day", percent, 3 * DAY)]);
    let other = windows(&[("seven_day", 50.0, 5 * DAY)]);
    let (mut d, _t) = three("own-reset", other, week(100.0), week(100.0));
    d.do_switch("pro", "manual", true).unwrap();
    for _ in 0..3 {
        d.review();
    }
    assert_eq!(active(&d), "pro", "{:?}", switches(&d));
    hello(&d, "s1", true);
    d.mod_tick();
    let now = now_ms() + 1;
    stopped(&mut d, "s1", Some("seven_day"), Some(now + 3 * DAY), now);
    assert_eq!(active(&d), "perso");
    let (mut d, _t) = three("own-choice", week(50.0), week(96.0), week(100.0));
    d.do_switch("pro", "manual", true).unwrap();
    let mut d = restarted(d);
    has(&mut d, "pro", week(96.0));
    has(&mut d, "perso", week(50.0));
    d.last_switch.as_mut().unwrap().at_ms -= DAY;
    d.start_accounts();
    assert_eq!(d.review(), Moved::Stays);
    // One the service chose is left as any other.
    d.last_switch.as_mut().unwrap().manual = false;
    d.rules = Default::default();
    d.start_accounts();
    assert_eq!(d.review(), Moved::To("perso".into()));
}

/// The account in use was refused a read (429), then left: where it is is known all the same, and it can
/// be taken again.
#[test]
fn an_account_left_under_a_pause_is_known_to_rest() {
    let at = |five: f64| windows(&[("five_hour", five, HOUR), ("seven_day", 30.0, 4 * DAY)]);
    let (mut d, _t) = three("left-paused", at(96.0), at(40.0), full(3 * DAY));
    assert_eq!(d.review(), Moved::To("pro".into()));
    d.publish();
    let state = d.shared.lock().unwrap().clone();
    let place = |n: usize| state["accounts"][n]["place"].clone();
    assert_eq!((place(0), place(1)), (json!("resting"), json!("active")));
    // Its five hours started again; pro is at its limit.
    has(&mut d, "perso", at(0.0));
    has(&mut d, "pro", at(100.0));
    assert_eq!(d.review(), Moved::To("perso".into()));
}

/// Everybody is out and the return is due, but nobody is signed in to Claude Code any more, or a switch
/// waits for it: the account waited for is not read at each turn.
#[test]
fn a_return_nobody_can_take_is_not_read_again_and_again() {
    let (mut d, _t) = three("no-loop", full(3 * DAY), full(DAY), full(2 * DAY));
    let reads = Arc::new(AtomicUsize::new(0));
    let n = reads.clone();
    d.reader.how = Arc::new(move |job: &Job| {
        n.fetch_add(1, Ordering::SeqCst);
        Read::made(job, Ok(full(DAY)))
    });
    let turns = |d: &mut Daemon| {
        d.backoff.clear();
        read_all(d);
        if let Some(w) = d.waiting_return.as_mut() {
            w.1 = now_ms() - 1;
        }
        not_read_lately(d, "pro");
        let before = reads.load(Ordering::SeqCst);
        for _ in 0..10 {
            d.accounts_tick();
            read_all(d);
        }
        reads.load(Ordering::SeqCst) - before
    };
    d.accounts_tick();
    assert!(d.waiting_return.is_some());
    d.hold_switch("pro", &super::super::notices::Why::Return, false, "held");
    assert_eq!(turns(&mut d), 1);
    d.end_held_switch(Err("over".into()));
    d.paths.main.set_oauth(None).unwrap();
    d.paths.main.set_account(None).unwrap();
    let n = turns(&mut d);
    assert!(n <= 6, "{n}");
    assert_eq!(d.waiting_return, None);
}

/// « Cannot be used » is said of an account Claude Bascule tried: not of one nobody needs, nor for a
/// fault that is over.
#[test]
fn an_account_nobody_tried_is_not_said_to_be_unusable() {
    let (mut d, _t) = three("not-tried", roomy(), roomy(), roomy());
    d.accounts.get_mut("pro").unwrap().state.error = Some("the keychain is locked".into());
    d.review();
    assert!(told(&d).is_empty(), "{:?}", told(&d));
    let less = windows(&[("five_hour", 50.0, 3 * HOUR), ("seven_day", 60.0, 5 * DAY)]);
    let (mut d, _t) = three("fault-over", full(DAY), roomy(), less);
    d.leave_out_for_now("third", "no room on the disk");
    d.left_out_no_more("third");
    assert_eq!(d.review(), Moved::To("pro".into()));
    d.review();
    assert_eq!(told(&d).len(), 1, "the switch: {:?}", told(&d));
}

/// A fault that passes, and is nobody's (Claude Code's folder cannot be written for a moment): the
/// accounts are tried again a minute later, then later and later.
#[test]
fn an_account_that_could_not_be_taken_is_tried_again_soon() {
    let (mut d, _t) = three("again", full(DAY), roomy(), full(DAY));
    for minutes in [1, 5, 30, 30] {
        d.leave_out_for_now("pro", "no room on the disk");
        assert_eq!(
            d.review(),
            Moved::Failed(vec![("pro".into(), "no room on the disk".into())])
        );
        let left = d.left_out_for("pro").as_secs();
        assert!((minutes * 60 - 5..=minutes * 60).contains(&left), "{left}");
    }
    d.do_switch("pro", "manual", true).unwrap();
    d.leave_out_for_now("pro", "again");
    assert!(d.left_out_for("pro") <= Duration::from_secs(60));
}

#[test]
fn a_setting_counts_at_once() {
    let (mut d, _t) = three("setting", full(3 * DAY), roomy(), full(3 * DAY));
    d.settings.auto_switch = false;
    d.settings.save(&d.paths.settings_file()).unwrap();
    d.reload_settings();
    d.review();
    assert_eq!(active(&d), "perso");
    assert!(d.rules.stuck.is_some() && d.waiting_return.is_none());
    d.settings_seen = None;
    d.settings.auto_switch = true;
    d.settings.save(&d.paths.settings_file()).unwrap();
    d.reload_settings();
    assert!(d.rules.look_again);
    d.review();
    assert_eq!(active(&d), "pro");
}

// ---- marks -----------------------------------------------------------------------------------

/// An offered reset was used (or a new plan bought): the next read shows an empty week.
#[test]
fn a_read_that_shows_room_again_clears_the_mark() {
    let (mut d, _t) = three("early-reset", full(3 * DAY), full(3 * DAY), full(3 * DAY));
    hello(&d, "s1", true);
    d.mod_tick();
    let now = now_ms();
    let r = stopped(&mut d, "s1", Some("seven_day"), Some(now + 3 * DAY), now);
    assert_eq!(r["reason"], "none_available", "{r}");
    let read = |d: &mut Daemon, percent: f64, after: i64| {
        let mut u = windows(&[
            ("five_hour", 0.0, 5 * HOUR),
            ("seven_day", percent, 3 * DAY),
        ]);
        u.fetched_at = now_ms() + after;
        d.reader.source.fetch = Arc::new(move |_, _| Ok(u.clone()));
        d.backoff.clear();
        d.read_account("perso");
        d.review();
    };
    turn(&mut d);
    // Read as the limit was met: the usage API is behind.
    read(&mut d, 60.0, 0);
    assert!(d.exhausted.contains_key("perso"));
    // Later it still says 99 %, as it did when the session was refused.
    read(&mut d, 99.0, 120_000);
    assert!(d.exhausted.contains_key("perso"));
    // It says when the window ends better than the refusal did.
    d.exhausted
        .get_mut("perso")
        .unwrap()
        .mark("seven_day", now + 6 * DAY, now);
    read(&mut d, 100.0, 120_000);
    assert!(d.exhausted["perso"].until_ms < now + 4 * DAY);
    assert_eq!(state(&mut d, "s1"), EntryState::Waiting);
    read(&mut d, 1.0, 120_000);
    assert!(!d.exhausted.contains_key("perso"));
    assert_eq!(d.waiting_return, None);
    assert_eq!(events_of(&d, "all_exhausted.over").len(), 1);
    turn(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Pending, "it goes on");
}

#[test]
fn a_resting_account_reset_early_is_used_at_once() {
    let (mut d, _t) = three("early-resting", full(3 * DAY), full(2 * DAY), full(3 * DAY));
    d.mark_exhausted("pro", vec!["seven_day".into()], now_ms() + 2 * DAY);
    assert_eq!(d.review(), Moved::Nowhere);
    let mut u = windows(&[("seven_day", 0.0, 7 * DAY)]);
    u.fetched_at += 120_000;
    d.reader.source.fetch = Arc::new(move |_, _| Ok(u.clone()));
    d.backoff.remove("pro");
    d.read_account("pro");
    assert!(d.rules.look_again);
    assert_eq!(d.review(), Moved::To("pro".into()));
}

/// A model's window the usage API does not list keeps its mark; one of every model is listed while
/// it runs.
#[test]
fn a_mark_of_a_window_not_listed_waits_for_its_end() {
    let (mut d, _t) = three("unlisted-window", roomy(), roomy(), roomy());
    let now = now_ms();
    let both = vec!["seven_day_opus".to_string(), "five_hour".to_string()];
    d.mark_exhausted("pro", both, now + 2 * DAY);
    let mut u = windows(&[("seven_day", 10.0, 7 * DAY), ("model:Fable", 0.0, 7 * DAY)]);
    u.fetched_at += 120_000;
    let mut opus = u.clone();
    opus.windows[1].name = "model:Opus".into();
    for (read, marks) in [(u, vec!["seven_day_opus"]), (opus, vec![])] {
        d.reader.source.fetch = Arc::new(move |_, _| Ok(read.clone()));
        d.backoff.remove("pro");
        d.read_account("pro");
        let left = d.exhausted.get("pro").map(|e| e.windows.clone());
        assert_eq!(left.unwrap_or_default(), marks);
    }
}

// ---- nobody left -----------------------------------------------------------------------------

/// Seen for real on 19 December: the account that came back first (at 08:02) was left out, the active
/// one (at 18:02) was announced; and seven notices for one limit, a fraction of a second apart.
#[test]
fn the_first_account_back_is_announced_once_with_its_day() {
    let (mut d, _t) = three(
        "first-back",
        full(3 * DAY + 10 * HOUR),
        full(3 * DAY),
        windows(&[("five_hour", 100.0, 2 * DAY), ("seven_day", 40.0, 3 * DAY)]),
    );
    for ms in [0, 200, 218, 233, 287] {
        has(&mut d, "perso", full(3 * DAY + 10 * HOUR + ms));
        assert_eq!(d.review(), Moved::Nowhere);
    }
    let (name, at) = d.waiting_return.clone().unwrap();
    assert_eq!(name, "third");
    assert_eq!(events_of(&d, "all_exhausted").len(), 1);
    let said = told(&d);
    assert_eq!(said.len(), 1, "{said:?}");
    let day = crate::daemon::strings::when("en", at);
    assert!(day.contains("day "), "{day}");
    assert!(
        said[0].contains(&format!("Next back: third@example.com, {day}.")),
        "{said:?}"
    );
    // A service that starts again (each update does it) says nothing new.
    d.rules = Default::default();
    d.remember();
    d.said = Default::default();
    d.recall();
    d.review();
    assert_eq!(told(&d).len(), 1);
    // Another account will be back before: that is news. Not which of two comes first, when they come
    // back at the same minute.
    for ms in [0, 500, 1_000] {
        has(&mut d, "pro", full(HOUR + ms));
        has(&mut d, "third", full(HOUR + 700));
        d.review();
    }
    assert_eq!(told(&d).len(), 2, "{:?}", told(&d));
}

/// The last sign-ins ended, the one in use too: the question that asks for them is the one notice.
#[test]
fn a_sign_in_that_ends_with_nobody_left_is_told_once() {
    let (mut d, _t) = three("one-notice", roomy(), roomy(), roomy());
    for slot in ["pro", "third"].map(|n| d.paths.account_slot(n)) {
        slot.set_oauth(Some(&ended())).unwrap();
    }
    d.paths.main.set_oauth(Some(&ended())).unwrap();
    d.handle(Cmd::Restate);
    let now = now_ms();
    // Nobody is at the computer at first: the question waits for them, and nothing else is said.
    for (i, here) in [false, false, true, true].into_iter().enumerate() {
        let at = now + i as i64;
        *d.here.lock().unwrap() = Some((at, here));
        d.renew_drive_at(at);
        d.accounts_tick();
        assert_eq!(told(&d).len(), usize::from(here), "{:?}", told(&d));
    }
    assert!(
        told(&d)[0].starts_with("! 3 accounts to sign in again"),
        "{:?}",
        told(&d)
    );
    assert_eq!(events_of(&d, "all_exhausted").len(), 1);
}

#[test]
fn what_the_session_is_told_says_what_becomes_of_it() {
    for (auto, words) in [
        (
            true,
            "This session goes on by itself as soon as an account has room.",
        ),
        (
            false,
            "Claude Bascule offers this session to you as soon as an account has room.",
        ),
    ] {
        let tag = format!("future-{auto}");
        let (mut d, _t) = three(&tag, full(4 * DAY), full(5 * DAY), full(6 * DAY));
        d.settings.auto_send = auto;
        hello(&d, "s1", true);
        d.mod_tick();
        let r = stopped(
            &mut d,
            "s1",
            Some("seven_day"),
            Some(now_ms() + 4 * DAY),
            now_ms(),
        );
        let (message, menu) = (r["message"].as_str().unwrap(), r["menu"].as_str().unwrap());
        assert!(
            message.starts_with("No account left. Next back: perso@example.com, "),
            "{r}"
        );
        assert!(message.ends_with(words) && menu.contains(words), "{r}");
        // More may have stopped by the time it is read: the notice goes out with the first one's report.
        let said = told(&d);
        let waits = "The stopped sessions wait";
        assert!(said[0].contains(waits), "{said:?}");
    }
}

/// Seen for real on 20 December: the others only needed a sign-in, the person worked from afar, and the
/// sessions said « Next back: Monday » for 32 hours. What would get them going now is said in them too.
#[test]
fn a_stopped_session_says_what_would_get_it_going_now() {
    for agent in [false, true] {
        let offered = with_a_reset(full(4 * DAY));
        let (mut d, _t) = three(&format!("help-{agent}"), offered, full(DAY), full(5 * DAY));
        let pro = d.paths.account_slot("pro");
        pro.set_oauth(Some(&ended())).unwrap();
        d.read_account("pro");
        hello(&d, "s1", true);
        d.mod_tick();
        // For an answer the loop cannot give in time; nothing of it while another account has room.
        let help = |d: &mut Daemon| {
            d.rules.look_again = true;
            d.accounts_tick();
            d.mods.lock().unwrap().help.clone()
        };
        let now = help(&mut d);
        assert!(
            now.starts_with("To go on now, sign in again: pro@example.com. Offered"),
            "{now}"
        );
        let out = d.accounts.get_mut("perso").unwrap().usage.replace(roomy());
        has(&mut d, "third", roomy());
        assert_eq!(help(&mut d), "");
        d.accounts.get_mut("perso").unwrap().usage = out;
        has(&mut d, "third", full(5 * DAY));
        let (tx, rx) = std::sync::mpsc::channel();
        let by = LastTurn::limit(Some("seven_day".into()), Some(now_ms() + 4 * DAY), now_ms());
        report(
            &d,
            json!({"kind": if agent { "state" } else { "limit" }, "session": "s1",
            "claim": "seven_day", "resets_at_ms": by.resets_at_ms, "at_ms": by.ended_at_ms}),
        );
        d.handle(Cmd::ModLimit {
            session: "s1".into(),
            agent,
            by,
            reply: tx,
        });
        let r = rx.recv().unwrap().unwrap();
        let menu = r["menu"].as_str().unwrap();
        for words in [
            "No account left. Next back: perso@example.com, ",
            "To go on now, sign in again: pro@example.com. Offered reset: perso@example.com (ends: ",
        ] {
            assert!(menu.contains(words), "{menu}");
        }
        let next =
            "in Claude Bascule. This session goes on by itself as soon as an account has room.";
        assert_eq!(menu.contains(next), !agent, "{menu}");
    }
}

/// Other computers use up the account in use here, where nobody works, nor did for an hour: the switch is in
/// the Log, and shows no notice.
#[test]
fn a_computer_where_nobody_works_switches_in_silence() {
    let near = windows(&[("five_hour", 99.0, HOUR), ("seven_day", 30.0, 4 * DAY)]);
    for (tag, minutes, status, notices) in [
        ("never", None, "idle", 0),
        ("long-ago", Some(70), "idle", 0),
        ("lately", Some(50), "idle", 1),
        ("a-question", Some(70), "waiting", 1),
    ] {
        let (mut d, _t) = three(&format!("quiet-{tag}"), roomy(), roomy(), full(DAY));
        d.rules.worked_ms = 0;
        if let Some(m) = minutes {
            hello(&d, "s1", true);
            works(&d, "s1");
            d.mod_tick();
            d.accounts_tick();
            d.rules.worked_ms -= m * 60_000;
        }
        let its = json!({"kind": "state", "session": "s1", "status": status, "at_ms": now_ms()});
        report(&d, its);
        d.mod_tick();
        has(&mut d, "perso", near.clone());
        assert_eq!(d.review(), Moved::To("pro".into()), "{tag}");
        assert_eq!(told(&d).len(), notices, "{tag}: {:?}", told(&d));
        assert_eq!(switches(&d).len(), 1);
    }
}

#[test]
fn a_model_limit_ends_as_soon_as_another_account_has_room() {
    let fable = |reset: i64| {
        windows(&[
            ("five_hour", 5.0, 3 * HOUR),
            ("seven_day", 40.0, reset),
            ("model:Fable", 100.0, reset),
        ])
    };
    let (mut d, _t) = three("model-return", fable(5 * DAY), fable(4 * DAY), fable(DAY));
    works_with(&mut d, "aaaa-1111", "claude-fable-5-2");
    let r = stopped(&mut d, "aaaa-1111", None, None, now_ms());
    assert_eq!(r["reason"], "none_available", "{r}");
    assert_eq!(r["back"]["account"], "third");
    assert!(
        r["message"]
            .as_str()
            .unwrap()
            .starts_with("No account left for Fable."),
        "{r}"
    );
    // The next day the session still waits, idle, and third's Fable week starts again.
    let idle =
        json!({"kind": "state", "session": "aaaa-1111", "status": "idle", "at_ms": now_ms()});
    assert!(report(&d, idle));
    d.mod_tick();
    has(
        &mut d,
        "third",
        windows(&[
            ("five_hour", 0.0, 5 * HOUR),
            ("seven_day", 0.0, 7 * DAY),
            ("model:Fable", 0.0, 7 * DAY),
        ]),
    );
    d.review();
    assert_eq!(
        active(&d),
        "third",
        "s1 is {:?}",
        state(&mut d, "aaaa-1111")
    );
}

/// The session that works with Fable rests between two turns: an account that has Fable comes before
/// one with more room that has not.
#[test]
fn a_model_that_worked_lately_still_counts_in_the_choice() {
    let fable = |five: f64, fable: f64| {
        windows(&[
            ("five_hour", five, 3 * HOUR),
            ("seven_day", 20.0, 3 * DAY),
            ("model:Fable", fable, 3 * DAY),
        ])
    };
    let (mut d, _t) = three("lately", full(DAY), fable(0.0, 100.0), fable(60.0, 50.0));
    works_with(&mut d, "aaaa-1111", "claude-fable-5-2");
    hello(&d, "aaaa-1111", true);
    d.mod_tick();
    assert!(d.need(&[]).working.is_empty());
    assert_eq!(d.review(), Moved::To("third".into()));
}

/// Which accounts may be taken, and which comes first when nothing else tells them apart.
#[test]
fn an_account_in_doubt_comes_last_and_the_order_starts_after_the_one_in_use() {
    let some = || windows(&[("five_hour", 50.0, 3 * HOUR), ("seven_day", 50.0, 3 * DAY)]);
    let (mut d, _t) = three("doubt", full(DAY), roomy(), some());
    // Its token was refused at its last read: what was read before may not hold.
    d.reader.unread.insert(
        "pro".into(),
        Unread {
            kind: "refused",
            since_ms: now_ms(),
            logged: true,
        },
    );
    assert_eq!(d.review(), Moved::To("third".into()));
    let (mut d, _t) = three("order", roomy(), roomy(), some());
    d.settings.next_account_rule = "order".into();
    d.do_switch("pro", "manual", true).unwrap();
    has(&mut d, "pro", full(DAY));
    assert_eq!(
        d.review(),
        Moved::To("third".into()),
        "not back to the first one"
    );
}

/// An account whose sign-in could not be read at the last look (a locked keychain, a disk's error) is
/// not tried at each look: its turn goes to the next one.
#[test]
fn an_account_that_could_not_be_read_is_not_tried() {
    let (mut d, _t) = three("no-read", full(DAY), roomy(), roomy());
    d.accounts.get_mut("pro").unwrap().state.error = Some("the keychain is locked".into());
    assert_eq!(d.review(), Moved::To("third".into()));
    assert!(events_of(&d, "switch.failed").is_empty());
}

/// Anthropic asked for a pause (429): the numbers known decide, and no request goes before its end.
#[test]
fn an_account_under_a_pause_is_not_read_before_a_switch() {
    let (mut d, _t) = three("paused", full(DAY), roomy(), full(DAY));
    d.reader.how = Arc::new(|_: &Job| panic!("read"));
    let u = d.accounts.get_mut("pro").unwrap().usage.as_mut().unwrap();
    u.fetched_at -= 600_000;
    assert_eq!(d.review(), Moved::To("pro".into()));
    assert_eq!(d.accounts["pro"].usage_error, None);
    // Nor when its time has come.
    let (mut d, _t) = three("paused-back", full(DAY), full(HOUR), full(DAY));
    d.reader.how = Arc::new(|_: &Job| panic!("read"));
    d.accounts_tick();
    d.waiting_return = Some(("pro".into(), now_ms() - 1));
    not_read_lately(&mut d, "pro");
    d.accounts_tick();
    assert_eq!(d.accounts["pro"].usage_error, None);
}

/// The person goes to an account whose limit was only heard of: its numbers cannot be read. They know
/// better.
#[test]
fn a_switch_by_hand_forgets_a_mark() {
    let (mut d, _t) = three("mark-by-hand", roomy(), roomy(), roomy());
    d.accounts.get_mut("pro").unwrap().usage = None;
    d.mark_exhausted("pro", vec!["seven_day".into()], now_ms() + HOUR);
    d.do_switch("pro", "manual", true).unwrap();
    assert_eq!(d.review(), Moved::Stays);
}

/// `~/.claude.json` is a link (dotfiles): each open session would stop with a question after a switch.
/// Nobody is moved before the limit, which is said once; at the limit they have stopped already.
#[cfg(unix)]
#[test]
fn with_a_linked_config_the_sessions_move_only_once_stopped() {
    let near = windows(&[("five_hour", 96.0, 3 * HOUR), ("seven_day", 20.0, 3 * DAY)]);
    let (mut d, _t) = three("linked", near, roomy(), roomy());
    for n in ["pro", "third"] {
        d.paths.account_slot(n).set_account(Some(&who(n))).unwrap();
    }
    d.paths.main.set_account(Some(&who("perso"))).unwrap();
    let conf = d.paths.main.conf.clone();
    let real = conf.with_extension("dotfiles");
    std::fs::rename(&conf, &real).unwrap();
    std::os::unix::fs::symlink(&real, &conf).unwrap();
    for look in 0..3 {
        // Nobody can be moved, which is known by now: none of the others is read for it.
        if look == 1 {
            d.backoff.clear();
            d.reader.how = Arc::new(|_: &Job| panic!("read"));
            for n in ["pro", "third"] {
                let u = d.accounts.get_mut(n).unwrap().usage.as_mut().unwrap();
                u.fetched_at -= 600_000;
            }
        }
        assert!(matches!(d.review(), Moved::Failed(tried) if tried.len() == 1));
    }
    let said = told(&d);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("no switch before the limit"), "{said:?}");
    assert_eq!(events_of(&d, "switch.failed").len(), 1);
    assert_eq!(d.accounts["pro"].usage_error, None);
    has(&mut d, "perso", full(DAY));
    assert!(matches!(d.review(), Moved::To(_)));
    let said = told(&d);
    assert!(
        said[1].contains("Each open session asks before it goes on"),
        "{said:?}"
    );
}

/// The person turned the automatic switch off: the sessions wait for this account, nobody else is
/// announced, and the limit is said once, only when another account has room.
#[test]
fn with_the_automatic_switch_off_nobody_is_announced() {
    let (mut d, _t) = three("off", full(3 * DAY), full(DAY), full(DAY));
    d.settings.auto_switch = false;
    d.review();
    assert_eq!(d.waiting_return, None);
    assert!(told(&d).is_empty(), "{:?}", told(&d));
    has(&mut d, "pro", roomy());
    for _ in 0..3 {
        d.review();
    }
    let said = told(&d);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("perso@example.com reached its limit | ")
            && said[0].contains("choose another account in its window"),
        "{said:?}"
    );
    assert!(said[0].starts_with("! "), "theirs to do: {said:?}");
    d.publish();
    let nowhere = d.shared.lock().unwrap()["nowhere"].clone();
    assert_eq!(
        (&nowhere["choose"], &nowhere["partly"]),
        (&json!(true), &json!(false)),
        "{nowhere}"
    );
}

/// A switch the person did not make goes on to a better account as soon as there is one, also from an
/// account that was over its threshold when it was taken; and what another program's report asked for
/// does not undo the person's own choice.
#[test]
fn only_the_persons_choice_is_kept() {
    let at = |five: f64| windows(&[("five_hour", five, 3 * HOUR), ("seven_day", 20.0, 3 * DAY)]);
    let (mut d, _t) = three("not-mine", full(DAY), at(96.0), full(DAY));
    assert_eq!(d.review(), Moved::To("pro".into()));
    switched_ago(&mut d, 301_000);
    has(&mut d, "third", at(10.0));
    assert_eq!(d.review(), Moved::To("third".into()));
    let fable = |percent: f64| {
        windows(&[
            ("seven_day", 20.0, 3 * DAY),
            ("model:Fable", percent, 3 * DAY),
        ])
    };
    let (mut d, _t) = three("mine", fable(100.0), fable(100.0), fable(100.0));
    let r = proxy(&mut d, Some("seven_day_overage_included"), None, None);
    assert_eq!(r["reason"], "none_available", "{r}");
    d.do_switch("pro", "manual", true).unwrap();
    has(&mut d, "third", fable(10.0));
    assert_eq!(d.review(), Moved::Stays);
}

/// A mark ends with its window, and a model nobody uses is said full once.
#[test]
fn what_is_over_is_forgotten_and_what_is_known_is_not_said_again() {
    let fable = |percent: f64| {
        windows(&[
            ("seven_day", 20.0, 3 * DAY),
            ("model:Fable", percent, 3 * DAY),
        ])
    };
    let (mut d, _t) = three("over", fable(97.0), roomy(), roomy());
    let past = now_ms() - 3 * HOUR;
    d.mark_exhausted("perso", vec!["five_hour".into()], past);
    d.review();
    assert!(d.exhausted.is_empty(), "{:?}", d.exhausted);
    d.review();
    assert_eq!(events_of(&d, "anticipate.model_idle").len(), 1);
    assert!(switches(&d).is_empty());
}

/// Fable is out for days, and meanwhile the five hours fill up three times: the first is said once.
#[test]
fn each_situation_is_said_for_itself() {
    let at = |five: f64, back: i64| {
        windows(&[
            ("five_hour", five, back),
            ("seven_day", 20.0, 3 * DAY),
            ("model:Fable", 100.0, 3 * DAY),
        ])
    };
    let (mut d, _t) = three("kinds", at(5.0, HOUR), at(5.0, HOUR), at(5.0, HOUR));
    works_with(&mut d, "aaaa-1111", "claude-fable-5-2");
    let r = stopped(&mut d, "aaaa-1111", None, None, now_ms());
    assert_eq!(r["reason"], "none_available", "{r}");
    d.publish();
    let state = d.shared.lock().unwrap().clone();
    let nowhere = &state["nowhere"];
    assert_eq!(
        (&nowhere["partly"], &nowhere["windows"], &nowhere["choose"]),
        (&json!(true), &json!("model:Fable"), &json!(false))
    );
    for hours in [1, 6, 11] {
        for n in ["perso", "pro", "third"] {
            has(&mut d, n, at(100.0, hours * HOUR));
        }
        d.review();
        for n in ["perso", "pro", "third"] {
            has(&mut d, n, at(5.0, hours * HOUR));
        }
        d.review();
    }
    let said = told(&d);
    let of = |w: &str| said.iter().filter(|t| t.contains(w)).count();
    assert_eq!(
        (of("no account left for Fable"), of("no account left |")),
        (1, 3),
        "{said:?}"
    );
    // Only that model was missing: nothing is « available again » when it is back.
    d.exhausted.clear();
    has(&mut d, "perso", roomy());
    d.review();
    assert_eq!(told(&d).len(), said.len(), "{:?}", told(&d));
}

/// Fable is out everywhere and its session waits. The other sessions make Claude Code change account:
/// that one does not go on, and what was said of it is not said again.
#[test]
fn a_switch_for_the_others_leaves_a_models_sessions_waiting() {
    let at = |week: f64| {
        windows(&[
            ("five_hour", 5.0, HOUR),
            ("seven_day", week, 3 * DAY),
            ("model:Fable", 100.0, 3 * DAY),
        ])
    };
    let (mut d, _t) = three("still-out", at(50.0), at(20.0), at(100.0));
    works_with(&mut d, "aaaa-1111", "claude-fable-5-2");
    stopped(&mut d, "aaaa-1111", None, None, now_ms());
    works_with(&mut d, "bbbb-2222", "claude-opus-5-5");
    has(&mut d, "perso", at(96.0));
    assert_eq!(d.review(), Moved::To("pro".into()));
    d.review();
    let said = told(&d);
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].contains("no account left for Fable"), "{said:?}");
    assert!(!said[1].contains("goes on by itself"), "{said:?}");
}

/// The person resumes the sessions themselves: the offer has a notice of its own, and the switch's
/// does not speak of them.
#[test]
fn the_sessions_the_person_resumes_are_offered_once() {
    for (auto, words) in [(true, 1), (false, 0)] {
        let (mut d, _t) = three("offered-once", full(DAY), roomy(), full(DAY));
        d.settings.auto_send = auto;
        hello(&d, "s1", true);
        d.mod_tick();
        let now = now_ms();
        stopped(&mut d, "s1", Some("seven_day"), Some(now + DAY), now);
        assert_eq!(active(&d), "pro");
        let said = told(&d);
        let of = |t: &&String| t.contains("ession");
        assert_eq!(
            (said.len(), said.iter().filter(of).count()),
            (1, words),
            "{said:?}"
        );
    }
}

/// « No account left. Next back: » the account in use itself: that it is back is said too. And the
/// next time, both are.
#[test]
fn the_account_in_use_is_said_to_be_back() {
    let (mut d, _t) = three("own-return", full(HOUR), full(3 * DAY), full(3 * DAY));
    for round in 1..=2 {
        has(&mut d, "perso", full(round * HOUR));
        d.review();
        has(&mut d, "perso", roomy());
        d.review();
        let said = told(&d);
        assert_eq!(said.len(), 2 * round as usize, "{said:?}");
        assert!(said
            .last()
            .unwrap()
            .contains("perso@example.com has room again"));
    }
    // The person goes to one that is full, and a session still waits: they know.
    has(&mut d, "perso", full(HOUR));
    d.review();
    hello(&d, "s1", true);
    d.mod_tick();
    let now = now_ms();
    stopped(&mut d, "s1", Some("seven_day"), Some(now + HOUR), now);
    let before = told(&d).len();
    d.do_switch("pro", "manual", true).unwrap();
    assert_eq!(d.review(), Moved::Nowhere);
    assert_eq!(told(&d).len(), before, "{:?}", told(&d));
    // It is over, then it happens again: that is news.
    has(&mut d, "pro", roomy());
    d.review();
    has(&mut d, "pro", full(3 * DAY));
    d.review();
    assert_eq!(told(&d).len(), before + 2, "{:?}", told(&d));
}

/// Before the limit, « nobody can take over » is said when it will be true at the limit too; each
/// week for itself; and a reset is only offered where it would give room.
#[test]
fn what_is_said_before_the_limit_is_true() {
    let near = |days: i64| windows(&[("seven_day", 97.0, days * DAY), ("five_hour", 5.0, HOUR)]);
    let (mut d, _t) = three("near-true", near(3), roomy(), full(DAY));
    // Read an hour ago and more: no reason to leave now, but a place to go at the limit.
    d.accounts
        .get_mut("pro")
        .unwrap()
        .usage
        .as_mut()
        .unwrap()
        .fetched_at -= 2 * HOUR;
    d.settings.reread_resting_minutes = 15;
    assert_eq!(d.review(), Moved::Stays);
    assert_eq!(events_of(&d, "anticipate.no_room").len(), 1);
    assert!(told(&d).is_empty(), "{:?}", told(&d));
    has(&mut d, "pro", full(DAY));
    for days in [3, 3, 10] {
        let mut u = near(days);
        u.resets = Some(crate::usage::Resets {
            grants: vec![crate::usage::Grant {
                resets_left: 1,
                usable_now: true,
                clears: vec!["seven_day_overage_included".into()],
                ..Default::default()
            }],
            ..Default::default()
        });
        has(&mut d, "perso", u);
        d.review();
    }
    let said = told(&d);
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said.iter().all(|t| !t.contains("reset:")), "{said:?}");
    // The same reset, for the week it refills.
    let mut u = windows(&[("seven_day", 20.0, 3 * DAY), ("model:Fable", 97.0, 3 * DAY)]);
    u.resets = d.usage_of("perso").unwrap().resets.clone();
    has(&mut d, "perso", u);
    assert!(d.offered().is_empty(), "nobody uses it");
    works_with(&mut d, "aaaa-1111", "claude-fable-5-2");
    let offered: Vec<String> = d.offered().into_iter().map(|o| o.account).collect();
    assert_eq!(offered, ["perso"]);
}

#[test]
fn a_notice_is_in_the_persons_language() {
    let (mut d, _t) = three("french", full(DAY), roomy(), full(DAY));
    d.settings.language = "fr".into();
    d.review();
    let said = told(&d);
    assert!(
        said[0].contains("passe sur pro@example.com | perso@example.com a atteint"),
        "{said:?}"
    );
}

// ---- when -----------------------------------------------------------------------------------

/// A service that starts (each update does it) has the numbers the last run left: a wall there may be
/// long gone. The first choice waits for the account's own read, ten seconds at most.
#[test]
fn the_first_choice_waits_for_the_first_read() {
    let start = |d: &mut Daemon, ms: u64| {
        d.backoff.remove("perso");
        d.read_at.remove("perso");
        d.reader.how = Arc::new(move |job: &Job| {
            std::thread::sleep(Duration::from_millis(ms));
            Read::made(job, Ok(roomy()))
        });
        d.start_accounts();
        d.accounts_tick();
    };
    let (mut d, _t) = three("first-read", full(DAY), roomy(), roomy());
    start(&mut d, 200);
    assert_eq!(active(&d), "perso");
    read_all(&mut d);
    d.accounts_tick();
    assert!(switches(&d).is_empty(), "{:?}", switches(&d));
    let (mut d, _t) = three("no-first-read", full(DAY), roomy(), roomy());
    start(&mut d, 1_000);
    d.rules.started = Instant::now().checked_sub(Duration::from_secs(11));
    d.accounts_tick();
    assert_eq!(switches(&d).len(), 1);
}

/// Nothing changes but the time: the choice is looked at again within a minute, and at once when the
/// account waited for is due.
#[test]
fn time_alone_brings_a_new_look() {
    let ago = |d: &mut Daemon| {
        assert!(!d.rules.look_again);
        d.rules.looked = Instant::now().checked_sub(Duration::from_secs(61));
    };
    // A switch before the limit comes no sooner than five minutes after the one before it.
    let over = windows(&[("five_hour", 96.0, 3 * HOUR), ("seven_day", 20.0, 3 * DAY)]);
    let (mut d, _t) = three("minute", over, roomy(), full(DAY));
    d.last_switch = Some(SwitchInfo {
        at_ms: now_ms(),
        from: Some("third".into()),
        to: "perso".into(),
        reason: "manual".into(),
        manual: true,
    });
    d.accounts_tick();
    d.last_switch.as_mut().unwrap().at_ms -= 301_000;
    d.accounts_tick();
    assert_eq!(active(&d), "perso", "looked at a moment ago");
    ago(&mut d);
    d.accounts_tick();
    assert_eq!(active(&d), "pro");
    // Everyone is out, pro for two more hours; then these two hours are over.
    let (mut d, _t) = three("due", full(3 * DAY), full(2 * HOUR), full(DAY));
    d.accounts_tick();
    assert_eq!(d.waiting_return.as_ref().unwrap().0, "pro");
    has(&mut d, "pro", full(-HOUR));
    d.accounts_tick();
    assert_eq!(active(&d), "perso");
    d.waiting_return.as_mut().unwrap().1 = now_ms() - 1;
    d.accounts_tick();
    assert_eq!(switches(&d), ["perso → pro (return after reset)"]);
}

/// The time of the return came: the same choice as any switch, on numbers of now.
#[test]
fn a_return_goes_only_where_it_should() {
    let back = |d: &mut Daemon, name: &str| {
        d.waiting_return = Some((name.into(), now_ms() - 1));
        not_read_lately(d, name);
        d.accounts_tick();
        read_all(d);
        d.accounts_tick();
    };
    // Its week was used up on another computer meanwhile.
    let (mut d, _t) = three("still-full", full(2 * DAY), full(-HOUR), full(3 * DAY));
    let u = windows(&[("five_hour", 0.0, 5 * HOUR), ("seven_day", 100.0, 3 * DAY)]);
    d.reader.source.fetch = Arc::new(move |_, _| Ok(u.clone()));
    d.backoff.remove("pro");
    back(&mut d, "pro");
    assert!(switches(&d).is_empty(), "{:?}", switches(&d));
    assert_eq!(d.waiting_return.as_ref().unwrap().0, "perso");
    // The active account has room again.
    let (mut d, _t) = three("active-back", roomy(), roomy(), full(3 * DAY));
    back(&mut d, "pro");
    assert!(switches(&d).is_empty(), "{:?}", switches(&d));
    assert_eq!(d.waiting_return, None);
    // Out of the rotation by now.
    let (mut d, _t) = three("out", full(2 * DAY), roomy(), full(3 * DAY));
    d.settings.rotation = vec!["perso".into(), "third".into()];
    back(&mut d, "pro");
    assert!(switches(&d).is_empty(), "{:?}", switches(&d));
    // And when all is well, it is the return everyone waited for.
    let (mut d, _t) = three("back", full(2 * DAY), full(-HOUR), full(3 * DAY));
    back(&mut d, "pro");
    assert_eq!(switches(&d), ["perso → pro (return after reset)"]);
    assert!(
        told(&d)[0].contains("pro@example.com is available again."),
        "{:?}",
        told(&d)
    );
}

#[test]
fn a_sign_in_that_ended_with_nowhere_to_go_is_said() {
    let (mut d, _t) = daemon("rules-ended-nowhere", false);
    for slot in [d.paths.main.clone(), d.paths.account_slot("pro")] {
        slot.set_oauth(Some(&ended())).unwrap();
    }
    for n in ["pro", "perso"] {
        d.read_account(n);
    }
    for _ in 0..3 {
        assert_eq!(d.review(), Moved::Nowhere);
    }
    let said = told(&d);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("Claude Code is signed out"), "{said:?}");
    assert_eq!(
        events_of(&d, "all_exhausted")[0]["data"]["why"],
        "signed_out"
    );
    assert!(said[0].starts_with("! "), "theirs to do: {said:?}");
    // The automatic switch is off, and another account has room.
    let (mut d, _t) = daemon("rules-ended-off", false);
    d.settings.auto_switch = false;
    d.paths.main.set_oauth(Some(&ended())).unwrap();
    d.read_account("perso");
    d.review();
    let said = told(&d);
    assert!(
        said[0].contains("Claude Bascule does not switch by itself, as you asked"),
        "{said:?}"
    );
    // Nothing to do where a new one is about to be made.
    use crate::renew::{Stage, Try};
    for (stage, asks, alone) in [
        (Some(Stage::Ended), false, true),
        (Some(Stage::Ended), true, false),
        (None, false, false),
    ] {
        let own = Some(Try::Fresh);
        let stood = crate::daemon::renewal::Stood { stage, own, asks };
        d.stood.insert("perso".into(), stood);
        assert_eq!(d.renews_alone("perso"), alone, "{stage:?} {asks}");
    }
}

/// Seen for real on 20 and 21 December: 97 % of the week for two days, the others signed out, and an offered
/// reset nobody was told of.
#[test]
fn close_to_the_limit_with_nowhere_to_go_what_would_help_is_said_once() {
    let (mut d, _t) = daemon("rules-near", false);
    let pro = d.paths.account_slot("pro");
    pro.set_oauth(Some(&ended())).unwrap();
    d.read_account("pro");
    let at = |percent: f64| with_a_reset(windows(&[("seven_day", percent, 3 * DAY)]));
    // One that Anthropic holds back is not offered.
    third_account(&mut d, "third");
    let mut held = at(100.0);
    held.resets.as_mut().unwrap().grants[0].paused = true;
    has(&mut d, "third", held);
    for percent in [95.0, 97.0, 97.0, 98.0] {
        has(&mut d, "perso", at(percent));
        d.review();
    }
    let said = told(&d);
    assert_eq!(said.len(), 1, "{said:?}");
    for words in [
        "perso@example.com is close to its limit",
        "95 % of the week used.",
        "sign in again: pro@example.com.",
        "Offered reset: perso@example.com (ends: ",
    ] {
        assert!(said[0].contains(words), "{words}: {said:?}");
    }
    let lines = events_of(&d, "anticipate.no_room");
    let over: Vec<_> = lines.iter().map(|e| e["data"]["over"].clone()).collect();
    assert_eq!(over, ["seven_day 95%", "seven_day 97%", "seven_day 98%"]);
    assert!(!said[0].contains("third@example.com"), "{said:?}");
}

// ---- reports of another program --------------------------------------------------------------

fn proxy(d: &mut Daemon, claim: Option<&str>, reset: Option<i64>, sent: Option<i64>) -> Value {
    let (tx, rx) = std::sync::mpsc::channel();
    d.handle(Cmd::LimitReport {
        source: "proxy".into(),
        claim: claim.map(str::to_string),
        resets_at_ms: reset,
        request_at_ms: sent,
        reply: tx,
    });
    rx.recv().unwrap().unwrap()
}

#[test]
fn two_reports_of_one_limit_by_another_program_switch_once() {
    let (mut d, _t) = three(
        "proxy-twice",
        windows(&[("five_hour", 100.0, HOUR), ("seven_day", 40.0, 3 * DAY)]),
        roomy(),
        roomy(),
    );
    let reset = Some(now_ms() + HOUR);
    assert_eq!(proxy(&mut d, Some("five_hour"), reset, None)["to"], "pro");
    // The refusal of a second request, sent at the same moment as the first.
    let r = proxy(&mut d, Some("five_hour"), reset, None);
    assert_eq!(r["reason"], "already_switched", "{r}; {:?}", switches(&d));
    // Later, a report that does not say when its request left is about the account in use.
    d.last_switch.as_mut().unwrap().at_ms -= 31_000;
    has(
        &mut d,
        "pro",
        windows(&[("five_hour", 100.0, HOUR), ("seven_day", 40.0, 3 * DAY)]),
    );
    let r = proxy(&mut d, Some("five_hour"), reset, None);
    assert_eq!(r["to"], "third", "{r}");
    let sent = Some(now_ms() - 5_000);
    let r = proxy(&mut d, Some("five_hour"), reset, sent);
    assert_eq!(r["reason"], "already_switched", "{r}");
}

#[test]
fn a_report_told_after_its_reset_closes_nothing() {
    let (mut d, _t) = three("proxy-late", roomy(), roomy(), roomy());
    let empty = windows(&[("five_hour", 0.0, 5 * HOUR), ("seven_day", 20.0, 5 * DAY)]);
    d.reader.source.fetch = Arc::new(move |_, _| {
        let mut u = empty.clone();
        u.fetched_at = now_ms();
        Ok(u)
    });
    d.backoff.clear();
    let now = now_ms();
    let r = proxy(
        &mut d,
        Some("five_hour"),
        Some(now - 1000),
        Some(now - 3000),
    );
    assert_eq!(r["reason"], "room", "{r}");
    assert!(d.exhausted.is_empty() && switches(&d).is_empty());
}

#[test]
fn a_claim_of_a_models_week_is_not_the_whole_week() {
    let with_fable = |fable: f64| {
        windows(&[
            ("five_hour", 5.0, HOUR),
            ("seven_day", 40.0, 4 * DAY),
            ("model:Fable", fable, 4 * DAY),
        ])
    };
    let (mut d, _t) = three(
        "proxy-model",
        with_fable(100.0),
        with_fable(100.0),
        with_fable(20.0),
    );
    let r = proxy(&mut d, Some("seven_day_overage_included"), None, None);
    assert_eq!(r["to"], "third", "{r}");
    assert_eq!(d.exhausted["perso"].windows, ["model:Fable"]);
    assert_eq!(
        switches(&d),
        ["perso → third (limit (proxy): seven_day_overage_included)"]
    );
    // Out everywhere: the program goes on asking for that model, and has it with the first account
    // that has room for it again, though no session uses it.
    let (mut d, _t) = three(
        "proxy-model-out",
        with_fable(100.0),
        with_fable(100.0),
        with_fable(100.0),
    );
    let r = proxy(&mut d, Some("seven_day_overage_included"), None, None);
    assert_eq!(r["reason"], "none_available", "{r}");
    has(&mut d, "third", with_fable(20.0));
    assert_eq!(d.review(), Moved::To("third".into()));
}

/// The only account with room has its token renewed at that moment: the switch waits for it, and
/// nobody reads « no account left » a second before.
#[test]
fn an_account_whose_token_is_being_renewed_is_waited_for() {
    let (mut d, _t) = three("renewed-now", roomy(), roomy(), full(3 * DAY));
    d.backoff.clear();
    d.reader.how = Arc::new(|job: &Job| {
        job.renewing(true);
        std::thread::sleep(Duration::from_millis(400));
        job.renewing(false);
        Read::made(job, Ok(roomy()))
    });
    d.reader.patience = Duration::from_millis(20);
    d.read_account("pro");
    hello(&d, "s1", true);
    d.mod_tick();
    let r = stopped(
        &mut d,
        "s1",
        Some("five_hour"),
        Some(now_ms() + HOUR),
        now_ms(),
    );
    assert_eq!(
        (&r["switched"], &r["to"]),
        (&json!(true), &json!("pro")),
        "{r}"
    );
    assert!(events_of(&d, "all_exhausted").is_empty());
}

// ---- who is in use ---------------------------------------------------------------------------

/// /login typed in Claude Code with an account Claude Bascule does not know.
#[test]
fn an_account_signed_in_from_claude_code_joins_the_list() {
    let (mut d, _t) = three("unlisted", roomy(), roomy(), roomy());
    let its = json!({"kind": "hello", "protocol": 2, "session": "s1", "interactive": true, "status": "idle"});
    d.mods.lock().unwrap().report(&its, now_ms());
    let pro = d.paths.account_slot("pro");
    pro.set_account(Some(&who("pro"))).unwrap();
    d.accounts_tick();
    d.paths.main.set_oauth(Some(&oauth("RT-other"))).unwrap();
    d.paths.main.set_account(Some(&who("other"))).unwrap();
    d.accounts_tick();
    assert_eq!(d.active(), None, "not in the middle of a write");
    d.accounts_tick();
    read_all(&mut d);
    assert_eq!(active(&d), "other");
    assert_eq!(events_of(&d, "accounts.adopted").len(), 1);
    // As after any switch, the sessions know where they are.
    let next = || d.mods.lock().unwrap().next("s1", now_ms());
    let c = std::iter::from_fn(next).find(|c| c["type"] == "account");
    assert_eq!(c.unwrap()["to"], "other@example.com");
    let said = told(&d);
    assert!(said[0].contains("other@example.com added"), "{said:?}");
    let kept = AccountList::load(&d.paths.accounts_file()).unwrap();
    assert!(kept.by_name("other").is_some());
    // Whose place it took is known.
    d.custody_tick();
    let lost = &events_of(&d, "claude.replaced")[0]["data"];
    assert_eq!(lost, &json!({"account": "perso", "by": "other"}));
    // The open sessions follow it with no question.
    let conf = std::fs::read(&d.paths.main.conf).unwrap();
    let conf: Value = serde_json::from_slice(&conf).unwrap();
    let to = "login:u-pro:o-pro>login:u-other:o-other";
    assert_eq!(conf["approvedAccountMoves"][to], true, "{conf}");
    // From then on the rules run: a limit there has somewhere to go.
    hello(&d, "s1", true);
    d.mod_tick();
    let r = stopped(
        &mut d,
        "s1",
        Some("five_hour"),
        Some(now_ms() + HOUR),
        now_ms(),
    );
    assert_eq!(r["switched"], true, "{r}");
    // In a rotation the person made, it stays out, and that is said.
    let (mut d, _t) = three("unlisted-out", roomy(), roomy(), roomy());
    d.settings.rotation = vec!["perso".into(), "pro".into()];
    d.paths.main.set_oauth(Some(&oauth("RT-other"))).unwrap();
    d.paths
        .main
        .set_account(Some(&json!({"emailAddress": "other@example.com"})))
        .unwrap();
    d.accounts_tick();
    d.accounts_tick();
    assert!(
        told(&d)[0].contains("Your rotation does not have it"),
        "{:?}",
        told(&d)
    );
}

/// Claude Code is on an account that is not in the list, and its sign-in cannot be read just now (a
/// locked keychain, a file cut short): nobody says that Claude Code is signed out.
#[test]
fn a_sign_in_that_cannot_be_read_is_no_sign_out() {
    let (mut d, _t) = three("unreadable", roomy(), roomy(), roomy());
    d.accounts_tick();
    let other = json!({"emailAddress": "other@example.com"});
    d.paths.main.set_account(Some(&other)).unwrap();
    std::fs::write(&d.paths.main.creds, "{\"claudeAiOauth\": {").unwrap();
    for _ in 0..4 {
        d.accounts_tick();
    }
    assert_eq!(d.active(), None);
    assert!(told(&d).is_empty(), "{:?}", told(&d));
    assert!(events_of(&d, "claude.signed_out").is_empty());
}

/// Claude Code holds the sign-in of the same address in another organization, or somebody's whose
/// name an older session wrote over: nobody joins the list, and it is said once, when it lasts.
#[test]
fn a_listed_name_over_somebody_elses_sign_in_is_said_once() {
    let (mut d, _t) = three("other-org", roomy(), roomy(), roomy());
    d.accounts_tick();
    let pro = d.paths.account_slot("pro");
    pro.set_account(Some(&who("pro"))).unwrap();
    let mut tokens = oauth("RT-else");
    tokens["accountUuid"] = json!("u-pro");
    tokens["organizationUuid"] = json!("o-else");
    d.paths.main.set_oauth(Some(&tokens)).unwrap();
    let mut account = who("pro");
    account["organizationUuid"] = json!("o-else");
    d.paths.main.set_account(Some(&account)).unwrap();
    for _ in 0..50 {
        d.accounts_tick();
    }
    assert_eq!(d.active(), None);
    assert!(told(&d).is_empty(), "{:?}", told(&d));
    for _ in 0..60 {
        d.accounts_tick();
    }
    let said = told(&d);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("though it goes by pro@example.com"),
        "{said:?}"
    );
    assert!(events_of(&d, "accounts.adopted").is_empty());
    assert_eq!(d.list.accounts.len(), 3);
    // It took the place of the one in use, which is known once, a restart included.
    d.custody_tick();
    let mut d = restarted(d);
    d.custody_tick();
    let lost = events_of(&d, "claude.replaced");
    assert!(
        lost.is_empty() && d.kept.replaced.contains("perso"),
        "{lost:?}"
    );
    // A switch would lose that sign-in: it is refused, and both say what to do.
    let e = d.do_switch("perso", "manual", true).unwrap_err();
    assert!(e
        .to_string()
        .contains("another organization than the one pro@"));
    assert!(said[0].contains("/login") && e.to_string().contains("/login"));
    assert_eq!(refresh_token(&d.paths.main), "RT-else");
}

/// /logout in Claude Code, then /login with the same account.
#[test]
fn an_account_signed_in_again_in_claude_code_stays() {
    let (mut d, _t) = three("rules-back", roomy(), roomy(), roomy());
    d.accounts_tick();
    let in_use = active(&d);
    let place = d.paths.main.clone();
    let (tokens, account) = (place.oauth().unwrap(), place.account().unwrap());
    place.set_oauth(None).unwrap();
    place.set_account(None).unwrap();
    for _ in 0..3 {
        d.accounts_tick();
    }
    assert_eq!(events_of(&d, "claude.signed_out").len(), 1);
    place.set_oauth(tokens.as_ref()).unwrap();
    place.set_account(account.as_ref()).unwrap();
    d.rules.look_again = true;
    d.accounts_tick();
    read_all(&mut d);
    assert_eq!(active(&d), in_use);
    assert!(switches(&d).is_empty(), "{:?}", switches(&d));
}

#[test]
fn on_a_new_computer_the_first_account_signed_in_is_used() {
    let (mut d, _t) = daemon("rules-first", false);
    d.settings.auto_switch = false;
    let sign_in =
        |d: &Daemon, rt: Option<Value>| d.paths.account_slot("pro").set_oauth(rt.as_ref()).unwrap();
    d.paths.main.set_oauth(None).unwrap();
    d.paths.main.set_account(None).unwrap();
    d.paths.account_slot("perso").set_oauth(None).unwrap();
    sign_in(&d, None);
    d.accounts.clear();
    d.start_accounts();
    for _ in 0..3 {
        d.accounts_tick();
    }
    assert_eq!(d.active(), None);
    assert!(told(&d).is_empty(), "{:?}", told(&d));
    // « Add an account », then its sign-in.
    sign_in(&d, Some(oauth("RT-pro")));
    d.handle(Cmd::Restate);
    d.accounts_tick();
    read_all(&mut d);
    assert_eq!(active(&d), "pro");
    assert_eq!(switches(&d), ["? → pro (first sign-in)"]);
    assert!(
        told(&d)[0].contains("pro@example.com is signed in, and Claude Code uses it."),
        "{:?}",
        told(&d)
    );
    let entry = d.paths.account_slot("pro").oauth().unwrap();
    assert!(entry.is_none(), "one copy of it");
    // Signed out in Claude Code itself: maybe on purpose. Said once; nobody takes the place.
    d.paths
        .account_slot("perso")
        .set_oauth(Some(&oauth("RT-perso")))
        .unwrap();
    d.handle(Cmd::Restate);
    d.accounts_tick();
    d.paths.main.set_oauth(None).unwrap();
    d.paths.main.set_account(None).unwrap();
    for _ in 0..4 {
        d.accounts_tick();
        read_all(&mut d);
    }
    assert_eq!(d.active(), None);
    assert_eq!(events_of(&d, "claude.signed_out").len(), 1);
    assert_eq!(told(&d).len(), 2, "{:?}", told(&d));
}

/// Nobody had room, and the person signs Claude Code out: nobody is waited for any more.
#[test]
fn a_sign_out_ends_the_wait() {
    let (mut d, _t) = three("out-then", full(DAY), full(DAY), full(DAY));
    let nowhere = |d: &mut Daemon| {
        d.review();
        d.publish();
        d.shared.lock().unwrap()["nowhere"].clone()
    };
    assert_eq!(nowhere(&mut d)["windows"], "seven_day");
    d.paths.main.set_oauth(None).unwrap();
    d.paths.main.set_account(None).unwrap();
    d.handle(Cmd::Restate);
    assert_eq!(nowhere(&mut d), Value::Null);
}

/// Signed out in Claude Code itself: a renewal that ends by itself puts nobody in the place, nor does
/// a restart of the service; a sign-in the person makes does.
#[test]
fn after_a_sign_out_only_the_person_puts_somebody_in_the_place() {
    let (mut d, _t) = three("sign-out", roomy(), roomy(), roomy());
    d.start_accounts();
    d.accounts_tick();
    d.paths.main.set_oauth(None).unwrap();
    d.paths.main.set_account(None).unwrap();
    let flow = |sitting: bool| crate::renew::Flow {
        id: 1,
        account: "pro".into(),
        stage: "done".into(),
        sitting,
        started_ms: now_ms(),
        ended_ms: Some(now_ms()),
        error: None,
    };
    let new = |d: &mut Daemon, rt: Option<&str>| {
        let slot = d.paths.account_slot("pro");
        slot.set_oauth(rt.map(oauth).as_ref()).unwrap();
        d.handle(Cmd::Restate);
        for _ in 0..12 {
            d.accounts_tick();
        }
    };
    new(&mut d, None);
    d.web.lock().unwrap().renew_flow = Some(flow(false));
    new(&mut d, Some("RT-pro-2"));
    assert_eq!(d.active(), None);
    let mut d = restarted(d);
    d.start_accounts();
    new(&mut d, Some("RT-pro-2"));
    assert_eq!(d.active(), None);
    new(&mut d, None);
    new(&mut d, Some("RT-pro-3"));
    assert_eq!(active(&d), "pro");
    // « Sign in again » on its card, which the browser does by itself.
    d.paths.main.set_oauth(None).unwrap();
    d.paths.main.set_account(None).unwrap();
    new(&mut d, None);
    d.web.lock().unwrap().renew_flow = Some(flow(true));
    new(&mut d, Some("RT-pro-4"));
    assert_eq!(active(&d), "pro");
}

/// Watching only, the service touches nothing: not even the list.
#[test]
fn a_service_that_only_watches_adds_nobody() {
    let (mut d, _t) = three("watching", roomy(), roomy(), roomy());
    d.observe_only = true;
    d.paths.main.set_oauth(Some(&oauth("RT-other"))).unwrap();
    let other = json!({"emailAddress": "other@example.com"});
    d.paths.main.set_account(Some(&other)).unwrap();
    for _ in 0..3 {
        d.accounts_tick();
    }
    assert_eq!(d.list.accounts.len(), 3);
}

#[test]
fn an_account_changed_in_claude_code_takes_the_waiting_sessions() {
    let (mut d, _t) = three("by-login", full(3 * DAY), full(3 * DAY), full(3 * DAY));
    d.accounts_tick();
    hello(&d, "s1", true);
    d.mod_tick();
    stopped(
        &mut d,
        "s1",
        Some("seven_day"),
        Some(now_ms() + 3 * DAY),
        now_ms(),
    );
    turn(&mut d);
    assert_eq!(state(&mut d, "s1"), EntryState::Waiting);
    // A new sign-in of pro, on a new week, typed in Claude Code.
    has(&mut d, "pro", roomy());
    d.settings.auto_switch = false;
    d.paths.account_slot("pro").set_oauth(None).unwrap();
    d.paths.main.set_oauth(Some(&oauth("RT-pro-2"))).unwrap();
    d.paths
        .main
        .set_account(Some(&json!({"emailAddress": "pro@example.com"})))
        .unwrap();
    d.accounts_tick();
    let s = d.last_switch.clone().unwrap();
    assert_eq!(
        (s.from.as_deref(), &s.to[..], s.manual),
        (Some("perso"), "pro", true)
    );
    assert_eq!(state(&mut d, "s1"), EntryState::Pending);
    assert_eq!(d.waiting_return, None);
}

// ---- sessions --------------------------------------------------------------------------------

/// What a session was told with its last answer is there before the next read, and only counts for
/// the account it is about.
#[test]
fn a_sessions_own_figures_count_before_the_next_read() {
    let percent =
        |five: f64| windows(&[("five_hour", five, 2 * HOUR), ("seven_day", 40.0, 4 * DAY)]);
    let (mut d, _t) = three("figures", percent(90.0), roomy(), full(DAY));
    let reset = now_ms() + 2 * HOUR;
    hello(&d, "s1", true);
    let tell = |d: &mut Daemon, percent: f64, reset: i64| {
        let limits = json!([{"kind": "five_hour", "percent": percent, "resets_at_ms": reset}]);
        let r = json!({"kind": "usage", "limits_at_ms": now_ms() + 1_000, "limits": limits});
        stands(d, "s1", r);
        d.mod_tick();
        d.rules.look_again = false;
        d.accounts_tick();
    };
    // Of the account left an hour ago: another reset.
    tell(&mut d, 99.0, reset + HOUR);
    assert_eq!(active(&d), "perso");
    tell(&mut d, 94.0, reset);
    assert_eq!(active(&d), "perso");
    tell(&mut d, 96.0, reset);
    assert_eq!(switches(&d), ["perso → pro (anticipate: five_hour 96%)"]);
    // The mods are told from where on each point counts.
    assert_eq!(d.mods.lock().unwrap().watch, 85.0);
    // Nobody else has room: the reset Anthropic offers there is said on them too.
    let own = with_a_reset(percent(90.0));
    let (mut d, _t) = three("figures-reset", own, full(DAY), full(DAY));
    tell(&mut d, 96.0, reset);
    let said = told(&d);
    assert!(said[0].contains("Offered reset: perso@"), "{said:?}");
    // They have the account read again, once a minute at most.
    let (mut d, _t) = three("figures-read", percent(80.0), roomy(), full(DAY));
    for (since, percent, read) in [(30, 86.0, false), (61, 86.0, false), (61, 87.0, true)] {
        let at = Instant::now().checked_sub(Duration::from_secs(since));
        d.read_at.insert("perso".into(), at.unwrap());
        tell(&mut d, percent, reset);
        assert_eq!(
            !d.read_at.contains_key("perso"),
            read,
            "{since} s, {percent} %"
        );
    }
    // With nowhere to go, nothing is gained by knowing sooner; and a 429 a while ago means less often.
    for (pro, slow) in [(full(DAY), false), (roomy(), true)] {
        let (mut d, _t) = three("figures-alone", percent(80.0), pro, full(DAY));
        if slow {
            d.reader.slow_until = Some(Instant::now() + Duration::from_secs(60));
        }
        not_read_lately(&mut d, "perso");
        tell(&mut d, 86.0, reset);
        assert!(d.read_at.contains_key("perso"), "{slow}");
    }
}

/// What a session was told before a switch is of the account it left, though the windows of both end
/// at the same time; and a later read knows better. A full window is the limit's to tell.
#[test]
fn a_sessions_figures_are_of_the_account_and_the_moment_they_came_from() {
    let at = |five: f64| windows(&[("five_hour", five, 2 * HOUR), ("seven_day", 40.0, 4 * DAY)]);
    let (mut d, _t) = three("whose-figures", at(50.0), at(10.0), full(DAY));
    let reset = now_ms() + 2 * HOUR;
    hello(&d, "s1", true);
    let tell = |d: &mut Daemon, percent: f64, at_ms: i64| {
        let limits = json!([{"kind": "five_hour", "percent": percent, "resets_at_ms": reset}]);
        stands(
            d,
            "s1",
            json!({"kind": "usage", "limits_at_ms": at_ms, "limits": limits}),
        );
        d.mod_tick();
    };
    let five = |d: &Daemon| {
        let c = d.candidate(&active(d), true);
        c.usage.unwrap().window("five_hour").unwrap().percent
    };
    tell(&mut d, 80.0, now_ms() + 1);
    assert_eq!(five(&d), 80.0);
    tell(&mut d, 80.0, now_ms() - 60_000);
    assert_eq!(five(&d), 50.0, "read since");
    tell(&mut d, 100.0, now_ms() + 1);
    assert_eq!(five(&d), 99.0);
    d.accounts
        .get_mut("pro")
        .unwrap()
        .usage
        .as_mut()
        .unwrap()
        .fetched_at -= 600_000;
    d.do_switch("pro", "manual", true).unwrap();
    d.last_switch.as_mut().unwrap().at_ms += 10;
    assert_eq!(five(&d), 10.0);
}

/// Seen for real: 18 sessions worked with none connected, and « no working session uses this model » was
/// written 93 times in three days.
#[test]
fn sessions_the_mod_does_not_see_are_counted_and_said() {
    let fable = windows(&[("seven_day", 40.0, DAY), ("model:Fable", 100.0, DAY)]);
    let (mut d, _t) = three("unseen", fable, roomy(), roomy());
    d.settings.anticipate = false;
    answered_with(&d, "aaaa-1111", "claude-fable-5-2");
    answered_with(&d, "bbbb-2222", "claude-opus-5-5");
    answered_with(&d, "cccc-3333", "claude-opus-5-5");
    answered_with(&d, "eeee-5555", "claude-sonnet-5-5");
    // Two hours old, brought a minute later by a folder shared with another computer, and a file with no
    // answer: nobody works there.
    let dir = d.paths.main.dir.join("projects/w");
    for (id, ago) in [("cccc-3333", 7200), ("eeee-5555", 60)] {
        let f = std::fs::File::options()
            .append(true)
            .open(dir.join(format!("{id}.jsonl")))
            .unwrap();
        let then = std::time::SystemTime::now() - Duration::from_secs(ago);
        f.set_modified(then).unwrap();
    }
    std::fs::write(dir.join("dddd-4444.jsonl"), "{\"type\":\"summary\"}\n").unwrap();
    d.count_unseen();
    assert_eq!(d.unseen.count, 2);
    assert_eq!(d.need(&[]).working, ["claude-fable-5-2", "claude-opus-5-5"]);
    assert!(events_of(&d, "sessions.unseen").is_empty());
    d.unseen.first_seen(now_ms() - 2 * HOUR);
    d.count_unseen();
    d.count_unseen();
    assert_eq!(events_of(&d, "sessions.unseen").len(), 1);
    assert_eq!(told(&d).len(), 1, "{:?}", told(&d));
    assert!(told(&d)[0].contains("does not see: 2."), "{:?}", told(&d));
    // One of them connects; once closed, it is not one of these either.
    hello(&d, "aaaa-1111", true);
    d.mod_tick();
    d.look_for_unseen();
    d.count_unseen();
    assert_eq!(d.unseen.count, 1);
    d.mods.lock().unwrap().sessions.clear();
    d.mod_tick();
    d.look_for_unseen();
    d.count_unseen();
    assert_eq!(d.unseen.count, 1);
}

// ---- what Claude Code works with -------------------------------------------------------------

/// Asked at the start and when its settings change, never with a token it would renew: the window says
/// that it uses something else than the accounts.
#[test]
fn claude_code_is_asked_what_it_works_with() {
    let (mut d, _t) = three("asked-auth", roomy(), roomy(), roomy());
    let asked = Arc::new(AtomicUsize::new(0));
    let n = asked.clone();
    d.auth.ask = Arc::new(move |_| {
        n.fetch_add(1, Ordering::SeqCst);
        Some("api_key_helper".into())
    });
    let ticks = |d: &mut Daemon, token_ends: i64| {
        let mut o = oauth("RT-perso");
        o["expiresAt"] = json!(now_ms() + token_ends);
        d.paths.main.set_oauth(Some(&o)).unwrap();
        d.handle(Cmd::Restate);
        for _ in 0..3 {
            d.auth_tick();
            std::thread::sleep(Duration::from_millis(30));
        }
        asked.load(Ordering::SeqCst)
    };
    assert_eq!(ticks(&mut d, 10 * 60_000), 0);
    assert_eq!(ticks(&mut d, HOUR), 1);
    std::fs::write(d.paths.main.dir.join("settings.json"), "{}").unwrap();
    assert_eq!(ticks(&mut d, HOUR), 2);
    d.publish();
    let state = d.shared.lock().unwrap().clone();
    assert_eq!(state["claude_auth"], "api_key_helper");
}

#[test]
fn an_account_of_an_organization_the_company_refuses_is_left_out() {
    let (mut d, _t) = three("company", full(3 * DAY), roomy(), roomy());
    d.auth.company = d.paths.state.join("managed-settings.json");
    std::fs::write(&d.auth.company, r#"{"forceLoginOrgUUID": ["ORG-1"]}"#).unwrap();
    for (name, org) in [("pro", "org-2"), ("third", "org-1")] {
        let slot = d.paths.account_slot(name);
        let mut account = slot.account().unwrap().unwrap();
        account["organizationUuid"] = json!(org);
        slot.set_account(Some(&account)).unwrap();
    }
    d.auth_tick();
    assert_eq!(published(&d, "pro")["barred"], true);
    assert_eq!(d.review(), Moved::To("third".into()));
}

/// Each session learns where Claude Code went, for the mod to say what Claude had to read again there; what it was
/// goes to the journal.
#[test]
fn the_sessions_learn_of_a_switch_and_say_what_was_read_again() {
    let some = || windows(&[("five_hour", 10.0, 3 * HOUR), ("seven_day", 10.0, 3 * DAY)]);
    let (mut d, _t) = three("sessions", some(), some(), some());
    d.settings.language = "en".into();
    d.settings.display_names.insert("pro".into(), "Work".into());
    hello(&d, "old", true);
    // « own » has a token of its own in its shell: the windows it is told of are no account's of the list.
    for (id, ends) in [("s1", 3 * HOUR), ("s2", 3 * HOUR), ("own", HOUR)] {
        let limits =
            json!([{"kind": "five_hour", "percent": 9.0, "resets_at_ms": now_ms() + ends}]);
        let its = json!({"kind": "hello", "protocol": 2, "session": id, "interactive": true, "status": "idle",
            "limits": limits, "limits_at_ms": now_ms() - 1000});
        d.mods.lock().unwrap().report(&its, now_ms());
    }
    d.mod_tick();
    let switch = |d: &mut Daemon, to: &str| {
        let (tx, rx) = std::sync::mpsc::channel();
        d.handle(Cmd::Switch {
            to: to.into(),
            follow: None,
            reply: tx,
        });
        rx.recv().unwrap().unwrap();
    };
    switch(&mut d, "pro");
    let told = |d: &Daemon, id: &str| {
        let mut hub = d.mods.lock().unwrap();
        let next = || hub.next(id, now_ms());
        std::iter::from_fn(next).find(|c| c["type"] == "account")
    };
    for id in ["s1", "s2"] {
        let c = told(&d, id).unwrap();
        assert_eq!(
            (&c["from"], &c["to"]),
            (&json!("perso@example.com"), &json!("Work"))
        );
        assert!(c["at_ms"].as_i64().unwrap() <= now_ms());
        assert_eq!(
            c["text"],
            "Now on Work: Claude has just read this conversation again there ({n} tokens)."
        );
        assert!(c["more"].as_str().unwrap().contains("earlier thinking"));
    }
    for id in ["old", "own"] {
        assert_eq!(told(&d, id), None, "{id}");
    }
    let said = json!({"kind": "reread", "protocol": 2, "session": "s1", "tokens": 313_836});
    d.mods.lock().unwrap().report(&said, now_ms());
    d.rereads_tick();
    let all = events_of(&d, "session.reread");
    assert_eq!(all.len(), 1);
    assert_eq!(
        (&all[0]["data"]["tokens"], &all[0]["data"]["session"]),
        (&json!(313_836), &json!("s1"))
    );
    d.rereads_tick();
    assert_eq!(events_of(&d, "session.reread").len(), 1);
    // Claude Code works with a key, by its settings: a switch changes nothing for any of them.
    *d.auth.other.lock().unwrap() = Some("an API key".into());
    switch(&mut d, "perso");
    assert_eq!(told(&d, "s1"), None);
}
