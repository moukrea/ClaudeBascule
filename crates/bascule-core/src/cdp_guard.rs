//! What passes through the keeper (`cdp.rs`). The user allowed Claude Bascule to drive their browser, once,
//! in Chrome's own prompt; the keeper then holds a connection any of their programs can reach. It relays
//! what a move or a sign-in does and nothing else: these methods, on claude.ai's pages and Claude in
//! Chrome's, with claude.ai's session cookies. No other page is shown, read, opened or closed.

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// The sites a move works on: claude.ai, and the two addresses Claude Code's sign-in goes through.
const SITES: &[&str] = &[
    "https://claude.ai/",
    "https://claude.com/",
    "https://platform.claude.com/",
];

/// Methods of a page: they go to a session, on a page of ours.
const PAGE: &[&str] = &[
    "Runtime.evaluate",
    "Input.dispatchMouseEvent",
    "Page.reload",
    "Emulation.setFocusEmulationEnabled",
    "Network.getCookies",
    "Network.setCookies",
    "Network.deleteCookies",
];

/// The pages of this connection.
#[derive(Default)]
pub struct Guard {
    /// Those opened through it: they are known by their id wherever they go afterwards.
    opened: BTreeSet<String>,
    /// The page of each session.
    sessions: BTreeMap<String, String>,
}

/// Whether an address is one of the pages above.
fn ours(url: &str) -> bool {
    let extension = format!("chrome-extension://{}/", super::CIC_ID);
    SITES.iter().any(|s| url.starts_with(s)) || url.starts_with(&extension)
}

/// Whether a cookie, as it is given or named, is one of claude.ai's session.
fn session_cookie(c: &Value) -> bool {
    let named = |n: &str| crate::web::SESSION_COOKIES.contains(&n);
    let domain = c["domain"].as_str().map(|d| d.trim_start_matches('.'));
    let site = match (domain, c["url"].as_str()) {
        (Some(d), None) => d == "claude.ai",
        (d, Some(u)) => u.starts_with(SITES[0]) && d.is_none_or(|d| d == "claude.ai"),
        (None, None) => false,
    };
    site && c["name"].as_str().is_some_and(named)
}

impl Guard {
    /// Whether this request may pass, and the page (its id) that must be one of ours for that.
    pub fn may(&self, req: &Value) -> Result<Option<String>> {
        let method = req["method"].as_str().unwrap_or("");
        let p = &req["params"];
        let target = || Ok(Some(p["targetId"].as_str().context("no page")?.to_string()));
        let cookies = |all: &Value| {
            let all = all.as_array().context("no cookies")?;
            if !all.iter().all(session_cookie) {
                bail!("not claude.ai's session");
            }
            Ok(())
        };
        if let Some(session) = req["sessionId"].as_str() {
            let page = self.sessions.get(session).context("an unknown session")?;
            if !PAGE.contains(&method) {
                bail!("{method} is not allowed");
            }
            match method {
                "Network.setCookies" => cookies(&p["cookies"])?,
                "Network.deleteCookies" => cookies(&json!([p]))?,
                _ => {}
            }
            return Ok(Some(page.clone()));
        }
        match method {
            "Browser.getVersion" | "Target.getTargets" => Ok(None),
            "Target.createTarget" if p["url"].as_str().is_some_and(ours) => Ok(None),
            "Target.createTarget" => bail!("not a page of Claude's"),
            "Target.attachToTarget" | "Target.activateTarget" | "Target.closeTarget" => target(),
            "Target.detachFromTarget"
                if p["sessionId"]
                    .as_str()
                    .is_some_and(|s| self.sessions.contains_key(s)) =>
            {
                Ok(None)
            }
            _ => bail!("{method} is not allowed"),
        }
    }

    /// Whether the page `id`, now at `url`, may be used for `method`. One opened here has no address yet at
    /// first; it can be put in front or closed wherever it went.
    pub fn page(&self, id: &str, url: &str, method: &str) -> bool {
        let mine = self.opened.contains(id);
        let beside = matches!(method, "Target.activateTarget" | "Target.closeTarget");
        ours(url) || (mine && (beside || matches!(url, "" | "about:blank")))
    }

