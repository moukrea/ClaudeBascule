//! The journal's file as the window's Log shows it: its last events, newest first, whatever the
//! service forgot when it started again.

use crate::observe::now_ms;
use crate::paths::Paths;
use serde_json::{json, Value};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Kinds the Log has no words for: what sessions do all day, and what another line says already.
/// Every other kind has some (`evText` in app/ui/app.js; tools/strings-check.js reads this list).
const LEFT_OUT: &[&str] = &[
    "account.changed",
    "artifacts.none",
    "artifacts.waits",
    "browser.no_socket",
    "browser.restart",
    "cic.access",
    "cic.ask",
    "cic.hold",
    "claude_mod.status",
    "clock.set",
    "daemon.stop",
    "endpoint.trouble",
    "heal",
    "mod.left",
    "mod.reload",
    "moves.approved",
    "notified",
    "plan.state",
    "question.over",
    "renew.hold",
    "renew.start",
    "request.dropped",
    "reset.asked",
    "resume.asked",
    "resume.dropped",
    "resume.moved",
    "resume.restored",
    "session",
    "sessions.unseen",
    "settings.set",
    "sitting.refused",
    "sitting.stop",
    "switch.account_rewritten",
    "update.check_works",
    "update.cut",
    "update.giving_up",
    "update.repair_failed",
    "web.hold",
];

/// How large the journal is: another number, another line.
pub fn size(paths: &Paths) -> u64 {
    std::fs::metadata(paths.log_file()).map_or(0, |m| m.len())
}

/// The lines of a file from the last to the first. A page needs its end, a search all of it: it is
/// read by pieces.
struct Backwards {
    file: File,
    /// What comes before is not read yet.
    at: u64,
    read: Vec<u8>,
}

const PIECE: u64 = 256 * 1024;

impl Backwards {
    fn open(file: &Path) -> std::io::Result<Self> {
        let file = File::open(file)?;
        let at = file.metadata()?.len();
        let read = Vec::new();
        Ok(Backwards { file, at, read })
    }

    fn piece(&mut self) -> std::io::Result<()> {
        let n = self.at.min(PIECE);
        self.at -= n;
        self.file.seek(SeekFrom::Start(self.at))?;
        let mut more = vec![0; n as usize];
        self.file.read_exact(&mut more)?;
        more.append(&mut self.read);
        self.read = more;
        Ok(())
    }
}

impl Iterator for Backwards {
    type Item = String;

    fn next(&mut self) -> Option<String> {
        let line = loop {
            if let Some(i) = self.read.iter().rposition(|b| *b == b'\n') {
                let line = self.read.split_off(i + 1);
                self.read.pop();
                break line;
            }
            if self.at == 0 {
                if self.read.is_empty() {
                    return None;
                }
                break std::mem::take(&mut self.read);
            }
            self.piece().ok()?;
        };
        Some(String::from_utf8_lossy(&line).into_owned())
    }
}

/// The part of the Log a kind is in (as `group` in app/ui/app.js).
fn group_of(kind: &str) -> &'static str {
    if kind.starts_with("switch") {
        "switch"
    } else if kind.contains("limit")
        || kind.starts_with("all_exhausted")
        || kind.starts_with("anticipate.")
        || kind.starts_with("reset.")
    {
        "limit"
    } else if kind.starts_with("resume") {
        "resume"
    } else {
        "system"
    }
}

