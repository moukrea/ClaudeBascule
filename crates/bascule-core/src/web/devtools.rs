//! claude.ai in the browser through Chrome's DevTools, where no Connector does it: on a connection Chrome
//! already allowed, except when the user asks for one.

use super::{account_for, is_key, keep, load, WebHub};
use crate::cdp::{from_extension, to_extension, Cdp, Jar, Site};
use crate::config::{Account, AccountList};
use crate::observe::now_ms;
use crate::paths::Paths;
use crate::sync::Mutex;
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

/// Connect to the browser's DevTools (Chrome asks the user to allow it), keeping the connection.
pub fn connect(web: &Arc<Mutex<WebHub>>) -> Result<()> {
    let handle = web.lock().unwrap().cdp.clone();
    let mut cdp = handle.lock().unwrap();
    if cdp.as_mut().is_some_and(|c| c.alive()) {
        web.lock().unwrap().cdp_state = "connected".into();
        return Ok(());
    }
    *cdp = None;
    web.lock().unwrap().cdp_state = "connecting".into();
    match Cdp::connect() {
        Ok(c) => {
            *cdp = Some(c);
            let mut hub = web.lock().unwrap();
            hub.cdp_state = "connected".into();
            // What waited for a way goes on now.
            hub.devtools = true;
            hub.nudge(now_ms());
            Ok(())
        }
        Err(e) => {
            web.lock().unwrap().cdp_state = if crate::cdp::endpoint().is_some() {
                format!("{e:#}")
            } else {
                "off".into()
            };
            Err(e)
        }
    }
}

/// Run on the connection Chrome already allowed, here or in the keeper: never on a new one, which would make
/// Chrome ask. One that failed midway is dropped; the keeper's is found again next time.
pub(crate) fn with<T>(
    web: &Arc<Mutex<WebHub>>,
    paths: &Paths,
    run: impl FnOnce(&mut Cdp) -> Result<T>,
) -> Result<T> {
    let handle = web.lock().unwrap().cdp.clone();
    let mut guard = handle.lock().unwrap();
    if !guard.as_mut().is_some_and(|c| c.alive()) {
        *guard = Cdp::existing(paths);
    }
    let r = run(guard.as_mut().context("not connected to Chrome")?);
    if r.is_err() && !guard.as_mut().is_some_and(|c| c.alive()) {
        *guard = None;
        drop(guard);
        let mut hub = web.lock().unwrap();
        hub.devtools = false;
        hub.cdp_state = "available".into();
    }
    r
}

/// Whether Chrome's DevTools can drive the browser without asking anything.
pub fn ready(web: &Arc<Mutex<WebHub>>, paths: &Paths) -> bool {
    let handle = web.lock().unwrap().cdp.clone();
    let Ok(mut g) = handle.try_lock() else {
        // In use: by a move or a capture (connected), or a connection the user started and
        // Chrome has not allowed yet.
        return web.lock().unwrap().cdp_state == "connected";
    };
    if !g.as_mut().is_some_and(|c| c.alive()) {
        *g = Cdp::existing(paths);
    }
    let ready = g.is_some();
    drop(g);
    let mut hub = web.lock().unwrap();
    if ready {
        hub.cdp_state = "connected".into();
    } else if hub.cdp_state == "connected" {
        // Chrome closed (the keeper ends with it).
        hub.cdp_state = String::new();
    }
    ready
}

/// claude.ai's session in the browser, kept for its account, and what it was.
pub(crate) fn jar(web: &Arc<Mutex<WebHub>>, paths: &Paths) -> Result<(Jar, Vec<Value>)> {
    with(web, paths, |c| {
        let jar = c.jar()?;
        let r = capture(web, paths, c, &jar).and_then(|_| c.session_cookies(&jar));
        match r {
            Ok(before) => Ok((jar, before)),
            Err(e) => {
                c.close_jar(jar);
                Err(e)
            }
        }
    })
}

/// Save the browser's current claude.ai session for its account; the account, when it is one of the list.
pub(super) fn capture(
    web: &Arc<Mutex<WebHub>>,
    paths: &Paths,
    cdp: &mut Cdp,
    jar: &Jar,
) -> Result<Option<String>> {
    Ok(read(web, paths, cdp, jar)?.0)
}

