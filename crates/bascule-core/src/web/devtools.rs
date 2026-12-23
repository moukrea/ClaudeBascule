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
    if let (Some(a), Site::On(_)) = (name.as_deref().and_then(|n| list.by_name(n)), &site) {
        let same = |s: super::WebSession| super::same_session(&s.cookies, &cookies);
        let fresh = !load(paths, &a.name).is_some_and(same);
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
    Ok(name)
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
        let mut hub = web.lock().unwrap();
        let (kind, data) = match r {
            Ok(Some(name)) => {
                hub.signed_in(&name, now_ms());
                let list = AccountList::load(&paths.accounts_file()).unwrap_or_default();
                let active = crate::vault::active_account(&paths, &list).map(|a| a.name.clone());
                hub.put_by_hand(&paths, Some(&name), active.as_deref());
                hub.keep_cic(&paths, |k| {
                    k.told.remove(&name);
                });
                ("web.account", json!({"account": name}))
            }
            Ok(None) => ("web.sign_in_left", json!({"account": account})),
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