/// The events before `before` (ms), `limit` lines at most, of one `group` of the Log or of all:
/// `{"events": [{at, first, kind, data, count}], "more": bool}`. The same event over and over is one
/// line, at its last time, with how many times it came (`count`) and since when (`first`): the next
/// page is what came before that.
pub fn page(paths: &Paths, limit: usize, before: Option<i64>, group: Option<&str>) -> Value {
    let before = before.unwrap_or_else(|| now_ms() + 60_000);
    let mut out: Vec<Value> = vec![];
    let file = paths.log_file();
    let files = [file.clone(), file.with_extension("jsonl.1")];
    for line in files
        .iter()
        .filter_map(|f| Backwards::open(f).ok())
        .flatten()
    {
        // A line cut short (a full disk, a kill) is no event.
        let Ok(mut v) = serde_json::from_str::<Value>(&line) else {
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
        // Of the refused requests, the Log says those of a main loop that went again.
        let quiet =
            kind == "resume.in_turn" && (v["data"]["again"] != true || v["data"]["agent"] == true);
        if quiet || LEFT_OUT.contains(&kind) || group.is_some_and(|g| g != group_of(kind)) {
            continue;
        }
        if let Some(same) = out.last_mut().filter(|o| repeats(o, &v)) {
            same["count"] = json!(same["count"].as_u64().unwrap_or(1) + 1);
            same["first"] = json!(at);
            continue;
        }
        if out.len() == limit {
            return json!({"events": out, "more": true});
        }
        v["at"] = json!(at);
        v["first"] = json!(at);
        v["count"] = json!(1);
        out.push(v);
    }
    json!({"events": out, "more": false})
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
            o.remove("ms");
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
        let v = page(&t.0, 50, None, None);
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
            let v = page(&t.0, 3, before, None);
            let all = v["events"].as_array().unwrap();
            seen.extend(all.iter().map(|e| e["data"]["account"].as_i64().unwrap()));
            before = all.last().map(|e| e["first"].as_i64().unwrap());
            if v["more"] != true {
                break;
            }
        }
        assert_eq!(seen, [4, 3, 2, 1, 0, 14, 13, 12, 11, 10]);
    }

    /// A journal is set aside at 10 MB: every line of it can be reached, by pages and by group.
    #[test]
    fn a_long_journal_is_read_to_its_first_line() {
        let mut text = lines(0, 1, "switch", json!({"from": "a", "to": "b"}));
        let long = "é".repeat(20_000);
        for i in 0..150 {
            text += &lines(100 + i, 1, "error", json!({"where": i, "error": long}));
        }
        assert!(text.len() as u64 > 20 * PIECE);
        let t = folder("long", &text, "");
        let (mut before, mut seen) = (None, 0);
        loop {
            let v = page(&t.0, 40, before, None);
            let all = v["events"].as_array().unwrap();
            seen += all.len();
            before = all.last().map(|e| e["first"].as_i64().unwrap());
            if v["more"] != true {
                break;
            }
        }
        assert_eq!(seen, 151);
        // « Switches » finds the only one at once, whatever came since.
        let v = page(&t.0, 40, None, Some("switch"));
        assert_eq!(
            (kinds(&v), &v["more"]),
            (vec!["switchx1".into()], &json!(false))
        );
        assert_eq!(kinds(&page(&t.0, 40, None, Some("resume"))), [""; 0]);
    }

    /// Hundreds of agents refused in their turns are not what the Log is read for.
    #[test]
    fn only_what_went_again_in_a_main_loop_shows() {
        let its = |again: bool, agent: bool, ms: u64| json!({"session": "s", "again": again, "agent": agent, "ms": ms});
        let mut text = lines(0, 1, "switch", json!({"from": "a", "to": "b"}));
        text += &lines(100, 1, "resume.in_turn", its(true, false, 90));
        text += &lines(200, 1, "resume.in_turn", its(true, false, 2_000));
        for i in 0..300 {
            text += &lines(
                300 + i,
                1,
                "resume.in_turn",
                its(i % 2 == 0, true, i as u64),
            );
        }
        text += &lines(900, 1, "resume.in_turn", its(false, false, 60));
        let t = folder("in-turn", &text, "");
        let v = page(&t.0, 40, None, None);
        let shown = vec!["resume.in_turnx2".to_string(), "switchx1".to_string()];
        assert_eq!((kinds(&v), &v["more"]), (shown, &json!(false)));
    }

    /// Forty times the same thing at the end of a page: forty, not forty then thirty-nine.
    #[test]
    fn a_repeated_event_is_counted_once_over_two_pages() {
        let mut text = lines(0, 1, "login", json!({"account": "a"}));
        text += &lines(
            100,
            40,
            "anticipate.no_room",
            json!({"over": "seven_day 95%"}),
        );
        text += &lines(200, 1, "daemon.start", json!({}));
        let t = folder("edge", &text, "");
        let first = page(&t.0, 2, None, None);
        assert_eq!(kinds(&first), ["daemon.startx1", "anticipate.no_roomx40"]);
        let next = page(&t.0, 2, first["events"][1]["first"].as_i64(), None);
        assert_eq!(kinds(&next), ["loginx1"]);
    }
}
