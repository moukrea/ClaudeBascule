//! The open sessions' pages (artifacts) follow a switch (setting `republish_artifacts`,
//! docs/internals.md « Artifacts after a switch »). A page belongs to the account that published it:
//! after a switch, those the open sessions published are published again under the new account, from
//! their files on this computer, by Claude Code itself (`run.rs`): Claude Bascule calls no artifact
//! API and sends no token anywhere, and no model is asked anything.
//!
//! `scan.rs` reads what the sessions published, `plan` says what an account lacks, `Registry` keeps
//! which link each account has for a page: one per page and account, updated rather than made again.

mod run;
mod scan;
#[cfg(test)]
mod tests;

pub use run::{publish, Answer, Publisher, Stopped};
pub use scan::{scan, transcript, transcripts, Apart, Edit, File, Page, Published};

use crate::paths::Paths;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

// ---- links -------------------------------------------------------------------------------------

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

/// The artifact a link or a slug names. The same one has two spellings: its uuid, and that uuid in
/// base 58, 22 characters (Claude Code 2.1.352 reads one as the other). Anything else is taken as is.
pub fn artifact_id(link: &str) -> Option<String> {
    let last = link.rsplit('/').next().filter(|s| !s.is_empty())?;
    if last.len() == 22 {
        const DIGITS: &str = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
        let n = last.chars().try_fold(0u128, |n, c| {
            n.checked_mul(58)?.checked_add(DIGITS.find(c)? as u128)
        });
        if let Some(n) = n {
            let h = format!("{n:032x}");
            return Some(format!(
                "{}-{}-{}-{}-{}",
                &h[..8],
                &h[8..12],
                &h[12..16],
                &h[16..20],
                &h[20..]
            ));
        }
    }
    let uuid = last.len() == 36 && last.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    Some(if uuid {
        last.to_ascii_lowercase()
    } else {
        last.to_string()
    })
}

/// The page's `<title>`.
pub fn title_of(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let open = start + lower[start..].find('>')? + 1;
    let close = open + lower[open..].find("</title>")?;
    let t = html[open..close].trim();
    (!t.is_empty()).then(|| t.chars().take(80).collect())
}

// ---- what was published where ------------------------------------------------------------------

/// The link an account has for a page, made by Claude Bascule.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Copy {
    /// The page's first link.
    pub origin: String,
    pub url: String,
    pub account: String,
    /// When its content was read for the last time.
    pub at_ms: i64,
    /// The page's file, by which it is known again whatever its links.
    pub page: Option<PathBuf>,
    pub version: Option<String>,
    /// The person had it deleted on claude.ai: it does not come back.
    pub deleted: bool,
}

/// What an account still lacks after a switch (`daemon/artifacts.rs`): kept on disk, so that a
/// service that restarts goes on with it.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Owed {
    pub from: Option<String>,
    pub to: String,
    /// Runs made for it, and when the next one goes.
    pub tries: u32,
    pub next_ms: i64,
    /// The pages there since the switch, and those that stay behind.
    pub done: Vec<Done>,
    pub left: Vec<Left>,
    /// Asked by hand (`bascule artifacts --publish`), whatever the setting says.
    pub by_hand: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Registry {
    pub copies: Vec<Copy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owed: Option<Owed>,
    /// The account Claude Code was last seen on: another one there at the next start changed while
    /// the service did not run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<String>,
    /// What was already told of the pages left behind (`Left::told_as`): said once each.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub told: Vec<String>,
    /// The links the open sessions' pages have on that account, for the sessions (`Link`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<Link>,
}

/// More copies than anybody has pages open: the oldest go.
const MOST_COPIES: usize = 1000;
const MOST_TOLD: usize = 300;

impl Registry {
    pub fn file(paths: &Paths) -> PathBuf {
        paths.state.join("artifacts.json")
    }

    /// One that cannot be read is set aside, never written over (`kept::read`): it is the only trace of
    /// what was published where.
    pub fn load(paths: &Paths) -> Self {
        crate::kept::read(paths, &Self::file(paths)).unwrap_or_default()
    }

    pub fn save(&mut self, paths: &Paths) -> Result<()> {
        let over = self.copies.len().saturating_sub(MOST_COPIES);
        self.copies.drain(..over);
        let over = self.told.len().saturating_sub(MOST_TOLD);
        self.told.drain(..over);
        crate::store::atomic_write(&Self::file(paths), &serde_json::to_value(self)?)
    }

