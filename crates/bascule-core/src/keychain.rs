//! The macOS login keychain, where Claude Code keeps its sign-ins on a Mac.
//!
//! macOS lets the programs it trusts with an item read it, and asks the person for any other; the
//! program that wrote it last is the one it trusts (seen with macOS 26: an item written through the
//! system's framework by another program can no longer be read by `security`). Claude Code reads and
//! writes its items with the system's `security` program: so does this, and nobody is asked. A sign-in
//! goes to that program on its standard input: a command line shows to every user of the computer, and
//! some companies' tools keep it.

use crate::platform::TooLong;
use anyhow::{bail, Context, Result};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long `security` has to answer: it can wait for the person.
const PATIENCE: Duration = Duration::from_secs(10);
/// The longest line given to `security -i`, Claude Code's own limit (2.1.337): it reads 4095 bytes and
/// takes the rest of a longer line for another command, which leaves half a sign-in in the item.
const LINE: usize = 4032;

/// Claude Code's keychain service for a config dir: `Claude Code-credentials`, plus
/// `-<first 8 hex of sha256(dir)>` when `CLAUDE_CONFIG_DIR` is set (read in its bundle).
pub fn keychain_service(config_dir: Option<&Path>) -> String {
    use sha2::{Digest, Sha256};
    match config_dir {
        None => "Claude Code-credentials".into(),
        Some(d) => {
            let h = Sha256::digest(d.to_string_lossy().as_bytes());
            let hex: String = h.iter().take(4).map(|b| format!("{b:02x}")).collect();
            format!("Claude Code-credentials-{hex}")
        }
    }
}

pub fn keychain_account() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "claude".into())
}

/// The keychain item's text, None when there is none. A locked keychain is an error (`KeychainLocked`):
/// read all the same, it would have macOS ask for its password at each look.
pub fn keychain_read(service: &str, account: &str) -> Result<Option<String>> {
    let args = ["find-generic-password", "-a", account, "-s", service, "-w"];
    let out = use_item(service, account, false, &args, "")?;
    if out.status.code() == Some(44) {
        return Ok(None);
    }
    if !out.status.success() {
        bail!("security find-generic-password failed ({})", out.status);
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(Some(from_hex(text.trim_end_matches('\n'))))
}

/// An item that holds a character outside plain ASCII is printed in hexadecimal by `security`.
fn from_hex(text: &str) -> String {
    let bytes: Option<Vec<u8>> = (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect();
    match bytes.map(String::from_utf8) {
        Some(Ok(t)) if t.starts_with('{') => t,
        _ => text.to_string(),
    }
}

/// Write the item's text, making the item when there is none.
pub fn keychain_write(service: &str, account: &str, text: &str) -> Result<()> {
    let out = match put_line(service, account, text) {
        Some(line) => use_item(service, account, true, &["-i"], &line)?,
        // Longer than it reads (a sign-in kept with the logins of several MCP servers): on its command
        // line, where Claude Code puts this same item each time it renews the token.
        None => {
            let put = [
                "add-generic-password",
                "-U",
                "-a",
                account,
                "-s",
                service,
                "-w",
                text,
            ];
            use_item(service, account, true, &put, "")?
        }
    };
    if !out.status.success() {
        bail!("security add-generic-password failed ({})", out.status);
    }
    Ok(())
}

pub fn keychain_delete(service: &str, account: &str) {
    let _ = security(
        &["delete-generic-password", "-a", account, "-s", service],
        "",
    );
}

/// The line that has `security -i` write an item; None when it is too long for it. The text as it is,
/// its quotes escaped, rather than in hexadecimal as Claude Code gives it: nearly twice as much fits.
fn put_line(service: &str, account: &str, text: &str) -> Option<String> {
    let quoted = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    let line = format!(
        "add-generic-password -U -a {} -s {} -w {}\n",
        quoted(account),
        quoted(service),
        quoted(text)
    );
    let one = line.bytes().filter(|b| b.is_ascii_control()).count() == 1;
    (line.len() <= LINE && one).then_some(line)
}

/// The keychain that holds the item waits for its password (it locks itself after some time, or when the
/// computer sleeps): nothing was read nor written, nobody was asked, and it can be tried again at once.
#[derive(Clone, Copy, Debug)]
pub struct KeychainLocked;

impl std::fmt::Display for KeychainLocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the login keychain is locked")
    }
}

