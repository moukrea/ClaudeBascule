//! What keeps the service there: one at a time, never stuck unseen, a panic never unsaid.
//!
//! - `Place`: a lock file held for the process's life says who the service is. One that ends is
//!   waited for, and two never run together.
//! - `journal_panics` and `spawn`: a panic is in the journal with its place, whatever thread it
//!   stopped.
//! - `Pulse` and `watch`: the service's loop says which step it is at; silent for too long, the
//!   process ends (`STUCK`), and what looks after it starts it again: systemd, launchd, or `keep`
//!   on Windows. systemd's own watchdog (`tell_systemd`) is fed by the loop too.
//! - `keep`: the parent that starts the service again where the system has nothing for it.

use crate::observe::log_within;
use crate::paths::Paths;
use crate::sync::Mutex;
use anyhow::{Context, Result};
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Exit codes: the loop was stuck; another service has the place.
pub const STUCK: i32 = 75;
pub const TAKEN: i32 = 4;

/// How long the loop may stay in one step: no step waits that long for anything.
pub const SILENCE: Duration = Duration::from_secs(180);

/// `SILENCE`, or what a test of the whole service says.
pub fn silence() -> Duration {
    std::env::var("BASCULE_TEST_SILENCE_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map_or(SILENCE, Duration::from_millis)
}

/// How long a service waits for the one that has its place to end: a quarter of a minute for one
/// started by hand; as long as it takes for the system's own, which would otherwise be started again
/// every few seconds for as long as somebody runs another one.
pub fn patience() -> Option<Duration> {
    #[cfg(target_os = "linux")]
    let system = systemd().is_some();
    #[cfg(target_os = "macos")]
    let system = std::env::var_os("XPC_SERVICE_NAME").is_some_and(|n| n == crate::revive::AGENT);
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let system = false;
    (!system).then_some(Duration::from_secs(15))
}

// ---- one service at a time -----------------------------------------------------------------

/// The service's place: held until the process ends, however it ends.
pub struct Place {
    _file: Option<std::fs::File>,
}

/// The lock file of the one service of this state folder.
pub fn place_file(paths: &Paths) -> std::path::PathBuf {
    paths.state.join("service.lock")
}

fn open_lock(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

/// What a look at a lock file says.
#[derive(Debug, PartialEq)]
enum Look {
    Free,
    Held,
    /// This disk keeps no locks (some network folders).
    Unknown,
}

fn said(lock: Result<(), std::fs::TryLockError>) -> Look {
    match lock {
        Ok(()) => Look::Free,
        Err(std::fs::TryLockError::WouldBlock) => Look::Held,
        Err(std::fs::TryLockError::Error(_)) => Look::Unknown,
    }
}

/// Take the lock if it is free.
fn look(file: &std::fs::File) -> Look {
    said(file.try_lock())
}

impl Place {
    /// Take the service's place, waiting at most `patience` for the one that has it to end (longer
    /// when it says that it is ending; None: as long as it takes). `Ok(None)`: it is still there, or
    /// this one was asked to end meanwhile. A service from before this lock (0.18) holds nothing: it
    /// is known by its endpoint, which answers.
    pub fn take(paths: &Paths, patience: Option<Duration>) -> Result<Option<Place>> {
        crate::store::private_dir(&paths.state)?;
        let path = place_file(paths);
        let file = open_lock(&path).with_context(|| format!("open {}", path.display()))?;
        let began = Instant::now();
        let wait = || {
            let waited = began.elapsed();
            // One that was asked to end may have a token to see saved first.
            let more = patience
                .is_none_or(|most| waited < most || (waited < 6 * most && is_ending(paths)))
                && !crate::stop::asked();
            if more {
                let long = waited > Duration::from_secs(15);
                std::thread::sleep(Duration::from_millis(if long { 1000 } else { 100 }));
            }
            more
        };
        let held = loop {
            match look(&file) {
                Look::Free => break true,
                Look::Unknown => break false,
                Look::Held if !wait() => return Ok(None),
                Look::Held => {}
            }
        };
        while crate::control::answers(paths) {
            if !wait() {
                return Ok(None);
            }
        }
        Ok(Some(Place {
            _file: held.then_some(file),
        }))
    }
}

fn is_ending(paths: &Paths) -> bool {
    let p = crate::control::ping(paths, Duration::from_secs(5));
    p.is_some_and(|p| p["ending"] == true)
}

/// Whether a service has the place now: it runs, starts or ends, even when it does not answer.
pub fn is_there(paths: &Paths) -> bool {
    // A shared look: two programs that look at the same moment do not take each other for it.
    let held = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(place_file(paths))
        .is_ok_and(|f| said(f.try_lock_shared()) == Look::Held);
    held || crate::control::answers(paths)
}

// ---- panics --------------------------------------------------------------------------------

/// A panic's text without what could be private: long runs of letters and digits (a token, a key)
/// are cut out, and the rest is short.
fn shown(text: &str) -> String {
    let mut out = String::new();
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if run.chars().count() > 24 {
            out.push('…');
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for c in text.chars() {
        if c.is_alphanumeric() || matches!(c, '-' | '_') {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(if c.is_control() { ' ' } else { c });
        }
    }
    flush(&mut run, &mut out);
    out.chars().take(200).collect()
}

/// Whether this place in the code is to be told of now: at once, then every ten minutes, with how
/// many times it happened meanwhile.
fn say_now(said: &mut HashMap<String, (Instant, u32)>, place: &str, now: Instant) -> Option<u32> {
    let known = said.get_mut(place);
    match known {
        Some((at, more)) if now.duration_since(*at) < Duration::from_secs(600) => {
            *more += 1;
            None
        }
        _ => {
            let more = known.map_or(0, |(_, more)| *more);
            said.insert(place.to_string(), (now, 0));
            Some(more + 1)
        }
    }
}

/// From now on a panic in any thread is written in the journal (`service.panic`: the thread, the
/// place in the code, what it said). What the thread held is given back by its owners' `Drop`
/// (`sync::Raised`, `sync::Mutex`), and its work is done again at its next time.
pub fn journal_panics(paths: &Paths) {
    static SAID: Mutex<Option<HashMap<String, (Instant, u32)>>> = Mutex::new(None);
    let paths = paths.clone();
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        usual(info);
        let what = info.payload();
        let what = what
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| what.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        let at = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_default();
        let times = {
            let mut said = SAID.lock().unwrap();
            say_now(said.get_or_insert_with(HashMap::new), &at, Instant::now())
        };
        if let Some(times) = times {
            let thread = std::thread::current().name().unwrap_or("?").to_string();
            let step = (thread == "main").then(|| pulse().silence().1);
            log_within(
                &paths,
                "service.panic",
                json!({"thread": thread, "step": step, "at": at, "error": shown(&what), "times": times}),
                Duration::from_secs(2),
            );
        }
    }));
}

