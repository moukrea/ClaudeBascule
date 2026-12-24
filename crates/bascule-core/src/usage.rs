//! An account's quotas: `GET /api/oauth/usage`, the call behind Claude Code's `/usage`
//! (docs/internals.md). Needs that account's valid access token.
//!
//! Offered resets (docs/internals.md): with `cedar_ember=1` the same
//! call returns the account's reset grants, but only to a request that presents itself as
//! Claude Code (its User-Agent). Using one is `resets.rs`'s.

use crate::sync::Mutex;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Read;
use std::time::{Duration, Instant};

const URL: &str = "https://api.anthropic.com/api/oauth/usage";

/// How the error of a read that got no answer at all begins (no network, a dead address).
pub const NO_ANSWER: &str = "usage: request failed";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Window {
    /// The window's name: `five_hour`, `seven_day`, `seven_day_opus`, `seven_day_sonnet`,
    /// `model:<display name>` for a model-scoped weekly limit, or `limit:<kind>` for a limit of a
    /// kind this version does not know.
    pub name: String,
    pub percent: f64,
    /// ISO 8601, when the window resets.
    pub resets_at: Option<String>,
    /// The server marks the limit that currently applies.
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub severity: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Usage {
    pub fetched_at: i64,
    pub windows: Vec<Window>,
    /// Offered resets, when read (`read_resets`).
    #[serde(default)]
    pub resets: Option<Resets>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Grant {
    /// What a request to use it names; empty when Anthropic gave none that can be sent.
    #[serde(default)]
    pub id: String,
    pub label: String,
    pub resets_total: u64,
    pub resets_left: u64,
    /// Can be used right now.
    pub usable_now: bool,
    /// Only once a limit is reached.
    pub use_requires_limit: bool,
    /// Windows it refills (`seven_day`, `seven_day_overage_included` = the model-scoped week...).
    pub clears: Vec<String>,
    pub ends_at: Option<String>,
    pub kind: Option<String>,
    pub paused: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Resets {
    pub eligible: bool,
    pub ineligible_reason: Option<String>,
    pub at_limit: bool,
    pub cooldown_until: Option<String>,
    pub grants: Vec<Grant>,
}

impl Grant {
    /// Whether it refills this window. Anthropic names the ones it clears, a model's week by a name of
    /// its own; without any name it is taken to refill them all.
    pub fn refills(&self, window: &str) -> bool {
        let model = crate::engine::window_model(window).map(|_| MODELS_WEEK);
        let named = |c: &String| c == window || Some(c.as_str()) == model;
        self.clears.is_empty() || self.clears.iter().any(named)
    }

    pub fn ends_ms(&self) -> Option<i64> {
        self.ends_at.as_deref().and_then(crate::engine::parse_ms)
    }

    /// Why nobody can use it, whatever the account is at; None: it can be used now, or once a limit is
    /// reached.
    pub fn barred(&self, now: i64) -> Option<&'static str> {
        if self.resets_left == 0 {
            Some("used")
        } else if self.paused {
            Some("paused")
        } else if self.ends_ms().is_some_and(|t| t <= now) {
            Some("ended")
        } else {
            (!self.usable_now && !self.use_requires_limit).then_some("not_now")
        }
    }
}

/// How Anthropic names the model-scoped week in what a reset clears.
pub const MODELS_WEEK: &str = "seven_day_overage_included";

impl Resets {
    /// Whether one was used so lately that no other can be yet.
    pub fn cooling(&self, now: i64) -> bool {
        let until = self.cooldown_until.as_deref();
        until
            .and_then(crate::engine::parse_ms)
            .is_some_and(|t| t > now)
    }

    /// Grants with at least one reset left.
    pub fn available(&self) -> impl Iterator<Item = &Grant> {
        self.grants.iter().filter(|g| g.resets_left > 0)
    }
}

/// Whether an id Anthropic gave can go back to it, in a request or an address: Claude Code refuses any
/// other (2.1.352).
pub fn can_be_sent(id: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    (1..=128).contains(&id.len()) && id.chars().all(plain)
}

fn parse_resets(v: &Value) -> Option<Resets> {
    let v = v.as_object()?;
    let st = |o: &serde_json::Map<String, Value>, k: &str| {
        o.get(k).and_then(Value::as_str).map(str::to_string)
    };
    let grants = v
        .get("grants")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .map(|g| Grant {
            id: st(g, "id").filter(|id| can_be_sent(id)).unwrap_or_default(),
            label: st(g, "label").unwrap_or_default(),
            resets_total: g.get("resets_total").and_then(Value::as_u64).unwrap_or(0),
            resets_left: g.get("resets_left").and_then(Value::as_u64).unwrap_or(0),
            usable_now: g
                .get("usable_now")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            use_requires_limit: g
                .get("use_requires_limit")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            clears: g
                .get("clears")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
            ends_at: st(g, "ends_at"),
            kind: st(g, "type"),
            paused: g.get("paused").and_then(Value::as_bool).unwrap_or(false),
        })
        .collect();
    Some(Resets {
        eligible: v.get("eligible").and_then(Value::as_bool).unwrap_or(false),
        ineligible_reason: st(v, "ineligible_reason"),
        at_limit: v.get("at_limit").and_then(Value::as_bool).unwrap_or(false),
        cooldown_until: st(v, "cooldown_until"),
        grants,
    })
}

/// The installed Claude Code version: `~/.local/bin/claude` points at `.../versions/<version>`,
/// else `claude --version`, asked once (again an hour later when it did not answer).
pub fn claude_version() -> Option<String> {
    static KNOWN: Mutex<Option<(Option<String>, Instant)>> = Mutex::new(None);
    let mut known = KNOWN.lock().unwrap();
    if let Some((v, at)) = known.as_ref() {
        if v.is_some() || at.elapsed() < Duration::from_secs(3600) {
            return v.clone();
        }
    }
    let looks = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || c == '.');
    let link = crate::paths::home_dir().join(".local/bin/claude");
    let linked = std::fs::canonicalize(link)
        .ok()
        .and_then(|t| Some(t.file_name()?.to_str()?.to_string()))
        .filter(|n| looks(n));
    let v = linked.or_else(|| {
        let mut c = crate::platform::claude();
        c.arg("--version").env("DISABLE_AUTOUPDATER", "1");
        let out = crate::platform::output_within(&mut c, Duration::from_secs(20)).ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let first = text.split_whitespace().next()?;
        looks(first).then(|| first.to_string())
    });
    *known = Some((v.clone(), Instant::now()));
    v
}

impl Usage {
    /// The fullest window: what decides when this account hits the wall.
    pub fn binding(&self) -> Option<&Window> {
        self.windows
            .iter()
            .max_by(|a, b| a.percent.total_cmp(&b.percent))
    }

    pub fn window(&self, name: &str) -> Option<&Window> {
        self.windows.iter().find(|w| w.name == name)
    }

    /// Windows whose reset time has passed are empty again, whatever was read before: set them to 0.
    /// (Numbers only refresh with a real request; a reset happens without one.)
    pub fn expire_resets(&mut self, now_ms: i64) {
        for w in &mut self.windows {
            if w.resets_at
                .as_deref()
                .and_then(|r| chrono::DateTime::parse_from_rfc3339(r).ok())
                .map(|t| t.timestamp_millis() <= now_ms)
                .unwrap_or(false)
            {
                w.percent = 0.0;
                w.active = false;
            }
        }
    }

    /// Room left on a window, in percent (100 when the window is not running).
    pub fn headroom(&self, name: &str) -> f64 {
        self.window(name)
            .map(|w| (100.0 - w.percent).max(0.0))
            .unwrap_or(100.0)
    }
}

/// A percentage, whether it is written as a number or as text.
fn points(v: Option<&Value>) -> Option<f64> {
    let v = v?;
    v.as_f64()
        .or_else(|| v.as_str()?.trim().trim_end_matches('%').parse().ok())
        .filter(|p| p.is_finite())
}

/// Read Anthropic's answer: the older fields (`five_hour`, `seven_day`…, null while a window is not
/// running), and `limits`, one row per limit, told by its `kind`. An answer with none of them is
/// none: it must not read as an account nobody uses.
pub fn parse(body: &Value, fetched_at: i64) -> Result<Usage> {
    const FIELDS: [&str; 4] = [
        "five_hour",
        "seven_day",
        "seven_day_opus",
        "seven_day_sonnet",
    ];
    let known = |k: &str| body.get(k).is_some();
    if !FIELDS.iter().any(|k| known(k)) && body.get("limits").is_none_or(|l| !l.is_array()) {
        anyhow::bail!("usage: unknown answer (none of the fields this version reads)");
    }
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let mut windows: Vec<Window> = vec![];
    for key in FIELDS {
        if let Some(w) = body.get(key).filter(|w| w.is_object()) {
            if let Some(percent) = points(w.get("utilization")) {
                windows.push(Window {
                    name: key.into(),
                    percent,
                    resets_at: text(w, "resets_at"),
                    active: false,
                    severity: None,
                });
            }
        }
    }
    for l in body
        .get("limits")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let kind = l.get("kind").and_then(Value::as_str).unwrap_or("unnamed");
        let model = l
            .pointer("/scope/model/display_name")
            .and_then(Value::as_str);
        let name = match (model, kind) {
            (Some(m), _) => format!("model:{m}"),
            (None, "session") => "five_hour".into(),
            (None, "weekly_all") => "seven_day".into(),
            // Not one this version knows: a limit all the same.
            _ => match l.pointer("/scope/surface").and_then(Value::as_str) {
                Some(s) => format!("limit:{kind}:{s}"),
                None => format!("limit:{kind}"),
            },
        };
        let row = Window {
            name,
            percent: points(l.get("percent")).unwrap_or(0.0),
            resets_at: text(l, "resets_at"),
            active: l.get("is_active").and_then(Value::as_bool).unwrap_or(false),
            severity: text(l, "severity"),
        };
        match windows.iter_mut().find(|w| w.name == row.name) {
            // Told twice: the fuller of the two.
            Some(w) => {
                w.active |= row.active;
                w.severity = row.severity.or(w.severity.take());
                w.resets_at = w.resets_at.take().or(row.resets_at);
                w.percent = w.percent.max(row.percent);
            }
            None => windows.push(row),
        }
    }
    Ok(Usage {
        fetched_at,
        windows,
        resets: body.get("cedar_ember").and_then(parse_resets),
    })
}

