//! An account whose plan Claude Code cannot use any more (`plans.rs`): who takes over, when it is taken
//! again, and what is said of it.

use super::resume::{due, requests};
use super::*;
use crate::daemon::signin::Then;
use std::sync::atomic::{AtomicBool, AtomicUsize};

const HOUR: i64 = 3_600_000;

/// The refusal, as Claude Code wrote it on 1 and 8 December 2026.
fn refusal(at_ms: i64) -> Value {
    let mut row = api_error(at_ms, "oauth_org_not_allowed");
    row["apiErrorStatus"] = json!(403);
    row["apiErrorType"] = json!("permission_error");
    row
}

/// A turn of this session, begun just now, is refused.
fn refused(d: &mut Daemon, id: &str) {
    let began = later();
    std::thread::sleep(Duration::from_millis(3));
    let rows = [prompt("human", began), refusal(began + 2)];
    writes(d, &format!("c-{id}"), &rows);
    stands(d, id, json!({"turn_at_ms": began, "turn_end": "error"}));
    turn(d);
}

/// Claude answered this session `ago` (ms), with the account's numbers.
fn answered(d: &mut Daemon, id: &str, ago: i64) {
    let limits = json!([{"kind": "five_hour", "percent": 40.0, "resets_at_ms": null}]);
    let at = now_ms() - ago;
    let its = json!({"turn_at_ms": at, "turn_end": "answer", "limits": limits, "limits_at_ms": at});
    stands(d, id, its);
    turn(d);
}

/// Room on both accounts, perso in use.
fn both(tag: &str) -> (Daemon, Tmp) {
    let (mut d, t) = daemon(&format!("plan-{tag}"), true);
    for name in ["perso", "pro"] {
        numbers(&mut d, name, &[("five_hour", 40.0), ("seven_day", 20.0)]);
    }
    (d, t)
}

fn active(d: &Daemon) -> String {
    d.active().unwrap()
}

/// A while went by since the last switch, and since the refusal.
fn passes(d: &mut Daemon, ms: i64) {
    if let Some(ls) = d.last_switch.as_mut() {
        ls.at_ms -= ms;
    }
    d.plan_ages(ms);
    d.said.forget_all(|_| false);
}

/// Seen for real: every session of the computer refused, one after the other, until its person came back.
#[test]
fn the_sessions_a_plan_stopped_go_on_with_another_account() {
    let (mut d, _t) = both("left");
    for id in ["s1", "s2", "s3"] {
        refused(&mut d, id);
    }
    d.accounts_tick();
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
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("perso@example.com's plan"), "{told:?}");
    assert!(published(&d, "perso")["no_plan"].is_string());
    assert_eq!(published(&d, "pro")["no_plan"], Value::Null);
    // No new sign-in helps, and none is asked for.
    assert!(!d.is_refused("perso"));
}

/// The one that takes over is full in its turn: the account without a plan is no way out for hours, then it is
/// tried again, and left for longer.
#[test]
fn nobody_goes_back_there_for_hours() {
    let (mut d, _t) = both("hours");
    refused(&mut d, "s1");
    d.accounts_tick();
    assert_eq!(active(&d), "pro");
    numbers(&mut d, "pro", &[("five_hour", 100.0), ("seven_day", 20.0)]);
    d.review();
    assert_eq!(active(&d), "pro");
    passes(&mut d, 5 * HOUR);
    d.review();
    assert_eq!(active(&d), "pro");
    passes(&mut d, 2 * HOUR);
    d.review();
    assert_eq!(active(&d), "perso");
    // Still no plan: twice as long this time.
    numbers(&mut d, "pro", &[("five_hour", 40.0), ("seven_day", 20.0)]);
    refused(&mut d, "s1");
    d.accounts_tick();
    assert_eq!(active(&d), "pro");
    numbers(&mut d, "pro", &[("five_hour", 100.0), ("seven_day", 20.0)]);
    passes(&mut d, 11 * HOUR);
    d.review();
    assert_eq!(active(&d), "pro");
    passes(&mut d, 2 * HOUR);
    d.review();
    assert_eq!(active(&d), "perso");
}

/// Chosen by the person, who may have just paid, it is used; refused again, it is left again.
#[test]
fn the_person_can_choose_it_all_the_same() {
    let (mut d, _t) = both("chosen");
    refused(&mut d, "s1");
    d.accounts_tick();
    d.do_switch("perso", "manual", true).unwrap();
    for _ in 0..3 {
        d.review();
        assert_eq!(active(&d), "perso");
    }
    assert_eq!(published(&d, "perso")["no_plan"], Value::Null);
    refused(&mut d, "s1");
    d.accounts_tick();
    assert_eq!(active(&d), "pro");
}

