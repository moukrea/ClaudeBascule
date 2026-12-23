//! Pages published by Claude Code, with a stand-in for it that behaves as 2.1.347 and 2.1.352 do
//! (docs/internals.md « Artifacts after a switch »; the real one: tools/claude-lab).
#![cfg(unix)]

use bascule_core::artifacts::{
    artifact_id, publish, Answer, Edit, File, Job, Page, Published, Stopped, Why,
};
use bascule_core::paths::Paths;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// A scratch folder removed at the end of the test.
struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str) -> Tmp {
    let d = std::env::temp_dir().join(format!("bascule-pages-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Tmp(d)
}

const A: &str = "https://claude.ai/code/artifact/aaaaaaaa-0000-4000-8000-000000000000";
const B: &str = "https://claude.ai/code/artifact/bbbbbbbb-0000-4000-8000-000000000000";
const C: &str = "https://claude.ai/code/artifact/cccccccc-0000-4000-8000-000000000000";

fn page(url: &str, file: &Path) -> Published {
    Published {
        id: artifact_id(url).unwrap(),
        url: url.into(),
        page: Some(Page::File(file.into())),
        ..Default::default()
    }
}

/// Stands for Claude Code as seen with 2.1.347 and 2.1.352 (docs/internals.md): with no prompt, it
/// loads the module of `--plugin-dir`, whose calls of the Artifact tool it answers. FAKE says how.
const FAKE: &str = r#"#!/usr/bin/env python3
import json, os, sys, threading, time
a, how = sys.argv[1:], os.environ.get("FAKE", "")
# It ends as soon as its input is closed, whatever it was doing.
over = threading.Thread(target=lambda: (sys.stdin.read(), os._exit(0)), daemon=True)
with open(os.environ["FAKE_ARGS"], "w") as f: json.dump({"args": a, "cwd": os.getcwd(), "config": os.environ.get("CLAUDE_CONFIG_DIR"), "key": os.environ.get("ANTHROPIC_API_KEY")}, f)
if how == "option": sys.exit("error: unknown option '--strict-mcp-config'")
assert os.path.isfile("mod/hooks/register.js") and "--strict-mcp-config" in a and "-p" in a
over.start()
if how == "off":
    open("claude.log", "w").write("x [DEBUG] hooks module bascule-pages@inline not loaded: only managed plugins run\n"); over.join()
def say(name, value):
    with open(f"out/{name}.json", "w") as f: f.write(json.dumps(value))
say("started", {})
if how == "no_tool": say("done", {"no_tool": True}); over.join()
for i in json.load(open("jobs.json")):
    if os.path.exists("stop"): break
    job = json.load(open(f"in/{i}.json")); page = open(job["input"]["file_path"], "rb").read()
    if how == "slow": time.sleep(0.4)
    if b"refused" in page: say(i, {"error": "<tool_use_error>deploy 413: too big</tool_use_error>"})
    elif job["update"]: say(i, {"url": job["update"], "version": "v2"})
    else: say(i, {"url": "https://claude.ai/code/artifact/new-" + i, "version": "v1"})
if how == "dies": os._exit(3)
say("done", {})
over.join()
"#;

static ONE: Mutex<()> = Mutex::new(());

/// What the stand-in was started with, and what the run told of each page.
struct Ran {
    result: anyhow::Result<()>,
    args: Value,
    pages: Vec<(String, Option<String>, Answer)>,
}

fn paths_in(t: &Tmp) -> Paths {
    let mut p = Paths::from_env();
    p.home = t.0.join("home");
    p.state = t.0.join("state dir");
    p.files_only = true;
    p.claude_config = Some(t.0.join("main"));
    p
}

/// `stop` is asked with the number of pages told of so far.
fn run_with(t: &Tmp, how: &str, jobs: &[Job], stop: &dyn Fn(usize) -> bool, go_on: bool) -> Ran {
    use std::os::unix::fs::PermissionsExt;
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let bin = t.0.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let program = bin.join("claude");
    std::fs::write(&program, FAKE).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let old = std::env::var("PATH").unwrap_or_default();
    std::env::set_var("PATH", format!("{}:{old}", bin.display()));
    std::env::set_var("FAKE", how);
    std::env::set_var("FAKE_ARGS", t.0.join("args.json"));
    std::env::set_var("ANTHROPIC_API_KEY", "not-the-account");
    let pages = RefCell::new(vec![]);
    let told = || pages.borrow().len();
    let result = publish(
        &paths_in(t),
        jobs,
        &|| stop(told()),
        &mut |job, title, answer| {
            let page = (job.page.url.clone(), title, answer);
            pages.borrow_mut().push(page);
            go_on
        },
    );
    let pages = pages.into_inner();
    std::env::remove_var("ANTHROPIC_API_KEY");
    std::env::set_var("PATH", old);
    let args = std::fs::read_to_string(t.0.join("args.json")).unwrap_or_default();
    assert!(
        !t.0.join("state dir/republish").exists(),
        "the copies are gone"
    );
    Ran {
        result,
        args: serde_json::from_str(&args).unwrap_or_default(),
        pages,
    }
}

fn job(page: Published, update: Option<&str>) -> Job {
    Job {
        origin: page.url.clone(),
        from_url: page.url.clone(),
        conversations: vec![],
        links: vec![],
        update: update.map(|u| (u.to_string(), None)),
        page,
    }
}

#[test]
fn claude_code_publishes_each_page_with_no_prompt() {
    let t = scratch("run");
    std::fs::write(t.0.join("plan.html"), "<title>Plan</title>").unwrap();
    // Saved in Latin-1: the bytes go as they are.
    std::fs::write(t.0.join("old.html"), b"<title>R\xe9sum\xe9</title>").unwrap();
    std::fs::write(t.0.join("no.html"), "refused").unwrap();
    let jobs = [
        job(page(A, &t.0.join("plan.html")), None),
        job(page(B, &t.0.join("gone.html")), None),
        job(page(C, &t.0.join("no.html")), None),
        job(page(A, &t.0.join("old.html")), Some(B)),
    ];
    let r = run_with(&t, "", &jobs, &|_| false, true);
    assert!(r.result.is_ok(), "{:?}", r.result);
    // One page that cannot go stops no other.
    let there = |url: &str, version: &str| Answer::There {
        url: url.into(),
        version: Some(version.into()),
    };
    let refused = Answer::Left(Why::Refused, Some("deploy 413: too big".into()));
    let got: Vec<_> = r.pages.iter().map(|p| &p.2).collect();
    assert_eq!(
        got,
        [
            &Answer::Left(Why::Gone, None),
            &there("https://claude.ai/code/artifact/new-0", "v1"),
            &refused,
            &there(B, "v2"),
        ]
    );
    assert_eq!(r.pages[1].1.as_deref(), Some("Plan"));
    let args: Vec<_> = r.args["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    // No prompt, so no model; no setting of the user; words that need no quoting (cmd.exe).
    assert!(
        args.windows(2).any(|w| w == ["-p", "--input-format"]),
        "{args:?}"
    );
    assert!(
        args.windows(2)
            .any(|w| w == ["--setting-sources", "project"]),
        "{args:?}"
    );
    assert!(args.iter().all(|a| a
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-,._".contains(c))));
    assert_eq!(r.args["config"], json!(t.0.join("main")));
    assert_eq!(
        r.args["key"],
        Value::Null,
        "the account signed in, not a key"
    );
}

#[test]
fn a_page_goes_whole_with_the_changes_made_on_claude_ai() {
    let t = scratch("whole");
    std::fs::write(t.0.join("p.html"), "draft of the plan").unwrap();
    std::fs::write(t.0.join("a.css"), "b{}").unwrap();
    let edit = |old: &str, new: &str| Edit {
        path: None,
        old: old.into(),
        new: new.into(),
    };
    let mut p = page(A, &t.0.join("p.html"));
    p.title = Some("Plan".into());
    p.icon = Some("map".into());
    p.capabilities = Some(json!({"mcp": {}}));
    p.files.insert(
        "./css/a.css".into(),
        File {
            from: t.0.join("a.css"),
            content_type: Some("text/css".into()),
        },
    );
    // The second one the session also made in its file.
    p.edits = vec![edit("draft", "final"), edit("old words", "the plan")];
    let mut lost = page(B, &t.0.join("p.html"));
    lost.edits = vec![edit("not there", "x")];
    let stage = t.0.join("seen");
    let seen = Mutex::new(Value::Null);
    let look = |_: usize| {
        let dir = t.0.join("state dir/republish");
        let read = |f: &str| std::fs::read_to_string(dir.join(f)).ok();
        if let Some(j) = read("in/0.json").filter(|_| seen.lock().unwrap().is_null()) {
            let v: Value = serde_json::from_str(&j).unwrap_or_default();
            if let Some(f) = v["input"]["file_path"].as_str() {
                let _ = std::fs::copy(f, &stage);
                *seen.lock().unwrap() = v;
            }
        }
        false
    };
    let r = run_with(&t, "slow", &[job(p, None), job(lost, None)], &look, true);
    assert!(r.result.is_ok(), "{:?}", r.result);
    assert_eq!(
        r.pages[0].2,
        Answer::Left(Why::Changed, None),
        "the other page"
    );
    assert_eq!(
        std::fs::read_to_string(&stage).unwrap(),
        "final of the plan"
    );
    let v = seen.lock().unwrap().clone();
    let input = &v["input"];
    assert_eq!(
        (input["title"].as_str(), input["icon"].as_str()),
        (Some("Plan"), Some("map"))
    );
    assert_eq!(input["capabilities"], json!({"mcp": {}}));
    let css = &input["files"]["css/a.css"];
    assert_eq!(css["contentType"], "text/css");
    assert!(css["from"].as_str().unwrap().ends_with(".css"));
}

/// claude.ai wrote the name the call gave in the page: the copy has it too, and the person's file stays.
#[test]
fn a_copy_has_the_name_of_the_page() {
    let t = scratch("named");
    let file = t.0.join("p.html");
    std::fs::write(&file, "<title>In the page</title>").unwrap();
    let mut p = page(A, &file);
    p.title = Some("In the call".into());
    for (named, name) in [(true, "In the call"), (false, "In the page")] {
        p.named = named;
        let r = run_with(&t, "", &[job(p.clone(), None)], &|_| false, true);
        assert_eq!(r.pages[0].1.as_deref(), Some(name));
    }
    let kept = std::fs::read_to_string(&file).unwrap();
    assert_eq!(kept, "<title>In the page</title>");
}

#[test]
fn a_run_that_cannot_go_says_why() {
    let t = scratch("why");
    let file = t.0.join("p.html");
    std::fs::write(&file, "x").unwrap();
    let jobs = [job(page(A, &file), None)];
    for (how, why) in [
        ("no_tool", "no Artifact tool"),
        ("option", "unknown option '--strict-mcp-config'"),
        ("dies", "did not finish"),
    ] {
        let r = run_with(&t, how, &jobs, &|_| false, true);
        let said = format!("{:#}", r.result.unwrap_err());
        assert!(said.contains(why), "{how}: {said}");
    }
}

/// The account changes: no other page goes, and the one under way is told of, or it would be there twice.
#[test]
fn a_run_ends_with_the_page_it_is_at_when_the_account_changes() {
    let t = scratch("stop");
    let file = t.0.join("p.html");
    std::fs::write(&file, "x").unwrap();
    let one = || job(page(A, &file), None);
    let jobs = [one(), one(), one(), one(), one()];
    let r = run_with(&t, "slow", &jobs, &|told| told == 2, true);
    assert!(r.result.unwrap_err().is::<Stopped>());
    assert_eq!(r.pages.len(), 3);
    // Told so by the page itself: no other goes.
    let r = run_with(&t, "slow", &jobs, &|_| false, false);
    assert!(r.result.unwrap_err().is::<Stopped>());
    assert_eq!(r.pages.len(), 1);
}
