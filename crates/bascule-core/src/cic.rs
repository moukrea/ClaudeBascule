//! Claude in Chrome follows Claude Code with nothing asked of the user. This module holds the
//! decisions, kept apart so they are tested on every system: which ways a move takes (the
//! system's accessibility, Chrome's DevTools), what a failure means, when a move that could not run
//! is tried again, and what is asked of the user (once). `web::start_cic` runs a move; the daemon
//! (`Daemon::cic_drive`) applies these decisions.
//!
//! - A move that cannot run now (Chrome started without its accessibility, the desktop's
//!   accessibility bus gone, the browser closed) is not a failure: it waits, and runs at the next
//!   chance (Chrome started again, the bus back, the Connector connected).
//! - A move that failed is tried again by itself, later and later (`retry_in`), and at once when
//!   what it waited for happens.
//! - Only what truly needs the user is asked, once, with one notification: claude.ai signed out
//!   (or the target's saved session expired) needs their password or code; on macOS, the
//!   Accessibility permission is theirs to grant. The move then finishes by itself.

use serde::{Deserialize, Serialize};

/// The ways Claude Bascule moves Claude in Chrome by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Way {
    /// Chrome's DevTools, through a connection Chrome already allowed (`cdp.rs`). Never a new
    /// connection: Chrome would ask the user to allow it.
    DevTools,
    /// The system's accessibility, like a screen reader (`a11y.rs`). The Connector puts claude.ai
    /// on the account first.
    Access,
}

/// What can drive the browser right now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Means {
    /// The Connector extension is connected (it sets claude.ai's session for the accessibility
    /// way).
    pub extension: bool,
    /// `a11y::state()` is "ready": the browser is reachable through the accessibility.
    pub access: bool,
    /// A DevTools connection Chrome already allowed is open.
    pub devtools: bool,
}

/// The ways to try, in order: DevTools first when Chrome already allows it (it needs nothing else
/// and also reaches a page Chrome does not show), then the accessibility. Empty: no way now.
pub fn ways(m: Means) -> Vec<Way> {
    let mut out = Vec::new();
    if m.devtools {
        out.push(Way::DevTools);
    }
    if m.extension && m.access {
        out.push(Way::Access);
    }
    out
}

/// Why a move did not finish.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    /// Chrome cannot be reached through the accessibility: not on the desktop's accessibility bus
    /// (started without its accessibility, or the bus is gone), no window, its pages not exposed.
    Chrome,
    /// The accessibility or Chrome did not answer in time, or the connection to Chrome closed.
    Slow,
    /// claude.ai in the browser needs the user: signed out and not signed in to in time, or the
    /// target's saved session no longer accepted. Only their password or code helps.
    SignIn,
    /// The saved session works, but Anthropic wants a more recent sign-in before it lets Claude Code
    /// in (`renew.rs`). Only the user signs in again.
    Reauth,
    /// macOS: Claude Bascule is not allowed to use the accessibility. Only the user grants it.
    Permission,
    /// Claude in Chrome is not in the Connector's browser, or its page opened in another profile of it.
    Absent,
    /// Anything else: Claude in Chrome's page did not do what was expected (a press lost, its
    /// layout changed).
    Other,
}

impl Cause {
    /// Whether only the user can solve it (then they are asked once, and the move waits).
    pub fn needs_user(self) -> bool {
        self.is_sign_in() || self == Cause::Permission
    }

    /// Whether a sign-in to claude.ai solves it.
    pub fn is_sign_in(self) -> bool {
        matches!(self, Cause::SignIn | Cause::Reauth)
    }

    /// The order in which causes decide what happens when several ways failed.
    fn weight(self) -> u8 {
        match self {
            Cause::Reauth => 5,
            Cause::SignIn => 4,
            Cause::Permission => 3,
            Cause::Absent => 3,
            Cause::Chrome => 2,
            Cause::Slow => 1,
            Cause::Other => 0,
        }
    }
}

