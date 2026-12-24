//! Quota reads: when they are made, and what an answer, or its lack, changes.

use super::rules::{three, told, windows, works};
use super::*;
use crate::daemon::reads::{Job, Read};
use std::sync::atomic::{AtomicUsize, Ordering};

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;

/// Anthropic's answer to every read: numbers, or an error.
fn answers(d: &mut Daemon, f: impl Fn(&str) -> Result<Usage, String> + Send + Sync + 'static) {
    d.reader.source.fetch = Arc::new(move |token, _| f(token).map_err(|e| anyhow::anyhow!(e)));
}

/// `name` is read at the next turn, whatever was read or refused before.
fn due(d: &mut Daemon, name: &str) {
    d.read_at.remove(name);
    d.backoff.remove(name);
}

/// Its regular read, made and taken.
fn read_now(d: &mut Daemon, name: &str) {
    due(d, name);
    d.retry_at.remove(name);
    assert!(d.read_due(false).iter().any(|n| n == name));
    read_all(d);
}

fn sign_in(d: &mut Daemon, name: &str, token: Option<Value>) {
    let slot = d.paths.account_slot(name);
    slot.set_oauth(token.as_ref()).unwrap();
    d.handle(Cmd::Restate);
}

#[test]
fn a_dead_network_never_holds_the_loop() {
    let (mut d, _t) = daemon("reads-slow", false);
    let gate = Arc::new(Mutex::new(()));
    let closed = gate.lock().unwrap();
    let g = gate.clone();
    answers(&mut d, move |_| {
        drop(g.lock());
        Err("usage: request failed: timed out".into())
    });
    for n in ["perso", "pro"] {
        due(&mut d, n);
    }
    let start = Instant::now();
    for _ in 0..3 {
        d.accounts_tick();
    }
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
    assert!(!d.reader.is_quiet());
    drop(closed);
    read_all(&mut d);
    // The last good numbers stay, and it is tried again soon, then later.
    assert!(d.usage_of("pro").is_some());
    assert_eq!(d.failures["pro"], 1);
    let wait = |d: &Daemon| d.retry_at["pro"].saturating_duration_since(Instant::now());
    assert!(wait(&d) <= Duration::from_secs(30));
    for _ in 0..6 {
        read_now(&mut d, "pro");
    }
    assert!(wait(&d) > Duration::from_secs(280), "{:?}", wait(&d));
}

/// A pause belongs to the token that earned it: an account signed in again is read at once, and an
/// hour is the longest one, whatever the answer asks.
#[test]
fn a_new_sign_in_is_read_without_waiting_for_the_old_tokens_pause() {
    let (mut d, _t) = daemon("reads-pause", false);
    answers(
        &mut d,
        |_| Err("usage: HTTP 429, retry after 86400s".into()),
    );
    read_now(&mut d, "pro");
    assert!(d.read_held("pro"));
    let left = d.backoff["pro"].saturating_duration_since(Instant::now());
    assert!(left <= Duration::from_secs(3600), "{left:?}");
    sign_in(&mut d, "pro", None);
    assert!(d.usage_of("pro").is_none());
    sign_in(&mut d, "pro", Some(oauth("RT-pro-new")));
    assert!(!d.read_held("pro"));
    answers(&mut d, |token| {
        assert_eq!(token, "A-RT-pro-new");
        Ok(windows(&[("seven_day", 3.0, DAY)]))
    });
    d.backoff
        .insert("perso".into(), Instant::now() + Duration::from_secs(3600));
    d.accounts_tick();
    read_all(&mut d);
    assert_eq!(d.usage_of("pro").unwrap().windows[0].percent, 3.0);
    assert!(!d.backoff.contains_key("pro"));
}

/// Every account's regular read, one after the other.
fn round(d: &mut Daemon) {
    for n in ["perso", "pro"] {
        read_now(d, n);
        std::thread::sleep(Duration::from_millis(2));
    }
    d.tell_unread();
}

/// The tokens Claude Code was asked to renew, which gives this one.
fn renewals(d: &mut Daemon, gives: Option<&'static str>) -> Arc<Mutex<Vec<String>>> {
    let runs: Arc<Mutex<Vec<String>>> = Default::default();
    let r = runs.clone();
    d.reader.source.renew = Arc::new(move |slot, _| {
        let old = slot.oauth()?.unwrap();
        r.lock()
            .unwrap()
            .push(old["refreshToken"].as_str().unwrap().into());
        slot.set_oauth(gives.map(oauth).as_ref().or(Some(&old)))
    });
    runs
}