/// The same, and whether it is another session than the one saved for that account.
fn read(
    web: &Arc<Mutex<WebHub>>,
    paths: &Paths,
    cdp: &mut Cdp,
    jar: &Jar,
) -> Result<(Option<String>, bool)> {
    let cookies: Vec<Value> = (cdp.session_cookies(jar)?.iter())
        .map(to_extension)
        .collect();
    let signed = cookies.iter().any(is_key);
    let site = if signed {
        cdp.signed_in(jar)?
    } else {
        Site::Out
    };
    let list = AccountList::load(&paths.accounts_file())?;
    let name = match &site {
        Site::On(email) => list.by_email(email).map(|a| a.name.clone()),
        Site::Out => None,
        // It did not say: the cookies are a guess, which changes nothing that is saved.
        _ => account_for(paths, &list, None, &cookies),
    };
    let mut fresh = false;
    if let (Some(a), Site::On(_)) = (name.as_deref().and_then(|n| list.by_name(n)), &site) {
        let same = |s: super::WebSession| super::same_session(&s.cookies, &cookies);
        fresh = !load(paths, &a.name).is_some_and(same);
        keep(
            paths,
            &a.name,
            a.email.clone(),
            cookies,
            None,
            fresh,
            now_ms(),
        )?;
    }
    let mut hub = web.lock().unwrap();
    hub.captured_ms = now_ms();
    hub.signed_in = signed && site != Site::Out;
    hub.account_checked = matches!(site, Site::On(_));
    hub.account = name.clone();
    hub.unknown_email = match site {
        Site::On(email) if name.is_none() => Some(email),
        _ => None,
    };
    Ok((name, fresh))
}

/// What was seen of claude.ai's session in each profile at the last look: a mark of it, kept in memory only.
pub type Seen = std::collections::BTreeMap<String, u64>;

/// Without a Connector, that the user signed in to claude.ai, or out of it, is seen here: on a page of
/// claude.ai's they have open, looked at in the background. Nothing is opened, and claude.ai is asked who it is
/// only when the session is another one.
pub fn look(web: &Arc<Mutex<WebHub>>, paths: &Paths, seen: &mut Seen) -> Result<()> {
    with(web, paths, |c| {
        // Under the connection's lock: what changes the session itself waits for it.
        let free = |hub: &WebHub| hub.free() && !hub.web_goes;
        if !free(&web.lock().unwrap()) {
            return Ok(());
        }
        let jars = c.open_jars()?;
        let mut r = Ok(());
        for (profile, jar) in jars {
            r = r.and(look_at(web, paths, c, &jar, profile, seen));
            c.leave(jar);
        }
        r
    })
}

fn look_at(
    web: &Arc<Mutex<WebHub>>,
    paths: &Paths,
    c: &mut Cdp,
    jar: &Jar,
    profile: String,
    seen: &mut Seen,
) -> Result<()> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let cookies = c.session_cookies(jar)?;
    let keys: Vec<&Value> = cookies.iter().filter(|k| is_key(k)).collect();
    if keys.is_empty() && c.signs_in()? {
        // They are signing in.
        return Ok(());
    }
    for k in keys {
        (k["name"].as_str(), k["value"].as_str()).hash(&mut h);
    }
    let mark = h.finish();
    let last = seen.get(&profile).copied();
    if last == Some(mark) {
        return Ok(());
    }
    let before = web.lock().unwrap().account.clone();
    let (name, fresh) = read(web, paths, c, jar)?;
    seen.insert(profile, mark);
    // Seen to change, rather than found so.
    let live = last.is_some();
    let elsewhere = web.lock().unwrap().unknown_email.is_some();
    if fresh || (live && elsewhere) {
        signed(web, paths, name.as_deref(), live && name != before);
    }
    Ok(())
}

/// The user signed in to claude.ai with an account (None: outside the list); `here`: they want claude.ai on it.
fn signed(web: &Arc<Mutex<WebHub>>, paths: &Paths, name: Option<&str>, here: bool) {
    let list = AccountList::load(&paths.accounts_file()).unwrap_or_default();
    let active = crate::vault::active_account(paths, &list).map(|a| a.name.clone());
    let mut hub = web.lock().unwrap();
    if let Some(name) = name {
        hub.signed_in(name, now_ms());
        hub.keep_cic(paths, |k| {
            k.told.remove(name);
        });
        let note = json!({"account": name, "cic_move": false});
        hub.notes.push_back(("web.account".into(), note));
    }
    if here {
        hub.put_by_hand(paths, name, active.as_deref());
    }
}

