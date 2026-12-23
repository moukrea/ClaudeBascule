//! Signing an account in through the tool : `claude auth login` in a folder of its own
//! (`Paths::signin_slot`, docs/internals.md). Claude Code opens the browser itself; when the page
//! shows a code instead, it is passed on stdin. A renewal Claude Bascule drives (`renew.rs`) has
//! Claude Code hand its sign-in page's address over instead of opening it (`Handover`).
//!
//! What the account had stays where it is meanwhile. The new sign-in takes its place only once it is
//! known to work (`found`, `prove`, then `place`, which moves it with `vault::place`): it
//! belongs to the account, in its own organization, and Anthropic answered a request made with it.
//! Losing a sign-in that works for one that does not is the worst that can happen here, the active
//! account's above all.

use crate::config::{Account, AccountList};
use crate::paths::Paths;
use crate::store::{private_dir, sign_in_ended, Slot, TokenInfo};
use crate::usage::Usage;
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{channel, Receiver};

/// The environment variable that names the file where Claude Bascule's program, started by Claude
/// Code as `$BROWSER <address>`, writes that address instead of opening it.
pub const URL_TO: &str = "BASCULE_LOGIN_URL_TO";

/// The account a sign-in runs for in the service, if any: one at a time, by hand or renewed.
#[derive(Clone, Debug, Default)]
pub struct Signing(std::sync::Arc<crate::sync::Mutex<Option<String>>>);

/// The right to run it, given back when dropped.
#[derive(Debug)]
pub struct Turn(Signing);

impl Drop for Turn {
    fn drop(&mut self) {
        *self.0 .0.lock().unwrap() = None;
    }
}

impl Signing {
    /// The account whose sign-in is running.
    pub fn busy(&self) -> Option<String> {
        self.0.lock().unwrap().clone()
    }