    /// Note the link an account has now for a page: the only one kept for it.
    pub fn note(&mut self, copy: Copy) {
        let same = |c: &Copy| {
            c.account == copy.account
                && (artifact_id(&c.url) == artifact_id(&copy.url)
                    || artifact_id(&c.origin) == artifact_id(&copy.origin)
                    || (c.page.is_some() && c.page == copy.page))
        };
        self.copies.retain(|c| !same(c));
        self.copies.push(copy);
    }
}

/// Which account Claude Code used since when: (time, the one before, the account), oldest first,
/// from the service's journal.
pub type Timeline = Vec<(i64, Option<String>, String)>;

pub fn timeline(paths: &Paths) -> Timeline {
    let file = paths.log_file();
    let mut out = vec![];
    for f in [file.with_extension("jsonl.1"), file] {
        // A line cut in the middle of a character is no reason to lose the others.
        let Ok(bytes) = std::fs::read(&f) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        for line in text
            .lines()
            .filter(|l| l.contains("\"switch\"") || l.contains("\"account.changed\""))
        {
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let kind = v.get("kind").and_then(Value::as_str);
            if kind != Some("switch") && kind != Some("account.changed") {
                continue;
            }
            let at = v
                .get("at")
                .and_then(Value::as_str)
                .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
                .map(|t| t.timestamp_millis());
            // `bascule switch` without the service wrote its whole report until 0.18.
            let name = |k: &str| {
                let v = v
                    .pointer(&format!("/data/{k}"))
                    .or(v.pointer(&format!("/data/report/{k}")))?;
                v.as_str().map(str::to_string)
            };
            if let (Some(at), Some(to)) = (at, name("to")) {
                out.push((at, name("from"), to));
            }
        }
    }
    out.sort_by_key(|x| x.0);
    out
}

/// The account active at `at_ms`: the one switched to last before, else the one the first later
/// switch left, else the account active now.
pub fn owner_at(timeline: &Timeline, at_ms: i64, now: &str) -> String {
    if let Some((_, _, to)) = timeline.iter().rev().find(|(t, _, _)| *t <= at_ms) {
        return to.clone();
    }
    timeline
        .iter()
        .find(|(t, _, _)| *t > at_ms)
        .and_then(|(_, from, _)| from.clone())
        .unwrap_or_else(|| now.to_string())
}

// ---- what an account lacks ---------------------------------------------------------------------

/// A page to publish for an account.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub page: Published,
    /// The conversations that published it, and the links they may know it by.
    pub conversations: Vec<String>,
    pub links: Vec<String>,
    /// The page's first link, and the last one it had.
    pub origin: String,
    pub from_url: String,
    /// The account's own link of it, with the version it had when last seen: updated, not made
    /// again. None: the account has none.
    pub update: Option<(String, Option<String>)>,
}

/// A page that has several links, and the one of the account in use: what its sessions are told (the
/// mod's `pages`). A session that goes on with another account's link can neither open nor change it,
/// and would publish the page once more.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Link {
    pub conversations: Vec<String>,
    pub title: Option<String>,
    /// Its link on this account, and the version there.
    pub to: String,
    pub version: Option<String>,
    /// Its file: Claude Code's own tool knows the artifact again by it.
    pub file: Option<PathBuf>,
    /// The link its sessions used last, and when.
    pub last: String,
    pub last_ms: i64,
    /// Its links on other accounts.
    pub others: Vec<String>,
}

impl Link {
    /// None: the page has no other link.
    pub fn of(
        page: &Published,
        conversations: &[String],
        links: &[String],
        to: &str,
        version: Option<String>,
    ) -> Option<Link> {
        let other = |l: &&String| artifact_id(l) != artifact_id(to);
        let others: Vec<String> = links.iter().filter(other).cloned().collect();
        (!others.is_empty()).then(|| Link {
            conversations: conversations.to_vec(),
            title: called(page),
            to: to.to_string(),
            version,
            file: match &page.page {
                Some(Page::File(f)) => Some(f.clone()),
                _ => None,
            },
            last: page.url.clone(),
            last_ms: page.at_ms,
            others,
        })
    }
}

/// What `plan` finds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    /// The pages the account lacks.
    pub jobs: Vec<Job>,
    /// Those it cannot be given.
    pub left: Vec<Left>,
    /// Those it has a link for, beside those of other accounts.
    pub links: Vec<Link>,
}

