//! What the end of a conversation's transcript says of a usage limit, or of a turn the API failed: the
//! limit's own answer, what the person did since, whether Claude answered. Claude Code writes each row
//! as it happens, whatever version of the mod its session runs. Rows as Claude Code 2.1.333 to 2.1.358
//! writes them; one of another shape says nothing.

use crate::observe::now_ms;
use crate::resume::Cut;
use serde_json::Value;
use std::fs::Metadata;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::{Duration, SystemTime};

/// How much of the end is read: a turn's rows, its attachments included, are far smaller.
const TAIL: u64 = 512 * 1024;

/// The answer of a usage limit that stopped a conversation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stop {
    /// The row's id: the same in every copy of the conversation (a fork, a move to the background).
    pub id: String,
    pub at_ms: i64,
    /// The full window, when it is one of a session's (`five_hour`, `seven_day`).
    pub limit_kind: Option<String>,
    pub resets_at_ms: Option<i64>,
    pub message: String,
}

/// The API failed a turn, after Claude Code's own tries (11 requests in about three minutes, 2.1.357).
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    /// The row's id, as `Stop::id`.
    pub id: String,
    pub at_ms: i64,
    /// Claude Code's name for it (`server_error`…).
    pub name: String,
    /// What cut the turn, when the same request can work later.
    pub cut: Option<Cut>,
    /// The account's plan was refused (`daemon/plans.rs`): cut like a sign-in that ended.
    pub plan: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct End {
    /// Claude's last answer is a usage limit's.
    pub stop: Option<Stop>,
    /// The last prompt since, whoever gave it (Claude Bascule, Claude Code's own continue, a
    /// background agent): a turn started then.
    pub prompt_ms: Option<i64>,
    /// When the person last did something since: a prompt, or Escape on the turn that followed.
    pub touched_ms: Option<i64>,
    /// When they cancelled Claude Code's own continue at the reset.
    pub cancelled_ms: Option<i64>,
    /// Claude's last answer is one: a text, or a tool call that came back. When.
    pub answered_ms: Option<i64>,
    /// The API failed the last turn.
    pub error: Option<Failure>,
    /// Claude Code moved the conversation to the background: its id there.
    pub moved_to: Option<String>,
}

/// Whether a program of this computer was the last to write this file. One that a synchronized folder brought
/// (Syncthing, rsync) keeps the date it had on the other computer, older than its arrival: what works there
/// does not work here.
pub fn written_here(file: &Metadata) -> bool {
    let (Ok(arrived), Ok(written)) = (arrived(file), file.modified()) else {
        return true;
    };
    arrived.duration_since(written).unwrap_or_default() < Duration::from_secs(2)
}

/// A write dates its file twice. What gives it the date it had elsewhere cannot give it this one.
#[cfg(unix)]
fn arrived(file: &Metadata) -> std::io::Result<SystemTime> {
    use std::os::unix::fs::MetadataExt;
    let since = Duration::new(file.ctime().max(0) as u64, file.ctime_nsec() as u32);
    Ok(std::time::UNIX_EPOCH + since)
}

/// Windows has the day it was made: one that is brought is made each time.
#[cfg(not(unix))]
fn arrived(file: &Metadata) -> std::io::Result<SystemTime> {
    file.created()
}

/// The end of a conversation's transcript; None when it cannot be read.
pub fn end_of(claude_dir: &Path, conversation: &str, ours: &[String]) -> Option<End> {
    let file = crate::artifacts::transcript(claude_dir, conversation)?;
    let mut f = std::fs::File::open(file).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(TAIL))).ok()?;
    let mut text = vec![];
    f.read_to_end(&mut text).ok()?;
    Some(end(&String::from_utf8_lossy(&text), ours))
}

