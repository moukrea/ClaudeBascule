//! Whatever starts the browser, the next move of Claude in Chrome can reach it: its desktop entries, the
//! desktop's accessibility and the connection Chrome allowed are looked at in the background. When only a
//! gesture of the user helps, they are asked for that one, once.

use super::strings::tr;
use super::Daemon;
use crate::a11y::{Access, Watch, Whose};
use crate::alive;
use crate::observe::now_ms;
use crate::paths::Paths;
use crate::platform::Browser;
use crate::question::Question;
use crate::sync::Raised;
use crate::web::WebHub;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// What a look keeps for the next one.
#[derive(Default)]
pub(super) struct Reach {
    watch: Watch,
    /// The desktop entries as they were once brought up to date, and for which browser.
    #[cfg(target_os = "linux")]
    entries: Option<(u64, Option<String>)>,
    /// What the disk refused, said once.
    #[cfg(target_os = "linux")]
    refused: Option<String>,
    /// When the browser's Developer mode was looked at, whether it stops the Connector, and how many times
    /// that was since it left.
    developer: Option<(Instant, bool, u32)>,
    /// claude.ai's sessions, where only Chrome's DevTools say them.
    sessions: crate::web::devtools::Seen,
    /// The last thing said of a connection to Chrome that was not allowed, and since when.
    refusal: Option<(String, Instant)>,
    /// The browsers that have their link to this program, and when that was looked at.
    #[cfg(unix)]
    linked: Option<(Vec<String>, Instant)>,
}

/// How often things are looked at when nothing says that they moved, and while a browser that was started
/// again is expected on the accessibility bus.
const EVERY: Duration = Duration::from_secs(30);
const SOON: Duration = Duration::from_secs(3);

/// What the user was asked, in the state folder: an update does not ask again.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Kept {
    /// Chrome let Claude Bascule use its DevTools once.
    pub(super) control: bool,
    pub(super) asked: BTreeMap<String, Asked>,
}

/// A gesture the user was asked for: what it was about, when, and how many times in a row.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Asked {
    pub(super) about: String,
    at_ms: i64,
    times: u32,
}

impl Asked {
    /// Whether to leave the user alone: it is the same, or they were asked lately. Longer each time: what
    /// was done did not help.
    fn covers(&self, about: &str, now: i64) -> bool {
        const DAY_MS: i64 = 20 * 3_600_000;
        let days = 3_i64.pow(self.times.saturating_sub(1).min(4));
        self.about == about || (0..days * DAY_MS).contains(&(now - self.at_ms))
    }
}

impl Kept {
    fn file(paths: &Paths) -> std::path::PathBuf {
        paths.state.join("reach.json")
    }

