//! The state the service shows, handed over when it changes: who asks says which one it has (`rev`)
//! and how long it waits, and hears of the next one at once. At rest nobody asks and nothing is
//! written out for nothing. Whoever changes something `rev` is made of calls `wake` after it.

use serde_json::{json, Value};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Told at each change, for all who wait.
static TURN: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());

/// Put the state of now in place of `held`: its `rev` changes when something else than the time does.
pub fn put(held: &mut Value, mut new: Value) {
    let rev = held["rev"].as_i64().unwrap_or(0);
    let mut was = held.take();
    was["at"] = new["at"].clone();
    new["rev"] = json!(rev);
    if was != new {
        // From the clock, so that it also differs after the service starts again.
        new["rev"] = json!(crate::observe::now_ms().max(rev + 1));
    }
    *held = new;
}

/// Something changed: whoever waits looks again. Call it without holding what `now` reads: a waiter
/// reads it under this lock, which is what makes sure that none misses the change.
pub fn wake() {
    drop(TURN.0.lock().unwrap_or_else(PoisonError::into_inner));
    TURN.1.notify_all();
}

/// Wait until `now()` is something else than `rev`, `wait` at most. Whether it is.
pub fn changed(rev: &str, wait: Duration, now: impl Fn() -> String) -> bool {
    let until = Instant::now() + wait;
    let mut turn = TURN.0.lock().unwrap_or_else(PoisonError::into_inner);
    loop {
        if now() != rev {
            return true;
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        turn = TURN
            .1
            .wait_timeout(turn, left)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn the_time_alone_is_no_change() {
        let mut held = json!({});
        put(&mut held, json!({"at": 1, "active": "a"}));
        let first = held["rev"].clone();
        assert!(first.as_i64().unwrap() > 0);
        put(&mut held, json!({"at": 2, "active": "a"}));
        assert_eq!((&held["rev"], &held["at"]), (&first, &json!(2)));
        put(&mut held, json!({"at": 3, "active": "b"}));
        assert!(held["rev"].as_i64() > first.as_i64());
        assert_eq!(held["active"], "b");
    }

    #[test]
    fn who_waits_hears_of_a_change_at_once_and_of_nothing_after_a_while() {
        let held = Arc::new(Mutex::new(json!({})));
        put(&mut held.lock().unwrap(), json!({"active": "a"}));
        let rev = |h: &Mutex<Value>| h.lock().unwrap()["rev"].to_string();
        let first = rev(&held);
        let (h, r) = (held.clone(), first.clone());
        let started = Instant::now();
        let waits = std::thread::spawn(move || {
            let changed = changed(&r, Duration::from_secs(20), || rev(&h));
            (changed, started.elapsed())
        });
        std::thread::sleep(Duration::from_millis(200));
        put(&mut held.lock().unwrap(), json!({"active": "b"}));
        wake();
        let (heard, after) = waits.join().unwrap();
        assert!(heard);
        assert!(after < Duration::from_secs(5), "{after:?}");
        let now = rev(&held);
        assert!(changed(&first, Duration::ZERO, || rev(&held)), "an old one");
        assert!(!changed(&now, Duration::from_millis(100), || rev(&held)));
    }
}