/// `ours`: the messages Claude Bascule sends, never taken for the person's.
pub fn end(transcript: &str, ours: &[String]) -> End {
    let mut end = End::default();
    // A tool's result, met before its call.
    let mut came_back = None;
    let rows = transcript.lines().rev();
    for row in rows.filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
        if row["isSidechain"] == true {
            continue;
        }
        let at = row["timestamp"].as_str();
        let at = at.and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok());
        let at = at.map_or_else(now_ms, |t| t.timestamp_millis());
        match row["type"].as_str() {
            Some("continued-in") => {
                end.moved_to = row["continuedInSessionId"].as_str().map(str::to_string);
            }
            Some("system") if cancels(row["content"].as_str().unwrap_or_default()) => {
                end.cancelled_ms = end.cancelled_ms.or(Some(at));
            }
            Some("user") if is_result(&row) => came_back = came_back.or(Some(at)),
            Some("user") if is_local(&row) || starts_nothing(&row) => {}
            Some("user") => {
                end.prompt_ms = end.prompt_ms.or(Some(at));
                if by_the_person(&row, ours) {
                    end.touched_ms = end.touched_ms.or(Some(at));
                }
            }
            Some("assistant") => {
                let words = words(&row);
                if words == "No response requested." {
                    // Claude Code adds it as it opens the conversation again.
                } else if row.pointer("/message/model") != Some(&Value::from("<synthetic>")) {
                    // A thought, or a call that waits, is no answer yet.
                    end.answered_ms = if words.is_empty() {
                        came_back
                    } else {
                        Some(at)
                    };
                    if end.answered_ms.is_some() {
                        break;
                    }
                } else if row["error"] == "rate_limit" {
                    end.stop = Some(stop(&row, at, words));
                    break;
                } else if row["isApiErrorMessage"] == true && end.error.is_none() {
                    end.error = Some(failure(&row, at));
                }
            }
            _ => {}
        }
    }
    end
}

/// A row's first text, whichever way its content is written.
fn words(row: &Value) -> &str {
    let content = &row["message"]["content"];
    let first = || {
        let parts = content.as_array().into_iter().flatten();
        parts.filter_map(|p| p["text"].as_str()).next()
    };
    content.as_str().or_else(first).unwrap_or_default().trim()
}

fn id_of(row: &Value) -> String {
    row["uuid"].as_str().unwrap_or_default().to_string()
}

fn failure(row: &Value, at_ms: i64) -> Failure {
    let name = row["error"].as_str().unwrap_or("api error");
    let (status, kind) = (&row["apiErrorStatus"], &row["apiErrorType"]);
    // The conversation is full, and could not be made shorter: what refused that is only in Claude Code's words.
    let full = row["apiErrorParams"]["compaction_error"].as_str();
    let words = |w: &str| w.starts_with("Claude Code can't use your Claude subscription");
    let plan = name == NO_PLAN || full.is_some_and(words);
    Failure {
        id: id_of(row),
        at_ms,
        name: if plan { NO_PLAN } else { name }.to_string(),
        cut: match full {
            _ if plan => Some(Cut::SignIn),
            Some(words) => cut_in_words(words),
            None => what_cut(name, status.as_u64(), kind.as_str()),
        },
        plan,
    }
}

/// Claude Code's name for the refusal of an account's plan.
pub const NO_PLAN: &str = "oauth_org_not_allowed";

/// `what_cut`, from the words: « API Error: 529 Overloaded… ».
fn cut_in_words(words: &str) -> Option<Cut> {
    let status = words.strip_prefix("API Error: ")?.split(' ').next()?;
    let failed = status.parse::<u16>().is_ok_and(|s| s >= 500);
    failed.then_some(Cut::Outage)
}