impl std::error::Error for KeychainLocked {}

/// `security` did not answer: macOS asks the person whether it may use the item (another program wrote
/// it last). Not asked again for a while (`Asked`).
#[derive(Clone, Copy, Debug)]
pub struct Unanswered;

impl std::fmt::Display for Unanswered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the login keychain does not answer: macOS asks whether its item may be used")
    }
}

impl std::error::Error for Unanswered {}

/// Whether the last use of a keychain found it locked, or had no answer.
static LOCKED: AtomicBool = AtomicBool::new(false);

/// Whether the sign-ins are out of reach until the person gives a keychain's password, as far as its last
/// use says: they are told once (`Daemon::look_at_keychain`).
pub fn keychain_locked() -> bool {
    LOCKED.load(Ordering::SeqCst)
}

/// An item macOS asked about in vain: each time opens a window on the person's screen. It is used again once
/// it was written since, or later and later (`cic::retry_in`).
struct Asked {
    service: String,
    /// When it had been written.
    stamp: Option<String>,
    times: u32,
    at: Instant,
}
static ASKED: Mutex<Vec<Asked>> = Mutex::new(vec![]);

fn asked() -> MutexGuard<'static, Vec<Asked>> {
    ASKED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Use the item through `security`, unless that would have macOS ask the person: `args`, with `input` on
/// its standard input, for `PATIENCE` at most. `make`: the item is made when it is not there.
fn use_item(
    service: &str,
    account: &str,
    make: bool,
    args: &[&str],
    input: &str,
) -> Result<Output> {
    let stamp = keychain_stamp(service, account);
    let out = if locked(service, account, make) {
        Err(KeychainLocked.into())
    } else if in_vain(&asked(), service, stamp.as_deref()) {
        Err(Unanswered.into())
    } else {
        security(args, input)
    };
    let out = match out {
        // Locked since, or in a session where nobody may be asked.
        Ok(o) if o.status.code() == Some(36) => Err(KeychainLocked.into()),
        Err(e) if e.is::<TooLong>() => {
            note_asked(&mut asked(), service, stamp);
            Err(Unanswered.into())
        }
        Ok(o) => {
            asked().retain(|a| a.service != service);
            Ok(o)
        }
        Err(e) => Err(e),
    };
    let silent = |e: &anyhow::Error| e.is::<KeychainLocked>() || e.is::<Unanswered>();
    LOCKED.store(out.as_ref().is_err_and(silent), Ordering::SeqCst);
    out
}

/// macOS asked about this item in vain, once more if it was not written since.
fn note_asked(asked: &mut Vec<Asked>, service: &str, stamp: Option<String>) {
    let before = asked.iter().find(|a| a.service == service);
    let times = before.filter(|a| a.stamp == stamp).map_or(0, |a| a.times) + 1;
    asked.retain(|a| a.service != service);
    asked.push(Asked {
        service: service.to_string(),
        stamp,
        times,
        at: Instant::now(),
    });
}

/// Whether macOS asked about this item in vain a short time ago, and it was not written since.
fn in_vain(asked: &[Asked], service: &str, stamp: Option<&str>) -> bool {
    let same = |a: &&Asked| a.service == service && a.stamp.as_deref() == stamp;
    let again = |a: &Asked| Duration::from_millis(crate::cic::retry_in(a.times).max(0) as u64);
    asked
        .iter()
        .find(same)
        .is_some_and(|a| a.at.elapsed() < again(a))
}

