//! Browsers installed with Flatpak (Linux). Their sandbox does not see Claude Bascule's files nor
//! its socket, but it shares the app's own folder (`~/.var/app/<id>`, at the same path). There,
//! Claude Bascule keeps a copy of the Connector extension, a copy of `bascule` as the browser's
//! native messaging host, and a socket of the service that answers the browser's requests only.
//! No Flatpak permission is changed.

use crate::store::private_dir;
use anyhow::Result;
use std::path::{Path, PathBuf};

pub struct App {
    /// Flatpak application id.
    pub id: &'static str,
    /// Its configuration folder under `config/` (where native messaging hosts are read).
    pub conf: &'static str,
    pub name: &'static str,
    /// The browser family, as `platform::browsers` names it.
    pub family: &'static str,
}

pub const APPS: &[App] = &[
    App {
        id: "com.google.Chrome",
        conf: "google-chrome",
        name: "Google Chrome",
        family: "chrome",
    },
    App {
        id: "org.chromium.Chromium",
        conf: "chromium",
        name: "Chromium",
        family: "chromium",
    },
    App {
        id: "com.brave.Browser",
        conf: "BraveSoftware/Brave-Browser",
        name: "Brave",
        family: "brave",
    },
    App {
        id: "com.microsoft.Edge",
        conf: "microsoft-edge",
        name: "Microsoft Edge",
        family: "edge",
    },
    App {
        id: "com.vivaldi.Vivaldi",
        conf: "vivaldi",
        name: "Vivaldi",
        family: "vivaldi",
    },
];

/// The native messaging host's name, as the extension asks for it.
pub const HOST: &str = "io.github.moukrea.claudebascule";
/// The Connector's fixed extension id (from its manifest's key).
pub const EXTENSION_ID: &str = "comipnngbifajjpfbagbmlfgckllcobj";

/// What Flatpak shows of the apps to the desktop: the user's installation, then the system's.
pub fn exports(home: &Path) -> [PathBuf; 2] {
    [
        home.join(".local/share/flatpak/exports"),
        PathBuf::from("/var/lib/flatpak/exports"),
    ]
}

/// The command Flatpak exports for an installed app.
pub fn launcher(home: &Path, app: &App) -> Option<PathBuf> {
    exports(home)
        .into_iter()
        .map(|d| d.join("bin").join(app.id))
        .find(|p| p.is_file())
}

/// Claude Bascule's folder inside the app's own folder.
pub fn data_dir(home: &Path, app: &App) -> PathBuf {
    home.join(".var/app")
        .join(app.id)
        .join("data")
        .join("claude-bascule")
}

/// The copy of the Connector the browser can load.
pub fn extension_dir(home: &Path, app: &App) -> PathBuf {
    data_dir(home, app).join("chrome-extension")
}

/// The service's socket for that browser.
pub fn socket(home: &Path, app: &App) -> PathBuf {
    data_dir(home, app).join("bascule.sock")
}

/// The browsers installed that way.
pub fn installed(home: &Path) -> impl Iterator<Item = &'static App> + '_ {
    APPS.iter().filter(|a| launcher(home, a).is_some())
}

/// Whether nothing from the browser's folder down to `path` is a link. Its sandbox writes in there: what
/// this service puts, which runs outside, must not land elsewhere.
fn no_link(home: &Path, app: &App, path: &Path) -> Result<()> {
    let mut at = home.join(".var/app").join(app.id);
    for part in path.strip_prefix(&at)?.components() {
        at.push(part);
        if at.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
            anyhow::bail!("a link in the browser's folder: {}", at.display());
        }
    }
    Ok(())
}

/// Write `bytes` to `path` unless it already holds them.
fn put(home: &Path, app: &App, path: &Path, bytes: &[u8], mode: u32) -> Result<()> {
    no_link(home, app, path)?;
    if std::fs::read(path).is_ok_and(|b| b == bytes) {
        return Ok(());
    }
    crate::store::atomic_write_bytes(path, bytes, mode)
}

fn copy_dir(home: &Path, app: &App, from: &Path, to: &Path) -> Result<()> {
    no_link(home, app, to)?;
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(home, app, &e.path(), &target)?;
        } else {
            put(home, app, &target, &std::fs::read(e.path())?, 0o644)?;
        }
    }
    Ok(())
}

