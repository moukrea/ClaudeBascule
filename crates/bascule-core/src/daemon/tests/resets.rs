//! The resets Anthropic offers, used by the service: what is asked of Anthropic, when, how often, and what
//! the person is told.

use super::rules::{three, windows};
use super::week as week_over;
use super::*;
use crate::daemon::reads::{Job, Read};
use crate::resets::{Claim, Said};
use crate::usage::{Grant, Resets};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;

/// How the next claims end; without one, as they should.
enum Trouble {
    /// It is used, and the answer is lost.
    Lost,
    /// It is not used, and nobody says so.
    Down,
    Says(Said),
}

/// Anthropic, for these tests: each account's numbers, and one reset used for one request, however often
/// it comes.
#[derive(Default)]
struct Anthropic {
    usage: BTreeMap<String, Usage>,
    trouble: VecDeque<Trouble>,
    /// The claims that came: whose, and the id of the request.
    heard: Vec<(String, String)>,
    served: BTreeSet<String>,
    /// The numbers it gives show a reset only after this many reads.
    slow: usize,
    /// Nobody can be read.
    silent: bool,
}

impl Anthropic {
    fn claim(&mut self, c: &Claim) -> Said {
        self.heard.push((c.account.clone(), c.request.clone()));
        let trouble = self.trouble.pop_front();
        match trouble {
            Some(Trouble::Down) => return Said::Unclear("HTTP 500".into()),
            Some(Trouble::Says(said)) => return said,
            _ => {}
        }
        if !self.served.insert(c.request.clone()) {
            return Said::Already;
        }
        let u = self.usage.get_mut(&c.account).unwrap();
        let of = u.resets.iter_mut().flat_map(|r| &mut r.grants);
        let g = of.into_iter().find(|g| g.id == c.grant).unwrap();
        if g.resets_left == 0 {
            return Said::Already;
        }
        g.resets_left -= 1;
        let g = g.clone();
        for w in u.windows.iter_mut().filter(|w| g.refills(&w.name)) {
            w.percent = 0.0;
        }
        match trouble {
            Some(Trouble::Lost) => Said::Unclear("no answer (Io)".into()),
            _ => Said::Used,
        }
    }

    fn left(&self, name: &str) -> u64 {
        let u = self.usage[name].resets.as_ref().unwrap();
        u.grants.iter().map(|g| g.resets_left).sum()
    }
}

type Server = Arc<Mutex<Anthropic>>;

fn iso(ms: i64) -> String {
    let t = chrono::DateTime::from_timestamp_millis(ms).unwrap();
    t.to_rfc3339()
}

/// The week refilled `left` times, any time in the next two days.
fn with_weekly(mut u: Usage, left: u64) -> Usage {
    u.resets = Some(Resets {
        eligible: true,
        grants: vec![Grant {
            id: "weekly".into(),
            label: "One weekly reset".into(),
            resets_total: left,
            resets_left: left,
            usable_now: true,
            clears: vec!["seven_day".into(), "seven_day_overage_included".into()],
            ends_at: Some(iso(now_ms() + 2 * DAY)),
            ..Default::default()
        }],
        ..Default::default()
    });
    u
}

fn week(percent: f64) -> Usage {
    windows(&[
        ("five_hour", 10.0, 3 * HOUR),
        ("seven_day", percent, 3 * DAY),
    ])
}

/// Who answers the service: its reads, and its claims.
fn answers(d: &mut Daemon, server: &Server) {
    let (reads, claims) = (server.clone(), server.clone());
    d.reader.how = Arc::new(move |job: &Job| {
        let mut s = reads.lock().unwrap();
        if s.silent {
            return Read::made(job, Err("usage: request failed: no network".into()));
        }
        let mut u = s.usage[job.name()].clone();
        u.fetched_at = now_ms();
        // Its numbers are late: what it refilled shows full still.
        if s.slow > 0 && !s.served.is_empty() {
            s.slow -= 1;
            for w in u.windows.iter_mut().filter(|w| w.name == "seven_day") {
                w.percent = 100.0;
            }
        }
        Read::made(job, Ok(u))
    });
    d.hands.claim = Arc::new(move |_, _, c| claims.lock().unwrap().claim(c));
    d.backoff.clear();
}

/// perso is in use, pro and third rest; each with these numbers, there and at Anthropic. They were read a
/// minute ago.
fn world(tag: &str, mode: &str, all: [Usage; 3]) -> (Daemon, Tmp, Server) {
    let [perso, pro, third] = all.clone();
    let (mut d, t) = three(&format!("resets-{tag}"), perso, pro, third);
    d.settings.use_resets = mode.into();
    for v in d.accounts.values_mut() {
        v.usage.as_mut().unwrap().fetched_at -= 60_000;
    }
    let server = Server::default();
    for (name, u) in ["perso", "pro", "third"].iter().zip(all) {
        let mut s = server.lock().unwrap();
        s.usage.insert(name.to_string(), u);
    }
    answers(&mut d, &server);
    (d, t, server)
}