/// A thread of the service, by its name: the journal says which one panicked. An error, not a
/// panic, when the system has no thread to give for the moment.
pub fn spawn(name: &str, run: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name(name.to_string())
        .spawn(run)
        .map(|_| ())
}

/// How long what failed `times` times in a row waits before it is tried again.
pub fn again_after(times: u32) -> Duration {
    const MINUTES: [u64; 4] = [1, 5, 15, 60];
    let i = (times.max(1) as usize - 1).min(MINUTES.len() - 1);
    Duration::from_secs(MINUTES[i] * 60)
}

// ---- the loop's pulse ------------------------------------------------------------------------

/// Where the service's loop is, and since when.
pub struct Pulse {
    beats: AtomicU64,
    at: Mutex<Option<(&'static str, Instant)>>,
}

/// The pulse of this process's loop.
pub fn pulse() -> &'static Pulse {
    static PULSE: Pulse = Pulse {
        beats: AtomicU64::new(0),
        at: Mutex::new(None),
    };
    &PULSE
}

impl Pulse {
    /// The loop begins this step.
    pub fn step(&self, name: &'static str) {
        self.beats.fetch_add(1, Ordering::Relaxed);
        *self.at.lock().unwrap() = Some((name, Instant::now()));
    }

    /// How long the loop has been in the step it is at.
    pub fn silence(&self) -> (Duration, &'static str) {
        match *self.at.lock().unwrap() {
            Some((step, since)) => (since.elapsed(), step),
            None => (Duration::ZERO, "start"),
        }
    }
}