    pub(super) fn load(paths: &Paths) -> Kept {
        std::fs::read_to_string(Kept::file(paths))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    fn save(&self, paths: &Paths) {
        let _ = crate::store::atomic_write(&Kept::file(paths), &json!(self));
    }
}

/// The gesture that is missing, which only the user can make.
#[derive(Clone, Debug, PartialEq)]
enum Gesture {
    /// The browser started without its accessibility: this run of it.
    Restart(String),
    /// Something to install, or a session to open again (`a11y::is_missing`).
    Missing(String),
    /// Developer mode, without which Chrome stops the Connector.
    Developer,
    /// Chrome's DevTools without a Connector: each run of it asks them to allow the connection.
    Allow(String),
}

impl Gesture {
    /// Its name in the journal, and what it is about: asked again only about something else.
    fn key(&self) -> (&'static str, String) {
        match self {
            Gesture::Restart(run) => ("restart", run.clone()),
            Gesture::Missing(what) => ("missing", what.clone()),
            Gesture::Developer => ("developer", String::new()),
            Gesture::Allow(run) => ("allow", run.clone()),
        }
    }
}

/// What to ask for, from what is known of the browser. A move waits for its accessibility: it runs by
/// itself once the user has done it.
fn missing(hub: &WebHub, kept: &Kept, now: i64) -> Option<Gesture> {
    use crate::cic::Wait;
    if hub.developer_off {
        return Some(Gesture::Developer);
    }
    if hub.restarting {
        return None;
    }
    if !hub.connected(now) {
        // The browser is there, and that is how they had it follow.
        let waits = [hub.cic_hold, hub.web_hold].contains(&Some(Wait::Browser));
        let run = hub
            .cdp_run
            .clone()
            .filter(|_| kept.control && !hub.devtools && waits);
        return run.map(Gesture::Allow);
    }
    let waits = hub.cic_hold == Some(Wait::Chrome);
    let state = hub.a11y_state.as_str();
    match state {
        _ if !waits => None,
        "restart" => crate::opener::run_of(hub.browser_pid?).map(Gesture::Restart),
        s if crate::a11y::is_missing(s) => Some(Gesture::Missing(s.into())),
        _ => None,
    }
}

impl Daemon {
    /// Look at how the browser can be reached, in the background: every 30 s, and at once when the
    /// desktop's accessibility started or the browser did (its Connector is there).
    pub(super) fn reach_tick(&mut self) {
        let pid = {
            let hub = self.web.lock().unwrap();
            hub.browser_pid.filter(|_| hub.connected(now_ms()))
        };
        if pid.is_some() && pid != self.reach_pid {
            self.reach_at = None;
            // It may still be joining the desktop's accessibility.
            let soon = Instant::now() + Duration::from_secs(15);
            self.reach_soon = self.reach_soon.max(Some(soon));
        }
        self.reach_pid = pid;
        let moved = || self.reach.try_lock().is_ok_and(|r| r.watch.moved());
        let soon = self.reach_soon.is_some_and(|t| Instant::now() < t);
        let every = if soon { SOON } else { EVERY };
        if self.reach_at.is_some_and(|t| t.elapsed() < every) && !moved() {
            return;
        }
        let Some(busy) = Raised::take(&self.reach_busy) else {
            return;
        };
        self.reach_at = Some(Instant::now());
        let now = now_ms();
        let (settings, active) = (self.follows(), self.active());
        let (reach, web) = (self.reach.clone(), self.web.clone());
        let paths = self.paths.clone();
        let _ = alive::spawn("look at chrome", move || {
            let _busy = busy;
            let (there, pid, known, cic, absent, place) = {
                let hub = web.lock().unwrap();
                let there = hub.connected(now);
                let pid = hub.browser_pid.filter(|_| there);
                let known = there || hub.browser.is_some();
                let (_, cic) = hub.cic.follow(settings, active.as_deref());
                let absent = hub.cic_here == Some(false);
                (there, pid, known, cic, absent, hub.cic.place.clone())
            };
            let browser =
                crate::opener::of_process(pid).or_else(|| crate::platform::chosen_browser(&paths));
            let mut reach = reach.lock().unwrap();
            if there {
                reach.developer = None;
            }
            let developer_off = !there && reach.developer_off(browser.as_ref(), &paths);
            let mut notes = reach.links(&paths);
            // Claude in Chrome follows, and the Connector is there, or was once: a browser it was never in
            // is left as it is.
            let wanted = cic
                && (known || prepared(browser.as_ref()))
                && crate::cdp::cic_installed() != Some(false);
            notes.extend(reach.entries(browser.as_ref(), wanted));
            let access = reach.watch.look(&Whose {
                browser,
                pid,
                wanted,
            });
            let said = web.lock().unwrap().cdp_state.clone();
            let stale = reach.stale(&said);
            if access.turned {
                // Its removal turns it off again (`leave.rs`).
                let _ = std::fs::write(crate::leave::turned_on(&paths), "");
            }
            let run = crate::cdp::endpoint().map(|e| {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                e.hash(&mut h);
                format!("{:x}", h.finish())
            });
            let devtools = crate::web::devtools::ready(&web, &paths);
            if devtools && !there {
                // What could not be read is at the next look.
                let _ = crate::web::devtools::look(&web, &paths, &mut reach.sessions);
            }
            // It was not in the browser when a move looked for it: it may be by now.
            let here = absent.then(|| {
                let all = crate::place::places(&paths, place.as_deref());
                all.iter().any(|p| p.has(crate::cdp::CIC_ID))
            });
            let mut hub = web.lock().unwrap();
            hub.cic_here = here.or(hub.cic_here);
            hub.notes.extend(notes);
            hub.cdp_run = run;
            if stale && hub.cdp_state == said {
                hub.cdp_state.clear();
            }
            hub.developer_off = developer_off;
            hub.reachable(access, devtools);
        });
    }

    /// They did it: the next time is another one.
    pub(super) fn reach_done(&mut self, gesture: &str) {
        if self.reach_kept.asked.remove(gesture).is_some() {
            self.reach_kept.save(&self.paths);
        }
    }