/// Read an account's windows; with `with_resets`, also its offered resets (the request then
/// presents itself as the installed Claude Code; skipped when its version is unknown).
pub fn fetch(access_token: &str, with_resets: bool) -> Result<Usage> {
    let cc = if with_resets { claude_version() } else { None };
    let (url, ua) = match &cc {
        Some(v) => (
            format!("{URL}?cedar_ember=1&skip_spend=1"),
            format!("claude-cli/{v} (external, cli)"),
        ),
        None => (URL.to_string(), "bascule".to_string()),
    };
    let resp = crate::net::agent()
        .get(&crate::net::address(&url))
        .set("Authorization", &format!("Bearer {access_token}"))
        .set("anthropic-beta", "oauth-2025-04-20")
        .set("Accept", "application/json")
        .set("User-Agent", &ua)
        .timeout(Duration::from_secs(20))
        .call();
    let body: Value = match resp {
        // A page in place of the answer is the network's (a hotel's sign-in, a filter).
        Ok(r) => {
            let mut text = String::new();
            r.into_reader()
                .take(4 * 1024 * 1024)
                .read_to_string(&mut text)
                .context(NO_ANSWER)?;
            serde_json::from_str(&text)
                .map_err(|_| anyhow::anyhow!("usage: blocked (a page, not Anthropic's answer)"))?
        }
        Err(ureq::Error::Status(429, r)) => {
            // The usage API answers "Retry-After: 0" while still limiting: the daemon waits at
            // least `rate_limit_backoff_minutes`.
            let wait = r
                .header("retry-after")
                .and_then(|v| v.trim().parse::<u64>().ok())
                .unwrap_or(0);
            anyhow::bail!("usage: HTTP 429, retry after {wait}s")
        }
        Err(ureq::Error::Status(code @ (401 | 403), r)) => {
            let mut page = String::new();
            let _ = r.into_reader().take(64 * 1024).read_to_string(&mut page);
            anyhow::bail!("{}", refusal(code, &page))
        }
        Err(ureq::Error::Status(code, _)) => anyhow::bail!("usage: HTTP {code}"),
        Err(e) => return Err(e).context(NO_ANSWER),
    };
    parse(&body, chrono::Utc::now().timestamp_millis())
}

