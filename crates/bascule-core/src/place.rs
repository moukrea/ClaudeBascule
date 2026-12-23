//! Where Claude in Chrome is moved: the browser and the profile whose Connector is in charge, since a claude.ai
//! session only works in the browser that signed in. What is opened there gets a window of its own, in the
//! browser that runs: none is ever started for a move.

use crate::cic::Kept;
use crate::opener::{profiles_with, root, show};
use crate::pages::CIC_ID;
use crate::paths::Paths;
use crate::platform::Browser;
use anyhow::{bail, Result};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Place {
    pub browser: Browser,
    /// Its folder of profiles, and the profile's own in it.
    root: PathBuf,
    pub profile: String,
    /// It has a window, as the browser writes it a moment later.
    open: bool,
}

/// The places the Connector may run in, the likeliest first: the one that served last (`last`, a
/// `Place::name`), a profile that is open, the browser chosen in the settings, the profile used last. The
/// Connector itself says which one it is: it sees what is opened there. A closed browser is none.
pub fn places(paths: &Paths, last: Option<&str>) -> Vec<Place> {
    let chosen = crate::platform::chosen_browser(paths).map(|b| b.id);
    let mut all = crate::platform::browsers();
    all.sort_by_key(|b| Some(&b.id) != chosen.as_ref());
    let roots = (all.into_iter()).filter_map(|b| Some((root(&b, &paths.home)?, b)));
    let mut out = in_browsers(roots.collect());
    out.retain(Place::runs);
    likeliest_first(&mut out, last);
    out
}

fn likeliest_first(all: &mut [Place], last: Option<&str>) {
    all.sort_by_key(|p| (last != Some(p.name().as_str()), !p.open));
}

/// Those that have Claude in Chrome, but where another Connector than the one in charge was seen.
pub fn with_cic(all: Vec<Place>, kept: &Kept) -> impl Iterator<Item = Place> + '_ {
    let its = |p: &Place| !kept.elsewhere.contains(&p.name()) && p.has(CIC_ID);
    all.into_iter().filter(its)
}

fn in_browsers(all: Vec<(PathBuf, Browser)>) -> Vec<Place> {
    let of = |(root, browser): (PathBuf, Browser)| {
        let open = crate::opener::profiles_open(&root);
        profiles_with(&root, crate::flatpak::EXTENSION_ID)
            .into_iter()
            .filter(|(_, on)| *on)
            .map(move |(profile, _)| Place {
                browser: browser.clone(),
                root: root.clone(),
                open: open.contains(&profile),
                profile,
            })
            .collect::<Vec<_>>()
    };
    all.into_iter().flat_map(of).collect()
}

/// The main process of the browser that runs on this folder of profiles, which its own lock names (Linux,
/// macOS).
fn locked_by(root: &Path) -> Option<u32> {
    let lock = std::fs::read_link(root.join("SingletonLock")).ok()?;
    let pid = lock.to_str()?.rsplit_once('-')?.1.parse().ok()?;
    // One that ended is no more, even when its parent has not looked. The lock may stay.
    let runs = crate::platform::pid_alive(pid) && crate::opener::run_of(pid).is_some();
    runs.then_some(pid)
}

/// Whether a browser runs on this folder of profiles. Windows: its lock is there for as long as it does, and
/// the system removes it with the browser, however that ends.
pub fn in_use(root: &Path) -> bool {
    if cfg!(windows) {
        root.join("lockfile").exists()
    } else {
        locked_by(root).is_some()
    }
}

impl Place {
    /// What it is known by, from one time to the next.
    pub fn name(&self) -> String {
        format!("{}/{}", self.browser.id, self.profile)
    }

    /// Whether the extension `id` is there and on.
    pub fn has(&self, id: &str) -> bool {
        let all = profiles_with(&self.root, id);
        all.iter().any(|(p, on)| *p == self.profile && *on)
    }

    /// A Flatpak browser's lock says the number it has in its sandbox.
    fn sandboxed(&self) -> bool {
        self.browser.id.ends_with("-flatpak")
    }

    /// The browser's main process. None: closed, or not known.
    pub fn pid(&self) -> Option<u32> {
        locked_by(&self.root).filter(|_| !self.sandboxed())
    }

    pub fn runs(&self) -> bool {
        if self.sandboxed() {
            crate::a11y::runs(&self.browser)
        } else {
            in_use(&self.root)
        }
    }

