//! The Connector's popup: the small window the browser opens from its toolbar (`extension/chrome/popup.html`).
//! It talks to the service through the extension's native messaging host, or, for a browser
//! installed with Flatpak, through the socket made for that browser's sandbox. That sandbox must
//! never reach tokens, exports, imports, account removal or sign-in: the popup gets a view made for
//! it (what it shows, nothing else: no token, fingerprint, email behind a display name, path or
//! raw error) and a few narrow actions, each mapped here onto the service's own method.

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};

/// What the popup may ask (`control::POPUP_METHODS`).
pub const METHODS: &[&str] = &[
    "popup.state",
    "popup.switch",
    "popup.reread",
    "popup.resume",
    "popup.dismiss",
    "popup.settings",
    "popup.open",
    "popup.sign_in",
];

/// The settings the popup may change (booleans only).
pub const SETTINGS: &[&str] = &["auto_switch"];

/// One popup request; `dispatch` runs one of the service's own methods.
pub fn call(
    method: &str,
    p: &Value,
    paths: &crate::paths::Paths,
    dispatch: impl Fn(&str, &Value) -> Result<Value>,
) -> Result<Value> {
    let ok = json!({"ok": true});
    match method {
        "popup.state" => Ok(view(&dispatch("state", &json!({}))?)),
        "popup.switch" => {
            let to = p
                .get("to")
                .and_then(Value::as_str)
                .context("popup.switch needs 'to'")?;
            // The switch's report (fingerprints) stays in the service.
            dispatch("switch", &json!({ "to": to }))?;
            Ok(ok)
        }
        // How each account's read went, by its name: an error's text may hold an address.
        "popup.reread" => {
            let r = dispatch("reread", &json!({}))?;
            let names = |k: &str| -> Vec<Value> {
                let all = r[k].as_array().into_iter().flatten();
                all.map(|x| json!({"account": x["account"], "until_ms": x["until_ms"]}))
                    .collect()
            };
            Ok(json!({"ok": true, "failed": names("failed"), "held": names("held")}))
        }
        // Sessions already offered for resuming, with the message the user chose in the app:
        // the popup cannot write to a session.
        "popup.resume" => {
            let r = dispatch("resume.send", &json!({ "sessions": sessions(p)? }))?;
            Ok(json!({"ok": true, "unknown": r["unknown"]}))
        }
        "popup.dismiss" => {
            dispatch("resume.dismiss", &json!({ "sessions": sessions(p)? }))?;
            Ok(ok)
        }
        "popup.settings" => {
            dispatch("settings.set", &json!({ "settings": settings(p)? }))?;
            Ok(ok)
        }
        // The sitting the window's banner starts: it opens claude.ai's sign-in in this browser and
        // answers with nothing but whether it did.
        "popup.sign_in" => {
            let r = dispatch("renew.start", &json!({ "by": "popup" }))?;
            if r["mode"] == "manual" {
                crate::daemon::launch_app(paths);
            }
            Ok(json!({"ok": r["mode"] != "manual"}))
        }
        "popup.open" => Ok(json!({"ok": true, "opened": crate::daemon::launch_app(paths)})),
        _ => bail!("unknown method '{method}'"),
    }
}

fn sessions(p: &Value) -> Result<Vec<String>> {
    let list: Vec<String> = p
        .get("sessions")
        .and_then(Value::as_array)
        .context("needs 'sessions'")?
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    if list.is_empty() || list.len() > 100 {
        bail!("needs 1 to 100 sessions");
    }
    Ok(list)
}

/// The settings asked, when every key is in `SETTINGS` with a boolean value.
fn settings(p: &Value) -> Result<Map<String, Value>> {
    let asked = p
        .get("settings")
        .and_then(Value::as_object)
        .context("needs 'settings'")?;
    if asked.is_empty() {
        bail!("no setting given");
    }
    for (k, v) in asked {
        if !SETTINGS.contains(&k.as_str()) || !v.is_boolean() {
            bail!("the popup may not change '{k}'");
        }
    }
    Ok(asked.clone())
}