/// Who refused a read (401, 403): Anthropic, which refuses the sign-in and says so in its own JSON
/// (`{"type": "error", "error": {"type": "authentication_error"…}}`), or something on the way (a
/// company's filter, a VPN exit, the CDN's own page), which a new sign-in does not help. Nor does it help an
/// account whose plan is over, which Anthropic words as Claude Code reads it (`oauth_org_not_allowed`).
fn refusal(code: u16, body: &str) -> String {
    let v: Value = serde_json::from_str(body).unwrap_or_default();
    let kind = v["error"]["type"].as_str().unwrap_or_default();
    let words = v["error"]["message"].as_str().unwrap_or_default();
    let of_plan = words.contains("not allowed for this organization")
        || body.contains("oauth_not_allowed_for_organization");
    let what = match kind {
        _ if v["type"] != "error" => "blocked",
        "permission_error" if of_plan => "no plan",
        "authentication_error" | "permission_error" => "refused",
        _ => "blocked",
    };
    format!("usage: {what} (HTTP {code})")
}

/// What kept an account's quotas from being read, from the error's text (`vault::refresh`'s, or
/// `fetch`'s): what the window and the popup word, and what the service does about it.
pub fn error_kind(e: &str) -> &'static str {
    if e == "signed out" || e.contains("no token") {
        "signed_out"
    } else if e.starts_with("refresh:") {
        "refresh"
    } else if e.starts_with("disk:") {
        "disk"
    } else if e.contains("HTTP 429") {
        "rate_limited"
    } else if e.starts_with("usage: refused") {
        "refused"
    } else if e.starts_with("usage: blocked") {
        "blocked"
    } else if e.starts_with("usage: no plan") {
        "no_plan"
    } else if e.starts_with("usage: unknown answer") {
        "unknown_answer"
    } else if e.starts_with("run claude") {
        "claude_missing"
    } else if e.starts_with("states:") {
        "unreadable"
    } else {
        "network"
    }
}

