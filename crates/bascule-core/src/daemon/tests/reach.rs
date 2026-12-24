//! The browser can be reached: what the user is asked for, once, and « Restart Chrome ».

use super::*;

const MIN: i64 = 60_000;

struct Bench {
    d: Daemon,
    _t: Tmp,
    restarted: Arc<Mutex<Vec<Option<u32>>>>,
}

/// claude.ai's Connector is there, in a browser that is this very program, and a move of Claude in Chrome is
/// owed to `pro`.
fn bench(tag: &str) -> Bench {
    let (mut d, t) = daemon(tag, false);
    d.settings.cic_follow = true;
    d.settings.language = "en".into();
    let restarted = Arc::new(Mutex::new(vec![]));
    let b = restarted.clone();
    d.hands.restart = Arc::new(move |_, pid| {
        b.lock().unwrap().push(pid);
        Ok(())
    });
    Bench {
        d,
        _t: t,
        restarted,
    }
}

impl Bench {
    /// The service's turn at `now`, somebody being at the computer, or not.
    fn turn(&mut self, now: i64, here: bool, state: &str) -> Vec<String> {
        {
            let mut hub = self.d.web.lock().unwrap();
            hub.seen(now);
            hub.browser_pid = Some(std::process::id());
            hub.a11y_state = state.into();
            hub.cic_pending
                .get_or_insert_with(|| crate::cic::Pending::new("pro", now));
            hub.cic_hold = (state != "ready").then_some(crate::cic::Wait::Chrome);
        }
        *self.d.here.lock().unwrap() = Some((now, here));
        self.d.reach_ask(now);
        told(&self.d)
    }
}

#[test]
fn a_browser_that_must_start_again_is_said_once() {
    let mut b = bench("restart-asked");
    let now = now_ms();
    // It may still be joining the bus.
    assert!(b.turn(now, true, "restart").is_empty());
    // Nobody is there.
    assert!(b.turn(now + 2 * MIN, false, "restart").is_empty());
    let told = b.turn(now + 3 * MIN, true, "restart");
    assert_eq!(told.len(), 1);
    assert!(told[0].contains("has to start again once"), "{told:?}");
    assert!(b.turn(now + 4 * MIN, true, "restart").is_empty(), "once");
    // The next service, after an update, knows it.
    b.d.reach_kept = crate::daemon::reach::Kept::load(&b.d.paths);
    b.d.reach_since = None;
    for m in [10, 12, 24 * 60, 24 * 60 + 2] {
        assert!(b.turn(now + m * MIN, true, "restart").is_empty());
    }
    // Reached meanwhile: nothing is missing.
    assert!(b.turn(now + 30 * MIN, true, "ready").is_empty());
}

/// Another run of the browser off the bus: asked again the next day, then later and later, and at once
/// when it had worked in between.
#[test]
fn a_restart_that_does_not_help_is_asked_for_less_and_less() {
    let mut b = bench("restart-again");
    let now = now_ms();
    let day = 24 * 60;
    let asked = |b: &mut Bench, m: i64| {
        // This run is another one than the one asked about.
        if let Some(a) = b.d.reach_kept.asked.get_mut("restart") {
            a.about = "another".into();
        }
        // For a while.
        let run = crate::opener::run_of(std::process::id()).unwrap();
        b.d.reach_since = Some((format!("restart {run}"), 0));
        !b.turn(now + m * MIN, true, "restart").is_empty()
    };
    let days: Vec<i64> = (0..40).filter(|d| asked(&mut b, d * day)).collect();
    assert_eq!(days, [0, 1, 4, 12, 35]);
    b.d.web
        .lock()
        .unwrap()
        .notes
        .push_back(("cic.switched".into(), json!({"account": "pro"})));
    b.d.take_web_notes();
    assert!(asked(&mut b, 40 * day), "it had worked");
}

#[test]
fn what_is_missing_on_the_computer_is_named() {
    for (state, word) in [
        ("no_python", "python3"),
        ("no_gi", "python3-gi"),
        ("no_bus", "at-spi2-core"),
        ("no_answer", "Log out"),
    ] {
        let mut b = bench(state);
        let now = now_ms();
        b.turn(now, true, state);
        let told = b.turn(now + 4 * MIN, true, state);
        assert!(
            told.len() == 1 && told[0].contains(word),
            "{state}: {told:?}"
        );
        assert!(b.turn(now + 5 * MIN, true, state).is_empty());
        // An update restarts the service, which knows nothing of the desktop before its first look.
        b.d.reach_kept = crate::daemon::reach::Kept::load(&b.d.paths);
        b.turn(now + 6 * MIN, true, "");
        for m in [7, 8, 12] {
            assert!(b.turn(now + m * MIN, true, state).is_empty(), "{state}");
        }
    }
}

