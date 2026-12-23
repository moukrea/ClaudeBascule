use super::*;
use serde_json::json;

/// A scratch folder removed at the end of the test.
struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn paths(tag: &str) -> (Paths, Tmp) {
    let root = std::env::temp_dir().join(format!("bascule-update-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut p = Paths::from_env();
    p.state = root.join("state");
    std::fs::create_dir_all(&p.state).unwrap();
    (p, Tmp(root))
}

const HOUR: i64 = 3_600_000;
const NOW: i64 = 1_000_000_000_000;

#[test]
fn versions() {
    assert_eq!(parse_version("v1.2.3"), Some((1, 2, 3)));
    assert_eq!(parse_version("0.4.0-rc.1"), Some((0, 4, 0)));
    assert!(newer("v0.2.0", "0.1.9"));
    assert!(!newer("v0.1.0", "0.1.0"));
    assert!(newer("1.0.0", "0.9.12"));
}

#[test]
fn notes_of_every_missed_version() {
    let r = |t: &str, b: &str| Release {
        tag: t.into(),
        body: b.into(),
        ..Default::default()
    };
    let list = vec![
        r(
            "v0.4.0",
            "## New\n- browser\n- the README screenshots\nInstall or update: see the README",
        ),
        r("v0.3.0", "## New\n- waits"),
        r("v0.2.2", "## Fixes\n- x"),
    ];
    let n = notes_since(&list, "0.2.2");
    assert!(n.starts_with("# 0.4.0\n## New\n- browser\n- the README screenshots\n"));
    assert!(n.contains("# 0.3.0\n## New\n- waits"));
    assert!(!n.contains("0.2.2") && !n.contains("Install or update"));
}

#[test]
fn a_release_taken_back_or_without_this_systems_archive_is_not_offered() {
    let files =
        |names: &[&str]| -> Vec<Value> { names.iter().map(|n| json!({"name": n})).collect() };
    let v = json!([
        {"tag_name": "v0.21.0", "prerelease": true, "assets": files(&[ARCHIVE, INSTALLER])},
        {"tag_name": "v0.20.0", "draft": true, "assets": files(&[ARCHIVE, INSTALLER])},
        {"tag_name": "v0.19.1", "assets": files(&["SHA256SUMS", INSTALLER])},
        {"tag_name": "nightly", "assets": files(&[ARCHIVE, INSTALLER])},
        {"tag_name": "v0.18.1", "assets": files(&[ARCHIVE, INSTALLER])},
        {"tag_name": "v0.19.0", "body": "b", "published_at": "2026-12-22T10:00:00Z",
            "html_url": "https://x", "assets": files(&[INSTALLER, ARCHIVE, "SHA256SUMS"])},
    ]);
    let list = parse_releases(&v);
    let tags: Vec<&str> = list.iter().map(|r| r.tag.as_str()).collect();
    assert_eq!(tags, ["v0.19.0", "v0.18.1"]);
    assert_eq!(list[0].published_at, Some(1_797_933_600_000));
}

fn state(current: &str, latest: &str) -> UpdateState {
    UpdateState {
        current: current.into(),
        latest: Some(latest.into()),
        available: newer(latest, current),
        published_at: Some(NOW - 10 * HOUR),
        answered_at: Some(NOW),
        ..Default::default()
    }
}

/// What is due on a machine where nothing is wrong, except what `change` says.
fn due_with<'a>(st: &UpdateState, change: impl FnOnce(&mut Here<'a>)) -> Option<String> {
    let mut here = Here {
        last: None,
        bad: &[],
        whole: true,
        share_ms: HOUR,
        now_ms: NOW,
    };
    change(&mut here);
    due(st, &here)
}

