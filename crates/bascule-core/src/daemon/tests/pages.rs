//! The open sessions' pages, published again after a switch: when it runs, what is tried again, what
//! is said. What stands for Claude Code answers each page in turn.

use super::*;
use crate::artifacts::{Answer, Job, Owed, Registry, Stopped, Why};

const LINK: &str = "https://claude.ai/code/artifact/";

/// What each run was asked for: the pages' links before it, and whether each is an update.
type Asked = Arc<Mutex<Vec<Vec<(String, bool)>>>>;

/// A session of `perso` that published one page per file, an hour ago, and an answer for each page of
/// each run (`answer(run, page)`).
fn sessions_pages(
    d: &mut Daemon,
    files: &[&str],
    answer: impl Fn(usize, &Job) -> Answer + Send + Sync + 'static,
) -> Asked {
    let project = d.paths.main.dir.join("projects/p");
    std::fs::create_dir_all(&project).unwrap();
    let at = (chrono::Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
    let mut lines = vec![];
    for f in files {
        std::fs::write(project.join(f), format!("<title>{f}</title>")).unwrap();
        for content in [
            json!({"type": "tool_use", "id": f, "name": "Artifact", "input": {"file_path": f}}),
            json!({"type": "tool_result", "tool_use_id": f, "content": format!("Published {f} at {LINK}{f}")}),
        ] {
            let line = json!({"timestamp": at, "cwd": project, "message": {"content": [content]}});
            lines.push(line.to_string());
        }
    }
    std::fs::write(project.join("s1.jsonl"), lines.join("\n")).unwrap();
    says_hello(d);
    d.settings.republish_artifacts = true;
    long_ago(d);
    let asked: Asked = Default::default();
    let log = asked.clone();
    d.pages.publisher = Arc::new(move |_, jobs, stop, each| {
        let run = {
            let mut all = log.lock().unwrap();
            let of = |j: &Job| (j.from_url.clone(), j.update.is_some());
            all.push(jobs.iter().map(of).collect());
            all.len() - 1
        };
        for j in jobs {
            let a = answer(run, j);
            if stop() || !each(j, None, a) {
                anyhow::bail!(Stopped);
            }
        }
        Ok(())
    });
    asked
}

/// The service has been there for a while: its sessions have introduced themselves.
fn long_ago(d: &mut Daemon) {
    d.pages.born = Instant::now().checked_sub(Duration::from_secs(80)).unwrap();
}

/// The session's mod introduces it (the link starts).
fn says_hello(d: &mut Daemon) {
    introduces(d, "s1");
}

fn introduces(d: &mut Daemon, session: &str) {
    stands(
        d,
        session,
        json!({"kind": "hello", "conversation": session}),
    );
    d.mod_tick();
}

/// What the session is told of its pages since it was last asked: each one's link here, and the others.
fn told(d: &Daemon) -> Option<Vec<(String, Vec<String>)>> {
    let mut hub = d.mods.lock().unwrap();
    let c = hub.next("s1", now_ms()).filter(|c| c["type"] == "pages")?;
    assert_eq!(c["conversation"], "s1");
    let link = |v: &Value| v.as_str().unwrap()[LINK.len()..].to_string();
    let pages = c["pages"].as_array().unwrap().iter();
    let of = |p: &Value| {
        let others = p["others"].as_array().unwrap();
        (link(&p["to"]), others.iter().map(link).collect())
    };
    Some(pages.map(of).collect())
}

fn there(name: &str) -> Answer {
    Answer::There {
        url: format!("{LINK}{name}"),
        version: None,
    }
}

fn owed(d: &Daemon) -> Option<Owed> {
    d.pages.registry.lock().unwrap().owed.clone()
}

/// What a `/login` in Claude Code leaves in its place: tokens that say whose they are.
fn login(place: &crate::store::Slot, name: &str) {
    let account = json!({"emailAddress": format!("{name}@example.com"), "accountUuid": name});
    let mut tokens = oauth(&format!("RT-by-hand-{name}"));
    tokens["accountUuid"] = json!(name);
    place.set_oauth(Some(&tokens)).unwrap();
    place.set_account(Some(&account)).unwrap();
}

fn owed_now(d: &mut Daemon) {
    if let Some(o) = d.pages.registry.lock().unwrap().owed.as_mut() {
        o.next_ms = 0;
    }
}

/// What is owed goes now, to its end.
fn run(d: &mut Daemon) {
    owed_now(d);
    d.pages_tick();
    while d.pages.running() {
        std::thread::sleep(Duration::from_millis(5));
        d.pages_tick();
    }
}

#[test]
fn the_pages_follow_a_switch_once() {
    let (mut d, _t) = daemon("pages", false);
    let asked = sessions_pages(&mut d, &["a.html", "b.html"], |_, j| {
        there(&format!("pro-{}", &j.from_url[LINK.len()..]))
    });
    d.do_switch("pro", "manual", true).unwrap();
    // The switch settles first.
    d.pages_tick();
    assert!(!d.pages.running() && asked.lock().unwrap().is_empty());
    assert_eq!(d.update_blocker(), Some("switch"));
    run(&mut d);
    let said = events_of(&d, "artifacts.republished");
    assert_eq!(said.len(), 1);
    assert_eq!(said[0]["data"]["to"], "pro");
    assert_eq!(said[0]["data"]["items"].as_array().unwrap().len(), 2);
    assert_eq!(owed(&d), None);
    // The same account again: it lacks nothing. Back on the first one: the pages are its own.
    d.pages_owed(None, "pro", false);
    run(&mut d);
    d.do_switch("perso", "manual", true).unwrap();
    run(&mut d);
    d.do_switch("pro", "manual", true).unwrap();
    run(&mut d);
    assert_eq!(asked.lock().unwrap().len(), 1);
    assert_eq!(events_of(&d, "artifacts.republished").len(), 1);
}

/// A session that goes on with the link of another account can neither open nor change its page.
#[test]
fn a_session_knows_the_links_its_pages_have_on_the_account_in_use() {
    let (mut d, _t) = daemon("pages-links", false);
    sessions_pages(&mut d, &["a.html"], |_, _| there("pro-a"));
    d.pages_tick();
    assert_eq!(told(&d), None, "it has the link it made");
    d.do_switch("pro", "manual", true).unwrap();
    run(&mut d);
    let link = |to: &str, other: &str| vec![(to.to_string(), vec![other.to_string()])];
    assert_eq!(told(&d), Some(link("pro-a", "a.html")));
    // The service starts again (an update), and so does the session's link with it.
    let mut d = restarted(d);
    long_ago(&mut d);
    says_hello(&mut d);
    d.pages_tick();
    assert_eq!(told(&d), Some(link("pro-a", "a.html")));
    d.pages_tick();
    assert_eq!(told(&d), None, "once");
    // Another account is there: nothing is known until its pages were looked at.
    d.settings.republish_artifacts = true;
    d.do_switch("perso", "manual", true).unwrap();
    assert_eq!(told(&d), Some(vec![]));
    run(&mut d);
    assert_eq!(told(&d), Some(link("a.html", "pro-a")));
    // An account changed by hand too.
    d.settings.auto_switch = false;
    d.accounts_tick();
    login(&d.paths.main, "pro");
    d.accounts_tick();
    assert_eq!(told(&d), Some(vec![]));
}

#[test]
fn what_may_pass_is_tried_again_later_and_later_then_said() {
    let (mut d, _t) = daemon("pages-again", false);
    let asked = sessions_pages(&mut d, &["a.html", "b.html"], |run, j| {
        if j.from_url.ends_with("a.html") && run == 1 {
            return there("pro-a");
        }
        Answer::Left(Why::Refused, Some("deploy 503: later".into()))
    });
    d.do_switch("pro", "manual", true).unwrap();
    for (tries, minutes) in [(1, 5), (2, 15), (3, 60)] {
        run(&mut d);
        let o = owed(&d).unwrap();
        let wait = (o.next_ms - now_ms()) / 1000;
        assert_eq!(o.tries, tries);
        assert!((minutes * 60 - 5..=minutes * 60).contains(&wait), "{wait}");
        assert!(d
            .events
            .iter()
            .all(|e| !e["kind"].as_str().unwrap().starts_with("artifacts.")));
        // An update may install meanwhile: the next service goes on with it.
        d.last_switch = None;
        d.rechecks.clear();
        assert_eq!(d.update_blocker(), None);
        assert_eq!(Registry::load(&d.paths).owed, Some(o));
    }
    run(&mut d);
    assert_eq!(owed(&d), None, "given up");
    let said = events_of(&d, "artifacts.republished");
    assert_eq!(said[0]["data"]["items"][0]["url"], format!("{LINK}pro-a"));
    assert_eq!(said[0]["data"]["left"][0]["why"], "refused");
    assert_eq!(said[0]["data"]["left"][0]["said"], "deploy 503: later");
    // The page that went is not sent again.
    let pages: Vec<usize> = asked.lock().unwrap().iter().map(Vec::len).collect();
    assert_eq!(pages, [2, 2, 1, 1]);
    // The next switch tries again; the same words are told once.
    let told = d.pages.registry.lock().unwrap().told.clone();
    assert_eq!(told.len(), 1);
    d.pages_owed(None, "pro", false);
    for _ in 0..4 {
        run(&mut d);
    }
    assert_eq!(d.pages.registry.lock().unwrap().told, told);
    assert_eq!(events_of(&d, "artifacts.failed").len(), 1);
}

/// The day's artifacts are all made, or the servers are in trouble: the other pages are not tried in vain.
#[test]
fn a_run_does_not_insist() {
    for (said, tried) in [
        ("deploy 429: daily artifact limit", 1),
        ("deploy 503: later", 3),
    ] {
        let (mut d, _t) = daemon(&format!("pages-insist-{tried}"), false);
        let files = ["a.html", "b.html", "c.html", "d.html", "e.html"];
        let asked = sessions_pages(&mut d, &files, move |run, j| match run {
            0 => Answer::Left(Why::Refused, Some(said.into())),
            _ => there(&format!("pro-{}", &j.from_url[LINK.len()..])),
        });
        let answered = Arc::new(Mutex::new(0));
        let (count, publisher) = (answered.clone(), d.pages.publisher.clone());
        d.pages.publisher = Arc::new(move |paths, jobs, stop, each| {
            *count.lock().unwrap() = 0;
            publisher(paths, jobs, stop, &mut |j, title, a| {
                *count.lock().unwrap() += 1;
                each(j, title, a)
            })
        });
        d.do_switch("pro", "manual", true).unwrap();
        run(&mut d);
        assert_eq!(*answered.lock().unwrap(), tried);
        let o = owed(&d).unwrap();
        assert_eq!((o.tries, o.done.len()), (1, 0));
        let day = chrono::DateTime::from_timestamp_millis(o.next_ms).unwrap();
        let today = day.date_naive() == chrono::Utc::now().date_naive();
        assert!(tried == 3 || !today, "after midnight: {day}");
        run(&mut d);
        assert_eq!(asked.lock().unwrap().len(), 2);
        let said = events_of(&d, "artifacts.republished");
        assert_eq!(said[0]["data"]["items"].as_array().unwrap().len(), 5);
    }
}

#[test]
fn what_will_not_pass_is_said_at_once() {
    let (mut d, _t) = daemon("pages-no", false);
    sessions_pages(&mut d, &["a.html"], |_, _| there("x"));
    d.pages.publisher = Arc::new(|_, _, _, _| anyhow::bail!("it has no Artifact tool"));
    d.do_switch("pro", "manual", true).unwrap();
    run(&mut d);
    let said = events_of(&d, "artifacts.failed");
    assert_eq!(said[0]["data"]["count"], 1);
    assert_eq!(said[0]["data"]["error"], "it has no Artifact tool");
    assert_eq!(owed(&d), None);
}

/// The thread of a run stops on an error of its own: the run is over, and the next switch has one.
#[test]
fn a_run_that_stops_on_an_error_leaves_its_place() {
    let (mut d, _t) = daemon("pages-panic", false);
    sessions_pages(&mut d, &["a.html"], |_, _| there("x"));
    d.pages.publisher = Arc::new(|_, _, _, _| panic!("a bug"));
    d.do_switch("pro", "manual", true).unwrap();
    run(&mut d);
    assert!(!d.pages.running());
    let said = events_of(&d, "artifacts.failed");
    assert_eq!(said[0]["data"]["error"], "the run failed");
    d.do_switch("perso", "manual", true).unwrap();
    assert_eq!(owed(&d).unwrap().to, "perso");
}

/// The next account's requests leave with its own sign-in: a page still going would land there.
#[test]
fn a_switch_ends_the_run_of_the_account_before() {
    let (mut d, _t) = daemon("pages-stop", false);
    let (began, begins) = std::sync::mpsc::channel();
    sessions_pages(&mut d, &["a.html", "b.html"], |_, _| there("x"));
    d.pages.publisher = Arc::new(move |_, jobs, stop, each| {
        assert!(each(&jobs[0], None, there("pro-a")));
        began.send(()).unwrap();
        while !stop() {
            std::thread::sleep(Duration::from_millis(5));
        }
        anyhow::bail!(Stopped)
    });
    d.do_switch("pro", "manual", true).unwrap();
    owed_now(&mut d);
    d.pages_tick();
    begins.recv_timeout(Duration::from_secs(10)).unwrap();
    d.do_switch("perso", "manual", true).unwrap();
    assert!(!d.pages.running());
    assert_eq!(owed(&d).unwrap().to, "perso");
    let said = events_of(&d, "artifacts.republished");
    assert_eq!(said[0]["data"]["to"], "pro");
    assert_eq!(said[0]["data"]["items"].as_array().unwrap().len(), 1);
    let reg = d.pages.registry.lock().unwrap();
    let copies: Vec<_> = reg.copies.iter().map(|c| c.account.as_str()).collect();
    assert_eq!(copies, ["pro"]);
}

/// Claude Code renews the account's token as the run ends: the switch does not wait for it.
#[test]
fn a_run_that_ends_late_says_nothing_of_the_next_account() {
    let (mut d, _t) = daemon("pages-late", false);
    let (ends, end) = std::sync::mpsc::channel::<()>();
    let (began, begins) = std::sync::mpsc::channel();
    sessions_pages(&mut d, &["a.html"], |_, _| there("x"));
    let end = Mutex::new(end);
    d.pages.publisher = Arc::new(move |_, jobs, _, each| {
        assert!(each(&jobs[0], None, there("pro-a")));
        let _ = began.send(());
        let _ = end.lock().unwrap().recv();
        Ok(())
    });
    d.do_switch("pro", "manual", true).unwrap();
    owed_now(&mut d);
    d.pages_tick();
    begins.recv_timeout(Duration::from_secs(10)).unwrap();
    d.do_switch("perso", "manual", true).unwrap();
    assert!(d.pages.running());
    ends.send(()).unwrap();
    while d.pages.running() {
        std::thread::sleep(Duration::from_millis(5));
        d.pages_tick();
    }
    let said = events_of(&d, "artifacts.republished");
    assert_eq!((said.len(), &said[0]["data"]["to"]), (1, &json!("pro")));
    let o = owed(&d).unwrap();
    assert_eq!((o.to.as_str(), o.done.len(), o.tries), ("perso", 0, 0));
    assert_eq!(told(&d), None);
}

/// A /login in Claude Code while a page goes: nobody knows whose it is.
#[test]
fn a_page_that_went_as_the_account_changed_by_hand_is_not_noted() {
    let (mut d, _t) = daemon("pages-hand", false);
    let place = d.paths.main.clone();
    sessions_pages(&mut d, &["a.html"], move |_, _| {
        login(&place, "perso");
        there("whose")
    });
    d.do_switch("pro", "manual", true).unwrap();
    run(&mut d);
    assert_eq!(d.pages.registry.lock().unwrap().copies, vec![]);
    assert!(events_of(&d, "artifacts.republished").is_empty());
}

/// A /login in Claude Code: the pages published since are that account's, which gets the others.
#[test]
fn an_account_changed_by_hand_counts_like_a_switch() {
    let (mut d, _t) = daemon("pages-seen", false);
    d.settings.republish_artifacts = true;
    d.settings.auto_switch = false;
    d.accounts_tick();
    d.pages_tick();
    login(&d.paths.main, "pro");
    d.accounts_tick();
    d.accounts_tick();
    let said = events_of(&d, "account.changed");
    assert_eq!(said.len(), 1);
    assert_eq!(said[0]["data"], json!({"from": "perso", "to": "pro"}));
    assert_eq!(owed(&d).unwrap().to, "pro");
    // While no service runs: known at the start, once.
    let paths = d.paths.clone();
    let after = |d: Daemon| {
        let mut d = restarted(d);
        d.accounts_tick();
        d.pages_tick();
        d.pages_tick();
        let said = events_of(&d, "account.changed").len();
        (d, said)
    };
    let (d, said) = after(d);
    assert_eq!(said, 0, "it is the one the last service knew");
    login(&paths.main, "perso");
    let (d, said) = after(d);
    assert_eq!(said, 1);
    // A switch is not one.
    login(&paths.account_slot("pro"), "pro");
    let mut d = d;
    d.do_switch("pro", "manual", true).unwrap();
    d.accounts_tick();
    d.pages_tick();
    assert_eq!(events_of(&d, "account.changed").len(), 1);
}

/// A service that starts again (an update) with pages owed, and several sessions open.
#[test]
fn every_session_has_its_pages_after_a_restart() {
    let (mut d, _t) = daemon("pages-all", false);
    sessions_pages(&mut d, &["a.html"], |_, _| there("x"));
    let project = d.paths.main.dir.join("projects/p");
    let one = std::fs::read_to_string(project.join("s1.jsonl")).unwrap();
    std::fs::write(project.join("b.html"), "<title>b.html</title>").unwrap();
    std::fs::write(project.join("s2.jsonl"), one.replace("a.html", "b.html")).unwrap();
    introduces(&mut d, "s2");
    d.do_switch("pro", "manual", true).unwrap();
    let mut d = restarted(d);
    d.settings.republish_artifacts = true;
    let asked: Arc<Mutex<Vec<usize>>> = Default::default();
    let count = asked.clone();
    d.pages.publisher = Arc::new(move |_, jobs, _, each| {
        count.lock().unwrap().push(jobs.len());
        for j in jobs {
            each(
                j,
                None,
                there(&format!("pro-{}", &j.from_url[LINK.len()..])),
            );
        }
        Ok(())
    });
    introduces(&mut d, "s1");
    run(&mut d);
    assert!(
        asked.lock().unwrap().is_empty(),
        "the other one is not there yet"
    );
    introduces(&mut d, "s2");
    long_ago(&mut d);
    run(&mut d);
    assert_eq!(*asked.lock().unwrap(), [2]);
}

/// The service is asked to end while a page goes: what is there is noted, the next one goes on with the rest.
#[test]
fn a_service_that_ends_notes_what_its_run_did() {
    let (mut d, _t) = daemon("pages-end", false);
    sessions_pages(&mut d, &["a.html", "b.html"], |_, _| there("x"));
    let (began, begins) = std::sync::mpsc::channel();
    d.pages.publisher = Arc::new(move |_, jobs, stop, each| {
        let _ = began.send(());
        while !stop() {
            std::thread::sleep(Duration::from_millis(5));
        }
        // The page it was at.
        assert!(each(&jobs[0], None, there("pro-a")));
        anyhow::bail!(Stopped)
    });
    d.do_switch("pro", "manual", true).unwrap();
    owed_now(&mut d);
    d.pages_tick();
    begins.recv_timeout(Duration::from_secs(10)).unwrap();
    d.run(&|| true).unwrap();
    assert!(!d.pages.running());
    let said = events_of(&d, "artifacts.republished");
    assert_eq!(said[0]["data"]["items"].as_array().unwrap().len(), 1);
    let kept = Registry::load(&d.paths);
    assert_eq!(
        (kept.copies.len(), kept.owed.unwrap().to.as_str()),
        (1, "pro")
    );
}

#[test]
fn the_sessions_have_a_minute_to_say_who_they_are() {
    let (mut d, _t) = daemon("pages-born", false);
    d.settings.republish_artifacts = true;
    d.do_switch("pro", "manual", true).unwrap();
    run(&mut d);
    assert!(owed(&d).is_some(), "the service has just started");
    d.pages.born = Instant::now() - Duration::from_secs(80);
    run(&mut d);
    assert_eq!(owed(&d), None);
    assert!(
        events_of(&d, "artifacts.failed").is_empty(),
        "no session is open"
    );
    // Without the mod no session is ever seen: the option does nothing, which is said once.
    d.mods.lock().unwrap().status = Some(Default::default());
    for _ in 0..2 {
        d.pages_owed(None, "pro", false);
        run(&mut d);
    }
    let said = events_of(&d, "artifacts.failed");
    assert!(said[0]["data"]["error"].as_str().unwrap().contains("mod"));
    assert_eq!(d.pages.registry.lock().unwrap().told.len(), 1);
    // The setting off: nothing is owed.
    d.settings.republish_artifacts = false;
    d.do_switch("perso", "manual", true).unwrap();
    assert_eq!(owed(&d), None);
}
