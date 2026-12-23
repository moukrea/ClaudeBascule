use super::run::{retitle, short};
use super::*;
use serde_json::json;
use std::path::Path;

/// A scratch folder removed at the end of the test.
struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str) -> Tmp {
    let d = std::env::temp_dir().join(format!("bascule-art-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Tmp(d)
}

const A: &str = "https://claude.ai/code/artifact/aaaaaaaa-0000-4000-8000-000000000000";
const B: &str = "https://claude.ai/code/artifact/bbbbbbbb-0000-4000-8000-000000000000";
const C: &str = "https://claude.ai/code/artifact/cccccccc-0000-4000-8000-000000000000";

fn ms(t: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(t)
        .unwrap()
        .timestamp_millis()
}

/// Calls of a session and their answers, one a minute from 2026-12-01T10:00:00Z.
fn transcript(file: &Path, calls: &[(&str, Value, Value)]) {
    let cwd = file.parent().unwrap().to_str().unwrap();
    let mut lines = vec![];
    for (i, (name, input, result)) in calls.iter().enumerate() {
        let at = format!("2026-12-01T10:{i:02}:00Z");
        for content in [
            json!([{"type": "tool_use", "id": format!("u{i}"), "name": name, "input": input}]),
            json!([{"type": "tool_result", "tool_use_id": format!("u{i}"), "content": result}]),
        ] {
            let line = json!({"timestamp": at, "cwd": cwd, "message": {"content": content}});
            lines.push(line.to_string());
        }
    }
    std::fs::write(file, lines.join("\n")).unwrap();
}

/// What the built-in tool answers, and the connector.
fn built(url: &str) -> Value {
    json!([{"type": "text", "text": format!("Published page.html at {url} (version 1). Icon: \"map\".")}])
}
fn connected(url: &str) -> Value {
    let slug = artifact_id(url).unwrap();
    let text = json!({"slug": slug, "version": "1", "url": url}).to_string();
    json!([{"type": "text", "text": format!("<notice/>\n{text}")}])
}

fn page(url: &str, at: &str, file: &Path) -> Published {
    Published {
        id: artifact_id(url).unwrap(),
        url: url.into(),
        first_ms: ms(at),
        at_ms: ms(at),
        page: Some(Page::File(file.into())),
        ..Default::default()
    }
}

/// `a` until 2026-12-02, then `b`.
fn a_then_b() -> Timeline {
    vec![(ms("2026-12-02T00:00:00Z"), Some("a".into()), "b".into())]
}

// ---- links ---------------------------------------------------------------------------------

#[test]
fn finds_artifact_links() {
    assert_eq!(
        find_url("Published /x/a.html at https://claude.ai/artifact/XDK9Q2roy (Version 1"),
        Some("https://claude.ai/artifact/XDK9Q2roy".into())
    );
    assert_eq!(
        find_url("url: https://claude.ai/code/artifact/0b5e-11aa."),
        Some("https://claude.ai/code/artifact/0b5e-11aa".into())
    );
    assert_eq!(find_url("https://claude.ai/chat/123"), None);
}

#[test]
fn the_two_spellings_of_a_link_are_one_artifact() {
    // As Claude Code 2.1.352 reads the short one.
    let long = "https://claude.ai/code/artifact/66666666-6666-4666-8666-666666666666";
    let short = "https://claude.ai/artifact/DeQ4z6mEc86qCjoCGnPSVj";
    assert_eq!(artifact_id(short), artifact_id(long));
    assert_eq!(
        artifact_id(long).as_deref(),
        Some("66666666-6666-4666-8666-666666666666")
    );
    assert_eq!(artifact_id("AAA").as_deref(), Some("AAA"));
    // 22 characters that are no number of 128 bits.
    let other = "zzzzzzzzzzzzzzzzzzzzzz";
    assert_eq!(artifact_id(other).as_deref(), Some(other));
    assert_eq!(artifact_id(""), None);
}

#[test]
fn titles_and_what_a_program_said_are_kept_short() {
    assert_eq!(title_of("<html><TITLE> Plan </TITLE>"), Some("Plan".into()));
    assert_eq!(
        short("<tool_use_error>Error: too\n  big</tool_use_error>"),
        "too big"
    );
    assert_eq!(short(&"é".repeat(500)).chars().count(), 300);
}

/// Claude Code's own tool names a page by the file's title, claude.ai by the one the call gave.
#[test]
fn a_page_takes_the_name_it_was_given() {
    let t = scratch("name");
    let file = t.0.join("p.html");
    // In Latin-1: what is not the title stays as it is, and the title is read whatever the encoding.
    let page = b"<html><Title lang=en>In the page</title><p>r\xe9sum\xe9</p>".to_vec();
    std::fs::write(&file, &page).unwrap();
    retitle(&file, "Caf\u{e9} & <co>").unwrap();
    let named = b"<html><Title lang=en>Caf&#233; &#38; &#60;co&#62;</title><p>r\xe9sum\xe9</p>";
    assert_eq!(std::fs::read(&file).unwrap(), named);
    std::fs::write(&file, "<p>no title</p>").unwrap();
    retitle(&file, "Plan").unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"<p>no title</p>");
    // Whose title it is: the connector's call names the page, the other tool's does not.
    let f = t.0.join("conv.jsonl");
    let slug = artifact_id(A).unwrap();
    let own = json!({"file_path": "p.html", "title": "Plan"});
    let files = json!([{"as": "index.html", "path": "p.html"}]);
    let server = |more: Value| {
        let mut input = json!({"slug": slug, "files": files});
        for (k, v) in more.as_object().unwrap() {
            input[k] = v.clone();
        }
        ("mcp__claude-artifacts__publish_files", input, connected(A))
    };
    let named = |calls: &[(&str, Value, Value)]| {
        transcript(&f, calls);
        let p = scan(&f).remove(0);
        (p.title.unwrap(), p.named)
    };
    let titled = server(json!({"title": "Report"}));
    assert_eq!(
        named(&[("Artifact", own.clone(), built(A))]),
        ("Plan".into(), false)
    );
    assert_eq!(
        named(&[titled.clone(), server(json!({}))]),
        ("Report".into(), true)
    );
    assert_eq!(
        named(&[titled, ("Artifact", own, built(A))]),
        ("Plan".into(), false)
    );
}

// ---- what the sessions published ---------------------------------------------------------------

/// Asked under one account, allowed by the person hours later under another: it is that one's.
#[test]
fn a_page_counts_from_its_answer() {
    let t = scratch("allowed");
    let f = t.0.join("conv.jsonl");
    std::fs::write(t.0.join("p.html"), "x").unwrap();
    let input = json!({"file_path": "p.html"});
    let said = |at: &str, content: Value| {
        json!({"timestamp": at, "cwd": t.0, "message": {"content": [content]}}).to_string()
    };
    let call = json!({"type": "tool_use", "id": "u", "name": "Artifact", "input": input});
    let answer = json!({"type": "tool_result", "tool_use_id": "u", "content": built(A)});
    let lines = [
        said("2026-12-01T23:50:00Z", call),
        said("2026-12-03T08:00:00Z", answer),
    ];
    std::fs::write(&f, lines.join("\n")).unwrap();
    let found = scan(&f);
    let made = ms("2026-12-03T08:00:00Z");
    assert_eq!((found[0].first_ms, found[0].at_ms), (made, made));
    let lacks = |to: &str| {
        plan(&found, &Registry::default(), &a_then_b(), to)
            .jobs
            .len()
    };
    assert_eq!((lacks("b"), lacks("a")), (0, 1));
}

#[test]
fn a_page_holds_what_every_publish_of_it_left() {
    let t = scratch("scan");
    let f = t.0.join("conv.jsonl");
    transcript(
        &f,
        &[
            (
                "Artifact",
                json!({"file_path": "page.html", "icon": "map", "description": "What it is.", "root": "site",
                    "files": {"a.css": "a.css", "old.js": "old.js", "x.bin": {"from": "x", "contentType": "image/png"}}}),
                built(A),
            ),
            // Claude Code keeps the files an update leaves out; `null` removes one.
            (
                "Artifact",
                json!({"file_path": "page.html", "files": {"old.js": null}, "edits": [{"old_str": "a", "new_str": "b"}]}),
                built(A),
            ),
            // A failed publish, a read and somebody else's tool are no pages.
            (
                "Artifact",
                json!({"file_path": "gone.html"}),
                json!("deploy 500"),
            ),
            ("Artifact", json!({"action": "read", "url": B}), json!(B)),
            (
                "mcp__other__publish_files",
                json!({"files": []}),
                connected(B),
            ),
        ],
    );
    let found = scan(&f);
    assert_eq!(found.len(), 1);
    let p = &found[0];
    assert_eq!((p.url.as_str(), p.conversation.as_str()), (A, "conv"));
    assert_eq!(p.page, Some(Page::File(t.0.join("page.html"))));
    let files: Vec<_> = p.files.iter().map(|(k, f)| (k.as_str(), &f.from)).collect();
    let site = t.0.join("site");
    assert_eq!(
        files,
        [("a.css", &site.join("a.css")), ("x.bin", &site.join("x"))]
    );
    assert_eq!(p.files["x.bin"].content_type.as_deref(), Some("image/png"));
    assert_eq!(
        p.icon.as_deref(),
        Some("map"),
        "kept from the first publish"
    );
    assert_eq!(p.description.as_deref(), Some("What it is."));
    assert_eq!(p.first_ms, ms("2026-12-01T10:00:00Z"));
    assert_eq!(p.at_ms, ms("2026-12-01T10:01:00Z"));
}

#[test]
fn the_connector_s_changes_are_part_of_the_page() {
    let t = scratch("connector");
    let f = t.0.join("conv.jsonl");
    let slug = artifact_id(A).unwrap();
    let call = |tool: &str, input: Value| {
        (
            format!("mcp__claude-artifacts__{tool}"),
            input,
            connected(A),
        )
    };
    let calls = [
        call(
            "publish_version",
            json!({"title": "Plan", "content": "<title>Plan</title>draft", "icon": "map"}),
        ),
        call(
            "edit_version",
            json!({"slug": slug, "edits": [{"old_text": "draft", "new_text": "final"}]}),
        ),
        call(
            "publish_files",
            json!({"slug": slug, "files": [{"as": "a.css", "path": "/w/a.css"}, {"as": "b.css", "path": "/w/b.css"}]}),
        ),
        call(
            "publish_files",
            json!({"slug": slug, "files": [], "remove": ["b.css"]}),
        ),
        call(
            "declare_capabilities",
            json!({"slug": slug, "base_version": "1", "capabilities": {"mcp": {}}}),
        ),
    ];
    let calls: Vec<_> = calls
        .iter()
        .map(|(n, i, r)| (n.as_str(), i.clone(), r.clone()))
        .collect();
    transcript(&f, &calls);
    let found = scan(&f);
    assert_eq!(found.len(), 1);
    let p = &found[0];
    assert_eq!(p.page, Some(Page::Html("<title>Plan</title>draft".into())));
    assert_eq!(p.edits.len(), 1);
    assert_eq!(p.files.keys().collect::<Vec<_>>(), ["a.css"]);
    assert_eq!(p.capabilities, Some(json!({"mcp": {}})));
    assert_eq!((p.apart, p.icon.as_deref()), (None, Some("map")));
}

#[test]
fn a_page_the_person_had_deleted_does_not_come_back() {
    let t = scratch("deleted");
    let f = t.0.join("conv.jsonl");
    let slug = artifact_id(A).unwrap();
    transcript(
        &f,
        &[
            (
                "mcp__claude-artifacts__publish_version",
                json!({"title": "Plan", "content": "x"}),
                connected(A),
            ),
            (
                "mcp__claude-artifacts__delete_artifact",
                json!({"slug": slug, "artifact_title": "Plan"}),
                json!("deleted"),
            ),
        ],
    );
    assert_eq!(scan(&f), vec![]);
}

#[test]
fn what_is_not_on_this_computer_is_known_as_such() {
    let t = scratch("apart");
    let f = t.0.join("conv.jsonl");
    let id = |u: &str| artifact_id(u).unwrap();
    let d = "https://claude.ai/code/artifact/dddddddd-0000-4000-8000-000000000000";
    transcript(
        &f,
        &[
            (
                "Artifact",
                json!({"type_url": "https://claude.ai/artifact/t", "title": "Deck"}),
                built(A),
            ),
            (
                "Artifact",
                json!({"file_path": "/p.html", "capabilities": {"db": {"rules": []}}}),
                built(B),
            ),
            (
                "mcp__claude-artifacts__edit_version",
                json!({"slug": id(C), "edits": [{"old_text": "a", "new_text": "b"}]}),
                connected(C),
            ),
            ("Artifact", json!({"file_path": "/q.html"}), built(d)),
            (
                "mcp__claude-artifacts__copy_file",
                json!({"slug": id(d), "from_slug": "x", "from_path": "f", "as": "f"}),
                connected(d),
            ),
        ],
    );
    let found = scan(&f);
    let p = plan(&found, &Registry::default(), &a_then_b(), "b");
    assert_eq!(p.jobs, vec![]);
    let why: Vec<_> = p.left.iter().map(|l| (l.url.as_str(), l.why)).collect();
    assert_eq!(
        why,
        [
            (A, Why::Type),
            (B, Why::Data),
            (C, Why::Parts),
            (d, Why::Parts)
        ]
    );
}

#[test]
fn the_agents_a_session_started_publish_for_it() {
    let t = scratch("agents");
    let project = t.0.join("projects/p");
    std::fs::create_dir_all(project.join("c1/subagents")).unwrap();
    for f in ["c1.jsonl", "c1/subagents/agent-x.jsonl", "c2.jsonl"] {
        std::fs::write(project.join(f), "").unwrap();
    }
    let of = |c: &str| transcripts(&t.0, &[c.to_string()]);
    assert_eq!(
        of("c1"),
        [
            project.join("c1/subagents/agent-x.jsonl"),
            project.join("c1.jsonl")
        ]
    );
    assert_eq!(of("../c1").len() + of("").len() + of("c3").len(), 0);
}

// ---- what an account lacks ---------------------------------------------------------------------

#[test]
fn an_account_gets_what_it_lacks_and_no_more() {
    let t = scratch("plan");
    let file = t.0.join("plan.html");
    std::fs::write(&file, "x").unwrap();
    let (tl, mut reg) = (a_then_b(), Registry::default());
    let found = [page(A, "2026-12-01T10:00:00Z", &file)];
    assert_eq!(plan(&found, &reg, &tl, "a").jobs, vec![], "a owns it");
    let Plan { jobs, left, links } = plan(&found, &reg, &tl, "b");
    assert_eq!((jobs.len(), left.len(), links.len()), (1, 0, 0));
    assert_eq!((jobs[0].from_url.as_str(), &jobs[0].update), (A, &None));
    // Once b has its copy, nothing more for b; a third account still lacks it.
    let copy = Copy {
        origin: A.into(),
        url: B.into(),
        account: "b".into(),
        at_ms: ms("2026-12-02T00:01:00Z"),
        page: Some(file.clone()),
        ..Default::default()
    };
    reg.note(copy.clone());
    // Each of the two has its own link for its session.
    for (account, to, other) in [("a", A, B), ("b", B, A)] {
        let p = plan(&found, &reg, &tl, account);
        assert_eq!(p.jobs, vec![]);
        let [l] = &p.links[..] else {
            panic!("{:?}", p.links)
        };
        assert_eq!(
            (l.to.as_str(), &l.others[..]),
            (to, &[other.to_string()][..])
        );
        assert_eq!((l.last.as_str(), l.last_ms), (A, found[0].at_ms));
        assert_eq!(
            (l.title.as_deref(), l.file.as_ref()),
            (Some("plan.html"), Some(&file))
        );
    }
    let third = plan(&found, &reg, &tl, "c").jobs;
    assert_eq!(
        (third[0].from_url.as_str(), third[0].origin.as_str()),
        (B, A)
    );
    // One link per page and account.
    reg.note(Copy {
        url: C.into(),
        ..copy
    });
    assert_eq!(reg.copies.len(), 1);
    // Its file gone, it is said rather than forgotten.
    std::fs::remove_file(&file).unwrap();
    let Plan { jobs, left, .. } = plan(&found, &reg, &tl, "c");
    assert_eq!(
        (jobs.len(), left[0].why, left[0].title.as_deref()),
        (0, Why::Gone, Some("plan.html"))
    );
}

/// Published under a, changed under b (whose session makes it anew: it cannot update a's), then a
/// is back: a's own link gets the new content, and a third account gets the page once.
#[test]
fn a_page_with_two_links_is_one_page() {
    let t = scratch("twice");
    let file = t.0.join("plan.html");
    std::fs::write(&file, "x").unwrap();
    let found = [
        page(A, "2026-12-01T10:00:00Z", &file),
        page(B, "2026-12-03T10:00:00Z", &file),
    ];
    let (tl, mut reg) = (a_then_b(), Registry::default());
    let jobs = plan(&found, &reg, &tl, "c").jobs;
    assert_eq!((jobs.len(), &jobs[0].update), (1, &None));
    assert_eq!(plan(&found, &reg, &tl, "b").jobs, vec![]);
    let jobs = plan(&found, &reg, &tl, "a").jobs;
    assert_eq!(jobs[0].update, Some((A.to_string(), None)));
    assert_eq!(jobs[0].page.url, B);
    reg.note(Copy {
        origin: A.into(),
        url: A.into(),
        account: "a".into(),
        at_ms: ms("2026-12-04T00:00:00Z"),
        page: Some(file.clone()),
        ..Default::default()
    });
    // Up to date now. Its session last used b's link: that is not a's.
    let p = plan(&found, &reg, &tl, "a");
    assert_eq!(p.jobs, vec![]);
    let l = &p.links[0];
    assert_eq!((l.last.as_str(), l.to.as_str(), l.others.len()), (B, A, 1));
    // Deleted there by the person, changed again since: it stays deleted.
    reg.copies[0].deleted = true;
    let later = page(B, "2026-12-05T10:00:00Z", &file);
    let p = plan(&[later], &reg, &tl, "a");
    assert_eq!((p.left[0].why, p.links.len()), (Why::Deleted, 0));
}

/// A session wrote another page over the first one, in the same file.
#[test]
fn a_page_whose_file_became_another_one_is_said() {
    let t = scratch("over");
    let file = t.0.join("page.html");
    std::fs::write(&file, "x").unwrap();
    let titled = |url: &str, at: &str, title: &str| Published {
        title: Some(title.into()),
        ..page(url, at, &file)
    };
    let found = [
        titled(A, "2026-12-01T10:00:00Z", "Plan"),
        titled(C, "2026-12-01T11:00:00Z", "Report"),
    ];
    let p = plan(&found, &Registry::default(), &a_then_b(), "b");
    let title = |t: &Option<String>| t.clone().unwrap();
    assert_eq!(p.jobs.len(), 1);
    assert_eq!(title(&p.jobs[0].page.title), "Report");
    assert_eq!(
        (title(&p.left[0].title).as_str(), p.left[0].why),
        ("Plan", Why::Gone)
    );
    // Its link is not another one of the page that is there now.
    assert_eq!(p.jobs[0].links, [C]);
}

#[test]
fn a_page_sent_whole_is_known_again_by_its_title() {
    let whole = |url: &str, at: &str, title: &str| Published {
        page: Some(Page::Html(format!("at {at}"))),
        title: Some(title.into()),
        conversation: "conv".into(),
        ..page(url, at, Path::new("/x"))
    };
    let (tl, reg) = (a_then_b(), Registry::default());
    let one = whole(A, "2026-12-01T10:00:00Z", "Plan");
    let again = whole(B, "2026-12-03T10:00:00Z", "Plan");
    let jobs = plan(&[one.clone(), again], &reg, &tl, "c").jobs;
    assert_eq!(jobs.len(), 1);
    assert_eq!(
        jobs[0].page.page,
        Some(Page::Html("at 2026-12-03T10:00:00Z".into()))
    );
    // Two pages of one account with the same title are two pages.
    let other = whole(B, "2026-12-01T11:00:00Z", "Plan");
    assert_eq!(plan(&[one, other], &reg, &tl, "c").jobs.len(), 2);
}

#[test]
fn every_change_of_account_counts_whoever_made_it() {
    let t = scratch("timeline");
    let mut p = Paths::from_env();
    p.state = t.0.clone();
    crate::observe::log(
        &p,
        "switch",
        json!({"from": "a", "to": "b", "reason": "manual"}),
    );
    // `bascule switch` with the service stopped, until 0.18.
    crate::observe::log(
        &p,
        "switch",
        json!({"manual": true, "report": {"from": "b", "to": "c"}}),
    );
    crate::observe::log(&p, "account.changed", json!({"from": "c", "to": "d"}));
    let tl = timeline(&p);
    let to: Vec<_> = tl.iter().map(|t| t.2.as_str()).collect();
    assert_eq!(to, ["b", "c", "d"]);
    let at = |t: i64| owner_at(&tl, t, "now");
    assert_eq!((at(0), at(i64::MAX)), ("a".into(), "d".into()));
    assert_eq!(owner_at(&vec![], 5, "now"), "now");
}

#[test]
fn a_list_that_cannot_be_read_is_set_aside() {
    let t = scratch("registry");
    let mut p = Paths::from_env();
    p.state = t.0.clone();
    // As 0.18 wrote it.
    let old = json!({"copies": [{"origin": A, "url": B, "account": "b", "at_ms": 5}]});
    std::fs::write(Registry::file(&p), old.to_string()).unwrap();
    let mut r = Registry::load(&p);
    assert_eq!((r.copies.len(), r.copies[0].page.clone()), (1, None));
    r.save(&p).unwrap();
    assert_eq!(Registry::load(&p).copies, r.copies);
    std::fs::write(Registry::file(&p), "{\"copies\": [{\"orig").unwrap();
    assert_eq!(Registry::load(&p).copies, vec![]);
    let kept = std::fs::read_to_string(t.0.join("artifacts.json.bad")).unwrap();
    assert!(kept.contains("orig"));
}

#[test]
fn what_may_pass_is_told_from_what_will_not() {
    let now = ms("2026-12-22T22:00:00Z");
    for s in [
        "deploy 429: {}",
        "deploy 503",
        "publish outcome unknown (deploy request failed: connect ECONNREFUSED 127.0.0.1:443)",
        "Artifacts need a claude.ai login. Run /login",
    ] {
        assert_eq!(passes(s, now), Some(0), "{s}");
    }
    let daily =
        "deploy 429: daily new-artifact limit for your plan reached — resets at UTC midnight";
    assert_eq!(passes(daily, now), Some(2 * 3_600_000 + 120_000));
    for s in [
        "deploy 413: too big",
        "deploy 403: not allowed",
        "it has no Artifact tool",
    ] {
        assert_eq!(passes(s, now), None, "{s}");
    }
}
