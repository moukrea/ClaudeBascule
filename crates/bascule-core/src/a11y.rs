//! Driving the Claude in Chrome extension through the system's accessibility, like a screen
//! reader: no Chrome security prompt is involved, so it runs unattended on the user's own browser
//! session.
//!
//! - Linux (AT-SPI, `a11y_linux.py`): Chrome joins the desktop's accessibility bus only when it
//!   starts, and when its environment or the desktop's own switch says so. Claude Bascule sees to both
//!   (`launcher.rs`; `Watch`), without any screen reader; Chrome is never restarted by itself. Its pages'
//!   accessibility is asked for at the move only (the helper reads its windows' attributes, as Orca
//!   does, which makes Chrome turn it on).
//! - Windows (UI Automation, `a11y_win.rs`): nothing to prepare.
//! - macOS (Accessibility API, `a11y_mac.rs`): the user allows Claude Bascule in System Settings
//!   → Privacy & Security → Accessibility.
//!
//! The steps are those of `a11y_flow.rs` everywhere (`Hand`).

#[cfg(target_os = "linux")]
#[path = "a11y_bus.rs"]
mod bus;
#[cfg(target_os = "linux")]
#[path = "a11y_ear.rs"]
mod ear;
#[path = "a11y_flow.rs"]
mod flow;
#[cfg(target_os = "macos")]
#[path = "a11y_mac.rs"]
mod mac;
#[cfg(windows)]
#[path = "a11y_win.rs"]
mod win;

#[cfg(test)]
pub(crate) use flow::UNNAMED;
pub use flow::{cic_options, How, Pages, Plan, Who, Word, CHECKING, SIGNED_OUT, SIGNING_OUT};
pub(crate) use flow::{Flow, CHECK, LEFT, UNSEEN};

#[cfg(target_os = "linux")]
use anyhow::Context;
use anyhow::Result;
#[cfg(target_os = "linux")]
use serde_json::Value;

#[cfg(target_os = "linux")]
const SCRIPT: &str = include_str!("a11y_linux.py");

/// The Python programs the helper may run with: the system's own first, which has the system's GLib
/// bindings. Another one (Homebrew, conda, mise, uv) can come before it in the `PATH`.
#[cfg(target_os = "linux")]
fn pythons() -> Vec<std::path::PathBuf> {
    if crate::platform::not_in_a_test().is_err() {
        return vec![];
    }
    if let Some(stand_in) = std::env::var_os("BASCULE_TEST_PYTHON") {
        return vec![stand_in.into()];
    }
    let mut all = vec![std::path::PathBuf::from("/usr/bin/python3")];
    all.extend(crate::platform::which("python3").filter(|p| *p != all[0]));
    all.retain(|p| p.is_file());
    all
}

#[cfg(target_os = "linux")]
const NO_PYTHON: &str = "python3 is needed to drive Chrome's accessibility";
#[cfg(target_os = "linux")]
const NO_ANSWER: &str = "the desktop's accessibility did not answer in time";
/// How the helper begins what it says without them.
#[cfg(target_os = "linux")]
const NO_BINDINGS: &str = "no GLib bindings";

/// How long the helper has for one answer.
#[cfg(target_os = "linux")]
const WITHIN: std::time::Duration = std::time::Duration::from_secs(20);

/// Run the AT-SPI helper once, with a deadline: a desktop accessibility bus that stops answering must
/// not leave helpers piling up.
#[cfg(target_os = "linux")]
fn run(args: &[&str], env: &[(&str, String)]) -> Result<Value> {
    run_with(&pythons(), args, env)
}

/// The same, with the first of these programs that has the bindings.
#[cfg(target_os = "linux")]
fn run_with(
    programs: &[std::path::PathBuf],
    args: &[&str],
    env: &[(&str, String)],
) -> Result<Value> {
    let mut last = Err(anyhow::anyhow!(NO_PYTHON));
    for program in programs {
        last = run_in(program, args, env);
        if !last.as_ref().is_ok_and(bare) {
            break;
        }
    }
    last
}

/// The helper says that this Python has no GLib bindings.
#[cfg(target_os = "linux")]
fn bare(said: &Value) -> bool {
    let e = said["error"].as_str();
    e.is_some_and(|e| e.starts_with(NO_BINDINGS))
}

