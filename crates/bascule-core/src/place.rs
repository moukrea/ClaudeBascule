//! Where Claude in Chrome is moved: the browser and the profile whose Connector is in charge, since a claude.ai
//! session only works in the browser that signed in. What is opened there gets a window of its own, in the
//! browser that runs: none is ever started for a move.

use crate::opener::{profiles_with, root, show};
use crate::paths::Paths;
use crate::platform::Browser;
use anyhow::{bail, Result};
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Place {
    pub browser: Browser,
    /// Its folder of profiles, and the profile's own in it.
    root: PathBuf,
    pub profile: String,
}

/// The places the Connector may run in, the likeliest first: the one that served last (`last`, a
/// `Place::name`), the browser chosen in the settings, the profile used last. The Connector itself says which
/// one it is: it sees what is opened there. A browser known to be closed is none.
pub fn places(paths: &Paths, last: Option<&str>) -> Vec<Place> {
    let chosen = crate::platform::chosen_browser(paths).map(|b| b.id);
    let mut all = crate::platform::browsers();
    all.sort_by_key(|b| Some(&b.id) != chosen.as_ref());
    let roots = (all.into_iter()).filter_map(|b| Some((root(&b, &paths.home)?, b)));
    let mut out = in_browsers(roots.collect());
    out.retain(|p| p.runs() != Some(false));
    out.sort_by_key(|p| last != Some(p.name().as_str()));
    out
}

fn in_browsers(all: Vec<(PathBuf, Browser)>) -> Vec<Place> {
    let of = |(root, browser): (PathBuf, Browser)| {
        profiles_with(&root, crate::flatpak::EXTENSION_ID)
            .into_iter()
            .filter(|(_, on)| *on)
            .map(move |(profile, _)| Place {
                browser: browser.clone(),
                root: root.clone(),
                profile,
            })
            .collect::<Vec<_>>()
    };
    all.into_iter().flat_map(of).collect()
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

    /// The browser's main process, which its own lock names (Linux, macOS; a Flatpak browser's says the number
    /// it has in its sandbox). None: closed, or not known.
    pub fn pid(&self) -> Option<u32> {
        if self.browser.id.ends_with("-flatpak") {
            return None;
        }
        let lock = std::fs::read_link(self.root.join("SingletonLock")).ok()?;
        let pid = lock.to_str()?.rsplit_once('-')?.1.parse().ok()?;
        crate::platform::pid_alive(pid).then_some(pid)
    }

    /// Whether the browser runs; None: its files do not say.
    pub fn runs(&self) -> Option<bool> {
        let said = cfg!(unix) && !self.browser.id.ends_with("-flatpak");
        said.then(|| self.pid().is_some())
    }

    /// Open `page` in a window of its own there. The caller has just heard of its Connector: it runs. One that
    /// is closing is not started again.
    pub fn show(&self, page: &str) -> Result<()> {
        if self.runs() == Some(false) {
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
        let (ours, cic) = (crate::flatpak::EXTENSION_ID, crate::pages::CIC_ID);
        // Home has both extensions; Work, used last, has Claude in Chrome only.
        profile("chrome", "Default", &[ours, cic]);
        profile("chrome", "Profile 1", &[cic]);
        profile("edge", "Default", &[ours]);
        let last = json!({"profile": {"last_used": "Profile 1"}});
        std::fs::write(t.0.join("chrome/Local State"), last.to_string()).unwrap();
        let all = in_browsers(vec![
            (t.0.join("chrome"), browser("chrome")),
            (t.0.join("edge"), browser("edge")),
            (t.0.join("none"), browser("brave")),
        ]);
        let names: Vec<String> = all.iter().map(Place::name).collect();
        assert_eq!(names, ["chrome/Default", "edge/Default"]);
        assert!(all[0].has(cic) && !all[1].has(cic));
        // Nothing is started where no browser runs.
        #[cfg(unix)]
        {
            assert!(all[0].show("about:blank").is_err());
            let me = std::process::id();
            let lock = t.0.join("chrome/SingletonLock");
            std::os::unix::fs::symlink(format!("a-computer-{me}"), &lock).unwrap();
            assert_eq!(all[0].pid(), Some(me));
        }
    }
}
