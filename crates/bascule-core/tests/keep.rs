//! What ends the service starts it again where the system does not (`alive::keep`, Windows' way), and
//! a panic is in the journal with its place. This test program plays the service: it starts itself.

use bascule_core::paths::Paths;
use bascule_core::{alive, platform};
use serde_json::Value;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn folder(tag: &str) -> (Paths, Tmp) {
    let mut p = Paths::from_env();
    p.state = std::env::temp_dir().join(format!("bascule-keep-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p.state);
    std::fs::create_dir_all(&p.state).unwrap();
    let t = Tmp(p.state.clone());
    (p, t)
}

/// This program again, as `part` (an ignored test below), on these folders.
fn play(part: &str, p: &Paths) -> std::io::Result<Child> {
    Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", part, "--nocapture"])
        .env("KEEP_STATE", &p.state)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

fn state() -> PathBuf {
    PathBuf::from(std::env::var_os("KEEP_STATE").expect("started by the tests above"))
}

fn events(p: &Paths, kind: &str) -> Vec<Value> {
    std::fs::read_to_string(p.log_file())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|e| e["kind"] == kind)
        .map(|e| e["data"].clone())
        .collect()
}

#[test]
fn a_service_that_ends_is_started_again_until_it_is_asked_to_end() {
    let (p, _t) = folder("again");
    let start = Instant::now();
    alive::keep(&p, || play("fails_twice", &p)).unwrap();
    // A second, then two.
    assert!(start.elapsed() >= Duration::from_secs(3));
    let ended = events(&p, "service.ended");
    assert_eq!(ended.len(), 2, "{ended:?}");
    assert!(ended.iter().all(|e| e["code"] == 101 || e["code"] == 7));
    let runs = std::fs::read_to_string(p.state.join("runs")).unwrap();
    assert_eq!(runs.len(), 3);
}

/// Plays a service: it dies of a panic, then of an error, then ends as asked.
#[test]
#[ignore = "played by the test above"]
fn fails_twice() {
    let runs = state().join("runs");
    let n = std::fs::read_to_string(&runs).unwrap_or_default();
    std::fs::write(&runs, format!("{n}x")).unwrap();
    match n.len() {
        0 => {
            let _ = std::panic::catch_unwind(|| panic!("a bug"));
            std::process::exit(101)
        }
        1 => std::process::exit(7),
        _ => std::process::exit(0),
    }
}

#[test]
fn one_keeper_at_a_time() {
    let (p, _t) = folder("one");
    let first = {
        let p = p.clone();
        std::thread::spawn(move || alive::keep(&p, || play("lasts", &p)).unwrap())
    };
    let runs = p.state.join("runs");
    let end = Instant::now() + Duration::from_secs(30);
    while !runs.exists() {
        assert!(Instant::now() < end, "it never starts");
        std::thread::sleep(Duration::from_millis(20));
    }
    // A second one has nothing to do, and ends at once: not with the first, which lasts a minute.
    let start = Instant::now();
    alive::keep(&p, || panic!("a second service")).unwrap();
    assert!(start.elapsed() < Duration::from_secs(20));
    std::fs::write(p.state.join("end"), "").unwrap();
    first.join().unwrap();
}

#[test]
#[ignore = "played by the test above"]
fn lasts() {
    // Written whole: who waits for it reads it at once.
    let of_claude = |k: &String| k.starts_with("CLAUDE") || k.starts_with("ANTHROPIC");
    let mut kept: Vec<String> = std::env::vars().map(|v| v.0).filter(of_claude).collect();
    kept.sort();
    std::fs::write(state().join("runs.tmp"), kept.join(" ")).unwrap();
    std::fs::rename(state().join("runs.tmp"), state().join("runs")).unwrap();
    let end = Instant::now() + Duration::from_secs(60);
    while !state().join("end").exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    std::process::exit(0)
}

/// A command, or a session's link, finds the service gone and starts it: whoever reads what that
/// command writes is let go when it ends, not when the service does.
#[test]
fn a_service_started_by_a_command_holds_nothing_of_it() {
    let (p, _t) = folder("apart");
    let start = Instant::now();
    let o = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "starts_one_that_lasts"])
        .arg("--nocapture")
        .env("KEEP_STATE", &p.state)
        .env("CLAUDECODE", "1")
        .env("CLAUDE_CODE_SIMPLE", "1")
        .env("ANTHROPIC_BASE_URL", "http://127.0.0.1:9")
        .env("CLAUDE_CODE_GIT_BASH_PATH", "bash")
        .env("CLAUDE_CODE_FORCE_WINDOWS_CREDMAN", "1")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let held = start.elapsed();
    assert!(o.status.success(), "{o:?}");
    let runs = p.state.join("runs");
    while !runs.exists() {
        assert!(start.elapsed() < Duration::from_secs(90), "it never starts");
        std::thread::sleep(Duration::from_millis(20));
    }
    std::fs::write(p.state.join("end"), "").unwrap();
    assert!(held < Duration::from_secs(30), "held for {held:?}");
    // Nor is it of the session that command ran in: what is left is the computer's.
    let kept = std::fs::read_to_string(runs).unwrap();
    assert_eq!(
        kept,
        "CLAUDE_CODE_FORCE_WINDOWS_CREDMAN CLAUDE_CODE_GIT_BASH_PATH"
    );
}

#[test]
#[ignore = "played by the test above"]
fn starts_one_that_lasts() {
    // A descriptor a script opened, handed on to all it starts: here, the output once more.
    #[cfg(target_os = "linux")]
    unsafe {
        libc::dup(1);
    }
    let mut c = Command::new(std::env::current_exe().unwrap());
    c.args(["--ignored", "--exact", "lasts", "--nocapture"])
        .env("KEEP_STATE", state());
    platform::start_apart(&mut c).unwrap();
    std::process::exit(0)
}

/// A panic in a thread of the service: the journal has the thread, the place in the code and what it
/// said, without the token in it; once, however often it happens.
#[test]
fn a_panic_is_in_the_journal() {
    let (p, _t) = folder("panic");
    let status = play("panics", &p).unwrap().wait().unwrap();
    assert!(status.success(), "the service went on");
    let said = events(&p, "service.panic");
    assert_eq!(said.len(), 1, "{said:?}");
    let e = &said[0];
    assert_eq!(e["thread"], "look at chrome");
    assert!(e["at"].as_str().unwrap().contains("keep.rs:"), "{e}");
    let what = e["error"].as_str().unwrap();
    assert!(what.starts_with("no such thing: "), "{what}");
    assert!(!what.contains("oat01"), "{what}");
}

#[test]
#[ignore = "played by the test above"]
fn panics() {
    let mut p = Paths::from_env();
    p.state = state();
    alive::journal_panics(&p);
    for _ in 0..3 {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        alive::spawn("look at chrome", move || {
            let _tx = tx;
            let token = ["sk", "ant", "oat01", "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789"];
            panic!("no such thing: {}", token.join("-"));
        })
        .unwrap();
        assert!(rx.recv().is_err());
    }
    std::process::exit(0)
}