const REFUSED: &str = "usage: refused (HTTP 401)";

fn good() -> Usage {
    windows(&[("seven_day", 12.0, DAY)])
}

/// Anthropic refuses the token though its own date is far, and once more at the next read, while it
/// takes the others: Claude Code renews it, once. In its own place too, where no session may work.
#[test]
fn a_token_refused_twice_is_renewed_and_its_account_read_again() {
    for (name, before) in [("pro", "RT-pro"), ("perso", "RT-perso")] {
        let (mut d, _t) = daemon(&format!("reads-401-{name}"), false);
        let runs = renewals(&mut d, Some("RT-new"));
        let old = format!("A-{before}");
        answers(&mut d, move |token| match token {
            t if t == old => Err(REFUSED.into()),
            _ => Ok(good()),
        });
        round(&mut d);
        assert!(runs.lock().unwrap().is_empty(), "a refusal can pass");
        round(&mut d);
        assert_eq!(*runs.lock().unwrap(), [before]);
        assert_eq!(d.usage_of(name).unwrap().windows[0].percent, 12.0);
        assert_eq!(d.accounts[name].usage_error, None);
        assert!(d.failures.is_empty() && d.retry_at.is_empty());
    }
}

/// Anthropic refuses everybody for a while (its own trouble), which does not begin nor end for every
/// account at the same moment, and some reads fail another way: no sign-in is put at risk by a renewal,
/// nobody is asked to sign in again, and the accounts stay good to go to.
#[test]
fn an_incident_of_anthropics_condemns_no_sign_in() {
    for in_use in [REFUSED, "usage: HTTP 503", "refresh: it did not"] {
        let (mut d, _t) = daemon("reads-incident", false);
        let runs = renewals(&mut d, None);
        answers(&mut d, |_| Ok(good()));
        round(&mut d);
        answers(&mut d, move |token| match token {
            "A-RT-perso" => Err(in_use.into()),
            _ => Err(REFUSED.into()),
        });
        read_now(&mut d, "perso");
        read_now(&mut d, "perso");
        for _ in 0..3 {
            round(&mut d);
        }
        assert!(d.candidate("pro", false).available, "{in_use}");
        // It is over: the account in use is read first.
        answers(&mut d, |_| Ok(good()));
        std::thread::sleep(Duration::from_millis(2));
        read_now(&mut d, "perso");
        d.tell_unread();
        assert!(
            !d.is_refused("pro") && d.told.borrow().is_empty(),
            "{in_use}"
        );
        assert!(runs.lock().unwrap().is_empty(), "{in_use}");
    }
}

/// The network goes just before the renewal: nothing was tried, and it is at the next read.
#[test]
fn a_renewal_without_a_network_is_still_owed() {
    let (mut d, _t) = daemon("reads-owed", false);
    let runs = Arc::new(AtomicUsize::new(0));
    let r = runs.clone();
    d.reader.source.renew = Arc::new(move |_, _| {
        r.fetch_add(1, Ordering::SeqCst);
        Err(anyhow::anyhow!("network: Anthropic does not answer"))
    });
    answers(&mut d, |token| match token {
        "A-RT-pro" => Err(REFUSED.into()),
        _ => Ok(good()),
    });
    for _ in 0..3 {
        round(&mut d);
    }
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    assert!(!d.is_refused("pro") && d.told.borrow().is_empty());
}

/// The account in use is refused for good: no session works there, Claude Code goes to another one.
#[test]
fn a_refused_account_in_use_is_left() {
    let (mut d, _t) = daemon("reads-in-use", false);
    renewals(&mut d, Some("RT-perso-2"));
    answers(&mut d, |token| match token {
        t if t.starts_with("A-RT-perso") => Err(REFUSED.into()),
        _ => Ok(good()),
    });
    for _ in 0..4 {
        round(&mut d);
    }
    assert!(d.is_refused("perso") && d.told.borrow().is_empty());
    d.review();
    assert_eq!(d.active().as_deref(), Some("pro"));
    let switch = events_of(&d, "switch").pop().unwrap();
    assert_eq!(switch["data"]["reason"], "signed_out: refused");
}

