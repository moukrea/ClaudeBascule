//! The journal's file as the window's Log shows it: its last events, newest first, whatever the
//! service forgot when it started again.

use crate::observe::now_ms;
use crate::paths::Paths;
use serde_json::{json, Value};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Kinds the Log leaves out: what sessions do all day, and what another line says already.
const LEFT_OUT: &[&str] = &[
    "session",
    "settings.set",
    "moves.approved",
    "daemon.stop",
    "notified",
];
/// How much of a file is read for one page: a day of a busy computer is a few hundred kilobytes.
const READ: u64 = 4 * 1024 * 1024;

/// The end of a file, from its first whole line, and whether that is all of it.
fn end_of(file: &Path) -> (String, bool) {
    let read = || -> std::io::Result<(Vec<u8>, bool)> {
        let mut f = std::fs::File::open(file)?;
        let from = f.metadata()?.len().saturating_sub(READ);
        f.seek(SeekFrom::Start(from))?;
        let mut bytes = Vec::new();
        f.read_to_end(&mut bytes)?;
        Ok((bytes, from == 0))
    };
    let Ok((bytes, whole)) = read() else {
        return (String::new(), true);
    };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    match text.find('\n') {
        Some(i) if !whole => (text[i + 1..].to_string(), whole),
        _ => (text, whole),
    }
}

/// The events before `before` (ms), `limit` lines at most: `{"events": [{at, kind, data, count}],
/// "more": bool}`. The same event over and over is one line, at its last time, with how many times
/// it came (`count`).
pub fn page(paths: &Paths, limit: usize, before: Option<i64>) -> Value {
    let before = before.unwrap_or_else(|| now_ms() + 60_000);
    let mut out: Vec<Value> = vec![];
    let mut more = false;
    let file = paths.log_file();
    'files: for f in [file.clone(), file.with_extension("jsonl.1")] {
        let (text, whole) = end_of(&f);
        for line in text.lines().rev() {
            // A line cut short (a full disk, a kill) is no event.
            let Ok(mut v) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let at = v["at"]
                .as_str()
                .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
                .map(|t| t.timestamp_millis());
            let Some(at) = at.filter(|t| *t < before) else {
                continue;
            };
            let kind = v["kind"].as_str().unwrap_or_default();
            if LEFT_OUT.contains(&kind) {
                continue;
            }
            if let Some(same) = out.last_mut().filter(|o| repeats(o, &v)) {
                same["count"] = json!(same["count"].as_u64().unwrap_or(1) + 1);
                continue;
            }
            if out.len() == limit {
                more = true;
                break 'files;
            }
            v["at"] = json!(at);
            v["count"] = json!(1);
            out.push(v);
        }
        if !whole {
            more = true;
            break;
        }
    }
    json!({"events": out, "more": more})
}

/// The same thing said again: a percentage that moved a little is no news.
fn repeats(newer: &Value, older: &Value) -> bool {
    let same = |v: &Value| {
        let mut d = v["data"].clone();
        if let Some(over) = d["over"].as_str() {
            let words: Vec<&str> = over.split(' ').filter(|w| !w.ends_with('%')).collect();
            d["over"] = json!(words.join(" "));
        }
        if let Some(o) = d.as_object_mut() {
            o.remove("retry_after_s");
        }
        d
    };
    newer["kind"] == older["kind"] && same(newer) == same(older)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tmp(Paths);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0.state);
        }
    }

    fn lines(at_s: i64, n: i64, kind: &str, data: Value) -> String {
        (0..n)
            .map(|i| {
                let at = chrono::DateTime::from_timestamp(1_790_000_000 + at_s + i, 0).unwrap();
                format!(
                    "{}\n",
                    json!({"at": at.to_rfc3339(), "kind": kind, "data": data})
                )
            })
            .collect()
    }

    fn folder(tag: &str, text: &str, older: &str) -> Tmp {
        let mut p = Paths::from_env();
        p.state = std::env::temp_dir().join(format!("bascule-page-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p.state);
        std::fs::create_dir_all(&p.state).unwrap();
        std::fs::write(p.log_file(), text).unwrap();
        std::fs::write(p.log_file().with_extension("jsonl.1"), older).unwrap();
        Tmp(p)
    }

    fn kinds(v: &Value) -> Vec<String> {
        let all = v["events"].as_array().unwrap().iter();
        all.map(|e| format!("{}x{}", e["kind"].as_str().unwrap(), e["count"]))
            .collect()
    }

    #[test]
    fn a_failure_of_last_night_is_there_whatever_came_since() {
        let mut text = lines(
            0,
            1,
            "switch.failed",
            json!({"to": "b", "error": "disk full"}),
        );
        for i in 0..100 {
            text += &lines(
                100 + i,
                1,
                "session",
                json!({"session": "s", "status": "busy"}),
            );
            let over = format!("seven_day {}%", 95 + i % 4);
            text += &lines(
                300 + i,
                1,
                "anticipate.no_room",
                json!({"active": "a", "over": over}),
            );
        }
        text += "{\"at\":\"2026-12-01T00:00:00Z\",\"kind\":\"cut";
        text += "\n";
        text += &lines(900, 1, "daemon.start", json!({"version": "1.0.0"}));
        let t = folder("night", &text, "");
        let v = page(&t.0, 50, None);
        assert_eq!(
            kinds(&v),
            [
                "daemon.startx1",
                "anticipate.no_roomx100",
                "switch.failedx1"
            ]
        );
        assert_eq!(v["events"][2]["data"]["error"], "disk full");
        assert_eq!(v["more"], false);
    }

    #[test]
    fn older_pages_go_back_into_the_file_set_aside() {
        let now: String = (0..5)
            .map(|i| lines(100 + i, 1, "login", json!({"account": i})))
            .collect();
        let old: String = (0..5)
            .map(|i| lines(i, 1, "login", json!({"account": 10 + i})))
            .collect();
        let t = folder("pages", &now, &old);
        let mut seen = vec![];
        let mut before = None;
        loop {
            let v = page(&t.0, 3, before);
            let all = v["events"].as_array().unwrap();
            seen.extend(all.iter().map(|e| e["data"]["account"].as_i64().unwrap()));
            before = all.last().map(|e| e["at"].as_i64().unwrap());
            if v["more"] != true {
                break;
            }
        }
        assert_eq!(seen, [4, 3, 2, 1, 0, 14, 13, 12, 11, 10]);
    }
}