/// The cause of a move's error, from the messages of `a11y_linux.py`, `a11y_flow.rs`, `a11y.rs`,
/// `cdp.rs` and `web.rs` (tests check each of them).
pub fn cause(error: &str) -> Cause {
    let e = error.to_lowercase();
    let any = |words: &[&str]| words.iter().any(|w| e.contains(w));
    if any(&["asks to sign in to claude.ai again"]) {
        Cause::Reauth
    } else if any(&["not allowed to use the accessibility"]) {
        Cause::Permission
    } else if any(&["in another profile of the browser"]) {
        Cause::Absent
    } else if any(&[
        "was not signed in to",
        "is not signed in with",
        "saved session has expired",
        "no claude.ai session saved",
    ]) {
        Cause::SignIn
    } else if any(&[
        "not on the desktop's accessibility bus",
        "no chrome window",
        "options are not visible",
        "no glib bindings",
        "python3 is needed",
    ]) {
        Cause::Chrome
    } else if any(&[
        "did not answer in time",
        "timeout",
        "timed out",
        "connection to chrome closed",
        "not connected to chrome",
        "connection refused",
        "no answer from the accessibility helper",
    ]) {
        Cause::Slow
    } else {
        Cause::Other
    }
}

/// The cause that decides, when several ways failed.
pub fn worst(causes: &[Cause]) -> Cause {
    causes
        .iter()
        .copied()
        .max_by_key(|c| c.weight())
        .unwrap_or(Cause::Other)
}

/// How long to wait before trying again after `failures` failed moves in a row (1 for the
/// first): one minute, then 5, 15, 60, then every 6 hours. A new switch, Chrome started again or
/// the accessibility back try at once.
pub fn retry_in(failures: u32) -> i64 {
    const MIN: i64 = 60_000;
    match failures {
        0 | 1 => MIN,
        2 => 5 * MIN,
        3 => 15 * MIN,
        4 => 60 * MIN,
        _ => 360 * MIN,
    }
}

/// A move Claude in Chrome still owes: the account it should be on, and what happened so far.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Pending {
    /// The account Claude in Chrome should follow.
    pub to: String,
    /// Failed moves in a row.
    pub failures: u32,
    pub cause: Option<Cause>,
    pub error: Option<String>,
    /// When to try again (ms since the epoch); None: when what it waits for happens (the user
    /// signed in to claude.ai, the permission granted).
    pub next_ms: Option<i64>,
}

impl Pending {
    pub fn new(to: &str, now_ms: i64) -> Pending {
        Pending {
            to: to.to_string(),
            next_ms: Some(now_ms),
            ..Pending::default()
        }
    }

    /// Record a failed move.
    pub fn failed(&mut self, cause: Cause, error: &str, now_ms: i64) {
        self.failures += 1;
        self.cause = Some(cause);
        self.error = Some(error.to_string());
        self.next_ms = match cause {
            c if c.needs_user() => None,
            // Each try leaves a page in the other profile.
            Cause::Absent => Some(now_ms + retry_in(self.failures + 3)),
            _ => Some(now_ms + retry_in(self.failures)),
        };
    }

    /// Something changed that may let the move run (a new switch to the same account, Chrome
    /// started again, the accessibility back): try at once, unless only the user can help.
    pub fn nudge(&mut self, now_ms: i64) {
        if !self.cause.is_some_and(Cause::needs_user) {
            self.next_ms = Some(now_ms);
        }
    }

    /// A session needs it now: a move that failed is tried again without waiting for its turn, unless the last try
    /// was a moment ago (one that always fails would hold every call).
    pub fn called(&mut self, now_ms: i64) {
        let tried = |t: i64| t - retry_in(self.failures);
        let long_ago = self.next_ms.is_some_and(|t| now_ms - tried(t) > 300_000);
        if self.failures == 0 || (long_ago && self.cause != Some(Cause::Absent)) {
            self.nudge(now_ms);
        }
    }

    /// What the user had to do is done (claude.ai signed in with the account, the permission
    /// granted): try at once.
    pub fn solved(&mut self, now_ms: i64) {
        self.next_ms = Some(now_ms);
    }
}

