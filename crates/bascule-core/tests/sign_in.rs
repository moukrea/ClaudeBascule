//! What `claude auth login` is given, with a stand-in for `claude`: from a terminal (`bascule login`),
//! then from the service. One test, in a program of its own: the environment belongs to the whole
//! process.
#![cfg(unix)]

use bascule_core::config::AccountList;
use bascule_core::login::Login;
use bascule_core::paths::Paths;
use bascule_core::stop;
use std::os::unix::fs::PermissionsExt;

/// Claude Code is found where it is, whatever the PATH, and is told of the proxy its own settings name:
/// without them a sign-in does not start, or cannot fetch its tokens. The service's outlives it (its
/// browser is the person's); a terminal's ends with the Ctrl-C that ends `bascule login`.
#[test]
fn a_sign_in_finds_claude_and_is_told_of_the_proxy() {
    let root = std::env::temp_dir().join(format!("bascule-sign-in-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let home = root.join("home");
    let bin = home.join(".npm-global/bin");
    for d in [&bin, &home.join(".claude"), &root.join("config")] {
        std::fs::create_dir_all(d).unwrap();
    }
    let told = root.join("told");
    let claude = bin.join("claude");
    let script = format!(
        "#!/bin/sh\necho \"$HTTPS_PROXY$CLAUDE_CODE_OAUTH_TOKEN $(ps -o pgid= -p $$)\" > {}\n",
        told.display()
    );
    std::fs::write(&claude, script).unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let settings = r#"{"env": {"HTTPS_PROXY": "http://proxy.corp:3128"}}"#;
    std::fs::write(home.join(".claude/settings.json"), settings).unwrap();
    for (k, _) in std::env::vars() {
        let name = k.to_ascii_uppercase();
        let theirs = name.starts_with("CLAUDE") || name.starts_with("BASCULE");
        if name.ends_with("_PROXY") || name == "INVOCATION_ID" || theirs {
            std::env::remove_var(&k);
        }
    }
    std::env::set_var("HOME", &home);
    // Another sign-in, in the desktop's environment: it is not told of that one.
    std::env::set_var("CLAUDE_CODE_OAUTH_TOKEN", "another");
    std::env::set_var("BASCULE_STATE", root.join("state"));
    std::env::set_var("BASCULE_CONFIG", root.join("config"));
    let mut p = Paths::from_env();
    p.files_only = true;
    let mut list = AccountList::default();
    list.add("pro@example.com").unwrap();
    let ours = unsafe { libc::getpgrp() }.to_string();
    for service in [false, true] {
        if service {
            stop::listen();
        }
        // The PATH has Claude Code's folder; then it has not (installed since, or from ssh).
        for path in [
            format!("{}:/usr/bin:/bin", bin.display()),
            "/usr/bin:/bin".to_string(),
        ] {
            std::env::set_var("PATH", &path);
            let _ = std::fs::remove_file(&told);
            let pro = list.by_name("pro").unwrap();
            let mut l = Login::start(&p, pro, None, None, &Default::default())
                .unwrap_or_else(|e| panic!("service {service}, PATH {path}: {e:#}"));
            l.child.wait().unwrap();
            let said = std::fs::read_to_string(&told).unwrap();
            let (proxy, group) = said.trim().split_once(' ').unwrap();
            assert_eq!(proxy, "http://proxy.corp:3128", "service {service}, {path}");
            assert_eq!(group.trim() != ours, service, "{group} in {ours}");
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}
