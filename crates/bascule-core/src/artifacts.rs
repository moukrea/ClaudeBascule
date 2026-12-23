//! The open sessions' artifacts follow a switch (setting `republish_artifacts`,
//! docs/internals.md): the pages those sessions published under another account are published
//! again under the new one, from their files on disk, so that account owns a copy. Claude Code
//! publishes them itself, headless with `CLAUDE_CODE_ARTIFACT=1` and its Read and Artifact tools
//! only: Claude Bascule calls no artifact API and sends no token anywhere.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

/// One page a session published, as its transcript shows it (the last publish of that link).
#[derive(Clone, Debug, PartialEq)]
pub struct Published {
    pub url: String,
    pub at_ms: i64,
    /// The page: its file, or its HTML when it was sent inline (`publish_version`).
    pub page: Option<PathBuf>,
    pub html: Option<String>,
    /// Supporting files: published path → file.
    pub files: Vec<(String, PathBuf)>,
    pub icon: Option<String>,
}

/// A claude.ai artifact link in a text (`/artifact/<id>` or `/code/artifact/<id>`).
pub fn find_url(text: &str) -> Option<String> {
    let start = text.find("https://claude.ai/")?;
    let rest = &text[start..];
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || "/:._-".contains(c)))
        .unwrap_or(rest.len());
    let url = rest[..end].trim_end_matches(['.', ':']);
    let id = url
        .strip_prefix("https://claude.ai/artifact/")
        .or_else(|| url.strip_prefix("https://claude.ai/code/artifact/"))?;
    (!id.is_empty() && !id.contains('/')).then(|| url.to_string())
}

