//! Pages published by Claude Code itself, with no model asked: `claude -p`, given no prompt, loads
//! Claude Bascule's publishing module (`mod/pages`), which hands each page to Claude Code's own
//! Artifact tool (`$.tool.call`) as the account signed in. What it costs the account is its artifact
//! requests, nothing of its usage (docs/internals.md « Artifacts after a switch »).

use super::{title_of, Edit, Job, Page, Published, Why};
use crate::claude_locks::is_held;
use crate::paths::Paths;
use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};
use std::fs::File as Disk;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

/// The publishing module, as in the repository. It reads `jobs.json` and `in/` in the run's folder,
/// and writes its answers in `out/`.
const FILES: &[(&str, &str)] = &[
    (
        ".claude-plugin/plugin.json",
        include_str!("../../../../mod/pages/.claude-plugin/plugin.json"),
    ),
    (
        "hooks/hooks.json",
        include_str!("../../../../mod/pages/hooks/hooks.json"),
    ),
    (
        "hooks/register.js",
        include_str!("../../../../mod/pages/hooks/register.js"),
    ),
];

/// What Claude Code takes for one page (its Artifact tool, 2.1.352).
const PAGE_MAX: u64 = 32 << 20;
const ALL_MAX: u64 = 64 << 20;
const FILES_MAX: usize = 255;

/// How long Claude Code may take to start, a page to go, the last one once the run is stopped, a token to
/// be renewed, and the run to end once its input is closed.
const START: Duration = Duration::from_secs(90);
const ONE_PAGE: Duration = Duration::from_secs(300);
const LAST_PAGE: Duration = Duration::from_millis(2500);
const RENEWAL: Duration = Duration::from_secs(30);
const END: Duration = Duration::from_secs(2);

/// What became of one page.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    There {
        url: String,
        version: Option<String>,
    },
    /// It stays behind (`Why`), with what Claude Code said when it said something.
    Left(Why, Option<String>),
}

/// What publishes jobs: `publish`, or a stand-in in the service's tests.
pub type Publisher = std::sync::Arc<
    dyn Fn(
            &Paths,
            &[Job],
            &dyn Fn() -> bool,
            &mut dyn FnMut(&Job, Option<String>, Answer) -> bool,
        ) -> Result<()>
        + Send
        + Sync,
>;

/// The run was ended from here: Claude Code moves to another account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stopped;

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the account changed meanwhile")
    }
}

impl std::error::Error for Stopped {}

/// The run's folder, with copies of the pages: gone however the run ends.
struct Stage(PathBuf);

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The run's program: ended with it.
struct Running<'a>(Child, &'a Paths);

impl Running<'_> {
    fn ended(&mut self) -> bool {
        !matches!(self.0.try_wait(), Ok(None))
    }

    fn wait(&mut self, most: Duration, until: impl Fn() -> bool) {
        let end = Instant::now() + most;
        while !self.ended() && !until() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        // Ended while Claude Code has the account's token renewed, it could lose the new one.
        let locks = self.1.main.renewal_locks();
        self.wait(RENEWAL, || !locks.iter().any(|(dir, g)| is_held(dir, *g)));
        // Its input closed, it ends by itself, even when what was started is a shell around it.
        drop(self.0.stdin.take());
        self.wait(END, || false);
        crate::platform::end(&mut self.0);
    }
}

/// A page's text with the changes made on claude.ai applied. A change whose old text is not there
/// once is one the file already has, or the page is no longer the one it was made on: None.
fn edited(mut text: String, edits: &[&Edit]) -> Option<String> {
    for e in edits {
        match text.matches(&e.old).count() {
            1 => text = text.replacen(&e.old, &e.new, 1),
            0 if !e.new.is_empty() && text.contains(&e.new) => {}
            _ => return None,
        }
    }
    Some(text)
}

/// Copy one file of a page into the run's folder, its edits applied; returns its size.
fn copied(from: &Path, to: &Path, edits: &[&Edit]) -> Result<u64, Why> {
    if edits.is_empty() {
        return std::fs::copy(from, to).map_err(|_| Why::Gone);
    }
    let text = std::fs::read_to_string(from).map_err(|_| Why::Gone)?;
    let text = edited(text, edits).ok_or(Why::Changed)?;
    std::fs::write(to, &text).map_err(|_| Why::Gone)?;
    Ok(text.len() as u64)
}