#[cfg(target_os = "linux")]
fn run_in(python: &std::path::Path, args: &[&str], env: &[(&str, String)]) -> Result<Value> {
    use std::io::{BufRead, Write};
    use std::process::Stdio;
    let debug = std::env::var_os("BASCULE_A11Y_DEBUG").is_some();
    let mut child = std::process::Command::new(python)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .args(["-I", "-"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(if debug {
            Stdio::inherit()
        } else {
            Stdio::null()
        })
        .spawn()
        .context(NO_PYTHON)?;
    let out = child.stdout.take().context("stdout")?;
    let (tx, rx) = std::sync::mpsc::channel();
    crate::alive::spawn("accessibility", move || {
        let lines = std::io::BufReader::new(out).lines().map_while(Result::ok);
        let said = lines.filter_map(|l| serde_json::from_str::<Value>(&l).ok());
        let _ = tx.send(said.last());
    })?;
    let mut input = child.stdin.take().context("stdin")?;
    let sent = input.write_all(SCRIPT.as_bytes());
    drop(input);
    let said = rx.recv_timeout(WITHIN);
    let _ = child.kill();
    let _ = child.wait();
    match said {
        Ok(Some(v)) => Ok(v),
        Ok(None) => {
            sent?;
            anyhow::bail!("no answer from the accessibility helper")
        }
        Err(_) => anyhow::bail!(NO_ANSWER),
    }
}

/// How the browser stands with the system's accessibility, in a word:
/// - `ready`: a move can press in it now, or once it is open;
/// - `restart` (Linux): it started without its accessibility, and can be reached from its next start;
/// - `off` (Linux): closed, and nothing would have it start with its accessibility: Claude in Chrome does
///   not follow;
/// - `no_python`, `no_gi`, `no_bus`, `no_answer` (Linux): what is missing on this computer;
/// - `permission` (macOS): the user has not allowed Claude Bascule to use the accessibility.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Access {
    pub state: String,
    /// What the system said, when something is missing.
    pub error: Option<String>,
    /// The desktop's switch was turned on just now (Linux): it is turned off again when Claude Bascule is
    /// removed.
    pub turned: bool,
}

impl Access {
    fn new(state: &str) -> Access {
        Access {
            state: state.into(),
            ..Access::default()
        }
    }
}

/// The states in which nothing but the user can help: a program to install, a session to open again.
pub fn is_missing(state: &str) -> bool {
    matches!(state, "no_python" | "no_gi" | "no_bus" | "no_answer")
}

/// The browser a look is about.
#[derive(Clone, Debug, Default)]
pub struct Whose {
    /// The one Claude Bascule works with; None: any of them.
    pub browser: Option<crate::platform::Browser>,
    /// The process the Connector runs in, while it is connected (Linux).
    pub pid: Option<u32>,
    /// A move may need it: on Linux, the desktop's accessibility is kept on.
    pub wanted: bool,
}

/// Looks at the browser's accessibility, without a cost while nothing moves. On Linux the desktop is asked
/// again when its bus started anew, when the browser's processes changed, and every ten minutes (at each look
/// while something is missing: a computer too busy to answer once, a package they install): which
/// applications are on the bus, never a browser's pages (a periodic walk over a big browser can wedge it).
#[derive(Default)]
pub struct Watch {
    #[cfg(target_os = "linux")]
    seen: Option<desk::Seen>,
    /// Says when the desktop's switch falls, while a move may need it.
    #[cfg(target_os = "linux")]
    ear: Option<ear::Ear>,
}

impl Watch {
    pub fn look(&mut self, whose: &Whose) -> Access {
        #[cfg(windows)]
        {
            let _ = whose;
            Access::new("ready")
        }
        #[cfg(target_os = "macos")]
        {
            let _ = whose;
            Access::new(if mac::trusted() {
                "ready"
            } else {
                "permission"
            })
        }
        #[cfg(target_os = "linux")]
        {
            let prepared = whose.browser.as_ref().is_some_and(|b| {
                crate::launcher::prepared(&crate::launcher::Places::here(), b.family())
            });
            let ours = match whose.pid {
                Some(pid) => vec![pid],
                None => browsers_running()
                    .into_iter()
                    .filter(|(pid, cmd)| {
                        let of = |b: &crate::platform::Browser| is_program_of(&cmd[0], b);
                        whose.browser.as_ref().is_none_or(of) && of_the_person(*pid, cmd)
                    })
                    .map(|(pid, _)| pid)
                    .collect(),
            };
            let heard = self.ear.as_ref().is_some_and(|e| e.heard());
            let now = std::time::Instant::now();
            let a = desk::look(
                &mut self.seen,
                heard,
                ours,
                whose,
                prepared,
                now,
                &desk::ask,
            );
            if !whose.wanted || !self.seen.as_ref().is_some_and(|s| s.there()) {
                self.ear = None;
            } else if !self.ear.as_ref().is_some_and(|e| e.there()) {
                self.ear = ear::Ear::listen(&desk::session_bus());
            }
            a
        }
        #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
        {
            let _ = whose;
            Access::new("unsupported")
        }
    }

    /// Whether something moved that is worth a look at once: the desktop's accessibility bus is there, or
    /// was started again, or its switch changed (Linux). Looks at a folder's dates, nothing else.
    pub fn moved(&self) -> bool {
        #[cfg(target_os = "linux")]
        return self.seen.as_ref().is_some_and(|s| s.moved())
            || self.ear.as_ref().is_some_and(|e| e.moved());
        #[cfg(not(target_os = "linux"))]
        false
    }
}

/// The same for a command that asks once.
pub fn look(whose: &Whose) -> Access {
    Watch::default().look(whose)
}

/// The desktop's accessibility bus (Linux): who is on it.
#[cfg(target_os = "linux")]
mod desk {
    use super::*;
    use std::time::{Duration, Instant};

    /// What the helper says of the bus.
    #[derive(Clone, Debug, PartialEq)]
    pub enum Bus {
        /// The desktop's switch, and who is there.
        There {
            on: bool,
            /// The processes, as the bus itself says: a browser too busy to answer is there all the same.
            pids: Vec<u32>,
            /// A browser is there through the program that filters a Flatpak's bus.
            proxied: bool,
        },
        /// What is missing, in a word (`Access`), and as it was said.
        Not(&'static str, String),
        /// Nobody is logged in to a desktop.
        NoDesktop,
    }

    pub struct Seen {
        ours: Vec<u32>,
        wanted: bool,
        /// The bus's sockets.
        sockets: u64,
        /// Since when these processes are there, and when the bus was asked.
        first: Instant,
        at: Instant,
        bus: Bus,
    }

    impl Seen {
        pub fn moved(&self) -> bool {
            self.sockets != sockets()
        }

        /// The bus answered.
        pub fn there(&self) -> bool {
            matches!(self.bus, Bus::There { .. })
        }

        /// A browser that has just started joins the bus a moment later.
        fn due(&self, now: Instant) -> bool {
            let young = now.duration_since(self.first) < Duration::from_secs(180);
            let every = if young && !reached(&self.bus, &self.ours) && !self.ours.is_empty() {
                3
            } else if matches!(self.bus, Bus::Not(..)) {
                25
            } else {
                600
            };
            now.duration_since(self.at) >= Duration::from_secs(every)
        }
    }

    /// Where at-spi-bus-launcher puts the bus's socket: made again each time it starts.
    fn sockets() -> u64 {
        use std::hash::{Hash, Hasher};
        use std::os::unix::fs::MetadataExt;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let dir =
            std::env::var_os("XDG_RUNTIME_DIR").map(|d| std::path::Path::new(&d).join("at-spi"));
        let mut all: Vec<_> = dir
            .and_then(|d| std::fs::read_dir(d).ok())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Some((e.file_name(), e.metadata().ok()?.ino())))
            .collect();
        all.sort();
        all.hash(&mut h);
        h.finish()
    }

    /// Whether one of these processes is there. A Flatpak's programs are all under `/app`.
    fn reached(bus: &Bus, ours: &[u32]) -> bool {
        let Bus::There { pids, proxied, .. } = bus else {
            return false;
        };
        let inside = |pid: &u32| command_of(*pid).is_some_and(|(p, _)| p.starts_with("/app/"));
        ours.iter().any(|p| pids.contains(p)) || (*proxied && ours.iter().any(inside))
    }

    /// The session bus, where the desktop says it is.
    pub fn session_bus() -> String {
        let env = crate::opener::session_env().unwrap_or_default();
        let named = env
            .into_iter()
            .find(|(k, _)| k == "DBUS_SESSION_BUS_ADDRESS");
        named.map(|(_, v)| v).unwrap_or_else(|| {
            let run = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
            format!("unix:path={run}/bus")
        })
    }

    /// What the helper says, and whether it turned the switch on, which it may have done though the rest failed.
    pub fn ask(turn_on: bool) -> (Bus, bool) {
        let desktop = crate::opener::session_env().unwrap_or_default();
        let env: Vec<(&str, String)> = desktop
            .iter()
            .map(|(k, v)| (k.as_str(), v.clone()))
            .collect();
        let args: &[&str] = if turn_on { &["bus", "on"] } else { &["bus"] };
        let said = run(args, &env);
        let turned = said.as_ref().is_ok_and(|v| v["turned"] == true);
        let bus = match read(said) {
            Bus::Not("no_bus" | "no_answer", _) if desktop.is_empty() => Bus::NoDesktop,
            b => b,
        };
        (bus, turned)
    }

    pub fn read(said: Result<Value>) -> Bus {
        let v = match said {
            Ok(v) => v,
            Err(e) => {
                let e = format!("{e:#}");
                let what = match () {
                    _ if e.starts_with(NO_PYTHON) => "no_python",
                    _ if e.starts_with(NO_ANSWER) => "no_answer",
                    _ => "no_bus",
                };
                return Bus::Not(what, e);
            }
        };
        let error = v["error"].as_str().unwrap_or("").to_string();
        if error.starts_with(NO_BINDINGS) {
            return Bus::Not("no_gi", error);
        }
        if v["bus"] != true {
            let late = ["Timeout", "NoReply"].iter().any(|w| error.contains(w));
            return Bus::Not(if late { "no_answer" } else { "no_bus" }, error);
        }
        let all = v["pids"].as_array().into_iter().flatten();
        Bus::There {
            on: v["on"] == true,
            pids: all.filter_map(|p| Some(p.as_u64()? as u32)).collect(),
            proxied: v["proxied"] == true,
        }
    }

    /// Where that leaves the browser whose processes are `ours`.
    pub fn stands(bus: &Bus, ours: &[u32], prepared: bool) -> Access {
        let next = |on: bool| Access::new(if on || prepared { "ready" } else { "off" });
        match bus {
            Bus::Not(what, error) => Access {
                error: Some(error.clone()),
                ..Access::new(what)
            },
            Bus::NoDesktop => next(false),
            Bus::There { on, .. } if ours.is_empty() => next(*on),
            Bus::There { .. } if reached(bus, ours) => Access::new("ready"),
            Bus::There { .. } => Access::new("restart"),
        }
    }

    /// `heard`: the desktop said that its switch changed.
    pub fn look(
        seen: &mut Option<Seen>,
        heard: bool,
        ours: Vec<u32>,
        whose: &Whose,
        prepared: bool,
        now: Instant,
        ask: &dyn Fn(bool) -> (Bus, bool),
    ) -> Access {
        // Nobody needs it, and it was never seen to: nothing is asked.
        if !whose.wanted && !prepared {
            *seen = None;
            return Access::new("off");
        }
        let same = |s: &&Seen| s.ours == ours && s.wanted == whose.wanted;
        let first = seen.as_ref().filter(same).map(|s| s.first);
        if let (Some(_), Some(s)) = (first, seen.as_ref()) {
            if !heard && !s.moved() && !s.due(now) {
                return stands(&s.bus, &s.ours, prepared);
            }
        }
        // Its sockets first: a bus that starts meanwhile is asked again.
        let sockets = sockets();
        let (bus, turned) = ask(whose.wanted);
        let access = stands(&bus, &ours, prepared);
        *seen = Some(Seen {
            bus,
            sockets,
            first: first.unwrap_or(now),
            at: now,
            ours,
            wanted: whose.wanted,
        });
        Access { turned, ..access }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use serde_json::json;
        use std::cell::RefCell;

        fn there(on: bool, pids: &[u32]) -> Bus {
            Bus::There {
                on,
                pids: pids.to_vec(),
                proxied: false,
            }
        }

        #[test]
        fn what_is_missing_is_said() {
            for (said, state) in [
                (Err(anyhow::anyhow!(NO_PYTHON)), "no_python"),
                (Err(anyhow::anyhow!(NO_ANSWER)), "no_answer"),
                (
                    Ok(
                        json!({"bus": null, "error": "no GLib bindings for Python: No module named 'gi'"}),
                    ),
                    "no_gi",
                ),
                (
                    Ok(
                        json!({"bus": false, "error": "org.freedesktop.DBus.Error.ServiceUnknown: …"}),
                    ),
                    "no_bus",
                ),
                (
                    Ok(
                        json!({"bus": false, "error": "g-io-error-quark: Timeout was reached (24)"}),
                    ),
                    "no_answer",
                ),
            ] {
                let a = stands(&read(said), &[7], true);
                assert_eq!(a.state, state);
                assert!(a.error.is_some_and(|e| !e.is_empty()) && is_missing(state));
            }
            // Nobody is logged in: nothing is missing, there is nobody to ask.
            assert_eq!(stands(&Bus::NoDesktop, &[], true).state, "ready");
            let v = json!({"bus": true, "on": true, "pids": [7], "proxied": false, "error": null});
            assert_eq!(read(Ok(v)), there(true, &[7]));
        }

        #[test]
        fn the_browser_is_the_one_claude_bascule_works_with() {
            // Another one is on the bus, this one is not.
            let bus = there(true, &[8]);
            assert_eq!(stands(&bus, &[7], true).state, "restart");
            assert_eq!(stands(&bus, &[7, 8], true).state, "ready");
            // Closed: its next start decides.
            assert_eq!(stands(&bus, &[], false).state, "ready");
            assert_eq!(stands(&there(false, &[]), &[], true).state, "ready");
            assert_eq!(stands(&there(false, &[]), &[], false).state, "off");
        }

        #[test]
        fn the_desktop_is_asked_only_when_something_moved() {
            let asked = RefCell::new(vec![]);
            let now = Instant::now();
            let at = |s: u64| now + Duration::from_secs(s);
            let mut seen = None;
            let mut look = |ours: &[u32], wanted: bool, s: u64, says: Bus| {
                let whose = Whose {
                    wanted,
                    ..Whose::default()
                };
                let before = asked.borrow().len();
                let a = super::look(
                    &mut seen,
                    false,
                    ours.to_vec(),
                    &whose,
                    true,
                    at(s),
                    &|on| {
                        asked.borrow_mut().push(on);
                        (says.clone(), false)
                    },
                );
                (a.state, asked.borrow().len() - before)
            };
            let ready = there(true, &[7]);
            let alone = there(true, &[]);
            assert_eq!(look(&[7], true, 0, alone.clone()), ("restart".into(), 1));
            // It has just started: it may still be joining.
            assert_eq!(look(&[7], true, 30, ready.clone()), ("ready".into(), 1));
            assert_eq!(look(&[7], true, 60, alone.clone()), ("ready".into(), 0));
            assert_eq!(look(&[7], true, 629, alone.clone()), ("ready".into(), 0));
            assert_eq!(look(&[7], true, 631, ready.clone()), ("ready".into(), 1));
            // Closed, then started again.
            assert_eq!(look(&[], true, 640, alone.clone()), ("ready".into(), 1));
            assert_eq!(look(&[9], true, 670, alone.clone()), ("restart".into(), 1));
            for s in [700, 730, 760, 790, 820] {
                assert_eq!(look(&[9], true, s, alone.clone()).1, 1);
            }
            assert_eq!(look(&[9], true, 860, alone.clone()), ("restart".into(), 0));
            // Claude in Chrome no longer follows: the switch is not asked for.
            assert_eq!(look(&[9], false, 870, alone), ("restart".into(), 1));
            drop(look);
            assert_eq!(asked.borrow().last(), Some(&false));
            // The desktop says that its switch fell: it is asked at once.
            let (mut seen, wanted) = (
                None,
                Whose {
                    wanted: true,
                    ..Whose::default()
                },
            );
            let n = std::cell::Cell::new(0);
            let ask = |_: bool| {
                n.set(n.get() + 1);
                (there(true, &[7]), false)
            };
            for (heard, s) in [(false, 0), (false, 1), (true, 2), (false, 3)] {
                super::look(&mut seen, heard, vec![7], &wanted, true, at(s), &ask);
            }
            assert_eq!(n.get(), 2);
            // Nor is anything asked where it never did.
            let ask = |_: bool| -> (Bus, bool) { panic!("asked") };
            let a = super::look(
                &mut None,
                false,
                vec![9],
                &Whose::default(),
                false,
                at(900),
                &ask,
            );
            assert_eq!(a.state, "off");
        }

        /// A computer too busy to answer once, or a package they install: known at the next looks, not ten minutes
        /// later. What the look had turned on is noted all the same.
        #[test]
        fn what_was_missing_is_asked_again_soon() {
            let now = Instant::now();
            let whose = Whose {
                wanted: true,
                ..Whose::default()
            };
            for what in ["no_answer", "no_gi"] {
                let mut seen = None;
                let mut look = |s: u64, says: Bus, turned: bool| {
                    let at = now + Duration::from_secs(s);
                    let ask = |_: bool| (says.clone(), turned);
                    super::look(&mut seen, false, vec![7], &whose, true, at, &ask)
                };
                assert_eq!(look(0, there(true, &[7]), false).state, "ready");
                let not = || Bus::Not(what, "x".into());
                let a = look(601, not(), true);
                assert_eq!((a.state.as_str(), a.turned), (what, true));
                assert_eq!(look(631, there(true, &[7]), false).state, "ready");
                // Then every ten minutes again.
                assert_eq!(look(661, not(), false).state, "ready");
            }
        }
    }
}

/// Linux: whether a browser of this family (`platform::Browser::family`) runs. Elsewhere it is not
/// looked at: None.
pub fn browser_open(family: &str) -> Option<bool> {
    #[cfg(target_os = "linux")]
    return Some(
        browsers_running()
            .iter()
            .any(|(pid, cmd)| is_of(&cmd[0], family) && of_the_person(*pid, cmd)),
    );
    #[cfg(not(target_os = "linux"))]
    {
        let _ = family;
        None
    }
}

/// Whether this browser runs (Linux).
pub(crate) fn runs(b: &crate::platform::Browser) -> bool {
    #[cfg(target_os = "linux")]
    return browsers_running()
        .iter()
        .any(|(pid, cmd)| is_program_of(&cmd[0], b) && of_the_person(*pid, cmd));
    #[cfg(not(target_os = "linux"))]
    {
        let _ = b;
        false
    }
}

/// Whether the process `pid` has a window on the screen (Windows).
pub(crate) fn has_a_window(pid: u32) -> bool {
    #[cfg(windows)]
    return win::has_a_window(pid);
    #[cfg(not(windows))]
    {
        let _ = pid;
        false
    }
}

/// Whether the process `pid` is of the browser `b` (Linux, macOS).
pub(crate) fn is_run_by(pid: u32, b: &crate::platform::Browser) -> bool {
    #[cfg(target_os = "linux")]
    return command_of(pid).is_some_and(|(program, _)| {
        let its = |exe: std::path::PathBuf| exe == std::path::Path::new(&program);
        is_program_of(&program, b) || b.exe.canonicalize().is_ok_and(its)
    });
    // In the same application, wherever its folder really is: another program may stand in for its own.
    #[cfg(target_os = "macos")]
    {
        let folder = |p: &std::path::Path| p.parent()?.canonicalize().ok();
        let its = mac::program(pid as i32).and_then(|p| folder(&p));
        its.is_some() && its == folder(&b.exe)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (pid, b);
        false
    }
}

/// Whether a browser's program (its path) is of this family: Chrome's is `chrome` in each package, and
/// so is Chromium's in some. Another channel is another browser, which Claude Bascule does not know.
#[cfg(target_os = "linux")]
fn is_of(program: &str, family: &str) -> bool {
    let p = program.to_lowercase();
    let channels = ["-beta/", "-unstable/", "-dev/", "-canary/", "-nightly/"];
    if channels.iter().any(|c| p.contains(c)) {
        return false;
    }
    match family {
        "chrome" => p.ends_with("chrome") && !p.contains("chromium"),
        "edge" => p.contains("msedge"),
        other => p.contains(other),
    }
}

/// Whether it is the person's own: a test or a tool runs one with a profile of its own, or without a
/// window, and another user has theirs. They say nothing of the person's.
#[cfg(target_os = "linux")]
fn of_the_person(pid: u32, cmd: &[String]) -> bool {
    let apart = ["--user-data-dir=", "--headless", "--remote-debugging-pipe"];
    let user = |pid: &str| {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        let line = status.lines().find_map(|l| l.strip_prefix("Uid:"))?;
        line.split_whitespace().next().map(str::to_string)
    };
    !cmd.iter().any(|a| apart.iter().any(|o| a.starts_with(o)))
        && user(&pid.to_string()) == user("self")
}

/// Whether a browser's program is this one's: a Flatpak's are all under `/app`.
#[cfg(target_os = "linux")]
pub(crate) fn is_program_of(program: &str, b: &crate::platform::Browser) -> bool {
    is_of(program, b.family()) && program.starts_with("/app/") == b.id.ends_with("-flatpak")
}

/// The main processes of the Chromium-based browsers running (`is_main`) and their command lines, the program
/// first; sorted.
#[cfg(target_os = "linux")]
fn browsers_running() -> Vec<(u32, Vec<String>)> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return out;
    };
    for e in dir.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        let Some((program, args)) = command_of(pid) else {
            continue;
        };
        if is_browser(&program) && is_main(&args) {
            out.push((pid, std::iter::once(program).chain(args).collect()));
        }
    }
    out.sort_unstable();
    out
}