#[test]
fn a_newer_release_is_installed_once_and_a_failed_one_a_day_later() {
    let st = state("0.16.1", "0.17.0");
    assert_eq!(due_with(&st, |_| ()).as_deref(), Some("0.17.0"));
    assert_eq!(due_with(&state("0.17.0", "0.17.0"), |_| ()), None);
    // An update under way (the service's or the button's): none of its own.
    let mut a = attempt(None, "0.17.0", true, NOW - 1000);
    assert_eq!(due_with(&st, |h| h.last = Some(&a)), None);
    a.fail("exit 1".into(), Cause::Install, NOW);
    assert_eq!(due_with(&st, |h| h.last = Some(&a)), None);
    let day = due_with(&st, |h| {
        h.last = Some(&a);
        h.now_ms = NOW + RETRY_MS;
    });
    assert_eq!(day.as_deref(), Some("0.17.0"));
    // A newer release than the one that failed goes at once.
    let next = due_with(&state("0.16.1", "0.17.1"), |h| h.last = Some(&a));
    assert_eq!(next.as_deref(), Some("0.17.1"));
    // A failure noted by a version from before `again_ms`.
    let old: Attempt = serde_json::from_value(json!({"from": "0.16.1", "to": "0.17.0",
        "at_ms": NOW, "auto": true, "failed": "the installer stopped (exit code 1)"}))
    .unwrap();
    assert_eq!(due_with(&st, |h| h.last = Some(&old)), None);
    let day = due_with(&st, |h| {
        h.last = Some(&old);
        h.now_ms = NOW + RETRY_MS;
    });
    assert_eq!(day.as_deref(), Some("0.17.0"));
}

/// Going back holds: a version that did not work here never comes back by itself, only a newer one.
#[test]
fn a_version_that_did_not_work_here_is_never_installed_again_on_its_own() {
    let bad = ["0.19.0".to_string()];
    let st = state("0.18.1", "0.19.0");
    let again = due_with(&st, |h| {
        h.bad = &bad;
        h.now_ms = NOW + 365 * RETRY_MS;
    });
    assert_eq!(again, None);
    let next = due_with(&state("0.18.1", "0.19.1"), |h| h.bad = &bad);
    assert_eq!(next.as_deref(), Some("0.19.1"));
}

/// `tools/dev-install.sh` installs a build of this checkout like a release, in the same folder.
#[test]
fn a_build_from_source_is_not_replaced_by_the_last_release() {
    let st = state("0.0.0", "0.17.0");
    assert_eq!(due_with(&st, |h| h.whole = false), None);
    assert!(from_source("0.0.0") && !from_source("0.0.1"));
}

#[test]
fn a_failure_of_the_network_is_tried_again_within_minutes() {
    let st = state("0.16.1", "0.17.0");
    let mut a = attempt(None, "0.17.0", true, NOW);
    let mut at = NOW;
    for minutes in [5, 15, 60, 60] {
        a = attempt(Some(&a), "0.17.0", true, at);
        a.fail("GitHub unreachable".into(), Cause::Network, at);
        let due_at = |t: i64| {
            due_with(&st, |h| {
                h.last = Some(&a);
                h.now_ms = t;
            })
        };
        assert_eq!(due_at(at + minutes * 60_000 - 1), None, "{minutes}");
        at += minutes * 60_000;
        assert_eq!(due_at(at).as_deref(), Some("0.17.0"), "{minutes}");
    }
    // Nobody hears of it, until the machine has been behind for three days.
    assert_eq!(a.tell(at), None);
    assert_eq!(a.tell(NOW + BEHIND_MS), Some("update_behind"));
    assert_eq!(a.tell(NOW + BEHIND_MS + HOUR), None);
}

#[test]
fn a_version_that_does_not_install_is_told_once_then_three_days_later() {
    let mut a = attempt(None, "0.17.0", true, NOW);
    a.fail("exit 1".into(), Cause::Install, NOW);
    assert_eq!(a.tell(NOW), Some("update_failed"));
    for day in 1..5 {
        let at = NOW + day * RETRY_MS;
        a = attempt(Some(&a), "0.17.0", true, at);
        a.fail("exit 1".into(), Cause::Install, at);
        let want = (day == 3).then_some("update_behind");
        assert_eq!(a.tell(at), want, "day {day}");
    }
    // Another version starts anew; a full disk has its own words, and is tried again soon.
    let mut b = attempt(Some(&a), "0.18.0", true, NOW);
    b.fail("no room".into(), Cause::Room, NOW);
    assert_eq!(b.tell(NOW), Some("update_no_room"));
    assert_eq!(b.again_ms, Some(NOW + HOUR));
}

