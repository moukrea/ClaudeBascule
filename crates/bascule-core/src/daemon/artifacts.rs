//! After a switch: the open sessions' artifacts published again, in the background.

use super::Daemon;
use crate::config::AccountList;
use crate::observe::now_ms;
use crate::paths::Paths;
use crate::sync::Mutex;
use crate::vault;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

/// A switch whose artifacts are to be published again.
struct ArtRequest {
    from: Option<String>,
    to: String,
    transcripts: Vec<std::path::PathBuf>,
}

#[derive(Default)]
pub(super) struct ArtQueue {
    pub(super) busy: bool,
    next: Option<ArtRequest>,
}

impl Daemon {
    /// After a switch: the open sessions' artifacts are published again under the new account
    /// (setting `republish_artifacts`), in the background, one run at a time; a switch during a
    /// run waits its turn, and only the last one waiting counts.
    pub(super) fn queue_artifacts(&mut self, from: Option<String>, to: &str) {
        let convs: Vec<String> = self.sessions.keys().cloned().collect();
        let transcripts = crate::artifacts::transcripts(&self.paths.main.dir, &convs);
        if transcripts.is_empty() {
            return;
        }
        let mut q = self.art.lock().unwrap();
        q.next = Some(ArtRequest {
            from,
            to: to.to_string(),
            transcripts,
        });
        if q.busy {
            return;
        }
        q.busy = true;
        drop(q);
        let (art, web, paths, list) = (
            self.art.clone(),
            self.web.clone(),
            self.paths.clone(),
            self.list.clone(),
        );
        let ends = WorkEnds(self.art.clone());
        let started = crate::alive::spawn("artifacts", move || {
            let _ends = ends;
            artifacts_worker(art, web, paths, list)
        });
        if started.is_err() {
            self.art.lock().unwrap().busy = false;
        }
    }
}

/// The worker says itself when it is done; one that a panic stopped leaves its place to the next
/// switch's.
struct WorkEnds(Arc<Mutex<ArtQueue>>);

impl Drop for WorkEnds {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.lock().unwrap().busy = false;
        }
    }
}

/// Publishes the open sessions' artifacts under the account switched to (`artifacts.rs`), then
/// the next switch waiting, if any; reports through the browser hub's notes (journal and
/// notification).
fn artifacts_worker(
    art: Arc<Mutex<ArtQueue>>,
    web: Arc<Mutex<crate::web::WebHub>>,
    paths: Paths,
    list: AccountList,
) {
    use crate::artifacts::{plan, republish, scan, timeline, Copy, Registry};
    let note = |kind: &str, data: Value| {
        web.lock()
            .unwrap()
            .notes
            .push_back((kind.to_string(), data))
    };
    let active = || vault::active_account(&paths, &list).map(|a| a.name.clone());
    loop {
        // Let the switch settle first (it is checked again 3 and 10 s after).
        std::thread::sleep(Duration::from_secs(20));
        let req = {
            let mut q = art.lock().unwrap();
            let r = q.next.take();
            if r.is_none() {
                q.busy = false;
            }
            r
        };
        let Some(req) = req else { return };
        if active().as_deref() != Some(req.to.as_str()) {
            continue;
        }
        let found: Vec<_> = req.transcripts.iter().flat_map(|t| scan(t)).collect();
        let mut reg = Registry::load(&paths);
        let jobs = plan(&found, &reg, &timeline(&paths), &req.to, &req.to);
        if jobs.is_empty() {
            continue;
        }
        match republish(
            &jobs,
            &paths.state.join("republish"),
            Duration::from_secs(900),
        ) {
            Ok(done) => {
                // A switch during the run leaves the copies' owner unknown: not recorded then.
                if active().as_deref() == Some(req.to.as_str()) {
                    for d in &done {
                        reg.copies.push(Copy {
                            origin: d.origin.clone(),
                            url: d.url.clone(),
                            account: req.to.clone(),
                            at_ms: now_ms(),
                        });
                    }
                    let _ = reg.save(&Registry::file(&paths));
                }
                note(
                    "artifacts.republished",
                    json!({"from": req.from, "to": req.to, "items": done, "missed": jobs.len() - done.len()}),
                );
            }
            Err(e) => note(
                "artifacts.failed",
                json!({"to": req.to, "count": jobs.len(), "error": format!("{e:#}")}),
            ),
        }
    }
}

#[cfg(test)]
mod guards {
    use super::*;

    #[test]
    fn a_worker_that_stops_on_an_error_leaves_its_place() {
        let art = Arc::new(Mutex::new(ArtQueue::default()));
        art.lock().unwrap().busy = true;
        let ends = WorkEnds(art.clone());
        let thread = std::thread::spawn(move || {
            let _ends = ends;
            panic!("a bug");
        });
        assert!(thread.join().is_err());
        assert!(!art.lock().unwrap().busy);
    }
}
