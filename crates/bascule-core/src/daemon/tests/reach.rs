//! The browser can be reached: what the user is asked for, once, and « Restart Chrome ».

use super::*;

const MIN: i64 = 60_000;

struct Bench {
    d: Daemon,
    _t: Tmp,
    told: Arc<Mutex<Vec<String>>>,
    restarted: Arc<Mutex<Vec<Option<u32>>>>,
}

/// claude.ai's Connector is there, in a browser that is this very program, and a move of Claude in Chrome is
/// owed to `pro`.
fn bench(tag: &str) -> Bench {
    let (mut d, t) = daemon(tag, false);
    d.settings.cic_follow = true;
    d.settings.language = "en".into();
    let (told, restarted) = (Arc::new(Mutex::new(vec![])), Arc::new(Mutex::new(vec![])));
    let (a, b) = (told.clone(), restarted.clone());
    d.hands.tell = Some(Arc::new(move |title, body| {
        a.lock().unwrap().push(format!("{title} | {body}"))
    }));
    d.hands.restart = Arc::new(move |_, pid| {
        b.lock().unwrap().push(pid);
        Ok(())
    });
    Bench {
        d,
        _t: t,
        told,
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
        std::mem::take(&mut self.told.lock().unwrap())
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
        b.d.reach_since = Some(("restart".into(), 0));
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
        let told = b.turn(now + 2 * MIN, true, state);
        assert!(
            told.len() == 1 && told[0].contains(word),
            "{state}: {told:?}"
        );
        assert!(b.turn(now + 3 * MIN, true, state).is_empty());
    }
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
        assert!(b.told.lock().unwrap().is_empty());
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
        std::mem::take(&mut *b.told.lock().unwrap())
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

/// Chrome's DevTools and no Connector: each run of Chrome has to allow the connection.
#[test]
fn a_chrome_that_forgot_what_it_allowed_is_said_once() {
    let mut b = bench("allow");
    let now = now_ms();
    let turn = |b: &mut Bench, m: i64, run: Option<&str>, devtools: bool| {
        {
            let mut hub = b.d.web.lock().unwrap();
            (hub.seen_ms, hub.devtools) = (0, devtools);
            hub.cdp_run = run.map(String::from);
            hub.cic_hold = (!devtools).then_some(crate::cic::Wait::Browser);
        }
        *b.d.here.lock().unwrap() = Some((now + m * MIN, true));
        b.d.reach_ask(now + m * MIN);
        std::mem::take(&mut *b.told.lock().unwrap())
    };
    // They never used it: the port alone says nothing.
    turn(&mut b, 0, Some("one"), false);
    assert!(turn(&mut b, 2, Some("one"), false).is_empty());
    // They did, and Chrome closed, then started again.
    turn(&mut b, 3, Some("one"), true);
    turn(&mut b, 4, None, false);
    assert!(turn(&mut b, 6, None, false).is_empty(), "it is closed");
    turn(&mut b, 7, Some("two"), false);
    let told = turn(&mut b, 9, Some("two"), false);
    assert!(
        told.len() == 1 && told[0].contains("Connect now"),
        "{told:?}"
    );
    assert!(turn(&mut b, 24 * 60, Some("two"), false).is_empty(), "once");
    // They allowed it: the next run is another one, the same day too.
    turn(&mut b, 24 * 60 + 1, Some("two"), true);
    turn(&mut b, 24 * 60 + 2, Some("three"), false);
    assert_eq!(turn(&mut b, 24 * 60 + 4, Some("three"), false).len(), 1);
}

#[test]
fn a_click_starts_the_browser_again_and_nothing_else_does() {
    let mut b = bench("restart-click");
    let now = now_ms();
    for m in [0, 2, 3] {
        b.turn(now + m * MIN, true, "restart");
    }
    assert!(b.restarted.lock().unwrap().is_empty());
    let click = |b: &mut Bench| {
        let (reply, answer) = std::sync::mpsc::channel();
        b.d.handle(Cmd::RestartBrowser { reply });
        answer.recv().unwrap()
    };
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