/// The words of a command line (`/proc/<pid>/cmdline`). Chrome writes its own over: one text, its words
/// separated by spaces rather than by NULs (seen with Chrome 159).
#[cfg(target_os = "linux")]
fn words(cmdline: &[u8]) -> Vec<String> {
    let end = cmdline.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
    let text = &cmdline[..end];
    let between = if text.contains(&0) { 0 } else { b' ' };
    text.split(|b| *b == between)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).to_string())
        .collect()
}

/// The program a process runs, and its arguments. By its file: the packages' own launchers give it their
/// name (`exec -a /usr/bin/google-chrome-stable`), which Chrome puts right most times only (not when it was
/// started without a D-Bus address). As its command line names it when the file is not said.
#[cfg(target_os = "linux")]
pub(crate) fn command_of(pid: u32) -> Option<(String, Vec<String>)> {
    let line = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let mut words = words(&line).into_iter();
    let named = words.next()?;
    let file = std::fs::read_link(format!("/proc/{pid}/exe")).ok();
    let file = file.and_then(|p| p.to_str().map(str::to_string));
    // Its package was updated since it started.
    let file = file.map(|p| p.trim_end_matches(" (deleted)").to_string());
    Some((file.unwrap_or(named), words.collect()))
}

/// Whether a program is a Chromium-based browser's.
#[cfg(target_os = "linux")]
fn is_browser(program: &str) -> bool {
    matches!(
        program.rsplit('/').next().unwrap_or(""),
        "chrome"
            | "google-chrome"
            | "chromium"
            | "chromium-browser"
            | "brave"
            | "msedge"
            | "vivaldi-bin"
    )
}

