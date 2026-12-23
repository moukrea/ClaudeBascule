//! Whether sign-ins can still be saved on this computer.

use crate::paths::Paths;
use crate::store::takes;
use serde::Serialize;
use std::io::ErrorKind;
use std::path::PathBuf;

/// A folder of the sign-ins that takes no file any more: no account's fault, and the person's to put
/// right.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Obstacle {
    /// No room is left on its disk; else the folder cannot be written (its rights, a disk mounted
    /// read-only).
    pub full: bool,
    pub folder: PathBuf,
}

impl std::fmt::Display for Obstacle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "nothing can be saved in {}", self.folder.display())
    }
}

/// The first one, of the folders sign-ins and their trace are written in. Known by writing in each: what a
/// disk says of its room is not all (a quota, a network disk that counts nothing).
pub fn obstacle(paths: &Paths) -> Option<Obstacle> {
    let folders = [&paths.main.dir, &paths.vault, &paths.state];
    folders.into_iter().find_map(|dir| {
        // One that is still to be made is made in the one above.
        let folder = dir.ancestors().find(|d| d.is_dir())?;
        let e = takes(folder).err()?;
        let mut causes = e.chain();
        let why = causes.find_map(|c| Some(c.downcast_ref::<std::io::Error>()?.kind()));
        let full = match why? {
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => true,
            ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => false,
            _ => return None,
        };
        Some(Obstacle {
            full,
            folder: folder.to_path_buf(),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Step;

    #[test]
    fn a_folder_that_takes_no_file_is_known_by_trying() {
        let d = std::env::temp_dir().join(format!("bascule-obstacle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mut p = Paths::from_env();
        (p.state, p.vault) = (d.join("state"), d.join("state/accounts"));
        p.main = crate::store::Slot::config_dir(d.join("claude")).files_only();
        std::fs::create_dir_all(&p.main.dir).unwrap();
        for (kind, full) in [
            (ErrorKind::StorageFull, Some(true)),
            (ErrorKind::QuotaExceeded, Some(true)),
            (ErrorKind::PermissionDenied, Some(false)),
            (ErrorKind::Interrupted, None),
        ] {
            let above = d.clone();
            let hook = move |s: Step| match s {
                Step::Write(f) if f.parent() == Some(&above) => Err(kind.into()),
                _ => Ok(()),
            };
            let found = crate::store::sim::run(hook, || obstacle(&p)).ok().unwrap();
            let folder = d.clone();
            assert_eq!(found, full.map(|full| Obstacle { full, folder }));
        }
        assert_eq!(obstacle(&p), None);
        assert_eq!(std::fs::read_dir(&p.main.dir).unwrap().count(), 0);
        std::fs::remove_dir_all(d).unwrap();
    }
}
