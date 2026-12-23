//! A browser's DevTools for the tests: a page of the user's in one profile, one of claude.ai in another, and
//! their cookies.

use serde_json::{json, Value};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tungstenite::Message;

/// What it does with a connection.
#[derive(Clone, Copy, PartialEq)]
pub enum Says {
    Yes,
    No,
    /// Nobody has answered its prompt.
    Nothing,
}

#[derive(Clone)]
pub struct Browser {
    pub port: u16,
    pub open: Arc<Mutex<bool>>,
    asked: Arc<Mutex<Vec<String>>>,
    /// The page of claude.ai's, and the account it is signed in with: its session is `key-<address>`.
    pub at: Arc<Mutex<String>>,
    pub email: Arc<Mutex<Option<String>>>,
}

impl Browser {
    pub fn start(says: Says) -> Browser {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let b = Browser {
            port: l.local_addr().unwrap().port(),
            open: Arc::new(Mutex::new(true)),
            asked: Default::default(),
            at: Arc::new(Mutex::new("https://claude.ai/new".into())),
            email: Arc::new(Mutex::new(Some("me@example.com".into()))),
        };
        let this = b.clone();
        std::thread::spawn(move || {
            let mut kept = vec![];
            for s in l.incoming().flatten() {
                use std::io::Write;
                let mut s: TcpStream = s;
                match says {
                    Says::Yes => {
                        let this = this.clone();
                        std::thread::spawn(move || this.serve(s));
                    }
                    Says::No => {
                        let no = b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n";
                        let _ = s.write_all(no);
                    }
                    Says::Nothing => kept.push(s),
                }
            }
        });
        b
    }

    fn serve(&self, s: TcpStream) {
        s.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
        let Ok(mut ws) = tungstenite::accept(s) else {
            return;
        };
        let mut opened: Vec<(String, String)> = vec![];
        while *self.open.lock().unwrap() {
            let Ok(Message::Text(t)) = ws.read() else {
                continue;
            };
            let r: Value = serde_json::from_str(&t).unwrap();
            let method = r["method"].as_str().unwrap();
            self.asked.lock().unwrap().push(method.into());
            let result = self.answer(method, &r, &mut opened);
            let _ = ws.send(Message::Text(
                json!({"id": r["id"], "result": result}).to_string(),
            ));
        }
    }

    fn answer(&self, method: &str, r: &Value, opened: &mut Vec<(String, String)>) -> Value {
        let p = &r["params"];
        let mut pages = vec![
            ("mine".to_string(), "https://bank.example/".to_string()),
            ("claude".to_string(), self.at.lock().unwrap().clone()),
        ];
        pages.extend(opened.clone());
        let of = |id: &Value| {
            let url = |x: &&(String, String)| Some(x.0.as_str()) == id.as_str();
            pages.iter().find(url).map(|x| x.1.clone())
        };
        let email = self.email.lock().unwrap().clone();
        match method {
            "Target.getTargets" => {
                let info = |(id, url): &(String, String)| {
                    let profile = if id == "mine" { "A" } else { "B" };
                    json!({"targetId": id, "type": "page", "url": url, "browserContextId": profile})
                };
                json!({"targetInfos": pages.iter().map(info).collect::<Vec<_>>()})
            }
            "Target.getTargetInfo" => {
                json!({"targetInfo": {"targetId": p["targetId"], "url": of(&p["targetId"])}})
            }
            "Target.createTarget" => {
                let id = format!("n{}", opened.len());
                opened.push((id.clone(), p["url"].as_str().unwrap().into()));
                json!({"targetId": id})
            }
            "Target.attachToTarget" => json!({"sessionId": p["targetId"]}),
            "Runtime.evaluate" => {
                let says = |what: &str| p["expression"].as_str().is_some_and(|e| e.contains(what));
                let value = if says("readyState") {
                    Some("https://claude.ai|complete".to_string())
                } else if says("/api/account") {
                    email.or(Some("none".into()))
                } else {
                    of(&r["sessionId"])
                };
                json!({"result": {"value": value}})
            }
            "Network.getCookies" => {
                let key = |site: &str, v: String| json!({"name": "sessionKey", "value": v, "domain": site});
                let ours = email.map(|e| key(".claude.ai", format!("key-{e}")));
                let all: Vec<Value> = [key("bank.example", "theirs".into())]
                    .into_iter()
                    .chain(ours)
                    .collect();
                json!({ "cookies": all })
            }
            _ => json!({}),
        }
    }

    /// How many times it was asked this.
    pub fn asked(&self, method: &str) -> usize {
        let all = self.asked.lock().unwrap();
        all.iter().filter(|m| *m == method).count()
    }
}