/// The browser that started the process `pid`, or is it: something may stand between them, such as a script
/// that wraps the program the browser starts for its Connector. None: no browser did.
pub fn browser_above(pid: u32) -> Option<u32> {
    #[cfg(target_os = "linux")]
    {
        let up = |p: &u32| crate::platform::parent(*p).filter(|p| *p > 1);
        let browser = |p: &u32| command_of(*p).is_some_and(|(c, _)| is_browser(&c));
        std::iter::successors(Some(pid), up).take(5).find(browser)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        None
    }
}

/// Whether a browser started with these arguments is somebody's: not one of its helpers (`--type=...`), nor one
/// some program drives (without a window, or automated).
#[cfg(target_os = "linux")]
fn is_main(args: &[String]) -> bool {
    let apart = ["--type=", "--headless"];
    let driven = ["--enable-automation", "--remote-debugging-pipe"];
    !args
        .iter()
        .any(|w| apart.iter().any(|a| w.starts_with(a)) || driven.contains(&w.as_str()))
}

/// Linux: whether a Chromium-based browser (only the processes `pids`, when given) is on the
/// desktop's accessibility bus, from the applications listed there. None when it cannot be told
/// (no python3 or GLib bindings, no bus). Elsewhere: None.
pub fn on_bus(pids: &[u32]) -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        let mut env = vec![];
        if !pids.is_empty() {
            let list: Vec<String> = pids.iter().map(u32::to_string).collect();
            env.push(("BASCULE_A11Y_PIDS", list.join(",")));
        }
        match desk::read(run(&["bus"], &env)) {
            desk::Bus::There { pids: there, .. } => Some(pids.iter().any(|p| there.contains(p))),
            _ => None,
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pids;
        None
    }
}