/// A request under way as Claude Code changed account is the former one's: the one it is on is not blamed.
#[test]
fn a_refusal_around_a_switch_blames_nobody() {
    let (mut d, _t) = both("around");
    let began = later();
    d.do_switch("pro", "manual", true).unwrap();
    std::thread::sleep(Duration::from_millis(3));
    let rows = [prompt("human", began), refusal(now_ms())];
    writes(&d, "c-s1", &rows);
    let its = json!({"turn_at_ms": began, "turn_end": "error"});
    stands(&d, "s1", its);
    turn(&mut d);
    d.accounts_tick();
    assert_eq!(active(&d), "pro");
    assert!(events_of(&d, "plan.refused").is_empty());
    // It goes on by itself, where it is.
    due(&mut d, "s1");
    asked(&d, "s1");
}

/// Others are answered there meanwhile, or a switch was just made: the profile of the account in use says at
/// once whether its plan is over, or whether that was an incident's refusal.
#[test]
fn in_doubt_its_profile_says() {
    for (state, left) in [("past_due", true), ("active", false)] {
        for around in [false, true] {
            let (mut d, _t) = both(&format!("doubt-{state}-{around}"));
            if around {
                let began = later();
                d.do_switch("pro", "manual", true).unwrap();
                std::thread::sleep(Duration::from_millis(3));
                writes(&d, "c-s1", &[prompt("human", began), refusal(now_ms())]);
                let its = json!({"turn_at_ms": began, "turn_end": "error"});
                stands(&d, "s1", its);
                turn(&mut d);
            } else {
                answered(&mut d, "s2", 2_000);
                refused(&mut d, "s1");
            }
            let before = active(&d);
            assert!(!d.no_plan(&before));
            profile_says(&mut d, state);
            assert_eq!(d.no_plan(&before), left, "{state} {around}");
            d.review();
            assert_eq!(active(&d) != before, left, "{state} {around}");
            let said = events_of(&d, "plan.refused").len();
            assert_eq!(said, usize::from(left), "{state} {around}");
            assert!(events_of(&d, "plan.works").is_empty());
        }
    }
}

/// The same with nobody to ask for its profile. When nobody is answered any more, its next try says that the
/// plan is over.
#[test]
fn answers_on_the_account_speak_for_its_plan() {
    let (mut d, _t) = both("answers");
    answered(&mut d, "s2", 2_000);
    refused(&mut d, "s1");
    d.accounts_tick();
    assert_eq!(active(&d), "perso");
    assert!(events_of(&d, "plan.refused").is_empty());
    assert_eq!(state(&mut d, "s1"), EntryState::Pending);
    // Its message goes, and is refused too.
    due(&mut d, "s1");
    let id = asked(&d, "s1")["id"].clone();
    answered(&mut d, "s2", 30_000);
    let request = json!({"id": id, "outcome": "sent", "note": null});
    let at = later();
    writes(&d, "c-s1", &[prompt("plugin", at)]);
    let runs = json!({"turn_at_ms": at, "turn_end": null, "status": "busy", "request": request});
    stands(&d, "s1", runs);
    turn(&mut d);
    writes(&d, "c-s1", &[refusal(later())]);
    let over = json!({"turn_at_ms": at, "turn_end": "error", "request": request});
    stands(&d, "s1", over);
    turn(&mut d);
    d.accounts_tick();
    assert_eq!(active(&d), "pro");
}

/// An update restarts the service: the account stays left out, and nothing is said again.
#[test]
fn a_restart_remembers_it() {
    let (mut d, _t) = both("restart");
    refused(&mut d, "s1");
    d.accounts_tick();
    told(&d);
    let mut d = restarted(d);
    numbers(&mut d, "perso", &[("five_hour", 0.0), ("seven_day", 0.0)]);
    numbers(&mut d, "pro", &[("five_hour", 100.0), ("seven_day", 20.0)]);
    d.review();
    assert_eq!(active(&d), "pro");
    assert!(
        told(&d).iter().all(|t| !t.contains("payment")),
        "{:?}",
        told(&d)
    );
}

