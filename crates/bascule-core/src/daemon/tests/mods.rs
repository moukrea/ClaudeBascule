//! The mod: when it is looked at, and which open sessions are asked to load it again.

use super::*;
use crate::claude_mod::{LastTurn, ModStatus};
use crate::daemon::mods::{look_is_due, should_reload};

#[test]
fn the_mod_is_looked_at_when_claude_code_changes_and_once_a_day() {
    let claude = |n: u64| {
        let at = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(n);
        Some((PathBuf::from("/opt/claude"), at))
    };
    let now = now_ms();
    let day = 24 * 3_600_000;
    assert!(look_is_due(None, &claude(1), now));
    assert!(!look_is_due(
        Some(&(now - day + 1, claude(1))),
        &claude(1),
        now
    ));
    assert!(look_is_due(Some(&(now - day, claude(1))), &claude(1), now));
    assert!(look_is_due(Some(&(now - 1, claude(1))), &claude(2), now));
    assert!(look_is_due(Some(&(now - 1, None)), &claude(1), now));
    // The clock was set back.
    assert!(look_is_due(Some(&(now + day, claude(1))), &claude(1), now));
}

/// Most releases do not touch it: no session is disturbed then.
#[test]
fn an_idle_session_loads_a_mod_whose_code_changed_once() {
    let (mut d, _t) = daemon("reload", true);
    stands(&d, "s1", json!({"code": "older"}));
    d.mod_tick();
    let now = now_ms() + 60_000;
    let s = d.sessions["s1"].clone();
    let due = |change: &dyn Fn(&mut Session), entry, asked: Option<(&str, i64)>| {
        let mut s = s.clone();
        change(&mut s);
        let asked = asked.map(|(c, at)| (c.to_string(), at));
        should_reload(&s, "newer", entry, asked.as_ref(), now)
    };
    let same = |_: &mut Session| {};
    assert!(due(&same, false, None));
    // Not one that works, just did something, is stopped or on the list, or runs this code; nor one
    // whose mod does not know the request (up to 0.18.1).
    assert!(!due(&|s| s.status = "busy".into(), false, None));
    assert!(!due(&|s| s.status_ms = now - 30_000, false, None));
    let stopped = |s: &mut Session| s.last_turn = LastTurn::limit(None, None, now);
    assert!(!due(&stopped, false, None));
    assert!(!due(&same, true, None));
    let current = |s: &mut Session| s.code = Some("newer".into());
    assert!(!due(&current, false, None));
    assert!(!due(&|s| s.protocol = 1, false, None));
    // Asked once for each, and again after an hour.
    assert!(!due(&same, false, Some(("newer", now - 1))));
    assert!(due(&same, false, Some(("newer", now - 3_600_000))));
    assert!(due(&same, false, Some(("another", now - 1))));
}

#[test]
fn no_session_loads_a_mod_claude_code_would_refuse() {
    let (mut d, _t) = daemon("reload-broken", true);
    stands(&d, "s1", json!({"code": "older"}));
    {
        let mut hub = d.mods.lock().unwrap();
        hub.sessions.get_mut("s1").unwrap().status_ms = 1;
    }
    let mut st = ModStatus {
        installed: Some(env!("CARGO_PKG_VERSION").into()),
        enabled: true,
        current: true,
        error: Some("\"turn.start\" is not an event".into()),
        ..Default::default()
    };
    d.mods.lock().unwrap().status = Some(st.clone());
    d.mod_tick();
    assert_eq!(next(&d, "s1"), None);
    st.error = None;
    d.mods.lock().unwrap().status = Some(st);
    d.mod_tick();
    d.mod_tick();
    assert_eq!(next(&d, "s1").unwrap()["type"], "reload");
    assert_eq!(next(&d, "s1"), None);
    // It runs this code already.
    stands(&d, "s2", json!({"code": crate::claude_mod::code()}));
    d.mods
        .lock()
        .unwrap()
        .sessions
        .get_mut("s2")
        .unwrap()
        .status_ms = 1;
    d.mod_tick();
    assert_eq!(next(&d, "s2"), None);
}
