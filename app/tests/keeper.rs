//! `bascule-app --service`, as Windows starts it with the session: the service runs in a process of its
//! own, comes back when it ends, and there is one of it. In throwaway folders, with no account.

use bascule_core::paths::Paths;
use bascule_core::store::Slot;
use bascule_core::{control, platform};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Everything started here ends here.
struct World {
    root: std::path::PathBuf,
    paths: Paths,
    parents: Vec<Child>,
}

impl Drop for World {
    fn drop(&mut self) {
        // The parents first: they would start the service again.
        for p in &mut self.parents {
            let _ = p.kill();
            let _ = p.wait();
        }
        if let Some(pid) = self.pid() {
            platform::end_process(pid);
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl World {
    fn new() -> World {
        let root = std::env::temp_dir().join(format!("bascule-keeper-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut paths = Paths::from_env();
        paths.home = root.join("home");
        paths.state = root.join("state");
        paths.vault = root.join("state/accounts");
        paths.config_dir = root.join("config");
        paths.main = Slot::config_dir(root.join("claude")).files_only();
        for d in [&paths.home, &paths.state, &paths.config_dir] {
            std::fs::create_dir_all(d).unwrap();
        }
        let settings = "check_updates = false\nnotify = false\ncic_follow = false\n";
        std::fs::write(paths.settings_file(), settings).unwrap();
        World {
            root,
            paths,
            parents: vec![],
        }
    }

    fn start(&mut self) -> &mut Child {
        let c = Command::new(env!("CARGO_BIN_EXE_bascule-app"))
            .arg("--service")
            .env("HOME", &self.paths.home)
            .env("USERPROFILE", &self.paths.home)
            .env("BASCULE_STATE", &self.paths.state)
            .env("BASCULE_CONFIG", &self.paths.config_dir)
            .env("BASCULE_CLAUDE_DIR", &self.paths.main.dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.parents.push(c);
        self.parents.last_mut().unwrap()
    }

    /// The process that answers now.
    fn pid(&self) -> Option<u32> {
        let p = control::ping(&self.paths, Duration::from_secs(2))?;
        p["pid"].as_u64().map(|p| p as u32)
    }

    fn wait(&self, what: &str, other_than: u32) -> u32 {
        let end = Instant::now() + Duration::from_secs(120);
        loop {
            if let Some(p) = self.pid().filter(|p| *p != other_than) {
                return p;
            }
            assert!(Instant::now() < end, "{what}: nobody answers");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[test]
fn the_service_comes_back_when_it_ends() {
    let mut w = World::new();
    let parent = w.start().id();
    let first = w.wait("the first start", 0);
    assert_ne!(first, parent, "the service has a process of its own");
    // A second logon entry, or a program that found it gone: nothing more starts.
    let second = w.start();
    let end = Instant::now() + Duration::from_secs(60);
    while second.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "two parents");
        std::thread::sleep(Duration::from_millis(50));
    }
    // « End task », a crash.
    platform::end_process(first);
    let again = w.wait("after its end", first);
    assert_ne!(again, parent);
    platform::end_process(again);
    w.wait("after another one", again);
    let journal = std::fs::read_to_string(w.paths.log_file()).unwrap();
    assert_eq!(journal.matches("\"kind\":\"service.ended\"").count(), 2);
    assert_eq!(journal.matches("\"kind\":\"daemon.start\"").count(), 3);
}