/// The account and the organization a token is for, as Anthropic says it (Claude Code asks the same at each
/// start).
fn profile(access_token: &str) -> Result<Value> {
    let url = "https://api.anthropic.com/api/oauth/profile";
    let resp = crate::net::agent()
        .get(url)
        .set("Authorization", &format!("Bearer {access_token}"))
        .set("anthropic-beta", "oauth-2025-04-20")
        .set("Accept", "application/json")
        .set("User-Agent", "bascule")
        .timeout(std::time::Duration::from_secs(20))
        .call();
    match resp {
        Ok(r) => r.into_json().context("profile: bad JSON"),
        Err(ureq::Error::Status(code, _)) => anyhow::bail!("profile: HTTP {code}"),
        Err(e) => Err(e).context("profile: request failed"),
    }
}

/// The address of the account a token is for.
pub fn whose(access_token: &str) -> Result<String> {
    let its = profile(access_token)?;
    let email = its.pointer("/account/email").and_then(Value::as_str);
    email.map(str::to_string).context("profile: no address")
}

/// Where the plan of a token's account stands, in its biller's words (`active`, `past_due`, `canceled`…).
pub fn plan_state(access_token: &str) -> Result<String> {
    let its = profile(access_token)?;
    let state = its.pointer("/organization/subscription_status");
    let state = state.and_then(Value::as_str);
    state
        .map(str::to_string)
        .context("profile: nothing on the plan")
}

