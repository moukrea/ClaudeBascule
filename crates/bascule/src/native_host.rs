//! The browser's native messaging host: Chrome (or Edge, Brave, Chromium) starts `bascule` with
//! the extension's origin as argument; messages are 32-bit length-prefixed JSON on stdin/stdout.
//! It relays the Connector extension's reports to the service and the service's commands to the
//! extension, and the requests of the extension's popup. Cookies only pass through; nothing is
//! written here or logged.

use bascule_core::control;
use bascule_core::paths::Paths;
use bascule_core::revive;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long the service may not answer before the extension is told: longer than an update takes.
const AWAY: Duration = Duration::from_secs(120);

/// What the extension may ask the service: the browser's methods (the same list a Flatpak
/// browser's socket answers, `control::browser_may`), except `web.next`, which this host polls.
fn allowed(method: &str) -> bool {
    method != "web.next" && control::browser_may(method)
}

/// The service, through its usual endpoint or, for a browser installed with Flatpak (whose sandbox
/// sees only its own folder), through the socket next to this copy of `bascule`.
#[derive(Clone)]
enum Service {
    Usual(Box<Paths>),
    #[cfg(unix)]
    Socket(std::path::PathBuf),
}

impl Service {
    fn find() -> Service {
        #[cfg(unix)]
        if let Some(sock) = std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|d| d.join("bascule.sock")))
            .filter(|p| p.exists())
        {
            return Service::Socket(sock);
        }
        Service::Usual(Box::new(Paths::from_env()))
    }

    fn call(&self, method: &str, params: Value) -> anyhow::Result<Value> {
        match self {
            Service::Usual(paths) => control::call(paths, method, params),
            #[cfg(unix)]
            Service::Socket(sock) => control::call_socket(sock, method, params),
        }
    }

    /// The service did not answer: once that lasts, it is started again. A sandbox cannot.
    fn missed(&self) {
        match self {
            Service::Usual(paths) => revive::missed(paths, "browser"),
            #[cfg(unix)]
            Service::Socket(_) => {}
        }
    }
}

fn read_msg(r: &mut impl Read) -> Option<Value> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).ok()?;
    let n = u32::from_le_bytes(len) as usize;
    if n > 8 * 1024 * 1024 {
        return None;
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf).ok()?;
    serde_json::from_slice(&buf).ok()
}

fn write_msg(out: &Mutex<std::io::Stdout>, v: &Value) {
    let bytes = serde_json::to_vec(v).unwrap_or_default();
    let mut o = out.lock().unwrap();
    let _ = o.write_all(&(bytes.len() as u32).to_le_bytes());
    let _ = o.write_all(&bytes);
    let _ = o.flush();
}

pub fn run() {
    let service = Service::find();
    let out = Arc::new(Mutex::new(std::io::stdout()));
    // The id the Connector has in this browser, from what it says: the service gives its commands to
    // one browser at a time.
    let client = Arc::new(Mutex::new(Value::Null));
    {
        let (out, service, client) = (out.clone(), service.clone(), client.clone());
        let start = Instant::now();
        std::thread::spawn(move || {
            // The extension's icon says that Claude Bascule is gone once that lasts (`AWAY`), and no
            // more when it is back.
            let (mut silent, mut away) = (None, false);
            let mut say = |up: bool| {
                if away == up {
                    away = !up;
                    write_msg(&out, &json!({"push": {"type": "service", "up": up}}));
                }
            };
            loop {
                let who = client.lock().unwrap().clone();
                // It says so right away; one from before it had an id never does.
                if who.is_null() && start.elapsed() < Duration::from_secs(3) {
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
                let who = who.as_str().unwrap_or("");
                match service.call("web.next", json!({"timeout_ms": 20000, "client": who})) {
                    Ok(cmd) => {
                        silent = None;
                        say(true);
                        if !cmd.is_null() {
                            write_msg(&out, &json!({"push": cmd}));
                        }
                    }
                    Err(_) => {
                        service.missed();
                        if silent.get_or_insert_with(Instant::now).elapsed() > AWAY {
                            say(false);
                        }
                        std::thread::sleep(Duration::from_secs(3));
                    }
                }
            }
        });
    }
    let mut stdin = std::io::stdin().lock();
    while let Some(m) = read_msg(&mut stdin) {
        let id = m.get("id").cloned().unwrap_or(Value::Null);
        let method = m
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !allowed(&method) {
            write_msg(&out, &json!({"id": id, "error": "not allowed"}));
            continue;
        }
        let params = m.get("params").cloned().unwrap_or(json!({}));
        if let Some(id) = params.get("client").filter(|c| c.is_string()) {
            *client.lock().unwrap() = id.clone();
        }
        let popup = method.starts_with("popup.");
        let answer = {
            let (out, service) = (out.clone(), service.clone());
            move || {
                let reply = match service.call(&method, params) {
                    Ok(r) => json!({"id": id, "result": r}),
                    Err(e) => json!({"id": id, "error": format!("{e:#}")}),
                };
                write_msg(&out, &reply);
            }
        };
        // The popup's requests (a switch takes a few seconds) do not hold the Connector's reports,
        // which keep their order.
        if popup {
            std::thread::spawn(answer);
        } else {
            answer();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_the_browser_methods_only() {
        for m in ["web.hello", "web.capture", "popup.state", "popup.switch"] {
            assert!(allowed(m), "{m}");
        }
        for m in [
            "web.next",
            "state",
            "switch",
            "settings.set",
            "accounts.export",
            "accounts.import",
            "accounts.remove",
            "login.start",
            "web.forget",
        ] {
            assert!(!allowed(m), "{m}");
        }
    }

    #[test]
    fn frames() {
        let v = json!({"id": 1, "method": "web.hello"});
        let bytes = serde_json::to_vec(&v).unwrap();
        let mut framed = (bytes.len() as u32).to_le_bytes().to_vec();
        framed.extend(bytes);
        assert_eq!(read_msg(&mut framed.as_slice()).unwrap(), v);
        assert!(read_msg(&mut [1u8, 0].as_slice()).is_none());
    }
}
