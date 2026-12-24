//! Browsers installed with Flatpak (Linux). Their sandbox does not see Claude Bascule's files nor
//! its socket, but it shares the app's own folder (`~/.var/app/<id>`, at the same path). There,
//! Claude Bascule keeps a copy of the Connector extension, a copy of `bascule` as the browser's
//! native messaging host, and a socket of the service that answers the browser's requests only.
//! No Flatpak permission is changed.

#[cfg(target_os = "linux")]
use anyhow::{Context, Result};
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

/// A folder of the browser's, held open. The browser's sandbox writes in it, and the service runs
/// outside that sandbox: nothing here follows a link left there, and what is done by name lands in
/// this very folder, whatever its path leads to meanwhile.
#[cfg(target_os = "linux")]
struct Held(std::fs::File);

#[cfg(target_os = "linux")]
impl Held {
    fn open(path: &Path, flags: i32) -> Result<Held> {
        use std::os::unix::fs::OpenOptionsExt;
        let f = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | flags)
            .open(path)?;
        Ok(Held(f))
    }

    /// The path of `name` in this folder, by the folder's own handle.
    fn path(&self, name: &str) -> PathBuf {
        use std::os::fd::AsRawFd;
        PathBuf::from(format!("/proc/self/fd/{}/{name}", self.0.as_raw_fd()))
    }

    /// The folder at `path` below this one, made where it is missing.
    fn below(&self, path: &str) -> Result<Held> {
        let mut at = Held(self.0.try_clone()?);
        for name in path.split('/') {
            let p = at.path(name);
            match std::fs::create_dir(&p) {
                Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
                _ => {}
            }
            at = Held::open(&p, libc::O_NOFOLLOW)
                .with_context(|| format!("{name} is not a folder of its own"))?;
        }
        Ok(at)
    }

    /// Whether `name` is a plain file that holds these bytes.
    fn holds(&self, name: &str, bytes: &[u8]) -> bool {
        use std::io::Read;
        use std::os::unix::fs::OpenOptionsExt;
        let f = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.path(name));
        let Ok(mut f) = f else { return false };
        let same = |m: std::fs::Metadata| m.is_file() && m.len() == bytes.len() as u64;
        let mut there = vec![];
        f.metadata().is_ok_and(same) && f.read_to_end(&mut there).is_ok() && there == bytes
    }

    /// Write `bytes` in `name` unless it already holds them: a new file, then renamed.
    fn put(&self, name: &str, bytes: &[u8], mode: u32) -> Result<()> {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        if self.holds(name, bytes) {
            return Ok(());
        }
        let tmp = self.path(&format!(".{name}.bascule"));
        let _ = std::fs::remove_file(&tmp);
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.set_permissions(std::fs::Permissions::from_mode(mode))?;
        std::fs::rename(&tmp, self.path(name))?;
        Ok(())
    }

    fn put_all(&self, from: &Path) -> Result<()> {
        for e in std::fs::read_dir(from)? {
            let e = e?;
            let name = e.file_name().to_string_lossy().into_owned();
            if e.file_type()?.is_dir() {
                self.below(&name)?.put_all(&e.path())?;
            } else {
                self.put(&name, &std::fs::read(e.path())?, 0o644)?;
            }
        }
        Ok(())
    }
}

/// What a Flatpak browser needs, in its own folder: the host (a copy of `exe`), its manifest, a copy
/// of the extension at `extension` (when given), and the service's socket, listened on.
#[cfg(target_os = "linux")]
pub fn listen(
    home: &Path,
    app: &App,
    exe: &Path,
    extension: Option<&Path>,
) -> Result<std::os::unix::net::UnixListener> {
    use std::os::unix::fs::PermissionsExt;
    let own = home.join(".var/app").join(app.id);
    std::fs::create_dir_all(&own)?;
    // The sandbox writes below it, not in its place.
    let own = Held::open(&own, 0)?;
    let dir = own.below("data/claude-bascule")?;
    dir.0
        .set_permissions(std::fs::Permissions::from_mode(0o700))?;
    dir.put("bascule", &std::fs::read(exe)?, 0o755)?;
    if let Some(src) = extension {
        dir.below("chrome-extension")?.put_all(src)?;
    }
    let program = data_dir(home, app).join("bascule");
    own.below(&format!("config/{}/NativeMessagingHosts", app.conf))?
        .put(
            &format!("{HOST}.json"),
            manifest(&program).as_bytes(),
            0o644,
        )?;
    let sock = dir.path("bascule.sock");
    let _ = std::fs::remove_file(&sock);
    std::os::unix::net::UnixListener::bind(&sock).context("listen for the browser")
}

/// What tells a browser which program to start for the Connector.
pub fn manifest(program: &Path) -> String {
    let manifest = serde_json::json!({
        "name": HOST,
        "description": "Claude Bascule",
        "path": program,
        "type": "stdio",
        "allowed_origins": [format!("chrome-extension://{EXTENSION_ID}/")],
    });
    format!("{manifest:#}\n")
}

