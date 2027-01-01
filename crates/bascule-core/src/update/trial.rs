//! A version just installed is on trial until it has proved itself: the installer watches its
//! service for a minute, then the service watches over itself. One that keeps ending soon after its
//! start has the previous programs put back, by the same script, and that version is never installed
//! again on its own: only a newer one is.
//!
//! In the state folder: `update-trial/` (`trial.json`, and the installer that puts the previous
//! programs back), `update-bad.txt` (one version a line), both written by the installers too.

use super::{attempt, load_attempt, run, save_attempt, Attempt, Cause};
use crate::observe::{log, now_ms};
use crate::paths::Paths;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::PathBuf;
use std::time::Duration;

/// A service that has run for this long works.
pub const PROVEN: Duration = Duration::from_secs(120);
/// The start at which a version whose service never ran for that long is given up.
const STARTS: u32 = 3;
/// How many runs in a row may end with the whole computer and not count (`on_hang`): past that, the version may be what
/// makes it hang.
const FORGIVEN: u32 = 5;
/// Runs that worked, a restart in between (a version may start once, then fail on what it wrote),
/// or the time, after which the previous programs are no longer kept.
const GOOD_RUNS: u32 = 2;
pub const KEPT: Duration = Duration::from_secs(7 * 24 * 3600);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Trial {
    /// The version on trial, and the one it replaced.
    version: String,
    from: String,
    at_ms: i64,
    /// Its service's starts since the last run that worked, and the runs that worked.
    starts: u32,
    good: u32,
    /// Those of them that ended with the whole computer.
    hung: u32,
    /// Times the previous programs were asked for.
    asked: u32,
}

impl Trial {
    fn file(paths: &Paths) -> PathBuf {
        paths.state.join("update-trial").join("trial.json")
    }

    /// The trial of version `version`, when there is one to go back from.
    fn load(paths: &Paths, version: &str) -> Option<Trial> {
        let text = std::fs::read(Trial::file(paths)).ok()?;
        let t: Trial = serde_json::from_slice(&text).ok()?;
        (t.version == version && !t.from.is_empty() && t.from != version).then_some(t)
    }

    fn save(&self, paths: &Paths) {
        let _ = crate::store::atomic_write(&Trial::file(paths), &json!(self));
    }

    /// One more start; whether the version is to be given up.
    fn start(&mut self) -> bool {
        self.starts += 1;
        self.starts >= STARTS && self.asked < 3
    }

    /// The service has run for `PROVEN`; whether the trial is over.
    fn worked(&mut self, now_ms: i64) -> bool {
        (self.starts, self.hung) = (0, 0);
        self.good += 1;
        self.good >= GOOD_RUNS || now_ms - self.at_ms > KEPT.as_millis() as i64
    }
}

/// The installed service starts, before it reads or writes anything, its own endpoint included: what
/// an installer left in its environment is dropped, and the start is counted when its version is on
/// trial. At the third one in a row that did not last, the previous programs are asked for. The
/// installer that put the version in place does it itself while it watches. Called with the service's
/// place taken (`alive::Place`): a start beside a service that runs ends before, and says nothing of
/// the version.
pub fn on_start(paths: &Paths) {
    for k in run::OPTIONS {
        std::env::remove_var(k);
    }
    if super::installed_copy() {
        count(paths, env!("CARGO_PKG_VERSION"), |script| {
            let put_back = [("CLAUDE_BASCULE_PUT_BACK", "1".to_string())];
            run::start(paths, script, &put_back);
        });
    }
}

fn count(paths: &Paths, version: &str, put_back: impl Fn(&std::path::Path)) {
    let Some(mut t) = Trial::load(paths, version) else {
        return;
    };
    let give_up = t.start() && !run::installer_runs(paths);
    t.asked += u32::from(give_up);
    t.save(paths);
    let script = Trial::file(paths).with_file_name(super::INSTALLER);
    if give_up && script.is_file() {
        log(
            paths,
            "update.giving_up",
            json!({"version": t.version, "back_to": t.from, "starts": t.starts}),
        );
        put_back(&script);
    }
}