fn security(args: &[&str], input: &str) -> Result<Output> {
    let mut child = Command::new("security")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("run security")?;
    // Closed at the end of the statement: `security -i` reads until then. A pipe holds more than `LINE`.
    let _ = child
        .stdin
        .take()
        .map(|mut to| to.write_all(input.as_bytes()));
    crate::platform::answer_within(child, PATIENCE).context("run security")
}

/// When the item was last written, to the second (`20261222184419Z`); None when there is none, or on
/// the other systems. The system says it to any program, in a tenth of a millisecond: reading the item
/// to know whether it changed runs a program each time.
pub fn keychain_stamp(service: &str, account: &str) -> Option<String> {
    #[cfg(target_os = "macos")]
    return system::written(service, account);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (service, account);
        None
    }
}

/// Whether macOS would ask the person for a keychain's password before this item is read or written: the
/// keychain that holds it is locked or, to make one that is not there (`make`), the default keychain is, or
/// there is none (`security` would have macOS offer to make one). Asked of the system in this program,
/// which asks nobody.
fn locked(service: &str, account: &str, make: bool) -> bool {
    #[cfg(target_os = "macos")]
    return system::locked(service, account, make);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (service, account, make);
        false
    }
}

/// What macOS says of an item to any program, with no question to the person: all but its text.
#[cfg(target_os = "macos")]
mod system {
    use core_foundation::base::{CFRelease, CFTypeRef};
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    #[repr(C)]
    struct Asked {
        count: u32,
        tags: *const u32,
        formats: *const u32,
    }
    #[repr(C)]
    struct Attribute {
        tag: u32,
        len: u32,
        data: *const u8,
    }
    #[repr(C)]
    struct Attributes {
        count: u32,
        all: *const Attribute,
    }

    #[link(name = "Security", kind = "framework")]
    extern "C" {
        fn SecKeychainFindGenericPassword(
            keychain: CFTypeRef,
            service_len: u32,
            service: *const u8,
            account_len: u32,
            account: *const u8,
            data_len: *mut u32,
            data: *mut *mut c_void,
            item: *mut CFTypeRef,
        ) -> i32;
        fn SecKeychainItemCopyAttributesAndData(
            item: CFTypeRef,
            asked: *const Asked,
            class: *mut u32,
            found: *mut *const Attributes,
            data_len: *mut u32,
            data: *mut *mut c_void,
        ) -> i32;
        fn SecKeychainItemFreeAttributesAndData(found: *const Attributes, data: *mut c_void)
            -> i32;
        fn SecKeychainItemCopyKeychain(item: CFTypeRef, keychain: *mut CFTypeRef) -> i32;
        fn SecKeychainCopyDefault(keychain: *mut CFTypeRef) -> i32;
        fn SecKeychainGetStatus(keychain: CFTypeRef, status: *mut u32) -> i32;
    }

    /// An object the system gave, given back at the end.
    struct Given(CFTypeRef);

    impl Given {
        fn by(call: impl FnOnce(*mut CFTypeRef) -> i32) -> Option<Given> {
            let mut it: CFTypeRef = null();
            if call(&mut it) != 0 || it.is_null() {
                return None; // Never a `Given` of nothing: giving it back ends the program.
            }
            Some(Given(it))
        }
    }

    impl Drop for Given {
        fn drop(&mut self) {
            unsafe { CFRelease(self.0) }
        }
    }

    fn item(service: &str, account: &str) -> Option<Given> {
        let (s, a) = (service.as_bytes(), account.as_bytes());
        let (s_len, a_len) = (s.len() as u32, a.len() as u32);
        let (keychain, len, text) = (null(), null_mut(), null_mut());
        Given::by(|it| unsafe {
            SecKeychainFindGenericPassword(
                keychain,
                s_len,
                s.as_ptr(),
                a_len,
                a.as_ptr(),
                len,
                text,
                it,
            )
        })
    }

