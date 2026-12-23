//! What the service takes from GitHub for its updates, with a local server in its place. In a program
//! of its own: `BASCULE_TEST_SERVER`, the home folder and the proxies belong to the whole process.

use bascule_core::paths::Paths;
use bascule_core::update::{self, Cause, ARCHIVE, INSTALLER, REPO};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

/// What the server answers to a path: a status, a header, a body, and how many bytes of it come.
#[derive(Clone)]
struct Answer(u16, String, Vec<u8>, usize);

static SITE: LazyLock<Mutex<HashMap<String, Answer>>> = LazyLock::new(Mutex::default);

/// The server, and this process turned to it. The address it listens on.
static SERVER: LazyLock<String> = LazyLock::new(|| {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    let home = std::env::temp_dir().join(format!("bascule-updates-home-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    std::env::set_var("HOME", &home);
    std::env::set_var("USERPROFILE", &home);
    for k in ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY"] {
        std::env::remove_var(k);
        std::env::remove_var(k.to_lowercase());
    }
    std::env::set_var("BASCULE_TEST_SERVER", &at);
    std::thread::spawn(move || {
        for s in listener.incoming().flatten() {
            let mut lines = BufReader::new(s.try_clone().unwrap()).lines();
            let first = lines.next().and_then(Result::ok).unwrap_or_default();
            while lines
                .next()
                .and_then(Result::ok)
                .is_some_and(|l| !l.is_empty())
            {}
            let path = first.split_whitespace().nth(1).unwrap_or_default();
            let path = path.split('?').next().unwrap_or_default();
            let known = SITE.lock().unwrap().get(path).cloned();
            let Answer(status, header, body, sent) =
                known.unwrap_or(Answer(404, String::new(), vec![], 0));
            let mut s = s;
            let _ = write!(
                s,
                "HTTP/1.1 {status} x\r\nContent-Length: {}\r\nConnection: close\r\n{header}\r\n",
                body.len()
            );
            let _ = s.write_all(&body[..sent]);
        }
    });
    at
});

fn put(path: &str, a: Answer) {
    LazyLock::force(&SERVER);
    SITE.lock().unwrap().insert(path.into(), a);
}

fn whole(body: &[u8]) -> Answer {
    Answer(200, String::new(), body.to_vec(), body.len())
}

struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_release_is_used_only_as_it_was_published() {
    LazyLock::force(&SERVER);
    let root = std::env::temp_dir().join(format!("bascule-updates-{}", std::process::id()));
    let _t = Tmp(root.clone());
    let mut p = Paths::from_env();
    p.state = root.join("state");
    std::fs::create_dir_all(&p.state).unwrap();
    let at = |f: &str| format!("/github.com/{REPO}/releases/download/v0.99.0/{f}");
    let sum = |b: &[u8]| format!("{:x}", Sha256::digest(b));
    let (script, archive) = (b"echo hello\n".as_slice(), vec![7u8; 200_000]);
    let sums = format!(
        "{}  {INSTALLER}\n{} *{ARCHIVE}\n",
        sum(script),
        sum(&archive)
    );
    let as_published = || {
        put(&at("SHA256SUMS"), whole(sums.as_bytes()));
        put(&at(INSTALLER), whole(script));
        put(&at(ARCHIVE), whole(&archive));
    };
    as_published();
    let got = update::fetch(&p, "v0.99.0").unwrap();
    assert_eq!(got.version, "0.99.0");
    assert_eq!(std::fs::read(&got.installer).unwrap(), script);
    assert_eq!(std::fs::read(&got.archive).unwrap(), archive);

    let mut other = archive.clone();
    other[100_000] = 8;
    let without = format!("{}  {INSTALLER}\n", sum(script));
    // Not the published file, or one nobody vouches for: never used. A line that is cut, a server
    // that refuses: soon again.
    for (what, file, answer, cause) in [
        ("another archive", ARCHIVE, whole(&other), Cause::Install),
        (
            "another installer",
            INSTALLER,
            whole(b"echo hullo\n"),
            Cause::Install,
        ),
        (
            "no checksum",
            "SHA256SUMS",
            whole(without.as_bytes()),
            Cause::Install,
        ),
        (
            "a cut line",
            ARCHIVE,
            Answer(200, String::new(), archive.clone(), 90_000),
            Cause::Network,
        ),
        (
            "an error",
            INSTALLER,
            Answer(503, String::new(), vec![], 0),
            Cause::Network,
        ),
    ] {
        as_published();
        put(&at(file), answer);
        let (why, got) = update::fetch(&p, "0.99.0").unwrap_err();
        assert_eq!(got, cause, "{what}: {why}");
        assert!(!p.state.join("update").join("0.99.0").exists(), "{what}");
    }
}

#[test]
fn when_githubs_api_refuses_its_website_gives_the_version() {
    let releases = format!("/api.github.com/repos/{REPO}/releases");
    let assets: Vec<_> = [INSTALLER, ARCHIVE]
        .map(|n| serde_json::json!({"name": n}))
        .into();
    let list = serde_json::json!([{"tag_name": "v0.99.0", "assets": assets,
        "body": "## Fixes\n- x", "published_at": "2026-12-22T10:00:00Z", "html_url": "https://x"}]);
    put(&releases, whole(list.to_string().as_bytes()));
    let st = update::check("0.18.1");
    assert_eq!(st.latest.as_deref(), Some("0.99.0"), "{:?}", st.error);
    assert!(st.available && st.published_at.is_some() && st.notes.unwrap().contains("- x"));

    let tag = format!("/github.com/{REPO}/releases/tag/v0.99.1");
    let to = format!("Location: {}{tag}\r\n", *SERVER);
    put(&tag, whole(b"<html>"));
    put(
        &format!("/github.com/{REPO}/releases/latest"),
        Answer(302, to, vec![], 0),
    );
    for status in [403, 429] {
        put(&releases, Answer(status, String::new(), b"{}".to_vec(), 2));
        let st = update::check("0.18.1");
        assert_eq!(st.latest.as_deref(), Some("0.99.1"), "{:?}", st.error);
        assert!(st.available && st.published_at.is_none() && st.answered_at.is_some());
    }
    // Any other refusal says nothing of the releases.
    put(&releases, Answer(500, String::new(), vec![], 0));
    let st = update::check("0.18.1");
    assert!(st.latest.is_none() && st.answered_at.is_none() && st.error.is_some());
}
