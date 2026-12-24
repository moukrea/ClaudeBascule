//! What the service does while nothing happens: it must leave the disk and the processor alone, since
//! it runs day and night on every machine, laptops on battery included. Runs the real `bascule
//! daemon` in throwaway folders, with no network and no `claude`.
#![cfg(target_os = "linux")]

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::{fs::MetadataExt, net::UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Service {
    root: PathBuf,
    child: Child,
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

impl Service {
    /// Two signed-in accounts with their claude.ai sessions, and a Claude Code config as large as a heavy
    /// user's (2 MB).
    fn start(tag: &str) -> Service {
        let root = std::env::temp_dir().join(format!("bascule-idle-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let far = 4_102_444_800_000_i64;
        // They say whose they are, as Claude Code's do: two that do not, and end together, pass for one
        // sign-in that was refreshed.
        let oauth = |i: u32| {
            json!({"claudeAiOauth": {"accessToken": format!("A{i}"), "refreshToken": format!("R{i}"),
                "expiresAt": far, "refreshTokenExpiresAt": far,
                "accountUuid": format!("u{i}"), "organizationUuid": format!("o{i}")}})
            .to_string()
        };
        let projects: serde_json::Map<String, Value> = (0..4000)
            .map(|i| {
                (
                    format!("/work/project-{i}"),
                    json!({"allowedTools": [], "mcpServers": {}, "lastCost": i, "lastSessionId": "x".repeat(400)}),
                )
            })
            .collect();
        let conf = |i: u32, p: &serde_json::Map<String, Value>| {
            json!({"projects": p, "oauthAccount": {"emailAddress": format!("a{i}@example.com"),
                "accountUuid": format!("u{i}"), "organizationUuid": format!("o{i}")}})
            .to_string()
        };
        write(&root.join("claude/.claude.json"), &conf(0, &projects));
        write(&root.join("claude/.credentials.json"), &oauth(0));
        let entry = root.join("state/accounts/a1");
        write(&entry.join(".claude.json"), &conf(1, &Default::default()));
        write(&entry.join(".credentials.json"), &oauth(1));
        for i in 0..2 {
            let session = json!({"email": format!("a{i}@example.com"), "saved_at": 1, "sign_in": {"at_ms": 1},
                "cookies": [{"name": "sessionKey", "value": "k".repeat(200), "domain": ".claude.ai",
                    "expirationDate": far / 1000}]});
            write(
                &root.join(format!("state/accounts/a{i}/web-session.json")),
                &session.to_string(),
            );
        }
        write(
            &root.join("config/accounts.toml"),
            "[[account]]\nname = \"a0\"\nemail = \"a0@example.com\"\n[[account]]\nname = \"a1\"\nemail = \"a1@example.com\"\n",
        );
        write(
            &root.join("config/config.toml"),
            "check_updates = false\nnotify = false\n",
        );
        let child = Command::new(env!("CARGO_BIN_EXE_bascule"))
            .arg("daemon")
            .env_clear()
            .env("HOME", root.join("home"))
            .env("PATH", root.join("none"))
            .env("HTTPS_PROXY", "http://127.0.0.1:9")
            .env("BASCULE_CLAUDE_DIR", root.join("claude"))
            .env("BASCULE_STATE", root.join("state"))
            .env("BASCULE_CONFIG", root.join("config"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let s = Service { root, child };
        // Its first state is written: its start is over, whatever time the disk took for it.
        let end = Instant::now() + Duration::from_secs(60);
        while !s.root.join("state/snapshot.json").exists() {
            let journal = std::fs::read_to_string(s.root.join("state/events.jsonl"));
            assert!(
                Instant::now() < end,
                "the service did not start: {}",
                journal.unwrap_or_default()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        s
    }

    fn call(&self, method: &str, params: Value) -> Value {
        call(&self.root, method, params)
    }

    /// Bytes read and written so far (`/proc/<pid>/io`).
    fn io(&self) -> (u64, u64) {
        let text = std::fs::read_to_string(format!("/proc/{}/io", self.child.id())).unwrap();
        let get = |k: &str| {
            text.lines()
                .find_map(|l| l.strip_prefix(k))
                .unwrap()
                .trim()
                .parse()
                .unwrap()
        };
        (get("rchar:"), get("wchar:"))
    }

    /// How often its threads went to sleep so far.
    fn sleeps(&self) -> u64 {
        std::fs::read_dir(format!("/proc/{}/task", self.child.id()))
            .unwrap()
            .flatten()
            .filter_map(|t| std::fs::read_to_string(t.path().join("status")).ok())
            .filter_map(|s| {
                s.lines()
                    .find_map(|l| l.strip_prefix("voluntary_ctxt_switches:"))
                    .and_then(|n| n.trim().parse::<u64>().ok())
            })
            .sum()
    }
}

fn call(root: &Path, method: &str, params: Value) -> Value {
    let mut s = UnixStream::connect(root.join("state/bascule.sock")).unwrap();
    writeln!(
        s,
        "{}",
        json!({"id": 1, "method": method, "params": params})
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).unwrap();
    let v: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(v["ok"], true, "{method}: {line}");
    v["result"].clone()
}

#[test]
fn an_idle_service_leaves_the_disk_alone() {
    let s = Service::start("disk");
    // The first quota reads fail (no network); the next ones come 30 s later.
    std::thread::sleep(Duration::from_secs(6));
    let size = std::fs::metadata(s.root.join("claude/.claude.json"))
        .unwrap()
        .len();
    let snapshot = s.root.join("state/snapshot.json");
    let file = std::fs::metadata(&snapshot).unwrap().ino();
    let at = s.call("state", json!({}))["at"].as_i64().unwrap();
    let (read, written) = s.io();
    std::thread::sleep(Duration::from_secs(10));
    let (read, written) = (s.io().0 - read, s.io().1 - written);
    // It is alive: its state goes on (a busy computer holds a turn of its loop for some seconds).
    let mut state = json!(null);
    let goes_on = (0..60).any(|_| {
        std::thread::sleep(Duration::from_millis(500));
        state = s.call("state", json!({}));
        state["at"].as_i64().unwrap() - at > 5_000
    });
    assert!(goes_on, "{at}, then {}", state["at"]);
    assert_eq!(state["active"], "a0");
    // Claude Code's config did not change: not read again (at most once, for a change of ours).
    assert!(
        read < 2 * size,
        "read {read} bytes in 10 s: {} times a config that did not change",
        read / size
    );
    // Nothing changed: nothing written, and no file flushed to the disk.
    assert!(written < 20_000, "wrote {written} bytes in 10 s");
    assert_eq!(
        std::fs::metadata(&snapshot).unwrap().ino(),
        file,
        "snapshot.json was written again"
    );
}

/// Claude Code signs in with another account: seen within a turn, whichever way its files change.
#[test]
fn a_sign_in_that_changes_is_seen_at_once() {
    let s = Service::start("change");
    let conf = s.root.join("claude/.claude.json");
    let creds = s.root.join("claude/.credentials.json");
    let text = |f: &Path| std::fs::read_to_string(f).unwrap_or_default();
    // Within a turn on a quiet computer, which one that builds meanwhile is not.
    let wait = |what: &str, ready: &dyn Fn() -> bool| {
        let end = Instant::now() + Duration::from_secs(30);
        while !ready() {
            let names_a0 = text(&conf).contains("a0@example.com");
            assert!(
                Instant::now() < end,
                "{what}: not seen (its config names a0: {names_a0})"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let active = |who: &str| wait(who, &|| s.call("state", json!({}))["active"] == who);
    active("a0");
    // The service writes there too, once at its start, then once a minute.
    wait("the moves approved", &|| {
        text(&conf).contains("approvedAccountMoves")
    });
    let (first, tokens) = (
        std::fs::read_to_string(&conf).unwrap(),
        std::fs::read_to_string(&creds).unwrap(),
    );
    let other = |t: &str| {
        t.replace("a0@example.com", "a1@example.com")
            .replace("\"u0\"", "\"u1\"")
            .replace("\"o0\"", "\"o1\"")
            .replace("\"A0\"", "\"A1\"")
            .replace("\"R0\"", "\"R1\"")
    };
    // As Claude Code writes them: another file takes the place of each. Then in place, at the same
    // size.
    for (file, text) in [(&creds, other(&tokens)), (&conf, other(&first))] {
        let tmp = file.with_extension("tmp");
        std::fs::write(&tmp, text).unwrap();
        std::fs::rename(&tmp, file).unwrap();
    }
    active("a1");
    std::fs::write(&creds, &tokens).unwrap();
    std::fs::write(&conf, &first).unwrap();
    active("a0");
}

/// The loop turns once a second, and nothing else wakes up: a loop that turns without a pause, or a
/// thread that looks four times a second, is seen here.
#[test]
fn an_idle_service_sleeps() {
    let s = Service::start("sleep");
    std::thread::sleep(Duration::from_secs(6));
    // On a computer that stalls its start, a hundred wake-ups, may still go on: it sleeps once that is over.
    let mut all = vec![];
    while all.len() < 4 && all.last().is_none_or(|n| *n >= 40) {
        let before = s.sleeps();
        std::thread::sleep(Duration::from_secs(5));
        all.push(s.sleeps().saturating_sub(before));
    }
    assert!(all.last().unwrap() < &40, "{all:?} wake-ups in 5 s");
}