/// Machines do not all take a release at once, and each has its turn within three hours.
#[test]
fn each_machine_waits_its_own_part_of_three_hours() {
    let mut st = state("0.18.1", "0.19.0");
    st.published_at = Some(NOW);
    let at = |ms: i64| {
        due_with(&st, |h| {
            h.share_ms = 2 * HOUR;
            h.now_ms = NOW + ms;
        })
    };
    assert_eq!(at(2 * HOUR - 1), None);
    assert_eq!(at(2 * HOUR).as_deref(), Some("0.19.0"));
    // A machine on a version it should not run does not wait.
    let bad = ["0.18.1".to_string()];
    let now = due_with(&st, |h| h.bad = &bad);
    assert_eq!(now.as_deref(), Some("0.19.0"));
    // Shares are spread, stay the same for a machine and a version, and change with the version.
    let shares: Vec<i64> = (0..300)
        .map(|i| share_ms(&format!("m{i}"), "0.19.0"))
        .collect();
    assert!(shares.iter().all(|s| (0..SHARE_MS).contains(s)));
    for third in 0..3 {
        let n = shares.iter().filter(|s| **s / HOUR == third).count();
        assert!((60..140).contains(&n), "{n} of 300 in hour {third}");
    }
    assert_eq!(share_ms("m1", "v0.19.0"), share_ms("m1", "0.19.0"));
    assert_ne!(share_ms("m1", "0.19.1"), share_ms("m1", "0.19.0"));
}

/// GitHub's website gives the version and no date (its API refuses): the date said before holds, else
/// the turn of each machine counts from when it heard of that release.
#[test]
fn a_release_without_a_date_does_not_go_everywhere_at_once() {
    let answer = |latest: &str, at: i64, date: Option<i64>| UpdateState {
        checked_at: Some(at),
        published_at: date,
        ..state("0.18.1", latest)
    };
    let due_at = |st: &UpdateState, ms: i64| due_with(st, |h| h.now_ms = NOW + ms).is_some();
    let mut st = UpdateState::default();
    st.refresh(answer("0.19.0", NOW, None));
    assert!(!due_at(&st, HOUR - 1));
    // Heard again, or not: the same turn.
    st.refresh(answer("0.19.0", NOW + HOUR / 2, None));
    st.refresh(UpdateState {
        current: "0.18.1".into(),
        checked_at: Some(NOW + HOUR / 2),
        ..Default::default()
    });
    assert!(!due_at(&st, HOUR - 1) && due_at(&st, HOUR));
    // The date, once it is known, is not forgotten; another version has a turn of its own.
    st.refresh(answer("0.19.0", NOW + HOUR, Some(NOW - 2 * HOUR)));
    st.refresh(answer("0.19.0", NOW + HOUR, None));
    assert_eq!(st.published_at, Some(NOW - 2 * HOUR));
    assert!(due_at(&st, 0));
    st.refresh(answer("0.19.1", NOW + HOUR, None));
    assert_eq!(st.published_at, None);
    assert!(!due_at(&st, 2 * HOUR - 1) && due_at(&st, 2 * HOUR));
}

/// An install cut half-way (the computer was turned off) is finished by itself.
#[test]
fn a_version_half_installed_is_installed_again() {
    let st = state("0.18.0", "0.18.0");
    assert_eq!(due_with(&st, |_| ()), None);
    let half = due_with(&st, |h| h.whole = false);
    assert_eq!(half.as_deref(), Some("0.18.0"));
    // A newer release does it as well.
    let next = due_with(&state("0.18.0", "0.18.1"), |h| h.whole = false);
    assert_eq!(next.as_deref(), Some("0.18.1"));
    // The failure of that install holds it for a day, as any other.
    let mut a = attempt(None, "0.18.0", true, NOW);
    a.fail("exit 1".into(), Cause::Install, NOW);
    let again = due_with(&st, |h| {
        h.whole = false;
        h.last = Some(&a);
    });
    assert_eq!(again, None);
}