/// Why a page stays behind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// Its files are gone from this computer.
    Gone,
    /// Made from an Artifact type: its content is on claude.ai.
    Type,
    /// It keeps data on claude.ai.
    Data,
    /// Some of it was never on this computer.
    Parts,
    /// It was changed on claude.ai since.
    Changed,
    /// The account had it, and it was deleted there.
    Deleted,
    /// Others may see the one this account has: what changes there is the person's to say.
    Shared,
    /// Claude Code, or claude.ai, refused it (`said`).
    Refused,
}

/// A page that stays behind.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Left {
    pub title: Option<String>,
    /// The link it has, under the account it belongs to.
    pub url: String,
    pub why: Why,
    /// What Claude Code said, shortened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub said: Option<String>,
}

/// What to call a page: its title when the call gave one, else its file.
fn called(page: &Published) -> Option<String> {
    let file = match &page.page {
        Some(Page::File(f)) => f.file_name().map(|n| n.to_string_lossy().into_owned()),
        _ => None,
    };
    page.title.clone().or(file)
}

impl Left {
    pub fn of(page: &Published, why: Why) -> Left {
        Left {
            title: called(page),
            url: page.url.clone(),
            why,
            said: None,
        }
    }

    /// The same page left behind on the same account for the same reason is told once.
    pub fn told_as(&self, account: &str) -> String {
        let id = artifact_id(&self.url).unwrap_or_default();
        format!("{account} {id} {:?}", self.why)
    }
}

/// One page published for an account.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Done {
    pub title: Option<String>,
    pub from_url: String,
    pub url: String,
    /// The account already had it: its link is the same, with the new content.
    #[serde(default)]
    pub updated: bool,
}

/// A page with every link it had: one per account it was published under.
struct Group<'a> {
    last: &'a Published,
    pages: Vec<&'a Published>,
}

impl Group<'_> {
    fn holds(&self, c: &Copy) -> bool {
        let file = match &self.last.page {
            Some(Page::File(f)) => Some(f),
            _ => None,
        };
        let is = |link: &str| {
            let id = artifact_id(link);
            self.pages.iter().any(|p| Some(&p.id) == id.as_ref())
        };
        (c.page.is_some() && c.page.as_ref() == file) || is(&c.url) || is(&c.origin)
    }
}

