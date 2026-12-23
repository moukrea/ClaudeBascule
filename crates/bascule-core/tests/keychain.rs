//! What is known of the sign-ins while a keychain is locked, and once it opens, with a stand-in for
//! `security` first on PATH. One test, in a program of its own: PATH belongs to the whole process.
#![cfg(unix)]

use bascule_core::config::AccountList;
use bascule_core::paths::Paths;
use bascule_core::platform::keychain_locked;
use bascule_core::store::Slot;
use bascule_core::vault::{self, Where};
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_sign_in_is_known_again_as_soon_as_its_keychain_opens() {
    let root = std::env::temp_dir().join(format!("bascule-locked-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("bin")).unwrap();
    let _t = Tmp(root.clone());
    // `security` counts how often it is run, and does what `answer` says.
    let tool = root.join("bin/security");
    let script = format!(
        "#!/bin/sh\necho run >>'{0}/runs'\n. '{0}/answer'\n",
        root.display()
    );
    std::fs::write(&tool, script).unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:/usr/bin:/bin", root.join("bin").display());
    std::env::set_var("PATH", path);
    let answer = |text: &str| std::fs::write(root.join("answer"), text).unwrap();
    let runs = || std::fs::read_to_string(root.join("runs")).map_or(0, |t| t.lines().count());

    let mut p = Paths::from_env();
    p.state = root.join("state");
    p.vault = root.join("state/accounts");
    p.config_dir = root.join("config");
    p.files_only = true;
    p.main = Slot::config_dir(root.join("main"));
    p.main.keychain = Some((format!("bascule-test-{}", std::process::id()), "me".into()));
    std::fs::create_dir_all(&p.main.dir).unwrap();
    let mut list = AccountList::default();
    let who = |n: &str| json!({"emailAddress": format!("{n}@x.io"), "accountUuid": n, "organizationUuid": n});
    for n in ["a", "b"] {
        list.add(&format!("{n}@x.io")).unwrap();
        p.account_slot(n).set_account(Some(&who(n))).unwrap();
    }
    // b is in use, and a session has put the older name back in `.claude.json`.
    p.main.set_account(Some(&who("a"))).unwrap();
    let ends = chrono::Utc::now().timestamp_millis() + 8 * 3_600_000;
    let item = json!({"claudeAiOauth": {"accessToken": "B", "refreshToken": "BR", "expiresAt": ends,
        "accountUuid": "b", "organizationUuid": "b"}});
    let open = format!("echo '{item}'");
    let active = || vault::active_account(&p, &list).map(|a| a.name.clone());

    // The service starts while the keychain is locked: the name is all there is.
    answer("exit 36");
    assert_eq!(active().as_deref(), Some("a"));
    assert!(keychain_locked());
    let s = &vault::states(&p, &list).unwrap()[0];
    assert_eq!(s.error.as_deref(), Some("the login keychain is locked"));
    assert_eq!(
        (&s.place, &s.ended),
        (&Where::Active, &None),
        "nothing ended"
    );
    // It opens. Its item is the same as before, and is read at once.
    answer(&open);
    assert_eq!(active().as_deref(), Some("b"));
    assert!(!keychain_locked());

    // macOS asks the person about the item, who is not there: that question comes back later and
    // later, not at each look.
    answer("exec sleep 60");
    let (before, start) = (runs(), Instant::now());
    let e = p.main.oauth().unwrap_err().to_string();
    assert!(e.contains("does not answer"), "{e}");
    assert!(start.elapsed() < Duration::from_secs(30) && keychain_locked());
    let start = Instant::now();
    for _ in 0..3 {
        assert!(p.main.oauth().is_err());
        assert!(p.main.set_oauth(Some(&Value::Null)).is_err());
    }
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(runs(), before + 1);
}
