//! The resume of the sessions a limit stopped.

use super::*;
use crate::resume::OWN_CONTINUE_WAIT_MS;

fn dismiss(d: &mut Daemon, id: &str) {
    let (tx, rx) = std::sync::mpsc::channel();
    d.handle(Cmd::Dismiss {
        sessions: vec![id.into()],
        reply: tx,
    });
    rx.recv().unwrap().unwrap();
}

fn send(d: &mut Daemon, id: &str, text: Option<&str>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let texts = text.map(|t| (id.to_string(), t.to_string()));
    d.handle(Cmd::Send {
        sessions: vec![id.into()],
        texts: texts.into_iter().collect(),
        reply: tx,
    });
    rx.recv().unwrap().unwrap();
}

/// The mod says what became of a request.
fn answers(d: &mut Daemon, id: &str, request: &Value, outcome: &str, note: Option<&str>) {
    let request = json!({"id": request, "outcome": outcome, "note": note});
    stands(d, id, json!({"request": request}));
    d.mod_tick();
}

/// The delay before the entry goes, from now.
fn wait(d: &Daemon, id: &str) -> i64 {
    d.resume[id].ready_at_ms - now_ms()
}

/// The time comes for the next try.
fn due(d: &mut Daemon, id: &str) {
    d.resume.get_mut(id).unwrap().ready_at_ms = 0;
    d.process_resume();
}

/// The account comes back.
fn back(d: &mut Daemon) {
    d.exhausted.clear();
    d.waiting_return = None;
}

/// The states of a session whose mod is up to 0.18.1.
fn old_busy(d: &Daemon, from: i64, to: i64, then: &str, on: Option<&str>) {
    for (status, at, on) in [("busy", from, None), (then, to, on)] {
        let r = json!({"kind": "state", "session": "s1", "status": status, "waiting_for": on, "at_ms": at});
        report(d, r);
    }
}

fn shown(d: &Daemon) -> Vec<String> {
    d.publish();
    let v = d.shared.lock().unwrap().clone();
    let all = v["resume"].as_array().unwrap().iter();
    all.map(|e| e["session"].as_str().unwrap().to_string())
        .collect()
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
    let r = limit(&mut d, "s1", at);
    assert_eq!(r["switched"], true, "{r}");
    old_busy(&d, at + 181, at + 1000, "idle", None);
    for _ in 0..3 {
        turn(&mut d);
    }
    assert_eq!(state(&d, "s1"), EntryState::Sending);
    assert_eq!(asked(&d, "s1")["type"], "resume");
}

