//! A question with its button (« 2 accounts to sign in again », « Use the reset »), on Linux. A program of
//! its own puts it and waits for the click, out of the service's systemd unit: each update restarts the service, and
//! systemd ends all that runs in its unit. The button of a notification the service had put itself would
//! then do nothing, for weeks.
//!
//! The file a question was put with stays in the state folder for as long as it is on the screen, and says
//! what it is about: the service, or the one an update starts in its place, takes it off once it no longer
//! stands (`daemon/questions.rs`).

use crate::observe::log;
use crate::paths::Paths;
use crate::platform::Notice;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Names the file with the question, for the program started to put it.
const ASK: &str = "BASCULE_QUESTION";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Question {
    pub title: String,
    pub body: String,
    pub button: String,
    #[serde(default)]
    pub asks: Asks,
}

/// What a click asks of the service.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Asks {
    /// The sitting that signs the accounts in again.
    #[default]
    SignIn,
    /// This account's sign-in alone, with claude.ai signed in to it in the browser.
    OneSignIn { account: String },
    /// claude.ai's check that a person is there, before Claude in Chrome goes to this account (`Cause::Check`).
    Check { account: String },
    /// This offered reset (`usage::Grant::id`).
    Reset { account: String, grant: String },
    /// This run of the browser started again, with its tabs, so that its pages can be reached (`daemon/reach.rs`).
    Restart { run: String },
}

impl Asks {
    fn call(&self) -> (&'static str, serde_json::Value) {
        match self {
            Asks::SignIn => ("renew.start", json!({"by": "notification"})),
            Asks::OneSignIn { account } => (
                "renew.start",
                json!({"account": account, "only": true, "by": "notification"}),
            ),
            Asks::Check { account } => ("web.cic_begin", json!({"to": account})),
            Asks::Reset { account, grant } => (
                "reset.use",
                json!({"account": account, "grant": grant, "by": "notice"}),
            ),
            Asks::Restart { run } => ("browser.restart", json!({"run": run, "by": "notification"})),
        }
    }

    /// Whether the service does it. Else the window opens, which says why and has the other ways.
    fn done(&self, answer: &serde_json::Value) -> bool {
        match self {
            Asks::SignIn | Asks::OneSignIn { .. } | Asks::Check { .. } | Asks::Restart { .. } => {
                answer["mode"] == "auto"
            }
            // One that serves no more is told by the service.
            Asks::Reset { .. } => answer["started"].is_boolean(),
        }
    }
}

impl Question {
    /// As the desktop shows it: it waits for the user.
    pub fn notice(&self) -> Notice {
        Notice {
            title: self.title.clone(),
            body: self.body.clone(),
            action: Some(self.button.clone()),
            for_you: true,
        }
    }
}

/// Put it to the user, in a program that lives until they answered or closed it.
pub fn put(paths: &Paths, q: &Question) -> Result<()> {
    crate::platform::not_in_a_test()?;
    let now = crate::observe::now_ms();
    // In a private file: it names accounts, and a command line can be read by anybody.
    let file = paths.state.join(format!("question-{now}.json"));
    crate::store::atomic_write(&file, &serde_json::to_value(q)?)?;
    let program = std::env::current_exe().context("Claude Bascule's own program")?;
    let started = start(&program, &file, now);
    if started.is_err() {
        let _ = std::fs::remove_file(&file);
    }
    started
}