fn ended(code: i32, said: &str) -> Option<Ended> {
    Some(Ended::parse(&format!("{code}\n"), said))
}

#[test]
fn an_update_is_installed_running_or_failed() {
    let a = Attempt {
        from: "0.16.1".into(),
        to: "0.17.0".into(),
        at_ms: NOW,
        auto: true,
        ..Default::default()
    };
    let soon = Duration::from_secs(5);
    let at = |current: &str, e: Option<Ended>, lived: Duration, whole: bool, ms: i64| {
        outcome(&a, current, e.as_ref(), lived, whole, NOW + ms)
    };
    // On the new version, while the installer makes sure of it; then installed.
    assert_eq!(at("0.17.0", None, soon, true, 5000), Outcome::Running);
    assert_eq!(
        at("0.17.0", None, PROVEN, true, 125_000),
        Outcome::Installed
    );
    assert_eq!(
        at("0.17.0", ended(0, ""), soon, true, 70_000),
        Outcome::Installed
    );
    // The button installs the latest release, which may be newer than the one it offered.
    assert_eq!(
        at("0.17.1", ended(0, ""), soon, true, 5000),
        Outcome::Installed
    );
    // On the old one: the installer runs, or the service is about to be replaced.
    assert_eq!(at("0.16.1", None, soon, true, 5000), Outcome::Running);
    assert_eq!(
        at("0.16.1", ended(0, ""), soon, true, 5000),
        Outcome::Running
    );
    assert_eq!(
        at("0.16.1", ended(1, ""), soon, true, 5000),
        Outcome::Failed("the installer stopped (exit code 1)".into(), Cause::Install)
    );
    assert_eq!(
        at("0.16.1", None, soon, true, INSTALL_TIMEOUT_MS + 1),
        Outcome::Failed("the installer did not finish".into(), Cause::Install)
    );
    // Its last line says why, with or without a terminal's colours.
    let said =
        "Downloading…\n\u{1b}[31mError: not enough room on the disk: 80 MB are needed\u{1b}[0m\n\n";
    assert_eq!(
        at("0.16.1", ended(3, said), soon, true, 5000),
        Outcome::Failed(
            "not enough room on the disk: 80 MB are needed".into(),
            Cause::Room
        )
    );
    for (code, cause) in [
        (75, Cause::Network),
        (4, Cause::Back),
        (5, Cause::Back),
        (6, Cause::Install),
    ] {
        assert_eq!(ended(code, "").unwrap().cause(), cause);
    }
    // An installer that could not start, or found no room to write its code, says so.
    for (text, why) in [
        (
            "the installer could not start: x",
            "the installer could not start: x",
        ),
        ("\n", "the installer stopped"),
    ] {
        let e = Ended::parse(text, "Error: older");
        assert_eq!((e.code, e.why.as_str()), (-1, why));
    }
}

