//! The proxy of a computer that reaches the internet through one only (a company's, most often).
//! The service does not see the shell's variables, so it looks where Claude Code finds its own:
//! its environment, then `env` in Claude Code's settings (the company's, then the user's), then what
//! the installer saw in the shell it was run from (`proxy.env`, next to the settings). Only the
//! variables below are read there, and nothing is written. An address can hold a password: it is
//! never logged.

use crate::paths::Paths;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

/// The variables that give a proxy for an https address, in the order they count.
const PROXIES: [&str; 6] = [
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
    "HTTP_PROXY",
    "http_proxy",
];
/// What goes with them: the hosts reached without it, and the authorities the company adds.
const WITH: [&str; 4] = [
    "NO_PROXY",
    "no_proxy",
    "NODE_EXTRA_CA_CERTS",
    "SSL_CERT_FILE",
];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Proxy {
    vars: BTreeMap<String, String>,
    /// Those that are not in this program's own environment.
    found: BTreeMap<String, String>,
}

impl Proxy {
    fn find(env: impl Fn(&str) -> Option<String>, others: &[BTreeMap<String, String>]) -> Proxy {
        let mut p = Proxy::default();
        for k in PROXIES.iter().chain(&WITH) {
            if let Some(v) = env(k).filter(|v| !v.trim().is_empty()) {
                p.vars.insert(k.to_string(), v);
            }
        }
        for source in others {
            let known = |p: &Proxy, names: &[&str]| names.iter().any(|k| p.vars.contains_key(*k));
            // The proxy comes from one place, its exceptions with it.
            let proxied = known(&p, &PROXIES);
            let (exempted, trusted) = (known(&p, &WITH[..2]), known(&p, &WITH[2..]));
            for (k, v) in source {
                let taken = match k.as_str() {
                    k if PROXIES.contains(&k) => proxied,
                    k if WITH[..2].contains(&k) => proxied || exempted,
                    k if WITH[2..].contains(&k) => trusted,
                    _ => true,
                };
                if !taken && !v.trim().is_empty() {
                    p.vars.insert(k.clone(), v.clone());
                    p.found.insert(k.clone(), v.clone());
                }
            }
        }
        p
    }

    fn get(&self, names: &[&str]) -> Option<&str> {
        names
            .iter()
            .find_map(|k| self.vars.get(*k))
            .map(|v| v.trim())
    }

    /// The proxy to reach `host` through, as an address `ureq` takes; None: straight.
    pub fn to(&self, host: &str) -> Option<String> {
        if host == "127.0.0.1" || host == "localhost" {
            return None;
        }
        let except = self.get(&WITH[..2]).unwrap_or_default();
        if exempted(except, host) {
            return None;
        }
        PROXIES
            .iter()
            .filter_map(|k| self.vars.get(*k))
            .find_map(|v| usable(v))
    }

    /// Why the proxy that is given is not used, if so.
    pub fn unusable(&self) -> Option<String> {
        let given = self.get(&PROXIES)?;
        if PROXIES
            .iter()
            .filter_map(|k| self.vars.get(*k))
            .any(|v| usable(v).is_some())
        {
            return None;
        }
        let kind = given.split_once("://").map_or("unknown", |(k, _)| k);
        Some(format!(
            "a proxy of kind '{kind}' cannot be used: only http:// ones are"
        ))
    }

    /// The certificates to trust besides the system's.
    pub fn authorities(&self) -> Vec<PathBuf> {
        WITH[2..]
            .iter()
            .filter_map(|k| self.vars.get(*k))
            .map(PathBuf::from)
            .collect()
    }
}

/// The address without what `ureq` does not take: a user and a password come encoded in an
/// address, and are sent decoded.
fn usable(address: &str) -> Option<String> {
    let address = address.trim().trim_end_matches('/');
    let rest = match address.split_once("://") {
        None => address,
        Some((kind, rest)) if kind.eq_ignore_ascii_case("http") => rest,
        Some(_) => return None,
    };
    let (who, at) = match rest.rsplit_once('@') {
        Some((who, at)) => (Some(decoded(who)), at),
        None => (None, rest),
    };
    if at.is_empty() {
        return None;
    }
    Some(match who {
        Some(who) if who.contains(':') => format!("http://{who}@{at}"),
        Some(who) => format!("http://{who}:@{at}"),
        None => format!("http://{at}"),
    })
}

fn decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%')
            .then(|| text.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(bytes[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Whether `NO_PROXY`'s value names `host`: `*`, a host, or a domain and all it holds.
fn exempted(no_proxy: &str, host: &str) -> bool {
    no_proxy
        .split([',', ' '])
        .map(|e| e.trim().split(':').next().unwrap_or(""))
        .filter(|e| !e.is_empty())
        .any(|e| {
            let domain = e.trim_start_matches("*.").trim_start_matches('.');
            e == "*"
                || host.eq_ignore_ascii_case(domain)
                || host
                    .to_ascii_lowercase()
                    .ends_with(&format!(".{}", domain.to_ascii_lowercase()))
        })
}

fn wanted(k: &str) -> bool {
    PROXIES.contains(&k) || WITH.contains(&k)
}

/// The variables Claude Code's settings give its own processes.
fn in_settings(file: &Path) -> BTreeMap<String, String> {
    let v: Value = std::fs::read(file)
        .ok()
        .and_then(|t| serde_json::from_slice(&t).ok())
        .unwrap_or_default();
    v["env"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(k, _)| wanted(k))
        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
        .collect()
}

/// What the installer kept: one `NAME=value` a line.
fn kept(file: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once('='))
        .filter(|(k, _)| wanted(k))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// The company's settings of Claude Code, where its administrators put them.
fn managed() -> &'static str {
    if cfg!(windows) {
        r"C:\Program Files\ClaudeCode\managed-settings.json"
    } else if cfg!(target_os = "macos") {
        "/Library/Application Support/ClaudeCode/managed-settings.json"
    } else {
        "/etc/claude-code/managed-settings.json"
    }
}

/// The proxy to use now: read again when one of the files changed.
pub fn current() -> Proxy {
    type Stamp = Vec<Option<SystemTime>>;
    static KNOWN: Mutex<Option<(Stamp, Proxy)>> = Mutex::new(None);
    let paths = Paths::from_env();
    let files = [
        PathBuf::from(managed()),
        paths.main.dir.join("settings.json"),
        paths.config_dir.join("proxy.env"),
    ];
    let stamp: Stamp = files
        .iter()
        .map(|f| std::fs::metadata(f).and_then(|m| m.modified()).ok())
        .collect();
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, p)) = known.as_ref().filter(|(s, _)| *s == stamp) {
        return p.clone();
    }
    let p = Proxy::find(
        |k| std::env::var(k).ok(),
        &[
            in_settings(&files[0]),
            in_settings(&files[1]),
            kept(&files[2]),
        ],
    );
    *known = Some((stamp, p.clone()));
    p
}