/// Nobody else has room: said once, the sessions wait without a try, and all go on as soon as Claude answers
/// there again (the person paid, and wrote in one of them).
#[test]
fn with_nobody_else_the_sessions_wait_for_its_first_answer() {
    let (mut d, _t) = both("alone");
    d.settings.auto_switch = false;
    all_out(&mut d);
    for id in ["s1", "s2"] {
        refused(&mut d, id);
    }
    for _ in 0..3 {
        d.accounts_tick();
        turn(&mut d);
    }
    let said = told(&d);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("perso") && said[0].contains("plan"),
        "{said:?}"
    );
    // What its profile says is no news then.
    profile_says(&mut d, "past_due");
    d.accounts_tick();
    assert!(told(&d).is_empty());
    assert_eq!(state(&mut d, "s1"), EntryState::Waiting);
    assert_eq!(requests(&d, "s1") + requests(&d, "s2"), 0);
    std::thread::sleep(Duration::from_millis(5));
    answered(&mut d, "s3", 0);
    d.accounts_tick();
    assert_eq!(events_of(&d, "plan.works").len(), 1);
    assert_eq!(published(&d, "perso")["no_plan"], Value::Null);
    for id in ["s1", "s2"] {
        turn(&mut d);
        d.cuts_wait_no_more();
        due(&mut d, id);
        asked(&d, id);
    }
}

/// `--resume` of a conversation that ends on a refusal of another day: nothing is known of today's plan.
#[test]
fn a_conversation_opened_again_blames_no_plan() {
    let (mut d, _t) = both("opened");
    let at = now_ms() - 20 * HOUR;
    writes(&d, "c-s1", &[prompt("human", at - 100), refusal(at)]);
    let opens =
        json!({"kind": "hello", "turn_at_ms": null, "turn_end": null, "started_ms": now_ms()});
    stands(&d, "s1", opens);
    turn(&mut d);
    d.accounts_tick();
    assert_eq!(active(&d), "perso");
    assert!(events_of(&d, "plan.refused").is_empty());
}

