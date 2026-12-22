//! The mod in the sessions already open: which ones are asked to load this version of it.

use super::*;
use crate::claude_mod::{LastTurn, ModStatus};
use crate::daemon::mods::should_reload;

#[test]
fn an_idle_session_loads_a_newer_mod_once() {
    let (mut d, _t) = daemon("reload", true);
    let version = env!("CARGO_PKG_VERSION");
    stands(&d, "s1", json!({"mod_version": "0.19.0"}));
    d.mod_tick();
    let now = now_ms() + 60_000;
    let s = d.sessions["s1"].clone();
    let due = |change: &dyn Fn(&mut Session), entry, asked: Option<(&str, i64)>| {
        let mut s = s.clone();
        change(&mut s);
        let asked = asked.map(|(v, at)| (v.to_string(), at));
        should_reload(&s, version, entry, asked.as_ref(), now)
    };
    let same = |_: &mut Session| {};
    assert!(due(&same, false, None));
    // Not one that works, just did something, is stopped or on the list, or runs this version; nor
    // one whose mod does not know the request (up to 0.18.1).
    assert!(!due(&|s| s.status = "busy".into(), false, None));
    assert!(!due(&|s| s.status_ms = now - 30_000, false, None));
    let stopped = |s: &mut Session| s.last_turn = LastTurn::limit(None, None, now);
    assert!(!due(&stopped, false, None));
    assert!(!due(&same, true, None));
    let current = |s: &mut Session| s.mod_version = Some(version.into());
    assert!(!due(&current, false, None));
    assert!(!due(&|s| s.protocol = 1, false, None));
    // Asked once per version, and again after an hour.
    assert!(!due(&same, false, Some((version, now - 1))));
    assert!(due(&same, false, Some((version, now - 3_600_000))));
    assert!(due(&same, false, Some(("0.0.9", now - 1))));
}

#[test]
fn no_session_loads_a_mod_claude_code_would_refuse() {
    let (mut d, _t) = daemon("reload-broken", true);
    stands(&d, "s1", json!({"mod_version": "0.19.0"}));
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
}
