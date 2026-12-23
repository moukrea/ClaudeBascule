//! Self-update: the latest GitHub release, compared with this build's version, and its install.
//!
//! An update runs the release's own installer (`install.sh`, `install.ps1`), which tries what it
//! installs, replaces each program in one step, asks the new service whether it is well, and puts
//! the previous programs back when it is not (docs/internals.md, « Updates »). The service
//! downloads and checks everything first (`fetch`), then starts the installer (`run`), on its own
//! or from the « Update » button. `update.json` in the state folder says which update runs and,
//! once it failed, why and when it may be tried again; `trial` watches over a version just
//! installed, and keeps the list of those that did not work here.

mod fetch;
mod run;
mod trial;

pub use fetch::{clear, fetch, Package};
pub use run::{install, installer_command, installer_runs, spawn_detached};
pub use trial::{bad_versions, end_trial, on_start, on_stop, proved, went_back, KEPT, PROVEN};

use crate::paths::Paths;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const REPO: &str = "moukrea/ClaudeBascule";

/// This platform's installer and archive, as the release names them.
pub const INSTALLER: &str = if cfg!(windows) {
    "install.ps1"
} else {
    "install.sh"
};
pub const ARCHIVE: &str = if cfg!(windows) {
    "claude-bascule-windows-x86_64.zip"
} else if cfg!(target_os = "macos") {
    "claude-bascule-macos-universal.tar.gz"
} else {
    "claude-bascule-linux-x86_64.tar.gz"
};

#[derive(Clone, Debug, Serialize, Default)]
pub struct UpdateState {
    pub current: String,
    pub latest: Option<String>,
    pub available: bool,
    pub notes: Option<String>,
    pub url: Option<String>,
    /// When the latest release was published (Unix ms), when GitHub said it.
    pub published_at: Option<i64>,
    /// When GitHub was last asked, and when it last answered.
    pub checked_at: Option<i64>,
    pub answered_at: Option<i64>,
    pub error: Option<String>,
    /// The version the service is installing, while it does.
    pub installing: Option<String>,
    /// The last update this service started on: shown once by the app (« updated to X »).
    pub installed: Option<Attempt>,
    /// The last update that did not install, and why, until a newer version runs.
    pub failed: Option<Attempt>,
    /// What the update that is due waits for.
    pub waits: Option<Waits>,
    /// A build from source (0.0.0): it never updates itself.
    pub source: bool,
    /// Checks in a row GitHub did not answer.
    #[serde(skip)]
    pub silent: u32,
    /// When someone last used the window (`window.used`).
    #[serde(skip)]
    pub used: Option<std::time::Instant>,
    /// When this service first heard of `latest`: what its turn is counted from when GitHub does
    /// not say when it was published.
    #[serde(skip)]
    pub heard_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Waits {
    pub to: String,
    pub r#for: &'static str,
    pub since_ms: i64,
}

impl UpdateState {
    /// A new check's result, keeping what this service knows of its own updates, and what it knew
    /// of the releases when GitHub did not answer.
    pub fn refresh(&mut self, checked: UpdateState) {
        let known = std::mem::take(self);
        *self = UpdateState {
            installing: known.installing,
            installed: known.installed,
            failed: known.failed,
            waits: known.waits,
            used: known.used,
            silent: 0,
            ..checked
        };
        if self.answered_at.is_none() {
            self.silent = known.silent + 1;
            self.latest = known.latest;
            self.available = known.available;
            self.notes = known.notes;
            self.url = known.url;
            self.published_at = known.published_at;
            self.answered_at = known.answered_at;
            self.heard_at = known.heard_at;
        } else if self.latest == known.latest {
            self.published_at = self.published_at.or(known.published_at);
            self.heard_at = known.heard_at;
        } else {
            self.heard_at = self.checked_at;
        }
    }
}

/// `v1.2.3` / `1.2.3` → (1, 2, 3); pre-release suffixes are ignored.
pub fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let v = v.trim().trim_start_matches('v');
    let core = v.split(['-', '+']).next()?;
    let mut it = core.split('.').map(|x| x.parse::<u64>().ok());
    Some((
        it.next()??,
        it.next().flatten().unwrap_or(0),
        it.next().flatten().unwrap_or(0),
    ))
}

