//! The program a browser starts for the Connector (its native messaging host), registered where the browser
//! looks for it. The installer does it for the browsers it finds; one installed since, or never opened yet,
//! gets its own from the service. Flatpak browsers have theirs in their own folder (`flatpak.rs`). On
//! Windows they all look in the registry, which the installer fills whatever is installed.

use crate::flatpak::{manifest, HOST};
use crate::platform::Browser;
use std::path::{Path, PathBuf};

fn file(b: &Browser, home: &Path) -> Option<PathBuf> {
    let root = crate::opener::data_dir(b, home)?;
    Some(
        root.join("NativeMessagingHosts")
            .join(format!("{HOST}.json")),
    )
}

/// Whether a manifest starts this program for the Connector.
fn starts(text: &str, program: &Path) -> bool {
    let read = |t: &str| serde_json::from_str::<serde_json::Value>(t).ok();
    let (Some(mut there), Some(ours)) = (read(text), read(&manifest(program))) else {
        return false;
    };
    // Another name of the same file does.
    let real = |p: &Path| std::fs::canonicalize(p).ok();
    let named = there["path"].as_str().map(PathBuf::from);
    if named.is_some_and(|p| real(&p).is_some() && real(&p) == real(program)) {
        there["path"] = ours["path"].clone();
    }
    there == ours
}

/// Register `program` in each of these browsers that does not start it yet; the ones it was written for. A
/// link in the place of the file is left alone.
pub fn register(home: &Path, program: &Path, browsers: &[Browser]) -> Vec<String> {
    let mut out = vec![];
    for b in browsers.iter().filter(|b| !b.id.ends_with("-flatpak")) {
        let Some(file) = file(b, home) else {
            continue;
        };
        if std::fs::read_to_string(&file).is_ok_and(|t| starts(&t, program)) {
            continue;
        }
        if crate::store::atomic_write_text(&file, &manifest(program), 0o644).is_ok() {
            out.push(b.id.clone());
        }
    }
    out
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_browser_that_came_later_gets_the_link() {
        let home = std::env::temp_dir().join(format!("bascule-hosts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("bin")).unwrap();
        let program = home.join("bin/bascule");
        std::fs::write(&program, "").unwrap();
        let b = |id: &str| Browser {
            id: id.into(),
            name: String::new(),
            exe: Default::default(),
            page: String::new(),
            extension_dir: None,
            works: true,
        };
        // Never opened yet: it has no folder.
        let all = [b("chrome"), b("chrome-flatpak"), b("brave")];
        assert_eq!(register(&home, &program, &all), ["chrome", "brave"]);
        let chrome = file(&all[0], &home).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&chrome).unwrap()).unwrap();
        assert_eq!(v["path"], program.display().to_string());
        assert_eq!(
            v["allowed_origins"][0],
            "chrome-extension://comipnngbifajjpfbagbmlfgckllcobj/"
        );
        // There already, as the installer writes it, through another name of the same program too.
        assert!(register(&home, &program, &all).is_empty());
        let other = home.join("other");
        std::os::unix::fs::symlink(&program, &other).unwrap();
        std::fs::write(&chrome, manifest(&other).replace("  ", "\t")).unwrap();
        assert!(register(&home, &program, &all).is_empty());
        // One of a copy that is gone, or cut short.
        std::fs::write(&chrome, manifest(Path::new("/gone/bascule"))).unwrap();
        assert_eq!(register(&home, &program, &all), ["chrome"]);
        std::fs::write(&chrome, "{").unwrap();
        assert_eq!(register(&home, &program, &all), ["chrome"]);
        // Never through a link.
        let theirs = home.join("theirs");
        std::fs::write(&theirs, "keep").unwrap();
        std::fs::remove_file(&chrome).unwrap();
        std::os::unix::fs::symlink(&theirs, &chrome).unwrap();
        assert!(register(&home, &program, &all).is_empty());
        assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "keep");
        let _ = std::fs::remove_dir_all(&home);
    }
}
