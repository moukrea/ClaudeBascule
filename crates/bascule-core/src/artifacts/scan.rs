//! What the open sessions published, read in their transcripts: each page as its artifact holds it
//! now, put together from every publish, edit and deletion the session made.

use super::{artifact_id, find_url};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

/// A page a session published.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Published {
    /// The artifact's id (`artifact_id`), and its link as Claude Code gave it.
    pub id: String,
    pub url: String,
    /// The conversation that published it.
    pub conversation: String,
    /// When it was first published there, and last changed.
    pub first_ms: i64,
    pub at_ms: i64,
    /// The version the last change left, when the answer named it.
    pub version: Option<String>,
    /// None: the transcript only has changes to a page it never shows whole.
    pub page: Option<Page>,
    /// Supporting files: published path → file.
    pub files: BTreeMap<String, File>,
    pub icon: Option<String>,
    pub title: Option<String>,
    /// That title is the artifact's, whatever its file says: the connector's server writes it in the
    /// page. Claude Code's own tool goes by the file's `<title>`.
    pub named: bool,
    pub description: Option<String>,
    pub capabilities: Option<Value>,
    pub contract: Option<String>,
    /// Changes made on claude.ai, through the connector: the files on disk may not have them.
    pub edits: Vec<Edit>,
    /// It holds what is not on this computer.
    pub apart: Option<Apart>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Page {
    File(PathBuf),
    /// Sent whole in the call (`publish_version`).
    Html(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct File {
    pub from: PathBuf,
    pub content_type: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Edit {
    /// The supporting file it changes; None: the page itself.
    pub path: Option<String>,
    pub old: String,
    pub new: String,
}

/// Why a page cannot be made again from this computer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Apart {
    /// Made from an Artifact type (slides, a design, a document): its content is on claude.ai.
    Type,
    /// It keeps data on claude.ai (a database, uploads).
    Data,
    /// Some of its files were copied there from another artifact.
    Files,
}

/// A call of one of the tools that change an artifact, waiting for its answer.
struct Call {
    name: String,
    input: Value,
    cwd: PathBuf,
}

/// A connector's tool name, without its server: `mcp__claude-artifacts__publish_files`.
fn connector_tool(name: &str) -> Option<&str> {
    let (server, tool) = name.strip_prefix("mcp__")?.split_once("__")?;
    server.to_lowercase().contains("artifacts").then_some(tool)
}

fn text_of(content: &Value) -> String {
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

fn string(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn under(p: &str, base: &Path) -> PathBuf {
    let p = Path::new(p);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    }
}

/// Which artifact an answer is about: its id, its link and the version it left.
fn answered(input: &Value, text: &str) -> Option<(String, String, Option<String>)> {
    // The connector answers a JSON object, a notice may come before it; the built-in tool a sentence.
    let json = text.find('{').and_then(|i| {
        serde_json::Deserializer::from_str(&text[i..])
            .into_iter::<Value>()
            .next()?
            .ok()
    });
    let slug = json
        .as_ref()
        .and_then(|j| string(j, "slug"))
        .or_else(|| string(input, "slug"));
    let url = json
        .as_ref()
        .and_then(|j| string(j, "url"))
        .and_then(|u| find_url(&u))
        .or_else(|| find_url(text))
        .or_else(|| string(input, "url").and_then(|u| find_url(&u)));
    let id = slug.as_deref().or(url.as_deref()).and_then(artifact_id)?;
    let url = url.unwrap_or_else(|| format!("https://claude.ai/code/artifact/{id}"));
    let version = json
        .as_ref()
        .and_then(|j| string(j, "version"))
        .or_else(|| {
            let v = text.split_once("(version ")?.1.split_once(')')?.0;
            (!v.is_empty() && !v.contains(char::is_whitespace)).then(|| v.to_string())
        });
    Some((id, url, version))
}

/// What a call changes in its artifact.
#[derive(Default)]
struct Change {
    page: Option<Page>,
    /// Published path → file, None for one it takes away.
    files: Vec<(String, Option<File>)>,
    /// The files named become the whole artifact.
    replaces: bool,
    capabilities: Option<Value>,
    edits: Vec<Edit>,
    apart: Option<Apart>,
}

fn builtin(input: &Value, cwd: &Path) -> Option<Change> {
    match input.get("action").and_then(Value::as_str) {
        None | Some("publish") => {}
        Some("write_db") => {
            return Some(Change {
                apart: Some(Apart::Data),
                ..Default::default()
            })
        }
        Some(_) => return None,
    }
    if input.get("asset").and_then(Value::as_bool) == Some(true) {
        return Some(Change {
            apart: Some(Apart::Data),
            ..Default::default()
        });
    }
    let mut c = Change {
        capabilities: input.get("capabilities").filter(|c| c.is_object()).cloned(),
        apart: input.get("type_url").map(|_| Apart::Type),
        page: string(input, "file_path").map(|f| Page::File(under(&f, cwd))),
        ..Default::default()
    };
    let root = string(input, "root").map_or_else(|| cwd.to_path_buf(), |r| under(&r, cwd));
    match input.get("files") {
        Some(Value::Object(m)) => {
            for (served, src) in m {
                let file = match src {
                    Value::String(s) => Some(File {
                        from: under(s, &root),
                        content_type: None,
                    }),
                    Value::Object(_) => Some(File {
                        from: under(&string(src, "from")?, &root),
                        content_type: string(src, "contentType"),
                    }),
                    _ => None,
                };
                c.files.push((served.clone(), file));
            }
        }
        Some(Value::Array(a)) => {
            for f in a {
                let p = string(f, "path")?;
                let file = File {
                    from: under(&p, &root),
                    content_type: string(f, "contentType"),
                };
                c.files.push((p, Some(file)));
            }
        }
        _ => {}
    }
    Some(c)
}

fn connector(tool: &str, input: &Value, cwd: &Path) -> Option<Change> {
    let mut c = Change::default();
    match tool {
        "publish_files" => {
            c.replaces = input.get("mode").and_then(Value::as_str) == Some("replace");
            for f in input.get("files")?.as_array()? {
                let (served, path) = (string(f, "as")?, string(f, "path"));
                let from = path.map(|p| under(&p, cwd));
                match from {
                    Some(p) if served == "index.html" => c.page = Some(Page::File(p)),
                    Some(from) => c.files.push((
                        served,
                        Some(File {
                            from,
                            content_type: None,
                        }),
                    )),
                    // Sent from somewhere else than a file of this computer.
                    None => c.apart = Some(Apart::Files),
                }
            }
            for gone in input
                .get("remove")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                c.files.push((gone.to_string(), None));
            }
        }
        "publish_version" => c.page = Some(Page::Html(string(input, "content")?)),
        "edit_version" => {
            let path = string(input, "path").filter(|p| p != "index.html");
            for e in input.get("edits")?.as_array()? {
                c.edits.push(Edit {
                    path: path.clone(),
                    old: string(e, "old_text")?,
                    new: e.get("new_text")?.as_str()?.to_string(),
                });
            }
        }
        "declare_capabilities" => {
            c.capabilities = Some(input.get("capabilities").filter(|c| c.is_object())?.clone())
        }
        "create_from_type" => c.apart = Some(Apart::Type),
        "copy_file" => c.apart = Some(Apart::Files),
        "upload_asset" | "copy_asset" | "db_write" | "db_write_files" | "db_str_replace" => {
            c.apart = Some(Apart::Data)
        }
        _ => return None,
    }
    Some(c)
}

fn deletes(call: &Call) -> bool {
    match connector_tool(&call.name) {
        Some(tool) => tool == "delete_artifact",
        None => call.input.get("action").and_then(Value::as_str) == Some("delete"),
    }
}

/// Apply a call that succeeded to the pages known so far. It counts from its answer (`at_ms`): the person may
/// have allowed it long after it was asked, under another account.
fn apply(found: &mut Vec<Published>, call: Call, at_ms: i64, text: &str, conversation: &str) {
    let Some((id, url, version)) = answered(&call.input, text) else {
        return;
    };
    let before = found.iter().position(|p| p.id == id);
    if deletes(&call) {
        if let Some(i) = before {
            found.remove(i);
        }
        return;
    }
    let change = match connector_tool(&call.name) {
        Some(tool) => connector(tool, &call.input, &call.cwd),
        None => builtin(&call.input, &call.cwd),
    };
    let Some(change) = change else { return };
    let mut p = match before {
        Some(i) => found.remove(i),
        None => Published {
            id,
            conversation: conversation.to_string(),
            first_ms: at_ms,
            ..Default::default()
        },
    };
    (p.url, p.at_ms) = (url, at_ms);
    p.version = version;
    if change.replaces {
        p.files.clear();
        p.edits.clear();
    }
    if change.page.is_some() {
        p.page = change.page;
        p.edits.retain(|e| e.path.is_some());
    }
    for (served, file) in change.files {
        p.edits.retain(|e| e.path.as_deref() != Some(&*served));
        match file {
            Some(f) => p.files.insert(served, f),
            None => p.files.remove(&served),
        };
    }
    p.edits.extend(change.edits);
    // An update that does not name these keeps them.
    p.icon = string(&call.input, "icon").or(p.icon);
    let title = string(&call.input, "title");
    let own = connector_tool(&call.name).is_none();
    // The server keeps the name it was given; Claude Code's own tool sends the file's with each publish.
    p.named = !own && (p.named || title.is_some());
    p.title = title.or(p.title);
    p.description = string(&call.input, "description").or(p.description);
    p.contract = string(&call.input, "contract").or(p.contract);
    p.capabilities = change.capabilities.or(p.capabilities);
    p.apart = p.apart.or(change.apart);
    let keeps_data = |c: &Value| c.get("db").is_some() || c.get("assets").is_some();
    if p.capabilities.as_ref().is_some_and(keeps_data) {
        p.apart = p.apart.or(Some(Apart::Data));
    }
    found.push(p);
}

/// The pages a transcript published, the one changed last at the end. A page the session had
/// deleted is not among them.
pub fn scan(transcript: &Path) -> Vec<Published> {
    let Ok(f) = std::fs::File::open(transcript) else {
        return vec![];
    };
    // An agent's transcript is in the folder of the conversation that started it.
    let agents = transcript.parent().filter(|p| p.ends_with("subagents"));
    let of = agents.and_then(Path::parent).or(Some(transcript));
    let conversation = of
        .and_then(Path::file_stem)
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut calls: HashMap<String, Call> = HashMap::new();
    let mut found: Vec<Published> = vec![];
    for line in BufReader::new(f).lines().map_while(Result::ok) {
        // Long lines, few of which matter: a call of these tools, or the answer one waits for.
        if !line.contains("rtifact") && !calls.keys().any(|id| line.contains(id.as_str())) {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let cwd = string(&entry, "cwd").unwrap_or_else(|| "/".into());
        for b in entry
            .pointer("/message/content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            match b.get("type").and_then(Value::as_str) {
                Some("tool_use") => {
                    let (Some(id), Some(name)) = (string(b, "id"), string(b, "name")) else {
                        continue;
                    };
                    if name == "Artifact" || connector_tool(&name).is_some() {
                        let call = Call {
                            name,
                            input: b.get("input").cloned().unwrap_or(Value::Null),
                            cwd: PathBuf::from(&cwd),
                        };
                        calls.insert(id, call);
                    }
                }
                Some("tool_result") => {
                    let Some(call) = string(b, "tool_use_id").and_then(|id| calls.remove(&id))
                    else {
                        continue;
                    };
                    if b.get("is_error").and_then(Value::as_bool) != Some(true) {
                        let text = text_of(b.get("content").unwrap_or(&Value::Null));
                        apply(&mut found, call, timestamp(&entry), &text, &conversation);
                    }
                }
                _ => {}
            }
        }
    }
    found
}

/// The folders Claude Code keeps its conversations in, one per folder it was started from.
fn projects(claude_dir: &Path) -> Vec<PathBuf> {
    let all = std::fs::read_dir(claude_dir.join("projects"));
    let all = all.into_iter().flatten().flatten();
    all.map(|d| d.path()).collect()
}

/// The file of this conversation in one of them: the last one written to, when it went on from another folder
/// and left one behind.
fn file_of(projects: &[PathBuf], conversation: &str) -> Option<PathBuf> {
    let plain = |ch: char| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_';
    if conversation.is_empty() || !conversation.chars().all(plain) {
        return None;
    }
    let files = projects.iter().filter_map(|p| {
        let file = p.join(format!("{conversation}.jsonl"));
        let m = std::fs::metadata(&file).ok().filter(|m| m.is_file())?;
        Some((m.modified().ok(), file))
    });
    files.max_by_key(|(at, _)| *at).map(|(_, file)| file)
}

/// The transcript of this conversation, without those of its agents: they say nothing of its end.
pub fn transcript(claude_dir: &Path, conversation: &str) -> Option<PathBuf> {
    file_of(&projects(claude_dir), conversation)
}

/// The transcripts of these conversations, and of the agents they started.
pub fn transcripts(claude_dir: &Path, conversations: &[String]) -> Vec<PathBuf> {
    let projects = projects(claude_dir);
    let mut out = vec![];
    for main in conversations.iter().filter_map(|c| file_of(&projects, c)) {
        let agents = std::fs::read_dir(main.with_extension("").join("subagents"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|f| f.path())
            .filter(|p| p.extension().is_some_and(|e| e == "jsonl"));
        out.extend(agents);
        out.push(main);
    }
    out
}