/// Seconds to wait after a 429 from the usage API, read from the error message.
pub fn retry_after(err: &str) -> Option<u64> {
    let i = err.find("HTTP 429")?;
    err[i..]
        .split("retry after ")
        .nth(1)
        .and_then(|r| r.trim_end_matches('s').trim().parse().ok())
        .or(Some(600))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_windows_and_model_limits() {
        // Shape observed on 2026-11-18 (docs/internals.md).
        let body = json!({
            "five_hour": null,
            "seven_day": {"utilization": 80.0, "resets_at": "2026-11-24T07:00:00+00:00"},
            "seven_day_opus": null,
            "limits": [
                {"kind": "weekly_all", "group": "weekly", "percent": 80, "severity": "warning", "resets_at": "2026-11-24T07:00:00+00:00", "scope": null, "is_active": false},
                {"kind": "weekly_scoped", "group": "weekly", "percent": 100, "severity": "critical", "resets_at": "2026-11-24T07:00:00+00:00",
                 "scope": {"model": {"id": null, "display_name": "Fable"}, "surface": null}, "is_active": true}
            ]
        });
        let u = parse(&body, 1).unwrap();
        assert_eq!(u.windows.len(), 2);
        assert_eq!(
            u.window("seven_day").unwrap().severity.as_deref(),
            Some("warning")
        );
        let fable = u.window("model:Fable").unwrap();
        assert_eq!(fable.percent, 100.0);
        assert!(fable.active);
        assert_eq!(u.binding().unwrap().name, "model:Fable");
        assert_eq!(u.headroom("five_hour"), 100.0);
        assert_eq!(u.headroom("seven_day"), 20.0);
        assert!(u.resets.is_none());
        let mut u2 = u.clone();
        u2.expire_resets(
            chrono::DateTime::parse_from_rfc3339("2026-11-25T00:00:00+00:00")
                .unwrap()
                .timestamp_millis(),
        );
        assert_eq!(u2.window("model:Fable").unwrap().percent, 0.0);
        let mut u3 = u.clone();
        u3.expire_resets(0);
        assert_eq!(u3.window("model:Fable").unwrap().percent, 100.0);
    }

    #[test]
    fn parses_reset_grants() {
        // Shape observed on 2026-11-18 (docs/internals.md).
        let body = json!({"seven_day": {"utilization": 16.0, "resets_at": null}, "cedar_ember": {
            "eligible": true, "ineligible_reason": null, "at_limit": false, "exhausted": [], "next_grant_id": "g2", "cooldown_until": null,
            "grants": [
                {"id": "g1", "label": "One full limit reset (November 2026)", "resets_total": 1, "resets_left": 0, "usable_now": false,
                 "use_requires_limit": false, "clears": ["seven_day", "seven_day_overage_included"], "ends_at": "2026-12-10T22:00:00+00:00", "paused": false, "type": "weekly"},
                {"id": "g2", "label": "New model launch: one Fable reset", "resets_total": 1, "resets_left": 1, "usable_now": true,
                 "use_requires_limit": false, "clears": ["seven_day_overage_included"], "ends_at": "2027-03-09T07:59:00+00:00", "paused": false, "type": "full"}]}});
        let u = parse(&body, 1).unwrap();
        let r = u.resets.unwrap();
        assert!(r.eligible);
        let avail: Vec<_> = r.available().collect();
        assert_eq!(avail.len(), 1);
        assert!(avail[0].usable_now && avail[0].label.contains("Fable"));
        assert_eq!(avail[0].kind.as_deref(), Some("full"));
        assert_eq!(avail[0].id, "g2");
        // What it refills, and whether anybody can use it.
        let (weekly, fable) = (&r.grants[0], &r.grants[1]);
        for (window, by_weekly, by_fable) in [
            ("seven_day", true, false),
            ("model:Fable", true, true),
            ("seven_day_opus", true, true),
            ("five_hour", false, false),
            ("limit:monthly", false, false),
        ] {
            let both = (weekly.refills(window), fable.refills(window));
            assert_eq!(both, (by_weekly, by_fable), "{window}");
        }
        let ends = fable.ends_ms().unwrap();
        assert_eq!(weekly.barred(1), Some("used"));
        assert_eq!(fable.barred(ends - 1), None);
        assert_eq!(fable.barred(ends), Some("ended"));
        let with = |change: &dyn Fn(&mut Grant)| {
            let mut g = fable.clone();
            change(&mut g);
            g.barred(1)
        };
        assert_eq!(with(&|g| g.paused = true), Some("paused"));
        assert_eq!(with(&|g| g.usable_now = false), Some("not_now"));
        let once_reached = |g: &mut Grant| (g.usable_now, g.use_requires_limit) = (false, true);
        assert_eq!(with(&once_reached), None);
    }

    /// An id goes back to Anthropic in a request: nothing else than an id may.
    #[test]
    fn a_grant_without_an_id_that_can_be_sent_has_none() {
        for (id, kept) in [
            ("0b5f-11_A", "0b5f-11_A"),
            ("../../organizations", ""),
            ("a b", ""),
            ("", ""),
        ] {
            let body = json!({"grants": [{"id": id, "resets_left": 1}]});
            assert_eq!(parse_resets(&body).unwrap().grants[0].id, kept, "{id}");
        }
        // A state written before the ids is still read.
        let old = json!({"label": "x", "resets_total": 1, "resets_left": 1, "usable_now": true,
            "use_requires_limit": false, "clears": [], "ends_at": null, "kind": null, "paused": false});
        assert_eq!(serde_json::from_value::<Grant>(old).unwrap().id, "");
    }

    /// The rows of `limits` name their window by `kind` ("Classify a row on this, never on a label",
    /// Claude Code 2.1.352): they count when the older fields are gone, and a full row of a kind this
    /// version does not know is not a free account.
    #[test]
    fn the_rows_of_limits_are_read_by_kind() {
        let at = "2026-12-24T07:00:00+00:00";
        let row = |kind: &str, percent: Value, scope: Value| {
            json!({"kind": kind, "group": "weekly", "percent": percent, "severity": "critical",
                "resets_at": at, "scope": scope, "is_active": false})
        };
        let seen = |body: Value| -> Vec<(String, f64)> {
            let u = parse(&body, 1).unwrap();
            u.windows
                .iter()
                .map(|w| (w.name.clone(), w.percent))
                .collect()
        };
        let named = |all: &[(&str, f64)]| -> Vec<(String, f64)> {
            all.iter().map(|(n, p)| (n.to_string(), *p)).collect()
        };
        assert_eq!(
            seen(
                json!({"limits": [row("session", json!(97.0), Value::Null), row("weekly_all", json!("60%"), Value::Null)]})
            ),
            named(&[("five_hour", 97.0), ("seven_day", 60.0)])
        );
        // Told twice: the fuller one.
        assert_eq!(
            seen(
                json!({"seven_day": {"utilization": 98.0, "resets_at": at}, "limits": [row("weekly_all", json!(100), Value::Null)]})
            ),
            named(&[("seven_day", 100.0)])
        );
        assert_eq!(
            seen(
                json!({"seven_day": {"utilization": 40.0, "resets_at": at}, "limits": [
                row("weekly_scoped", json!(100), json!({"model": null, "surface": "claude_code"})),
                row("monthly", json!(12), Value::Null)]})
            ),
            named(&[
                ("seven_day", 40.0),
                ("limit:weekly_scoped:claude_code", 100.0),
                ("limit:monthly", 12.0)
            ])
        );
    }

    #[test]
    fn an_answer_of_another_shape_is_no_answer() {
        for body in [
            json!({"windows": [{"kind": "weekly", "used": 100}]}),
            json!({"limits": null}),
            json!([]),
            json!("x"),
        ] {
            let e = parse(&body, 1).unwrap_err().to_string();
            assert_eq!(error_kind(&e), "unknown_answer", "{body}");
        }
        // Null fields: no window is running.
        let u = parse(
            &json!({"five_hour": null, "seven_day": null, "limits": []}),
            1,
        );
        assert!(u.unwrap().windows.is_empty());
    }

    #[test]
    fn a_page_of_the_network_is_not_anthropics_refusal() {
        let json = r#"{"type":"error","error":{"type":"authentication_error","message":"x"}}"#;
        let kind = |code, body: &str| error_kind(&refusal(code, body)).to_string();
        assert_eq!(kind(401, json), "refused");
        assert_eq!(
            kind(403, &json.replace("authentication", "permission")),
            "refused"
        );
        // The account's plan, whatever its sign-in.
        let words = "OAuth authentication is currently not allowed for this organization.";
        let plan =
            json!({"type": "error", "error": {"type": "permission_error", "message": words}});
        assert_eq!(kind(403, &plan.to_string()), "no_plan");
        for other in [
            "<html><title>Blocked</title></html>",
            r#"{"error":{"type":"authentication_error"}}"#,
            r#"{"type":"error","error":{"type":"overloaded_error"}}"#,
        ] {
            assert_eq!(kind(403, other), "blocked", "{other}");
        }
        assert_eq!(kind(403, ""), "blocked");
        assert_eq!(error_kind("usage: HTTP 503"), "network");
        assert_eq!(error_kind("states: the keychain is locked"), "unreadable");
        assert_eq!(
            error_kind("usage: HTTP 429, retry after 0s"),
            "rate_limited"
        );
        assert_eq!(
            error_kind("run claude mcp list: No such file or directory (os error 2)"),
            "claude_missing"
        );
        assert_eq!(
            error_kind("refresh: Claude Code did not refresh the token"),
            "refresh"
        );
    }
}