/// Turn the desktop's accessibility off again, unless a screen reader or the like uses it (Linux). Whether it is off.
#[cfg(target_os = "linux")]
pub fn turn_off() -> Result<bool> {
    let desktop = crate::opener::session_env().unwrap_or_default();
    let env: Vec<(&str, String)> = desktop
        .iter()
        .map(|(k, v)| (k.as_str(), v.clone()))
        .collect();
    let said = run(&["bus", "off"], &env)?;
    match said["error"].as_str() {
        Some(e) => anyhow::bail!("{e}"),
        None => Ok(said["on"] != true),
    }
}

/// Have the browser reachable from its next start, as the service does by itself: on Linux its desktop
/// entries (`launcher.rs`; how many were written). macOS: have the system ask for the Accessibility
/// permission, which puts Claude Bascule on its list (the user allows it there; nothing is changed here).
/// Windows: nothing to do.
pub fn prepare(browser: Option<&crate::platform::Browser>) -> Result<usize> {
    crate::platform::not_in_a_test()?;
    #[cfg(target_os = "linux")]
    {
        let ours = |family: &str| browser.is_none_or(|b| b.family() == family);
        let done = crate::launcher::prepare(&crate::launcher::Places::here(), ours);
        if let Some(e) = done.error {
            anyhow::bail!(e);
        }
        Ok(done.written.len())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = browser;
        #[cfg(target_os = "macos")]
        if !mac::trusted() {
            mac::ask();
        }
        Ok(0)
    }
}

