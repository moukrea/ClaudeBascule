//! Signing an account in through the tool : `claude auth login`
//! in the account's own `CLAUDE_CONFIG_DIR` (docs/internals.md). Claude Code opens the browser
//! itself; when the page shows a code instead, it is passed on stdin. A renewal Claude Bascule
//! drives (`renew.rs`) has Claude Code hand its sign-in page's address over instead of opening it
//! (`Handover`).

use crate::config::{Account, AccountList};
use crate::paths::Paths;
use crate::store::{private_dir, sign_in_ended, TokenInfo};
use anyhow::{bail, Context, Result};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{channel, Receiver};

/// The environment variable that names the file where Claude Bascule's program, started by Claude
/// Code as `$BROWSER <address>`, writes that address instead of opening it.
pub const URL_TO: &str = "BASCULE_LOGIN_URL_TO";

/// The account a sign-in runs for, in this process (one at a time: a sign-in by hand or a renewal).
static BUSY: crate::sync::Mutex<Option<String>> = crate::sync::Mutex::new(None);

/// The account whose sign-in is running, if any.
pub fn busy() -> Option<String> {
    BUSY.lock().unwrap().clone()
}

/// Claude Code 2.1.352 opens its sign-in page with `$BROWSER <address>` (the program is started
/// directly with the address as its only argument), else with the system's opener. With
/// `$BROWSER` set to `program` and `URL_TO` to `file`, nothing opens: Claude Bascule's program
/// writes the address to `file` (`take_url`).
#[derive(Clone, Debug)]
pub struct Handover {
    pub program: std::path::PathBuf,
    pub file: std::path::PathBuf,
}

/// The sign-in page's address when Claude Code started this program as `$BROWSER <address>`: a
/// single argument, an https address (Windows may quote it).
pub fn url_from_args(args: &[String]) -> Option<String> {
    let [url] = args else { return None };
    let url = url.trim().trim_matches('"');
    (url.starts_with("https://") && !url.contains(char::is_whitespace)).then(|| url.to_string())
}

/// Whether Claude Code opens its sign-in page by itself when this program runs it: on Linux only with
/// a display (`xdg-open`), which a service started before the desktop does not have.
pub fn opens_browser() -> bool {
    let set = |k| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    !cfg!(target_os = "linux") || set("BROWSER") || set("DISPLAY")
}

/// What Claude Code said after its prompt (a code it did not take, a sign-in it refuses), for the
/// window to show: its last lines, short, without the address and the prompt it always prints.
pub fn said(lines: &[String]) -> Option<String> {
    const USUAL: &[&str] = &[
        "Opening browser to sign in",
        "If the browser didn't open",
        "https://",
        "Login successful",
        "Logged in",
    ];
    let own = lines.iter().map(|l| {
        // The prompt has no line end: what comes next is on its line.
        l.rsplit("Paste code here if prompted >")
            .next()
            .unwrap_or("")
            .trim()
    });
    let own: Vec<&str> = own
        .filter(|l| !l.is_empty() && !USUAL.iter().any(|u| l.contains(u)))
        .collect();
    let last = own[own.len().saturating_sub(3)..].join(" ");
    let short: String = last.chars().take(300).collect();
    (!short.is_empty()).then_some(short)
}