#[test]
fn an_answer_ends_a_stop() {
    let (mut d, _t) = daemon("answer-ends", true);
    all_out(&mut d);
    let at = now_ms() - 10_000;
    stands(&d, "s1", json!({"kind": "limit", "stop": week(at)}));
    turn(&mut d);
    assert_eq!(state(&d, "s1"), EntryState::Waiting);
    // /usage, a background agent: busy, for as long as they like.
    let busy = json!({"status": "busy", "busy_at_ms": now_ms() - 5_000, "stop": week(at)});
    stands(&d, "s1", busy);
    turn(&mut d);
    assert_eq!(state(&d, "s1"), EntryState::Waiting);
    // The person tries again, and the API refuses at once: still the same stop.
    for i in 1..=3 {
        let t = at + i * 1_000;
        stands(&d, "s1", json!({"turn_at_ms": t, "turn_end": null}));
        turn(&mut d);
        let again = json!({"turn_at_ms": t, "stop": {"at_ms": t + 80, "claim": "seven_day", "resets_at_ms": week(at)["resets_at_ms"]}});
        stands(&d, "s1", again);
        turn(&mut d);
        assert_eq!(state(&d, "s1"), EntryState::Waiting);
        assert_eq!(d.resume["s1"].tries, i as u32);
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
    d.resume.get_mut("s1").unwrap().updated_ms -= 60_000;
    turn(&mut d);
    turn(&mut d);
    assert!(d.resume.is_empty());
}

#[test]
fn an_older_mods_long_busy_is_a_turn_and_a_short_one_is_not() {
    let (mut d, _t) = daemon("old-busy", true);
    all_out(&mut d);
    hello(&d, "s1", true);
    d.mod_tick();
    let at = now_ms() - 60_000;
    limit(&mut d, "s1", at);
    // /usage: a moment, then its panel, then idle.
    let panel = Some("dialog open");
    old_busy(&d, at + 10_000, at + 10_300, "waiting", panel);
    old_busy(&d, at + 20_000, at + 20_300, "idle", None);
    turn(&mut d);
    assert_eq!(state(&d, "s1"), EntryState::Waiting);
    // A turn that asks for a permission at once; the same with one that lasts.
    let asks = Some("permission prompt");
    old_busy(&d, at + 30_000, at + 31_000, "waiting", asks);
    turn(&mut d);
    assert_eq!(state(&d, "s1"), EntryState::Resumed);
    limit(&mut d, "s1", at + 40_000);
    turn(&mut d);
    assert_eq!(state(&d, "s1"), EntryState::Waiting);
    old_busy(&d, at + 45_000, at + 49_000, "idle", None);
    turn(&mut d);
    assert_eq!(state(&d, "s1"), EntryState::Resumed);
}

#[test]
fn another_conversation_ends_it_too() {
    let (mut d, _t) = daemon("clear", true);
    all_out(&mut d);
    stands(&d, "s1", json!({"stop": week(now_ms() - 10_000)}));
    turn(&mut d);
    // /clear: the mod names the conversation that goes on.
    let cleared = json!({"conversation": "c-other", "title": "w", "titled": false});
    stands(&d, "s1", cleared);
    turn(&mut d);
    assert!(d.resume.is_empty());
    let ev = events_of(&d, "resume.dropped");
    assert_eq!(ev[0]["data"]["why"], "another conversation");
}

// ---- waiting for an account -----------------------------------------------------------------

#[test]
fn claude_codes_own_continue_comes_first_when_it_has_one() {
    let (mut d, _t) = daemon("own", true);
    all_out(&mut d);
    hello(&d, "s1", true);
    d.mod_tick();
    let r = limit(&mut d, "s1", now_ms());
    assert_eq!(r["reason"], "none_available", "{r}");
    // Resumed when an account comes back: the menu does not hold the session meanwhile.
    assert!(r["menu"].as_str().is_some(), "{r}");
    turn(&mut d);
    assert_eq!(state(&d, "s1"), EntryState::Waiting);
    // Its five hours are over: Claude Code continues it by itself.
    back(&mut d);
    turn(&mut d);
    assert_eq!(state(&d, "s1"), EntryState::Pending);
    assert!(wait(&d, "s1") > OWN_CONTINUE_WAIT_MS - 5_000);
    // After a weekly limit it never does.
    let (mut d, _t2) = daemon("own-week", true);
    all_out(&mut d);
    let mut stop = week(now_ms() - 10_000);
    stop["menu"] = json!(false);
    stands(&d, "s1", json!({"stop": stop}));
    turn(&mut d);
    back(&mut d);
    turn(&mut d);
    turn(&mut d);
    assert_eq!(state(&d, "s1"), EntryState::Sending);
}

#[test]
fn nothing_goes_on_an_account_that_is_out_again() {
    let (mut d, _t) = daemon("out-again", true);
    stands(&d, "s1", json!({"stop": week(now_ms() - 10_000)}));
    turn(&mut d);
    let first = asked(&d, "s1");
    // A dialog holds the message; meanwhile the new account reaches its limit too.
    answers(&mut d, "s1", &first["id"], "needs_you", Some("dialog open"));
    let until = now_ms() + 3_600_000;
    d.mark_exhausted("pro", vec!["seven_day".into()], until);
    d.process_resume();
    assert_eq!(state(&d, "s1"), EntryState::Waiting);
    // The request is taken back; the stop is not.
    let cancel = next(&d, "s1").unwrap();
    assert_eq!(
        cancel,
        json!({"type": "cancel", "id": first["id"], "at_ms": null})
    );
    d.exhausted.clear();
    turn(&mut d);
    turn(&mut d);
    assert_ne!(asked(&d, "s1")["id"], first["id"]);
}

#[test]
fn a_limit_on_an_account_that_is_not_listed_does_not_loop() {
    let (mut d, _t) = daemon("unlisted", true);
    let other = json!({"emailAddress": "other@example.com"});
    d.paths.main.set_account(Some(&other)).unwrap();
    d.handle(Cmd::Restate);
    assert_eq!(d.active(), None);
    let at = now_ms();
    stands(&d, "s1", json!({"stop": week(at)}));
    for _ in 0..3 {
        turn(&mut d);
    }
    assert_eq!(state(&d, "s1"), EntryState::Waiting);
    // It goes once that limit is over.
    d.resume.get_mut("s1").unwrap().resets_at_ms = Some(at - 3_600_000);
    turn(&mut d);
    turn(&mut d);
    assert_eq!(state(&d, "s1"), EntryState::Sending);
}

#[test]
fn an_account_changed_by_hand_frees_the_waiting_sessions() {
    let (mut d, _t) = daemon("login", true);
    all_out(&mut d);
    stands(&d, "s1", json!({"stop": week(now_ms() - 10_000)}));
    turn(&mut d);
    assert!(d.waiting_return.is_some());
    // /login in a session, to another listed account.
    let pro = json!({"emailAddress": "pro@example.com"});
    d.paths.main.set_account(Some(&pro)).unwrap();
    turn(&mut d);
    turn(&mut d);
    assert_eq!(state(&d, "s1"), EntryState::Sending);
}

// ---- what outlives the service, a sleep, a process ------------------------------------------

/// The service restarts while a session waits for an account: its mod introduces it again and
/// says that a limit stopped it.
#[test]
fn a_session_stopped_on_a_limit_is_known_again_after_a_restart() {
    let (mut d, _t) = daemon("restart", true);
    all_out(&mut d);
    let hello = json!({"kind": "hello", "stop": week(now_ms() - 30_000)});
    stands(&d, "s1", hello.clone());
    turn(&mut d);
    for lost in [false, true] {
        // The mod alone is enough.
        if lost {
            std::fs::remove_file(crate::resume::file(&d.paths)).unwrap();
        }
        d = restarted(d);
        all_out(&mut d);
        stands(&d, "s1", hello.clone());
        turn(&mut d);
        assert_eq!(state(&d, "s1"), EntryState::Waiting);
        // The account it stopped on is known to be out again.
        assert!(d.exhausted["perso"].until_ms > now_ms() + 86_400_000);
        // Its limit is news only when the list does not have it.
        let told = events_of(&d, "session.limit").len();
        assert_eq!(told, usize::from(lost));
    }
}

/// Seen in a sandbox: perso's week comes back in two minutes, Claude Code is on pro, which is out
/// for hours. A service that restarted waited for pro.
/// The service dies while it reads the accounts or switches: a mod up to 0.18.1 tells its stop once.
#[test]
fn a_stop_is_on_disk_before_anything_else_is_done_about_it() {
    let (mut d, _t) = daemon("on-disk", true);
    hello(&d, "s1", true);
    d.mod_tick();
    limit(&mut d, "s1", now_ms());
    let mut d = restarted(d);
    assert_eq!(d.resume.keys().collect::<Vec<_>>(), ["s1"]);
    hello(&d, "s1", true);
    turn(&mut d);
    due(&mut d, "s1");
    assert_eq!(asked(&d, "s1")["type"], "resume");
}

#[test]
fn after_a_restart_the_first_account_to_come_back_is_still_known() {
    let (mut d, _t) = daemon("restart-return", true);
    let at = now_ms() - 10_000;
    let soon = at + 120_000;
    let stop = json!({"at_ms": at, "claim": "five_hour", "resets_at_ms": soon, "menu": true});
    stands(&d, "s1", json!({"stop": stop}));
    turn(&mut d);
    assert_eq!(d.active().as_deref(), Some("pro"));
    let mut d = restarted(d);
    let pro = Some(usage(&[("five_hour", 100.0), ("seven_day", 20.0)]));
    d.accounts.get_mut("pro").unwrap().usage = pro;
    d.after_active_read("pro");
    let (account, back) = d.waiting_return.clone().unwrap();
    assert_eq!(account, "perso");
    assert!(back < soon + 300_000);
}

#[test]
fn an_older_mods_session_is_known_again_from_the_list() {
    let (mut d, _t) = daemon("restart-old", true);
    all_out(&mut d);
    hello(&d, "s1", true);
    d.mod_tick();
    let at = now_ms();
    limit(&mut d, "s1", at);
    turn(&mut d);
    let mut d = restarted(d);
    all_out(&mut d);
    // Its mod says nothing of the limit, and names the busy of Claude Code's own menu.
    let mut r = json!({"kind": "hello", "session": "s1", "interactive": true, "status": "idle", "busy_at_ms": at + 181});
    report(&d, r.clone());
    turn(&mut d);
    assert_eq!(state(&d, "s1"), EntryState::Waiting);
    assert!(d.exhausted.contains_key("perso"));
    // A busy later than that, which this service did not see: a turn.
    let mut d = restarted(d);
    r["busy_at_ms"] = json!(at + 60_000);
    report(&d, r);
    turn(&mut d);
    assert_eq!(state(&d, "s1"), EntryState::Resumed);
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
    d.resume.get_mut("s1").unwrap().given_ms -= 6_000;
    stands(&d, "s1", json!({"kind": "hello", "stop": week(at)}));
    turn(&mut d);
    assert_eq!(asked(&d, "s1")["id"], first["id"]);
    // The mod took it while the service restarted, and its turn runs.
    let mut d = restarted(d);
    let request = json!({"id": first["id"], "outcome": "sent", "note": null});
    let runs = json!({"kind": "hello", "status": "busy", "turn_at_ms": at + 5_000, "turn_end": null, "request": request});
    stands(&d, "s1", runs);
    turn(&mut d);
    assert_eq!(state(&d, "s1"), EntryState::Resumed);
    assert_eq!(next(&d, "s1"), None);
}

#[test]
fn a_sleep_is_no_silence() {
    let (mut d, _t) = daemon("sleep", true);
    all_out(&mut d);
    let at = now_ms() - 10_000;
    stands(&d, "s1", json!({"stop": week(at)}));
    turn(&mut d);
    let hour = 3_600_000;
    let older = |d: &Daemon| {
        let mut hub = d.mods.lock().unwrap();
        hub.sessions.get_mut("s1").unwrap().seen_ms -= hour;
    };
    // The service's turn comes before the links poll again.
    older(&d);
    d.ticked_ms -= hour;
    turn(&mut d);
    assert!(d.sessions.contains_key("s1"));
    // Silent while the computer is awake: the session is out of sight, and not forgotten.
    older(&d);
    turn(&mut d);
    assert!(!d.sessions.contains_key("s1"));
    assert_eq!(state(&d, "s1"), EntryState::Waiting);
    d.resume.get_mut("s1").unwrap().gone_ms = Some(now_ms() - 120_000);
    turn(&mut d);
    assert!(shown(&d).is_empty());
    assert_eq!(events_of(&d, "resume.dropped")[0]["data"]["why"], "closed");
    stands(&d, "s1", json!({"kind": "hello", "stop": week(at)}));
    turn(&mut d);
    assert_eq!(shown(&d), ["s1"]);
}

/// What the mod says in a process that starts in a stopped conversation.
fn starts_stopped(d: &Daemon, id: &str, conversation: &str, message: &str) {
    let stop = json!({"at_ms": now_ms(), "how": "start", "claim": null, "resets_at_ms": null, "message": message, "menu": true});
    let hello = json!({"kind": "hello", "conversation": conversation, "turn_at_ms": null, "turn_end": null, "stop": stop});
    stands(d, id, hello);
}

#[test]
fn a_stopped_conversation_is_resumed_in_the_process_it_goes_on_in() {
    let (mut d, _t) = daemon("moved", true);
    all_out(&mut d);
    let at = now_ms() - 10_000;
    stands(&d, "s1", json!({"stop": week(at)}));
    turn(&mut d);
    let words = week(at)["message"].as_str().unwrap().to_string();
    // The agents view: a new process, and a new id, with the same last words.
    starts_stopped(&d, "s2", "c-s2", &words);
    // `--resume` of the same conversation, whose terminal was closed.
    starts_stopped(&d, "s3", "c-s1", &words);
    // A script that goes on from the first one (`claude -p --resume`) takes nothing.
    starts_stopped(&d, "z1", "c-s1", &words);
    let mut hub = d.mods.lock().unwrap();
    hub.sessions.get_mut("z1").unwrap().interactive = false;
    drop(hub);
    // An old conversation, stopped by a limit nobody waits for.
    starts_stopped(
        &d,
        "s4",
        "c-s4",
        "You've hit your 5-hour limit · resets 3am",
    );
    turn(&mut d);
    assert_eq!(d.resume.keys().collect::<Vec<_>>(), ["s2", "s3"]);
    assert_eq!(d.exhausted.len(), 1);
    back(&mut d);
    turn(&mut d);
    turn(&mut d);
    for id in ["s2", "s3"] {
        assert_eq!(
            asked(&d, id)["conversation"],
            format!("c-{}", if id == "s2" { "s2" } else { "s1" })
        );
    }
    // The terminal the conversation left holds none any more.
    let id = d.resume["s2"].request.clone();
    answers(&mut d, "s2", &json!(id), "gone", None);
    assert!(!d.resume.contains_key("s2"));
    assert!(events_of(&d, "resume.failed").is_empty());
}

/// The mod is installed in the sessions of a computer that never had it: one of them waits.
#[test]
fn a_session_stopped_before_the_mod_was_there_goes_on_too() {
    let (mut d, _t) = daemon("late-mod", true);
    let folder = d.paths.main.dir.join("projects/-w");
    std::fs::create_dir_all(&folder).unwrap();
    let now = now_ms() / 1000;
    for (id, resets) in [("c-a1", now + 86_400), ("c-b2", now - 3 * 86_400)] {
        let row = json!({"type": "assistant", "timestamp": "2026-12-20T10:00:00.000Z", "apiError": "usage_limit_reached",
            "apiErrorParams": {"rate_limit_info": {"rateLimitType": "seven_day", "resetsAt": resets}},
            "message": {"model": "<synthetic>", "content": [{"type": "text", "text": "You've hit your weekly limit"}]}});
        std::fs::write(folder.join(format!("{id}.jsonl")), format!("{row}\n")).unwrap();
    }
    d.do_switch("pro", "manual", true).unwrap();
    // s2 stopped days ago, and its limit is long over: the person's to go on, and Claude Code's
    // menu with it.
    for (id, conversation) in [("s1", "c-a1"), ("s2", "c-b2")] {
        let words = format!("You've hit your weekly limit · {id}");
        starts_stopped(&d, id, conversation, &words);
        let stop = d.mods.lock().unwrap().sessions[id].last_turn.clone();
        let r = d.mod_limit(id, stop, false);
        assert_eq!(r["menu"].is_string(), id == "s1", "{id}: {r}");
    }
    turn(&mut d);
    turn(&mut d);
    assert_eq!(d.resume.keys().collect::<Vec<_>>(), ["s1"]);
    assert_eq!(state(&d, "s1"), EntryState::Sending);
    // Whose limit it was is not known: no account is marked.
    assert!(d.exhausted.is_empty());
}

// ---- until it is certain --------------------------------------------------------------------

#[test]
fn a_request_is_given_again_until_the_mod_answers() {
    let (mut d, _t) = daemon("given-again", true);
    stands(&d, "s1", json!({"stop": week(now_ms() - 10_000)}));
    turn(&mut d);
    let first = asked(&d, "s1");
    // The link died with it: the mod says nothing of it.
    d.resume.get_mut("s1").unwrap().given_ms -= 5_000;
    turn(&mut d);
    assert_eq!(asked(&d, "s1")["id"], first["id"]);
    // Nothing for a minute: that try is over, and another one is due.
    d.resume.get_mut("s1").unwrap().asked_ms -= 60_000;
    turn(&mut d);
    let note = d.resume["s1"].note.clone().unwrap();
    assert!(note.contains(&tr(&d.lang(), "no_answer")), "{note}");
    assert!((10_000..=15_000).contains(&wait(&d, "s1")));
    due(&mut d, "s1");
    let second = asked(&d, "s1");
    assert_ne!(second["id"], first["id"]);
    // An answer to the first one, late, changes nothing.
    answers(&mut d, "s1", &first["id"], "refused", Some("late"));
    assert_eq!(state(&d, "s1"), EntryState::Sending);
    answers(&mut d, "s1", &second["id"], "sent", None);
    assert_eq!(state(&d, "s1"), EntryState::Sent);
    let t = now_ms();
    stands(&d, "s1", json!({"turn_at_ms": t, "turn_end": "answer"}));
    turn(&mut d);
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
    stands(&d, "s1", json!({"stop": week(now_ms() - 10_000)}));
    turn(&mut d);
    let (mut waits, mut ids) = (vec![], vec![]);
    // Refused, then gone nowhere, then a turn the API failed.
    for round in 0..6 {
        let id = asked(&d, "s1")["id"].clone();
        // Never the last one's, even at the same millisecond: its answer would pass for that one's.
        ids.push(id.as_str().unwrap().rsplit_once('.').unwrap().0.to_string());
        match round {
            0 => {
                answers(&mut d, "s1", &id, "sent", None);
                d.resume.get_mut("s1").unwrap().updated_ms -= 20_000;
                d.process_resume();
            }
            1 => {
                answers(&mut d, "s1", &id, "sent", None);
                let failed = json!({"turn_at_ms": now_ms(), "turn_end": "error"});
                stands(&d, "s1", failed);
                turn(&mut d);
                d.process_resume();
            }
            _ => answers(&mut d, "s1", &id, "refused", Some("blocked by a hook")),
        }
        assert_eq!(state(&d, "s1"), EntryState::Pending, "round {round}");
        waits.push(wait(&d, "s1"));
        due(&mut d, "s1");
    }
    assert!(waits.windows(2).all(|w| w[0] < w[1]), "{waits:?}");
    assert!(ids.windows(2).all(|w| w[0] != w[1]), "{ids:?}");
    let id = asked(&d, "s1")["id"].clone();
    answers(&mut d, "s1", &id, "refused", Some("blocked by a hook"));
    assert_eq!(state(&d, "s1"), EntryState::Failed);
    assert_eq!(d.resume["s1"].note.as_deref(), Some("blocked by a hook"));
    // Told once, and left to the person.
    assert!(!d.resume["s1"].told);
    d.process_resume();
    assert!(d.resume["s1"].told);
    assert_eq!(events_of(&d, "resume.failed").len(), 1);
    assert_eq!(next(&d, "s1"), None);
    // « Send » starts over.
    send(&mut d, "s1", None);
    assert_eq!(state(&d, "s1"), EntryState::Sending);
    assert_eq!(d.resume["s1"].tries, 0);
}

#[test]
fn an_older_mod_is_never_sent_a_second_message_and_is_asked_again_when_busy() {
    let (mut d, _t) = daemon("old-mod", true);
    hello(&d, "s1", true);
    d.mod_tick();
    limit(&mut d, "s1", now_ms());
    d.process_resume();
    let first = asked(&d, "s1");
    let says = |d: &Daemon, id: &Value, outcome: &str| {
        let r = json!({"kind": "resume", "session": "s1", "id": id, "outcome": outcome});
        report(d, r)
    };
    // A command ran at that moment: it sent nothing, and no turn shows.
    says(&d, &first["id"], "busy");
    turn(&mut d);
    assert_eq!(state(&d, "s1"), EntryState::Pending);
    due(&mut d, "s1");
    let second = asked(&d, "s1");
    assert_ne!(second["id"], first["id"]);
    says(&d, &second["id"], "sent");
    turn(&mut d);
    assert_eq!(state(&d, "s1"), EntryState::Sent);
    d.resume.get_mut("s1").unwrap().updated_ms -= 60_000;
    turn(&mut d);
    assert_eq!(state(&d, "s1"), EntryState::Failed);
    assert_eq!(next(&d, "s1"), None);
}

// ---- the person -----------------------------------------------------------------------------

#[test]
fn without_auto_send_the_user_resumes_it_by_hand() {
    let (mut d, _t) = daemon("manual", false);
    let at = now_ms() - 10_000;
    stands(&d, "s1", json!({"stop": week(at)}));
    turn(&mut d);
    assert_eq!(state(&d, "s1"), EntryState::Ready);
    turn(&mut d);
    assert_eq!(next(&d, "s1"), None);
    send(&mut d, "s1", Some("Drop the old table."));
    let cmd = asked(&d, "s1");
    assert_eq!(cmd["text"], "Drop the old table.");
    // A prompt waits on the person: the mod holds the message and says so.
    let asks = Some("permission prompt");
    answers(&mut d, "s1", &cmd["id"], "needs_you", asks);
    assert_eq!(state(&d, "s1"), EntryState::NeedsYou);
    assert_eq!(d.resume["s1"].note.as_deref(), asks);
    // Refused after all: tried again without asking the person a second time.
    answers(&mut d, "s1", &cmd["id"], "refused", Some("stopped"));
    due(&mut d, "s1");
    let again = asked(&d, "s1");
    assert_eq!(again["text"], "Drop the old table.");
    // It goes, and the next stop starts from the usual message.
    answers(&mut d, "s1", &again["id"], "sent", None);
    let t = now_ms();
    stands(&d, "s1", json!({"turn_at_ms": t, "turn_end": null}));
    turn(&mut d);
    stands(&d, "s1", json!({"turn_at_ms": t, "stop": week(t + 90)}));
    turn(&mut d);
    assert_eq!(d.resume["s1"].text, None);
}

#[test]
fn turning_resume_without_asking_on_sends_what_was_ready() {
    let (mut d, _t) = daemon("turned-on", false);
    stands(&d, "s1", json!({"stop": week(now_ms() - 10_000)}));
    turn(&mut d);
    assert_eq!(state(&d, "s1"), EntryState::Ready);
    // A settings file of an older version, off with nobody having chosen it.
    d.resume_by_default();
    assert!(d.settings.auto_send);
    turn(&mut d);
    assert_eq!(state(&d, "s1"), EntryState::Sending);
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
    stands(&d, "s1", json!({"stop": week(now_ms() - 10_000)}));
    turn(&mut d);
    let id = asked(&d, "s1")["id"].clone();
    answers(&mut d, "s1", &id, "needs_you", Some("limit_menu"));
    let note = tr(&d.lang(), "limit_menu_open");
    assert_eq!(d.resume["s1"].note.as_ref(), Some(&note));
    assert_eq!(events_of(&d, "resume.needs_you").len(), 1);
    d.process_resume();
    assert!(!d.resume["s1"].told);
    // Nothing times out while it waits on the person, who is told once it lasts.
    d.resume.get_mut("s1").unwrap().updated_ms = 0;
    d.process_resume();
    assert_eq!(state(&d, "s1"), EntryState::NeedsYou);
    assert!(d.resume["s1"].told);
    answers(&mut d, "s1", &id, "sent", None);
    assert_eq!(state(&d, "s1"), EntryState::Sent);
}

#[test]
fn a_dismissed_session_does_not_come_back_for_the_same_stop() {
    let (mut d, _t) = daemon("dismiss", true);
    let at = now_ms() - 10_000;
    stands(&d, "s1", json!({"stop": week(at)}));
    turn(&mut d);
    let id = asked(&d, "s1")["id"].clone();
    answers(&mut d, "s1", &id, "needs_you", Some("limit_menu"));
    dismiss(&mut d, "s1");
    // The mod takes back the message it holds, and forgets the stop.
    let cancel = json!({"type": "cancel", "id": id, "at_ms": at});
    assert_eq!(next(&d, "s1"), Some(cancel));
    // A report that crossed it still has the stop; another account changes nothing either.
    stands(&d, "s1", json!({"stop": week(at)}));
    turn(&mut d);
    d.do_switch("perso", "manual", true).unwrap();
    turn(&mut d);
    assert!(d.resume.is_empty());
    // The next limit is another stop.
    let later = json!({"turn_at_ms": at + 5_000, "stop": week(at + 6_000)});
    stands(&d, "s1", later);
    turn(&mut d);
    assert!(d.resume.contains_key("s1"));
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
    stands(&d, "s1", json!({"kind": "hello"}));
    turn(&mut d);
    assert_eq!(state(&d, "s1"), EntryState::Ready);
    assert!(d.exhausted.is_empty());
    send(&mut d, "s1", None);
    let at = json!(d.resume["s1"].blocked_at_ms);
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
                assert_eq!(state(&d, id), EntryState::Pending);
                assert!((25_000..=30_000).contains(&wait(&d, id)));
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
    // The window shows which session it was.
    assert_eq!(events_of(&d, "session.limit")[0]["data"]["title"], title);
}
