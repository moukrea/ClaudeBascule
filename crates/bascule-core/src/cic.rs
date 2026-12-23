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
        self.next_ms = if cause.needs_user() {
            None
        } else {
            Some(now_ms + retry_in(self.failures))
        };
    }

    /// Something changed that may let the move run (a new switch to the same account, Chrome
    /// started again, the accessibility back): try at once, unless only the user can help.
    pub fn nudge(&mut self, now_ms: i64) {
        if !self.cause.is_some_and(Cause::needs_user) {
            self.next_ms = Some(now_ms);
        }
    }

    /// What the user had to do is done (claude.ai signed in with the account, the permission
    /// granted): try at once.
    pub fn solved(&mut self, now_ms: i64) {
        self.next_ms = Some(now_ms);
    }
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
    /// A move is running.
    pub moving: bool,
    pub means: Means,
    /// `a11y::state()`: "ready", "restart", "off", "permission", "unsupported".
    pub access: &'a str,
    /// A claude.ai session is saved for the target.
    pub has_session: bool,
    /// The user was already asked to sign the target in to claude.ai, and has not yet.
    pub sign_in_asked: bool,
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
    if s.cic_account == Some(target) {
        return Decision::Done;
    }
    if s.moving {
        return Decision::Idle;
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
    // claude.ai has no session for the target: the move would open claude.ai's sign-in page.
    // Asked once; it waits for the user after that.
    if !s.has_session && s.sign_in_asked {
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
            Some(t) if s.now_ms < t => return Decision::Hold("later"),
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
    fn asks_to_sign_in_once() {
        let mut s = at(None);
        s.has_session = false;
        // The first move opens claude.ai's sign-in page (the user is asked there).
        assert_eq!(decide(&s), Decision::Start(vec![Way::Access]));
        s.sign_in_asked = true;
        assert_eq!(decide(&s), Decision::Hold("sign_in"));
        // With a session saved since, it moves.
        s.has_session = true;
        assert_eq!(decide(&s), Decision::Start(vec![Way::Access]));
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
        ];
        for (e, c) in cases {
            assert_eq!(cause(e), *c, "{e}");
        }
        // The Linux helper still says these (a renamed message would lose its cause).
        let helper = include_str!("a11y_linux.py");
        for (e, _) in &cases[..11] {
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
        assert!(flow.contains(cases[11].0));
    }
}