/// The start of a page, where its `<title>` is.
fn head(file: &Path) -> String {
    use std::io::Read;
    let mut buf = vec![];
    if let Ok(f) = Disk::open(file) {
        let _ = f.take(8192).read_to_end(&mut buf);
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// Give a page another `<title>`, as claude.ai does with the name it was given: Claude Code's own tool goes
/// by the file's. The rest of the file stays as it is, whatever its encoding.
pub(super) fn retitle(file: &Path, title: &str) -> std::io::Result<()> {
    let page = std::fs::read(file)?;
    let lower = page.to_ascii_lowercase();
    let find = |what: &[u8], from: usize| {
        let at = lower[from..].windows(what.len()).position(|w| w == what);
        at.map(|i| from + i)
    };
    let place = find(b"<title", 0)
        .and_then(|i| find(b">", i))
        .and_then(|i| Some((i + 1, find(b"</title>", i)?)));
    let Some((start, end)) = place else {
        return Ok(());
    };
    let plain = |c: char| c.is_ascii() && !"&<>".contains(c);
    let text: String = title.chars().fold(String::new(), |mut t, c| {
        match plain(c) {
            true => t.push(c),
            false => t.push_str(&format!("&#{};", c as u32)),
        }
        t
    });
    std::fs::write(
        file,
        [&page[..start], text.as_bytes(), &page[end..]].concat(),
    )
}

/// Put one page in the run's folder: what to give the Artifact tool for it, and its title.
fn staged(job: &Job, dir: &Path) -> Result<(Value, Option<String>), (Why, Option<String>)> {
    let p: &Published = &job.page;
    let too_big = || (Why::Refused, Some("too big for one page".to_string()));
    if p.files.len() > FILES_MAX {
        return Err(too_big());
    }
    let of = |served: Option<&str>| -> Vec<&Edit> {
        p.edits
            .iter()
            .filter(|e| e.path.as_deref() == served)
            .collect()
    };
    let gone = |_: std::io::Error| (Why::Gone, None);
    std::fs::create_dir_all(dir).map_err(gone)?;
    let page = match &p.page {
        Some(Page::File(from)) => {
            // Its name is its title when it has no other.
            let to = dir.join(from.file_name().unwrap_or("page.html".as_ref()));
            if std::fs::metadata(from).map_err(gone)?.len() > PAGE_MAX {
                return Err(too_big());
            }
            copied(from, &to, &of(None)).map_err(|w| (w, None))?;
            to
        }
        Some(Page::Html(html)) => {
            let text = edited(html.clone(), &of(None)).ok_or((Why::Changed, None))?;
            let to = dir.join("page.html");
            std::fs::write(&to, text).map_err(gone)?;
            to
        }
        None => return Err((Why::Parts, None)),
    };
    let mut files = Map::new();
    let mut all = std::fs::metadata(&page).map_err(gone)?.len();
    let folder = dir.join("files");
    if !p.files.is_empty() {
        std::fs::create_dir_all(&folder).map_err(gone)?;
    }
    for (i, (served, f)) in p.files.iter().enumerate() {
        all += std::fs::metadata(&f.from).map_err(gone)?.len();
        if all > ALL_MAX {
            return Err(too_big());
        }
        let mut name = i.to_string();
        if let Some(e) = f.from.extension() {
            name = format!("{name}.{}", e.to_string_lossy());
        }
        let to = folder.join(name);
        copied(&f.from, &to, &of(Some(served))).map_err(|w| (w, None))?;
        let source = match &f.content_type {
            Some(t) => json!({"from": to, "contentType": t}),
            None => json!(to),
        };
        files.insert(served.trim_start_matches("./").to_string(), source);
    }
    let mut title = title_of(&head(&page));
    if let (Some(name), Some(other)) = (&p.title, &title) {
        if p.named && name != other {
            retitle(&page, name).map_err(gone)?;
            title = Some(name.clone());
        }
    }
    let mut input = json!({"file_path": page});
    let mut set = |key: &str, value: Option<Value>| {
        if let Some(v) = value {
            input[key] = v;
        }
    };
    set(
        "title",
        p.title.clone().filter(|_| title.is_none()).map(Value::from),
    );
    set("description", p.description.clone().map(Value::from));
    set("contract", p.contract.clone().map(Value::from));
    let declared = p.capabilities.clone();
    set(
        "capabilities",
        declared.filter(|c| c.as_object().is_some_and(|m| !m.is_empty())),
    );
    set("files", (!files.is_empty()).then_some(Value::Object(files)));
    // A page keeps the icon it was first given.
    if job.update.is_none() {
        let icon = p.icon.clone().unwrap_or_else(|| "page".into());
        set("icon", Some(Value::from(icon)));
    }
    Ok((input, title.or_else(|| p.title.clone())))
}

/// What a program or the tool said, in one short line and without its tags.
pub(super) fn short(said: &str) -> String {
    let mut text = said.to_string();
    for tag in ["<tool_use_error>", "</tool_use_error>"] {
        text = text.replace(tag, "");
    }
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let line = line.strip_prefix("Error: ").unwrap_or(&line);
    if line.chars().count() <= 300 {
        return line.to_string();
    }
    line.chars().take(299).chain(['…']).collect()
}

fn answer(v: &Value) -> Answer {
    let said = v.get("error").and_then(Value::as_str).map(short);
    if let Some(url) = v.get("url").and_then(Value::as_str) {
        let version = v.get("version").and_then(Value::as_str);
        return Answer::There {
            url: url.to_string(),
            version: version.map(str::to_string),
        };
    }
    if v.get("gone").and_then(Value::as_bool) == Some(true) {
        return Answer::Left(Why::Deleted, said);
    }
    if v.get("changed").and_then(Value::as_bool) == Some(true) {
        return Answer::Left(Why::Changed, said);
    }
    if v.get("shared").and_then(Value::as_bool) == Some(true) {
        return Answer::Left(Why::Shared, said);
    }
    Answer::Left(Why::Refused, said.or_else(|| Some("no answer".into())))
}

/// `claude -p` with the publishing module and nothing else: no prompt, none of the user's settings,
/// servers or add-ons, no session kept. `--strict-mcp-config` keeps Claude Code's own Artifact tool,
/// which its claude-artifacts connector otherwise replaces once connected.
fn command(paths: &Paths, stage: &Path) -> Result<std::process::Command> {
    // On its own: a service that restarts closes its input, which ends it, and nothing else does.
    let mut c = crate::platform::claude_apart();
    c.args([
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--plugin-dir",
        "mod",
        "--setting-sources",
        "project",
        "--strict-mcp-config",
        "--tools",
        "Read,Artifact",
        "--no-session-persistence",
        "--debug-file",
        "claude.log",
    ])
    // Relative names above, so that nothing needs quoting: they are in this folder, the only one
    // the tool may read.
    .current_dir(stage)
    .env("CLAUDE_CODE_ARTIFACT", "1")
    .env("DISABLE_AUTOUPDATER", "1")
    // The account Claude Code is signed in with, whatever the service was started with.
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Disk::create(stage.join("claude.err")).context("write in the state folder")?);
    for k in [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_USE_VERTEX",
        "CLAUDE_CODE_USE_FOUNDRY",
        "CLAUDE_CODE_SIMPLE",
        "CLAUDE_SECURESTORAGE_CONFIG_DIR",
    ] {
        c.env_remove(k);
    }
    match &paths.claude_config {
        Some(dir) => c.env("CLAUDE_CONFIG_DIR", dir),
        None => c.env_remove("CLAUDE_CONFIG_DIR"),
    };
    if paths.files_only {
        c.env("HOME", &paths.home).env("USERPROFILE", &paths.home);
    }
    Ok(c)
}

/// Why the module did not start: what Claude Code wrote about it.
fn trouble(stage: &Path) -> String {
    let read = |name: &str| {
        let bytes = std::fs::read(stage.join(name)).unwrap_or_default();
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let log = read("claude.log");
    let ours = log.lines().find_map(|l| {
        let l = l.split_once("bascule-pages")?.1;
        (l.contains("not loaded") || l.contains("failed to load") || l.contains("did not load"))
            .then(|| l.split_once(": ").map_or(l, |(_, why)| why))
    });
    if let Some(why) = ours {
        return format!(
            "Claude Code did not load the publishing module: {}",
            short(why)
        );
    }
    let err = read("claude.err");
    match err.lines().find(|l| !l.trim().is_empty()) {
        Some(l) => format!("Claude Code stopped: {}", short(l)),
        None => "Claude Code did not start its session in time".into(),
    }
}

/// Publish the jobs as the account Claude Code uses now, one after the other. `each` is told what
/// became of a page as soon as it is known, with its title, and says whether to go on; `stop` is
/// asked several times a second. An error is about the run itself: the pages not told of are where
/// they were.
pub fn publish(
    paths: &Paths,
    jobs: &[Job],
    stop: &dyn Fn() -> bool,
    each: &mut dyn FnMut(&Job, Option<String>, Answer) -> bool,
) -> Result<()> {
    let stage = Stage(paths.state.join("republish"));
    let dir = &stage.0;
    let _ = std::fs::remove_dir_all(dir);
    crate::store::private_dir(dir)?;
    for folder in ["in", "out"] {
        std::fs::create_dir_all(dir.join(folder))?;
    }
    let mut waiting: Vec<(usize, Option<String>)> = vec![];
    for (i, job) in jobs.iter().enumerate() {
        match staged(job, &dir.join("pages").join(i.to_string())) {
            Ok((input, title)) => {
                let (update, version) = job.update.clone().unzip();
                // Only two ids of a version can be told apart.
                let version = version.flatten().filter(|v| v.len() == 36);
                let call = json!({"input": input, "update": update, "version": version});
                std::fs::write(dir.join(format!("in/{i}.json")), call.to_string())?;
                waiting.push((i, title));
            }
            Err((why, said)) => {
                if !each(job, None, Answer::Left(why, said)) {
                    bail!(Stopped);
                }
            }
        }
    }
    if waiting.is_empty() {
        return Ok(());
    }
    let names: Vec<String> = waiting.iter().map(|(i, _)| i.to_string()).collect();
    std::fs::write(dir.join("jobs.json"), json!(names).to_string())?;
    for (name, text) in FILES {
        let to = dir.join("mod").join(name);
        std::fs::create_dir_all(to.parent().context("no folder")?)?;
        std::fs::write(to, text)?;
    }
    let child = command(paths, dir)?.spawn().context("run Claude Code")?;
    let mut run = Running(child, paths);
    // An answer is whole once it can be parsed.
    let said = |name: &str| -> Option<Value> {
        let text = std::fs::read(dir.join(format!("out/{name}.json"))).ok()?;
        serde_json::from_slice(&text).ok()
    };
    // The answers there are now, in order; false once `each` wants no more.
    let mut tell = || {
        while let Some((i, title)) = waiting.first().cloned() {
            let Some(v) = said(&i.to_string()) else { break };
            waiting.remove(0);
            if !each(&jobs[i], title, answer(&v)) {
                return (waiting.len(), false);
            }
        }
        (waiting.len(), true)
    };
    let (mut started, mut left) = (false, names.len());
    let mut last = Instant::now();
    loop {
        // Looked at before the answers: what it wrote before it ended is there.
        let (ended, done) = (run.ended(), said("done"));
        let (now, go_on) = tell();
        if !go_on {
            bail!(Stopped);
        }
        if stop() {
            // No other page goes. The one under way is there too, soon: cut, it would be published once more
            // at the account's next turn.
            let _ = std::fs::write(dir.join("stop"), "");
            run.wait(LAST_PAGE, || said("done").is_some());
            tell();
            bail!(Stopped);
        }
        if let Some(d) = done {
            if d.get("no_tool").and_then(Value::as_bool) == Some(true) {
                bail!("this version of Claude Code has no Artifact tool");
            }
            return Ok(());
        }
        let begins = !started && said("started").is_some();
        if begins || now < left {
            last = Instant::now();
        }
        (started, left) = (started || begins, now);
        if ended || last.elapsed() > if started { ONE_PAGE } else { START } {
            if !started {
                bail!(trouble(dir));
            }
            bail!("Claude Code did not finish the pages");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