    pub fn locked(service: &str, account: &str, make: bool) -> bool {
        const UNLOCKED: u32 = 1;
        let is_open = |k: Given| {
            let mut status = 0;
            let known = unsafe { SecKeychainGetStatus(k.0, &mut status) } == 0;
            known.then_some(status & UNLOCKED != 0)
        };
        match item(service, account) {
            Some(i) => {
                let holds = Given::by(|it| unsafe { SecKeychainItemCopyKeychain(i.0, it) });
                holds.and_then(is_open) == Some(false)
            }
            None if make => {
                let default = Given::by(|it| unsafe { SecKeychainCopyDefault(it) });
                default.and_then(is_open) != Some(true)
            }
            None => false,
        }
    }

    pub fn written(service: &str, account: &str) -> Option<String> {
        let tag = u32::from_be_bytes(*b"mdat");
        let asked = Asked {
            count: 1,
            tags: &tag,
            formats: null(),
        };
        let item = item(service, account)?;
        let mut found: *const Attributes = null();
        unsafe {
            let r = SecKeychainItemCopyAttributesAndData(
                item.0,
                &asked,
                null_mut(),
                &mut found,
                null_mut(),
                null_mut(),
            );
            if r != 0 || found.is_null() {
                return None;
            }
            let one = (*found).all;
            let known = (*found).count == 1 && !one.is_null() && !(*one).data.is_null();
            let text = known.then(|| std::slice::from_raw_parts((*one).data, (*one).len as usize));
            let text = text.map(String::from_utf8_lossy);
            let text = text.map(|t| t.trim_end_matches('\0').to_string());
            SecKeychainItemFreeAttributesAndData(found, null_mut());
            text.filter(|t| !t.is_empty())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sign_in_is_written_on_one_line_or_not_that_way() {
        assert_eq!(
            put_line("Claude Code-credentials", "a user", r#"{"a":"\u00e9"}"#).unwrap(),
            r#"add-generic-password -U -a "a user" -s "Claude Code-credentials" -w "{\"a\":\"\\u00e9\"}""#
                .to_owned()
                + "\n"
        );
        // Cut in two, its rest would be read as a command and the item would hold half a sign-in.
        let around = put_line("s", "a", "").unwrap().len();
        assert!(put_line("s", "a", &"x".repeat(LINE - around)).is_some());
        assert!(put_line("s", "a", &"x".repeat(LINE - around + 1)).is_none());
        assert!(put_line("s", "a", &"\"".repeat((LINE - around) / 2 + 1)).is_none());
        assert!(put_line("s", "a\ndelete-keychain", "{}").is_none());
        assert!(put_line("s", "a", "{\n}").is_none());
    }

    #[test]
    fn a_question_nobody_answers_comes_back_later_and_later() {
        let mut all = vec![];
        let (then, later) = (Some("20261222184416Z"), Some("20261222184419Z"));
        assert!(!in_vain(&all, "s", then));
        note_asked(&mut all, "s", then.map(str::to_string));
        assert!(in_vain(&all, "s", then));
        assert!(!in_vain(&all, "another", then));
        assert!(!in_vain(&all, "s", later), "written since");
        let ago = |all: &mut Vec<Asked>, s: u64| match Instant::now()
            .checked_sub(Duration::from_secs(s))
        {
            Some(at) => all[0].at = at,
            None => all.clear(), // a computer started a moment ago
        };
        ago(&mut all, 61);
        assert!(!in_vain(&all, "s", then), "a minute later, once more");
        note_asked(&mut all, "s", then.map(str::to_string));
        ago(&mut all, 61);
        assert!(all.is_empty() || in_vain(&all, "s", then), "then five");
        note_asked(&mut all, "s", later.map(str::to_string));
        assert_eq!((all.len(), all[0].times), (1, 1), "another item now");
    }

    #[test]
    fn an_item_printed_in_hexadecimal_is_read_as_the_text_it_is() {
        assert_eq!(from_hex("7b22c3a9223a317d"), "{\"é\":1}");
        for text in ["{}", "{\"a\":1}", "", "abc", "7b2", "+1", "deadbeef"] {
            assert_eq!(from_hex(text), text);
        }
    }

    /// With an item of its own in the login keychain, removed at the end: for a runner
    /// (`cargo test -p bascule-core --lib on_a_mac -- --ignored`).
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn on_a_mac_a_keychain_item_is_kept_whole_and_passes_on_no_command_line() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("bascule-keychain-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        // The real program, behind one that notes its command line.
        let (tool, said) = (d.join("security"), d.join("said"));
        let script =
            "#!/bin/sh\necho \"$*\" >>\"$(dirname \"$0\")/said\"\nexec /usr/bin/security \"$@\"\n";
        std::fs::write(&tool, script).unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = std::env::var("PATH").unwrap();
        std::env::set_var("PATH", format!("{}:{path}", d.display()));
        let service = format!("claude-bascule-test-{}", std::process::id());
        let user = keychain_account();
        // Every character JSON has, and as much as fits.
        let every: String = (' '..='~').collect();
        let short = serde_json::json!({"claudeAiOauth": "made-up-secret", "x": every}).to_string();
        let full = format!(
            "{{\"claudeAiOauth\":\"made-up-secret{}\"}}",
            "x".repeat(3800)
        );
        let long = format!("{{\"claudeAiOauth\":\"{}\"}}", "x".repeat(20_000));
        let r = (|| -> Result<String> {
            anyhow::ensure!(keychain_read(&service, &user)?.is_none(), "not there yet");
            anyhow::ensure!(keychain_stamp(&service, &user).is_none(), "not there yet");
            for text in [&short, &full, &short] {
                keychain_write(&service, &user, text)?;
                anyhow::ensure!(keychain_read(&service, &user)?.as_ref() == Some(text));
            }
            let said = std::fs::read_to_string(&said)?;
            // It says when it was written: that second, and another one later.
            let stamp = || keychain_stamp(&service, &user).unwrap_or_default();
            let (first, now) = (
                stamp(),
                chrono::Utc::now().format("%Y%m%d%H%M%SZ").to_string(),
            );
            anyhow::ensure!(first.len() == now.len() && first <= now, "{first} {now}");
            std::thread::sleep(Duration::from_millis(1100));
            anyhow::ensure!(stamp() == first);
            // The logins of many MCP servers: `security` still makes the item, which it can read.
            for text in [&long, &short, &long] {
                keychain_write(&service, &user, text)?;
                anyhow::ensure!(keychain_read(&service, &user)?.as_ref() == Some(text));
                anyhow::ensure!(stamp() > first);
            }
            Ok(said)
        })();
        keychain_delete(&service, &user);
        let gone = keychain_read(&service, &user);
        std::env::set_var("PATH", path);
        std::fs::remove_dir_all(d).unwrap();
        let said = r.unwrap();
        // Another test may be at work with the same program.
        assert!(said.lines().filter(|l| *l == "-i").count() >= 3, "{said}");
        assert!(!said.contains("made-up-secret"), "{said}");
        assert_eq!(gone.unwrap(), None);
    }

    /// A keychain that is locked next to one that is not: only the one that holds the item counts, and
    /// an item that is in none is not there (Claude Code then keeps its sign-in in the file). For a runner
    /// alone: it changes the user's list of keychains. Each look is a program of its own: one keeps what it
    /// once knew of them.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn on_a_mac_only_the_keychain_that_holds_the_item_is_told_locked() {
        const ASKED: &str = "BASCULE_TEST_KEYCHAIN";
        if std::env::var_os("GITHUB_ACTIONS").is_none() {
            return;
        }
        let user = keychain_account();
        if let Ok(what) = std::env::var(ASKED) {
            let said = match what.split_once(' ').unwrap() {
                ("read", s) => keychain_read(s, &user).map(|t| t.unwrap_or("nothing".into())),
                (_, s) => keychain_write(s, &user, "{}").map(|_| "written".to_string()),
            };
            println!("SAID {}", said.unwrap_or_else(|e| e.to_string()));
            return;
        }
        let ask = |what: &str| {
            let me =
                "keychain::tests::on_a_mac_only_the_keychain_that_holds_the_item_is_told_locked";
            let out = Command::new(std::env::current_exe().unwrap())
                .args([me, "--exact", "--ignored", "--nocapture"])
                .env(ASKED, what)
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&out.stdout).into_owned();
            let said = said.lines().find_map(|l| l.split_once("SAID "));
            said.map(|(_, s)| s.to_string()).unwrap_or_default()
        };
        let tool = |args: &[&str]| {
            let out = security(args, "").unwrap();
            assert!(out.status.success(), "{args:?} {out:?}");
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        let quoted = |said: String| -> Vec<String> {
            let paths = said.lines().filter_map(|l| l.split('"').nth(1));
            paths.map(str::to_string).collect()
        };
        let list = quoted(tool(&["list-keychains", "-d", "user"]));
        let login = quoted(tool(&["default-keychain", "-d", "user"])).remove(0);
        let other = format!("bascule-test-{}.keychain-db", std::process::id());
        let other = std::env::temp_dir().join(other).display().to_string();
        tool(&["create-keychain", "-p", "x", &other]);
        tool(&["unlock-keychain", "-p", "x", &other]);
        let of_user = |k: &str| ["-a", &user, "-s", k].map(str::to_string);
        for (service, keychain) in [("bascule-login", &login), ("bascule-other", &other)] {
            let item = of_user(service);
            let mut put = vec!["add-generic-password"];
            put.extend(item.iter().map(String::as_str));
            put.extend(["-w", "{\"a\":1}", keychain]);
            tool(&put);
        }
        let in_list = |all: &[&str]| {
            let mut set = vec!["list-keychains", "-d", "user", "-s"];
            set.extend(all);
            tool(&set);
        };
        let locked = "the login keychain is locked";
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            in_list(&[&login, &other]);
            assert_eq!(ask("read bascule-other"), "{\"a\":1}");
            // The other one is locked, and the default one.
            tool(&["default-keychain", "-d", "user", "-s", &other]);
            tool(&["lock-keychain", &other]);
            for (what, want) in [
                ("read bascule-login", "{\"a\":1}"),
                ("write bascule-login", "written"),
                ("read bascule-none", "nothing"),
                ("read bascule-other", locked),
                ("write bascule-other", locked),
                ("write bascule-none", locked),
            ] {
                assert_eq!(ask(what), want, "{what}");
            }
            // A Mac used over SSH: nothing else, locked and without the item.
            in_list(&[&other]);
            assert_eq!(ask("read bascule-none"), "nothing");
            // An item no program may use before the person says so: asked once, for ten seconds.
            in_list(&[&login]);
            tool(&["default-keychain", "-d", "user", "-s", &login]);
            let item = of_user("bascule-login");
            let mut put = vec!["add-generic-password"];
            put.extend(item.iter().map(String::as_str));
            put.extend(["-w", "{}", "-T", "", &login]);
            keychain_delete("bascule-login", &user);
            tool(&put);
            let start = Instant::now();
            for _ in 0..4 {
                let e = keychain_read("bascule-login", &user).unwrap_err();
                assert!(e.is::<Unanswered>(), "{e:#}");
            }
            assert!(start.elapsed() < Duration::from_secs(20), "{start:?}");
        }));
        in_list(&list.iter().map(String::as_str).collect::<Vec<_>>());
        tool(&["default-keychain", "-d", "user", "-s", &login]);
        keychain_delete("bascule-login", &user);
        tool(&["delete-keychain", &other]);
        r.unwrap();
    }
}