/// How long the loop has been silent, one look later. Only the time the process ran counts: a
/// computer that slept, or a process that was held, wakes up with a loop as silent as before.
fn silent_for(
    before: Duration,
    moved: bool,
    since_last_look: Duration,
    look: Duration,
) -> Duration {
    if moved {
        Duration::ZERO
    } else {
        before + since_last_look.min(look * 2)
    }
}

/// What `run` gives, if it does within `most`: the watchdog waits for nothing that may hang.
fn within<T: Send + 'static>(
    most: Duration,
    run: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    spawn("look", move || {
        let _ = tx.send(run());
    })
    .ok()?;
    rx.recv_timeout(most).ok()
}

/// Watch over the loop from a thread of its own: silent for `limit` in one step, or its endpoint
/// closed to everybody for as long, `lost` is told why, and the process ends with `STUCK`: once a
/// token being renewed is saved and a switch is over, a minute at most.
pub fn watch(
    limit: Duration,
    reached: impl Fn() -> bool + Send + Sync + 'static,
    lost: impl FnOnce(&str, &str, Duration) + Send + 'static,
) -> std::io::Result<()> {
    let look = (limit / 30).clamp(Duration::from_millis(50), Duration::from_secs(6));
    let reached = std::sync::Arc::new(reached);
    spawn("watchdog", move || {
        let (mut beats, mut silent) = (pulse().beats.load(Ordering::Relaxed), Duration::ZERO);
        let (mut alone, mut asked) = (Duration::ZERO, Duration::ZERO);
        let mut last = Instant::now();
        let why = loop {
            std::thread::sleep(look);
            let now = pulse().beats.load(Ordering::Relaxed);
            silent = silent_for(silent, now != beats, last.elapsed(), look);
            beats = now;
            last = Instant::now();
            // Its endpoint, asked from outside as any client does.
            asked += look;
            if asked >= limit / 3 {
                asked = Duration::ZERO;
                let reached = reached.clone();
                alone = if within(Duration::from_secs(15), move || reached()) == Some(true) {
                    Duration::ZERO
                } else {
                    alone + limit / 3
                };
            }
            if silent >= limit {
                break "loop.stuck";
            } else if alone >= limit {
                break "endpoint.lost";
            }
        };
        // Said if it can be: the disk with the journal may be what hangs.
        let (step, lasted) = (pulse().silence().1, silent.max(alone));
        within(Duration::from_secs(4), move || lost(why, step, lasted));
        // A loop that turns ends as when the system asks; one that is stuck is left where it is.
        crate::stop::ask(STUCK);
        let until = Instant::now() + crate::stop::GRACE;
        while crate::stop::held() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(100));
        }
        if why == "endpoint.lost" {
            std::thread::sleep(Duration::from_secs(5));
        }
        std::process::exit(STUCK);
    })
}

// ---- systemd -----------------------------------------------------------------------------------

/// Where systemd listens to the service, taken out of the environment: the programs the service runs
/// do not speak for it.
#[cfg(target_os = "linux")]
fn systemd() -> Option<&'static std::ffi::OsString> {
    static AT: std::sync::OnceLock<Option<std::ffi::OsString>> = std::sync::OnceLock::new();
    AT.get_or_init(|| {
        let to = std::env::var_os("NOTIFY_SOCKET").filter(|v| !v.is_empty());
        for k in ["NOTIFY_SOCKET", "WATCHDOG_USEC", "WATCHDOG_PID"] {
            std::env::remove_var(k);
        }
        to
    })
    .as_ref()
}