    /// The answer to a request that passed, without what is not ours.
    pub fn answer(&mut self, req: &Value, mut a: Value) -> Value {
        match req["method"].as_str().unwrap_or("") {
            "Target.getTargets" => {
                if let Some(all) = a["targetInfos"].as_array_mut() {
                    all.retain(|t| t["type"] == "page");
                    let shown = |t: &Value| {
                        let mine = |id: &str| self.opened.contains(id);
                        t["url"].as_str().is_some_and(ours)
                            || t["targetId"].as_str().is_some_and(mine)
                    };
                    let profile = |t: &Value| t["browserContextId"].as_str().map(String::from);
                    let every: BTreeSet<String> = all.iter().filter_map(profile).collect();
                    all.retain(shown);
                    // Of a profile with other pages only: that it is open.
                    let there: BTreeSet<String> = all.iter().filter_map(profile).collect();
                    let others = every.difference(&there);
                    all.extend(others.map(|p| json!({"type": "page", "browserContextId": p})));
                }
            }
            "Network.getCookies" => {
                if let Some(all) = a["cookies"].as_array_mut() {
                    all.retain(session_cookie);
                }
            }
            "Target.createTarget" => {
                self.opened.extend(a["targetId"].as_str().map(String::from));
            }
            "Target.attachToTarget" => {
                let page = req["params"]["targetId"].as_str();
                if let (Some(s), Some(page)) = (a["sessionId"].as_str(), page) {
                    self.sessions.insert(s.into(), page.into());
                }
            }
            "Target.detachFromTarget" => {
                let session = req["params"]["sessionId"].as_str().unwrap_or("");
                self.sessions.remove(session);
            }
            _ => {}
        }
        a
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(method: &str, params: Value, session: Option<&str>) -> Value {
        json!({"id": 1, "method": method, "params": params, "sessionId": session})
    }

    /// A guard with a page opened (`t1`) and a session on it (`s1`).
    fn at_work() -> Guard {
        let mut g = Guard::default();
        let open = req(
            "Target.createTarget",
            json!({"url": "https://claude.ai/login"}),
            None,
        );
        assert_eq!(g.may(&open).unwrap(), None);
        g.answer(&open, json!({"targetId": "t1"}));
        let attach = req(
            "Target.attachToTarget",
            json!({"targetId": "t1", "flatten": true}),
            None,
        );
        assert_eq!(g.may(&attach).unwrap().as_deref(), Some("t1"));
        g.answer(&attach, json!({"sessionId": "s1"}));
        g
    }

    #[test]
    fn what_a_move_does_passes() {
        let g = at_work();
        let cookie = json!({"name": "sessionKey", "value": "v", "domain": ".claude.ai"});
        for r in [
            req("Browser.getVersion", json!({}), None),
            req("Target.getTargets", json!({}), None),
            req(
                "Target.createTarget",
                json!({"url": format!("chrome-extension://{}/options.html", crate::cdp::CIC_ID), "background": true}),
                None,
            ),
            req(
                "Target.createTarget",
                json!({"url": "https://claude.com/cai/oauth/authorize?client_id=x"}),
                None,
            ),
            req("Target.detachFromTarget", json!({"sessionId": "s1"}), None),
        ] {
            assert_eq!(g.may(&r).unwrap(), None, "{r}");
        }
        for m in ["activateTarget", "closeTarget"] {
            let r = req(&format!("Target.{m}"), json!({"targetId": "t9"}), None);
            assert_eq!(g.may(&r).unwrap().as_deref(), Some("t9"));
        }
        for (m, p) in [
            ("Runtime.evaluate", json!({"expression": "1"})),
            ("Input.dispatchMouseEvent", json!({"type": "mousePressed"})),
            ("Page.reload", json!({})),
            (
                "Network.getCookies",
                json!({"urls": ["https://claude.ai/"]}),
            ),
            ("Network.setCookies", json!({"cookies": [cookie]})),
            (
                "Network.setCookies",
                json!({"cookies": [{"name": "sessionKey", "value": "v", "url": "https://claude.ai/"}]}),
            ),
            (
                "Network.deleteCookies",
                json!({"name": "sessionKey", "domain": "claude.ai"}),
            ),
        ] {
            let r = req(m, p, Some("s1"));
            assert_eq!(g.may(&r).unwrap().as_deref(), Some("t1"), "{r}");
        }
    }

    #[test]
    fn nothing_else_does() {
        let g = at_work();
        let bank = json!({"name": "sessionKey", "value": "v", "domain": "bank.example"});
        for r in [
            req("Network.getAllCookies", json!({}), None),
            req("Storage.getCookies", json!({}), None),
            req("Network.getAllCookies", json!({}), Some("s1")),
            req("Browser.close", json!({}), None),
            req(
                "Page.navigate",
                json!({"url": "https://bank.example"}),
                Some("s1"),
            ),
            req("Runtime.evaluate", json!({"expression": "1"}), None),
            req("Runtime.evaluate", json!({"expression": "1"}), Some("s2")),
            req(
                "Target.createTarget",
                json!({"url": "https://bank.example/"}),
                None,
            ),
            req(
                "Target.createTarget",
                json!({"url": "https://claude.ai.evil.example/"}),
                None,
            ),
            req(
                "Target.createTarget",
                json!({"url": "https://claude.ai@evil.example/"}),
                None,
            ),
            req(
                "Target.createTarget",
                json!({"url": "file:///etc/passwd"}),
                None,
            ),
            req("Target.attachToBrowserTarget", json!({}), None),
            req("Target.setAutoAttach", json!({"autoAttach": true}), None),
            req("Target.detachFromTarget", json!({"sessionId": "s2"}), None),
            req("Target.attachToTarget", json!({}), None),
            req("Network.setCookies", json!({"cookies": [bank]}), Some("s1")),
            req(
                "Network.setCookies",
                json!({"cookies": [{"name": "other", "value": "v", "domain": "claude.ai"}]}),
                Some("s1"),
            ),
            req(
                "Network.setCookies",
                json!({"cookies": [{"name": "sessionKey", "value": "v"}]}),
                Some("s1"),
            ),
            req(
                "Network.setCookies",
                json!({"cookies": [{"name": "sessionKey", "value": "v", "url": "https://bank.example/", "domain": "claude.ai"}]}),
                Some("s1"),
            ),
            req(
                "Network.deleteCookies",
                json!({"name": "id", "domain": "bank.example"}),
                Some("s1"),
            ),
            json!({"id": 1}),
            json!(null),
        ] {
            assert!(g.may(&r).is_err(), "{r}");
        }
    }

    #[test]
    fn only_our_pages_are_used() {
        let g = at_work();
        for url in [
            "https://claude.ai/new",
            "https://platform.claude.com/oauth/code/success",
        ] {
            assert!(g.page("t9", url, "Runtime.evaluate"));
        }
        assert!(!g.page("t9", "https://bank.example/", "Runtime.evaluate"));
        assert!(
            !g.page("t9", "about:blank", "Runtime.evaluate"),
            "not opened here"
        );
        // One opened here, on its way: closed wherever it went, read only where it is ours.
        assert!(g.page("t1", "about:blank", "Runtime.evaluate"));
        let gone = "http://localhost:4545/callback?code=x";
        assert!(!g.page("t1", gone, "Runtime.evaluate"));
        assert!(g.page("t1", gone, "Target.closeTarget"));
    }

    #[test]
    fn the_answers_say_nothing_of_the_rest() {
        let mut g = at_work();
        let page = |id: &str, url: &str, profile: &str| json!({"targetId": id, "type": "page", "url": url, "browserContextId": profile});
        let targets = json!({"targetInfos": [
            page("t1", "http://localhost:4545/callback", "A"),
            page("t2", "https://bank.example/", "A"),
            page("t3", "https://claude.ai/", "A"),
            page("t5", "https://bank.example/", "B"),
            page("t6", "https://shop.example/", "B"),
            {"targetId": "t4", "type": "service_worker", "url": "https://claude.ai/sw.js", "browserContextId": "C"}]});
        let a = g.answer(&req("Target.getTargets", json!({}), None), targets);
        assert_eq!(
            a["targetInfos"],
            json!([
                page("t1", "http://localhost:4545/callback", "A"),
                page("t3", "https://claude.ai/", "A"),
                // Another profile is open, and nothing else is said of it.
                {"type": "page", "browserContextId": "B"}
            ])
        );
        let cookies = json!({"cookies": [
            {"name": "sessionKey", "domain": ".claude.ai", "value": "ours"},
            {"name": "sessionKey", "domain": "bank.example", "value": "theirs"},
            {"name": "cf_clearance", "domain": ".claude.ai", "value": "other"}]});
        let a = g.answer(&req("Network.getCookies", json!({}), Some("s1")), cookies);
        assert_eq!(a["cookies"].as_array().unwrap().len(), 1);
        assert_eq!(a["cookies"][0]["value"], "ours");
        g.answer(
            &req("Target.detachFromTarget", json!({"sessionId": "s1"}), None),
            json!({}),
        );
        let r = req("Runtime.evaluate", json!({"expression": "1"}), Some("s1"));
        assert!(g.may(&r).is_err());
    }
}
