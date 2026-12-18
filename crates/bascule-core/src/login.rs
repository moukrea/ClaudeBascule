//! Signing an account in through the tool : `claude auth login`
//! in the account's own `CLAUDE_CONFIG_DIR` (docs/internals.md). Claude Code opens the browser
//! itself; when the page shows a code instead, it is passed on stdin.

use crate::config::Account;
use crate::paths::Paths;
use crate::store::{private_dir, sign_in_ended, TokenInfo};
use anyhow::{bail, Context, Result};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{channel, Receiver};

pub struct Login {
    pub child: Child,
    stdin: Option<ChildStdin>,
    /// Lines Claude Code prints (the sign-in URL among them).
    pub lines: Receiver<String>,
    /// The fingerprint of the refresh token the vault entry held before ("-" for none): the
    /// sign-in must leave another one (`verify`).
    pub before: String,
}

impl Login {
    /// Sign the account in again, in its vault entry: a new sign-in replaces what the entry holds
    /// (a sign-in that ended, or one that soon ends, docs/internals.md). The active account's
    /// entry holds no token (checked out): the new sign-in lands there, and the service then moves
    /// it into Claude Code's place (`daemon::Cmd::AdoptLogin`).
    pub fn start(paths: &Paths, account: &Account) -> Result<Self> {
        let slot = paths.account_slot(&account.name);
        private_dir(&paths.vault)?;
        private_dir(&slot.dir)?;
        let before = slot
            .oauth()?
            .map(|o| TokenInfo::of(&o).refresh)
            .unwrap_or_else(|| "-".into());
        let mut child = crate::platform::claude()
            .args(["auth", "login", "--email", &account.email])
            .env("CLAUDE_CONFIG_DIR", &slot.dir)
            .env("DISABLE_AUTOUPDATER", "1")
            .current_dir(&slot.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("run claude auth login")?;
        let (tx, rx) = channel();
        for pipe in [
            child
                .stdout
                .take()
                .map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
            child.stderr.take().map(|p| Box::new(p) as _),
        ]
        .into_iter()
        .flatten()
        {
            let tx = tx.clone();
            std::thread::spawn(move || {
                // The prompt "Paste code here if prompted >" has no newline: split on '>' too.
                let mut r = BufReader::new(pipe);
                let mut buf = vec![];
                loop {
                    buf.clear();
                    match r.read_until(b'\n', &mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            let _ = tx.send(String::from_utf8_lossy(&buf).trim_end().to_string());
                        }
                    }
                }
            });
        }
        Ok(Login {
            stdin: child.stdin.take(),
            child,
            lines: rx,
            before,
        })
    }

    pub fn submit_code(&mut self, code: &str) -> Result<()> {
        let stdin = self.stdin.as_mut().context("login already finished")?;
        stdin.write_all(code.trim().as_bytes())?;
        stdin.write_all(b"\n")?;
        stdin.flush()?;
        Ok(())
    }

    /// The URL in a line Claude Code printed, if any.
    pub fn url_in(line: &str) -> Option<String> {
        line.split_whitespace()
            .find(|w| w.starts_with("https://"))
            .map(str::to_string)
    }
}

/// After `claude auth login` exits: the vault entry must hold a new, usable sign-in (a refresh
/// token other than `before`, the one it held when the sign-in started) for the expected email.
/// A sign-in with another account is undone (its tokens dropped) and reported.
pub fn verify(paths: &Paths, account: &Account, before: &str) -> Result<()> {
    let slot = paths.account_slot(&account.name);
    let now = chrono::Utc::now().timestamp_millis();
    match slot.oauth()? {
        Some(o) if sign_in_ended(&o, now).is_none() && TokenInfo::of(&o).refresh != before => {}
        _ => bail!("no new tokens after sign-in: the login did not finish"),
    }
    match slot.email() {
        Some(e) if e.eq_ignore_ascii_case(&account.email) => Ok(()),
        other => {
            slot.set_oauth(None)?;
            bail!("signed in as {} instead of {}: tokens dropped, sign in again with the right account", other.unwrap_or_else(|| "an unknown account".into()), account.email)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AccountList;
    use crate::store::Slot;
    use serde_json::json;

    #[test]
    fn a_sign_in_counts_only_when_it_leaves_a_new_usable_one() {
        let root = std::env::temp_dir().join(format!("bascule-login-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut p = Paths::from_env();
        p.state = root.join("state");
        p.vault = root.join("state/accounts");
        p.files_only = true;
        p.main = Slot::config_dir(root.join("main")).files_only();
        let list: AccountList =
            toml::from_str("[[account]]\nname=\"b\"\nemail=\"b@x.io\"\n").unwrap();
        let b = list.by_name("b").unwrap();
        let slot = p.account_slot("b");
        private_dir(&slot.dir).unwrap();
        slot.set_account(Some(&json!({"emailAddress": "b@x.io"})))
            .unwrap();
        // Claude Code ended the sign-in; `claude auth login` exits without signing in.
        let ended = json!({"expiresAt": 0, "loginEnded": "time_limit"});
        slot.set_oauth(Some(&ended)).unwrap();
        let before = TokenInfo::of(&ended).refresh;
        assert!(verify(&p, b, &before).is_err());
        // A renewal that did not happen: the old sign-in is still there.
        slot.set_oauth(Some(&json!({"accessToken": "B1", "refreshToken": "BR"})))
            .unwrap();
        assert!(verify(&p, b, &crate::store::fp("BR")).is_err());
        // A new sign-in.
        slot.set_oauth(Some(&json!({"accessToken": "B2", "refreshToken": "BR2"})))
            .unwrap();
        assert!(verify(&p, b, &crate::store::fp("BR")).is_ok());
        assert!(verify(&p, b, &before).is_ok());
        // With another account: dropped.
        slot.set_account(Some(&json!({"emailAddress": "z@x.io"})))
            .unwrap();
        assert!(verify(&p, b, &before).is_err());
        assert!(slot.oauth().unwrap().is_none());
        let _ = std::fs::remove_dir_all(root);
    }
}
