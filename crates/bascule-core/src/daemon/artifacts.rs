//! After a switch: the open sessions' pages published again under the new account (`artifacts.rs`),
//! in the background, tried again when what stops them may pass, and said when it is over.

use super::strings::tr;
use super::Daemon;
use crate::artifacts::{
    artifact_id, look, passes, publish, Answer, Copy, Done, Left, Link, Owed, Page, Plan,
    Publisher, Registry, Stopped, Why,
};
use crate::config::AccountList;
use crate::observe::{log, now_ms};
use crate::paths::Paths;
use crate::sync::Mutex;
use crate::vault;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The switch settles first (Claude Code's account is looked at again 3 and 10 s after it).
const SETTLE_MS: i64 = 20_000;
/// The sessions tell a service that has just started who they are within half a minute: a run before that
/// would leave the pages of the others out.
const HELLO: Duration = Duration::from_secs(45);
/// When what stopped a run may pass, the next ones go this long after; then it is said and given up.
const AGAIN_MS: &[i64] = &[5 * 60_000, 15 * 60_000, 60 * 60_000];
/// More pages than a session goes back to.
const MOST_LINKS: usize = 40;
/// Pages refused one after the other for a reason that may pass: the next ones would be too.
const REFUSED: usize = 3;
/// Why the option does nothing where the mod is not installed.
const NO_MOD: &str = "no session is seen without the Claude Code mod";

/// The pages an account lacks since the last switch, and the run that publishes them.
pub(super) struct Pages {
    pub(super) registry: Arc<Mutex<Registry>>,
    /// `artifacts::publish`; the tests put a stand-in there.
    pub(super) publisher: Publisher,
    run: Option<Run>,
    pub(super) born: Instant,
    /// The account in use was compared with the last one known (`account_since`).
    looked: bool,
}

struct Run {
    /// The account it publishes for.
    to: String,
    stop: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<Outcome>,
}

/// What one run did.
#[derive(Debug, Default)]
pub(super) struct Outcome {
    pub(super) done: Vec<Done>,
    pub(super) left: Vec<Left>,
    /// The links the sessions are to use from now on.
    pub(super) links: Vec<Link>,
    /// Pages the run did not come to, and why it ended before them.
    pub(super) missed: usize,
    pub(super) error: Option<String>,
    /// Ended because Claude Code moved to another account.
    pub(super) stopped: bool,
}

impl Pages {
    pub(super) fn new(paths: &Paths) -> Pages {
        Pages {
            registry: Arc::new(Mutex::new(Registry::load(paths))),
            publisher: Arc::new(publish),
            run: None,
            born: Instant::now(),
            looked: false,
        }
    }

    /// A run is under way: nothing that would end the service starts meanwhile.
    pub(super) fn running(&self) -> bool {
        self.run.is_some()
    }

    fn owed(&self) -> Option<Owed> {
        self.registry.lock().unwrap().owed.clone()
    }

    fn owe(&self, paths: &Paths, owed: Option<Owed>) {
        let mut r = self.registry.lock().unwrap();
        if r.owed != owed {
            r.owed = owed;
            let _ = r.save(paths);
        }
    }
}

/// Publish what `to` lacks of these conversations' pages, each noted as soon as it is there.
fn run_once(
    paths: &Paths,
    list: &AccountList,
    (registry, publisher): (&Mutex<Registry>, &Publisher),
    conversations: &[String],
    to: &str,
    stop: &AtomicBool,
) -> Outcome {
    let known = registry.lock().unwrap().clone();
    let read_ms = now_ms();
    let (_, Plan { jobs, left, links }) = look(paths, &known, conversations, to);
    let mut out = Outcome {
        missed: jobs.len(),
        left,
        links,
        ..Default::default()
    };
    if jobs.is_empty() {
        return out;
    }
    let here = || vault::active_account(paths, list).is_some_and(|a| a.name == to);
    let note = |copy: Copy| {
        let mut r = registry.lock().unwrap();
        r.note(copy);
        let _ = r.save(paths);
    };
    let mut refused = 0;
    let ran = publisher(
        paths,
        &jobs,
        &|| stop.load(Ordering::SeqCst),
        &mut |job, title, answer| {
            // Another hand changed the account (a /login): whose page that is, nobody knows.
            if !here() {
                return false;
            }
            out.missed -= 1;
            let copy = |url: &str, version: Option<String>, deleted: bool| Copy {
                origin: job.origin.clone(),
                url: url.to_string(),
                account: to.to_string(),
                at_ms: read_ms,
                page: match &job.page.page {
                    Some(Page::File(f)) => Some(f.clone()),
                    _ => None,
                },
                version,
                deleted,
            };
            let passing = match &answer {
                Answer::Left(Why::Refused, Some(said)) => passes(said, now_ms()),
                _ => None,
            };
            refused = if passing.is_some() { refused + 1 } else { 0 };
            match answer {
                Answer::There { url, version } => {
                    note(copy(&url, version.clone(), false));
                    let title = title.or_else(|| job.page.title.clone());
                    let known = &mut out.links;
                    known.retain(|l| artifact_id(&l.to) != artifact_id(&url));
                    let (page, sessions) = (&job.page, &job.conversations);
                    known.extend(Link::of(page, sessions, &job.links, &url, version));
                    out.done.push(Done {
                        title,
                        from_url: job.from_url.clone(),
                        url,
                        updated: job.update.is_some(),
                    });
                }
                Answer::Left(why, said) => {
                    if let (Why::Deleted, Some((url, version))) = (why, &job.update) {
                        note(copy(url, version.clone(), true));
                        out.links.retain(|l| l.to != *url);
                    }
                    let mut l = Left::of(&job.page, why);
                    l.title = title.or(l.title);
                    l.said = said;
                    // The day's artifacts are all made, or the server is in trouble: later.
                    if passing.is_some_and(|wait| wait > 0 || refused >= REFUSED) {
                        out.error = l.said.clone();
                    }
                    out.left.push(l);
                }
            }
            out.error.is_none()
        },
    );
    if let Err(e) = ran {
        out.stopped = e.is::<Stopped>() && out.error.is_none();
        if !out.stopped {
            out.error.get_or_insert_with(|| format!("{e:#}"));
        }
    }
    out
}

impl Daemon {
    /// Claude Code moved from `from` to `to`: the pages of the open sessions are owed to it. Only the
    /// last switch counts: what another account was owed waits for its next turn.
    pub(super) fn pages_owed(&mut self, from: Option<String>, to: &str, by_hand: bool) {
        let wait = if by_hand { 0 } else { SETTLE_MS };
        self.pages.owe(
            &self.paths,
            Some(Owed {
                from,
                to: to.to_string(),
                next_ms: now_ms() + wait,
                by_hand,
                ..Default::default()
            }),
        );
    }

    /// The links the sessions' pages have on the account in use; none: it is another one from now on,
    /// and nobody has looked yet.
    fn set_links(&mut self, links: Vec<Link>) {
        {
            let mut r = self.pages.registry.lock().unwrap();
            if r.links == links {
                return;
            }
            r.links = links;
            let _ = r.save(&self.paths);
        }
        let all: Vec<String> = self.mods.lock().unwrap().sessions.keys().cloned().collect();
        self.tell_links(&all, true);
    }

    /// Give these sessions the links of their own pages (`mod/bascule/hooks/pages.js`): the last ones
    /// they worked on first.
    fn tell_links(&self, sessions: &[String], even_none: bool) {
        let links = self.pages.registry.lock().unwrap().links.clone();
        let mut hub = self.mods.lock().unwrap();
        for id in sessions {
            let Some(s) = hub.sessions.get(id).filter(|s| !s.older_mod()) else {
                continue;
            };
            let conversation = s.conversation().to_string();
            let own = |l: &&Link| l.conversations.contains(&conversation);
            let mut pages: Vec<&Link> = links.iter().filter(own).collect();
            if pages.is_empty() && !even_none {
                continue;
            }
            pages.sort_by_key(|l| std::cmp::Reverse(l.last_ms));
            pages.truncate(MOST_LINKS);
            let command = json!({"type": "pages", "conversation": conversation, "pages": pages});
            hub.give(id, command);
        }
    }

    /// Nothing is owed any more.
    pub(super) fn pages_forget(&mut self) {
        self.pages.owe(&self.paths, None);
    }

    /// Before Claude Code moves to another account, and before the service ends: a run under way ends first,
    /// after the page it is at. What it did is noted, the rest is still owed.
    pub(super) fn pages_stop(&mut self) {
        let Some(run) = self.pages.run.take() else {
            return;
        };
        run.stop.store(true, Ordering::SeqCst);
        let until = Instant::now() + Duration::from_millis(3500);
        while !run.thread.is_finished() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        if !run.thread.is_finished() {
            // Claude Code renews the account's token there, for which a switch waits too.
            self.pages.run = Some(run);
            return;
        }
        let mut owed = self.pages.owed().unwrap_or_default();
        owed.done.extend(run.thread.join().unwrap_or_default().done);
        self.pages_cut(owed.from.clone(), &run.to, &owed.done);
        owed.done.clear();
        owed.next_ms = now_ms() + SETTLE_MS;
        if !owed.to.is_empty() {
            self.pages.owe(&self.paths, Some(owed));
        }
    }

    /// What a run published for an account before a switch ended it.
    fn pages_cut(&mut self, from: Option<String>, to: &str, done: &[Done]) {
        if !done.is_empty() {
            let data = json!({"from": from, "to": to, "items": done, "cut": true});
            self.event("artifacts.republished", data);
        }
    }

    /// Each turn: the account in Claude Code's place, the end of a run, the next one.
    pub(super) fn pages_tick(&mut self) {
        // A session that introduces itself has none (it, its mod or the service has just started).
        let new = std::mem::take(&mut self.mods.lock().unwrap().hellos);
        if self.observe_only {
            return;
        }
        self.account_since();
        if !new.is_empty() {
            self.tell_links(&new, false);
        }
        let now = now_ms();
        if let Some(run) = self.pages.run.take() {
            if !run.thread.is_finished() {
                self.pages.run = Some(run);
                return;
            }
            let failed = |_| Outcome {
                error: Some("the run failed".into()),
                ..Default::default()
            };
            let out = run.thread.join().unwrap_or_else(failed);
            self.pages_ran(&run.to, out, now);
        }
        let Some(owed) = self.pages.owed() else {
            return;
        };
        if now < owed.next_ms
            || self.switching_to().is_some()
            || self.updates.lock().unwrap().installing.is_some()
        {
            return;
        }
        let wanted = self.settings.republish_artifacts || owed.by_hand;
        if !wanted || self.active().as_ref() != Some(&owed.to) {
            return self.pages_forget();
        }
        if self.pages.born.elapsed() < HELLO {
            return;
        }
        let conversations = self.conversations();
        if conversations.is_empty() {
            self.pages_forget();
            return self.pages_unseen(&owed.to);
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (paths, list, flag) = (self.paths.clone(), self.list.clone(), stop.clone());
        let with = (self.pages.registry.clone(), self.pages.publisher.clone());
        let to = owed.to.clone();
        let work = move || {
            let with = (&*with.0, &with.1);
            run_once(&paths, &list, with, &conversations, &owed.to, &flag)
        };
        // No thread to give for the moment: at the next turn.
        let thread = std::thread::Builder::new().name("pages".into()).spawn(work);
        self.pages.run = thread.ok().map(|thread| Run { to, stop, thread });
    }

    /// A run for `to` ended: what may pass by itself is tried again later and later, the rest is said.
    fn pages_ran(&mut self, to: &str, out: Outcome, now: i64) {
        let Some(mut owed) = self.pages.owed().filter(|o| o.to == to) else {
            // It ended long after the switch that stopped it.
            return self.pages_cut(None, to, &out.done);
        };
        if !out.stopped {
            self.set_links(out.links);
        }
        owed.done.extend(out.done);
        owed.left = out.left;
        if out.stopped {
            // By another hand than ours: the next look finds the account there now.
            owed.next_ms = now + SETTLE_MS;
            return self.pages.owe(&self.paths, Some(owed));
        }
        owed.tries += 1;
        let refusals = owed.left.iter().filter_map(|l| l.said.as_ref());
        let wait = refusals
            .chain(&out.error)
            .filter_map(|s| passes(s, now))
            .max();
        let again = AGAIN_MS.get(owed.tries as usize - 1);
        if let (Some(wait), Some(again)) = (wait, again) {
            owed.next_ms = now + wait.max(*again);
            let said = out.error.or(owed.left.iter().find_map(|l| l.said.clone()));
            log(
                &self.paths,
                "artifacts.waits",
                json!({"to": owed.to, "count": out.missed + owed.left.len(), "error": said,
                    "tries": owed.tries, "next_ms": owed.next_ms}),
            );
            return self.pages.owe(&self.paths, Some(owed));
        }
        self.pages_forget();
        self.pages_said(owed, out.missed, out.error);
    }

    /// What became of the pages, in the journal; and a notification for what is there now, and for
    /// what stays behind the first time it does for that reason.
    fn pages_said(&mut self, owed: Owed, missed: usize, error: Option<String>) {
        let (done, left) = (&owed.done, &owed.left);
        if done.is_empty() && left.is_empty() && error.is_none() {
            return;
        }
        let mut keys: Vec<String> = left.iter().map(|l| l.told_as(&owed.to)).collect();
        keys.extend(error.iter().map(|e| format!("run {e}")));
        let news = {
            let mut r = self.pages.registry.lock().unwrap();
            let before = r.told.len();
            if error.is_none() {
                r.told.retain(|t| !t.starts_with("run "));
            }
            let new: Vec<String> = keys.into_iter().filter(|k| !r.told.contains(k)).collect();
            let news = !new.is_empty();
            r.told.extend(new);
            if news || r.told.len() != before {
                let _ = r.save(&self.paths);
            }
            news
        };
        let mut data = json!({"from": owed.from, "to": owed.to, "items": done, "left": left});
        let kind = if done.is_empty() {
            data["count"] = json!(missed + left.len());
            data["error"] = json!(error);
            "artifacts.failed"
        } else {
            data["missed"] = json!(missed);
            data["error"] = json!(error);
            "artifacts.republished"
        };
        self.event(kind, data);
        if done.is_empty() && !news {
            return;
        }
        let lang = self.lang();
        let mut body = vec![];
        if !done.is_empty() {
            let key = if done.len() == 1 {
                "art_body_one"
            } else {
                "art_body_other"
            };
            let text = tr(&lang, key).replace("{n}", &done.len().to_string());
            body.push(text.replace("{a}", &self.label(&owed.to)));
        }
        if news {
            body.extend(stays(&lang, left));
            let why = error.map(|e| match e.as_str() {
                NO_MOD => "art_no_mod",
                _ => "art_failed_body",
            });
            body.extend(why.map(|key| tr(&lang, key)));
        }
        let title = if done.is_empty() {
            "art_failed"
        } else {
            "art_title"
        };
        self.notify(&tr(&lang, title), &body.join(" "), false);
    }

    /// No session is connected. Without the Claude Code mod none ever is: the option does nothing,
    /// which is said once.
    fn pages_unseen(&mut self, to: &str) {
        let status = self.mods.lock().unwrap().status.clone();
        let absent = status.is_some_and(|s| s.installed.is_none() || !s.enabled);
        if !absent {
            let data = json!({"to": to, "error": "no session is connected"});
            return log(&self.paths, "artifacts.none", data);
        }
        let owed = Owed {
            to: to.to_string(),
            ..Default::default()
        };
        self.pages_said(owed, 0, Some(NO_MOD.into()));
    }

    /// Once: whether Claude Code changed account while no service ran (a /login). `rules.rs` sees the
    /// changes made since.
    fn account_since(&mut self) {
        if self.pages.looked {
            return;
        }
        let Some(there) = self.active() else {
            return;
        };
        self.pages.looked = true;
        let known = self.pages.registry.lock().unwrap().active.clone();
        if known.as_ref() == Some(&there) {
            return;
        }
        if known.is_some() {
            self.event("account.changed", json!({"from": known, "to": there}));
        }
        self.account_is(&there);
    }

    /// Claude Code is on this account now, whoever put it there.
    pub(super) fn account_is(&mut self, name: &str) {
        self.set_links(vec![]);
        self.pages.looked = true;
        let mut r = self.pages.registry.lock().unwrap();
        r.active = Some(name.to_string());
        let _ = r.save(&self.paths);
    }

    /// What the window and `bascule artifacts` show of it.
    pub(super) fn pages_view(&self) -> Value {
        let owed = self.pages.owed();
        json!({"running": self.pages.running(), "to": owed.as_ref().map(|o| &o.to),
            "tries": owed.as_ref().map(|o| o.tries), "next_ms": owed.as_ref().map(|o| o.next_ms),
            "left": owed.map(|o| o.left).unwrap_or_default()})
    }
}

/// « 2 pages could not follow: files no longer on this computer. », the most frequent reasons first.
fn stays(lang: &str, left: &[Left]) -> Option<String> {
    let mut reasons: Vec<(String, usize)> = vec![];
    for l in left {
        let key = serde_json::to_value(l.why).unwrap_or_default();
        let why = tr(lang, &format!("art_{}", key.as_str().unwrap_or_default()));
        match reasons.iter_mut().find(|r| r.0 == why) {
            Some(r) => r.1 += 1,
            None => reasons.push((why, 1)),
        }
    }
    reasons.sort_by_key(|r| std::cmp::Reverse(r.1));
    let why: Vec<String> = reasons.into_iter().take(2).map(|r| r.0).collect();
    let key = if left.len() == 1 {
        "art_left_one"
    } else {
        "art_left_other"
    };
    let text = tr(lang, key).replace("{n}", &left.len().to_string());
    (!left.is_empty()).then(|| text.replace("{why}", &why.join(", ")))
}