/// macOS, when the user asks (« Allow »): show the page of System Settings where they allow Claude
/// Bascule, besides the system's own question (`prepare`), which leads there too. Elsewhere, and once
/// it is allowed, nothing.
pub fn open_settings() -> Result<()> {
    crate::platform::not_in_a_test()?;
    #[cfg(target_os = "macos")]
    if !mac::trusted() {
        // Not through `platform::open_url`, which takes web addresses only: some come from the window.
        let page = "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";
        let opened = std::process::Command::new("open").arg(page).status();
        if !opened.is_ok_and(|s| s.success()) {
            anyhow::bail!(
                "System Settings did not open: look in Privacy & Security, Accessibility"
            );
        }
    }
    Ok(())
}

/// The browser a move works in.
#[derive(Clone, Debug, Default)]
pub struct Browser {
    /// Its program (Windows, macOS). None: any Chromium-based browser.
    pub exe: Option<std::path::PathBuf>,
    /// Its main process; empty: not known, every browser of `exe`.
    pub pids: Vec<u32>,
}

#[cfg(target_os = "linux")]
type Reader = bus::Bus;
#[cfg(target_os = "macos")]
type Reader = mac::Ax;
#[cfg(windows)]
type Reader = win::Uia;
#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
type Reader = flow::Nothing;