    /// Take the turn for `name`, refused while another sign-in runs. A renewal takes it before it
    /// touches claude.ai, so that a sign-in by hand cannot start in the middle.
    pub fn take(&self, name: &str) -> Result<Turn> {
        let mut busy = self.0.lock().unwrap();
        if let Some(other) = busy.as_deref() {
            bail!("a sign-in is already running ({other})");
        }
        *busy = Some(name.to_string());
        Ok(Turn(self.clone()))
    }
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

/// The program that signs in: Claude Code's own (none). A test names another one: none ever starts the
/// real one, which would reach the network and wait for a browser.
#[derive(Clone, Debug, Default)]
pub struct Program(pub Option<std::path::PathBuf>);

impl Program {
    /// `opens`: it opens its sign-in page itself, in the person's own browser.
    fn command(&self, opens: bool) -> Result<std::process::Command> {
        match &self.0 {
            Some(p) => Ok(std::process::Command::new(p)),
            None if cfg!(test) => bail!("a test names the program that signs in"),
            None if opens => Ok(crate::platform::claude_that_opens()),
            None => Ok(crate::platform::claude()),
        }
    }
}

pub struct Login {
    pub child: Child,
    stdin: Option<ChildStdin>,
    /// Lines Claude Code prints (the sign-in URL among them).
    pub lines: Receiver<String>,
    /// The service's turn, for a sign-in by hand; a renewal holds its own to the end.
    _turn: Option<Turn>,
}

impl Drop for Login {
    fn drop(&mut self) {
        crate::platform::end(&mut self.child);
    }
}

impl Login {
    /// Sign the account in (or again), in its sign-in folder: `settle` then puts the new sign-in
    /// where the account's tokens belong. With `handover`, Claude Code's sign-in page is handed over
    /// rather than opened.
    pub fn start(
        paths: &Paths,
        account: &Account,
        handover: Option<&Handover>,
        turn: Option<Turn>,
        program: &Program,
    ) -> Result<Self> {
        refuse_out_of_reach(paths, account)?;
        let mut cmd = program.command(handover.is_none())?;
        let slot = paths.signin_slot(&account.name);
        private_dir(&paths.vault)?;
        // A sign-in that could not be saved is one to do again.
        crate::store::takes(&paths.vault)?;
        forget(&slot);
        private_dir(&slot.dir)?;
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
            _turn: turn,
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
fn refuse_out_of_reach(paths: &Paths, account: &Account) -> Result<()> {
    crate::credman::refuse_run(&paths.signin_slot(&account.name))?;
    if crate::credman::took(&paths.main).is_none() {
        return Ok(());
    }
    let list = AccountList::load(&paths.accounts_file())?;
    match crate::vault::active_account(paths, &list) {
        Some(a) if a.name == account.name => crate::credman::refuse_write(&paths.main),
        _ => Ok(()),
    }
}

/// Empty a sign-in folder and remove it (its keychain item too on macOS).
pub fn forget(slot: &Slot) {
    let _ = slot.set_oauth(None);
    if let Some((service, account)) = &slot.keychain {
        if slot.dir.exists() {
            crate::platform::keychain_delete(service, account);
        }
    }
    let _ = std::fs::remove_dir_all(&slot.dir);
}

/// The usable sign-in in the account's sign-in folder, when there is one: `claude auth login`
/// finished and it waits to be put in place.
fn waiting(paths: &Paths, name: &str) -> Result<Option<Value>> {
    let slot = paths.signin_slot(name);
    if !slot.dir.exists() {
        return Ok(None);
    }
    let now = crate::observe::now_ms();
    Ok(slot.oauth()?.filter(|o| sign_in_ended(o, now).is_none()))
}

/// Why the sign-in in `slot` cannot be this account's: it is another one's (`vault::not_theirs`), or its
/// address changed at Anthropic and another account of the list has the new one.
fn not_this(paths: &Paths, account: &Account, slot: &Slot) -> Option<String> {
    let theirs = crate::vault::not_theirs(paths, account, slot);
    let list = AccountList::load(&paths.accounts_file()).unwrap_or_default();
    let taken = |e: &String| list.by_email(e).is_some_and(|a| a.name != account.name);
    theirs.or_else(|| {
        let new = slot.email().filter(taken)?;
        Some(format!(
            "the address of {} is now {new} at Anthropic (remove the account and add it again)",
            account.email
        ))
    })
}

/// After `claude auth login` exits: its folder must hold a usable sign-in of the account. Another
/// one's is dropped and reported; what the account had is untouched either way.
pub fn verify(paths: &Paths, account: &Account) -> Result<()> {
    let slot = paths.signin_slot(&account.name);
    if waiting(paths, &account.name)?.is_none() {
        bail!("no new tokens after sign-in: the login did not finish");
    }
    if let Some(why) = not_this(paths, account, &slot) {
        forget(&slot);
        bail!("{why}: not kept, sign in again with the right account");
    }
    Ok(())
}

/// What Anthropic answered to a request made with a new sign-in.
#[derive(Clone, Debug)]
pub enum Proof {
    /// It works (the account's quotas, just read).
    Works(Box<Usage>),
    /// Anthropic refused its token.
    Refused(String),
    /// No answer to go by: the network, a proxy, a read refused for now (429).
    Unknown(String),
}

/// Read the account's quotas once with the sign-in in `slot`. One that has waited for hours is
/// refreshed first, never where the answer may not come back (`net::answers`).
pub fn prove(slot: &Slot, with_resets: bool) -> Proof {
    if matches!(crate::vault::due(slot, 60_000), Ok(true)) && !crate::net::answers() {
        return Proof::Unknown("network: Anthropic does not answer".into());
    }
    let token = match crate::vault::fresh_access(slot, false, 60_000) {
        Ok(Some(t)) => t,
        Ok(None) => return Proof::Refused("it holds no access token".into()),
        Err(e) => return Proof::Unknown(format!("{e:#}")),
    };
    match crate::usage::fetch(&token, with_resets) {
        Ok(u) => Proof::Works(Box::new(u)),
        // A 403 can be a proxy's or a filter's: only a 401 says the token is no good.
        Err(e) => match format!("{e:#}") {
            e if e.contains("HTTP 401") => Proof::Refused(e),
            e => Proof::Unknown(e),
        },
    }
}

/// What to do with a new sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Put it in the account's place.
    Place,
    /// Keep it aside and ask again: the sign-in the account has still works.
    Wait,
    /// It does not work: the account keeps what it has.
    Drop,
}

/// `current`: whether the account still has a usable sign-in. Without one there is nothing to
/// lose: a new sign-in nobody could check yet is better than none.
pub fn next(proof: &Proof, current: bool) -> Next {
    match proof {
        Proof::Works(_) => Next::Place,
        Proof::Refused(_) => Next::Drop,
        Proof::Unknown(_) if current => Next::Wait,
        Proof::Unknown(_) => Next::Place,
    }
}

/// What became of a new sign-in (`place`).
#[derive(Clone, Debug)]
pub enum Settled {
    /// No sign-in waits for this account.
    Nothing,
    /// It took the account's place: Claude Code's for the active account (`active`), else its vault
    /// entry; with the account's quotas when they were read, and its address when that changed at
    /// Anthropic.
    Placed {
        active: bool,
        usage: Option<Box<Usage>>,
        address: Option<String>,
    },
    /// It is kept aside, the account goes on with what it has: it could not be checked yet (why), or
    /// it was and Claude Code holds the place for a moment (`soon`).
    Waits { why: String, soon: bool },
}

/// The new sign-in of `account` that waits to be checked, and where: its sign-in folder, or the active
/// account's vault entry (left there by an older version). One that is not the account's is thrown
/// away and reported.
pub fn found(paths: &Paths, list: &AccountList, account: &Account) -> Result<Option<Slot>> {
    let aside = paths.signin_slot(&account.name);
    if waiting(paths, &account.name)?.is_some() {
        if let Some(why) = not_this(paths, account, &aside) {
            forget(&aside);
            bail!("{why}: not kept");
        }
        return Ok(Some(aside));
    }
    let entry = crate::vault::waiting(paths, list).is_some_and(|n| n == account.name);
    Ok(entry.then(|| paths.account_slot(&account.name)))
}

/// Which sign-in `slot` holds: its refresh token's fingerprint.
pub fn which(slot: &Slot) -> String {
    let o = slot.oauth().ok().flatten();
    o.map_or_else(String::new, |o| TokenInfo::of(&o).refresh)
}

/// Put the new sign-in found in `from` where the account's tokens belong, now that it was checked
/// (`proof`, of the one whose fingerprint is `checked`). With `settle`, the one way a sign-in reaches
/// Claude Code's place or a vault entry. An error leaves the account as it was; the new sign-in is
/// kept for another try, unless Anthropic refused it.
pub fn place(
    paths: &Paths,
    list: &AccountList,
    account: &Account,
    from: &Slot,
    checked: &str,
    proof: Proof,
    wait: std::time::Duration,
) -> Result<Settled> {
    let aside = from.dir == paths.signin_slot(&account.name).dir;
    if which(from) != checked {
        return Ok(Settled::Waits {
            why: "another sign-in was made meanwhile".into(),
            soon: false,
        });
    }
    let active = crate::vault::active_account(paths, list).is_some_and(|a| a.name == account.name);
    let there = if active {
        paths.main.clone()
    } else {
        paths.account_slot(&account.name)
    };
    let usable = |o: &Value| sign_in_ended(o, crate::observe::now_ms()).is_none();
    // What waits in the entry of an account that rests is all it has.
    let current = (aside || active) && there.oauth().ok().flatten().as_ref().is_some_and(usable);
    let works = match (next(&proof, current), &proof) {
        (Next::Place, p) => matches!(p, Proof::Works(_)),
        (Next::Wait, Proof::Unknown(why)) => {
            return Ok(Settled::Waits {
                why: why.clone(),
                soon: false,
            })
        }
        (_, p) => {
            if aside {
                forget(from);
            } else if active {
                from.set_oauth(None)?;
            }
            let why = match p {
                Proof::Refused(why) => why,
                _ => "it does not work",
            };
            bail!("Anthropic refused the new sign-in ({why}): the account keeps the one it had");
        }
    };
    let placed = match crate::vault::place(paths, list, &account.name, from, wait, works) {
        Err(e) if crate::claude_locks::busy(&e) => {
            return Ok(Settled::Waits {
                why: format!("{e:#}"),
                soon: true,
            })
        }
        r => r?,
    };
    if aside {
        forget(from);
    }
    Ok(Settled::Placed {
        active: placed.active,
        usage: match proof {
            Proof::Works(u) => Some(u),
            _ => None,
        },
        address: placed.address,
    })
}

/// `found`, `prove` and `place` in one go, for a program that has nothing else to do meanwhile.
pub fn settle(
    paths: &Paths,
    list: &AccountList,
    account: &Account,
    prove: &dyn Fn(&Slot) -> Proof,
) -> Result<Settled> {
    let Some(from) = found(paths, list, account)? else {
        return Ok(Settled::Nothing);
    };
    let proof = prove(&from);
    let checked = which(&from);
    let wait = crate::vault::PATIENCE;
    place(paths, list, account, &from, &checked, proof, wait)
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
    use serde_json::json;
    use std::path::PathBuf;

    /// Claude Code moved its sign-in to Windows' Credential Manager: it would not read the active account's
    /// new one.
    #[test]
    fn a_sign_in_that_would_reach_nobody_is_refused_before_it_starts() {
        use crate::credman::tests::turned_on_in;
        let l = lab("apart");
        let p = &l.paths;
        let refused = |n: &str| refuse_out_of_reach(p, l.list.by_name(n).unwrap()).is_err();
        assert!(!refused("a") && !refused("b"));
        turned_on_in(&p.main, || {
            // Not moved yet: a's would go in the file, which is read.
            assert!(!refused("a"));
            std::fs::remove_file(&p.main.creds).unwrap();
            // b's is kept for when a switch is possible again.
            assert!(refused("a") && !refused("b"));
        });
        // The folder it would be made in.
        let b = p.signin_slot("b");
        private_dir(&b.dir).unwrap();
        turned_on_in(&b, || assert!(refused("b")));
    }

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

    struct Lab {
        root: PathBuf,
        paths: Paths,
        list: AccountList,
    }

    impl Drop for Lab {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    const DAY: i64 = 86_400_000;

    fn block(token: &str, days: i64, uuid: &str) -> Value {
        json!({"accessToken": format!("A-{token}"), "refreshToken": token, "accountUuid": uuid,
            "expiresAt": crate::observe::now_ms() + 3_600_000,
            "refreshTokenExpiresAt": crate::observe::now_ms() + days * DAY})
    }

    /// a is active (its sign-in ends in two days), b rests with a usable sign-in.
    fn lab(tag: &str) -> Lab {
        let root = std::env::temp_dir().join(format!("bascule-login-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut p = Paths::from_env();
        p.state = root.join("state");
        p.vault = root.join("state/accounts");
        p.config_dir = root.join("config");
        p.files_only = true;
        p.main = Slot::config_dir(root.join("main")).files_only();
        let list: AccountList = toml::from_str(
            "[[account]]\nname=\"a\"\nemail=\"a@x.io\"\n[[account]]\nname=\"b\"\nemail=\"b@x.io\"\n",
        )
        .unwrap();
        list.save(&p.accounts_file()).unwrap();
        p.main.set_oauth(Some(&block("AR", 2, "ua"))).unwrap();
        p.main
            .set_account(Some(&json!({"emailAddress": "a@x.io"})))
            .unwrap();
        let b = p.account_slot("b");
        b.set_oauth(Some(&block("BR", 2, "ub"))).unwrap();
        b.set_account(Some(&json!({"emailAddress": "b@x.io"})))
            .unwrap();
        Lab {
            root,
            paths: p,
            list,
        }
    }

    impl Lab {
        /// What `claude auth login` leaves in the account's sign-in folder.
        fn signs_in(&self, name: &str, email: &str, token: &str) {
            let slot = self.paths.signin_slot(name);
            private_dir(&slot.dir).unwrap();
            slot.set_oauth(Some(&block(token, 30, &format!("u{name}"))))
                .unwrap();
            slot.set_account(Some(&json!({"emailAddress": email})))
                .unwrap();
        }
        fn account(&self, name: &str) -> &Account {
            self.list.by_name(name).unwrap()
        }
        fn settle(&self, name: &str, proof: Proof) -> Result<Settled> {
            settle(&self.paths, &self.list, self.account(name), &move |_| {
                proof.clone()
            })
        }
        fn main(&self) -> String {
            token(&self.paths.main)
        }
        fn entry(&self, name: &str) -> String {
            token(&self.paths.account_slot(name))
        }
        fn aside(&self, name: &str) -> bool {
            self.paths.signin_slot(name).dir.exists()
        }
    }

    fn token(slot: &Slot) -> String {
        slot.oauth()
            .unwrap()
            .and_then(|o| o["refreshToken"].as_str().map(str::to_string))
            .unwrap_or_default()
    }

    fn works() -> Proof {
        Proof::Works(Box::default())
    }

    #[test]
    fn a_sign_in_that_did_not_finish_or_is_another_accounts_changes_nothing() {
        let l = lab("verify");
        assert!(verify(&l.paths, l.account("b")).is_err(), "nothing there");
        // Claude Code ended the sign-in it had there.
        let slot = l.paths.signin_slot("b");
        private_dir(&slot.dir).unwrap();
        slot.set_oauth(Some(&json!({"expiresAt": 0, "loginEnded": "time_limit"})))
            .unwrap();
        assert!(verify(&l.paths, l.account("b")).is_err());
        // Another account signed in: not kept, and b keeps the sign-in it had.
        l.signs_in("b", "z@x.io", "ZR");
        let e = verify(&l.paths, l.account("b")).unwrap_err().to_string();
        assert!(e.contains("z@x.io instead of b@x.io"), "{e}");
        assert!(!l.aside("b"));
        assert_eq!(l.entry("b"), "BR");
        // The right one.
        l.signs_in("b", "B@x.io", "BR2");
        assert!(verify(&l.paths, l.account("b")).is_ok());
    }

    #[test]
    fn a_new_sign_in_takes_its_place_once_it_worked() {
        let l = lab("settle");
        assert!(matches!(l.settle("a", works()), Ok(Settled::Nothing)));
        l.signs_in("a", "a@x.io", "AR2");
        assert_eq!(l.main(), "AR", "nothing moves before the proof");
        assert!(matches!(
            l.settle("a", works()),
            Ok(Settled::Placed { active: true, .. })
        ));
        assert_eq!(l.main(), "AR2");
        assert_eq!(l.entry("a"), "", "one live copy");
        assert!(!l.aside("a"));
        // A resting account's goes to its vault entry; Claude Code is not touched.
        l.signs_in("b", "b@x.io", "BR2");
        assert!(matches!(
            l.settle("b", works()),
            Ok(Settled::Placed { active: false, .. })
        ));
        assert_eq!((l.entry("b"), l.main()), ("BR2".into(), "AR2".into()));
    }

    #[test]
    fn a_refused_sign_in_never_replaces_the_one_that_works() {
        let l = lab("refused");
        for name in ["a", "b"] {
            l.signs_in(name, &format!("{name}@x.io"), "BAD");
            let e = l
                .settle(name, Proof::Refused("usage: HTTP 401".into()))
                .unwrap_err()
                .to_string();
            assert!(e.contains("refused"), "{e}");
            assert!(!l.aside(name), "not kept");
        }
        assert_eq!((l.main(), l.entry("b")), ("AR".into(), "BR".into()));
    }

    #[test]
    fn a_sign_in_nobody_could_check_waits_while_the_current_one_works() {
        let l = lab("unknown");
        let offline = || Proof::Unknown("usage: request failed".into());
        l.signs_in("a", "a@x.io", "AR2");
        assert!(matches!(
            l.settle("a", offline()),
            Ok(Settled::Waits { soon: false, .. })
        ));
        assert_eq!(l.main(), "AR");
        assert!(l.aside("a"), "kept for the next try");
        // The network is back.
        assert!(matches!(
            l.settle("a", works()),
            Ok(Settled::Placed { active: true, .. })
        ));
        assert_eq!(l.main(), "AR2");
        // The current one ended meanwhile: nothing to lose.
        l.paths
            .main
            .set_oauth(Some(&json!({"expiresAt": 0, "loginEnded": "time_limit"})))
            .unwrap();
        l.signs_in("a", "a@x.io", "AR3");
        assert!(matches!(
            l.settle("a", offline()),
            Ok(Settled::Placed { active: true, .. })
        ));
        assert_eq!(l.main(), "AR3");
    }

    #[test]
    fn a_switch_during_the_proof_decides_where_it_goes() {
        let l = lab("switch");
        l.signs_in("a", "a@x.io", "AR2");
        let (paths, list) = (l.paths.clone(), l.list.clone());
        let r = settle(&l.paths, &l.list, l.account("a"), &move |_| {
            crate::vault::switch(&paths, &list, "b").unwrap();
            works()
        });
        assert!(matches!(r, Ok(Settled::Placed { active: false, .. })));
        assert_eq!(l.main(), "BR", "Claude Code stays on b");
        assert_eq!(l.entry("a"), "AR2");
        // Claude Code's config says a, its tokens are b's (a session wrote an older copy back): b's only
        // copy stays, and a's new sign-in goes to its own entry.
        l.paths
            .main
            .set_account(Some(&json!({"emailAddress": "a@x.io"})))
            .unwrap();
        l.signs_in("a", "a@x.io", "AR3");
        assert!(matches!(
            l.settle("a", works()),
            Ok(Settled::Placed { active: false, .. })
        ));
        assert_eq!((l.main(), l.entry("a")), ("BR".into(), "AR3".into()));
    }

    #[test]
    fn a_sign_in_left_in_the_active_accounts_entry_takes_its_place() {
        let l = lab("entry");
        let entry = l.paths.account_slot("a");
        entry
            .set_account(Some(&json!({"emailAddress": "a@x.io"})))
            .unwrap();
        // An older one (what a switch leaves) does not.
        entry.set_oauth(Some(&block("OLD", 1, "ua"))).unwrap();
        assert!(matches!(l.settle("a", works()), Ok(Settled::Nothing)));
        entry.set_oauth(Some(&block("AR2", 30, "ua"))).unwrap();
        assert!(matches!(
            l.settle("a", works()),
            Ok(Settled::Placed { active: true, .. })
        ));
        assert_eq!((l.main(), l.entry("a")), ("AR2".into(), String::new()));
        // Refused, it does not stay there to be tried for ever.
        entry.set_oauth(Some(&block("AR3", 31, "ua"))).unwrap();
        assert!(l.settle("a", Proof::Refused("401".into())).is_err());
        assert_eq!((l.main(), l.entry("a")), ("AR2".into(), String::new()));
    }

    /// The account object of `who` in the organization `org`, and the same ids in its tokens.
    fn ids(slot: &Slot, email: &str, who: &str, org: &str) {
        let object = json!({"emailAddress": email, "accountUuid": who, "organizationUuid": org});
        slot.set_account(Some(&object)).unwrap();
        let mut o = slot.oauth().unwrap().unwrap();
        o["accountUuid"] = json!(who);
        o["organizationUuid"] = json!(org);
        slot.set_oauth(Some(&o)).unwrap();
    }

    #[test]
    fn another_organization_is_not_kept_and_a_new_address_is() {
        let l = lab("whose");
        ids(&l.paths.account_slot("b"), "b@x.io", "ub", "max");
        // However it was made: by hand, by a renewal, or found after a restart.
        for by_verify in [true, false] {
            for (email, org, says) in [
                ("b@x.io", "team", crate::vault::OTHER_ORG),
                ("z@x.io", "z", "z@x.io instead of b@x.io"),
            ] {
                l.signs_in("b", email, "NEW");
                let who = if email == "z@x.io" { "uz" } else { "ub" };
                ids(&l.paths.signin_slot("b"), email, who, org);
                let e = if by_verify {
                    verify(&l.paths, l.account("b")).unwrap_err()
                } else {
                    l.settle("b", works()).unwrap_err()
                };
                let e = e.to_string();
                assert!(e.contains(says), "{e}");
                assert!(!l.aside("b"), "{e}");
                assert_eq!(l.entry("b"), "BR");
            }
        }
        // The same account, whose address changed at Anthropic.
        l.signs_in("b", "new@x.io", "NEW");
        ids(&l.paths.signin_slot("b"), "new@x.io", "ub", "max");
        verify(&l.paths, l.account("b")).unwrap();
        match l.settle("b", works()) {
            Ok(Settled::Placed { address, .. }) => assert_eq!(address.unwrap(), "new@x.io"),
            r => panic!("{r:?}"),
        }
        assert_eq!(l.entry("b"), "NEW");
    }

    #[test]
    fn the_same_sign_in_used_there_since_is_not_put_back_to_its_retired_token() {
        let l = lab("retired");
        l.signs_in("a", "a@x.io", "AR2");
        // The service was killed between the move and the folder's removal; Claude Code then renewed the
        // token.
        let mut o = l.paths.signin_slot("a").oauth().unwrap().unwrap();
        o["refreshToken"] = json!("AR3");
        o["expiresAt"] = json!(crate::observe::now_ms() + 8 * 3_600_000);
        l.paths.main.set_oauth(Some(&o)).unwrap();
        assert!(matches!(
            l.settle("a", works()),
            Ok(Settled::Placed { active: true, .. })
        ));
        assert_eq!((l.main(), l.aside("a")), ("AR3".into(), false));
    }

    #[test]
    fn a_sign_in_that_works_takes_the_place_whenever_it_ends() {
        for (i, days) in [Some(27), None].into_iter().enumerate() {
            let l = lab(&format!("sooner{i}"));
            let old = block("AR", 29, "ua");
            l.paths.main.set_oauth(Some(&old)).unwrap();
            l.signs_in("a", "a@x.io", "AR2");
            let mut o = block("AR2", days.unwrap_or(30), "ua");
            if days.is_none() {
                o.as_object_mut().unwrap().remove("refreshTokenExpiresAt");
            }
            l.paths.signin_slot("a").set_oauth(Some(&o)).unwrap();
            l.settle("a", works()).unwrap();
            assert_eq!(l.main(), "AR2", "{days:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_config_that_cannot_be_written_does_not_make_the_sign_in_fail() {
        let l = lab("link");
        let real = l.root.join("dotfiles.json");
        std::fs::rename(&l.paths.main.conf, &real).unwrap();
        std::os::unix::fs::symlink(&real, &l.paths.main.conf).unwrap();
        l.signs_in("a", "a@x.io", "AR2");
        assert!(matches!(
            l.settle("a", works()),
            Ok(Settled::Placed { active: true, .. })
        ));
        assert_eq!((l.main(), l.aside("a")), ("AR2".into(), false));
    }

    #[test]
    fn a_refresh_under_way_holds_the_new_sign_in_for_a_moment() {
        let l = lab("busy");
        let lock = l.paths.main.dir.join(".oauth_refresh.lock");
        std::fs::create_dir(&lock).unwrap();
        l.signs_in("a", "a@x.io", "AR2");
        let from = found(&l.paths, &l.list, l.account("a")).unwrap().unwrap();
        let put = |checked: &str| {
            let wait = std::time::Duration::from_millis(100);
            place(
                &l.paths,
                &l.list,
                l.account("a"),
                &from,
                checked,
                works(),
                wait,
            )
        };
        assert!(matches!(
            put(&which(&from)),
            Ok(Settled::Waits { soon: true, .. })
        ));
        assert_eq!((l.main(), l.aside("a")), ("AR".into(), true));
        std::fs::remove_dir(&lock).unwrap();
        // Another one than the one that was checked waits for its own check.
        assert!(matches!(
            put("another"),
            Ok(Settled::Waits { soon: false, .. })
        ));
        assert!(matches!(put(&which(&from)), Ok(Settled::Placed { .. })));
        assert_eq!(l.main(), "AR2");
    }

    #[test]
    fn no_test_starts_claude_code() {
        let l = lab("program");
        let e = Login::start(&l.paths, l.account("a"), None, None, &Program::default());
        assert!(e.err().unwrap().to_string().contains("a test names"));
    }

    #[test]
    fn one_sign_in_at_a_time() {
        let signing = Signing::default();
        let turn = signing.take("a").unwrap();
        assert_eq!(signing.busy().as_deref(), Some("a"));
        assert!(signing.take("b").unwrap_err().to_string().contains("(a)"));
        drop(turn);
        assert_eq!(signing.busy(), None);
        assert!(signing.take("b").is_ok());
    }
}