#[cfg(target_os = "linux")]
fn start(program: &std::path::Path, file: &std::path::Path, now: i64) -> Result<()> {
    use std::os::unix::process::CommandExt;
    use std::process::Command;
    let mut env = vec![(ASK.to_string(), file.display().to_string())];
    let kept = |k: &str| {
        k.starts_with("BASCULE_")
            || matches!(k, "PATH" | "DBUS_SESSION_BUS_ADDRESS" | "XDG_RUNTIME_DIR")
    };
    env.extend(std::env::vars().filter(|(k, _)| kept(k)));
    let mut c = Command::new("systemd-run");
    c.args(["--user", "--collect", "--quiet"])
        .arg(format!("--unit=claude-bascule-question-{now}"))
        .arg("--description=Claude Bascule waits for an answer");
    for (k, v) in &env {
        c.arg(format!("--setenv={k}={v}"));
    }
    c.arg("--").arg(program);
    let done = crate::platform::output_within(&mut c, Duration::from_secs(10));
    if done.is_ok_and(|o| o.status.success()) {
        return Ok(());
    }
    // No systemd: a process group of its own.
    let mut c = Command::new(program);
    c.envs(env).process_group(0);
    crate::platform::detach(&mut c)
        .spawn()
        .map(|_| ())
        .context("start the program that asks")
}

#[cfg(not(target_os = "linux"))]
fn start(_: &std::path::Path, _: &std::path::Path, _: i64) -> Result<()> {
    anyhow::bail!("notifications take no click here")
}

/// Called first by each of Claude Bascule's programs: started to put a question, it does that and
/// nothing else. A click has the service do what it asks for; when that cannot be, the window opens, which
/// says so and has the other way. Returns whether it did so.
pub fn answer() -> bool {
    let Some(file) = std::env::var_os(ASK) else {
        return false;
    };
    let file = Path::new(&file);
    let question = read(file);
    let paths = Paths::from_env();
    let clicked = question
        .as_ref()
        .and_then(|q| shown(&paths, &q.notice(), file));
    let _ = std::fs::remove_file(file);
    let (Some(q), Some(true)) = (question, clicked) else {
        return true;
    };
    // The service may be starting again just then.
    let (method, params) = q.asks.call();
    let mut done = false;
    for _ in 0..15 {
        match crate::control::call(&paths, method, params.clone()) {
            Ok(r) => {
                done = q.asks.done(&r);
                break;
            }
            // That offer is over: it does not come back.
            Err(e) if e.to_string().starts_with("reset:") => break,
            Err(_) => std::thread::sleep(Duration::from_secs(2)),
        }
    }
    if !done {
        crate::daemon::launch_app(&paths);
    }
    true
}

/// Show it, and whether its button was clicked. The desktop may not be there yet (the service starts
/// before it at login): tried again every minute for an hour, as the service's own notices are, for as
/// long as the question stands (its `file`). None: it was never shown.
fn shown(paths: &Paths, notice: &Notice, file: &Path) -> Option<bool> {
    let mut said = false;
    for _ in 0..60 {
        if !file.exists() {
            return None;
        }
        match crate::platform::notify(notice) {
            Ok(clicked) => {
                log(
                    paths,
                    "notified",
                    json!({"title": notice.title, "for_you": true}),
                );
                return Some(clicked);
            }
            Err(e) if !said => {
                said = true;
                let note = json!({"error": format!("{e:#}"), "title": notice.title});
                log(paths, "notify.failed", note);
            }
            Err(_) => {}
        }
        std::thread::sleep(Duration::from_secs(60));
    }
    None
}

// ---- off the screen ---------------------------------------------------------------------------

/// A question that may be on the screen.
#[derive(Clone, Debug)]
pub struct Open {
    pub file: PathBuf,
    /// What it is about. None: an older version put it, whose files did not stay.
    pub asks: Option<Asks>,
}

fn read(file: &Path) -> Option<Question> {
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
}