/// The program the person has in front, for `back_to`. Where the system gives the keyboard back by itself when a
/// window closes, None (Linux, Windows).
pub(crate) fn front() -> Option<i32> {
    #[cfg(target_os = "macos")]
    return mac::trusted().then(mac::front).flatten();
    #[cfg(not(target_os = "macos"))]
    None
}

/// The page a move opened is closed: that program is in front again (macOS).
pub(crate) fn back_to(was: i32) {
    #[cfg(target_os = "macos")]
    mac::back_to(was);
    #[cfg(not(target_os = "macos"))]
    let _ = was;
}

/// The browser's pages through the system's accessibility, for one move or one consent.
pub struct Hand {
    reader: Reader,
    pages: Pages,
}

impl Hand {
    pub fn new(pages: Pages, browser: &Browser) -> Result<Hand> {
        crate::platform::not_in_a_test()?;
        #[cfg(target_os = "macos")]
        if !mac::trusted() {
            anyhow::bail!("Claude Bascule is not allowed to use the accessibility (System Settings, Privacy & Security, Accessibility)");
        }
        #[cfg(target_os = "macos")]
        let reader = mac::Ax::new(browser);
        #[cfg(any(target_os = "linux", windows))]
        let reader = Reader::new(browser)?;
        #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
        let reader = {
            let _ = browser;
            anyhow::bail!("not on this system")
        };
        Ok(Hand { reader, pages })
    }

    fn flow<T>(
        &mut self,
        open: &mut dyn FnMut() -> bool,
        reload: &mut dyn FnMut(),
        on_stage: &mut dyn FnMut(&str),
        word: &dyn Fn() -> Word,
        run: impl FnOnce(&mut Flow<Reader>) -> std::result::Result<T, String>,
    ) -> Result<T> {
        run(&mut Flow {
            d: &mut self.reader,
            pages: &self.pages,
            open,
            reload,
            on_stage,
            word,
        })
        .map_err(|e| anyhow::anyhow!(e))
    }

    /// Wait for Claude in Chrome's options page, which was just opened: nothing is pressed.
    pub fn show(&mut self) -> Result<()> {
        let word = || Word::Nothing;
        self.flow(&mut || false, &mut || {}, &mut |_| {}, &word, |f| f.shown())
    }

    /// Whom Claude in Chrome is signed in with, from its options page. `reload` has that page loaded again.
    pub fn look(&mut self, email: &str, mut reload: impl FnMut()) -> Result<Who> {
        let word = || Word::Nothing;
        let look = |f: &mut Flow<Reader>| f.look(email);
        self.flow(&mut || false, &mut reload, &mut |_| {}, &word, look)
    }

    /// Claude in Chrome goes to the account claude.ai has just gone to; `SIGNING_OUT` is said before its
    /// Log out is pressed, if it `may`, `SIGNED_OUT` once it is out, and `CHECKING` when claude.ai waits for the
    /// person themselves.
    /// `open` opens its options page again, when another page stays in front of it; `reload` is as above; `word` is what
    /// is known of the consent beside its page.
    #[allow(clippy::too_many_arguments)]
    pub fn resign(
        &mut self,
        email: &str,
        plan: &Plan,
        may: &dyn Fn() -> bool,
        word: &dyn Fn() -> Word,
        mut open: impl FnMut() -> bool,
        mut reload: impl FnMut(),
        mut on_stage: impl FnMut(&str),
    ) -> Result<How> {
        self.flow(&mut open, &mut reload, &mut on_stage, word, |f| {
            f.resign(email, plan, may)
        })
    }

    /// Press Authorize on Claude Code's consent page, open already, only when it names `email`.
    pub fn authorize(&mut self, email: &str) -> Result<()> {
        let word = || Word::Nothing;
        self.flow(&mut || false, &mut || {}, &mut |_| {}, &word, |f| {
            f.authorize(email)
        })
    }
}