/// How long after a session last used Claude in Chrome it still follows Claude Code by itself.
const USED_MS: i64 = 86_400_000;

/// What is kept of Claude in Chrome, in the state folder (`claude-in-chrome.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Kept {
    /// The account it is on, as last seen.
    pub account: Option<String>,
    /// It goes to claude.ai's account by itself, as seen at its last move (where Anthropic turned that on,
    /// its version 1.0.121): nothing in it is lost, and the two stay together.
    pub follows_site: bool,
    /// When a session of Claude Code last called one of its tools.
    pub used_ms: Option<i64>,
    /// The user was told once what a move costs that they did not ask for.
    pub told: bool,
}

impl Kept {
    fn file(paths: &crate::paths::Paths) -> std::path::PathBuf {
        paths.state.join("claude-in-chrome.json")
    }

    pub fn load(paths: &crate::paths::Paths) -> Kept {
        let kept: Option<serde_json::Value> = crate::kept::read(paths, &Self::file(paths));
        let Some(v) = kept else {
            return Kept::default();
        };
        let known = v.get("follows_site").is_some();
        let mut k: Kept = serde_json::from_value(v).unwrap_or_default();
        // Up to 0.18.1, claude.ai went back after each move: where Claude in Chrome follows it, so did that.
        k.account.take_if(|_| !known);
        k
    }

    pub fn save(&self, paths: &crate::paths::Paths) -> anyhow::Result<()> {
        crate::store::atomic_write(&Self::file(paths), &serde_json::to_value(self)?)
    }

    /// Whether Claude Code needs it: a session used it in the last day. Else a move waits: signed out, it loses
    /// the shortcuts and scheduled tasks the person has in it.
    pub fn used(&self, now_ms: i64) -> bool {
        self.used_ms.is_some_and(|t| now_ms - t < USED_MS)
    }
}

/// When a session, or an agent of one, called one of Claude in Chrome's tools, as the transcripts Claude Code
/// writes in `projects` say: those written to in the last day and since `since_ms`. The end of each is read: older
/// calls in a long one do not count.
pub fn last_use(projects: &std::path::Path, since_ms: i64, now_ms: i64) -> Option<i64> {
    use std::io::{Read, Seek, SeekFrom};
    const END: u64 = 8 << 20;
    const CALL: &str = "\"name\":\"mcp__claude-in-chrome__";
    let since = since_ms.max(now_ms - USED_MS);
    // The transcripts of a folder written to since then, with when they were.
    let lately = |dir: std::path::PathBuf| {
        let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
        files.filter_map(move |f| {
            let p = f.path();
            let at = f.metadata().and_then(|m| m.modified()).ok()?;
            let at = at.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64;
            (p.extension()? == "jsonl" && at >= since).then_some((at, p))
        })
    };
    let mut all: Vec<_> = (std::fs::read_dir(projects).ok()?.flatten())
        .flat_map(|d| lately(d.path()))
        .collect();
    let agents: Vec<_> = (all.iter())
        .flat_map(|(_, p)| lately(p.with_extension("").join("subagents")))
        .collect();
    all.extend(agents);
    all.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    let last = |path: std::path::PathBuf| -> Option<i64> {
        let mut f = std::fs::File::open(path).ok()?;
        let long = f.metadata().ok()?.len();
        f.seek(SeekFrom::Start(long.saturating_sub(END))).ok()?;
        let mut text = Vec::new();
        f.take(END).read_to_end(&mut text).ok()?;
        let text = String::from_utf8_lossy(&text);
        let line = text.lines().rev().find(|l| l.contains(CALL))?;
        let at = serde_json::from_str::<serde_json::Value>(line).ok()?;
        let at = chrono::DateTime::parse_from_rfc3339(at["timestamp"].as_str()?).ok()?;
        Some(at.timestamp_millis())
    };
    // One is enough: the newest that has a call says when.
    let used = |t: &i64| (0..USED_MS).contains(&(now_ms - t));
    all.into_iter()
        .take(40)
        .filter_map(|(_, p)| last(p))
        .find(used)
}