/// What a Claude Code the service runs must be told of it: it runs with an account's own folder,
/// where the user's settings are not.
pub fn for_claude() -> BTreeMap<String, String> {
    current().found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }
    fn find(env: &[(&str, &str)], settings: &[(&str, &str)], kept: &[(&str, &str)]) -> Proxy {
        let env = map(env);
        Proxy::find(|k| env.get(k).cloned(), &[map(settings), map(kept)])
    }
    const API: &str = "api.anthropic.com";

    #[test]
    fn the_proxy_is_the_one_claude_code_uses() {
        assert_eq!(find(&[], &[], &[]).to(API), None);
        let p = find(&[], &[("HTTPS_PROXY", "http://proxy.corp:3128/")], &[]);
        assert_eq!(p.to(API).as_deref(), Some("http://proxy.corp:3128"));
        assert_eq!(p.to("127.0.0.1"), None);
        // Claude Code, run for an account of the vault, is told of it.
        assert_eq!(p.found, map(&[("HTTPS_PROXY", "http://proxy.corp:3128/")]));
        // The service's own environment first, and nothing to tell then.
        let p = find(
            &[("https_proxy", "one.corp:80")],
            &[("HTTPS_PROXY", "http://two.corp:80"), ("NO_PROXY", "*")],
            &[("HTTPS_PROXY", "http://three.corp:80")],
        );
        assert_eq!(p.to(API).as_deref(), Some("http://one.corp:80"));
        assert!(p.found.is_empty());
        // What the installer saw, when nothing else says it.
        let p = find(&[], &[], &[("HTTPS_PROXY", "http://three.corp:80")]);
        assert_eq!(p.to(API).as_deref(), Some("http://three.corp:80"));
        // A company's authority alone, without a proxy.
        let p = find(&[], &[("NODE_EXTRA_CA_CERTS", "/etc/corp.pem")], &[]);
        assert_eq!(
            (p.to(API), p.authorities()),
            (None, vec!["/etc/corp.pem".into()])
        );
    }

    #[test]
    fn hosts_named_by_no_proxy_are_reached_straight() {
        for (list, straight) in [
            ("localhost,api.anthropic.com", true),
            (".anthropic.com", true),
            ("anthropic.com:443", true),
            ("*.anthropic.com github.com", true),
            ("*", true),
            ("notanthropic.com, thropic.com", false),
            ("", false),
        ] {
            let p = find(&[("HTTPS_PROXY", "p:1"), ("NO_PROXY", list)], &[], &[]);
            assert_eq!(p.to(API).is_none(), straight, "{list}");
        }
    }

    #[test]
    fn a_proxy_that_cannot_be_used_is_said_and_another_one_taken() {
        let p = find(&[("ALL_PROXY", "socks5://127.0.0.1:1080")], &[], &[]);
        assert_eq!(p.to(API), None);
        assert!(p.unusable().unwrap().contains("socks5"));
        let p = find(
            &[("ALL_PROXY", "socks5://h:1"), ("HTTP_PROXY", "http://h:2")],
            &[],
            &[],
        );
        assert_eq!(p.to(API).as_deref(), Some("http://h:2"));
        assert_eq!(p.unusable(), None);
        // A password is decoded for the proxy, and is in no message.
        let p = find(&[("HTTPS_PROXY", "http://me:p%40ss%25@h:3")], &[], &[]);
        assert_eq!(p.to(API).as_deref(), Some("http://me:p@ss%@h:3"));
        let p = find(&[("HTTPS_PROXY", "https://me:secret@h:3")], &[], &[]);
        assert!(!p.unusable().unwrap().contains("secret"));
    }

    #[test]
    fn only_the_proxys_variables_are_read_in_the_files() {
        let dir = std::env::temp_dir().join(format!("bascule-proxy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (settings, env) = (dir.join("settings.json"), dir.join("proxy.env"));
        std::fs::write(
            &settings,
            r#"{"env": {"HTTPS_PROXY": "http://h:1", "ANTHROPIC_API_KEY": "x", "NO_PROXY": 3}}"#,
        )
        .unwrap();
        std::fs::write(&env, "HTTPS_PROXY=http://u:a=b@h:2\nPATH=/x\n\nnoise\n").unwrap();
        assert_eq!(
            in_settings(&settings),
            map(&[("HTTPS_PROXY", "http://h:1")])
        );
        assert_eq!(kept(&env), map(&[("HTTPS_PROXY", "http://u:a=b@h:2")]));
        assert!(in_settings(&dir.join("none")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