/// The new token is refused too, or no new one comes: once is enough, and it is the account's fault.
#[test]
fn an_account_refused_after_its_renewal_is_left_out_and_said() {
    for gives in [None, Some("RT-pro-2")] {
        let (mut d, _t) = daemon("reads-refused", false);
        let runs = renewals(&mut d, gives);
        answers(&mut d, |token| match token {
            t if t.starts_with("A-RT-pro") => Err(REFUSED.into()),
            _ => Ok(windows(&[("five_hour", 100.0, HOUR)])),
        });
        round(&mut d);
        assert!(d.candidate("pro", false).available, "once is not enough");
        assert!(
            d.retry_at.is_empty(),
            "not again before the next regular read"
        );
        for _ in 0..4 {
            round(&mut d);
        }
        // The other one's reads go on: it stays so.
        read_now(&mut d, "perso");
        assert_eq!(*runs.lock().unwrap(), ["RT-pro"]);
        assert!(!d.candidate("pro", false).available);
        assert_eq!(published(&d, "pro")["refused"], true);
        assert_eq!(events_of(&d, "usage.unreadable").len(), 1);
        // Its sign-in is asked for as one that ended, not a second time by the reads.
        let ended = d.standing("pro", now_ms()).unwrap().ended;
        assert_eq!((ended, told(&d).len()), (Some("refused"), 0));
        // The account in use is at its wall: not there.
        d.review();
        assert_eq!(d.active().as_deref(), Some("perso"));
        // Signed in again.
        answers(&mut d, |_| Ok(windows(&[("seven_day", 1.0, DAY)])));
        sign_in(&mut d, "pro", Some(oauth("RT-pro-new")));
        read_now(&mut d, "pro");
        assert_eq!(events_of(&d, "usage.readable").len(), 1);
        assert!(d.candidate("pro", false).available);
    }
}

/// It is asked for once: not again after a sleep, nor by the service an update starts.
#[test]
fn a_refused_sign_in_is_asked_for_once() {
    let refuses = |d: &mut Daemon| {
        renewals(d, None);
        answers(d, |token| match token {
            t if t.starts_with("A-RT-pro") => Err(REFUSED.into()),
            _ => Ok(good()),
        });
        for _ in 0..4 {
            round(d);
            // Somebody is at the computer.
            let now = now_ms();
            *d.here.lock().unwrap() = Some((now, true));
            d.renew_drive_at(now);
        }
        told(d).len()
    };
    let (mut d, _t) = daemon("reads-said", false);
    assert_eq!(refuses(&mut d), 1);
    let asked = d.kept.asked.clone().unwrap();
    assert_eq!(asked.accounts, ["pro"]);
    d.ticked_ms = now_ms() - 7 * HOUR;
    d.mod_tick();
    d.tell_unread();
    assert_eq!(refuses(&mut d), 1, "{:?}", told(&d));
    let mut d = restarted(d);
    // It has read nobody yet.
    d.read_at.clear();
    d.start_accounts();
    d.tell_unread();
    assert_eq!(refuses(&mut d), 0, "{:?}", told(&d));
    sign_in(&mut d, "pro", None);
    sign_in(&mut d, "pro", Some(oauth("RT-pro-new")));
    assert_eq!(refuses(&mut d), 1);
}

/// Claude Code goes to an account while it is read: where it was before says nothing any more.
#[test]
fn a_read_under_way_does_not_put_an_account_back() {
    let (mut d, _t) = daemon("reads-moved", false);
    d.backoff.clear();
    d.reader.how = Arc::new(|job: &Job| {
        job.renewing(false);
        let before = Read::made(job, Ok(windows(&[("seven_day", 12.0, DAY)])));
        std::thread::sleep(Duration::from_millis(300));
        before
    });
    d.reader.patience = Duration::from_millis(100);
    d.read_account("pro");
    d.do_switch("pro", "manual", true).unwrap();
    read_all(&mut d);
    assert_eq!(d.usage_of("pro").unwrap().windows[0].percent, 12.0);
    assert_eq!(d.accounts["pro"].state.place, Where::Active);
}