/// What the daemon knows when it decides.
#[derive(Clone, Debug, Default)]
pub struct Situation<'a> {
    pub now_ms: i64,
    /// Claude in Chrome follows Claude Code (the setting, or this switch's choice).
    pub follow: bool,
    /// The user moved Claude in Chrome to another account since the last switch: left there.
    pub by_hand: bool,
    /// Claude Code's account.
    pub target: Option<&'a str>,
    /// The account Claude in Chrome was last moved to.
    pub cic_account: Option<&'a str>,
    /// Claude Code needs Claude in Chrome, or its move costs nothing (`Kept`).
    pub wanted: bool,
    /// A move is running.
    pub moving: bool,
    pub means: Means,
    /// `a11y::state()`: "ready", "restart", "off", "permission", "unsupported".
    pub access: &'a str,
    /// A claude.ai session is saved for the target.
    pub has_session: bool,
    pub pending: Option<&'a Pending>,
}

/// What to do now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Nothing is owed (follow off, moved by hand, a move running).
    Idle,
    /// Claude in Chrome is on the target: whatever was pending is done.
    Done,
    /// Start a move, trying these ways in order.
    Start(Vec<Way>),
    /// A move is owed but cannot run now; why, for the window: "browser" (neither the Connector
    /// nor DevTools), "chrome" (Chrome not reachable through the accessibility until its next
    /// start), "permission" (macOS), "sign_in" (the user signs in to claude.ai), "later" (the next
    /// try is scheduled).
    Hold(&'static str),
}

pub fn decide(s: &Situation) -> Decision {
    let Some(target) = s.target else {
        return Decision::Idle;
    };
    if !s.follow || s.by_hand {
        return Decision::Idle;
    }
    // What is owed stays while one runs: it may be going elsewhere, for the switch before.
    if s.moving {
        return Decision::Idle;
    }
    if s.cic_account == Some(target) {
        return Decision::Done;
    }
    if !s.wanted {
        return Decision::Hold("unused");
    }
    let pending = s.pending.filter(|p| p.to == target);
    let ways = ways(s.means);
    if ways.is_empty() {
        return Decision::Hold(if !s.means.extension && !s.means.devtools {
            "browser"
        } else if s.access == "permission" {
            "permission"
        } else {
            "chrome"
        });
    }
    // claude.ai has no session for the target: signed out, Claude in Chrome could not be signed in again. The
    // user is asked, once.
    if !s.has_session {
        return Decision::Hold("sign_in");
    }
    if let Some(p) = pending {
        match p.next_ms {
            // Waits for the user, unless what they had to do is visibly done.
            None => {
                let granted = p.cause == Some(Cause::Permission) && s.access == "ready";
                if !granted {
                    return Decision::Hold(if p.cause == Some(Cause::Permission) {
                        "permission"
                    } else {
                        "sign_in"
                    });
                }
            }
            Some(t) if s.now_ms < t => {
                let absent = p.cause == Some(Cause::Absent);
                return Decision::Hold(if absent { "absent" } else { "later" });
            }
            Some(_) => {}
        }
    }
    Decision::Start(ways)
}

#[cfg(test)]
mod tests {
    use super::*;

    const READY: Means = Means {
        extension: true,
        access: true,
        devtools: false,
    };