fn asks(d: &mut Daemon, account: &str, grant: Option<&str>, by: &str) -> Result<Value, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    d.handle(Cmd::UseReset {
        account: account.into(),
        grant: grant.map(str::to_string),
        by: by.into(),
        reply: tx,
    });
    rx.recv().unwrap()
}

/// Turns of the loop until the claim under way is over, its waits cut short.
fn ends(d: &mut Daemon) {
    for _ in 0..2_000 {
        d.accounts_tick();
        let Some(c) = d.claims.kept.now.as_mut() else {
            return;
        };
        c.next_ms = c.next_ms.min(now_ms());
        d.claims.hurry();
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("still under way: {:?}", d.claims.kept.now);
}

/// A few turns, for what should not come.
fn turns(d: &mut Daemon) {
    for _ in 0..20 {
        d.rules.look_again = true;
        d.accounts_tick();
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn percent(d: &Daemon, name: &str) -> f64 {
    let u = d.usage_of(name).unwrap();
    u.window("seven_day").unwrap().percent
}

fn heard(s: &Server) -> Vec<String> {
    let s = s.lock().unwrap();
    s.heard.iter().map(|(name, _)| name.clone()).collect()
}

/// A session of the account in use meets the week's limit.
fn meets_the_limit(d: &mut Daemon, id: &str) -> Value {
    let at = now_ms();
    stands(d, id, json!({"stop": week_over(at)}));
    let (tx, rx) = std::sync::mpsc::channel();
    d.handle(Cmd::ModLimit {
        session: id.into(),
        agent: false,
        by: LastTurn::limit(Some("seven_day".into()), Some(at + 3 * DAY), at),
        reply: tx,
    });
    rx.recv().unwrap().unwrap()
}

/// The session goes on, now: Claude Code's own continue is for the day its limit was said to end.
fn goes_on(d: &mut Daemon, id: &str) {
    for _ in 0..3 {
        turn(d);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(asked(d, id)["type"], "resume");
}

/// The person clicks « Use » on the card: the account's numbers of now are read, one request goes, the
/// account has room, its stopped session goes on there. The window tells them how it ended.
#[test]
fn a_reset_is_used_once_when_the_person_says_so() {
    let full = with_weekly(week(100.0), 2);
    let (mut d, _t, server) = world("hand", "ask", [full, week(100.0), week(100.0)]);
    assert_eq!(
        meets_the_limit(&mut d, "s1")["reason"],
        "none_available",
        "by itself, nothing"
    );
    turns(&mut d);
    assert!(heard(&server).is_empty());
    told(&d);
    let r = asks(&mut d, "perso", Some("weekly"), "person").unwrap();
    assert_eq!(r, json!({"started": true}));
    assert_eq!(published(&d, "perso")["reset"]["running"], true);
    // One at a time.
    let again = asks(&mut d, "perso", None, "person");
    assert_eq!(again.unwrap_err(), "a reset is being used already");
    ends(&mut d);
    assert_eq!(
        (heard(&server), server.lock().unwrap().left("perso")),
        (vec!["perso".into()], 1)
    );
    assert_eq!(percent(&d, "perso"), 0.0);
    assert!(!d.exhausted.contains_key("perso"));
    let v = published(&d, "perso");
    assert_eq!(v["reset"], Value::Null);
    assert_eq!(v["usage"]["resets"]["grants"][0]["resets_left"], 1);
    let e = &events_of(&d, "reset.used")[0]["data"];
    assert_eq!(
        (&e["by"], &e["left"], &e["tries"]),
        (&json!("person"), &json!(1), &json!(1))
    );
    goes_on(&mut d, "s1");
    turns(&mut d);
    assert_eq!(told(&d), Vec::<String>::new());
    assert_eq!(heard(&server).len(), 1);
}

/// « When no account has quota left »: the session is told that a reset is being used, and goes on on the
/// account it refilled. No « no account left » for what lasts a few seconds.
#[test]
fn with_nobody_left_an_offered_reset_is_used_and_the_sessions_go_on() {
    let pro = with_weekly(week(100.0), 1);
    let (mut d, _t, server) = world("nobody", "none_left", [week(99.0), pro, week(100.0)]);
    turns(&mut d);
    assert!(heard(&server).is_empty(), "nobody met a limit yet");
    server
        .lock()
        .unwrap()
        .usage
        .insert("perso".into(), week(100.0));
    let r = meets_the_limit(&mut d, "s1");
    assert_eq!(
        (&r["reason"], &r["to"], &r["reset"]),
        (&json!("switching"), &json!("pro"), &json!(true))
    );
    let message = r["message"].as_str().unwrap();
    assert!(
        message
            .starts_with("Usage limit: Claude Bascule uses the reset offered to pro@example.com."),
        "{message}"
    );
    assert!(
        r["menu"].as_str().unwrap().contains(message),
        "its menu does not open"
    );
    // Another session, meanwhile: the same reset.
    assert_eq!(meets_the_limit(&mut d, "s2")["reset"], true);
    ends(&mut d);
    turns(&mut d);
    assert_eq!(d.active().as_deref(), Some("pro"));
    assert_eq!(heard(&server), ["pro"]);
    for id in ["s1", "s2"] {
        goes_on(&mut d, id);
    }
    let said = told(&d);
    assert!(
        said.iter().all(|s| !s.contains("no account left")),
        "{said:?}"
    );
    let used: Vec<_> = said.iter().filter(|s| s.contains("reset used")).collect();
    assert_eq!(used, [&"Claude Bascule · reset used on pro@example.com: No account had any quota left. Back to 0 %: week, models' week. No offered reset is left there.".to_string()]);
}

/// « As soon as an account reaches its limit »: its own reset, and another account that has room is left
/// alone. Only with that setting.
#[test]
fn at_its_limit_an_account_keeps_the_sessions_with_its_own_reset() {
    for (mode, own) in [("at_limit", true), ("none_left", false), ("ask", false)] {
        let full = with_weekly(week(100.0), 1);
        let (mut d, _t, server) =
            world(&format!("own-{mode}"), mode, [full, week(5.0), week(50.0)]);
        let r = meets_the_limit(&mut d, "s1");
        assert_eq!(r["reset"] == true, own, "{mode}: {r}");
        ends(&mut d);
        turns(&mut d);
        let active = d.active();
        assert_eq!(
            active.as_deref(),
            Some(if own { "perso" } else { "pro" }),
            "{mode}"
        );
        assert_eq!(heard(&server).len(), usize::from(own), "{mode}");
        goes_on(&mut d, "s1");
    }
}

/// The id of a request another computer sends.
const ELSEWHERE: &str = "of another computer";

/// A computer signed in with the same accounts uses the reset offered to this one.
fn used_elsewhere(s: &mut Anthropic, account: &str) {
    let said = s.claim(&Claim {
        account: account.into(),
        grant: "weekly".into(),
        request: ELSEWHERE.into(),
        ..Default::default()
    });
    assert_eq!(said, Said::Used);
}

/// How many resets were used on these accounts, which had one each.
fn spent(s: &Anthropic, accounts: &[&str]) -> u64 {
    accounts.iter().map(|a| 1 - s.left(a)).sum()
}

/// The same accounts on two computers, whose sessions stop together, and each may use a reset by itself.
/// The other one was first: long before, once this one had begun, or a moment before its request, when its
/// numbers could not show it. One reset for the need they share, and the sessions go on where it was used.
#[test]
fn what_another_computer_refilled_is_seen_before_a_reset_is_used() {
    for (tag, mode, when, account) in [
        ("before", "none_left", "before", "pro"),
        ("before-another", "none_left", "before", "third"),
        ("during", "none_left", "during", "pro"),
        ("together", "none_left", "together", "pro"),
        ("own-before", "at_limit", "before", "perso"),
        ("own-during", "at_limit", "during", "perso"),
        ("own-together", "at_limit", "together", "perso"),
    ] {
        let offered = || with_weekly(week(100.0), 1);
        let (perso, all) = match mode {
            "at_limit" => (offered(), &["perso", "pro", "third"][..]),
            _ => (week(100.0), &["pro", "third"][..]),
        };
        let (mut d, _t, server) = world(tag, mode, [perso, offered(), offered()]);
        if when == "before" {
            used_elsewhere(&mut server.lock().unwrap(), account);
        }
        if when == "together" {
            let s = server.clone();
            d.hands.claim = Arc::new(move |_, _, c| {
                let mut s = s.lock().unwrap();
                if s.heard.is_empty() {
                    used_elsewhere(&mut s, &c.account);
                }
                s.claim(c)
            });
        }
        meets_the_limit(&mut d, "s1");
        if when == "during" {
            used_elsewhere(&mut server.lock().unwrap(), account);
        }
        ends(&mut d);
        turns(&mut d);
        ends(&mut d);
        let s = server.lock().unwrap();
        let ours = s.heard.iter().filter(|(_, id)| id != ELSEWHERE).count();
        // Asked for on numbers that had it, Anthropic says that it was used.
        let expected = (usize::from(when != "before"), 1);
        assert_eq!((ours, spent(&s, all)), expected, "{tag}: {:?}", s.heard);
        drop(s);
        assert_eq!(d.active().as_deref(), Some(account), "{tag}");
        assert_eq!(percent(&d, account), 0.0, "{tag}");
        // Refused although there was room already, a session is tried again fifteen seconds later.
        for e in d.resume.values_mut() {
            e.ready_at_ms = e.ready_at_ms.min(now_ms());
        }
        goes_on(&mut d, "s1");
        let said = told(&d);
        let wrong = ["no account left", "was not used", "not confirmed"];
        assert!(
            !said.iter().any(|s| wrong.iter().any(|w| s.contains(w))),
            "{tag}: {said:?}"
        );
    }
}

/// Two whole computers with the same accounts, their turns mixed in every way. Nobody has quota left on
/// either: one reset. Two resets about to be lost: each is used, once.
#[test]
fn two_computers_use_no_more_resets_than_one() {
    let mut dice = 7_u64;
    for run in 0..12 {
        for (need, resets) in [("nobody", 1), ("ending", 2)] {
            let offered = || {
                let mut u = with_weekly(week(100.0), 1);
                if need == "ending" {
                    let g = &mut u.resets.as_mut().unwrap().grants[0];
                    g.ends_at = Some(iso(now_ms() + 20 * HOUR));
                }
                u
            };
            let perso = || week(if need == "ending" { 47.0 } else { 100.0 });
            let all = || [perso(), offered(), offered()];
            let (mut a, _a, server) = world(&format!("two-a-{need}-{run}"), "none_left", all());
            let (mut b, _b, _) = world(&format!("two-b-{need}-{run}"), "none_left", all());
            answers(&mut b, &server);
            if need == "nobody" {
                meets_the_limit(&mut a, "s1");
                meets_the_limit(&mut b, "s1");
            }
            for turn in 0..400 {
                dice = dice.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                let d = if dice >> 63 == 0 { &mut a } else { &mut b };
                d.rules.look_again |= turn < 40;
                d.accounts_tick();
                d.claims.hurry();
                if let Some(c) = d.claims.kept.now.as_mut() {
                    c.next_ms = c.next_ms.min(now_ms());
                }
                std::thread::sleep(Duration::from_micros((dice >> 40) % 700));
            }
            let s = server.lock().unwrap();
            assert_eq!(
                spent(&s, &["pro", "third"]),
                resets,
                "{need} {run}: {:?}",
                s.heard
            );
            // Each computer asks once at most for each of them.
            assert!(
                s.heard.len() as u64 <= 2 * resets,
                "{need} {run}: {:?}",
                s.heard
            );
            drop(s);
            for d in [&mut a, &mut b] {
                assert!(d.claims.kept.now.is_none(), "{need} {run}");
                let active = d.active().unwrap();
                assert_eq!(
                    active == "perso",
                    need == "ending",
                    "{need} {run}: {active}"
                );
                assert!(percent(d, &active) < 50.0, "{need} {run}: {active}");
                let said = told(d);
                assert!(!said.iter().any(|s| s.contains("was not used")), "{said:?}");
            }
        }
    }
}

/// The answer is lost: the numbers say that the reset was used, or the same request goes again. One reset
/// either way.
#[test]
fn a_lost_answer_never_uses_a_second_reset() {
    for (tag, trouble, requests) in [
        ("lost", vec![Trouble::Lost], 1),
        ("down", vec![Trouble::Down], 2),
        ("down-lost", vec![Trouble::Down, Trouble::Lost], 2),
        ("down-down", vec![Trouble::Down, Trouble::Down], 3),
    ] {
        let full = with_weekly(week(100.0), 2);
        let (mut d, _t, server) = world(tag, "ask", [full, week(100.0), week(100.0)]);
        server.lock().unwrap().trouble = trouble.into();
        asks(&mut d, "perso", None, "person").unwrap();
        ends(&mut d);
        let s = server.lock().unwrap();
        assert_eq!((s.heard.len(), s.left("perso")), (requests, 1), "{tag}");
        assert!(
            s.heard.iter().all(|r| *r == s.heard[0]),
            "{tag}: {:?}",
            s.heard
        );
        drop(s);
        assert_eq!(percent(&d, "perso"), 0.0, "{tag}");
        assert_eq!(events_of(&d, "reset.used").len(), 1, "{tag}");
        assert!(!events_of(&d, "reset.unclear").is_empty(), "{tag}");
    }
}

/// The service is killed while the answer is on its way: the next one reads the numbers first, and sends
/// the same request if they do not show it.
#[test]
fn a_service_that_starts_again_finishes_what_was_sent() {
    for (tag, trouble, requests) in [("used", Trouble::Lost, 1), ("not-used", Trouble::Down, 2)] {
        let full = with_weekly(week(100.0), 2);
        let (mut d, t, server) = world(
            &format!("kill-{tag}"),
            "ask",
            [full.clone(), week(100.0), week(100.0)],
        );
        server.lock().unwrap().trouble.push_back(trouble);
        // The answer never reaches this service.
        let claims = server.clone();
        d.hands.claim = Arc::new(move |_, _, c| {
            claims.lock().unwrap().claim(c);
            Said::Unclear("killed here".into())
        });
        asks(&mut d, "perso", None, "person").unwrap();
        while heard(&server).is_empty() {
            d.claims_tick();
            d.take_reads();
        }
        let mut d = restarted(d);
        for (name, u) in [("perso", &full), ("pro", &week(100.0))] {
            d.accounts.get_mut(name).unwrap().usage = Some(u.clone());
        }
        answers(&mut d, &server);
        assert!(d.claims.kept.now.is_some(), "{tag}: it knows");
        ends(&mut d);
        let s = server.lock().unwrap();
        assert_eq!((s.heard.len(), s.left("perso")), (requests, 1), "{tag}");
        assert!(s.heard.iter().all(|r| *r == s.heard[0]), "{tag}");
        drop(t);
    }
}

/// Anthropic refuses, or the account began again meanwhile: nothing is used, nothing is asked again and
/// again, and the sessions wait for an account as they would without a reset.
#[test]
fn a_reset_that_cannot_be_used_leaves_things_as_they_were() {
    for (tag, trouble) in [
        (
            "ineligible",
            Trouble::Says(Said::Refused("ineligible".into())),
        ),
        ("already", Trouble::Says(Said::Already)),
        (
            "signed-out",
            Trouble::Says(Said::NotSent("signed_out".into())),
        ),
    ] {
        let pro = with_weekly(week(100.0), 1);
        let (mut d, _t, server) = world(tag, "none_left", [week(100.0), pro, week(100.0)]);
        server.lock().unwrap().trouble.push_back(trouble);
        meets_the_limit(&mut d, "s1");
        ends(&mut d);
        turns(&mut d);
        assert_eq!(heard(&server).len(), 1, "{tag}");
        assert_eq!(events_of(&d, "reset.failed").len(), 1, "{tag}");
        assert_eq!(d.active().as_deref(), Some("perso"), "{tag}");
        let said = told(&d);
        assert!(
            said.iter().any(|s| s.contains("no account left")),
            "{tag}: {said:?}"
        );
        turn(&mut d);
        assert_eq!(state(&mut d, "s1"), EntryState::Waiting, "{tag}");
    }
    // The week began again by itself since the last read: a reset would be wasted.
    let full = with_weekly(week(100.0), 1);
    let (mut d, _t, server) = world("began", "ask", [full, week(5.0), week(5.0)]);
    server
        .lock()
        .unwrap()
        .usage
        .insert("perso".into(), with_weekly(week(1.0), 1));
    asks(&mut d, "perso", None, "person").unwrap();
    ends(&mut d);
    assert!(heard(&server).is_empty());
    assert_eq!(events_of(&d, "reset.failed")[0]["data"]["why"], "refilled");
}

/// Nobody says whether it was used, four times: the person is told, nothing more is asked, and it is the
/// same request if they ask once more.
#[test]
fn in_doubt_nothing_more_is_asked() {
    let full = with_weekly(week(100.0), 2);
    let (mut d, _t, server) = world("doubt", "none_left", [full, week(100.0), week(100.0)]);
    let downs = std::iter::repeat_with(|| Trouble::Down).take(4);
    server.lock().unwrap().trouble.extend(downs);
    meets_the_limit(&mut d, "s1");
    ends(&mut d);
    turns(&mut d);
    assert_eq!(heard(&server).len(), 4);
    let said = told(&d);
    let doubt = "reset of perso@example.com not confirmed";
    assert_eq!(
        said.iter().filter(|s| s.contains(doubt)).count(),
        1,
        "{said:?}"
    );
    assert_eq!(published(&d, "perso")["reset"]["running"], false);
    // Kept over a restart; the person asks once more.
    let mut d = restarted(d);
    d.accounts.get_mut("perso").unwrap().usage = Some(with_weekly(week(100.0), 2));
    answers(&mut d, &server);
    asks(&mut d, "perso", None, "person").unwrap();
    ends(&mut d);
    let s = server.lock().unwrap();
    assert_eq!((s.heard.len(), s.left("perso")), (5, 1));
    assert!(s.heard.iter().all(|r| *r == s.heard[0]), "{:?}", s.heard);
}

/// The first claim went through long after nobody could say: it is known at the next read.
#[test]
fn a_doubt_ends_when_the_numbers_say_it() {
    let full = with_weekly(week(100.0), 1);
    let (mut d, _t, server) = world("late", "ask", [full, week(5.0), week(5.0)]);
    let downs = std::iter::repeat_with(|| Trouble::Down).take(4);
    server.lock().unwrap().trouble.extend(downs);
    asks(&mut d, "perso", None, "person").unwrap();
    ends(&mut d);
    assert_eq!(d.claims.kept.unsure.len(), 1);
    server
        .lock()
        .unwrap()
        .usage
        .insert("perso".into(), with_weekly(week(2.0), 0));
    std::thread::sleep(Duration::from_millis(3));
    d.read_account("perso");
    d.claims_tick();
    assert!(d.claims.kept.unsure.is_empty());
    let used = events_of(&d, "reset.used");
    assert_eq!((used.len(), &used[0]["data"]["late"]), (1, &json!(true)));
}

/// Anthropic's numbers can be late on what it just refilled: the sessions go on all the same.
#[test]
fn numbers_of_before_the_reset_do_not_close_the_account_again() {
    let full = with_weekly(week(100.0), 1);
    let (mut d, _t, server) = world("slow", "ask", [full, week(100.0), week(100.0)]);
    meets_the_limit(&mut d, "s1");
    server.lock().unwrap().slow = 2;
    asks(&mut d, "perso", None, "person").unwrap();
    ends(&mut d);
    for _ in 0..2 {
        d.read_at.remove("perso");
        d.read_account("perso");
        assert_eq!(percent(&d, "perso"), 0.0);
        assert!(d.retry_at.contains_key("perso"), "read again soon");
    }
    d.read_at.remove("perso");
    d.read_account("perso");
    assert_eq!(percent(&d, "perso"), 0.0);
    goes_on(&mut d, "s1");
}

/// Nobody left, and the setting on « when I ask »: the notice has the button that uses the reset. A click
/// hours later, once the account has room again, uses nothing and says so.
#[test]
fn the_notice_has_the_button_that_uses_the_reset() {
    let pro = with_weekly(week(100.0), 1);
    let (mut d, _t, server) = world("notice", "ask", [week(100.0), pro, week(100.0)]);
    d.review();
    let shown = std::mem::take(&mut *d.told.borrow_mut());
    let [n] = &shown[..] else { panic!("{shown:?}") };
    assert!(
        n.body.contains("Offered reset: pro@example.com (ends: "),
        "{n:?}"
    );
    assert!(!n.body.contains("/limit-reset") && n.for_you, "{n:?}");
    assert_eq!(n.action.as_deref(), Some("Use the reset"));
    let first = asks(&mut d, "pro", Some("weekly"), "notice").unwrap();
    assert_eq!(first["started"], true);
    ends(&mut d);
    assert_eq!(heard(&server), ["pro"]);
    // They are not in the window: a notice says how it went.
    let said = told(&d);
    assert!(
        said.iter()
            .any(|s| s.starts_with("Claude Bascule · reset used on pro@example.com: Back to 0 %")),
        "{said:?}"
    );
    let late = with_weekly(week(3.0), 1);
    d.accounts.get_mut("pro").unwrap().usage = Some(late);
    let r = asks(&mut d, "pro", Some("weekly"), "notice").unwrap();
    assert_eq!(r["started"], false);
    let said = told(&d);
    assert!(
        said.iter()
            .any(|s| s
                .contains("the reset of pro@example.com was not used: The account has room again")),
        "{said:?}"
    );
    assert_eq!(heard(&server).len(), 1);
}

/// The question about an offered reset is on the screen for as long as a click on it would help, and no
/// longer; one that an older version put, whose subject is not known, too.
#[test]
fn a_question_about_a_reset_goes_with_its_reason() {
    type Later = (&'static str, fn(&mut Daemon));
    fn has(d: &mut Daemon, name: &str, u: Usage) {
        d.accounts.get_mut(name).unwrap().usage = Some(u);
    }
    let over: &[Later] = &[
        ("used by hand", |d| has(d, "pro", with_weekly(week(0.0), 0))),
        ("the limit has passed", |d| {
            has(d, "pro", with_weekly(week(0.0), 1))
        }),
        ("lost", |d| has(d, "pro", week(100.0))),
        ("another has room", |d| has(d, "third", week(5.0))),
        ("used by itself now", |d| {
            d.settings.use_resets = "none_left".into()
        }),
    ];
    for (i, percent) in [100.0, 97.0].into_iter().enumerate() {
        for (j, (what, later)) in over.iter().enumerate() {
            let pro = with_weekly(week(100.0), 1);
            let all = [week(percent), pro, week(100.0)];
            let (mut d, _t, _server) = world(&format!("goes-{i}-{j}"), "ask", all);
            d.review();
            assert_eq!(told(&d).len(), 1, "{what}, {percent} %");
            let old = crate::question::Open {
                file: d.paths.state.join("question-1.json"),
                asks: None,
            };
            d.questions.lock().unwrap().push(old.into());
            d.renew_drive_at(now_ms());
            d.review();
            assert_eq!(on_screen(&mut d), 2, "it stands: {what}, {percent} %");
            later(&mut d);
            // It may have moved the sessions: that is looked at again a moment later.
            at_once(|| (d.review(), d.review()));
            assert_eq!(on_screen(&mut d), 0, "{what}, {percent} %");
        }
    }
}

/// With a reset used by itself, the notice says so and has no button.
#[test]
fn a_notice_does_not_ask_for_what_is_done_by_itself() {
    let pro = with_weekly(week(100.0), 1);
    let (mut d, _t, server) = world("alone", "none_left", [week(97.0), pro, week(100.0)]);
    d.review();
    let shown = std::mem::take(&mut *d.told.borrow_mut());
    let [n] = &shown[..] else { panic!("{shown:?}") };
    assert!(
        n.body
            .contains("Claude Bascule uses it by itself when your sessions need it."),
        "{n:?}"
    );
    assert_ne!(n.action.as_deref(), Some("Use the reset"));
    assert!(!n.for_you, "news, not something to do: {n:?}");
    assert!(heard(&server).is_empty());
    // Everybody is out, and one is back in a quarter of an hour: that is waited for, and nothing is asked.
    let mut soon = week(100.0);
    soon.windows[1].resets_at = Some(iso(now_ms() + HOUR / 4));
    d.accounts.get_mut("perso").unwrap().usage = Some(soon);
    d.review();
    let said = told(&d);
    assert!(
        said.iter()
            .any(|s| s.contains("no account left") && !s.contains("Offered reset")),
        "{said:?}"
    );
    assert!(heard(&server).is_empty() && d.claims.kept.now.is_none());
}

#[test]
fn what_cannot_be_asked_for_is_refused_with_its_reason() {
    let (mut d, _t, server) = world(
        "refused",
        "ask",
        [with_weekly(week(100.0), 0), week(5.0), week(5.0)],
    );
    let ask = |d: &mut Daemon, account: &str, grant| asks(d, account, grant, "person").unwrap_err();
    assert_eq!(ask(&mut d, "perso", Some("weekly")), "reset: used");
    assert_eq!(ask(&mut d, "perso", Some("another")), "reset: gone");
    assert_eq!(ask(&mut d, "perso", None), "reset: gone");
    assert_eq!(ask(&mut d, "pro", None), "reset: gone");
    assert_eq!(ask(&mut d, "nobody", None), "unknown account 'nobody'");
    d.accounts.get_mut("third").unwrap().usage = None;
    assert!(ask(&mut d, "third", None).contains("not known yet"));
    d.accounts.get_mut("pro").unwrap().usage = Some(with_weekly(week(100.0), 1));
    d.updates.lock().unwrap().installing = Some("9.9.9".into());
    assert!(ask(&mut d, "pro", None).contains("an update is being installed"));
    d.updates.lock().unwrap().installing = None;
    // Anthropic refuses to be read for a while: nothing can be checked.
    let later = Instant::now() + Duration::from_secs(600);
    d.backoff.insert("pro".into(), later);
    assert_eq!(ask(&mut d, "pro", None), "reset: unread");
    d.backoff.clear();
    d.observe_only = true;
    assert!(ask(&mut d, "pro", None).contains("it only observes"));
    assert!(heard(&server).is_empty() && d.claims.kept.now.is_none());
}

/// Nothing goes when it cannot be written down first; an update waits for what is under way.
#[test]
fn what_is_asked_is_on_the_disk_before_it_goes() {
    let full = with_weekly(week(100.0), 1);
    let (mut d, _t, server) = world("disk", "ask", [full, week(5.0), week(5.0)]);
    let file = d.paths.state.join("resets.json");
    let kept = move || std::fs::read_to_string(&file).unwrap_or_default();
    let (seen, at) = (Arc::new(Mutex::new(String::new())), kept.clone());
    let (into, claims) = (seen.clone(), server.clone());
    d.hands.claim = Arc::new(move |_, _, c| {
        *into.lock().unwrap() = at();
        claims.lock().unwrap().claim(c)
    });
    asks(&mut d, "perso", None, "person").unwrap();
    assert!(
        kept().contains("\"sent\": 0") || kept().contains("\"sent\":0"),
        "{}",
        kept()
    );
    assert_eq!(d.update_blocker(), Some("reset"));
    ends(&mut d);
    let (id, seen) = (
        server.lock().unwrap().heard[0].1.clone(),
        seen.lock().unwrap().clone(),
    );
    let v: Value = serde_json::from_str(&seen).unwrap();
    assert_eq!(
        (&v["now"]["request"], &v["now"]["sent"]),
        (&json!(id), &json!(1))
    );
    assert_eq!(d.update_blocker(), None);
    assert!(!kept().contains(&id), "over: nothing of it is kept");
}

/// The setting on « when I ask », whatever happens: no request ever leaves by itself.
#[test]
fn nothing_is_used_by_itself_unless_asked_for() {
    let all = || with_weekly(week(100.0), 3);
    let (mut d, _t, server) = world("never", "ask", [all(), all(), all()]);
    meets_the_limit(&mut d, "s1");
    turns(&mut d);
    for (name, percent) in [("perso", 98.0), ("pro", 85.0), ("third", 100.0)] {
        let mut u = with_weekly(week(percent), 1);
        u.resets.as_mut().unwrap().grants[0].ends_at = Some(iso(now_ms() + HOUR));
        d.accounts.get_mut(name).unwrap().usage = Some(u);
        turns(&mut d);
    }
    let to = ["perso", "pro"][usize::from(d.active().as_deref() == Some("perso"))];
    d.do_switch(to, "manual", true).unwrap();
    turns(&mut d);
    assert!(heard(&server).is_empty() && d.claims.kept.now.is_none());
    // The same, with the setting: the one about to be lost goes first.
    d.settings.use_resets = "none_left".into();
    turns(&mut d);
    ends(&mut d);
    assert!(!heard(&server).is_empty());
}

/// The account a limit goes to is being renewed, and that lasts. It has room: another one whose numbers
/// were old, that is out of the session's model, or that cannot be taken is no reason to give it up. No
/// reset goes, nobody hears that no account is left, and the session goes on there once it can.
#[test]
fn nothing_is_given_up_while_the_account_waited_for_has_room() {
    let model = |week: f64, fable: f64| {
        let all = [("five_hour", 5.0, 3 * HOUR), ("seven_day", week, 3 * DAY)];
        windows(&[&all[..], &[("model:Fable", fable, 3 * DAY)]].concat())
    };
    for (mode, case) in ["none_left", "ask", "never"]
        .iter()
        .flat_map(|m| ["old", "model", "refused"].map(|c| (*m, c)))
    {
        let third = if case == "model" { 100.0 } else { 5.0 };
        let all = [
            with_weekly(model(100.0, 20.0), 1),
            model(5.0, 5.0),
            model(50.0, third),
        ];
        let (mut d, _t, server) = world(&format!("waited-{mode}-{case}"), mode, all);
        let said = json!({"message": {"model": "claude-fable-5-2", "content": []}});
        writes(&d, "c-51", &[row("assistant", now_ms() - 5_000, said)]);
        match case {
            // Another computer used it up since it was read.
            "old" => {
                let u = d.accounts.get_mut("third").unwrap().usage.as_mut().unwrap();
                u.fetched_at -= 9 * 60_000;
                let mut s = server.lock().unwrap();
                s.usage.insert("third".into(), model(100.0, 5.0));
            }
            "refused" => {
                let object = json!({"emailAddress": "somebody@example.com"});
                let slot = d.paths.account_slot("third");
                slot.set_account(Some(&object)).unwrap();
            }
            _ => {}
        }
        let lock = renews(&d, "pro");
        at_once(|| meets_the_limit(&mut d, "51"));
        for secs in [11, 21, 101] {
            waited(&mut d, secs);
            turns(&mut d);
            assert_eq!(d.switching_to(), Some("pro"), "{mode}, {case}, {secs}");
            assert_eq!(d.active().as_deref(), Some("perso"));
        }
        std::fs::remove_dir(&lock).unwrap();
        d.held_switch_tick();
        assert_eq!(d.active().as_deref(), Some("pro"), "{mode}, {case}");
        assert!(heard(&server).is_empty(), "{mode}, {case}");
        let said = told(&d);
        let left = |t: &&String| t.contains("no account left");
        assert_eq!(said.iter().find(left), None, "{mode}, {case}");
    }
}

/// The switch began before the limit, at the threshold: once a limit stopped a session, it waits as one
/// for a limit does.
#[test]
fn a_switch_begun_before_the_limit_does_not_hold_the_sessions_it_stops() {
    let all = [week(97.0), week(5.0), week(50.0)];
    let (mut d, _t, server) = world("begun-before", "never", all);
    renews(&d, "pro");
    stands(&d, "51", json!({"status": "busy"}));
    d.mod_tick();
    at_once(|| d.review());
    waited(&mut d, 11);
    assert_eq!(d.switching_to(), Some("pro"), "nobody waits for it yet");
    let perso = || "perso".to_string();
    server.lock().unwrap().usage.insert(perso(), week(100.0));
    assert_eq!(meets_the_limit(&mut d, "51")["reason"], "switching");
    waited(&mut d, 11);
    assert_eq!(d.active().as_deref(), Some("third"));
}

/// The reset offered to the account in use is used at its limit: the request that was refused waits for that, and goes
/// again on the same account.
#[test]
fn a_refused_request_waits_for_the_reset() {
    let (mut d, _t, server) = world(
        "held",
        "at_limit",
        [with_weekly(week(100.0), 1), week(20.0), week(30.0)],
    );
    stands(&d, "s1", json!({"status": "busy", "turn_end": null}));
    turn(&mut d);
    let (reply, answer) = std::sync::mpsc::channel();
    let ends = now_ms() + 3 * DAY;
    let step = crate::claude_mod::Step {
        agent: false,
        sent_ms: now_ms(),
        tries: 0,
        by: LastTurn::limit(Some("seven_day".into()), Some(ends), now_ms()),
        stale: false,
        retried: false,
    };
    d.handle(Cmd::ModStep {
        session: "s1".into(),
        step,
        reply,
    });
    d.steps_tick();
    assert!(answer.try_recv().is_err(), "not before it is used");
    let mut said = None;
    let until = Instant::now() + Duration::from_secs(20);
    while said.is_none() && Instant::now() < until {
        d.accounts_tick();
        d.steps_tick();
        said = answer.try_recv().ok();
        std::thread::sleep(Duration::from_millis(5));
    }
    let said = said.unwrap().unwrap();
    assert_eq!(said, json!({"again": true, "message": null}), "no switch");
    assert_eq!(d.active().as_deref(), Some("perso"));
    assert_eq!(server.lock().unwrap().left("perso"), 0);
}