/// Somebody signs in to another account in Claude Code, and back at once: between two looks of the
/// service, which notices neither. A read that looked in between found the first account signed out: that
/// is over, and Claude Code stays on it.
#[test]
fn a_read_of_a_moment_ago_does_not_leave_the_account_signed_in_again() {
    let (mut d, _t) = daemon("reads-again", false);
    d.backoff.clear();
    d.accounts.get_mut("perso").unwrap().usage = Some(good());
    let (main, first) = (d.paths.main.clone(), d.paths.main.oauth().unwrap());
    let second = d.paths.account_slot("pro").oauth().unwrap();
    d.reader.how = Arc::new(move |job: &Job| {
        job.renewing(false);
        if job.name() != "perso" {
            return Read::made(job, Ok(good()));
        }
        main.set_oauth(second.as_ref()).unwrap();
        let between = Read::made(job, Err("signed out".into()));
        main.set_oauth(first.as_ref()).unwrap();
        between
    });
    d.read_account("perso");
    read_all(&mut d);
    assert_eq!(d.accounts["perso"].state.place, Where::Active);
    d.review();
    let switches = events_of(&d, "switch");
    assert!(switches.is_empty(), "{switches:?}");
    assert_eq!(d.active().as_deref(), Some("perso"));
}

/// A limit is reported in the second where a read of the account has ended and the service has not taken it
/// yet. Its numbers are of a moment before the limit: they are no answer, and no reason to do without one.
#[test]
fn a_read_that_has_just_ended_does_not_stand_for_the_one_a_limit_needs() {
    let (mut d, _t) = daemon("reads-ended", false);
    d.backoff.clear();
    d.accounts.get_mut("perso").unwrap().usage = Some(good());
    let (made, go) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (count, may) = (made.clone(), go.clone());
    d.reader.how = Arc::new(move |job: &Job| {
        job.renewing(false);
        while may.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(Duration::from_millis(2));
        }
        let read = Read::made(job, Ok(good()));
        let own = usize::from(job.name() == "perso");
        count.fetch_add(own, Ordering::SeqCst);
        read
    });
    d.read_at.clear();
    let _ = d.read_due(true);
    d.take_reads();
    assert!(d.reader.reading("perso"));
    go.store(1, Ordering::SeqCst);
    while made.load(Ordering::SeqCst) == 0 {
        std::thread::sleep(Duration::from_millis(2));
    }
    std::thread::sleep(Duration::from_millis(30));
    let reset = Some(now_ms() + 3_600_000);
    let claim = Some("five_hour".to_string());
    let r = d.limit_report("proxy", claim, reset, Some(now_ms()));
    let r = r.unwrap();
    assert_eq!(r["reason"], "room", "{r}");
    assert_eq!(made.load(Ordering::SeqCst), 2, "read again for the limit");
    assert!(d.exhausted.is_empty(), "{:?}", d.exhausted.keys());
}

/// With nobody free, the resting accounts are read as often as the one in use.
#[test]
fn while_everybody_waits_the_resting_accounts_are_read_more_often() {
    let (mut d, _t) = daemon("reads-stuck", false);
    d.backoff.clear();
    for v in d.accounts.values_mut() {
        v.usage = Some(windows(&[("seven_day", 100.0, DAY)]));
    }
    let ago = |d: &mut Daemon| {
        let six = Instant::now().checked_sub(Duration::from_secs(360));
        d.read_at.insert("pro".into(), six.unwrap());
        let asked = d.read_due(false);
        read_all(d);
        asked.contains(&"pro".to_string())
    };
    assert!(!ago(&mut d));
    d.review();
    assert!(ago(&mut d));
}

/// A filter, a proxy, a changed answer: neither a sign-in to do again nor an account nobody uses.
#[test]
fn what_is_no_answer_changes_no_number() {
    let (mut d, _t) = daemon("reads-blocked", false);
    for (error, kind) in [
        ("usage: blocked (HTTP 403)", "blocked"),
        (
            "usage: unknown answer (none of the fields this version reads)",
            "unknown_answer",
        ),
    ] {
        answers(&mut d, move |_| Err(error.into()));
        for _ in 0..3 {
            read_now(&mut d, "pro");
            d.tell_unread();
        }
        let error = d.accounts["pro"].usage_error.clone().unwrap();
        assert_eq!(crate::usage::error_kind(&error), kind);
        assert!(d.candidate("pro", false).available);
        assert_eq!(d.usage_of("pro").unwrap().windows.len(), 2);
        assert!(d.told.borrow().is_empty(), "{:?}", told(&d));
    }
    // `claude` is not on the service's PATH: said at once, once.
    d.reader.source.token = Arc::new(|_, _, _| anyhow::bail!("run claude mcp list: not found"));
    for _ in 0..2 {
        read_now(&mut d, "pro");
        d.tell_unread();
    }
    let said = told(&d);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("Claude Code not found"), "{said:?}");
}