/// Claude Code works with a key, by its settings: the accounts have nothing to do with what refuses it.
#[test]
fn a_key_has_no_plan() {
    let (mut d, _t) = both("key");
    *d.auth.other.lock().unwrap() = Some("an API key".into());
    refused(&mut d, "s1");
    d.accounts_tick();
    assert_eq!(active(&d), "perso");
    assert!(events_of(&d, "plan.refused").is_empty());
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

/// They are asked now, and their answers taken.
fn asked_now(d: &mut Daemon) {
    d.plans_are_asked_now();
    for _ in 0..10 {
        d.plans_tick();
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// The profiles say this of a plan, and are asked now.
fn profile_says(d: &mut Daemon, state: &'static str) {
    profiles(d, move |_| Ok(state.into()));
    asked_now(d);
}

/// Its profile says that a payment is late: nobody goes there, for days if need be, until it says otherwise.
/// The session that waits for it then goes on by itself.
#[test]
fn a_plan_that_is_paid_again_is_used_again() {
    let (mut d, _t) = both("paid");
    all_out(&mut d);
    refused(&mut d, "s1");
    d.accounts_tick();
    profile_says(&mut d, "past_due");
    passes(&mut d, 40 * HOUR);
    for _ in 0..3 {
        d.review();
        turn(&mut d);
    }
    assert_eq!(state(&mut d, "s1"), EntryState::Waiting);
    assert!(published(&d, "perso")["no_plan"].is_string());
    // A restart does not forget what its profile said.
    let mut d = restarted(d);
    assert!(published(&d, "perso")["no_plan"].is_string());
    for name in ["perso", "pro"] {
        numbers(&mut d, name, &[("five_hour", 40.0), ("seven_day", 20.0)]);
    }
    all_out(&mut d);
    stands(&d, "s1", json!({"kind": "hello", "turn_end": "error"}));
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

/// Its profile says that the plan is active: an incident's refusal, over in a quarter of an hour; refused
/// again then, it is left for an hour.
#[test]
fn a_refusal_the_profile_knows_nothing_of_is_soon_forgotten() {
    let (mut d, _t) = both("active");
    let there = |d: &Daemon| !d.no_plan("perso");
    refused(&mut d, "s1");
    d.accounts_tick();
    profile_says(&mut d, "active");
    passes(&mut d, 14 * 60_000);
    assert!(!there(&d));
    passes(&mut d, 2 * 60_000);
    assert!(there(&d));
    d.plan_refused("perso", now_ms(), false);
    profile_says(&mut d, "active");
    passes(&mut d, 59 * 60_000);
    assert!(!there(&d));
    passes(&mut d, 2 * 60_000);
    assert!(there(&d));
}

/// Its quotas are refused too: nobody goes there, no session has to find out, and no sign-in is asked for or
/// renewed. A read that works ends it.
#[test]
fn a_plan_refused_to_a_read_is_known_before_any_session() {
    let (mut d, _t) = both("read");
    let renewed = Arc::new(AtomicUsize::new(0));
    let r = renewed.clone();
    d.reader.source.renew = Arc::new(move |_, _| {
        r.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    let over = Arc::new(AtomicBool::new(true));
    let o = over.clone();
    d.reader.source.fetch = Arc::new(move |token, _| match token {
        "A-RT-pro" if o.load(Ordering::SeqCst) => anyhow::bail!("usage: no plan (HTTP 403)"),
        _ => Ok(usage(&[("five_hour", 10.0), ("seven_day", 10.0)])),
    });
    let read = |d: &mut Daemon| {
        d.backoff.clear();
        d.read_at.clear();
        d.read_account("pro");
    };
    for _ in 0..4 {
        read(&mut d);
    }
    assert!(!d.candidate("pro", false).available);
    assert!(!d.is_refused("pro") && renewed.load(Ordering::SeqCst) == 0);
    assert_eq!(events_of(&d, "plan.refused").len(), 1);
    over.store(false, Ordering::SeqCst);
    read(&mut d);
    assert!(d.candidate("pro", false).available);
    assert_eq!(events_of(&d, "plan.works").len(), 1);
}

/// For the account in use, no session is moved on a read's word alone: its profile decides, and a doubt nobody
/// settles is forgotten.
#[test]
fn a_read_moves_no_session_by_itself() {
    let (mut d, _t) = both("read-in-use");
    let read = |d: &mut Daemon| {
        d.reader.source.fetch = Arc::new(|token, _| match token {
            "A-RT-perso" => anyhow::bail!("usage: no plan (HTTP 403)"),
            _ => Ok(usage(&[("five_hour", 10.0), ("seven_day", 10.0)])),
        });
        d.backoff.clear();
        d.read_at.clear();
        d.read_account("perso");
        d.accounts_tick();
    };
    read(&mut d);
    assert_eq!(active(&d), "perso");
    d.plan_ages(12 * 60_000);
    d.plans_tick();
    assert!(d.plans.is_empty());
    read(&mut d);
    profile_says(&mut d, "canceled");
    d.accounts_tick();
    assert_eq!(active(&d), "pro");
}

/// No reset is spent, nor offered, on an account nobody can use.
#[test]
fn no_reset_is_used_on_a_plan_that_is_refused() {
    let (mut d, _t) = both("reset");
    let full = [("five_hour", 40.0), ("seven_day", 100.0)];
    let mut offered = usage(&full);
    offered.fetched_at = now_ms() + HOUR;
    offered.windows[1].resets_at =
        Some((chrono::Utc::now() + chrono::Duration::days(3)).to_rfc3339());
    offered.resets = Some(crate::usage::Resets {
        grants: vec![crate::usage::Grant {
            id: "g-1".into(),
            resets_left: 1,
            clears: vec!["seven_day".into()],
            usable_now: true,
            ends_at: Some((chrono::Utc::now() + chrono::Duration::days(2)).to_rfc3339()),
            ..Default::default()
        }],
        ..Default::default()
    });
    d.accounts.get_mut("perso").unwrap().usage = Some(offered);
    assert_eq!(d.offered().len(), 1);
    d.plan_refused("perso", now_ms(), false);
    assert!(d.offered().is_empty());
    numbers(&mut d, "pro", &full);
    d.settings.use_resets = "none_left".into();
    for _ in 0..3 {
        // Quiet hands would panic if one was asked for.
        d.accounts_tick();
    }
}

/// Its profile says what there is to do: told once, on the card for as long as it lasts. When it knows nothing
/// of the refusal, nothing is asked of the person.
#[test]
fn what_its_profile_says_is_told_once() {
    for (state, card, title) in [
        ("past_due", "late", "a payment of perso@example.com is late"),
        ("canceled", "over", "perso@example.com's plan has ended"),
        ("active", "refused", ""),
    ] {
        let (mut d, _t) = both(&format!("told-{state}"));
        refused(&mut d, "s1");
        d.accounts_tick();
        assert_eq!(told(&d).len(), 1, "the switch");
        profile_says(&mut d, state);
        let said = told(&d);
        assert_eq!(said.len(), usize::from(!title.is_empty()), "{said:?}");
        assert!(said.iter().all(|t| t.contains(title)), "{said:?}");
        assert_eq!(published(&d, "perso")["no_plan"], card);
        for _ in 0..3 {
            asked_now(&mut d);
            d.accounts_tick();
        }
        assert!(told(&d).is_empty());
    }
    // One that rests, whose quotas are refused: no session had to find out.
    let (mut d, _t) = both("told-at-rest");
    d.plan_refused_to_a_read("pro", false);
    profile_says(&mut d, "unpaid");
    d.accounts_tick();
    assert_eq!(told(&d).len(), 1);
}

/// The pause is over: the account is shown, and gone to, from that very turn on.
#[test]
fn a_pause_that_ends_is_seen_at_once() {
    let (mut d, _t) = both("pause");
    d.settings.auto_switch = false;
    refused(&mut d, "s1");
    d.accounts_tick();
    d.publish();
    assert_eq!(d.shared.lock().unwrap()["nowhere"]["windows"], "");
    d.plan_ages(7 * HOUR);
    d.accounts_tick();
    d.publish();
    let shown = d.shared.lock().unwrap().clone();
    assert_eq!(shown["nowhere"], Value::Null);
    assert_eq!(published(&d, "perso")["no_plan"], Value::Null);
}

/// A spare account refused once is not asked about for weeks.
#[test]
fn its_profile_is_asked_only_while_it_is_left_out() {
    let (mut d, _t) = both("asked");
    refused(&mut d, "s1");
    d.accounts_tick();
    let asked = profiles(&mut d, |_| Ok("active".into()));
    asked_now(&mut d);
    let before = asked.load(Ordering::SeqCst);
    assert!(before > 0);
    d.plan_ages(HOUR);
    for _ in 0..3 {
        asked_now(&mut d);
    }
    assert_eq!(asked.load(Ordering::SeqCst), before);
}

#[test]
fn a_profile_that_cannot_be_read_is_in_the_journal_once() {
    let (mut d, _t) = both("unread");
    for name in ["perso", "pro"] {
        d.plan_refused(name, now_ms(), false);
    }
    profiles(&mut d, |token| match token {
        "A-RT-perso" => anyhow::bail!("profile: HTTP 403"),
        _ => Ok("past_due".into()),
    });
    for _ in 0..5 {
        asked_now(&mut d);
    }
    let all = events_of(&d, "plan.state");
    let errors = all.iter().filter(|e| e["data"]["error"].is_string());
    assert_eq!(errors.count(), 1, "{all:?}");
}

/// Signed in again from its card while it is left out: with another organization, maybe.
#[test]
fn a_new_sign_in_starts_over() {
    let (mut d, _t) = both("signed-in");
    d.rules.started = Some(Instant::now());
    refused(&mut d, "s1");
    d.accounts_tick();
    signs_in(&d, "perso", "RT-perso-2");
    d.take_in("perso", Then::Nothing, None);
    d.accounts_tick();
    assert_eq!(events_of(&d, "login.adopted").len(), 1);
    assert!(!d.no_plan("perso"));
}

/// The sign-in of an account without a plan ends too: a new one would not help.
#[test]
fn nobody_is_asked_to_sign_in_for_a_plan_that_is_over() {
    let (mut d, _t) = both("ended");
    refused(&mut d, "s1");
    d.accounts_tick();
    profile_says(&mut d, "canceled");
    let perso = d.paths.account_slot("perso");
    perso.set_oauth(Some(&ended())).unwrap();
    d.handle(Cmd::Restate);
    all_out(&mut d);
    let (help, _) = d.help_words("en", true, false);
    assert_eq!(help, "");
}

/// The quotas of the account in use are refused for its plan though its sessions are answered: a limit may come
/// before the service sees it, which is told as for any other failure.
#[test]
fn quotas_nobody_reads_are_told_whatever_refuses_them() {
    let (mut d, _t) = both("silent");
    d.reader.source.fetch = Arc::new(|token, _| match token {
        "A-RT-perso" => anyhow::bail!("usage: no plan (HTTP 403)"),
        _ => Ok(usage(&[("five_hour", 10.0), ("seven_day", 10.0)])),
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
        stands(&d, "s2", json!({"status": "busy", "turn_end": null}));
        turn(&mut d);
        d.accounts_tick();
        d.review();
        d.tell_unread();
    }
    assert_eq!(active(&d), "perso");
    let said = told(&d);
    assert_eq!(said.len(), 1, "{said:?}");
}