/// Called first by each of Claude Bascule's programs: when Claude Code started it to open its
/// sign-in page during a renewal (`URL_TO` set, the address as the only argument), the address is
/// written to that file (private) and nothing else runs. Returns whether it did so.
pub fn take_url() -> bool {
    let Some(to) = std::env::var_os(URL_TO) else {
        return false;
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(url) = url_from_args(&args) else {
        return false;
    };
    let _ = crate::store::atomic_write_text(std::path::Path::new(&to), &url, 0o600);
    true
}

pub struct Login {
    pub child: Child,
    stdin: Option<ChildStdin>,
    /// Lines Claude Code prints (the sign-in URL among them).
    pub lines: Receiver<String>,
    /// The fingerprint of the refresh token the vault entry held before ("-" for none): the
    /// sign-in must leave another one (`verify`).
    pub before: String,
}

impl Drop for Login {
    fn drop(&mut self) {
        crate::platform::end(&mut self.child);
        *BUSY.lock().unwrap() = None;
    }
}

impl Login {
    /// Sign the account in again, in its vault entry: a new sign-in replaces what the entry holds
    /// (a sign-in that ended, or one that soon ends, docs/internals.md). The active account's
    /// entry holds no token (checked out): the new sign-in lands there, and the service then moves
    /// it into Claude Code's place (`daemon::Cmd::AdoptLogin`).
    pub fn start(paths: &Paths, account: &Account) -> Result<Self> {
        Self::start_with(paths, account, None)
    }

    /// `start`, with Claude Code's sign-in page handed over rather than opened when `handover`
    /// is given. One sign-in at a time (`busy`).
    pub fn start_with(
        paths: &Paths,
        account: &Account,
        handover: Option<&Handover>,
    ) -> Result<Self> {
        {
            let mut busy = BUSY.lock().unwrap();
            if let Some(other) = busy.as_deref() {
                bail!("a sign-in is already running ({other})");
            }
            *busy = Some(account.name.clone());
        }
        let r = Self::spawn(paths, account, handover);
        if r.is_err() {
            *BUSY.lock().unwrap() = None;
        }
        r
    }

    fn spawn(paths: &Paths, account: &Account, handover: Option<&Handover>) -> Result<Self> {
        let slot = paths.account_slot(&account.name);
        let list = AccountList::load(&paths.accounts_file())?;
        refuse_out_of_reach(paths, &list, account)?;
        private_dir(&paths.vault)?;
        private_dir(&slot.dir)?;
        let before = slot
            .oauth()?
            .map(|o| TokenInfo::of(&o).refresh)
            .unwrap_or_else(|| "-".into());
        let mut cmd = crate::platform::claude_that_opens();
        cmd.args(["auth", "login", "--email", &account.email])
            .env("CLAUDE_CONFIG_DIR", &slot.dir)
            .env("DISABLE_AUTOUPDATER", "1")
            .current_dir(&slot.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Without a display it opens no page, and asks for a code to paste.
        crate::platform::with_desktop(&mut cmd);
        if let Some(h) = handover {
            let _ = std::fs::remove_file(&h.file);
            cmd.env("BROWSER", &h.program).env(URL_TO, &h.file);
        }
        let mut child = cmd.spawn().context("run claude auth login")?;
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

/// Refuse a sign-in nobody could use: made where Claude Code would put it out of reach (Windows'
/// Credential Manager), or for the active account once Claude Code reads its own there.
fn refuse_out_of_reach(paths: &Paths, list: &AccountList, account: &Account) -> Result<()> {
    crate::credman::refuse_run(&paths.account_slot(&account.name))?;
    match crate::vault::active_account(paths, list) {
        Some(a) if a.name == account.name => crate::credman::refuse_write(&paths.main),
        _ => Ok(()),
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

    #[test]
    fn what_claude_code_says_of_a_sign_in_is_told_without_its_usual_lines() {
        let lines = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let usual = [
            "Opening browser to sign in…",
            "If the browser didn't open, visit: https://claude.ai/oauth/authorize?z-1&login_hint=a%40b.io",
        ];
        assert_eq!(said(&lines(&usual)), None);
        let mut refused = usual.to_vec();
        refused.push("Paste code here if prompted > That doesn't look like the full code.");
        assert_eq!(
            said(&lines(&refused)).unwrap(),
            "That doesn't look like the full code."
        );
        refused.extend([
            "one",
            "two",
            "This account's organization asks for another sign-in.",
        ]);
        let told = said(&lines(&refused)).unwrap();
        assert!(
            told.starts_with("one two") && told.ends_with("sign-in."),
            "{told}"
        );
    }
    use crate::store::Slot;
    use serde_json::json;

    #[test]
    fn the_sign_in_address_is_taken_from_what_claude_code_hands_over() {
        let one = |a: &str| url_from_args(&[a.to_string()]);
        let url = "https://claude.com/cai/oauth/authorize?code=true&client_id=x&state=y";
        assert_eq!(one(url).as_deref(), Some(url));
        // Windows may quote it.
        assert_eq!(one(&format!("\"{url}\"")).as_deref(), Some(url));
        assert_eq!(one("http://localhost:1/callback"), None);
        assert_eq!(one("--service"), None);
        assert_eq!(one("https://a b"), None);
        assert_eq!(url_from_args(&[]), None);
        assert_eq!(url_from_args(&[url.into(), url.into()]), None);
    }

    /// Claude Code moved its sign-in to Windows' Credential Manager: it would not read the active account's
    /// new one.
    #[test]
    fn a_sign_in_that_would_reach_nobody_is_refused_before_it_starts() {
        let root = std::env::temp_dir().join(format!("bascule-login-no-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut p = Paths::from_env();
        p.vault = root.join("state/accounts");
        p.files_only = true;
        p.main = Slot::config_dir(root.join("main")).files_only();
        private_dir(&p.main.dir).unwrap();
        p.main
            .set_account(Some(&json!({"emailAddress": "a@x.io"})))
            .unwrap();
        let mut list = AccountList::default();
        for e in ["a@x.io", "b@x.io"] {
            list.add(e).unwrap();
        }
        let refused = |n: &str| refuse_out_of_reach(&p, &list, list.by_name(n).unwrap()).is_err();
        assert!(!refused("a") && !refused("b"));
        use crate::credman::tests::turned_on_in;
        turned_on_in(&p.main, || {
            // b's own folder is not concerned: its sign-in is kept for when a switch is possible again.
            assert!(refused("a") && !refused("b"));
            // Not moved yet: a's would go in the file, which is read.
            let there = json!({"claudeAiOauth": {"accessToken": "A1", "refreshToken": "AR"}});
            crate::store::atomic_write(&p.main.creds, &there).unwrap();
            assert!(!refused("a"));
        });
        // The folder it would be made in.
        let b = p.account_slot("b");
        private_dir(&b.dir).unwrap();
        turned_on_in(&b, || assert!(refused("b")));
        let _ = std::fs::remove_dir_all(root);
    }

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