/// `status`: the answer's, when there was one; `kind`: the error's own, in Anthropic's words (one that comes in
/// the middle of an answer has no status of its own).
fn what_cut(name: &str, status: Option<u64>, kind: Option<&str>) -> Option<Cut> {
    match (name, status, kind) {
        // A page of the network's (a filter, a VPN exit), as for a read of the quotas (`usage::refusal`).
        ("authentication_failed", Some(_), k)
            if !matches!(k, Some("authentication_error" | "permission_error")) =>
        {
            Some(Cut::Network)
        }
        ("authentication_failed", ..) => Some(Cut::SignIn),
        ("server_error" | "overloaded", Some(_), _) => Some(Cut::Outage),
        ("server_error" | "overloaded", None, None) => Some(Cut::Network),
        ("server_error" | "overloaded", None, _) => Some(Cut::Outage),
        ("unknown", Some(s), _) if s >= 500 => Some(Cut::Outage),
        ("unknown", None, None) => Some(Cut::Network),
        ("unknown", None, Some("api_error" | "overloaded_error" | "timeout_error")) => {
            Some(Cut::Outage)
        }
        // The request itself is refused, and would be again.
        _ => None,
    }
}

fn stop(row: &Value, at_ms: i64, message: &str) -> Stop {
    let info = &row["apiErrorParams"]["rate_limit_info"];
    let kind = info["rateLimitType"].as_str();
    Stop {
        id: id_of(row),
        at_ms,
        limit_kind: kind
            .filter(|k| matches!(*k, "five_hour" | "seven_day"))
            .map(str::to_string),
        resets_at_ms: info["resetsAt"].as_i64().map(|s| s * 1000),
        message: message.chars().take(200).collect(),
    }
}

fn is_result(row: &Value) -> bool {
    let parts = row["message"]["content"].as_array().into_iter().flatten();
    parts.into_iter().any(|p| p["type"] == "tool_result")
}

/// What a command or a shell's line leaves: no turn starts.
fn is_local(row: &Value) -> bool {
    row["rowSource"] == "local" || (row["origin"].is_null() && words(row).starts_with('<'))
}

/// What Claude Code writes down with no turn to follow: a message that waited in the queue as the turn
/// ended (an agent's, on a limit), and its own summary of the conversation, in the middle of a turn.
fn starts_nothing(row: &Value) -> bool {
    row["queueTranscriptOnly"] == true || row["isCompactSummary"] == true
}

/// A prompt the person gave, or their Escape: not what Claude Code, a mod, a background agent or
/// another session sends (`recorded`: those of the agents of a team have no origin).
fn by_the_person(row: &Value, ours: &[String]) -> bool {
    let sent = || ours.iter().any(|m| words(row) == m.trim());
    match row["origin"]["kind"].as_str() {
        Some(kind) => kind == "human",
        None => row["isMeta"] != true && row["rowSource"] != "recorded" && !sent(),
    }
}