    fn at<'a>(pending: Option<&'a Pending>) -> Situation<'a> {
        Situation {
            now_ms: 1_000_000,
            follow: true,
            target: Some("b"),
            cic_account: Some("a"),
            means: READY,
            access: "ready",
            wanted: true,
            has_session: true,
            pending,
            ..Situation::default()
        }
    }

    #[test]
    fn devtools_first_then_the_accessibility() {
        let all = Means {
            extension: true,
            access: true,
            devtools: true,
        };
        assert_eq!(ways(all), vec![Way::DevTools, Way::Access]);
        assert_eq!(ways(READY), vec![Way::Access]);
        // The accessibility way needs the Connector, for claude.ai's session.
        assert_eq!(
            ways(Means {
                extension: false,
                access: true,
                devtools: true
            }),
            vec![Way::DevTools]
        );
        assert!(ways(Means {
            extension: true,
            access: false,
            devtools: false
        })
        .is_empty());
    }

    #[test]
    fn a_move_starts_when_owed() {
        assert_eq!(decide(&at(None)), Decision::Start(vec![Way::Access]));
        let mut s = at(None);
        s.cic_account = Some("b");
        assert_eq!(decide(&s), Decision::Done);
        s.cic_account = None;
        s.follow = false;
        assert_eq!(decide(&s), Decision::Idle);
        s.follow = true;
        s.by_hand = true;
        assert_eq!(decide(&s), Decision::Idle);
        s.by_hand = false;
        s.moving = true;
        assert_eq!(decide(&s), Decision::Idle);
        // Back to where it was while it goes elsewhere: that is not done yet.
        s.cic_account = Some("b");
        assert_eq!(decide(&s), Decision::Idle);
    }

    #[test]
    fn no_way_now_waits_without_failing() {
        let mut s = at(None);
        s.access = "restart";
        s.means.access = false;
        assert_eq!(decide(&s), Decision::Hold("chrome"));
        s.access = "permission";
        assert_eq!(decide(&s), Decision::Hold("permission"));
        s.means = Means::default();
        assert_eq!(decide(&s), Decision::Hold("browser"));
        // DevTools already allowed is enough.
        s.means.devtools = true;
        assert_eq!(decide(&s), Decision::Start(vec![Way::DevTools]));
    }

    #[test]
    fn retries_later_and_later() {
        let mut p = Pending::new("b", 1_000_000);
        assert_eq!(decide(&at(Some(&p))), Decision::Start(vec![Way::Access]));
        p.failed(Cause::Slow, "timeout", 1_000_000);
        assert_eq!(p.next_ms, Some(1_060_000));
        assert_eq!(decide(&at(Some(&p))), Decision::Hold("later"));
        let mut s = at(Some(&p));
        s.now_ms = 1_060_000;
        assert_eq!(decide(&s), Decision::Start(vec![Way::Access]));
        let waits: Vec<i64> = (1..=7).map(retry_in).collect();
        assert_eq!(
            waits,
            vec![60_000, 300_000, 900_000, 3_600_000, 21_600_000, 21_600_000, 21_600_000]
        );
        // A new chance (the same account switched to again, Chrome started) tries at once.
        p.nudge(1_000_500);
        assert_eq!(p.next_ms, Some(1_000_500));
        // A pending move for another account does not hold this one.
        let other = Pending {
            to: "c".into(),
            next_ms: None,
            cause: Some(Cause::SignIn),
            ..Pending::default()
        };
        assert_eq!(
            decide(&at(Some(&other))),
            Decision::Start(vec![Way::Access])
        );
    }

    #[test]
    fn what_needs_the_user_waits_for_them() {
        let mut p = Pending::new("b", 0);
        p.failed(Cause::SignIn, "claude.ai was not signed in to", 0);
        assert_eq!(p.next_ms, None);
        assert_eq!(decide(&at(Some(&p))), Decision::Hold("sign_in"));
        // A switch back to the same account does not ask again.
        p.nudge(5);
        assert_eq!(p.next_ms, None);
        // The user signed in: at once.
        p.solved(7);
        assert_eq!(decide(&at(Some(&p))), Decision::Start(vec![Way::Access]));

        let mut p = Pending::new("b", 0);
        p.failed(
            Cause::Permission,
            "Claude Bascule is not allowed to use the accessibility",
            0,
        );
        let mut s = at(Some(&p));
        s.access = "permission";
        s.means.access = false;
        assert_eq!(decide(&s), Decision::Hold("permission"));
        // Granted: the next look sees it and moves.
        s.access = "ready";
        s.means.access = true;
        assert_eq!(decide(&s), Decision::Start(vec![Way::Access]));
    }

    #[test]
    fn without_a_session_nothing_is_signed_out() {
        let mut s = at(None);
        s.has_session = false;
        assert_eq!(decide(&s), Decision::Hold("sign_in"));
        // With a session saved since, it moves.
        s.has_session = true;
        assert_eq!(decide(&s), Decision::Start(vec![Way::Access]));
    }

    #[test]
    fn a_move_nobody_needs_waits() {
        let mut p = Pending::new("b", 0);
        let mut s = at(Some(&p));
        s.wanted = false;
        // Whatever else is missing, and where it is not known: at the first start too.
        for (cic, means) in [
            (Some("a"), READY),
            (None, READY),
            (Some("a"), Means::default()),
        ] {
            (s.cic_account, s.means) = (cic, means);
            assert_eq!(decide(&s), Decision::Hold("unused"));
        }
        s.cic_account = Some("b");
        assert_eq!(decide(&s), Decision::Done);
        // One that failed waits for its turn, needed or not.
        p.failed(Cause::Other, "x", 1_000_000);
        assert_eq!(decide(&at(Some(&p))), Decision::Hold("later"));
    }

    #[test]
    fn a_session_that_needs_it_does_not_wait_for_the_next_try() {
        const MIN: i64 = 60_000;
        let mut p = Pending::new("b", 0);
        for _ in 0..5 {
            p.failed(Cause::Other, "x", 0);
        }
        // Tried a moment ago: one that always fails would hold every call.
        p.called(4 * MIN);
        assert_eq!(p.next_ms, Some(360 * MIN));
        p.called(6 * MIN);
        assert_eq!(p.next_ms, Some(6 * MIN));
        // Only the user can help.
        p.failed(Cause::SignIn, "x", 6 * MIN);
        p.called(600 * MIN);
        assert_eq!(p.next_ms, None);
        // It is not there: looked for again in an hour, or when the browser comes back, not for each call.
        let mut p = Pending::new("b", 1_000_000);
        p.failed(Cause::Absent, "x", 1_000_000);
        p.called(1_000_000 + 59 * MIN);
        assert_eq!(p.next_ms, Some(1_000_000 + 60 * MIN));
        assert_eq!(decide(&at(Some(&p))), Decision::Hold("absent"));
        p.nudge(1_000_000);
        assert_eq!(decide(&at(Some(&p))), Decision::Start(vec![Way::Access]));
    }

    #[test]
    fn a_session_needs_it_for_a_day() {
        let day = USED_MS;
        let used = |t: Option<i64>, now: i64| {
            let k = Kept {
                used_ms: t,
                ..Kept::default()
            };
            k.used(now)
        };
        assert!(!used(None, day));
        assert!(used(Some(5), 5) && used(Some(5), day) && !used(Some(5), day + 5));
    }

    #[test]
    fn transcripts_say_when_a_session_used_it() {
        let root = std::env::temp_dir().join(format!("bascule-use-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("-work")).unwrap();
        let now = crate::observe::now_ms();
        let at = |ms: i64| {
            let t = chrono::DateTime::from_timestamp_millis(now - ms).unwrap();
            t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        };
        let call = |ms: i64, tool: &str| {
            let content =
                serde_json::json!([{"type": "tool_use", "id": "t", "name": tool, "input": {}}]);
            let line = serde_json::json!({"type": "assistant", "timestamp": at(ms),
                "message": {"role": "assistant", "content": content}});
            format!("{line}\n")
        };
        let write =
            |name: &str, text: String| std::fs::write(root.join("-work").join(name), text).unwrap();
        const HOUR: i64 = 3_600_000;
        let day = now - 24 * HOUR;
        assert_eq!(last_use(&root, day, now), None);
        // Another tool, a text that only names it, a call of two days ago.
        let said = "{\"type\": \"user\", \"text\": \"mcp__claude-in-chrome__navigate\"}\n";
        write("a.jsonl", call(HOUR, "mcp__other__navigate") + said);
        write(
            "b.jsonl",
            call(48 * HOUR, "mcp__claude-in-chrome__navigate"),
        );
        assert_eq!(last_use(&root, day, now), None);
        // The last call of a session counts, not the first one.
        let two = call(30 * HOUR, "mcp__claude-in-chrome__computer")
            + &call(2 * HOUR, "mcp__claude-in-chrome__find");
        write("c.jsonl", two + &call(HOUR, "Bash"));
        let last = last_use(&root, day, now).unwrap();
        assert!((now - last - 2 * HOUR).abs() < 1000);
        // Nothing was written since the last look.
        assert_eq!(last_use(&root, now + HOUR, now), None);
        // An agent's own transcript, next to its session's.
        std::fs::remove_file(root.join("-work/c.jsonl")).unwrap();
        assert_eq!(last_use(&root, day, now), None);
        std::fs::create_dir_all(root.join("-work/a/subagents")).unwrap();
        write(
            "a/subagents/agent-1.jsonl",
            call(HOUR, "mcp__claude-in-chrome__computer"),
        );
        assert!(last_use(&root, day, now).is_some());
        assert_eq!(last_use(&root.join("nowhere"), day, now), None);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_worst_cause_decides() {
        assert_eq!(worst(&[Cause::Slow, Cause::Chrome]), Cause::Chrome);
        assert_eq!(worst(&[Cause::Other, Cause::SignIn]), Cause::SignIn);
        assert_eq!(worst(&[]), Cause::Other);
    }

    /// Every message a move can fail with has its cause: the Linux helper's, the Windows and
    /// macOS flow's, the DevTools way's and the service's own.
    #[test]
    fn each_error_has_its_cause() {
        let cases: &[(&str, Cause)] = &[
            // a11y_linux.py
            ("Anthropic asks to sign in to claude.ai again", Cause::Reauth),
            ("Chrome is not on the desktop's accessibility bus", Cause::Chrome),
            ("Claude in Chrome's options are not visible", Cause::Chrome),
            ("Claude in Chrome's options did not load", Cause::Other),
            ("Claude in Chrome did not sign out", Cause::Other),
            ("Claude in Chrome did not offer to sign in", Cause::Other),
            (crate::a11y::LEFT, Cause::Other),
            (crate::a11y::UNNAMED, Cause::Other),
            ("claude.ai was not signed in to", Cause::SignIn),
            ("claude.ai's sign-in page did not open", Cause::Other),
            (
                "claude.ai is not signed in with bob@example.com in this browser",
                Cause::SignIn,
            ),
            ("claude.ai's consent was not accepted", Cause::Other),
            ("no GLib bindings for Python: x", Cause::Chrome),
            // a11y_flow.rs (Windows, macOS)
            ("no Chrome window is on the accessibility tree", Cause::Chrome),
            // a11y.rs
            ("the desktop's accessibility did not answer in time", Cause::Slow),
            ("no answer from the accessibility helper", Cause::Slow),
            (
                "Claude Bascule is not allowed to use the accessibility (System Settings, Privacy & Security, Accessibility)",
                Cause::Permission,
            ),
            // cdp.rs
            ("the connection to Chrome closed", Cause::Slow),
            ("the sign-in did not finish", Cause::Other),
            ("Claude in Chrome does not show x after signing in", Cause::Other),
            // web.rs
            (
                "claude.ai stayed on a in the browser: b's saved session has expired",
                Cause::SignIn,
            ),
            (
                "no claude.ai session saved for b: sign it in in the browser once",
                Cause::SignIn,
            ),
            ("not connected to Chrome", Cause::Slow),
            ("timeout", Cause::Slow),
            (
                "Claude in Chrome's options opened in another profile of the browser",
                Cause::Absent,
            ),
        ];
        for (e, c) in cases {
            assert_eq!(cause(e), *c, "{e}");
        }
        // The Linux helper still says these (a renamed message would lose its cause).
        let helper = include_str!("a11y_linux.py");
        for (e, _) in &cases[..13] {
            let head = e
                .split(':')
                .next()
                .unwrap()
                .replace("bob@example.com", "%s");
            assert!(
                helper.contains(&head),
                "a11y_linux.py no longer says {head:?}"
            );
        }
        let flow = include_str!("a11y_flow.rs");
        assert!(flow.contains(cases[13].0));
    }
}