/// Put claude.ai on the account's saved session, and ask claude.ai whether it takes it; else back.
pub(crate) fn put(web: &Arc<Mutex<WebHub>>, paths: &Paths, jar: &Jar, to: &Account) -> Result<()> {
    let session = load(paths, &to.name).with_context(|| {
        format!(
            "no claude.ai session saved for {}: sign it in in the browser once",
            to.name
        )
    })?;
    with(web, paths, |c| {
        let before = c.session_cookies(jar)?;
        let target: Vec<Value> = session.cookies.iter().map(from_extension).collect();
        c.set_session(jar, &target)?;
        match c.signed_in(jar)? {
            Site::On(email) if email.eq_ignore_ascii_case(&to.email) => return Ok(()),
            Site::On(_) | Site::Out => {
                // One a Connector saved may still serve in its own browser.
                if session.client.is_none() {
                    super::forget(paths, &to.name);
                }
                c.set_session(jar, &before)?;
                bail!(
                    "claude.ai did not accept it: {}'s saved session has expired",
                    to.email
                )
            }
            Site::Offline | Site::Unknown => c.set_session(jar, &before)?,
        }
        bail!("claude.ai did not answer")
    })
}

/// Whether the person is on one of claude.ai's pages now.
pub(super) fn in_use(web: &Arc<Mutex<WebHub>>, paths: &Paths) -> Result<bool> {
    with(web, paths, |c| c.claude_in_front())
}

/// The browser's session, read on the user's request.
pub fn capture_now(web: &Arc<Mutex<WebHub>>, paths: &Paths) -> Result<Option<String>> {
    connect(web)?;
    with(web, paths, |c| {
        let jar = c.jar()?;
        let r = capture(web, paths, c, &jar);
        c.close_jar(jar);
        r
    })
}

/// claude.ai to `to`'s saved session, for good.
pub(super) fn switch(web: &Arc<Mutex<WebHub>>, paths: &Paths, to: &Account) -> Result<()> {
    let (jar, _) = jar(web, paths)?;
    let r = put(web, paths, &jar, to);
    let done = r.is_ok();
    with(web, paths, |c| {
        if done {
            c.reload_claude_tabs(&jar)?;
        }
        c.close_jar(jar);
        Ok(())
    })?;
    r
}

/// Sign an account in to claude.ai in the browser: the current session is kept, claude.ai's sign-in page
/// opens, and the new session is saved once the user has signed in. Given up when they close it, or after ten
/// minutes: claude.ai is then as it was.
pub fn login(web: &Arc<Mutex<WebHub>>, paths: &Paths, account: &str) {
    let (web, paths, account) = (web.clone(), paths.clone(), account.to_string());
    let _ = crate::alive::spawn("claude.ai sign-in", move || {
        let r = (|| -> Result<Option<String>> {
            connect(&web)?;
            let (jar, before) = jar(&web, &paths)?;
            let tab = with(&web, &paths, |c| {
                c.set_session(&jar, &[])?;
                c.open_login()
            })?;
            let r = wait_for_sign_in(&web, &paths, &jar, &tab);
            with(&web, &paths, |c| {
                if !matches!(r, Ok(Some(_))) {
                    c.set_session(&jar, &before)?;
                    let _ = capture(&web, &paths, c, &jar);
                }
                c.close_jar(jar);
                Ok(())
            })?;
            r
        })();
        if let Ok(Some(name)) = &r {
            return signed(&web, &paths, Some(name), true);
        }
        let mut hub = web.lock().unwrap();
        let (kind, data) = match r {
            Ok(_) => ("web.sign_in_left", json!({"account": account})),
            Err(e) => {
                let e = format!("{e:#}");
                hub.last_error = Some(e.clone());
                (
                    "web.sign_in_failed",
                    json!({"account": account, "error": e}),
                )
            }
        };
        hub.notes.push_back((kind.into(), data));
    });
}