    /// Ask the user for the gesture that is missing (`missing`), once: with its button where a
    /// notification takes a click, while somebody is at the computer, and not twice in a day.
    pub(super) fn reach_ask(&mut self, now: i64) {
        let (wants, connected, whole, devtools) = {
            let hub = self.web.lock().unwrap();
            if hub.devtools && !self.reach_kept.control {
                self.reach_kept.control = true;
                self.reach_kept.save(&self.paths);
            }
            let whole = !crate::a11y::is_missing(&hub.a11y_state);
            let wants = missing(&hub, &self.reach_kept, now);
            (wants, hub.connected(now), whole, hub.devtools)
        };
        if devtools {
            self.reach_done("allow");
        }
        if connected {
            self.reach_done("developer");
            if whole {
                self.reach_done("missing");
            }
        }
        let Some(g) = wants else {
            self.reach_since = None;
            return;
        };
        let (kind, about) = g.key();
        // Right after a start, or a switch, it may be about to come by itself.
        let since = match &self.reach_since {
            Some((k, at)) if k == kind => *at,
            _ => {
                self.reach_since = Some((kind.to_string(), now));
                now
            }
        };
        let asked = self.reach_kept.asked.get(kind).cloned();
        let asked = asked.unwrap_or_default();
        if (asked.times > 0 && asked.covers(&about, now))
            || self.sitting.is_some()
            || self.opening.is_some()
            || (now - self.started_ms).abs() < self.quiet_start_ms
            || (now - since).abs() < 60_000
            || self.somebody(now) != Some(true)
        {
            return;
        }
        let asked = Asked {
            about,
            at_ms: now,
            times: asked.times + 1,
        };
        self.reach_kept.asked.insert(kind.into(), asked);
        self.reach_kept.save(&self.paths);
        self.event(
            "cic.ask",
            json!({"what": kind, "state": self.web.lock().unwrap().a11y_state}),
        );
        let q = self.reach_question(&g);
        if q.call.is_empty() {
            self.notify_you(&q.title, &q.body, true);
        } else {
            self.put_question(q);
        }
    }

    fn reach_question(&self, g: &Gesture) -> Question {
        let lang = self.lang();
        let pid = self.web.lock().unwrap().browser_pid;
        let browser = crate::opener::of_process(pid)
            .or_else(|| crate::platform::chosen_browser(&self.paths))
            .map_or("Chrome".to_string(), |b| b.name);
        let short = ["Google ", "Microsoft "]
            .iter()
            .find_map(|maker| browser.strip_prefix(maker))
            .unwrap_or(&browser);
        let t = |k: &str| tr(&lang, k).replace("{b}", short);
        let (title, body, button, call) = match g {
            Gesture::Restart(_) => (
                "reach_restart",
                "reach_restart_body",
                "reach_restart_go",
                "browser.restart",
            ),
            Gesture::Missing(what) => {
                let body = match what.as_str() {
                    "no_python" => "reach_no_python",
                    "no_gi" => "reach_no_gi",
                    "no_bus" => "reach_no_bus",
                    _ => "reach_no_answer",
                };
                ("reach_missing", body, "open", "")
            }
            Gesture::Developer => ("reach_developer", "reach_developer_body", "open", ""),
            Gesture::Allow(_) => (
                "reach_allow",
                "reach_allow_body",
                "reach_allow_go",
                "cdp.connect",
            ),
        };
        Question {
            title: t(title),
            body: t(body),
            button: t(button),
            account: None,
            call: call.into(),
        }
    }

    /// The user clicked « Restart Chrome »: it closes, and starts again with its tabs, on its own.
    pub(super) fn restart_browser(&mut self) -> Result<Value, String> {
        let now = now_ms();
        let pid = {
            let mut hub = self.web.lock().unwrap();
            if hub.restarting {
                return Ok(json!({"mode": "auto"}));
            }
            if self.browser_taken(&hub, now) {
                return Err("busy".into());
            }
            let pid = hub.browser_pid.filter(|_| hub.connected(now));
            let pid = pid.ok_or("the browser is not connected")?;
            hub.restarting = true;
            pid
        };
        self.event("browser.restart", json!({}));
        let (web, restart) = (self.web.clone(), self.hands.restart.clone());
        let paths = self.paths.clone();
        (self.hands.run)(Box::new(move || {
            let r = restart(&paths, Some(pid));
            let mut hub = web.lock().unwrap();
            hub.restarting = false;
            hub.notes.push_back(match r {
                Ok(()) => ("browser.restarted".into(), json!({})),
                Err(e) => (
                    "browser.restart_failed".into(),
                    json!({"why": e.word(), "error": e.said()}),
                ),
            });
        }));
        Ok(json!({"mode": "auto"}))
    }