/// The service was asked to end (a logout, an update): that run does not count against its version.
pub fn on_stop(paths: &Paths) {
    if let Some(mut t) = Trial::load(paths, env!("CARGO_PKG_VERSION")) {
        t.starts = t.starts.saturating_sub(1);
        t.save(paths);
    }
}

/// The service ends stuck, on a computer that hangs itself (`alive::computer_hangs`): nor does that run.
pub fn on_hang(paths: &Paths) {
    if let Some(mut t) = Trial::load(paths, env!("CARGO_PKG_VERSION")) {
        if t.hung < FORGIVEN {
            (t.hung, t.starts) = (t.hung + 1, t.starts.saturating_sub(1));
            t.save(paths);
        }
    }
}

/// The service has run for `PROVEN`. Once that happened twice, a restart in between, the previous
/// programs are given up for the room they take.
pub fn proved(paths: &Paths) {
    if let Some(mut t) = Trial::load(paths, env!("CARGO_PKG_VERSION")) {
        if t.worked(now_ms()) {
            end_trial(paths);
        } else {
            t.save(paths);
        }
    }
}

/// Where the installers keep the previous programs.
fn previous_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        super::install_dir().map(|d| d.join("previous"))
    } else if cfg!(target_os = "macos") {
        Some(crate::paths::home_dir().join("Applications/.claude-bascule/previous"))
    } else {
        // Beside the browser extension, which is where the installer says.
        crate::platform::extension_dir().and_then(|d| Some(d.parent()?.join("previous")))
    }
}