pub fn newer(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

fn same(a: &str, b: &str) -> bool {
    parse_version(a).is_some() && parse_version(a) == parse_version(b)
}

/// A build from source: the release sets the version.
pub fn from_source(version: &str) -> bool {
    same(version, "0.0.0")
}

pub fn check(current: &str) -> UpdateState {
    let now = crate::observe::now_ms();
    let mut st = UpdateState {
        current: current.to_string(),
        source: from_source(current),
        checked_at: Some(now),
        ..Default::default()
    };
    match releases() {
        Ok(list) => {
            st.answered_at = Some(now);
            if let Some(latest) = list.first() {
                st.available = newer(&latest.tag, current);
                st.latest = Some(latest.tag.trim_start_matches('v').to_string());
                st.url = latest.url.clone();
                st.published_at = latest.published_at;
                st.notes = Some(notes_since(&list, current));
            } else {
                st.error = Some("no release published yet".into());
            }
        }
        Err(e) => st.error = Some(format!("{e:#}")),
    }
    st
}

#[derive(Debug, Clone, Default)]
pub struct Release {
    pub tag: String,
    pub body: String,
    pub url: Option<String>,
    pub published_at: Option<i64>,
}

/// Published releases (no drafts, no pre-releases: the way a release is taken back) that hold
/// this system's archive, newest version first.
fn releases() -> Result<Vec<Release>> {
    let resp = crate::net::github()
        .get(&crate::net::address(&format!(
            "https://api.github.com/repos/{REPO}/releases?per_page=30"
        )))
        .set("Accept", "application/vnd.github+json")
        .set("User-Agent", &user_agent())
        .timeout(Duration::from_secs(20))
        .call();
    match resp {
        Ok(r) => Ok(parse_releases(&r.into_json()?)),
        // An address shared by many computers used up what GitHub's API gives it in an hour: its
        // website has no such limit.
        Err(ureq::Error::Status(403 | 429, _)) => {
            latest_from_the_website().context("GitHub's API refused for now")
        }
        Err(ureq::Error::Status(code, _)) => anyhow::bail!("GitHub answered HTTP {code}"),
        Err(e) => Err(e).context("GitHub unreachable"),
    }
}

pub(crate) fn user_agent() -> String {
    format!("claude-bascule/{}", env!("CARGO_PKG_VERSION"))
}

fn parse_releases(v: &Value) -> Vec<Release> {
    let is = |r: &Value, k: &str| r.get(k).and_then(Value::as_bool).unwrap_or(false);
    let text = |r: &Value, k: &str| r.get(k).and_then(Value::as_str).map(str::to_string);
    let mut list: Vec<Release> = v
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| !is(r, "draft") && !is(r, "prerelease"))
        // A release may come without the archive of a system whose build was late.
        .filter(|r| {
            r.get("assets").and_then(Value::as_array).is_none_or(|a| {
                [ARCHIVE, INSTALLER]
                    .iter()
                    .all(|f| a.iter().any(|x| x["name"] == *f))
            })
        })
        .filter_map(|r| {
            Some(Release {
                tag: text(r, "tag_name")?,
                body: text(r, "body").unwrap_or_default(),
                url: text(r, "html_url"),
                published_at: text(r, "published_at")
                    .and_then(|t| chrono::DateTime::parse_from_rfc3339(&t).ok())
                    .map(|t| t.timestamp_millis()),
            })
        })
        .filter(|r| parse_version(&r.tag).is_some())
        .collect();
    list.sort_by_key(|r| std::cmp::Reverse(parse_version(&r.tag)));
    list
}

/// The latest release (drafts and pre-releases left out), from the address GitHub's website sends
/// `releases/latest` to.
fn latest_from_the_website() -> Result<Vec<Release>> {
    let resp = crate::net::github()
        .get(&crate::net::address(&format!(
            "https://github.com/{REPO}/releases/latest"
        )))
        .set("User-Agent", &user_agent())
        .timeout(Duration::from_secs(20))
        .call()?;
    let url = resp.get_url().to_string();
    let tag = url
        .rsplit_once("/releases/tag/")
        .map(|(_, t)| t.to_string())
        .filter(|t| parse_version(t).is_some())
        .context("no release in its address")?;
    Ok(vec![Release {
        tag,
        url: Some(url),
        ..Default::default()
    }])
}

/// What changed since `current`: each newer release's notes under `# <version>`, newest first.
pub fn notes_since(list: &[Release], current: &str) -> String {
    let mut out = String::new();
    for r in list.iter().filter(|r| newer(&r.tag, current)).take(15) {
        out.push_str(&format!("# {}\n", r.tag.trim_start_matches('v')));
        for line in r
            .body
            .lines()
            .filter(|l| !l.starts_with("Install or update"))
        {
            out.push_str(line);
            out.push('\n');
        }
        out.push('\n');
    }
    out
}