    /// Open `page` in a window of its own there, in the browser that runs: one that has just closed is not
    /// started again.
    pub fn show(&self, page: &str) -> Result<()> {
        if !self.runs() {
            bail!("not connected to Chrome: the browser closed");
        }
        show(&self.browser, &self.profile, page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn browser(id: &str) -> Browser {
        Browser {
            id: id.into(),
            name: id.into(),
            exe: "/nowhere/chrome".into(),
            page: String::new(),
            extension_dir: None,
            works: true,
        }
    }

    #[test]
    fn a_move_goes_where_the_connector_is() {
        let t = Tmp(std::env::temp_dir().join(format!("bascule-place-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&t.0);
        let profile = |root: &str, name: &str, ids: &[&str]| {
            let dir = t.0.join(root).join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let all: serde_json::Map<String, Value> = (ids.iter())
                .map(|i| (i.to_string(), json!({"location": 4, "disable_reasons": []})))
                .collect();
            let v = json!({"extensions": {"ui": {"developer_mode": true}, "settings": all}});
            std::fs::write(dir.join("Preferences"), v.to_string()).unwrap();
        };
        let (ours, cic) = (crate::flatpak::EXTENSION_ID, CIC_ID);
        // Home has both extensions; Work, used last, has Claude in Chrome only.
        profile("chrome", "Default", &[ours, cic]);
        profile("chrome", "Profile 1", &[cic]);
        profile("edge", "Default", &[ours]);
        let last =
            json!({"profile": {"last_used": "Profile 1", "last_active_profiles": ["Default"]}});
        std::fs::write(t.0.join("chrome/Local State"), last.to_string()).unwrap();
        let all = in_browsers(vec![
            (t.0.join("chrome"), browser("chrome")),
            (t.0.join("edge"), browser("edge")),
            (t.0.join("none"), browser("brave")),
        ]);
        let names: Vec<String> = all.iter().map(Place::name).collect();
        assert_eq!(names, ["chrome/Default", "edge/Default"]);
        assert!(all[0].has(cic) && !all[1].has(cic));
        // Where a window is open first, but after the one that served last.
        let sorted = |last: Option<&str>| -> Vec<String> {
            let mut all: Vec<Place> = all.iter().rev().cloned().collect();
            likeliest_first(&mut all, last);
            all.iter().map(Place::name).collect()
        };
        assert_eq!(sorted(None), names);
        assert_eq!(sorted(Some("edge/Default"))[0], "edge/Default");
        // Not where another Connector was seen.
        let mut kept = Kept::default();
        let with = |kept: &Kept| {
            with_cic(all.clone(), kept)
                .map(|p| p.name())
                .collect::<Vec<_>>()
        };
        assert_eq!(with(&kept), ["chrome/Default"]);
        kept.elsewhere.insert("chrome/Default".into());
        assert!(with(&kept).is_empty());
        // Nothing is started where no browser runs.
        let closed = |p: &Place| {
            let e = p.show("about:blank").unwrap_err().to_string();
            !p.runs() && e.ends_with("the browser closed")
        };
        assert!(all.iter().all(closed));
        #[cfg(unix)]
        {
            let me = std::process::id();
            let lock = t.0.join("chrome/SingletonLock");
            std::os::unix::fs::symlink(format!("a-computer-{me}"), &lock).unwrap();
            assert_eq!(all[0].pid(), Some(me));
        }
        #[cfg(target_os = "linux")]
        {
            // It ended a moment ago: this test, its parent, has not looked yet.
            let mut ended = std::process::Command::new("true").spawn().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(300));
            let lock = t.0.join("edge/SingletonLock");
            let named = format!("a-computer-{}", ended.id());
            std::os::unix::fs::symlink(named, &lock).unwrap();
            assert_eq!(all[1].pid(), None);
            ended.wait().unwrap();
        }
        #[cfg(windows)]
        std::fs::write(t.0.join("chrome/lockfile"), "").unwrap();
        assert!(all[0].runs() && closed(&all[1]));
        // A Flatpak browser's number means nothing out of its sandbox: its programs say it.
        let mut sandboxed = all[0].clone();
        sandboxed.browser.id = "chrome-flatpak".into();
        assert_eq!(sandboxed.pid(), None);
    }
}