/// `bascule` was replaced, then the installer stopped (no room for the window, a power cut): the
/// version runs, and the rest is not there.
#[test]
fn an_update_cut_after_the_first_program_is_not_installed() {
    let a = attempt(None, "0.18.0", true, NOW);
    let a = Attempt {
        from: "0.17.0".into(),
        ..a
    };
    let e = ended(1, "");
    let half = outcome(&a, "0.18.0", e.as_ref(), PROVEN, false, NOW + 1000);
    assert!(
        matches!(half, Outcome::Failed(_, Cause::Install)),
        "{half:?}"
    );
    let whole = outcome(&a, "0.18.0", e.as_ref(), PROVEN, true, NOW + 1000);
    assert_eq!(whole, Outcome::Installed);
    // The same version installed again: only the installer says when it is done.
    let again = Attempt {
        from: "0.18.0".into(),
        ..a
    };
    let look = |e: Option<Ended>, whole: bool| {
        outcome(&again, "0.18.0", e.as_ref(), PROVEN, whole, NOW + 1000)
    };
    assert_eq!(look(None, false), Outcome::Running);
    assert_eq!(look(ended(0, ""), true), Outcome::Installed);
    // It did not help (a folder of another user's): not again before a day, then a week, and
    // nobody is told that the version they run is not installed.
    let failed = look(ended(0, ""), false);
    assert!(
        matches!(failed, Outcome::Failed(_, Cause::Install)),
        "{failed:?}"
    );
    let mut a = again;
    a.fail("x".into(), Cause::Install, NOW);
    assert_eq!((a.again_ms, a.tell(NOW)), (Some(NOW + RETRY_MS), None));
    let mut a = attempt(Some(&a), "0.18.0", true, NOW + RETRY_MS);
    a.from = "0.18.0".into();
    a.fail("x".into(), Cause::Install, NOW + RETRY_MS);
    assert_eq!(a.again_ms, Some(NOW + 8 * RETRY_MS));
    assert_eq!(a.tell(NOW + BEHIND_MS), None);
}

#[test]
fn a_check_github_did_not_answer_forgets_nothing() {
    let mut st = state("0.16.1", "0.17.0");
    st.installing = Some("0.17.0".into());
    st.installed = Some(attempt(None, "0.16.1", true, NOW));
    st.notes = Some("notes".into());
    st.refresh(state("0.16.1", "0.17.1"));
    assert_eq!(st.latest.as_deref(), Some("0.17.1"));
    assert_eq!(st.installing.as_deref(), Some("0.17.0"));
    assert_eq!(st.installed.as_ref().unwrap().to, "0.16.1");
    let silence = || UpdateState {
        current: "0.16.1".into(),
        checked_at: Some(NOW + HOUR),
        error: Some("GitHub unreachable".into()),
        ..Default::default()
    };
    st.refresh(silence());
    st.refresh(silence());
    assert_eq!(st.latest.as_deref(), Some("0.17.1"));
    assert!(st.available && st.published_at.is_some() && st.error.is_some());
    assert_eq!((st.silent, st.answered_at), (2, Some(NOW)));
    // Asked again after a minute, two, five… and an hour once it answered.
    let minutes: Vec<u64> = (0..8).map(|n| next_check(n).as_secs() / 60).collect();
    assert_eq!(minutes, [60, 1, 2, 5, 15, 60, 60, 60]);
    st.refresh(state("0.16.1", "0.16.1"));
    assert!(!st.available && st.silent == 0 && st.error.is_none());
}

#[test]
fn an_attempt_survives_the_restart() {
    let (p, _t) = paths("attempt");
    assert!(load_attempt(&p).is_none() && Ended::read(&p).is_none());
    std::fs::write(exit_file(&p), "1").unwrap();
    let a = begin(&p, "v0.99.0", true).unwrap();
    assert_eq!(
        (a.to.as_str(), a.from.as_str()),
        ("0.99.0", env!("CARGO_PKG_VERSION"))
    );
    assert!(Ended::read(&p).is_none(), "the last exit code is forgotten");
    assert_eq!(load_attempt(&p), Some(a));
    std::fs::write(exit_file(&p), "4\n").unwrap();
    std::fs::write(log_file(&p), "x\nError: back to 0.18.1\n").unwrap();
    let e = Ended::read(&p).unwrap();
    assert_eq!((e.code, e.why.as_str()), (4, "back to 0.18.1"));
    forget_attempt(&p);
    assert!(load_attempt(&p).is_none() && Ended::read(&p).is_none());
}

/// The tests run from the build folder: that copy never updates itself, nor does a service on a
/// test's folders.
#[test]
fn only_the_installed_copy_updates_itself() {
    assert!(!installed_copy());
}