/// How long after a check the next one comes: an hour, or sooner when GitHub did not answer (the
/// Wi-Fi of a computer that has just woken up is not there yet).
pub fn next_check(silent: u32) -> Duration {
    const MINUTES: [u64; 5] = [1, 2, 5, 15, 60];
    match silent {
        0 => Duration::from_secs(3600),
        n => Duration::from_secs(60 * MINUTES[(n as usize - 1).min(MINUTES.len() - 1)]),
    }
}

/// The longest a machine waits before it takes a new release by itself: they do not all take it at
/// once, and one that does harm can be taken back.
pub const SHARE_MS: i64 = 3 * 3600 * 1000;

/// This machine's part of `SHARE_MS` for that release, from its key (`platform::machine_key`).
pub fn share_ms(key: &str, version: &str) -> i64 {
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(format!("{key}\n{}", version.trim_start_matches('v')).as_bytes());
    let n = h.iter().take(8).fold(0u64, |n, b| (n << 8) | u64::from(*b));
    (n % SHARE_MS as u64) as i64
}

/// An update under way, or the last one that did not install (`update.json`, state folder).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Attempt {
    /// The version that was running.
    pub from: String,
    /// The version being installed (the one installed, once it is).
    pub to: String,
    pub at_ms: i64,
    /// Started by the service on its own, rather than by the « Update » button.
    #[serde(default)]
    pub auto: bool,
    /// Why it did not install, once known.
    #[serde(default)]
    pub failed: Option<String>,
    /// It was tried here, did not work, and `from` was put back.
    #[serde(default)]
    pub back: bool,
    /// When the service may try that version again by itself (a day after `at_ms` for a failure
    /// noted before 0.19).
    #[serde(default)]
    pub again_ms: Option<i64>,
    /// Tries in a row the network cut, when the first failure came, and what the user was told.
    #[serde(default)]
    pub cuts: u32,
    #[serde(default)]
    pub since_ms: Option<i64>,
    #[serde(default)]
    pub told: u8,
    /// The disk had no room for it.
    #[serde(default)]
    pub no_room: bool,
}

/// How long an installer may take before the update counts as failed: it downloads (when it does),
/// waits for another one, tries the new service and puts the previous one back within it.
pub const INSTALL_TIMEOUT_MS: i64 = 20 * 60 * 1000;
/// A version that did not install is tried again on its own after this.
pub const RETRY_MS: i64 = 24 * 3600 * 1000;
/// An update that has failed for this long is told again.
pub const BEHIND_MS: i64 = 3 * RETRY_MS;

/// What a failure is, for what follows it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cause {
    /// The network, or GitHub: nothing says the version is bad.
    Network,
    /// The disk has no room for it.
    Room,
    /// The installer stopped; nothing changed.
    Install,
    /// The new version did not work here: the previous one is back, for good.
    Back,
}

impl Attempt {
    fn may_again(&self) -> i64 {
        self.again_ms.unwrap_or(self.at_ms + RETRY_MS)
    }

    /// The running version installed again, because its install had been cut.
    pub fn repairs(&self) -> bool {
        same(&self.from, &self.to)
    }

    /// Note that this update failed.
    pub fn fail(&mut self, why: String, cause: Cause, now_ms: i64) {
        self.failed = Some(why);
        self.since_ms = self.since_ms.or(Some(now_ms));
        self.back = cause == Cause::Back;
        self.no_room = cause == Cause::Room;
        self.cuts = if cause == Cause::Network {
            self.cuts + 1
        } else {
            0
        };
        let wait = match (cause, self.cuts) {
            (Cause::Network, 1) => 5 * 60_000,
            (Cause::Network, 2) => 15 * 60_000,
            (Cause::Network | Cause::Room, _) => 3_600_000,
            // The service works all the same: a repair that does not take is not worth a restart
            // of it every day.
            _ if self.repairs() && self.since_ms.is_some_and(|t| t < now_ms) => 7 * RETRY_MS,
            _ => RETRY_MS,
        };
        self.again_ms = Some(now_ms + wait);
    }

    /// Which notification this failure calls for, if any: once when a version did not install,
    /// again after three days without it. A network that comes and goes is not worth a word.
    pub fn tell(&mut self, now_ms: i64) -> Option<&'static str> {
        if self.repairs() {
            return None;
        }
        let behind = self.since_ms.is_some_and(|t| now_ms - t >= BEHIND_MS);
        if behind && self.told < 2 {
            self.told = 2;
            return Some("update_behind");
        }
        if self.cuts == 0 && self.told == 0 {
            self.told = 1;
            return Some(if self.no_room {
                "update_no_room"
            } else {
                "update_failed"
            });
        }
        None
    }
}