fn result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(|x| x.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn timestamp(entry: &Value) -> i64 {
    entry
        .get("timestamp")
        .and_then(Value::as_str)
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .map(|t| t.timestamp_millis())
        .unwrap_or(0)
}

/// What a publish call names, its files resolved against the session's folder; None for what
/// cannot be published again from this computer (a file of another artifact, an upload...).
fn pending(name: &str, input: &Value, cwd: &Path, at_ms: i64) -> Option<Published> {
    let abs = |p: &str, base: &Path| {
        let p = PathBuf::from(p);
        if p.is_absolute() {
            p
        } else {
            base.join(p)
        }
    };
    let mut out = Published {
        url: String::new(),
        at_ms,
        page: None,
        html: None,
        files: vec![],
        icon: input
            .get("icon")
            .and_then(Value::as_str)
            .map(str::to_string),
    };
    match name {
        "Artifact" => {
            let action = input
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("publish");
            if action != "publish"
                || input.get("asset").and_then(Value::as_bool) == Some(true)
                || input.get("type_url").is_some()
            {
                return None;
            }
            let root = input
                .get("root")
                .and_then(Value::as_str)
                .map(|r| abs(r, cwd))
                .unwrap_or_else(|| cwd.to_path_buf());
            out.page = Some(abs(input.get("file_path")?.as_str()?, cwd));
            match input.get("files") {
                None | Some(Value::Null) => {}
                Some(Value::Object(m)) => {
                    for (served, src) in m {
                        let from = match src {
                            Value::String(s) => s.as_str(),
                            Value::Object(o) => o.get("from").and_then(Value::as_str)?,
                            _ => return None,
                        };
                        out.files.push((served.clone(), abs(from, &root)));
                    }
                }
                Some(Value::Array(a)) => {
                    for f in a {
                        let p = f.get("path").and_then(Value::as_str)?;
                        out.files.push((p.to_string(), abs(p, &root)));
                    }
                }
                Some(_) => return None,
            }
        }
        "mcp__claude-artifacts__publish_files" => {
            for f in input.get("files")?.as_array()? {
                let served = f.get("as").and_then(Value::as_str)?;
                let path = abs(f.get("path").and_then(Value::as_str)?, cwd);
                if served == "index.html" {
                    out.page = Some(path);
                } else {
                    out.files.push((served.to_string(), path));
                }
            }
            out.page.as_ref()?;
        }
        "mcp__claude-artifacts__publish_version" => {
            out.html = Some(input.get("content")?.as_str()?.to_string());
        }
        _ => return None,
    }
    Some(out)
}

/// The pages a transcript published, the last publish of each link, oldest first.
pub fn scan(transcript: &Path) -> Vec<Published> {
    let Ok(f) = std::fs::File::open(transcript) else {
        return vec![];
    };
    let mut calls: BTreeMap<String, Published> = BTreeMap::new();
    let mut found: Vec<Published> = vec![];
    for line in BufReader::new(f).lines().map_while(Result::ok) {
        if !line.contains("rtifact") {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let cwd = PathBuf::from(entry.get("cwd").and_then(Value::as_str).unwrap_or("/"));
        let blocks = entry
            .pointer("/message/content")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for b in blocks {
            match b.get("type").and_then(Value::as_str) {
                Some("tool_use") => {
                    let (Some(id), Some(name)) = (
                        b.get("id").and_then(Value::as_str),
                        b.get("name").and_then(Value::as_str),
                    ) else {
                        continue;
                    };
                    let input = b.get("input").cloned().unwrap_or(Value::Null);
                    if let Some(p) = pending(name, &input, &cwd, timestamp(&entry)) {
                        calls.insert(id.to_string(), p);
                    }
                }
                Some("tool_result") => {
                    let Some(mut p) = b
                        .get("tool_use_id")
                        .and_then(Value::as_str)
                        .and_then(|id| calls.remove(id))
                    else {
                        continue;
                    };
                    if b.get("is_error").and_then(Value::as_bool) == Some(true) {
                        continue;
                    }
                    let text = result_text(b.get("content").unwrap_or(&Value::Null));
                    let Some(url) = find_url(&text) else { continue };
                    p.url = url;
                    // An update names no icon: the page keeps the one it was first given.
                    if let Some(prev) = found.iter().position(|x| x.url == p.url) {
                        let prev = found.remove(prev);
                        p.icon = p.icon.or(prev.icon);
                    }
                    found.push(p);
                }
                _ => {}
            }
        }
    }
    found
}

/// A copy Claude Bascule published: `origin` is the first link of that page.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Copy {
    pub origin: String,
    pub url: String,
    pub account: String,
    pub at_ms: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Registry {
    #[serde(default)]
    pub copies: Vec<Copy>,
}

impl Registry {
    /// The list of the copies made. One that cannot be read is set aside, never written over
    /// (`kept::read`): it is the only trace of what was published where.
    pub fn load(paths: &crate::paths::Paths) -> Self {
        crate::kept::read(paths, &Self::file(paths)).unwrap_or_default()
    }

    pub fn file(paths: &crate::paths::Paths) -> PathBuf {
        paths.state.join("artifacts.json")
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        crate::store::atomic_write(path, &serde_json::to_value(self)?)
    }

    pub fn origin(&self, url: &str) -> String {
        self.copies
            .iter()
            .find(|c| c.url == url)
            .map(|c| c.origin.clone())
            .unwrap_or_else(|| url.to_string())
    }
}

/// Which account was active at each switch: (time, account), oldest first, from the event log.
pub fn timeline(paths: &crate::paths::Paths) -> Vec<(i64, Option<String>, String)> {
    let file = paths.log_file();
    let mut out = vec![];
    for f in [file.with_extension("jsonl.1"), file] {
        // A line cut in the middle of a character is no reason to lose the others.
        let Ok(bytes) = std::fs::read(&f) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        for line in text.lines().filter(|l| l.contains("\"switch\"")) {
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if v.get("kind").and_then(Value::as_str) != Some("switch") {
                continue;
            }
            let at = v
                .get("at")
                .and_then(Value::as_str)
                .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
                .map(|t| t.timestamp_millis());
            let to = v.pointer("/data/to").and_then(Value::as_str);
            if let (Some(at), Some(to)) = (at, to) {
                let from = v
                    .pointer("/data/from")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                out.push((at, from, to.to_string()));
            }
        }
    }
    out.sort_by_key(|x| x.0);
    out
}

/// The account active at `at_ms`: the one switched to last before, else the one the first later
/// switch left, else the account active now.
pub fn owner_at(timeline: &[(i64, Option<String>, String)], at_ms: i64, now: &str) -> String {
    if let Some((_, _, to)) = timeline.iter().rev().find(|(t, _, _)| *t <= at_ms) {
        return to.clone();
    }
    timeline
        .iter()
        .find(|(t, _, _)| *t > at_ms)
        .and_then(|(_, from, _)| from.clone())
        .unwrap_or_else(|| now.to_string())
}

/// A page to publish under the new account.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub origin: String,
    /// The link it had (under its owner, or Claude Bascule's last copy).
    pub from_url: String,
    pub page: Published,
}

/// The pages `to` lacks: for each page of the open sessions (by origin), the last version, unless
/// `to` owns it (the session published it under `to`) or already has a copy of it at least as
/// recent. Pages whose files are gone are left out.
pub fn plan(
    found: &[Published],
    registry: &Registry,
    timeline: &[(i64, Option<String>, String)],
    now_active: &str,
    to: &str,
) -> Vec<Job> {
    let mut latest: BTreeMap<String, &Published> = BTreeMap::new();
    for p in found {
        let o = registry.origin(&p.url);
        if latest.get(&o).is_none_or(|q| q.at_ms <= p.at_ms) {
            latest.insert(o, p);
        }
    }
    let mut jobs = vec![];
    for (origin, p) in latest {
        // A copy the session republished itself, or one of ours: who owns that link.
        let owner = registry
            .copies
            .iter()
            .find(|c| c.url == p.url)
            .map(|c| c.account.clone())
            .unwrap_or_else(|| owner_at(timeline, p.at_ms, now_active));
        if owner == to {
            continue;
        }
        let newest_copy = registry
            .copies
            .iter()
            .filter(|c| c.origin == origin)
            .max_by_key(|c| c.at_ms);
        if registry
            .copies
            .iter()
            .any(|c| c.origin == origin && c.account == to && c.at_ms >= p.at_ms)
        {
            continue;
        }
        let present = p.html.is_some()
            || (p.page.as_ref().is_some_and(|f| f.is_file())
                && p.files.iter().all(|(_, f)| f.is_file()));
        if !present {
            continue;
        }
        let from_url = newest_copy
            .filter(|c| c.at_ms > p.at_ms)
            .map(|c| c.url.clone())
            .unwrap_or_else(|| p.url.clone());
        jobs.push(Job {
            origin,
            from_url,
            page: p.clone(),
        });
    }
    jobs
}

/// A served path kept inside its folder (no root, no `..`).
fn safe_rel(p: &str) -> Option<PathBuf> {
    let p = Path::new(p);
    p.components()
        .all(|c| matches!(c, Component::Normal(_)))
        .then(|| p.to_path_buf())
}

/// The page's `<title>`, for the journal.
pub fn title_of(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let open = start + lower[start..].find('>')? + 1;
    let close = open + lower[open..].find("</title>")?;
    let t = html[open..close].trim();
    (!t.is_empty()).then(|| t.chars().take(80).collect())
}

/// One page published under the new account.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Done {
    pub origin: String,
    pub from_url: String,
    pub url: String,
    pub title: Option<String>,
}