/// A quota read's failure, as the app words it (`USAGE_ERRORS` in app/ui/i18n.js).
fn error_kind(e: &str) -> &'static str {
    let has = |words: &[&str]| words.iter().any(|w| e.contains(w));
    if e.starts_with("refresh:") {
        "refresh"
    } else if e.starts_with("disk:") {
        "disk"
    } else if e.starts_with("states:") {
        "unread"
    } else if has(&["429"]) {
        "rate_limited"
    } else if has(&["no plan (HTTP"]) {
        // Refused for good, its card says so (`no_plan`).
        "server"
    } else if has(&["refused (HTTP", "HTTP 401", "no token"]) {
        "auth"
    } else if has(&["blocked", "HTTP 403"]) {
        "blocked"
    } else if e.starts_with("run claude") || (e.starts_with("claude ") && has(&["did not finish"]))
    {
        "claude"
    } else if has(&["HTTP 5", "bad JSON", "unknown answer"]) {
        "server"
    } else if has(&["request failed"]) || e.starts_with("network:") {
        "network"
    } else {
        "other"
    }
}

/// What the popup shows, from the service's state: the accounts (active first, then the rotation's
/// order, then the others) with their quotas, the sessions to resume, the automatic switch.
pub fn view(state: &Value) -> Value {
    let settings = &state["settings"];
    let str_of = |v: &Value| v.as_str().map(str::to_string);
    let active = str_of(&state["active"]);
    let empty = vec![];
    let all = state["accounts"].as_array().unwrap_or(&empty);
    let rotation: Vec<&str> = settings["rotation"]
        .as_array()
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let rank = |a: &Value| -> (u8, usize) {
        let name = a["name"].as_str().unwrap_or("");
        let at = all.iter().position(|x| x["name"] == a["name"]).unwrap_or(0);
        if a["place"] == "active" || active.as_deref() == Some(name) {
            (0, 0)
        } else if let Some(i) = rotation.iter().position(|r| *r == name) {
            (1, i)
        } else if a["in_rotation"].as_bool().unwrap_or(true) {
            (1, rotation.len() + at)
        } else {
            (2, at)
        }
    };
    let mut ordered: Vec<&Value> = all.iter().collect();
    ordered.sort_by_key(|a| rank(a));
    let accounts: Vec<Value> = ordered
        .into_iter()
        .map(|a| {
            let name = a["name"].as_str().unwrap_or("");
            let usage = &a["usage"];
            let windows: Vec<Value> = usage["windows"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|w| json!({"name": w["name"], "percent": w["percent"], "resets_at": w["resets_at"]}))
                .collect();
            let error = a["usage_error"]
                .as_str()
                .filter(|_| a["place"] != "signed_out")
                .map(error_kind)
                // A refusal of Anthropic's can pass: only one that lasts asks for a sign-in.
                .map(|k| if k == "auth" && a["refused"] == false { "server" } else { k });
            // Its quotas may be read all the same.
            let plan = match a["no_plan"].as_str().filter(|_| a["place"] != "signed_out") {
                Some("late") => Some("plan_late"),
                Some("over") => Some("plan_over"),
                Some(_) => Some("plan_refused"),
                None => None,
            };
            let error = plan.or(error);
            json!({
                "name": name,
                // Its place in the account list, which sets its colour in the app.
                "index": all.iter().position(|x| x["name"] == a["name"]),
                "label": a["label"],
                "icon": settings["avatar_icons"][name],
                "place": a["place"],
                // Its Claude Code sign-in ended (why), or must be renewed by then (ms).
                "ended": a["ended"],
                "credential_manager": a["credential_manager"],
                "renew_by": a["renew_by"],
                // The user has to sign it in again; or it is being signed in now.
                "asks": a["renew"]["asks"] == true,
                "renewing": a["renew"]["running"] == true,
                "tier": a["tier"],
                "subscription": a["subscription"],
                "in_rotation": a["in_rotation"],
                "exhausted_until": a["exhausted"]["until_ms"],
                "exhausted_windows": a["exhausted"]["windows"],
                "read_at": usage["fetched_at"],
                "windows": windows,
                "error": error,
            })
        })
        .collect();
    let resume: Vec<Value> = state["resume"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|e| {
            json!({"session": e["session"], "title": e["title"], "state": e["state"],
                "blocked_at_ms": e["blocked_at_ms"], "ready_at_ms": e["ready_at_ms"]})
        })
        .collect();
    let update = &state["update"];
    json!({
        "at": state["at"],
        // Since when the service's loop is in one step, once that is worth saying (to the minute).
        "busy_since": state["busy_ms"].as_i64().filter(|b| *b > 60_000)
            .map(|b| (crate::observe::now_ms() - b) / 60_000 * 60_000),
        "version": state["version"],
        "language": state["language"],
        "observe_only": state["observe_only"],
        "auto_switch": settings["auto_switch"],
        "anticipate": settings["anticipate"],
        "threshold_percent": settings["threshold_percent"],
        "thresholds": settings["thresholds"],
        "active": active,
        "accounts": accounts,
        // The accounts one click signs in again (how many, before when), and the sitting under way.
        "sign_in": state["sign_in"].as_object().map(|s| json!({"n": s["n"], "ended": s["ended"], "before_ms": s["before_ms"]})),
        "sitting": state["sitting"].is_object(),
        // The sessions the app shows: the interactive ones the Claude Code mod connected.
        "sessions": state["sessions"].as_array().map_or(0, |all| {
            all.iter().filter(|s| s["interactive"] == true).count()
        }),
        "resume": resume,
        // Why nothing can be saved on this computer, and what a switch waits for, in words.
        "obstacle": state["obstacle"]["text"],
        "switching": state["switching"]["text"],
        "web_account": state["web"]["account"],
        "browser_name": state["web"]["browser_name"],
        "update": if update["available"] == true { update["latest"].clone() } else { Value::Null },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> Value {
        json!({
            "at": 1, "version": "0.14.0", "language": "fr", "observe_only": false,
            "active": "b",
            "settings": {"auto_switch": true, "anticipate": true, "threshold_percent": 95.0, "thresholds": {},
                "rotation": ["c", "b"], "display_names": {"a": "Personal", "b": "Work", "c": "Lab"}, "avatar_icons": {"b": "briefcase"},
                "resume_message": "secret plan", "browser": "chrome"},
            "accounts": [
                {"name": "a", "email": "a@example.com", "label": "Personal", "place": "resting", "in_rotation": false,
                    "token": {"expires_at": 5, "refresh_expires_at": 6}, "usage": null, "usage_error": "usage: HTTP 429, retry after 0s"},
                {"name": "b", "email": "b@example.com", "label": "Work", "has_alias": true, "place": "active", "in_rotation": true,
                    "tier": "default_claude_max_20x", "subscription": "max", "renew_by": 1234,
                    "usage": {"fetched_at": 9, "windows": [{"name": "seven_day", "percent": 71.0, "resets_at": "2026-12-08T07:00:00Z", "active": true, "severity": "warning"}],
                        "resets": {"grants": []}}, "usage_error": null, "exhausted": null},
                {"name": "c", "email": "c@example.com", "label": "Lab", "place": "signed_out", "in_rotation": true,
                    "token": {"expires_at": 0, "refresh_expires_at": 6}, "ended": "time_limit", "renew_by": null,
                    "renew": {"running": false, "asks": true, "error": "http://localhost:1/callback"},
                    "usage": null, "usage_error": "signed out", "exhausted": {"windows": ["five_hour"], "until_ms": 77}},
            ],
            "sessions": [{"session": "s1", "cwd": "/home/someone/code", "interactive": true},
                {"session": "s2", "cwd": "/home/someone/code", "interactive": false}],
            "resume": [{"session": "s1", "title": "Fix it", "cwd": "/home/someone/code", "state": "ready", "blocked_at_ms": 3,
                "text": "custom", "note": null}],
            "events": [{"kind": "switch"}],
            "sign_in": {"accounts": ["c", "b"], "n": 2, "ended": 1, "before_ms": 1234}, "sitting": null,
            "web": {"account": "b", "extension_dir": "/home/someone/.local/share/claude-bascule/chrome-extension", "sessions": ["b"]},
            "update": {"current": "0.14.0", "latest": "0.15.0", "available": true, "notes": "…"},
        })
    }

    #[test]
    fn shows_only_what_the_popup_shows() {
        let v = view(&state());
        let text = v.to_string();
        for leak in [
            "example.com",
            "/home/someone",
            "expires_at",
            "secret plan",
            "custom",
            "429",
            "events",
            "localhost",
        ] {
            assert!(!text.contains(leak), "{leak} reached the popup: {text}");
        }
        let names: Vec<&str> = v["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["name"].as_str().unwrap())
            .collect();
        // Active first, then the rotation's order, then the accounts out of it.
        assert_eq!(names, ["b", "c", "a"]);
        assert_eq!(v["accounts"][0]["label"], "Work");
        assert_eq!(v["accounts"][0]["icon"], "briefcase");
        assert_eq!(v["accounts"][0]["windows"][0]["percent"], 71.0);
        assert_eq!(v["accounts"][0]["renew_by"], 1234);
        assert_eq!(v["accounts"][1]["exhausted_until"], 77);
        assert_eq!(v["accounts"][1]["exhausted_windows"], json!(["five_hour"]));
        assert_eq!(v["accounts"][1]["error"], Value::Null);
        assert_eq!(v["accounts"][1]["ended"], "time_limit");
        assert_eq!(v["accounts"][1]["asks"], true);
        assert_eq!(v["accounts"][0]["asks"], false);
        assert_eq!(v["sign_in"], json!({"n": 2, "ended": 1, "before_ms": 1234}));
        assert_eq!(v["sitting"], false);
        assert_eq!(v["accounts"][2]["error"], "rate_limited");
        assert_eq!(v["resume"][0]["title"], "Fix it");
        assert_eq!(v["sessions"], 1);
        assert_eq!(v["update"], "0.15.0");
        assert_eq!(v["language"], "fr");
        // A turn of the loop is nothing to say; minutes in one step are.
        assert_eq!(v["busy_since"], Value::Null);
        let mut busy = state();
        busy["busy_ms"] = json!(120_000);
        let since = view(&busy)["busy_since"].as_i64().unwrap();
        let ago = crate::observe::now_ms() - since;
        assert!((120_000..=180_000).contains(&ago), "{ago}");
    }

    /// Only a refusal of Anthropic's own asks for a sign-in, once it lasts; a page of the network does
    /// not.
    #[test]
    fn a_read_that_failed_has_its_own_word() {
        for (error, word) in [
            ("usage: refused (HTTP 401)", "auth"),
            ("no token", "auth"),
            ("usage: no plan (HTTP 403)", "server"),
            ("usage: blocked (HTTP 403)", "blocked"),
            ("usage: HTTP 429, retry after 0s", "rate_limited"),
            ("refresh: Claude Code did not refresh the token", "refresh"),
            ("disk: a new token was not asked for: write x", "disk"),
            ("run claude mcp list: not found", "claude"),
            ("usage: HTTP 503", "server"),
            ("network: Anthropic does not answer", "network"),
        ] {
            assert_eq!(error_kind(error), word, "{error}");
        }
        for (no_plan, word) in [
            ("late", "plan_late"),
            ("over", "plan_over"),
            ("refused", "plan_refused"),
        ] {
            let mut s = state();
            s["accounts"][0]["no_plan"] = json!(no_plan);
            assert_eq!(view(&s)["accounts"][2]["error"], word);
        }
        for (refused, word) in [(false, "server"), (true, "auth")] {
            let mut s = state();
            s["accounts"][0]["usage_error"] = json!("usage: refused (HTTP 401)");
            s["accounts"][0]["refused"] = json!(refused);
            assert_eq!(view(&s)["accounts"][2]["error"], word);
        }
    }

    #[test]
    fn narrows_what_the_popup_asks() {
        let paths = crate::paths::Paths::from_env();
        let asked = std::cell::RefCell::new(vec![]);
        let dispatch = |m: &str, p: &Value| {
            asked.borrow_mut().push((m.to_string(), p.clone()));
            Ok(json!({"from": "a", "to": "b", "checked_in": "fingerprint"}))
        };
        let r = call(
            "popup.switch",
            &json!({"to": "b", "web": true}),
            &paths,
            dispatch,
        )
        .unwrap();
        assert_eq!(r, json!({"ok": true}));
        call(
            "popup.resume",
            &json!({"sessions": ["s1"], "texts": {"s1": "rm -rf"}}),
            &paths,
            dispatch,
        )
        .unwrap();
        call(
            "popup.settings",
            &json!({"settings": {"auto_switch": false}}),
            &paths,
            dispatch,
        )
        .unwrap();
        assert_eq!(
            *asked.borrow(),
            vec![
                ("switch".to_string(), json!({"to": "b"})),
                ("resume.send".to_string(), json!({"sessions": ["s1"]})),
                (
                    "settings.set".to_string(),
                    json!({"settings": {"auto_switch": false}})
                ),
            ]
        );
        for bad in [
            json!({"settings": {"resume_message": "hello"}}),
            json!({"settings": {"auto_switch": "yes"}}),
            json!({"settings": {}}),
        ] {
            assert!(call("popup.settings", &bad, &paths, dispatch).is_err());
        }
        // A sitting starts with nothing given and nothing said but that it did.
        let r = call("popup.sign_in", &json!({"account": "c"}), &paths, |m, p| {
            assert_eq!((m, p), ("renew.start", &json!({"by": "popup"})));
            Ok(json!({"mode": "auto", "accounts": 2}))
        });
        assert_eq!(r.unwrap(), json!({"ok": true}));
        assert!(call("popup.resume", &json!({"sessions": []}), &paths, dispatch).is_err());
        assert!(call("accounts.export", &json!({}), &paths, dispatch).is_err());
        assert_eq!(asked.borrow().len(), 3);
    }

    /// An error's text may hold an address: the popup gets names, and whether the window opened.
    #[test]
    fn a_re_read_and_a_resume_say_what_was_not_done_without_raw_errors() {
        let paths = crate::paths::Paths::from_env();
        let dispatch = |m: &str, _: &Value| {
            Ok(match m {
                "reread" => json!({"failed": [{"account": "a", "error": "x@example.com refused"}],
                    "held": [{"account": "b", "until_ms": 5}]}),
                _ => json!({"sent": [], "unknown": ["s1"]}),
            })
        };
        let r = call("popup.reread", &json!({}), &paths, dispatch).unwrap();
        assert_eq!(r["failed"][0]["account"], "a");
        assert_eq!(r["held"][0]["until_ms"], 5);
        assert!(!r.to_string().contains("example.com"), "{r}");
        let r = call(
            "popup.resume",
            &json!({"sessions": ["s1"]}),
            &paths,
            dispatch,
        )
        .unwrap();
        assert_eq!(r["unknown"], json!(["s1"]));
    }

    #[test]
    fn browsers_reach_neither_tokens_nor_accounts() {
        for m in METHODS {
            assert!(crate::control::browser_may(m));
        }
        for m in [
            "state",
            "switch",
            "resume.send",
            "settings.get",
            "settings.set",
            "accounts.add",
            "accounts.remove",
            "accounts.export",
            "accounts.import",
            "login.start",
            "login.code",
            "renew.start",
            "web.switch",
            "web.forget",
            "mod.report",
            "mod.next",
            "mod.install",
            "mod.remove",
            "mod.status",
        ] {
            assert!(!crate::control::browser_may(m), "{m}");
        }
    }
}