/// Say something to systemd (`READY=1`, `STOPPING=1`), when it runs the service and listens.
pub fn tell_systemd(what: &str) {
    #[cfg(target_os = "linux")]
    if let Some(to) = systemd() {
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::net::{SocketAddr, UnixDatagram};
        let addr = match to.as_bytes().strip_prefix(b"@") {
            Some(name) => SocketAddr::from_abstract_name(name),
            None => SocketAddr::from_pathname(to),
        };
        if let (Ok(s), Ok(addr)) = (UnixDatagram::unbound(), addr) {
            let _ = s.send_to_addr(what.as_bytes(), &addr);
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = what;
}

/// Tell systemd's watchdog that the loop turns; from the loop only. It ends the service when it
/// hears nothing for five minutes: past `SILENCE`, for a process that does not run at all. The
/// service asks for it itself, not its unit: a unit outlives a return to an older version, which
/// would never answer.
pub fn feed_systemd(last: &mut Option<Instant>) {
    let most = silence() * 5 / 3;
    if last.is_some_and(|t| t.elapsed() < most / 4) {
        return;
    }
    if last.is_none() {
        tell_systemd(&format!("WATCHDOG_USEC={}", most.as_micros()));
    }
    *last = Some(Instant::now());
    tell_systemd("WATCHDOG=1");
}

// ---- where the system starts nothing again -----------------------------------------------------

/// How long the service that ended is left before it is started again: a second, then twice as long
/// each time while it keeps ending soon after its start, a minute at most.
fn pause_before(short_lives: u32) -> Duration {
    Duration::from_secs((1u64 << short_lives.min(6)).min(60))
}

/// Run the service (`start`: a process of its own) and start it again each time it ends, until it
/// ends because it was asked to (exit code 0). One keeper at a time for a state folder: a second one
/// returns at once.
pub fn keep(
    paths: &Paths,
    mut start: impl FnMut() -> std::io::Result<std::process::Child>,
) -> Result<()> {
    crate::store::private_dir(&paths.state)?;
    let lock = open_lock(&paths.state.join("keeper.lock")).context("open keeper.lock")?;
    if look(&lock) == Look::Held {
        return Ok(());
    }
    let mut short = 0;
    loop {
        let began = Instant::now();
        let code = match start() {
            Ok(mut child) => child.wait().ok().and_then(|s| s.code()),
            Err(e) => {
                log_within(
                    paths,
                    "service.not_started",
                    json!({"error": e.to_string()}),
                    Duration::from_secs(2),
                );
                None
            }
        };
        if code == Some(0) {
            return Ok(());
        }
        let lived = began.elapsed();
        // Another service has the place (one started by hand): looked at again now and then.
        if code != Some(TAKEN) {
            log_within(
                paths,
                "service.ended",
                json!({"code": code, "lived_s": lived.as_secs()}),
                Duration::from_secs(2),
            );
        }
        if lived > Duration::from_secs(600) {
            short = 0;
        }
        std::thread::sleep(pause_before(short));
        short += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tmp(Paths);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0.state);
        }
    }

    fn folder(tag: &str) -> Tmp {
        let mut p = Paths::from_env();
        p.state = std::env::temp_dir().join(format!("bascule-place-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p.state);
        Tmp(p)
    }

    #[test]
    fn one_place_for_one_service() {
        let t = folder("one");
        let take = || Place::take(&t.0, Some(Duration::ZERO)).unwrap();
        assert!(!is_there(&t.0));
        let first = take().expect("nobody has it");
        assert!(is_there(&t.0));
        assert!(take().is_none(), "two services");
        // It is given back however the process ends: here, with the file it holds.
        drop(first);
        assert!(!is_there(&t.0));
        // Another program looks at this very moment: that one is not the service.
        let other = open_lock(&place_file(&t.0)).unwrap();
        other.try_lock_shared().unwrap();
        assert!(!is_there(&t.0));
        drop(other);
        assert!(take().is_some());
    }

    /// The one before ends: the new one has the place as soon as it is gone, and the system's own
    /// waits for it without a limit.
    #[test]
    fn the_one_that_ends_is_waited_for() {
        for patience in [Some(Duration::from_secs(20)), None] {
            let t = folder("wait");
            let first = Place::take(&t.0, Some(Duration::ZERO)).unwrap().unwrap();
            let old = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(600));
                drop(first);
            });
            let start = Instant::now();
            assert!(Place::take(&t.0, patience).unwrap().is_some());
            assert!(start.elapsed() >= Duration::from_millis(500));
            assert!(start.elapsed() < Duration::from_secs(10));
            old.join().unwrap();
        }
    }

    /// Eight hours asleep are not eight hours of silence.
    #[test]
    fn time_asleep_is_not_silence() {
        let s = Duration::from_secs;
        let look = s(6);
        assert_eq!(silent_for(s(60), true, look, look), Duration::ZERO);
        assert_eq!(silent_for(s(60), false, look, look), s(66));
        assert_eq!(silent_for(s(60), false, s(8 * 3600), look), s(72));
        // A loop that never moves is found out in time all the same.
        let (mut silent, mut looks) = (Duration::ZERO, 0);
        while silent < SILENCE {
            silent = silent_for(silent, false, look, look);
            looks += 1;
        }
        assert_eq!(looks, 30);
    }

    #[test]
    fn the_watchdog_waits_for_nothing_that_hangs() {
        let start = Instant::now();
        let hangs = || std::thread::sleep(Duration::from_secs(20));
        assert_eq!(within(Duration::from_millis(100), hangs), None);
        assert_eq!(within(Duration::from_secs(10), || 7), Some(7));
        // Nor for one that stops on an error.
        let fails = || -> u8 { panic!("a bug") };
        assert_eq!(within(Duration::from_secs(10), fails), None);
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_panic_that_repeats_is_said_now_and_then_with_how_often() {
        let mut said = HashMap::new();
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        assert_eq!(say_now(&mut said, "a.rs:1", at(0)), Some(1));
        assert_eq!(say_now(&mut said, "a.rs:1", at(1)), None);
        assert_eq!(say_now(&mut said, "a.rs:1", at(599)), None);
        assert_eq!(say_now(&mut said, "b.rs:2", at(599)), Some(1));
        assert_eq!(say_now(&mut said, "a.rs:1", at(600)), Some(3));
        assert_eq!(say_now(&mut said, "a.rs:1", at(601)), None);
    }

    #[test]
    fn a_panics_text_keeps_no_secret_and_stays_short() {
        let usual = "called `Option::unwrap()` on a `None` value";
        assert_eq!(shown(usual), usual);
        let key = "k".repeat(25);
        assert_eq!(shown(&format!("no {key} here\n{key}")), "no … here …");
        assert_eq!(shown(&"mot ".repeat(200)).chars().count(), 200);
    }

    #[test]
    fn what_fails_again_waits_longer_and_never_for_ever() {
        let pauses: Vec<u64> = (0..8).map(|n| pause_before(n).as_secs()).collect();
        assert_eq!(pauses, [1, 2, 4, 8, 16, 32, 60, 60]);
        assert_eq!(pause_before(u32::MAX), Duration::from_secs(60));
        let minutes: Vec<u64> = (0..7).map(|n| again_after(n).as_secs() / 60).collect();
        assert_eq!(minutes, [1, 1, 5, 15, 60, 60, 60]);
        assert_eq!(again_after(u32::MAX), Duration::from_secs(3600));
    }
}