/// Press Authorize on Claude Code's consent page for `email` (a sign-in renewal, `renew.rs`): the page
/// at `url` is already open in `browser`, on the account's claude.ai session.
pub fn authorize_code(email: &str, url: &str, browser: &Browser) -> Result<()> {
    Hand::new(Pages::for_sign_in(url), browser)?.authorize(email)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn a_browser_of_a_test_is_not_the_persons() {
        let me = std::process::id();
        let cmd = |args: &str| -> Vec<String> {
            let line = format!("/opt/google/chrome/chrome {args}");
            line.split_whitespace().map(str::to_string).collect()
        };
        for args in ["", "--restore-last-session https://claude.ai/"] {
            assert!(of_the_person(me, &cmd(args)), "{args}");
        }
        for args in [
            "--headless=new",
            "--user-data-dir=/tmp/throwaway",
            "--remote-debugging-pipe",
        ] {
            assert!(!of_the_person(me, &cmd(args)), "{args}");
        }
        // One that is gone meanwhile is nobody's.
        assert!(!of_the_person(u32::MAX, &cmd("")));
    }

    #[test]
    fn the_browsers_people_use_are_told_from_the_others() {
        let main = |line: &[u8]| {
            let mut words = words(line).into_iter();
            let program = words.next().filter(|p| is_browser(p))?;
            let args: Vec<String> = words.collect();
            is_main(&args).then_some((program, args))
        };
        let is = |args: &[&str]| main(args.join("\0").as_bytes()).is_some();
        // Chrome 159 started through google-chrome-stable.
        assert!(is(&[
            "/opt/google/chrome/chrome",
            "--force-renderer-accessibility"
        ]));
        assert!(is(&[
            "/usr/lib64/chromium-browser/chromium-browser",
            "--enable-sync"
        ]));
        assert!(!is(&["/opt/google/chrome/chrome", "--type=renderer"]));
        assert!(!is(&["/opt/google/chrome/chrome", "--headless=new"]));
        assert!(!is(&[
            "/x/chrome",
            "--enable-automation",
            "--user-data-dir=/tmp/p"
        ]));
        assert!(!is(&["/usr/bin/firefox"]));
        // The same once Chrome has written its own title over.
        let own = |line: &str| main(line.as_bytes());
        let (_, args) =
            own("/opt/google/chrome/chrome --force-renderer-accessibility --app=x\0\0\0").unwrap();
        assert_eq!(args, ["--force-renderer-accessibility", "--app=x"]);
        assert!(own("/opt/google/chrome/chrome --type=renderer --lang=fr\0\0").is_none());
        assert!(own("").is_none() && own("\0").is_none());
        assert!(!is(&[]));
    }

    /// The program the browser starts for its Connector may be wrapped, and the browser goes by its launcher's name.
    #[test]
    fn the_browser_is_found_above_what_it_started() {
        use std::os::unix::process::CommandExt;
        let dir = std::env::temp_dir().join(format!("bascule-above-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // A shell under a browser's name, which starts another one, which starts a program.
        let chrome = dir.join("chrome");
        std::fs::copy("/bin/sh", &chrome).unwrap();
        let mut child = std::process::Command::new(&chrome)
            .arg0("/usr/bin/google-chrome-stable")
            .args(["-c", "sh -c 'sleep 60 & echo $!; wait' & wait"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut said = String::new();
        let mut out = std::io::BufReader::new(child.stdout.take().unwrap());
        std::io::BufRead::read_line(&mut out, &mut said).unwrap();
        let last: u32 = said.trim().parse().unwrap();
        assert_eq!(browser_above(last), Some(child.id()));
        assert_eq!(browser_above(child.id()), Some(child.id()));
        let program = command_of(child.id()).unwrap().0;
        assert_eq!(std::path::Path::new(&program), chrome);
        // Nobody's browser started this test.
        assert_eq!(browser_above(std::process::id()), None);
        for pid in [last, child.id()] {
            // SAFETY: a number and a signal, to processes started here.
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
        }
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_browser_is_told_by_its_program() {
        let b = |id: &str| crate::platform::Browser {
            id: id.into(),
            name: String::new(),
            exe: Default::default(),
            page: String::new(),
            extension_dir: None,
            works: true,
        };
        let ids = [
            "chrome",
            "chromium",
            "brave",
            "edge",
            "vivaldi",
            "chrome-flatpak",
            "chromium-flatpak",
        ];
        for (program, id) in [
            ("/opt/google/chrome/chrome", "chrome"),
            ("/app/extra/chrome", "chrome-flatpak"),
            ("/usr/lib64/chromium-browser/chromium-browser", "chromium"),
            ("/app/chromium/chrome", "chromium-flatpak"),
            ("/opt/brave.com/brave/brave", "brave"),
            ("/opt/microsoft/msedge/msedge", "edge"),
            ("/opt/vivaldi/vivaldi-bin", "vivaldi"),
            ("/opt/google/chrome-beta/chrome", ""),
            ("/opt/microsoft/msedge-dev/msedge", ""),
        ] {
            for other in ids {
                assert_eq!(
                    is_program_of(program, &b(other)),
                    other == id,
                    "{program} {other}"
                );
            }
        }
    }

    /// The first Python in the `PATH` may have no GLib bindings: the system's answers.
    #[test]
    fn the_python_that_has_the_bindings_is_used() {
        use std::os::unix::fs::PermissionsExt;
        use std::path::PathBuf;
        let dir = std::env::temp_dir().join(format!("bascule-python-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fake = |name: &str, reads: &str, says: &str| {
            let p = dir.join(name);
            std::fs::write(
                &p,
                format!("#!/bin/sh\n{reads} >/dev/null\necho '{says}'\n"),
            )
            .unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };
        let none = r#"{"bus": null, "error": "no GLib bindings for Python: x"}"#;
        let bare = fake("bare", "cat", none);
        let good = fake("good", "cat", r#"{"bus": true, "on": false, "pids": []}"#);
        let gone = dir.join("gone");
        let ask = |all: &[PathBuf]| match desk::read(run_with(all, &["bus"], &[])) {
            desk::Bus::There { .. } => "there",
            desk::Bus::Not(what, _) => what,
            desk::Bus::NoDesktop => "no desktop",
        };
        assert_eq!(ask(&[bare.clone(), good.clone()]), "there");
        assert_eq!(ask(&[good, bare.clone()]), "there");
        assert_eq!(ask(&[bare]), "no_gi");
        assert_eq!(ask(std::slice::from_ref(&gone)), "no_python");
        assert_eq!(ask(&[]), "no_python");
        // The same for the one that reads the pages, which keeps its input open after the script.
        let script = r#"head -c "$4""#;
        let bare = fake("bare", script, none);
        let good = fake("good", script, r#"{"a": "ready"}"#);
        let lost = |all: &[PathBuf]| {
            let bus = bus::Bus::with(all, &Browser::default());
            bus.map(|b| flow::Desktop::broken(&b))
                .map_err(|e| format!("{e:#}"))
        };
        assert_eq!(lost(&[bare.clone(), good]), Ok(None));
        let why = lost(&[bare]).unwrap().unwrap_or_default();
        assert!(why.starts_with(NO_BINDINGS), "{why}");
        assert!(lost(&[gone]).is_err_and(|e| e.starts_with(NO_PYTHON)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