pub fn attempt_file(paths: &Paths) -> PathBuf {
    paths.state.join("update.json")
}

/// The installer's exit code (or why it could not start), written when it ends.
pub fn exit_file(paths: &Paths) -> PathBuf {
    paths.state.join("update.exit")
}

/// The installer's output: its last line says why it stopped.
pub fn log_file(paths: &Paths) -> PathBuf {
    paths.state.join("update.log")
}

pub fn load_attempt(paths: &Paths) -> Option<Attempt> {
    crate::kept::read(paths, &attempt_file(paths))
}

pub fn save_attempt(paths: &Paths, a: &Attempt) -> Result<()> {
    crate::store::atomic_write(&attempt_file(paths), &serde_json::to_value(a)?)
}

pub fn forget_attempt(paths: &Paths) {
    let _ = std::fs::remove_file(attempt_file(paths));
    let _ = std::fs::remove_file(exit_file(paths));
}

/// An update to `to`, after the tries of the same version that failed.
pub fn attempt(last: Option<&Attempt>, to: &str, auto: bool, now_ms: i64) -> Attempt {
    let last = last.filter(|a| same(&a.to, to)).cloned();
    let last = last.unwrap_or_default();
    Attempt {
        from: env!("CARGO_PKG_VERSION").into(),
        to: to.trim_start_matches('v').into(),
        at_ms: now_ms,
        auto,
        cuts: last.cuts,
        since_ms: last.since_ms,
        told: last.told,
        ..Default::default()
    }
}

/// Record an update about to be installed: the service then starts none of its own, and the next
/// one says whether it installed. The installer's last exit code is forgotten.
pub fn begin(paths: &Paths, to: &str, auto: bool) -> Result<Attempt> {
    let last = load_attempt(paths);
    let a = attempt(last.as_ref(), to, auto, crate::observe::now_ms());
    let _ = std::fs::remove_file(exit_file(paths));
    save_attempt(paths, &a)?;
    Ok(a)
}

/// How an installer ended: its exit code (dist/install.sh lists them), and why.
#[derive(Clone, Debug, PartialEq)]
pub struct Ended {
    pub code: i32,
    pub why: String,
}

impl Ended {
    /// From the exit file (a code, or why the installer could not start) and the installer's
    /// output, whose last line is its reason.
    pub fn read(paths: &Paths) -> Option<Ended> {
        let exit = std::fs::read_to_string(exit_file(paths)).ok()?;
        let said = std::fs::read(log_file(paths)).unwrap_or_default();
        Some(Ended::parse(&exit, &String::from_utf8_lossy(&said)))
    }

    fn parse(exit: &str, said: &str) -> Ended {
        let exit = exit.trim();
        let Ok(code) = exit.parse::<i32>() else {
            // An empty file: there was no room to write the code.
            let why = if exit.is_empty() {
                "the installer stopped"
            } else {
                exit
            };
            return Ended {
                code: -1,
                why: why.to_string(),
            };
        };
        let last = said
            .lines()
            .map(plain)
            .rfind(|l| !l.is_empty())
            .unwrap_or_default();
        let why = match last.strip_prefix("Error: ") {
            Some(why) => why.chars().take(300).collect(),
            None => format!("the installer stopped (exit code {code})"),
        };
        Ended { code, why }
    }

    pub fn cause(&self) -> Cause {
        match self.code {
            75 => Cause::Network,
            3 => Cause::Room,
            4 | 5 => Cause::Back,
            _ => Cause::Install,
        }
    }
}

/// A line without the colours a terminal gets.
fn plain(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some((before, after)) = rest.split_once("\u{1b}[") {
        out.push_str(before);
        rest = after.split_once('m').map_or("", |(_, r)| r);
    }
    out.push_str(rest);
    out.trim().to_string()
}

/// What became of an update, seen from the version running now.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Installed,
    /// The installer still runs, the service it starts is not up yet, or has not proved itself.
    Running,
    Failed(String, Cause),
}