/// Claude Code's words when the person cancels its own continue, by Escape or in its menu. It says
/// the same as it closes, starts again or moves the conversation to the background.
fn cancels(notice: &str) -> bool {
    let own = ["Claude Code exited", "Claude Code relaunched", "background"];
    notice.starts_with("Automatic continue was turned off")
        || (notice.starts_with("Automatic continue cancelled")
            && !own.iter().any(|w| notice.contains(w)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ours() -> Vec<String> {
        vec!["Continue, the limits have been reset.".into()]
    }

    /// Rows Claude Code 2.1.352 and 2.1.357 wrote in a sandbox, with made-up data, by their name in the
    /// file.
    fn rows(names: &str) -> String {
        let all = include_str!("../tests/fixtures/transcript.jsonl");
        let row = |n: &str| {
            let mark = format!("{{\"row\": \"{n}\"");
            all.lines()
                .find(|l| l.starts_with(&mark))
                .unwrap_or_else(|| panic!("no row {n}"))
        };
        names.split(' ').map(|n| format!("{}\n", row(n))).collect()
    }

    fn of(names: &str) -> End {
        end(&rows(names), &ours())
    }

    #[test]
    fn a_file_another_computer_wrote_is_told_by_its_dates() {
        let file = std::env::temp_dir().join(format!("bascule-here-{}", std::process::id()));
        std::fs::write(&file, "a\n").unwrap();
        let here = || written_here(&std::fs::metadata(&file).unwrap());
        // Closed each time: on Windows, a file dated by hand keeps that date for as long as it stays open.
        let open = || std::fs::File::options().append(true).open(&file).unwrap();
        assert!(here());
        // As a synchronized folder leaves it: written there a minute before it came.
        let there = SystemTime::now() - Duration::from_secs(60);
        open().set_modified(there).unwrap();
        assert!(!here());
        // The conversation goes on here.
        std::io::Write::write_all(&mut open(), b"b\n").unwrap();
        assert!(here());
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn the_limits_answer_is_a_stop_with_its_window_and_reset() {
        let five = of("prompt five").stop.unwrap();
        assert_eq!(five.limit_kind.as_deref(), Some("five_hour"));
        assert_eq!(five.resets_at_ms, Some(1_797_947_694_000));
        assert_eq!(five.at_ms, 1_797_940_495_124);
        assert_eq!(five.id, "00000000-0000-4000-8000-000000000001");
        assert!(five.message.starts_with("You've hit your 5-hour limit"));
        let week = of("prompt week").stop.unwrap();
        assert_eq!(week.limit_kind.as_deref(), Some("seven_day"));
        // A model's week is no window of the session, and a passing refusal names none.
        for other in ["model", "throttle"] {
            let stop = of(&format!("prompt {other}")).stop.unwrap();
            assert_eq!(stop.limit_kind, None, "{other}");
        }
        assert_eq!(end("", &ours()), End::default());
        assert_eq!(end("cut sh\n{\"type\": 3}\n[]\n", &ours()), End::default());
    }

    #[test]
    fn what_claude_code_a_mod_or_a_command_adds_leaves_the_stop_as_it_is() {
        for names in [
            "week menu",
            "week opened",
            "week shell shell_out context",
            "week armed exited opened",
            "week background",
            "week ours",
            "week ours overloaded",
            "week auto",
            "week agent",
            "week thought",
            "week call",
            "week menu waited",
            "week waited_task",
            "week ours summary",
            "week teammate",
        ] {
            let e = of(names);
            let hand = e.touched_ms.or(e.cancelled_ms);
            assert!(e.stop.is_some() && hand.is_none(), "{names}");
            assert_eq!(e.answered_ms, None, "{names}");
        }
        // Our message as a version that does not say where a prompt comes from writes it.
        let bare =
            r#"{"type":"user","message":{"content":"Continue, the limits have been reset."}}"#;
        assert_eq!(end(&(rows("week") + bare), &ours()).touched_ms, None);
        for (names, prompted) in [
            ("week shell menu", false),
            ("week menu waited", false),
            ("week waited_task", false),
            ("week summary", false),
            ("week ours", true),
            ("week auto", true),
            ("week teammate", true),
        ] {
            assert_eq!(of(names).prompt_ms.is_some(), prompted, "{names}");
        }
    }

    #[test]
    fn the_persons_hand_shows() {
        for names in [
            "week prompt",
            "week ours escape",
            "week prompt overloaded",
            "week shell prompt shell",
        ] {
            assert!(of(names).touched_ms.is_some(), "{names}");
        }
        assert!(of("five armed cancelled").cancelled_ms.is_some());
        assert_eq!(of("five armed cancelled").touched_ms, None);
        // Before the limit: nothing to do with it.
        let e = of("prompt escape prompt week");
        assert!(e.touched_ms.is_none() && e.stop.is_some());
        assert_eq!(of("five armed cancelled prompt week").cancelled_ms, None);
    }

    #[test]
    fn an_answer_is_a_text_or_a_tool_call_that_came_back() {
        assert!(of("week ours answer").answered_ms.is_some());
        assert_eq!(of("week ours answer").stop, None);
        assert!(of("week ours call result").answered_ms.is_some());
        assert!(of("week ours thought call result thought call")
            .answered_ms
            .is_some());
        assert_eq!(of("week ours thought call").answered_ms, None);
        // Failed since: Claude had answered all the same.
        let e = of("week ours answer overloaded");
        assert!(e.answered_ms.is_some());
        assert_eq!(e.error.unwrap().name, "server_error");
        let e = of("week ours too_long");
        assert_eq!(e.error.unwrap().name, "invalid_request");
    }

    /// What another try gets over, and what it does not.
    #[test]
    fn a_failure_says_what_cut_the_turn() {
        for (row, cut) in [
            ("overloaded", Some(Cut::Outage)),
            ("no_network", Some(Cut::Network)),
            ("portal", Some(Cut::Network)),
            ("forbidden_page", Some(Cut::Network)),
            ("forbidden_here", Some(Cut::Network)),
            ("login_over", Some(Cut::SignIn)),
            ("login_refused", Some(Cut::SignIn)),
            ("no_plan", Some(Cut::SignIn)),
            ("full_no_plan", Some(Cut::SignIn)),
            ("full_overloaded", Some(Cut::Outage)),
            ("too_long", None),
            ("bad_request", None),
            ("no_credit", None),
            ("filtered", None),
            ("no_model", None),
        ] {
            let e = of(&format!("answer prompt call result {row}"));
            let failure = e.error.unwrap();
            assert_eq!(failure.cut, cut, "{row}");
            assert!(failure.id.starts_with("00000000-"), "{row}");
        }
        // In the middle of an answer, the server's own errors have their kind and no status.
        for kind in ["api_error", "overloaded_error", "timeout_error"] {
            assert_eq!(what_cut("unknown", None, Some(kind)), Some(Cut::Outage));
        }
        assert_eq!(what_cut("overloaded", None, Some("x")), Some(Cut::Outage));
        // A limit is no failure; and one the person or Claude went past is not the end.
        assert_eq!(of("prompt week").error, None);
        assert_eq!(of("prompt no_network prompt answer").error, None);
    }

    #[test]
    fn a_conversations_end_is_its_own_not_its_agents() {
        let dir = std::env::temp_dir().join(format!("bascule-end-{}", std::process::id()));
        let project = dir.join("projects/-w");
        let agents = project.join("c1/subagents");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::write(agents.join("agent-a1.jsonl"), rows("agent")).unwrap();
        // Its own is not written yet.
        assert_eq!(end_of(&dir, "c1", &ours()), None);
        std::fs::write(project.join("c1.jsonl"), rows("prompt week")).unwrap();
        assert!(end_of(&dir, "c1", &ours()).unwrap().stop.is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_conversation_in_two_folders_is_read_where_it_went_on() {
        let dir = std::env::temp_dir().join(format!("bascule-two-{}", std::process::id()));
        let put = |folder: &str, ago: u64, names: &str| {
            let project = dir.join("projects").join(folder);
            std::fs::create_dir_all(&project).unwrap();
            std::fs::write(project.join("c1.jsonl"), rows(names)).unwrap();
            let file = std::fs::File::options()
                .append(true)
                .open(project.join("c1.jsonl"));
            let at = SystemTime::now() - Duration::from_secs(ago);
            file.unwrap().set_modified(at).unwrap();
        };
        // Whichever the disk names first.
        for (left, now) in [("-a", "-b"), ("-b", "-a")] {
            put(left, 3600, "prompt week");
            put(now, 5, "prompt week prompt answer");
            let end = end_of(&dir, "c1", &ours()).unwrap();
            assert!(end.stop.is_none() && end.answered_ms.is_some(), "{end:?}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_move_to_the_background_names_the_other_conversation() {
        let to = Some("00000000-0000-4000-8000-00000000000b".to_string());
        assert_eq!(of("week moved").moved_to, to);
        assert!(of("week moved").stop.is_some());
        assert_eq!(of("week").moved_to, None);
    }
}