/// The `Published ... at <link>` lines of a headless run's stream-json output, by file path.
pub fn parse_run(out: &str) -> BTreeMap<String, String> {
    let mut paths: BTreeMap<String, String> = BTreeMap::new();
    let mut done = BTreeMap::new();
    for line in out.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        for b in v
            .pointer("/message/content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            match b.get("type").and_then(Value::as_str) {
                Some("tool_use") if b.get("name").and_then(Value::as_str) == Some("Artifact") => {
                    if let (Some(id), Some(f)) = (
                        b.get("id").and_then(Value::as_str),
                        b.pointer("/input/file_path").and_then(Value::as_str),
                    ) {
                        paths.insert(id.to_string(), f.to_string());
                    }
                }
                Some("tool_result") => {
                    let Some(f) = b
                        .get("tool_use_id")
                        .and_then(Value::as_str)
                        .and_then(|id| paths.get(id))
                    else {
                        continue;
                    };
                    if b.get("is_error").and_then(Value::as_bool) == Some(true) {
                        continue;
                    }
                    let text = result_text(b.get("content").unwrap_or(&Value::Null));
                    if text.contains("Published ") {
                        if let Some(url) = find_url(&text) {
                            done.insert(f.clone(), url);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    done
}

/// Publish the jobs under the account Claude Code uses now: their files are copied into `stage`
/// (one folder per page), then one headless Claude Code run publishes each with its Artifact
/// tool. Returns the pages published (a page whose publish failed is left out).
pub fn republish(jobs: &[Job], stage: &Path, timeout: Duration) -> Result<Vec<Done>> {
    if jobs.is_empty() {
        return Ok(vec![]);
    }
    let _ = std::fs::remove_dir_all(stage);
    crate::store::private_dir(stage)?;
    let mut lines = vec![];
    let mut staged: Vec<(PathBuf, Option<String>)> = vec![];
    for (i, j) in jobs.iter().enumerate() {
        let dir = stage.join(format!("{}", i + 1));
        std::fs::create_dir_all(&dir)?;
        let html = match (&j.page.html, &j.page.page) {
            (Some(h), _) => h.clone(),
            (None, Some(f)) => {
                std::fs::read_to_string(f).with_context(|| format!("read {}", f.display()))?
            }
            (None, None) => bail!("a page without file"),
        };
        let name = j
            .page
            .page
            .as_ref()
            .and_then(|f| f.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "index.html".into());
        let page = dir.join(&name);
        std::fs::write(&page, &html)?;
        let mut files = serde_json::Map::new();
        for (served, src) in &j.page.files {
            let Some(rel) = safe_rel(served) else {
                bail!("a supporting file outside its folder: {served}");
            };
            let dest = dir.join("files").join(&rel);
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(src, &dest).with_context(|| format!("copy {}", src.display()))?;
            files.insert(served.clone(), json!(dest));
        }
        let mut call = json!({"file_path": page, "icon": j.page.icon.clone().unwrap_or_else(|| "page".into())});
        if !files.is_empty() {
            call["files"] = Value::Object(files);
        }
        lines.push(format!("{}. {}", i + 1, call));
        staged.push((page, title_of(&html)));
    }
    let prompt = format!(
        "Publish each page below as a new artifact with your Artifact tool: one publish call per page, \
         with exactly the arguments given (file_path, icon, and files when listed). These files were \
         written by the user's own sessions and are copies for this account; read each page file before \
         publishing it. Do not edit or write any file, do not open, pin or delete anything, and use no \
         other tool. When every page is published, reply DONE.\n\n{}",
        lines.join("\n")
    );
    let mut child = crate::platform::claude()
        .args([
            "-p",
            "--model",
            "sonnet",
            "--setting-sources",
            "project",
            "--allowedTools",
            "Read,Artifact",
            "--output-format",
            "stream-json",
            "--verbose",
            "--no-session-persistence",
        ])
        .env("CLAUDE_CODE_ARTIFACT", "1")
        .env("DISABLE_AUTOUPDATER", "1")
        .env_remove("CLAUDE_CONFIG_DIR")
        .current_dir(stage)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("run Claude Code")?;
    // On its standard input: its quotes and line breaks do not pass through npm's `claude.cmd`.
    if let Some(mut to) = child.stdin.take() {
        let _ = to.write_all(prompt.as_bytes());
    }
    let mut stdout = child.stdout.take().context("no output")?;
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stdout.read_to_string(&mut s);
        s
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break Some(st);
        }
        if Instant::now() > deadline {
            crate::platform::end(&mut child);
            break None;
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    let out = reader.join().unwrap_or_default();
    let urls = parse_run(&out);
    let _ = std::fs::remove_dir_all(stage);
    let done: Vec<Done> = jobs
        .iter()
        .zip(staged)
        .filter_map(|(j, (page, title))| {
            urls.get(page.to_string_lossy().as_ref()).map(|url| Done {
                origin: j.origin.clone(),
                from_url: j.from_url.clone(),
                url: url.clone(),
                title,
            })
        })
        .collect();
    if done.is_empty() {
        match status {
            None => bail!("Claude Code did not finish in {} s", timeout.as_secs()),
            Some(st) if !st.success() => bail!("Claude Code stopped ({st})"),
            _ => bail!("Claude Code published nothing"),
        }
    }
    Ok(done)
}

/// The open sessions' transcripts, by conversation id.
pub fn transcripts(claude_dir: &Path, conversations: &[String]) -> Vec<PathBuf> {
    let projects = claude_dir.join("projects");
    let Ok(dirs) = std::fs::read_dir(&projects) else {
        return vec![];
    };
    let dirs: Vec<PathBuf> = dirs.flatten().map(|d| d.path()).collect();
    conversations
        .iter()
        .filter(|c| {
            !c.is_empty()
                && c.chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
        })
        .filter_map(|c| {
            dirs.iter()
                .map(|d| d.join(format!("{c}.jsonl")))
                .find(|p| p.is_file())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn entry(at: &str, cwd: &str, content: Value) -> String {
        json!({"timestamp": at, "cwd": cwd, "message": {"content": content}}).to_string()
    }

    #[test]
    fn scans_publishes_and_plans_the_missing_copies() {
        let dir = std::env::temp_dir().join(format!("bascule-art-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("site/css")).unwrap();
        std::fs::write(dir.join("site/page.html"), "<title>Plan</title>hi").unwrap();
        std::fs::write(dir.join("site/css/a.css"), "b{}").unwrap();
        let cwd = dir.join("site");
        let cwd = cwd.to_str().unwrap();
        let t = dir.join("conv.jsonl");
        let lines = [
            entry(
                "2026-12-01T10:00:00Z",
                cwd,
                json!([{"type": "tool_use", "id": "u1", "name": "Artifact",
                "input": {"file_path": "page.html", "icon": "map", "files": {"css/a.css": "css/a.css"}}}]),
            ),
            entry(
                "2026-12-01T10:00:05Z",
                cwd,
                json!([{"type": "tool_result", "tool_use_id": "u1",
                "content": [{"type": "text", "text": "Published page.html at https://claude.ai/artifact/AAA (Version 1)"}]}]),
            ),
            // A failed publish and a read are not pages.
            entry(
                "2026-12-01T11:00:00Z",
                cwd,
                json!([{"type": "tool_use", "id": "u2", "name": "Artifact",
                "input": {"file_path": "gone.html"}}, {"type": "tool_use", "id": "u3", "name": "Artifact",
                "input": {"action": "read", "url": "https://claude.ai/artifact/ZZZ"}}]),
            ),
            entry(
                "2026-12-01T11:00:01Z",
                cwd,
                json!([{"type": "tool_result", "tool_use_id": "u2", "is_error": true,
                "content": "refused https://claude.ai/artifact/BBB"}, {"type": "tool_result", "tool_use_id": "u3",
                "content": "https://claude.ai/artifact/ZZZ"}]),
            ),
            // The same page again, later: one entry, the last one.
            entry(
                "2026-12-02T09:00:00Z",
                cwd,
                json!([{"type": "tool_use", "id": "u4", "name": "Artifact",
                "input": {"file_path": "page.html", "files": {"css/a.css": "css/a.css"}}}]),
            ),
            entry(
                "2026-12-02T09:00:02Z",
                cwd,
                json!([{"type": "tool_result", "tool_use_id": "u4",
                "content": "Published page.html at https://claude.ai/artifact/AAA (Version 2)"}]),
            ),
        ];
        std::fs::write(&t, lines.join("\n")).unwrap();
        let found = scan(&t);
        assert_eq!(found.len(), 1);
        let p = &found[0];
        assert_eq!(p.url, "https://claude.ai/artifact/AAA");
        assert_eq!(
            p.page.as_deref(),
            Some(dir.join("site/page.html").as_path())
        );
        assert_eq!(
            p.files,
            vec![("css/a.css".to_string(), dir.join("site/css/a.css"))]
        );
        assert_eq!(
            p.icon.as_deref(),
            Some("map"),
            "kept from the first publish"
        );

        // pro was active until a switch to max on 2026-12-03: the page belongs to pro.
        let tl = vec![(
            chrono::DateTime::parse_from_rfc3339("2026-12-03T00:00:00Z")
                .unwrap()
                .timestamp_millis(),
            Some("pro".to_string()),
            "max".to_string(),
        )];
        let mut reg = Registry::default();
        let jobs = plan(&found, &reg, &tl, "max", "max");
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].from_url, "https://claude.ai/artifact/AAA");
        assert!(
            plan(&found, &reg, &tl, "max", "pro").is_empty(),
            "pro owns it"
        );
        // Once max has its copy, nothing more for max; a third account still lacks it.
        reg.copies.push(Copy {
            origin: "https://claude.ai/artifact/AAA".into(),
            url: "https://claude.ai/artifact/CCC".into(),
            account: "max".into(),
            at_ms: p.at_ms + 1,
        });
        assert!(plan(&found, &reg, &tl, "max", "max").is_empty());
        let third = plan(&found, &reg, &tl, "max", "team");
        assert_eq!(third[0].from_url, "https://claude.ai/artifact/CCC");
        assert_eq!(third[0].origin, "https://claude.ai/artifact/AAA");
        // Files gone: nothing to publish.
        std::fs::remove_file(dir.join("site/css/a.css")).unwrap();
        assert!(plan(&found, &reg, &tl, "max", "team").is_empty());
        assert_eq!(title_of("<html><TITLE> Plan </TITLE>"), Some("Plan".into()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_the_links_of_a_headless_run() {
        let out = [
            json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "t1", "name": "Artifact", "input": {"file_path": "/s/1/page.html"}}]}}).to_string(),
            json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "t1", "content": "Published /s/1/page.html at https://claude.ai/artifact/NEW1 (Version 1)"}]}}).to_string(),
            json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "t2", "name": "Artifact", "input": {"file_path": "/s/2/b.html"}}]}}).to_string(),
            json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "t2", "is_error": true, "content": "denied"}]}}).to_string(),
        ]
        .join("\n");
        let m = parse_run(&out);
        assert_eq!(m.len(), 1);
        assert_eq!(m["/s/1/page.html"], "https://claude.ai/artifact/NEW1");
    }
}