/// Those there are, whoever put them: this service, the one before it, an older version's.
pub fn open(paths: &Paths) -> Vec<Open> {
    let mut files: Vec<PathBuf> = on_screen().into_iter().map(|(_, file)| file).collect();
    for e in std::fs::read_dir(&paths.state)
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = e.file_name();
        let put = name.to_str().and_then(|n| n.strip_prefix("question-"));
        let Some(put_ms) = put.and_then(|n| n.strip_suffix(".json")?.parse::<i64>().ok()) else {
            continue;
        };
        // A program that starts, or waits for the desktop, shows nothing yet: it does so for an hour at most.
        // Later, its computer was turned off, say.
        if files.contains(&e.path()) || crate::observe::now_ms() - put_ms < 3_660_000 {
            files.push(e.path());
        } else {
            let _ = std::fs::remove_file(e.path());
        }
    }
    files.retain(|f| f.parent() == Some(&paths.state));
    files.sort();
    files.dedup();
    let all = files.into_iter().map(|file| Open {
        asks: read(&file).map(|q| q.asks),
        file,
    });
    all.collect()
}

/// Take it off the screen; the program that waits behind it then ends by itself. Returns whether nothing was
/// left of it: else it is to be asked again a moment later, for one that was just about to show it.
pub fn close(q: &Open) -> bool {
    let stood = std::fs::remove_file(&q.file).is_ok();
    let mut all = on_screen();
    all.retain(|(_, file)| *file == q.file);
    all.iter().for_each(|(pid, _)| take_off(*pid));
    !stood && all.is_empty()
}

/// The `notify-send` that show our questions, and the file of each, named in the environment they have from
/// the program that started them.
#[cfg(target_os = "linux")]
fn on_screen() -> Vec<(i32, PathBuf)> {
    use std::os::unix::ffi::OsStrExt;
    let named = format!("{ASK}=");
    let one = |e: std::fs::DirEntry| {
        let pid = e.file_name().to_str()?.parse().ok()?;
        // By its name first: nobody else's environment is read.
        let name = std::fs::read(e.path().join("comm")).ok()?;
        if name.trim_ascii_end() != b"notify-send" {
            return None;
        }
        let all = std::fs::read(e.path().join("environ")).ok()?;
        let mut all = all.split(|b| *b == 0);
        let file = all.find_map(|v| v.strip_prefix(named.as_bytes()))?;
        Some((pid, std::ffi::OsStr::from_bytes(file).into()))
    };
    let all = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    all.filter_map(one).collect()
}

#[cfg(not(target_os = "linux"))]
fn on_screen() -> Vec<(i32, PathBuf)> {
    vec![]
}

/// `notify-send --wait` closes its notification when it is interrupted (libnotify 0.8 and later) and says that
/// nothing was clicked. Ended in any other way it would leave it there, with a button that does nothing: one
/// that has no answer of its own to an interrupt, or not yet, is left alone.
#[cfg(target_os = "linux")]
fn take_off(pid: i32) {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    let caught = status.lines().find_map(|l| l.strip_prefix("SigCgt:"));
    let caught = caught.and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok());
    if caught.is_some_and(|mask| mask & (1 << (libc::SIGINT - 1)) != 0) {
        // SAFETY: a signal to a process of this user, just seen to be that program.
        unsafe { libc::kill(pid, libc::SIGINT) };
    }
}

#[cfg(not(target_os = "linux"))]
fn take_off(_: i32) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_asks_for_what_its_question_was_about() {
        // One put by a version before the resets asks for a sign-in.
        let old = r#"{"title": "t", "body": "b", "button": "Sign in"}"#;
        let old: Question = serde_json::from_str(old).unwrap();
        assert_eq!(old.asks.call().0, "renew.start");
        assert!(old.asks.done(&json!({"mode": "auto"})));
        assert!(!old.asks.done(&json!({"mode": "manual"})));
        let q = Question {
            asks: Asks::Reset {
                account: "pro".into(),
                grant: "g-1".into(),
            },
            ..old
        };
        let text = serde_json::to_string(&q).unwrap();
        let q: Question = serde_json::from_str(&text).unwrap();
        let expected = json!({"account": "pro", "grant": "g-1", "by": "notice"});
        assert_eq!(q.asks.call(), ("reset.use", expected));
        for started in [true, false] {
            assert!(q.asks.done(&json!({ "started": started })));
        }
    }
}