#[test]
fn a_network_away_for_a_moment_is_not_worth_a_line() {
    let (mut d, _t) = daemon("reads-hiccup", false);
    answers(&mut d, |_| Err("usage: request failed: x".into()));
    read_now(&mut d, "pro");
    let back = |d: &mut Daemon| {
        answers(d, |_| Ok(windows(&[("seven_day", 1.0, DAY)])));
        read_now(d, "pro");
    };
    back(&mut d);
    assert!(d.events.is_empty(), "{:?}", d.events);
    answers(&mut d, |_| Err("usage: request failed: x".into()));
    read_now(&mut d, "pro");
    d.reader.unread.get_mut("pro").unwrap().since_ms -= 10 * 60_000;
    read_now(&mut d, "pro");
    back(&mut d);
    let kinds: Vec<&str> = d.events.iter().filter_map(|e| e["kind"].as_str()).collect();
    assert_eq!(kinds, ["usage.unreadable", "usage.readable"]);
}

#[test]
fn quotas_unread_for_long_are_said_when_it_matters() {
    let (mut d, _t) = three(
        "unread-long",
        windows(&[("seven_day", 10.0, DAY)]),
        windows(&[("seven_day", 10.0, DAY)]),
        windows(&[("seven_day", 10.0, DAY)]),
    );
    answers(&mut d, |_| Err("usage: HTTP 503".into()));
    for n in ["perso", "pro", "third"] {
        read_now(&mut d, n);
    }
    let since = |d: &mut Daemon, ms: i64| {
        for u in d.reader.unread.values_mut() {
            u.since_ms = now_ms() - ms;
        }
        d.tell_unread();
    };
    since(&mut d, 2 * HOUR);
    assert!(d.told.borrow().is_empty(), "nobody works");
    hello(&d, "s1", true);
    works(&d, "s1");
    d.mod_tick();
    since(&mut d, 2 * HOUR);
    since(&mut d, 3 * HOUR);
    assert_eq!(d.told.borrow().len(), 1, "{:?}", told(&d));
    assert!(told(&d)[0].contains("quotas of perso@example.com unknown"));
    // One of the resting accounts is read well.
    let third = d.reader.unread.remove("third").unwrap();
    since(&mut d, 7 * HOUR);
    assert_eq!(d.told.borrow().len(), 1, "{:?}", told(&d));
    d.reader.unread.insert("third".into(), third);
    since(&mut d, 7 * HOUR);
    since(&mut d, 8 * HOUR);
    assert_eq!(d.told.borrow().len(), 2, "{:?}", told(&d));
    assert!(told(&d)[1].contains("quotas not read"));
    // The computer slept: a read that failed as it fell asleep did not fail for all that time.
    d.ticked_ms = now_ms() - 7 * HOUR;
    d.mod_tick();
    assert!(d.reader.unread.is_empty());
    // It is still not read, and that was said.
    d.tell_unread();
    read_now(&mut d, "perso");
    since(&mut d, 2 * HOUR);
    assert_eq!(d.told.borrow().len(), 2, "{:?}", told(&d));
}