/// A computer that is busy does not answer at a look or two. Closing their session would end all they have open.
#[test]
fn nobody_is_asked_to_log_out_for_a_look_that_had_no_answer() {
    let mut b = bench("busy");
    let now = now_ms();
    for (m, state) in [
        (0, "ready"),
        (10, "no_answer"),
        (12, "no_answer"),
        (13, "ready"),
    ] {
        assert!(b.turn(now + m * MIN, true, state).is_empty());
    }
    // Nor is a package they had to install counted for it.
    for (m, state) in [(20, "no_gi"), (21, "no_answer"), (23, "no_answer")] {
        let told = b.turn(now + m * MIN, true, state);
        assert!(told.iter().all(|t| !t.contains("Log out")), "{told:?}");
    }
    let told = b.turn(now + 25 * MIN, true, "no_answer");
    assert!(told.len() == 1 && told[0].contains("Log out"), "{told:?}");
}

/// What an older version had put in their launchers goes at the first look, never again: they may want the same
/// since.
#[test]
fn the_launchers_are_taken_over_once() {
    let mut b = bench("took-over");
    b.d.observe_only = false;
    let look = |d: &mut Daemon| {
        d.reach_at = None;
        d.reach_tick();
        let end = Instant::now() + Duration::from_secs(20);
        while d.reach_busy.load(std::sync::atomic::Ordering::SeqCst) {
            assert!(Instant::now() < end, "it never ends");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let kept = |d: &Daemon| crate::daemon::took_over(&d.paths);
    look(&mut b.d);
    look(&mut b.d);
    assert!(kept(&b.d));
    // The next service does not.
    b.d.reach = Default::default();
    b.d.reach_kept = crate::daemon::reach::Kept::load(&b.d.paths);
    look(&mut b.d);
    look(&mut b.d);
    assert!(!b.d.reach.lock().unwrap().took_over);
    // One that only observes leaves them, whatever version comes next.
    let mut b = bench("took-over-observing");
    b.d.observe_only = true;
    look(&mut b.d);
    look(&mut b.d);
    assert!(!kept(&b.d));
}

#[test]
fn nothing_is_asked_when_nothing_waits_for_it() {
    let mut b = bench("idle");
    let now = now_ms();
    for m in [0, 2, 4] {
        b.turn(now + m * MIN, true, "ready");
        let mut hub = b.d.web.lock().unwrap();
        hub.a11y_state = "restart".into();
        hub.cic_pending = None;
        hub.cic_hold = None;
        drop(hub);
        b.d.reach_ask(now + m * MIN);
        assert!(told(&b.d).is_empty());
    }
}

#[test]
fn developer_mode_off_is_said_once_each_time() {
    let mut b = bench("developer");
    let now = now_ms();
    // Chrome stopped the Connector: it is not there.
    let away = |b: &mut Bench, m: i64| {
        let mut hub = b.d.web.lock().unwrap();
        hub.left();
        hub.developer_off = true;
        drop(hub);
        *b.d.here.lock().unwrap() = Some((now + m * MIN, true));
        b.d.reach_ask(now + m * MIN);
        told(&b.d)
    };
    assert!(away(&mut b, 0).is_empty());
    let told = away(&mut b, 2);
    assert!(
        told.len() == 1 && told[0].contains("chrome://extensions"),
        "{told:?}"
    );
    assert!(away(&mut b, 3).is_empty());
    // On again, then off another time.
    b.d.web.lock().unwrap().developer_off = false;
    b.turn(now + 4 * MIN, true, "ready");
    away(&mut b, 5);
    assert_eq!(away(&mut b, 7).len(), 1);
}

/// What only the Connector does is off: whether it runs is no concern of theirs.
#[test]
fn developer_mode_matters_to_who_uses_the_connector() {
    for (web, cic, renews) in [
        (false, false, false),
        (true, false, false),
        (false, false, true),
    ] {
        let mut b = bench("developer-needed");
        let s = &mut b.d.settings;
        (s.web_follow, s.cic_follow, s.auto_renew) = (web, cic, renews);
        let now = now_ms();
        let mut said = 0;
        for m in [0, 2] {
            b.d.web.lock().unwrap().developer_off = true;
            *b.d.here.lock().unwrap() = Some((now + m * MIN, true));
            b.d.reach_ask(now + m * MIN);
            said += told(&b.d).len();
        }
        assert_eq!(said, usize::from(web || cic || renews));
    }
}

/// On « Restart Chrome »: in the window, or in the notification about this run of it.
fn click_on(b: &mut Bench, run: Option<String>) -> Result<Value, String> {
    let (reply, answer) = std::sync::mpsc::channel();
    b.d.handle(Cmd::RestartBrowser { run, reply });
    answer.recv().unwrap()
}

fn click(b: &mut Bench) -> Result<Value, String> {
    click_on(b, None)
}

/// The notification stays on their screen: by the time they click, they may have started Chrome again themselves.
#[test]
fn a_late_click_closes_no_chrome_that_is_not_the_one_asked_about() {
    let me = crate::opener::run_of(std::process::id()).unwrap();
    let done = json!({"mode": "auto"});
    let mut b = bench("late-click");
    // It can be reached.
    b.turn(now_ms(), true, "ready");
    assert_eq!(click_on(&mut b, Some(me.clone())).unwrap(), done);
    assert_eq!(click(&mut b).unwrap(), done);
    // Another run of it cannot; the one asked about is over.
    b.turn(now_ms(), true, "restart");
    for run in ["4000000:1", "nobody"] {
        assert_eq!(click_on(&mut b, Some(run.into())).unwrap(), done);
    }
    // Or goes on, and the Connector is in another browser now.
    let mut other = std::process::Command::new(if cfg!(windows) { "ping" } else { "sleep" });
    let other = other.args(if cfg!(windows) {
        &["-n", "60", "127.0.0.1"][..]
    } else {
        &["60"]
    });
    let mut other = crate::platform::detach(other).spawn().unwrap();
    let run = crate::opener::run_of(other.id());
    assert!(run.as_deref().is_some_and(crate::opener::still));
    assert_eq!(click_on(&mut b, run).unwrap(), done);
    other.kill().unwrap();
    other.wait().unwrap();
    assert!(b.restarted.lock().unwrap().is_empty());
    assert_eq!(click_on(&mut b, Some(me)).unwrap(), done);
    assert_eq!(b.restarted.lock().unwrap().len(), 1);
    // The question says which one it is about.
    let asks = crate::question::Asks::Restart { run: "7:8".into() };
    let kept = serde_json::to_string(&asks).unwrap();
    assert_eq!(
        serde_json::from_str::<crate::question::Asks>(&kept).unwrap(),
        asks
    );
}

#[test]
fn the_question_goes_with_the_chrome_it_is_about() {
    use crate::question::{Asks, Question};
    let me = crate::opener::run_of(std::process::id()).unwrap();
    for (tag, run, state, there) in [
        ("cannot", me.as_str(), "restart", 1),
        ("reached", &me, "ready", 0),
        ("another", "4000000:1", "restart", 0),
    ] {
        let mut b = bench(&format!("goes-{tag}"));
        b.turn(now_ms(), true, "restart");
        b.d.put_question(Question {
            title: String::new(),
            body: String::new(),
            button: String::new(),
            asks: Asks::Restart { run: run.into() },
        });
        b.d.web.lock().unwrap().a11y_state = state.into();
        assert_eq!(on_screen(&mut b.d), there, "{tag}");
    }
}

/// An update restarts the service: between Chrome's end and its start, nobody else would start it.
#[test]
fn a_restart_is_whole_or_does_not_begin() {
    let mut b = bench("whole");
    b.turn(now_ms(), true, "restart");
    b.d.updates.lock().unwrap().installing = Some("9.9.9".into());
    assert!(click(&mut b).unwrap_err().contains("update"));
    assert!(b.restarted.lock().unwrap().is_empty());
    b.d.updates.lock().unwrap().installing = None;
    let held = Arc::new(Mutex::new(vec![]));
    let h = held.clone();
    b.d.hands.restart = Arc::new(move |_, _| {
        h.lock().unwrap().push(crate::stop::held());
        Ok(())
    });
    click(&mut b).unwrap();
    assert_eq!(*held.lock().unwrap(), [true]);
}

/// They clicked « Restart Chrome », and it is not back: they are told what to do.
#[test]
fn a_restart_that_fails_is_said() {
    use crate::opener::Not;
    for (why, gesture) in [
        (Not::Failed("the browser is still open".into()), "Close it"),
        (Not::Closed("nothing runs".into()), "Open it yourself"),
        (Not::NoSession, "Close it"),
    ] {
        let mut b = bench("restart-fails");
        b.turn(now_ms(), true, "restart");
        b.d.hands.restart = Arc::new(move |_, _| Err(why.clone()));
        click(&mut b).unwrap();
        b.d.take_web_notes();
        let told = told(&b.d);
        assert_eq!(told.len(), 1, "{told:?}");
        let right = told[0].contains("could not be started again") && told[0].contains(gesture);
        assert!(right, "{told:?}");
        assert!(!b.d.web.lock().unwrap().restarting);
    }
}

#[test]
fn a_click_starts_the_browser_again_and_nothing_else_does() {
    let mut b = bench("restart-click");
    let now = now_ms();
    for m in [0, 2, 3] {
        b.turn(now + m * MIN, true, "restart");
    }
    assert!(b.restarted.lock().unwrap().is_empty());
    // Something is under way in it.
    b.d.web.lock().unwrap().restore_first = true;
    assert!(click(&mut b).is_err());
    b.d.web.lock().unwrap().restore_first = false;
    b.d.web.lock().unwrap().seen(now_ms());
    assert_eq!(click(&mut b).unwrap(), json!({"mode": "auto"}));
    let pid = Some(std::process::id());
    assert_eq!(*b.restarted.lock().unwrap(), [pid]);
    assert!(!b.d.web.lock().unwrap().restarting);
    b.d.take_web_notes();
    let soon = b.d.reach_soon.is_some_and(|t| t > Instant::now());
    assert!(soon, "it is looked for at once");
    // Closed: there is nothing to start again.
    b.d.web.lock().unwrap().left();
    assert!(click(&mut b).is_err());
}