/// For an installed browser: the host (a copy of `exe`), its manifest, and a copy of the extension at
/// `extension` (when given). Returns the socket the service should answer on.
pub fn setup(home: &Path, app: &App, exe: &Path, extension: Option<&Path>) -> Result<PathBuf> {
    let dir = data_dir(home, app);
    no_link(home, app, &dir)?;
    private_dir(&dir)?;
    let host = dir.join("bascule");
    put(home, app, &host, &std::fs::read(exe)?, 0o755)?;
    if let Some(src) = extension {
        copy_dir(home, app, src, &extension_dir(home, app))?;
    }
    let conf = home.join(".var/app").join(app.id).join("config");
    let file = conf
        .join(app.conf)
        .join("NativeMessagingHosts")
        .join(format!("{HOST}.json"));
    put(home, app, &file, manifest(&host).as_bytes(), 0o644)?;
    let sock = socket(home, app);
    no_link(home, app, &sock)?;
    Ok(sock)
}

/// What tells a browser which program to start for the Connector.
pub fn manifest(host: &Path) -> String {
    let manifest = serde_json::json!({
        "name": HOST,
        "description": "Claude Bascule",
        "path": host,
        "type": "stdio",
        "allowed_origins": [format!("chrome-extension://{EXTENSION_ID}/")],
    });
    format!("{manifest:#}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sets_up_an_installed_flatpak_browser_only() {
        let home = std::env::temp_dir().join(format!("bascule-flatpak-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let exports = home.join(".local/share/flatpak/exports/bin");
        std::fs::create_dir_all(&exports).unwrap();
        std::fs::write(exports.join("com.google.Chrome"), "#!/bin/sh\n").unwrap();
        let exe = home.join("bascule");
        std::fs::write(&exe, b"binary").unwrap();
        let ext = home.join("ext");
        std::fs::create_dir_all(ext.join("icons")).unwrap();
        std::fs::write(ext.join("manifest.json"), "{}").unwrap();
        std::fs::write(ext.join("icons/16.png"), "png").unwrap();

        let chrome = &APPS[0];
        let ids: Vec<&str> = installed(&home).map(|a| a.id).collect();
        assert!(ids.contains(&chrome.id));
        let sock = setup(&home, chrome, &exe, Some(&ext)).unwrap();
        assert_eq!(sock, socket(&home, chrome));
        assert_eq!(
            std::fs::read(data_dir(&home, chrome).join("bascule")).unwrap(),
            b"binary"
        );
        assert!(extension_dir(&home, chrome).join("icons/16.png").is_file());
        let m: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(home.join(
                ".var/app/com.google.Chrome/config/google-chrome/NativeMessagingHosts/io.github.moukrea.claudebascule.json",
            ))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            m["path"].as_str().unwrap(),
            data_dir(&home, chrome).join("bascule").to_str().unwrap()
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    /// The browser's sandbox writes in this folder: a link it leaves there must not make the service, which
    /// runs outside, write over another file of the user, nor take the place of its own socket.
    #[cfg(unix)]
    #[test]
    fn never_writes_through_a_link_left_in_the_browsers_folder() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let home = std::env::temp_dir().join(format!("bascule-flatpak-ln-{}", std::process::id()));
        let chrome = &APPS[0];
        let dir = data_dir(&home, chrome);
        let victim = home.join("theirs/credentials.json");
        for link in [
            dir.join("bascule.tmp"),
            dir.join("bascule"),
            dir.join("bascule.sock"),
            dir.join("chrome-extension/manifest.json"),
            dir.join("chrome-extension"),
            dir.clone(),
            home.join(".var/app/com.google.Chrome/config"),
        ] {
            let _ = std::fs::remove_dir_all(&home);
            std::fs::create_dir_all(victim.parent().unwrap()).unwrap();
            std::fs::write(&victim, "keep").unwrap();
            let (exe, ext) = (home.join("bascule"), home.join("ext"));
            std::fs::write(&exe, b"binary").unwrap();
            std::fs::create_dir_all(&ext).unwrap();
            std::fs::write(ext.join("manifest.json"), "{}").unwrap();
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            // A file where a file goes, a folder where a folder does.
            let folder = link.extension().is_none() && link.file_name().unwrap() != "bascule";
            symlink(
                if folder {
                    victim.parent().unwrap()
                } else {
                    &victim
                },
                &link,
            )
            .unwrap();
            let r = setup(&home, chrome, &exe, Some(&ext));
            // Nothing of ours goes by this name.
            assert_eq!(
                r.is_ok(),
                link.ends_with("bascule.tmp"),
                "{}: {r:?}",
                link.display()
            );
            assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
            let mode = std::fs::metadata(&victim).unwrap().permissions().mode();
            assert_eq!(mode & 0o111, 0);
            let there = std::fs::read_dir(victim.parent().unwrap()).unwrap().count();
            assert_eq!(there, 1, "{}", link.display());
        }
        let _ = std::fs::remove_dir_all(&home);
    }
}