/// The usage API answers nothing since the service started (an update restarts it): where each
/// account stands and its last numbers are there before any read.
#[test]
fn a_service_that_starts_knows_the_last_numbers() {
    let (mut d, _t) = daemon("reads-start", false);
    d.publish_last();
    d.accounts.clear();
    d.start_accounts();
    d.publish();
    let state = d.shared.lock().unwrap().clone();
    let places: Vec<&str> = state["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|a| a["place"].as_str())
        .collect();
    assert_eq!(places, ["active", "resting"]);
    assert_eq!(d.usage_of("pro").unwrap().windows.len(), 2);
    d.review();
    assert_eq!(d.active().as_deref(), Some("pro"), "chosen on them");
    // Nothing kept: an account never read is still a place to go, and that is said.
    let (mut d, _t) = daemon("reads-never", true);
    d.accounts.get_mut("pro").unwrap().usage = None;
    hello(&d, "s1", true);
    d.mod_tick();
    let r = limit(&mut d, "s1", now_ms());
    assert_eq!(r["to"], "pro", "{r}");
    assert_eq!(events_of(&d, "switch")[0]["data"]["numbers"], "none");
    assert!(told(&d)[0].contains("not known yet"), "{:?}", told(&d));
}

/// A window whose reset passed since the last read is empty, in the window and in the popup.
#[test]
fn a_window_whose_reset_has_passed_shows_0() {
    let (mut d, _t) = daemon("reads-passed", true);
    d.accounts.get_mut("pro").unwrap().usage = Some(windows(&[("five_hour", 100.0, -6 * HOUR)]));
    let w = published(&d, "pro")["usage"]["windows"][0].clone();
    assert_eq!(w["percent"], 0.0, "{w}");
    let state = d.shared.lock().unwrap().clone();
    let popup = crate::popup::view(&state);
    let pro = popup["accounts"].as_array().unwrap();
    let pro = pro.iter().find(|a| a["name"] == "pro").unwrap();
    assert_eq!(pro["windows"][0]["percent"], 0.0);
}

/// The nearer the active account is to its limit and the faster it fills, the sooner it is read.
#[test]
fn the_active_account_is_read_more_often_as_it_fills_up() {
    let (mut d, _t) = daemon("reads-pace", false);
    hello(&d, "s1", true);
    works(&d, "s1");
    d.mod_tick();
    let percent = Arc::new(Mutex::new((40.0, 0)));
    let p = percent.clone();
    let reset = now_ms() + 2 * HOUR;
    answers(&mut d, move |_| {
        let (five, age) = *p.lock().unwrap();
        let mut u = windows(&[("five_hour", five, 0), ("seven_day", 20.0, 3 * DAY)]);
        u.windows[0].resets_at = Some(
            chrono::DateTime::from_timestamp_millis(reset)
                .unwrap()
                .to_rfc3339(),
        );
        u.fetched_at -= age;
        Ok(u)
    });
    let mut read = |five: f64, minutes_ago: i64| {
        *percent.lock().unwrap() = (five, minutes_ago * 60_000);
        read_now(&mut d, "perso");
        d.active_every().as_secs()
    };
    assert_eq!(read(40.0, 10), 300);
    assert_eq!(read(41.0, 5), 300);
    // 9 points a minute: over the threshold in less than one.
    let at_87 = read(87.0, 0);
    assert!(at_87 < 60 * 2, "{at_87}");
    // Read once more a moment later (a switch looks at it): that changes nothing of what is known.
    assert_eq!(read(87.0, 0), at_87);
    let long_ago = |s: u64| Instant::now().checked_sub(Duration::from_secs(s)).unwrap();
    for (since, due) in [(at_87 - 10, false), (at_87 + 10, true)] {
        d.read_at.insert("perso".into(), long_ago(since));
        d.backoff
            .insert("pro".into(), Instant::now() + Duration::from_secs(99));
        assert_eq!(!d.read_due(false).is_empty(), due, "{since} s");
        read_all(&mut d);
    }
    // A model nobody works with fills no window worth a look.
    let fable = windows(&[("seven_day", 20.0, 3 * DAY), ("model:Fable", 94.9, 3 * DAY)]);
    answers(&mut d, move |_| Ok(fable.clone()));
    read_now(&mut d, "perso");
    assert_eq!(d.active_every().as_secs(), 300);
    // Close to its threshold it is read soon; not when the read fails, which more of them would not mend.
    answers(&mut d, |_| Ok(windows(&[("five_hour", 94.6, 3 * HOUR)])));
    read_now(&mut d, "perso");
    assert!(d.active_every().as_secs() <= 120);
    answers(&mut d, |_| Err("refresh: it did not".into()));
    read_now(&mut d, "perso");
    assert_eq!(d.active_every().as_secs(), 300);
    // Refused at that pace: back to the settings' own, for hours.
    answers(&mut d, |_| Err("usage: HTTP 429, retry after 0s".into()));
    read_now(&mut d, "perso");
    assert!(d.read_held("perso"));
    answers(&mut d, |_| Ok(windows(&[("five_hour", 94.6, 3 * HOUR)])));
    read_now(&mut d, "perso");
    assert_eq!(d.active_every().as_secs(), 300);
}

/// Time passes: what the service noted is that much older.
#[cfg(unix)]
fn passes(d: &mut Daemon, s: u64) {
    let (by, ms) = (Duration::from_secs(s), s as i64 * 1000);
    let back = |t: &mut Instant| *t = t.checked_sub(by).unwrap_or(*t);
    d.read_at.values_mut().for_each(back);
    d.retry_at.values_mut().for_each(back);
    d.backoff.values_mut().for_each(back);
    d.reader.slow_until.iter_mut().for_each(back);
    d.rules.looked.iter_mut().for_each(back);
    for u in d.accounts.values_mut().filter_map(|v| v.usage.as_mut()) {
        u.fetched_at -= ms;
    }
    d.waiting_return.iter_mut().for_each(|w| w.1 -= ms);
    d.last_switch.iter_mut().for_each(|s| s.at_ms -= ms);
}

/// An hour of each strange state that once asked Anthropic without end: nobody is in use, a switch is
/// held up, an incident refuses or fails everybody, Claude Code's file cannot be written.
#[cfg(unix)]
#[test]
fn no_strange_state_asks_again_and_again() {
    let full = || windows(&[("seven_day", 100.0, DAY)]);
    let near = || windows(&[("seven_day", 96.0, DAY)]);
    let roomy = || windows(&[("seven_day", 20.0, DAY)]);
    for state in ["nobody", "held", "refused", "down", "link"] {
        let (perso, others) = match state {
            "link" => (near(), roomy()),
            _ => (full(), full()),
        };
        let tag = format!("storm-{state}");
        let (mut d, _t) = three(&tag, perso.clone(), others.clone(), others.clone());
        d.backoff.clear();
        d.reader.apart = crate::daemon::reads::APART;
        let asked: Arc<Mutex<BTreeMap<String, u32>>> = Default::default();
        let n = asked.clone();
        d.reader.how = Arc::new(move |job: &Job| {
            *n.lock().unwrap().entry(job.name().into()).or_insert(0) += 1;
            Read::made(
                job,
                match (state, job.name()) {
                    ("refused", _) => Err(REFUSED.into()),
                    ("down", _) => Err("usage: HTTP 503".into()),
                    (_, "perso") => Ok(perso.clone()),
                    _ => Ok(others.clone()),
                },
            )
        });
        match state {
            "nobody" => {
                d.paths.main.set_oauth(None).unwrap();
                d.paths.main.set_account(None).unwrap();
            }
            "held" => {
                let why = crate::daemon::notices::Why::Return;
                d.hold_switch("pro", &why, false, "held");
            }
            "link" => {
                let conf = d.paths.main.conf.clone();
                std::fs::rename(&conf, conf.with_extension("real")).unwrap();
                std::os::unix::fs::symlink(conf.with_extension("real"), &conf).unwrap();
            }
            _ => {}
        }
        d.handle(Cmd::Restate);
        for _ in 0..360 {
            d.accounts_tick();
            read_all(&mut d);
            // The account waited for is due all along.
            d.waiting_return = Some(("pro".into(), now_ms() - 1));
            passes(&mut d, 10);
        }
        let asked = asked.lock().unwrap().clone();
        assert!(!asked.is_empty(), "{state}: nothing was read");
        // The one waited for once a minute, the others every five minutes at most.
        for (name, n) in &asked {
            let most = if name == "pro" { 62 } else { 16 };
            assert!(*n <= most, "{state}: {asked:?}");
        }
    }
}

/// A read made a moment ago is enough, but for another sign-in, or when the person asks.
#[test]
fn an_account_is_not_read_twice_in_a_row() {
    let (mut d, _t) = daemon("reads-apart", false);
    d.reader.apart = crate::daemon::reads::APART;
    let asked = Arc::new(AtomicUsize::new(0));
    let n = asked.clone();
    answers(&mut d, move |_| {
        n.fetch_add(1, Ordering::SeqCst);
        Ok(good())
    });
    due(&mut d, "pro");
    for _ in 0..5 {
        d.read_account("pro");
        d.read_due(false);
        read_all(&mut d);
    }
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    d.backoff.clear();
    d.read_due(true);
    read_all(&mut d);
    assert_eq!(
        asked.swap(1, Ordering::SeqCst),
        3,
        "each of the two once more"
    );
    sign_in(&mut d, "pro", None);
    sign_in(&mut d, "pro", Some(oauth("RT-pro-new")));
    d.read_account("pro");
    assert_eq!(asked.load(Ordering::SeqCst), 2);
}
