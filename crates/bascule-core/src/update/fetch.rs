//! What an update needs, downloaded and checked while the service works as usual: the release's
//! checksums, its installer and its archive, in `<state>/update`. Only then does the service stop
//! to be replaced, for a second or two.

use super::{user_agent, Cause, ARCHIVE, INSTALLER, REPO};
use crate::paths::Paths;
use anyhow::Context;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A release ready to install.
#[derive(Clone, Debug, PartialEq)]
pub struct Package {
    pub version: String,
    pub installer: PathBuf,
    pub archive: PathBuf,
}

/// The longest a download may take: a silent line is given up after a minute, a slow one then.
const DOWNLOAD: Duration = Duration::from_secs(20 * 60);

fn dir(paths: &Paths) -> PathBuf {
    paths.state.join("update")
}

/// What an update needs: the download, what the installer unpacks and keeps, and some left for the
/// machine to work. The installer looks closer.
const ROOM: u64 = 100 << 20;

/// Forget what was downloaded: the update is over.
pub fn clear(paths: &Paths) {
    let _ = std::fs::remove_dir_all(dir(paths));
}

/// `data` is the file `name` the release's `SHA256SUMS` (`sha256sum` output) lists.
pub fn checksum_ok(sums: &str, name: &str, data: &[u8]) -> bool {
    use sha2::{Digest, Sha256};
    listed(sums, name, &format!("{:x}", Sha256::digest(data)))
}

fn listed(sums: &str, name: &str, got: &str) -> bool {
    sums.lines().any(|line| {
        let mut it = line.split_whitespace();
        let (Some(want), Some(file)) = (it.next(), it.next()) else {
            return false;
        };
        file.trim_start_matches('*') == name && want.eq_ignore_ascii_case(got)
    })
}

/// Download `version` and check it against its `SHA256SUMS`. The error says whether the network is
/// what failed: the version is then tried again within minutes.
pub fn fetch(paths: &Paths, version: &str) -> Result<Package, (String, Cause)> {
    let version = version.trim_start_matches('v').to_string();
    let base = format!("https://github.com/{REPO}/releases/download/v{version}");
    // A folder of its own: another version may still be on its way.
    let dir = dir(paths).join(&version);
    let _ = std::fs::remove_dir_all(&dir);
    // A download must not take the last of the disk: the accounts' sign-ins are written there.
    if let Some(free) = crate::platform::free_room(&paths.state).filter(|f| *f < ROOM) {
        let why = format!(
            "not enough room on the disk: {} MB are needed, {} MB are free",
            ROOM >> 20,
            free >> 20
        );
        return Err((why, Cause::Room));
    }
    let r = (|| {
        crate::store::private_dir(&dir).map_err(here)?;
        let get = |name: &str| {
            let to = dir.join(name);
            download(&format!("{base}/{name}"), &to)
                .map_err(|(e, c)| (format!("{name} could not be downloaded: {e}"), c))
                .map(|sum| (to, sum))
        };
        let (sums, _) = get("SHA256SUMS")?;
        let sums = std::fs::read_to_string(sums).map_err(here)?;
        let mut files = vec![];
        for name in [INSTALLER, ARCHIVE] {
            let (file, sum) = get(name)?;
            if !listed(&sums, name, &sum) {
                return Err((
                    format!("{name} does not match the release's checksum: not installed"),
                    Cause::Install,
                ));
            }
            files.push(file);
        }
        let archive = files.remove(1);
        Ok(Package {
            version: version.clone(),
            installer: files.remove(0),
            archive,
        })
    })();
    if r.is_err() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    r
}

fn here(e: impl Into<anyhow::Error>) -> (String, Cause) {
    (format!("{:#}", e.into()), Cause::Install)
}

/// Download `url` into the file `to`; its SHA-256.
fn download(url: &str, to: &Path) -> Result<String, (String, Cause)> {
    use sha2::{Digest, Sha256};
    let network = |e: String| (e, Cause::Network);
    let resp = crate::net::downloads()
        .get(&crate::net::address(url))
        .set("User-Agent", &user_agent())
        .call();
    let r = match resp {
        Ok(r) => r,
        Err(ureq::Error::Status(code, _)) => {
            return Err(network(format!("GitHub answered HTTP {code}")))
        }
        Err(e) => return Err(network(format!("GitHub unreachable: {e}"))),
    };
    let length: Option<u64> = r.header("Content-Length").and_then(|v| v.parse().ok());
    let mut body = r.into_reader();
    let mut file = std::fs::File::create(to)
        .context("the download could not be written")
        .map_err(here)?;
    let (mut hash, mut size) = (Sha256::new(), 0u64);
    let until = Instant::now() + DOWNLOAD;
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = match body.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => return Err(network(format!("the connection was cut ({e})"))),
        };
        file.write_all(&buf[..n])
            .context("the download could not be written")
            .map_err(here)?;
        hash.update(&buf[..n]);
        size += n as u64;
        if Instant::now() > until {
            return Err(network("the connection is too slow".into()));
        }
    }
    if length.is_some_and(|l| l != size) {
        return Err(network("the connection was cut".into()));
    }
    file.sync_all().map_err(here)?;
    Ok(format!("{:x}", hash.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_used_only_if_the_release_lists_its_checksum() {
        let script = b"#!/bin/sh\necho hi\n";
        let sums = "0d5c4c4b6c1e4e2a7d0c1c0e5d0f8b6f5b4b3c2a1f0e9d8c7b6a5f4e3d2c1b0a  claude-bascule-linux-x86_64.tar.gz\n\
                    82c0dc9c3f4d4d1bf8b0bd4b9e2aeb0d3b3f1e6f0eb2ef4c5b3a2f8b9e6c1d7a  install.ps1\n";
        use sha2::{Digest, Sha256};
        let good = format!("{:x}", Sha256::digest(script));
        let with = format!("{sums}{good}  install.sh\n");
        assert!(checksum_ok(&with, "install.sh", script));
        // `sha256sum -b` marks binary files with '*'; uppercase hex is the same digest.
        assert!(checksum_ok(
            &format!("{} *install.sh", good.to_uppercase()),
            "install.sh",
            script
        ));
        // Another file's line, a changed script, no line: refused.
        assert!(!checksum_ok(&with, "install.ps1", script));
        assert!(!checksum_ok(
            &with,
            "install.sh",
            b"#!/bin/sh\necho changed\n"
        ));
        assert!(!checksum_ok(sums, "install.sh", script));
        assert!(!checksum_ok("", "install.sh", script));
    }
}