/// Which socket is on the disk for that browser now (None: none): the one listened on is gone when
/// the browser's folder was removed, with its data or by a new install.
#[cfg(unix)]
pub fn on_disk(home: &Path, app: &App) -> Option<u64> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    std::fs::symlink_metadata(socket(home, app))
        .ok()
        .filter(|m| m.file_type().is_socket())
        .map(|m| m.ino())
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    /// A home with Chrome from Flatpak, our program and the extension; removed at the end.
    struct Home(PathBuf);
    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const CHROME: &App = &APPS[0];

    fn home(tag: &str) -> Home {
        let home = short(&format!("bascule-fp-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let exports = home.join(".local/share/flatpak/exports/bin");
        std::fs::create_dir_all(&exports).unwrap();
        std::fs::write(exports.join("com.google.Chrome"), "#!/bin/sh\n").unwrap();
        std::fs::write(home.join("bascule"), b"binary").unwrap();
        std::fs::create_dir_all(home.join("ext/icons")).unwrap();
        std::fs::write(home.join("ext/manifest.json"), "{}").unwrap();
        std::fs::write(home.join("ext/icons/16.png"), "png").unwrap();
        Home(home)
    }

    /// A temporary folder: a socket's path holds a hundred bytes at most, and some temporary folders
    /// take most of them.
    pub(crate) fn short(name: &str) -> PathBuf {
        let tmp = std::env::temp_dir();
        let long = tmp.as_os_str().len() > 24;
        (if long { PathBuf::from("/tmp") } else { tmp }).join(name)
    }

    fn listen_in(h: &Home) -> Result<std::os::unix::net::UnixListener> {
        listen(&h.0, CHROME, &h.0.join("bascule"), Some(&h.0.join("ext")))
    }

    #[test]
    fn a_browser_gets_its_host_its_extension_and_a_socket() {
        let h = home("setup");
        assert!(launcher(&h.0, CHROME).is_some());
        assert!(APPS[1..]
            .iter()
            .all(|a| !launcher(&h.0, a).is_some_and(|l| l.starts_with(&h.0))));
        assert_eq!(on_disk(&h.0, CHROME), None);
        let l = listen_in(&h).unwrap();
        let there = on_disk(&h.0, CHROME);
        assert!(there.is_some());
        let c = std::os::unix::net::UnixStream::connect(socket(&h.0, CHROME));
        assert!(c.is_ok() && l.accept().is_ok());
        let dir = data_dir(&h.0, CHROME);
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&dir), mode(&dir.join("bascule"))), (0o700, 0o755));
        assert_eq!(std::fs::read(dir.join("bascule")).unwrap(), b"binary");
        assert!(extension_dir(&h.0, CHROME).join("icons/16.png").is_file());
        let m = std::fs::read_to_string(h.0.join(
            ".var/app/com.google.Chrome/config/google-chrome/NativeMessagingHosts/io.github.moukrea.claudebascule.json",
        ));
        let m: serde_json::Value = serde_json::from_str(&m.unwrap()).unwrap();
        assert_eq!(m["path"], dir.join("bascule").to_str().unwrap());
        // Its data removed, then installed again: the socket is another one.
        std::fs::remove_dir_all(h.0.join(".var/app/com.google.Chrome")).unwrap();
        assert_eq!(on_disk(&h.0, CHROME), None);
        let _l = listen_in(&h).unwrap();
        assert_ne!(on_disk(&h.0, CHROME), there);
    }

    /// The browser's sandbox writes in this folder: a link it leaves there must not make the
    /// service, which runs outside, write over another file of the user.
    #[test]
    fn a_link_left_in_the_browser_s_folder_is_never_followed() {
        let h = home("links");
        let victim = h.0.join("credentials.json");
        std::fs::write(&victim, "keep").unwrap();
        let mode = || std::fs::metadata(&victim).unwrap().permissions().mode() & 0o777;
        let before = mode();
        let dir = data_dir(&h.0, CHROME);
        std::fs::create_dir_all(dir.join("chrome-extension")).unwrap();
        for name in [
            "bascule",
            "bascule.tmp",
            ".bascule.bascule",
            "bascule.sock",
            "chrome-extension/manifest.json",
        ] {
            symlink(&victim, dir.join(name)).unwrap();
        }
        let _l = listen_in(&h).unwrap();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
        assert_eq!(mode(), before);
        assert_eq!(std::fs::read(dir.join("bascule")).unwrap(), b"binary");
        // A linked folder: that browser gets nothing, and what it leads to stays as it is.
        let state = h.0.join("state");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join("bascule.sock"), "ours").unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        symlink(&state, &dir).unwrap();
        assert!(listen_in(&h).is_err());
        let left: Vec<_> = std::fs::read_dir(&state).unwrap().flatten().collect();
        assert_eq!(left.len(), 1);
        let ours = std::fs::read_to_string(state.join("bascule.sock"));
        assert_eq!(ours.unwrap(), "ours");
    }

    /// Something that is no file in the place of one does not hold the service.
    #[test]
    fn a_pipe_in_the_place_of_a_file_is_replaced() {
        let h = home("pipe");
        let dir = data_dir(&h.0, CHROME);
        std::fs::create_dir_all(&dir).unwrap();
        let made = std::process::Command::new("mkfifo")
            .arg(dir.join("bascule"))
            .status();
        assert!(made.unwrap().success());
        let _l = listen_in(&h).unwrap();
        assert_eq!(std::fs::read(dir.join("bascule")).unwrap(), b"binary");
    }
}