/// `ended`: how the installer ended, once it has. `lived`: how long this service has run.
/// `whole`: everything the installer puts in place is of this version (`whole`).
pub fn outcome(
    a: &Attempt,
    current: &str,
    ended: Option<&Ended>,
    lived: Duration,
    whole: bool,
    now_ms: i64,
) -> Outcome {
    // On the version installed, or on a newer one: the button may install a later release than the
    // one it offered.
    let here = newer(current, &a.from);
    match ended {
        Some(e) if e.code != 0 => {
            // Stopped after its programs were in place (the computer was turned off): it counts
            // as installed when nothing is missing.
            if here && whole {
                return Outcome::Installed;
            }
            return Outcome::Failed(e.why.clone(), e.cause());
        }
        // The same version again, and what was missing still is.
        Some(_) if a.repairs() && !whole => {
            let why = "the browser extension's folder could not be brought up to date";
            return Outcome::Failed(why.into(), Cause::Install);
        }
        Some(_) if here || same(current, &a.to) => return Outcome::Installed,
        None if here && lived >= PROVEN => return Outcome::Installed,
        _ => {}
    }
    if now_ms - a.at_ms > INSTALL_TIMEOUT_MS {
        return Outcome::Failed("the installer did not finish".into(), Cause::Install);
    }
    Outcome::Running
}

/// What the choice of an update depends on, besides the releases.
pub struct Here<'a> {
    /// The update under way, or the last one that failed.
    pub last: Option<&'a Attempt>,
    /// The versions that did not work on this machine.
    pub bad: &'a [String],
    /// Everything installed is of the running version.
    pub whole: bool,
    /// How long after its publication this machine takes a release (`share_ms`).
    pub share_ms: i64,
    pub now_ms: i64,
}

/// The version to install on its own now, if any: a newer release, published (or heard of) for long
/// enough, that neither failed here in the last day nor turned out not to work here; else the running
/// version itself when an install of it was cut half-way.
pub fn due(st: &UpdateState, here: &Here) -> Option<String> {
    if from_source(&st.current) || here.last.is_some_and(|a| a.failed.is_none()) {
        return None;
    }
    let is_bad = |v: &str| here.bad.iter().any(|b| same(b, v));
    let release = st
        .latest
        .as_deref()
        .filter(|v| st.available && newer(v, &st.current) && !is_bad(v))
        .filter(|_| {
            // One that runs a version it should not does not wait.
            is_bad(&st.current)
                || (st.published_at.or(st.heard_at))
                    .is_none_or(|t| here.now_ms >= t + here.share_ms)
        });
    let to = match release {
        Some(v) => v,
        None if !here.whole => &st.current,
        None => return None,
    };
    let again = here
        .last
        .filter(|a| same(&a.to, to))
        .map(Attempt::may_again);
    again
        .is_none_or(|t| here.now_ms >= t)
        .then(|| to.trim_start_matches('v').to_string())
}

/// The folder the installer puts the programs in.
fn install_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(|d| PathBuf::from(d).join("Programs").join("ClaudeBascule"))
    } else if cfg!(target_os = "macos") {
        Some(crate::paths::home_dir().join("Applications/Claude Bascule.app/Contents/MacOS"))
    } else {
        Some(crate::paths::home_dir().join(".local").join("bin"))
    }
}

/// Another copy than this program is where the installer puts it: this one runs beside it.
pub fn beside_installed() -> bool {
    let name = if cfg!(windows) {
        "bascule.exe"
    } else {
        "bascule"
    };
    let there = install_dir().is_some_and(|d| d.join(name).exists());
    there && !installed_copy()
}

/// This program runs from where the installer puts it: the service updates only that copy on its
/// own (never a build run from a source tree, which the installer would not replace, nor a test's
/// service, on folders of its own, which would replace the real one).
pub fn installed_copy() -> bool {
    // The variable may name the usual folder: the mod's programs have it.
    let named = std::env::var_os("BASCULE_STATE").filter(|v| !v.is_empty());
    let usual = crate::paths::default_folders(&crate::paths::home_dir()).0;
    if named.is_some_and(|v| Path::new(&v) != usual) {
        return false;
    }
    let (Some(dir), Ok(exe)) = (install_dir(), std::env::current_exe()) else {
        return false;
    };
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    exe.parent().map(canon) == Some(canon(&dir))
}

/// Whether everything the installer puts in place is of version `current`. The browser extension
/// goes last, its manifest at the very end: another version there tells an install that was cut.
/// Without that folder, nothing is known to be missing.
pub fn whole(current: &str) -> bool {
    let manifest = crate::platform::extension_dir().map(|d| d.join("manifest.json"));
    let version = manifest
        .and_then(|f| std::fs::read(f).ok())
        .and_then(|t| serde_json::from_slice::<Value>(&t).ok())
        .and_then(|m| m["version"].as_str().map(str::to_string));
    version.is_none_or(|v| same(&v, current))
}

#[cfg(test)]
mod tests;
