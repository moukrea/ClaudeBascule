//! How a resting account's token is renewed, with a stand-in for `claude` first on PATH. One test, in
//! a program of its own: PATH belongs to the whole process.
#![cfg(unix)]

use bascule_core::store::{atomic_write, Slot};
use bascule_core::vault;
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

struct Place {
    root: PathBuf,
    slot: Slot,
}

impl Place {
    /// An entry whose access token has ended, and a `claude` that does `script`.
    fn new(tag: &str, script: &str) -> Place {
        let root =
            std::env::temp_dir().join(format!("bascule-refresh-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (bin, dir) = (root.join("bin"), root.join("entry"));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let slot = Slot::config_dir(&dir).files_only();
        let now = chrono::Utc::now().timestamp_millis();
        let block = |n: u32, expires: i64| {
            json!({"claudeAiOauth": {"accessToken": format!("A{n}"), "refreshToken": format!("R{n}"),
                "expiresAt": expires, "refreshTokenExpiresAt": now + 20 * 86_400_000}})
        };
        atomic_write(&slot.creds, &block(1, now - 60_000)).unwrap();
        let new = root.join("new.json");
        std::fs::write(&new, block(2, now + 8 * 3_600_000).to_string()).unwrap();
        let claude = bin.join("claude");
        std::fs::write(
            &claude,
            format!(
                "#!/bin/sh\nR='{0}'\necho \"$*\" >> \"$R/calls\"\nsave() {{ cp \"$R/new.json\" .credentials.json; }}\n{script}\n",
                root.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bin.display()));
        Place { root, slot }
    }

    fn calls(&self) -> Vec<String> {
        let all = std::fs::read_to_string(self.root.join("calls")).unwrap_or_default();
        all.lines().map(str::to_string).collect()
    }

    fn token(&self) -> Value {
        self.slot.oauth().unwrap().unwrap()["refreshToken"].clone()
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn a_token_is_renewed_once_and_never_where_it_would_be_lost() {
    // Claude Code 2.1.352: `mcp list` waits for each connector of the account, `auth status` ends
    // before the answer, `mcp get` saves the token and ends (with an error: there is no such server).
    let p = Place::new(
        "once",
        "case \"$1 $2\" in 'mcp get') save; exit 1;; *) sleep 5;; esac",
    );
    let start = Instant::now();
    vault::refresh(&p.slot, false, 600_000).unwrap();
    assert!(start.elapsed() < Duration::from_secs(3));
    assert_eq!(p.calls(), ["mcp get claude-bascule-none"]);
    assert_eq!(p.token(), "R2");
    // Good for hours: nothing is asked.
    vault::refresh(&p.slot, false, 600_000).unwrap();
    assert_eq!(p.calls().len(), 1);

    // The answer did not come: the token may have served. It is not sent a second time at once; the
    // next time another command is tried, then the first again.
    let p = Place::new("silent", ":");
    for asked in [
        "mcp get claude-bascule-none",
        "mcp list",
        "mcp get claude-bascule-none",
    ] {
        let e = vault::refresh(&p.slot, false, 600_000).unwrap_err();
        assert!(e.to_string().starts_with("refresh:"), "{e:#}");
        assert_eq!(p.calls().last().unwrap(), asked);
    }
    assert_eq!(p.calls().len(), 3);
    assert_eq!(p.token(), "R1");
    // Another entry is asked the quick way, whatever happened in this one; and once its token is there,
    // what the command goes on with (connectors that do not answer) holds nobody up.
    let start = Instant::now();
    let p = Place::new("goes-on", "save; exec sleep 9");
    vault::refresh(&p.slot, false, 600_000).unwrap();
    assert!(start.elapsed() < Duration::from_secs(6));
    assert_eq!(p.calls(), ["mcp get claude-bascule-none"]);
    assert_eq!(p.token(), "R2");

    // One that lasts is ended, but never between the request and the save: it holds its lock then.
    let limit = Duration::from_secs(1);
    let p = Place::new(
        "long",
        "mkdir .oauth_refresh.lock; sleep 3; save; rmdir .oauth_refresh.lock",
    );
    vault::refresh_within(&p.slot, false, 600_000, limit).unwrap();
    assert_eq!(p.token(), "R2");
    let p = Place::new("stuck", "exec sleep 60");
    let start = Instant::now();
    let e = vault::refresh_within(&p.slot, false, 600_000, limit).unwrap_err();
    assert!(e.to_string().contains("did not finish"), "{e:#}");
    assert!(start.elapsed() < Duration::from_secs(20));

    // Anthropic refuses a token its date says good: renewed all the same, once.
    let p = Place::new("refused", "save");
    vault::refresh(&p.slot, false, 600_000).unwrap();
    std::fs::write(
        p.root.join("new.json"),
        std::fs::read_to_string(p.root.join("new.json"))
            .unwrap()
            .replace("A2", "A3")
            .replace("R2", "R3"),
    )
    .unwrap();
    vault::renew_refused(&p.slot, false).unwrap();
    assert_eq!((p.calls().len(), p.token()), (2, json!("R3")));
    // The refresh token is refused too: Claude Code empties the block, and that is an answer.
    let ended = json!({"claudeAiOauth": {"accessToken": "", "refreshToken": "", "expiresAt": 0}});
    std::fs::write(p.root.join("new.json"), ended.to_string()).unwrap();
    vault::renew_refused(&p.slot, false).unwrap();
    assert_eq!((p.calls().len(), p.token()), (3, json!("")));
    vault::renew_refused(&p.slot, false).unwrap();
    assert_eq!(p.calls().len(), 3, "nothing to renew any more");

    // Another Claude Code is renewing it: left alone.
    let p = Place::new("held", "save");
    let lock = p.slot.dir.join(".oauth_refresh.lock");
    std::fs::create_dir(&lock).unwrap();
    assert!(vault::refresh(&p.slot, false, 600_000).is_err());
    assert!(p.calls().is_empty());
    std::fs::remove_dir(&lock).unwrap();

    // Nothing can be saved there (a full or read-only disk): the token is not spent. Root writes
    // anywhere.
    let mode = |m| std::fs::set_permissions(&p.slot.dir, std::fs::Permissions::from_mode(m));
    mode(0o500).unwrap();
    let writable = std::fs::write(p.slot.dir.join("probe"), "").is_ok();
    let r = vault::refresh(&p.slot, false, 600_000);
    mode(0o700).unwrap();
    if !writable {
        let e = format!("{:#}", r.unwrap_err());
        assert!(e.contains("nothing can be saved"), "{e}");
        assert!(p.calls().is_empty());
        vault::refresh(&p.slot, false, 600_000).unwrap();
        assert_eq!(p.token(), "R2");
    }
    drop(p);

    // The program outlives whoever asked: in a group of its own, a restart or a Ctrl-C does not end
    // it between the answer and its save.
    let p = Place::new("apart", "ps -o pgid= -p $$ > \"$R/group\"; save");
    vault::refresh(&p.slot, false, 600_000).unwrap();
    let group = std::fs::read_to_string(p.root.join("group")).unwrap();
    let ours = std::process::Command::new("ps")
        .args(["-o", "pgid=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    assert_ne!(group.trim(), String::from_utf8_lossy(&ours.stdout).trim());
}