pub fn end_trial(paths: &Paths) {
    if let Some(dir) = Trial::file(paths).parent() {
        let _ = std::fs::remove_dir_all(dir);
    }
    if let Some(dir) = previous_dir() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

fn bad_file(paths: &Paths) -> PathBuf {
    paths.state.join("update-bad.txt")
}

/// The versions that did not work on this machine.
pub fn bad_versions(paths: &Paths) -> Vec<String> {
    std::fs::read_to_string(bad_file(paths))
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

/// `bad` did not work here and `from` is back: told by the installer that did it, through the
/// program it has just taken away, so that it is said whatever the version that is back knows.
/// The journal says it, the window will (`update.json`), and a notification when `notify`.
pub fn went_back(paths: &Paths, bad: &str, from: &str, why: &str, notify: bool) {
    log(
        paths,
        "update.went_back",
        json!({"to": bad, "back_to": from, "why": why}),
    );
    // The installer lists it too; written twice rather than not at all.
    let mut all = bad_versions(paths);
    if !all.iter().any(|v| v == bad) {
        all.push(bad.into());
        let text = all.iter().map(|v| format!("{v}\n")).collect::<String>();
        let _ = crate::store::atomic_write_text(&bad_file(paths), &text, 0o600);
    }
    let now = now_ms();
    let last = load_attempt(paths);
    let mut a = Attempt {
        from: from.into(),
        auto: last.as_ref().is_some_and(|a| a.auto),
        ..attempt(last.as_ref(), bad, true, now)
    };
    a.fail(why.into(), Cause::Back, now);
    a.told = 1;
    let _ = save_attempt(paths, &a);
    let settings = crate::config::Settings::load(&paths.settings_file()).unwrap_or_default();
    if notify && settings.notify {
        let (title, body) = crate::daemon::update_words(&settings.lang(), "update_back", &a);
        let _ = crate::platform::notify(&crate::platform::Notice {
            title,
            body,
            action: None,
            for_you: false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn paths(tag: &str) -> (Paths, Tmp) {
        let root = std::env::temp_dir().join(format!("bascule-trial-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut p = Paths::from_env();
        p.state = root.join("state");
        p.config_dir = root.join("config");
        std::fs::create_dir_all(p.state.join("update-trial")).unwrap();
        // As the installers write it.
        std::fs::write(
            Trial::file(&p),
            "{\"version\": \"0.19.0\", \"from\": \"0.18.1\", \"at_ms\": 1766400000000}\n",
        )
        .unwrap();
        std::fs::write(
            Trial::file(&p).with_file_name(super::super::INSTALLER),
            "exit 0\n",
        )
        .unwrap();
        (p, Tmp(root))
    }

    /// How many times the previous programs were asked for, in `n` starts.
    fn starts(p: &Paths, version: &str, n: u32) -> u32 {
        let asked = std::cell::Cell::new(0);
        for _ in 0..n {
            count(p, version, |_| asked.set(asked.get() + 1));
        }
        asked.get()
    }

    #[test]
    fn a_version_whose_service_keeps_ending_is_given_up() {
        let (p, _t) = paths("ends");
        assert_eq!(starts(&p, "0.19.0", 2), 0);
        assert_eq!(starts(&p, "0.19.0", 1), 1);
        // Asked again if it did not happen, not for ever.
        assert_eq!(starts(&p, "0.19.0", 10), 2);
    }

    #[test]
    fn a_run_that_lasts_starts_the_count_again_and_the_second_one_ends_the_trial() {
        let (p, _t) = paths("works");
        let read = || Trial::load(&p, "0.19.0").unwrap();
        assert_eq!(starts(&p, "0.19.0", 2), 0);
        let mut t = read();
        assert!(!t.worked(t.at_ms + 200_000));
        t.save(&p);
        assert_eq!(starts(&p, "0.19.0", 2), 0);
        let mut t = read();
        assert_eq!((t.starts, t.good), (2, 1));
        assert!(t.worked(t.at_ms + 400_000));
        // A service that never restarts: a week.
        let mut t = Trial { good: 0, ..read() };
        assert!(t.worked(t.at_ms + KEPT.as_millis() as i64 + 1));
    }

    #[test]
    fn another_versions_trial_is_not_counted_nor_one_with_nothing_to_go_back_to() {
        let (p, _t) = paths("other");
        assert_eq!(starts(&p, "0.18.1", 5), 0);
        for from in ["", "0.19.0"] {
            let t = Trial {
                version: "0.19.0".into(),
                from: from.into(),
                ..Default::default()
            };
            t.save(&p);
            assert_eq!(starts(&p, "0.19.0", 5), 0, "{from}");
        }
        std::fs::write(Trial::file(&p), "{").unwrap();
        assert_eq!(starts(&p, "0.19.0", 5), 0);
    }

    #[test]
    fn while_an_installer_is_at_work_it_decides() {
        let (p, _t) = paths("lock");
        let lock = p.state.join("update-lock");
        std::fs::create_dir_all(&lock).unwrap();
        std::fs::write(lock.join("pid"), format!("{}\n", std::process::id())).unwrap();
        assert_eq!(starts(&p, "0.19.0", 5), 0);
        // It was ended before it could decide.
        std::fs::write(lock.join("pid"), "4194999\n").unwrap();
        assert_eq!(starts(&p, "0.19.0", 1), 1);
        // With the computer, which gave its number to another program since.
        #[cfg(unix)]
        {
            std::fs::write(lock.join("pid"), format!("{}\n", std::process::id())).unwrap();
            assert_eq!(starts(&p, "0.19.0", 1), 0);
            let then = std::time::SystemTime::now() - Duration::from_secs(11 * 60);
            std::fs::File::open(&lock)
                .unwrap()
                .set_modified(then)
                .unwrap();
            assert_eq!(starts(&p, "0.19.0", 1), 1);
        }
    }

    #[test]
    fn what_did_not_work_is_said_and_kept_for_the_window() {
        let (p, _t) = paths("back");
        std::fs::create_dir_all(&p.config_dir).unwrap();
        save_attempt(&p, &attempt(None, "0.19.0", true, 1000)).unwrap();
        went_back(&p, "0.19.0", "0.18.1", "its service ends", false);
        let a = load_attempt(&p).unwrap();
        assert_eq!((a.from.as_str(), a.to.as_str()), ("0.18.1", "0.19.0"));
        assert!(a.back && a.auto && a.failed.as_deref() == Some("its service ends"));
        // Nothing left to tell for the service that is back.
        assert_eq!(a.clone().tell(now_ms()), None);
        let journal = std::fs::read_to_string(p.log_file()).unwrap();
        assert!(journal.contains("update.went_back"), "{journal}");
        assert_eq!(bad_versions(&p), ["0.19.0"]);
        std::fs::write(p.state.join("update-bad.txt"), "0.19.0\n\n0.17.2\n").unwrap();
        assert_eq!(bad_versions(&p), ["0.19.0", "0.17.2"]);
    }
}
