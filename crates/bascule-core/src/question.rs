//! A question with its button (« 2 accounts to sign in again », « Use the reset »), on Linux. A program of
//! its own puts it and waits for the click, out of the service's systemd unit: each update restarts the service, and
//! systemd ends all that runs in its unit. The button of a notification the service had put itself would
//! then do nothing, for weeks.

use crate::observe::log;
use crate::paths::Paths;
use crate::platform::Notice;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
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
            Asks::SignIn | Asks::OneSignIn { .. } | Asks::Restart { .. } => {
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
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    let _ = std::fs::remove_file(&file);
    let Ok(q) = serde_json::from_str::<Question>(&text) else {
        return true;
    };
    let paths = Paths::from_env();
    match shown(&paths, &q.notice()) {
        Some(true) => {}
        _ => return true,
    }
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
/// before it at login): tried again every minute for an hour, as the service's own notices are. None:
/// it was never shown.
fn shown(paths: &Paths, notice: &Notice) -> Option<bool> {
    let mut said = false;
    for _ in 0..60 {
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