/// What `to` lacks of the pages found: each page once, whatever its links, with its last content.
pub fn plan(found: &[Published], registry: &Registry, timeline: &Timeline, to: &str) -> Plan {
    let copy_of = |p: &Published| {
        registry
            .copies
            .iter()
            .find(|c| artifact_id(&c.url).as_ref() == Some(&p.id))
    };
    let owner = |p: &Published| match copy_of(p) {
        Some(c) => c.account.clone(),
        None => owner_at(timeline, p.first_ms, to),
    };
    let mut sorted: Vec<&Published> = found.iter().collect();
    sorted.sort_by_key(|p| p.at_ms);
    let mut groups: Vec<Group> = vec![];
    for p in sorted {
        let same = |q: &Published| match (&p.page, &q.page) {
            _ if p.id == q.id => true,
            // The same file under two links (two accounts, or two artifacts in turn): what is on
            // the disk is one page.
            (Some(Page::File(a)), Some(Page::File(b))) => a == b,
            // Sent whole each time: the same title from the same conversation, on another account.
            (Some(Page::Html(_)), Some(Page::Html(_))) => {
                p.title.is_some()
                    && p.title == q.title
                    && p.conversation == q.conversation
                    && owner(p) != owner(q)
            }
            _ => false,
        };
        let of_a_copy = copy_of(p);
        let known = groups
            .iter_mut()
            .find(|g| g.pages.iter().any(|q| same(q)) || of_a_copy.is_some_and(|c| g.holds(c)));
        match known {
            Some(g) => {
                g.pages.push(p);
                g.last = p;
            }
            None => groups.push(Group {
                last: p,
                pages: vec![p],
            }),
        }
    }
    let mut plan = Plan::default();
    for g in groups {
        let p = g.last;
        // The account's own links of it: where the session published under it, and our copy.
        let mut own: Vec<(i64, &str, Option<String>)> = g
            .pages
            .iter()
            .filter(|q| owner(q) == to)
            .map(|q| (q.at_ms, q.url.as_str(), q.version.clone()))
            .collect();
        let copies: Vec<&Copy> = registry.copies.iter().filter(|c| g.holds(c)).collect();
        for c in copies.iter().filter(|c| c.account == to) {
            own.push((c.at_ms, &c.url, c.version.clone()));
        }
        own.sort_by_key(|o| o.0);
        let own = own.pop();
        let mut conversations: Vec<String> =
            g.pages.iter().map(|q| q.conversation.clone()).collect();
        conversations.sort();
        conversations.dedup();
        // Another page may have been in that file before (`other`): its link is not this one's.
        let another = |q: &Published| q.title.is_some() && q.title != p.title;
        let mut links: Vec<String> = vec![];
        let theirs = g.pages.iter().filter(|q| !another(q)).map(|q| &q.url);
        for l in theirs.chain(copies.iter().map(|c| &c.url)) {
            if !links.iter().any(|k| artifact_id(k) == artifact_id(l)) {
                links.push(l.clone());
            }
        }
        let deleted = copies.iter().any(|c| c.account == to && c.deleted);
        if let Some((_, url, version)) = own.as_ref().filter(|_| !deleted) {
            let link = Link::of(p, &conversations, &links, url, version.clone());
            plan.links.extend(link);
        }
        if own.as_ref().is_some_and(|o| o.0 >= p.at_ms) {
            continue;
        }
        let why = match (p.apart, &p.page) {
            _ if deleted => Some(Why::Deleted),
            (Some(Apart::Type), _) => Some(Why::Type),
            (Some(Apart::Data), _) => Some(Why::Data),
            (Some(Apart::Files), _) | (None, None) => Some(Why::Parts),
            (None, Some(Page::File(f))) if !f.is_file() => Some(Why::Gone),
            _ if p.files.values().any(|f| !f.from.is_file()) => Some(Why::Gone),
            _ => None,
        };
        if let Some(why) = why {
            plan.left.push(Left::of(p, why));
            continue;
        }
        // That other page is no longer on this computer.
        let before = g.pages.iter().filter(|q| another(q) && owner(q) != to);
        plan.left.extend(before.map(|q| Left::of(q, Why::Gone)));
        let newest = copies.iter().max_by_key(|c| c.at_ms);
        plan.jobs.push(Job {
            page: p.clone(),
            conversations,
            links,
            origin: newest.map_or_else(|| g.pages[0].url.clone(), |c| c.origin.clone()),
            from_url: newest
                .filter(|c| c.at_ms > p.at_ms)
                .map_or_else(|| p.url.clone(), |c| c.url.clone()),
            update: own.map(|(_, url, version)| (url.to_string(), version)),
        });
    }
    // The pages the sessions worked on last go first: an account may not take them all today.
    plan.jobs.sort_by_key(|j| std::cmp::Reverse(j.page.at_ms));
    plan
}

/// How many pages these conversations published, and what `to` lacks of them.
pub fn look(
    paths: &Paths,
    registry: &Registry,
    conversations: &[String],
    to: &str,
) -> (usize, Plan) {
    let found: Vec<Published> = transcripts(&paths.main.dir, conversations)
        .iter()
        .flat_map(|t| scan(t))
        .collect();
    let plan = plan(&found, registry, &timeline(paths), to);
    (found.len(), plan)
}

/// Whether a refusal may pass by itself, and how long to wait then (ms): the network, a server in
/// trouble, a limit. None: the answer would be the same again.
pub fn passes(said: &str, now_ms: i64) -> Option<i64> {
    let s = said.to_lowercase();
    if s.contains("daily") && s.contains("limit") {
        // A plan's limit of new artifacts is counted by day, in universal time.
        const DAY: i64 = 86_400_000;
        return Some(DAY - now_ms.rem_euclid(DAY) + 120_000);
    }
    const PASSING: &[&str] = &[
        "deploy 429",
        "deploy 5",
        "http 429",
        "http 5",
        "401",
        "rate limit",
        "too many",
        "outcome unknown",
        "network error",
        "request failed",
        "timed out",
        "timeout",
        "econn",
        "enotfound",
        "eai_again",
        "enetunreach",
        "socket",
        "temporarily",
        "unavailable",
        "login",
        "sign-in",
        "did not finish",
    ];
    PASSING.iter().any(|p| s.contains(p)).then_some(0)
}