    /// It started again: it joins the bus a moment later, and what waited for it runs.
    pub(super) fn browser_restarted(&mut self) {
        self.reach_at = None;
        self.reach_soon = Some(Instant::now() + Duration::from_secs(120));
    }
}

/// Whether its desktop entries were prepared: Claude in Chrome followed here before.
fn prepared(browser: Option<&Browser>) -> bool {
    #[cfg(target_os = "linux")]
    return browser
        .is_some_and(|b| crate::launcher::prepared(&crate::launcher::Places::here(), b.family()));
    #[cfg(not(target_os = "linux"))]
    {
        let _ = browser;
        false
    }
}

type Note = (String, Value);

impl Reach {
    /// Whether Developer mode, turned off, stopped the Connector (`opener::developer_off`), which is not
    /// there. The browser's preferences are read every ten minutes, and each minute right after it left and
    /// for as long as it is so.
    fn developer_off(&mut self, browser: Option<&Browser>, paths: &Paths) -> bool {
        let Some(b) = browser else {
            return false;
        };
        let every = |off: bool, n: u32| Duration::from_secs(if off || n < 3 { 50 } else { 600 });
        if let Some((at, off, n)) = self.developer {
            if at.elapsed() < every(off, n) {
                return off;
            }
        }
        let n = self.developer.map_or(0, |(_, _, n)| n);
        let off = crate::opener::developer_off(b, &paths.home);
        self.developer = Some((Instant::now(), off, n.saturating_add(1)));
        off
    }

    /// Whether a connection to Chrome was refused more than a minute ago: that says nothing of now.
    fn stale(&mut self, said: &str) -> bool {
        if matches!(said, "" | "off" | "available" | "connecting" | "connected") {
            self.refusal = None;
            return false;
        }
        match &self.refusal {
            Some((s, at)) if s == said => at.elapsed() > Duration::from_secs(60),
            _ => {
                self.refusal = Some((said.to_string(), Instant::now()));
                false
            }
        }
    }

    /// Each browser installed can start this program for the Connector (`hosts.rs`), one that came after
    /// Claude Bascule too: looked at when there is a new one, and every ten minutes.
    #[cfg(unix)]
    fn links(&mut self, paths: &Paths) -> Vec<Note> {
        // The installed one only: a build run beside it must not take its browsers.
        let Some(program) = crate::platform::cli_path().filter(|_| crate::update::installed_copy())
        else {
            return vec![];
        };
        let all = crate::platform::browsers();
        let ids: Vec<String> = all.iter().map(|b| b.id.clone()).collect();
        let lately = |at: &Instant| at.elapsed() < Duration::from_secs(600);
        if matches!(&self.linked, Some((seen, at)) if *seen == ids && lately(at)) {
            return vec![];
        }
        self.linked = Some((ids, Instant::now()));
        let new = crate::hosts::register(&paths.home, &program, &all);
        if new.is_empty() {
            return vec![];
        }
        vec![("web.linked".into(), json!({"browsers": new}))]
    }

    #[cfg(not(unix))]
    fn links(&mut self, _: &Paths) -> Vec<Note> {
        vec![]
    }

    /// Linux: the browsers' desktop entries follow their packages, and the one Claude Bascule works with
    /// gets its own when `wanted`. Read again only when one of them changed.
    #[cfg(target_os = "linux")]
    fn entries(&mut self, browser: Option<&Browser>, wanted: bool) -> Vec<Note> {
        let places = crate::launcher::Places::here();
        let family = browser.filter(|_| wanted).map(|b| b.family().to_string());
        if self.entries == Some((places.stamp(), family.clone())) {
            return vec![];
        }
        let done = crate::launcher::prepare(&places, |f| family.as_deref() == Some(f));
        // Tried again at the next look when the disk refused.
        self.entries = done.error.is_none().then(|| (places.stamp(), family));
        let news =
            done.error != self.refused || !done.written.is_empty() || !done.removed.is_empty();
        self.refused = done.error.clone();
        if done.nothing() || !news {
            return vec![];
        }
        vec![(
            "cic.prepared".into(),
            json!({"launchers": done.written.len(), "written": done.written,
                "removed": done.removed, "error": done.error}),
        )]
    }

    #[cfg(not(target_os = "linux"))]
    fn entries(&mut self, _: Option<&Browser>, _: bool) -> Vec<Note> {
        vec![]
    }
}

impl WebHub {
    /// How the browser stands now. Reachable again (started with its accessibility, the desktop's bus back,
    /// the permission granted, DevTools allowed): what waited for it runs at once.
    fn reachable(&mut self, access: Access, devtools: bool) {
        let ready = access.state == "ready";
        let newly = (ready && self.a11y_state != "ready") || (devtools && !self.devtools);
        if access.state != self.a11y_state {
            self.notes.push_back((
                "cic.access".into(),
                json!({"from": self.a11y_state, "to": access.state, "error": access.error}),
            ));
        }
        self.a11y_state = access.state;
        self.a11y_error = access.error;
        self.devtools = devtools;
        if newly {
            self.nudge(now_ms());
        }
    }
}