/// The account they signed in with; None: they closed the page, or left it. The connection is free between
/// two looks.
fn wait_for_sign_in(
    web: &Arc<Mutex<WebHub>>,
    paths: &Paths,
    jar: &Jar,
    tab: &str,
) -> Result<Option<String>> {
    let end = std::time::Instant::now() + Duration::from_secs(600);
    while std::time::Instant::now() < end {
        std::thread::sleep(Duration::from_secs(2));
        let (name, open) = with(web, paths, |c| {
            let signed = c.session_cookies(jar)?.iter().any(is_key);
            let name = if signed {
                capture(web, paths, c, jar)?
            } else {
                None
            };
            Ok((name, c.is_open(tab)))
        })?;
        if name.is_some() || !open {
            return Ok(name);
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cdp::stand_in::{Browser, Says};

    /// Through DevTools alone, nothing else says that the user signed in: what waited for it goes on, and
    /// claude.ai stays where they put it.
    #[test]
    fn a_sign_in_is_seen_without_a_connector() {
        let dir = std::env::temp_dir().join(format!("bascule-devtools-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut paths = Paths::from_env();
        paths.config_dir = dir.join("config");
        (paths.vault, paths.state) = (dir.join("vault"), dir.join("state"));
        paths.files_only = true;
        paths.main = crate::store::Slot::config_dir(dir.join("main")).files_only();
        crate::store::private_dir(&paths.state).unwrap();
        let mut list = AccountList::default();
        for n in ["a", "b"] {
            list.add(&format!("{n}@example.com")).unwrap();
        }
        list.save(&paths.accounts_file()).unwrap();
        let b = Browser::start(Says::Yes);
        let web: Arc<Mutex<WebHub>> = Default::default();
        let cdp = Cdp::direct(b.port, "/devtools").unwrap();
        *web.lock().unwrap().cdp.lock().unwrap() = Some(cdp);
        web.lock().unwrap().cic.told.insert("b".into());
        let mut seen = Seen::new();
        let mut looks = |at: &str, email: Option<&str>| {
            *b.at.lock().unwrap() = at.into();
            *b.email.lock().unwrap() = email.map(|e| format!("{e}@example.com"));
            let asked = b.asked("Runtime.evaluate");
            look(&web, &paths, &mut seen).unwrap();
            let hub = web.lock().unwrap();
            let on = hub.account.clone().or(hub.unknown_email.clone());
            (on, b.asked("Runtime.evaluate") - asked)
        };
        let page = "https://claude.ai/new";
        assert_eq!(looks(page, Some("a")), (Some("a".into()), 1));
        assert_eq!(looks(page, Some("a")).1, 0, "it is asked once");
        // Their sign-in page is open: nothing is said of claude.ai before they are done.
        let login = "https://claude.ai/login";
        assert_eq!(looks(login, None), (Some("a".into()), 0));
        assert!(web.lock().unwrap().cic.told.contains("b"));
        assert_eq!(looks(page, Some("b")), (Some("b".into()), 1));
        assert!(super::super::has(&paths, "b"));
        {
            let mut hub = web.lock().unwrap();
            assert!(hub.cic.told.is_empty());
            let kinds: Vec<String> = hub.notes.drain(..).map(|n| n.0).collect();
            assert!(kinds.contains(&"web.signed_in".to_string()), "{kinds:?}");
            assert!(kinds.contains(&"web.account".to_string()), "{kinds:?}");
        }
        // Something changes the session itself.
        web.lock().unwrap().web_goes = true;
        assert_eq!(looks(page, Some("a")), (Some("b".into()), 0));
        web.lock().unwrap().web_goes = false;
        // An account outside the list, then signed out.
        assert_eq!(
            looks(page, Some("zed")).0.as_deref(),
            Some("zed@example.com")
        );
        assert_eq!(looks(page, None).0, None);
        assert_eq!(web.lock().unwrap().seat(), crate::cic::Seat::Out);
        // Nothing was opened, and every page was left.
        assert_eq!(b.asked("Target.createTarget"), 0);
        let (on, off) = (
            b.asked("Target.attachToTarget"),
            b.asked("Target.detachFromTarget"),
        );
        assert_eq!(on, off);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
