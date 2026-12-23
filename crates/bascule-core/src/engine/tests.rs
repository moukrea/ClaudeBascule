//! Situations: what each account has, what the sessions need, and what Claude Code should do. The
//! ones named by a day are real mornings of two machines (November and December 2026).

use super::*;

mod refills;

const NOW: i64 = 1_797_000_000_000;
const HOUR: i64 = HOUR_MS;
const DAY: i64 = 24 * HOUR;
const FABLE: &str = "claude-fable-5-2";
const OPUS: &str = "claude-opus-5-5";

/// Windows as (name, percent, reset in ms from now; 0: not told).
fn usage(ws: &[(&str, f64, i64)]) -> Usage {
    let iso = |ms: i64| {
        chrono::DateTime::from_timestamp_millis(NOW + ms)
            .unwrap()
            .to_rfc3339()
    };
    Usage {
        fetched_at: NOW,
        windows: ws
            .iter()
            .map(|(n, p, r)| Window {
                name: n.to_string(),
                percent: *p,
                resets_at: (*r != 0).then(|| iso(*r)),
                active: false,
                severity: None,
            })
            .collect(),
        resets: None,
    }
}

/// A Max 20x with these windows, read now, resting and signed in for two weeks.
fn acc(name: &str, ws: &[(&str, f64, i64)]) -> Candidate {
    Candidate {
        name: name.into(),
        available: true,
        usage: Some(usage(ws)),
        trust: Trust::Fresh,
        size: 20.0,
        ends: Some(NOW + 14 * DAY),
    }
}

/// An account's five hours and week, with ordinary resets.
fn at(name: &str, five_hour: f64, week: f64) -> Candidate {
    acc(
        name,
        &[
            ("five_hour", five_hour, 3 * HOUR),
            ("seven_day", week, 4 * DAY),
        ],
    )
}

fn out(name: &str) -> Candidate {
    Candidate {
        available: false,
        usage: None,
        trust: Trust::Unknown,
        ..acc(name, &[])
    }
}

/// Everything around a decision but the accounts.
struct World {
    settings: Settings,
    marks: ExhaustedMap,
    need: Need,
    accepted: Vec<String>,
    signed_out: bool,
    automatic: bool,
    just_switched: bool,
    /// The setting for the offered resets, whether sessions need an account, the offers left out.
    resets: Mode,
    wanted: bool,
    left_out: Vec<String>,
}

fn world() -> World {
    World {
        settings: Settings::default(),
        marks: ExhaustedMap::new(),
        need: Need::default(),
        accepted: vec![],
        signed_out: false,
        automatic: true,
        just_switched: false,
        resets: Mode::Never,
        wanted: true,
        left_out: vec![],
    }
}

impl World {
    fn working(mut self, models: &[&str]) -> Self {
        self.need.working = models.iter().map(|m| m.to_string()).collect();
        self
    }

    fn waiting(mut self, models: &[&str]) -> Self {
        self.need.waiting = models.iter().map(|m| m.to_string()).collect();
        self
    }

    fn marked(mut self, name: &str, window: &str, back: i64) -> Self {
        let e = self.marks.entry(name.into()).or_default();
        e.mark(window, NOW + back, NOW - 10 * 60_000);
        self
    }

    fn decide(&self, own: &Candidate, others: &[Candidate]) -> Decision {
        self.decide_at(NOW, own, others)
    }

    fn decide_at(&self, now: i64, own: &Candidate, others: &[Candidate]) -> Decision {
        decide(&Situation {
            now,
            settings: &self.settings,
            active: Some(own),
            signed_out: self.signed_out,
            others,
            marks: &self.marks,
            need: &self.need,
            accepted: &self.accepted,
            automatic: self.automatic,
            just_switched: self.just_switched,
            refills: Refills {
                mode: self.resets,
                wanted: self.wanted,
                out: &self.left_out,
            },
        })
    }
}

fn to(d: &Decision) -> &str {
    d.go.as_ref().map_or("", |p| p.to.as_str())
}

/// Who comes back first, and in how long.
fn back(d: &Decision) -> Option<(String, i64)> {
    let b = d.stuck.as_ref()?.back.clone()?;
    Some((b.0, b.1 - NOW))
}

const MARGIN: i64 = 120_000;

// ---- before a limit --------------------------------------------------------------------------

#[test]
fn an_account_with_room_is_kept() {
    let d = world().decide(&at("x", 94.0, 90.0), &[at("y", 0.0, 0.0)]);
    assert_eq!(d, Decision::default());
}

#[test]
fn over_the_threshold_claude_code_goes_where_every_window_has_room() {
    // 27 November: from a week over the threshold to five hours that soon were, and back, four
    // times in two hours.
    let x = at("x", 96.0, 50.0);
    let d = world().decide(&x, &[at("y", 10.0, 97.0)]);
    assert_eq!(to(&d), "", "y's week is over the threshold too");
    assert_eq!(d.near, vec![("five_hour".to_string(), 96.0)]);
    let d = world().decide(&x, &[at("y", 10.0, 97.0), at("z", 60.0, 60.0)]);
    assert_eq!(to(&d), "z");
    assert_eq!(
        d.go.unwrap().cause,
        Cause::Over(vec![("five_hour".into(), 96.0)])
    );
}

#[test]
fn a_switch_before_the_limit_gains_at_least_a_few_points() {
    for (x, y, goes) in [
        // Under the threshold, but the next switch would come at once.
        (95.0, 94.0, false),
        (95.0, 92.0, true),
        // 11 December: 96 % and 96 %, then 99 %: the session stopped at 100 %, and Claude Code went
        // to that account all the same.
        (96.0, 95.0, false),
        (97.0, 96.0, false),
        (98.0, 96.0, false),
        (99.0, 96.0, true),
        (99.0, 95.0, true),
        (98.0, 95.0, true),
        // Not close to the wall yet: both over the threshold, nothing to gain.
        (97.0, 95.5, false),
    ] {
        let d = world().decide(&at("x", 5.0, x), &[at("y", 5.0, y), at("z", 5.0, 100.0)]);
        assert_eq!(to(&d) == "y", goes, "{x} % against {y} %: {d:?}");
        assert_eq!(d.near.is_empty(), goes, "{x} % against {y} %");
    }
    // With a low threshold, far from the wall: another account over it is no place to go.
    let mut w = world();
    w.settings.threshold_percent = 80.0;
    let d = w.decide(&at("x", 5.0, 90.0), &[at("y", 5.0, 85.0)]);
    assert_eq!((to(&d), d.near.len()), ("", 1));
}

/// Three points of a large plan's week are hours of work, those of a small plan's five hours minutes.
#[test]
fn before_a_limit_an_account_is_not_left_for_one_that_lasts_less() {
    let own = at("x", 5.0, 95.0);
    let small = Candidate {
        size: 1.0,
        ..at("y", 91.0, 20.0)
    };
    let ends = Candidate {
        ends: Some(NOW + 5 * 60_000),
        ..at("y", 5.0, 5.0)
    };
    for y in [small, ends] {
        let d = world().decide(&own, std::slice::from_ref(&y));
        assert_eq!((to(&d), d.near.len()), ("", 1), "{y:?}");
        // At the limit it is better than nothing.
        assert_eq!(to(&world().decide(&at("x", 5.0, 100.0), &[y])), "y");
    }
}

/// About to be full, Claude Code goes where it would go right after: on older numbers too, and by the
/// room to the wall, whatever the threshold of each window.
#[test]
fn about_to_reach_the_limit_claude_code_goes_where_it_would_at_the_limit() {
    let old = Candidate {
        trust: Trust::Old,
        ..at("y", 5.0, 30.0)
    };
    assert_eq!(
        to(&world().decide(&at("x", 5.0, 97.0), std::slice::from_ref(&old))),
        ""
    );
    assert_eq!(to(&world().decide(&at("x", 5.0, 99.0), &[old])), "y");
    let mut w = world();
    w.settings.thresholds.insert("five_hour".into(), 80.0);
    let y = [at("y", 85.0, 20.0)];
    assert_eq!(to(&w.decide(&at("x", 5.0, 99.0), &y)), "y");
    assert_eq!(to(&w.decide(&at("x", 5.0, 96.0), &y)), "");
}

#[test]
fn close_to_the_limit_with_the_others_signed_out_claude_code_stays() {
    // 20 and 21 December: 97 % of the week, the four others signed out.
    let own = acc(
        "added",
        &[
            ("seven_day", 97.0, 3 * DAY),
            ("model:Fable", 100.0, 3 * DAY),
        ],
    );
    let d = world()
        .working(&[OPUS])
        .decide(&own, &[out("a"), out("b"), out("c"), out("d")]);
    assert_eq!(d.near, vec![("seven_day".to_string(), 97.0)]);
    assert!(d.go.is_none() && d.stuck.is_none());
}

#[test]
fn the_threshold_is_each_windows_own() {
    let mut w = world();
    w.settings.thresholds.insert("five_hour".into(), 80.0);
    let d = w.decide(&at("x", 81.0, 10.0), &[at("y", 10.0, 90.0)]);
    assert_eq!(to(&d), "y", "90 % of a week is under its 95 %");
    let d = w.decide(&at("x", 81.0, 10.0), &[at("y", 79.5, 10.0)]);
    assert_eq!(to(&d), "", "half a point under its own threshold");
}

#[test]
fn soon_after_a_switch_only_a_limit_makes_another_one() {
    let mut w = world();
    w.just_switched = true;
    let y = [at("y", 1.0, 1.0)];
    assert_eq!(to(&w.decide(&at("x", 97.0, 1.0), &y)), "");
    assert_eq!(to(&w.decide(&at("x", 100.0, 1.0), &y)), "y");
}

#[test]
fn an_account_chosen_by_hand_is_kept_until_its_wall_is_near() {
    let mut w = world();
    w.accepted = vec!["seven_day".into()];
    let y = [at("y", 1.0, 1.0)];
    assert_eq!(w.decide(&at("x", 5.0, 96.0), &y), Decision::default());
    assert_eq!(to(&w.decide(&at("x", 96.0, 96.0), &y)), "y", "five hours");
    assert_eq!(to(&w.decide(&at("x", 5.0, 98.0), &y)), "y");
    // Full when they chose it: until a session meets the limit there.
    let full = at("x", 5.0, 100.0);
    assert_eq!(w.decide(&full, &y), Decision::default());
    assert_eq!(to(&w.marked("x", "seven_day", DAY).decide(&full, &y)), "y");
}

#[test]
fn before_a_limit_only_numbers_read_lately_count() {
    let mut y = at("y", 1.0, 1.0);
    for (trust, before, at_the_limit) in [
        (Trust::Fresh, "y", "y"),
        (Trust::Old, "", "y"),
        (Trust::Unknown, "", "y"),
    ] {
        y.trust = trust;
        if trust == Trust::Unknown {
            y.usage = None;
        }
        let y = [y.clone()];
        assert_eq!(
            to(&world().decide(&at("x", 97.0, 1.0), &y)),
            before,
            "{trust:?}"
        );
        let d = world().decide(&at("x", 100.0, 1.0), &y);
        assert_eq!(to(&d), at_the_limit, "{trust:?}");
        assert_eq!(d.go.unwrap().trust, trust);
    }
}

// ---- models ----------------------------------------------------------------------------------

#[test]
fn a_models_window_counts_only_for_that_model() {
    let own = acc(
        "x",
        &[
            ("seven_day", 81.0, DAY),
            ("model:Fable", 100.0, DAY),
            ("seven_day_opus", 97.0, DAY),
        ],
    );
    let y = [at("y", 1.0, 1.0)];
    let d = world().working(&[FABLE]).decide(&own, &y);
    assert_eq!(
        d.go.unwrap().cause,
        Cause::Over(vec![("model:Fable".into(), 100.0)])
    );
    let d = world().working(&[OPUS]).decide(&own, &y);
    assert_eq!(
        d.go.unwrap().cause,
        Cause::Over(vec![("seven_day_opus".into(), 97.0)])
    );
    assert_eq!(world().decide(&own, &y), Decision::default());
    let mut w = world().working(&[FABLE]);
    w.settings.anticipate_model_windows = false;
    assert_eq!(w.decide(&own, &y), Decision::default());
    // A session that stopped on it is another matter.
    let mut w = world().waiting(&[FABLE]);
    w.settings.anticipate_model_windows = false;
    assert_eq!(to(&w.decide(&own, &y)), "y");
}

#[test]
fn a_model_is_known_by_its_letters_and_digits() {
    let opus = [OPUS.to_string()];
    for w in [
        "model:Opus",
        "model:Opus 5.5",
        "model:Claude Opus 5.5",
        "seven_day_opus",
    ] {
        assert!(window_in_use(w, &opus), "{w}");
    }
    assert!(!window_in_use("model:Fable 5.2", &opus));
    assert!(window_in_use("model:Fable 5.2", &[FABLE.to_string()]));
    assert!(window_in_use("seven_day", &[]));
    assert!(!window_in_use("model:Fable", &[]));
}

#[test]
fn the_next_account_has_room_for_the_models_in_use() {
    let own = at("x", 100.0, 40.0);
    let full_fable = acc(
        "y",
        &[
            ("five_hour", 0.0, 5 * HOUR),
            ("seven_day", 20.0, 4 * DAY),
            ("model:Fable", 100.0, 4 * DAY),
        ],
    );
    let others = [full_fable, at("z", 20.0, 80.0)];
    for w in [
        world().working(&[FABLE]),
        world().waiting(&[FABLE]),
        // It worked a moment ago: Claude Code does not come back for it in five minutes.
        World {
            need: Need {
                lately: vec![FABLE.into()],
                ..Default::default()
            },
            ..world()
        },
    ] {
        assert_eq!(to(&w.decide(&own, &others)), "z", "{:?}", w.need);
    }
    // Nobody has Fable left: the sessions of the other models go on.
    let w = world().working(&[FABLE, OPUS]);
    assert_eq!(to(&w.decide(&own, &others[..1])), "y");
}

#[test]
fn a_models_limit_leaves_the_account_to_the_other_models() {
    // 21 November: Fable's week was full there, with room in its five hours and its week, and the
    // sessions worked with Opus: « no account left » for 4 h 48.
    let left = acc(
        "left",
        &[
            ("five_hour", 20.0, 3 * HOUR),
            ("seven_day", 56.0, 3 * DAY),
            ("model:Fable", 100.0, 3 * DAY),
        ],
    );
    let other = at("y", 30.0, 100.0);
    let gone = [left.clone(), at("third", 0.0, 100.0)];
    let w = world()
        .working(&[OPUS])
        .marked("left", "model:Fable", 3 * DAY)
        .marked("y", "seven_day", 2 * DAY);
    assert_eq!(to(&w.decide(&other, &gone)), "left");
    // Stopped on Fable there, with nobody else to go to: only Fable waits.
    let w = world()
        .working(&[OPUS])
        .waiting(&[FABLE])
        .marked("left", "model:Fable", 3 * DAY);
    let d = w.decide(&left, &[other]);
    assert_eq!(to(&d), "");
    assert!(d.stuck.as_ref().unwrap().partly);
    assert_eq!(back(&d), Some(("left".into(), 3 * DAY + MARGIN)));
    // Past its threshold, with nobody better: Opus still has room there, and does not leave it for an
    // account whose numbers are not known.
    let unread = Candidate {
        usage: None,
        trust: Trust::Unknown,
        ..acc("z", &[])
    };
    for week in [94.0, 95.0, 99.0] {
        let left = acc(
            "left",
            &[
                ("five_hour", 20.0, 3 * HOUR),
                ("seven_day", week, 3 * DAY),
                ("model:Fable", 100.0, 3 * DAY),
            ],
        );
        let d = w.decide(&left, &[at("y", 30.0, 100.0), unread.clone()]);
        assert_eq!(to(&d), "", "{week}");
        assert!(d.stuck.unwrap().partly, "{week}");
    }
}

#[test]
fn a_models_limit_ends_with_the_first_account_that_has_that_model_again() {
    let fable = |name: &str, reset: i64| {
        acc(
            name,
            &[
                ("five_hour", 5.0, 3 * HOUR),
                ("seven_day", 40.0, reset),
                ("model:Fable", 100.0, reset),
            ],
        )
    };
    let w = world()
        .waiting(&[FABLE])
        .marked("x", "model:Fable", 5 * DAY);
    let own = fable("x", 5 * DAY);
    let others = [fable("y", 4 * DAY), fable("z", DAY)];
    let d = w.decide(&own, &others);
    assert_eq!(back(&d), Some(("z".into(), DAY + MARGIN)));
    // The next day, whether z was read again or not.
    let d = w.decide_at(NOW + DAY + MARGIN + 1, &own, &others);
    assert_eq!(to(&d), "z");
    // A small plan that has the model, left for the last points of its five hours, or for minutes of
    // work while others work: it is back when they start again.
    let w = w.working(&[OPUS]);
    for five in [98.0, 94.0] {
        let small = Candidate {
            size: 1.0,
            ..acc(
                "small",
                &[
                    ("five_hour", five, 2 * HOUR),
                    ("seven_day", 30.0, 5 * DAY),
                    ("model:Fable", 40.0, 5 * DAY),
                ],
            )
        };
        let d = w.decide(&own, &[others[0].clone(), small]);
        assert_eq!(to(&d), "", "{five}");
        assert_eq!(back(&d), Some(("small".into(), 2 * HOUR + MARGIN)));
    }
}

// ---- at a limit ------------------------------------------------------------------------------

#[test]
fn at_a_limit_an_account_about_to_reach_another_one_comes_last() {
    let own = at("x", 100.0, 40.0);
    let d = world().decide(&own, &[at("y", 0.0, 99.0), at("z", 10.0, 30.0)]);
    assert_eq!(to(&d), "z");
    let d = world().decide(&own, &[at("y", 0.0, 99.0), at("z", 100.0, 30.0)]);
    assert_eq!(to(&d), "y", "a point is better than nothing");
}

#[test]
fn numbers_of_now_come_before_older_ones() {
    let own = at("x", 5.0, 100.0);
    let mut old = at("y", 0.0, 10.0);
    old.trust = Trust::Old;
    assert_eq!(
        to(&world().decide(&own, &[old.clone(), at("z", 0.0, 60.0)])),
        "z"
    );
    // One at 97 % read now, or one at 10 % read this morning.
    let d = world().decide(&own, &[old, at("z", 0.0, 97.0)]);
    assert_eq!(to(&d), "y");
}

#[test]
fn an_account_without_numbers_is_better_than_none() {
    // The usage API answered nothing since the service started.
    let unread = Candidate {
        usage: None,
        trust: Trust::Unknown,
        ..acc("y", &[])
    };
    let own = at("x", 100.0, 40.0);
    let d = world().decide(&own, std::slice::from_ref(&unread));
    assert_eq!(
        d.go,
        Some(Pick {
            to: "y".into(),
            cause: Cause::Wall(vec!["five_hour".into()]),
            trust: Trust::Unknown
        })
    );
    let d = world().decide(&own, &[unread.clone(), at("z", 90.0, 98.0)]);
    assert_eq!(to(&d), "z", "known to have room");
    // Met its limit since: not again before its end.
    let w = world().marked("y", "seven_day", DAY);
    let d = w.decide(&own, &[unread]);
    assert_eq!(back(&d), Some(("x".into(), 3 * HOUR + MARGIN)));
}

#[test]
fn an_account_billed_by_use_is_not_the_one_with_the_most_room() {
    let billed = usage(&[]);
    assert_eq!(
        trust(Some(&billed), Some("enterprise"), false, NOW, HOUR),
        Trust::Unknown
    );
    // A Max nobody used for a week has no window running either.
    assert_eq!(
        trust(Some(&billed), Some("max"), false, NOW, HOUR),
        Trust::Fresh
    );
    let ok = usage(&[("seven_day", 1.0, DAY)]);
    assert_eq!(
        trust(Some(&ok), None, false, NOW + HOUR, HOUR),
        Trust::Fresh
    );
    assert_eq!(
        trust(Some(&ok), None, false, NOW + HOUR + 1, HOUR),
        Trust::Old
    );
    assert_eq!(trust(Some(&ok), None, true, NOW, HOUR), Trust::Old);
    assert_eq!(trust(None, Some("max"), false, NOW, HOUR), Trust::Unknown);
    let mut company = acc("company", &[]);
    company.trust = Trust::Unknown;
    let d = world().decide(&at("x", 5.0, 100.0), &[company, at("max", 2.0, 5.0)]);
    assert_eq!(to(&d), "max");
}

#[test]
fn the_account_that_lasts_longest_is_taken() {
    let own = at("x", 5.0, 100.0);
    let sized = |c: Candidate, size: f64| Candidate { size, ..c };
    // A Pro at 10 % is empty within the hour.
    let d = world().decide(
        &own,
        &[
            sized(at("pro", 10.0, 10.0), 1.0),
            sized(at("max", 40.0, 40.0), 20.0),
        ],
    );
    assert_eq!(to(&d), "max");
    // The same plan and reset: the most room.
    let d = world().decide(&own, &[at("y", 5.0, 56.0), at("z", 5.0, 14.0)]);
    assert_eq!(to(&d), "z");
    // A sign-in that ends within the hour lasts as long.
    let mut ending = at("y", 0.0, 0.0);
    ending.ends = Some(NOW + HOUR);
    let d = world().decide(&own, &[ending.clone(), at("z", 40.0, 90.0)]);
    assert_eq!(to(&d), "z");
    assert_eq!(to(&world().decide(&own, &[ending])), "y");
    // Five hours nearly used that start again in ten minutes.
    let soon = acc(
        "y",
        &[("five_hour", 93.0, HOUR / 6), ("seven_day", 10.0, 6 * DAY)],
    );
    let d = world().decide(&own, &[soon, at("z", 10.0, 50.0)]);
    assert_eq!(to(&d), "y");
}

#[test]
fn what_is_left_of_a_week_that_ends_soon_goes_first() {
    let own = at("x", 5.0, 100.0);
    let week = |name: &str, percent: f64, reset: i64| {
        acc(
            name,
            &[("five_hour", 0.0, 0), ("seven_day", percent, reset)],
        )
    };
    let fresh = week("z", 10.0, 5 * DAY);
    for (y, first) in [
        // 40 % of its week left, lost tonight otherwise.
        (week("y", 60.0, 8 * HOUR), "y"),
        (week("y", 60.0, 2 * DAY), "y"),
        // Too little to be worth a switch of its own.
        (week("y", 92.0, 2 * DAY), "z"),
        // …but its week starts again before that is used.
        (week("y", 92.0, HOUR / 2), "y"),
        // Not soon.
        (week("y", 60.0, 4 * DAY), "z"),
    ] {
        let d = world().decide(&own, &[fresh.clone(), y.clone()]);
        assert_eq!(to(&d), first, "{y:?}");
    }
    // Resets told a fraction of a second apart are the same: the most room.
    let d = world().decide(
        &own,
        &[week("y", 60.0, 2 * DAY), week("z", 20.0, 2 * DAY + 413)],
    );
    assert_eq!(to(&d), "z");
}

#[test]
fn in_a_fixed_order_the_next_one_with_room_is_taken() {
    let mut w = world();
    w.settings.next_account_rule = "order".into();
    let own = at("x", 5.0, 100.0);
    let d = w.decide(&own, &[at("y", 5.0, 90.0), at("z", 0.0, 0.0)]);
    assert_eq!(to(&d), "y");
    let d = w.decide(&own, &[at("y", 5.0, 97.0), at("z", 0.0, 0.0)]);
    assert_eq!(to(&d), "z", "y is over the threshold");
    let names = |l: &[&str]| l.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    w.settings.rotation = names(&["c", "gone", "a"]);
    assert_eq!(rotation(&w.settings, &names(&["a", "b", "c"])), ["c", "a"]);
    w.settings.rotation.clear();
    assert_eq!(rotation(&w.settings, &names(&["a", "b"])), ["a", "b"]);
}

#[test]
fn a_limit_of_an_unknown_kind_counts_when_it_applies() {
    let ws = [
        ("seven_day", 40.0, DAY),
        ("limit:weekly_scoped", 100.0, DAY),
    ];
    // Full, and nothing says that it stops anybody (a budget used up beside the limits).
    let beside = acc("y", &ws);
    let own = at("x", 5.0, 100.0);
    let z = [at("z", 90.0, 90.0)];
    assert_eq!(world().decide(&beside, &z), Decision::default());
    assert_eq!(
        to(&world().decide(&own, std::slice::from_ref(&beside))),
        "y"
    );
    // The server says it is the one that applies, or it stopped a session.
    let mut full = beside.clone();
    full.usage.as_mut().unwrap().windows[1].active = true;
    let d = world().decide(&own, &[full.clone(), z[0].clone()]);
    assert_eq!(to(&d), "z");
    assert_eq!(to(&world().decide(&full, &z)), "z");
    let met = world().marked("y", "limit:weekly_scoped", DAY);
    assert_eq!(to(&met.decide(&beside, &z)), "z");
}

// ---- nobody left -----------------------------------------------------------------------------

#[test]
fn the_first_account_back_is_the_one_waited_for() {
    // 19 December: the account that came back at 08:00 was left out, never marked since the service
    // had restarted; the one in use, back ten hours later, was announced.
    let mut own = at("own", 5.0, 100.0);
    own.usage = Some(usage(&[("seven_day", 100.0, 3 * DAY + 10 * HOUR)]));
    let first = acc("first", &[("seven_day", 100.0, 3 * DAY)]);
    let w = world().marked("own", "seven_day", 3 * DAY + 10 * HOUR);
    let d = w.decide(&own, std::slice::from_ref(&first));
    assert_eq!(back(&d), Some(("first".into(), 3 * DAY + MARGIN)));
    assert!(!d.stuck.as_ref().unwrap().partly);
    // An hour later an account is added and signed in: taken before its first read, and after.
    let mut added = Candidate {
        usage: None,
        trust: Trust::Unknown,
        ..acc("added", &[])
    };
    assert_eq!(
        to(&w.decide(&own, &[first.clone(), added.clone()])),
        "added"
    );
    added = at("added", 0.0, 0.0);
    assert_eq!(to(&w.decide(&own, &[first.clone(), added])), "added");
    // Two windows full: the later one.
    let both = acc(
        "y",
        &[
            ("five_hour", 100.0, 2 * HOUR),
            ("seven_day", 100.0, 4 * DAY),
        ],
    );
    let five = acc(
        "z",
        &[("five_hour", 100.0, 5 * HOUR), ("seven_day", 40.0, DAY)],
    );
    let d = w.decide(&own, &[first, both, five]);
    assert_eq!(back(&d), Some(("z".into(), 5 * HOUR + MARGIN)));
}

#[test]
fn an_account_signed_out_is_neither_taken_nor_waited_for() {
    let mut gone = at("y", 1.0, 100.0);
    gone.usage = Some(usage(&[("seven_day", 100.0, HOUR)]));
    gone.available = false;
    let own = acc("x", &[("seven_day", 100.0, 3 * DAY)]);
    let d = world().decide(&own, &[gone.clone()]);
    assert_eq!(back(&d), Some(("x".into(), 3 * DAY + MARGIN)));
    // One whose sign-in ends before its return comes after the others.
    gone.available = true;
    gone.ends = Some(NOW + HOUR / 2);
    let d = world().decide(&own, &[gone]);
    assert_eq!(back(&d), Some(("x".into(), 3 * DAY + MARGIN)));
}

#[test]
fn a_window_is_back_a_margin_after_its_reset_whatever_was_read_before() {
    let own = acc("x", &[("five_hour", 100.0, HOUR), ("seven_day", 40.0, DAY)]);
    let others = [at("y", 5.0, 100.0)];
    let w = world().marked("x", "five_hour", HOUR);
    assert!(w
        .decide_at(NOW + HOUR + MARGIN - 1, &own, &others)
        .stuck
        .is_some());
    let d = w.decide_at(NOW + HOUR + MARGIN + 1, &own, &others);
    assert_eq!(d, Decision::default(), "x went on by itself");
    // The reset was not told: five hours last five hours, unless a session was told.
    let own = acc("x", &[("five_hour", 100.0, 0)]);
    let d = world().decide(&own, &others);
    assert_eq!(back(&d), Some(("x".into(), 5 * HOUR + MARGIN)));
    let w = world().marked("x", "five_hour", HOUR);
    assert_eq!(
        back(&w.decide(&own, &others)),
        Some(("x".into(), HOUR + MARGIN))
    );
}

#[test]
fn signed_out_claude_code_goes_to_whoever_can_take_it() {
    let mut w = world();
    w.signed_out = true;
    let own = at("x", 5.0, 5.0);
    let d = w.decide(&own, &[at("y", 5.0, 99.0)]);
    assert_eq!(to(&d), "y");
    assert_eq!(d.go.unwrap().cause, Cause::SignedOut);
    // Everyone is at their limit: on the first one back, the sessions wait for its reset instead of
    // being asked to sign in.
    let first = acc("z", &[("seven_day", 100.0, HOUR)]);
    let d = w.decide(&own, &[at("y", 5.0, 100.0), first]);
    assert_eq!(to(&d), "z");
    let d = w.decide(&own, &[out("y"), out("z")]);
    assert_eq!(
        d.stuck,
        Some(Stuck {
            cause: Cause::SignedOut,
            partly: false,
            back: None
        })
    );
    w.settings.switch_on_limit = false;
    w.settings.anticipate = false;
    assert_eq!(to(&w.decide(&own, &[at("y", 5.0, 5.0)])), "y");
    w.automatic = false;
    assert_eq!(to(&w.decide(&own, &[at("y", 5.0, 5.0)])), "");
}

#[test]
fn with_the_automatic_switch_off_the_sessions_wait_for_their_own_account() {
    let own = at("x", 100.0, 40.0);
    let others = [at("y", 1.0, 1.0), acc("z", &[("seven_day", 100.0, HOUR)])];
    for (automatic, on_limit) in [(false, true), (true, false)] {
        let mut w = world();
        w.automatic = automatic;
        w.settings.switch_on_limit = on_limit;
        let d = w.decide(&own, &others);
        assert_eq!(to(&d), "");
        assert_eq!(back(&d), Some(("x".into(), 3 * HOUR + MARGIN)));
    }
    let mut w = world();
    w.settings.anticipate = false;
    let d = w.decide(&at("x", 97.0, 1.0), &others);
    assert_eq!(d, Decision::default());
}

#[test]
fn a_session_goes_only_where_its_model_and_its_windows_have_room() {
    let c = acc(
        "x",
        &[
            ("five_hour", 20.0, HOUR),
            ("seven_day", 40.0, DAY),
            ("model:Fable", 100.0, 2 * DAY),
        ],
    );
    let room = |marks: Option<&Exhausted>, model, windows: &[&str]| {
        let windows: Vec<String> = windows.iter().map(|w| w.to_string()).collect();
        room_for(&c, marks, model, &windows, NOW, MARGIN)
    };
    assert_eq!(room(None, Some(OPUS), &["five_hour"]), Room::Yes);
    let fable = Room::Until(NOW + 2 * DAY + MARGIN);
    assert_eq!(room(None, Some(FABLE), &[]), fable);
    let words = "You've hit your Fable limit · resets Dec 26";
    assert_eq!(room(None, Some(words), &[]), fable);
    assert_eq!(room(None, None, &["model:Fable"]), fable);
    let mut e = Exhausted::default();
    e.mark("seven_day", NOW + DAY, NOW);
    assert_eq!(
        room(Some(&e), Some(OPUS), &[]),
        Room::Until(NOW + DAY + MARGIN)
    );
    let unread = out("y");
    let r = room_for(&unread, None, Some(OPUS), &[], NOW, MARGIN);
    assert_eq!(r, Room::Unknown);
}

/// A limit was met, and the numbers read before say 90 %: a point elsewhere is better than none here.
#[test]
fn a_wall_the_numbers_do_not_show_yet_is_left_for_any_room() {
    let x = acc("x", &[("seven_day", 90.0, 3 * DAY)]);
    let y = [acc("y", &[("seven_day", 99.0, 4 * DAY)])];
    for w in [world(), world().working(&[OPUS])] {
        let w = w.marked("x", "seven_day", 3 * DAY);
        assert_eq!(to(&w.decide(&x, &y)), "y");
    }
}

// ---- marks, plans, reads ---------------------------------------------------------------------

#[test]
fn each_window_of_a_mark_has_its_own_end() {
    let mut e = Exhausted::default();
    e.mark("model:Fable", NOW + 3 * DAY, NOW);
    e.mark("five_hour", NOW + HOUR, NOW);
    assert_eq!(e.windows, ["five_hour", "model:Fable"]);
    assert_eq!(e.until_ms, NOW + 3 * DAY);
    // Told again with an earlier end: the later one holds, until a read says better.
    e.mark("model:Fable", NOW + DAY, NOW + 1);
    assert_eq!(e.ends["model:Fable"].until_ms, NOW + 3 * DAY);
    e.keep(|w, _| (w == "five_hour").then_some(NOW + 2 * HOUR));
    assert_eq!(
        (&e.windows[..], e.until_ms),
        (&["five_hour".to_string()][..], NOW + 2 * HOUR)
    );
    let app = serde_json::to_value(&e).unwrap();
    assert_eq!(app["windows"][0], "five_hour");
    assert_eq!(app["until_ms"], NOW + 2 * HOUR);
}

#[test]
fn a_limit_whose_account_cannot_be_read_is_of_the_window_it_names() {
    for (claim, window) in [
        (Some("five_hour"), "five_hour"),
        (Some("seven_day_opus"), "seven_day_opus"),
        (Some("seven_day_overage_included"), "seven_day"),
        (None, "seven_day"),
    ] {
        assert_eq!(window_of_claim(claim), window, "{claim:?}");
    }
}

#[test]
fn a_plans_size_is_in_its_name() {
    for (tier, subscription, size) in [
        (Some("default_claude_max_20x"), Some("max"), 20.0),
        (Some("default_claude_max_5x"), Some("max"), 5.0),
        (Some("default_claude_ai"), Some("pro"), 1.0),
        (None, Some("max"), 5.0),
        (None, None, 1.0),
        (Some("tier_0x"), None, 1.0),
    ] {
        assert_eq!(plan_size(tier, subscription), size, "{tier:?}");
    }
}

#[test]
fn the_account_in_use_is_read_before_it_can_reach_its_limit() {
    let fill = |window: &str, percent: f64, speed: Option<f64>| Fill {
        window: window.into(),
        percent,
        threshold: 95.0,
        speed,
    };
    let next = |f: Fill, size: f64| next_read_in(&[f], size, 300, true, true);
    // 22 November: five hours used in 97 minutes; 94 % at one read, full before the next.
    assert_eq!(next(fill("five_hour", 94.0, Some(1.2)), 1.0), 60);
    assert_eq!(next(fill("five_hour", 90.0, Some(1.2)), 1.0), 125);
    assert_eq!(next(fill("five_hour", 40.0, Some(1.2)), 1.0), 300);
    // Over the threshold, the wall is next.
    assert_eq!(next(fill("five_hour", 96.0, Some(1.0)), 1.0), 100);
    // Before two reads show it, sessions at work are enough on a small plan.
    assert_eq!(next(fill("five_hour", 90.0, None), 1.0), 125);
    assert_eq!(next(fill("five_hour", 90.0, None), 20.0), 300);
    assert_eq!(next(fill("seven_day", 99.0, Some(0.07)), 20.0), 300);
    // Nobody works, or nobody could take the sessions: at the usual pace.
    let f = [fill("five_hour", 94.0, Some(0.0))];
    assert_eq!(next_read_in(&f, 1.0, 300, false, true), 300);
    let f = [fill("five_hour", 94.0, Some(1.2))];
    assert_eq!(next_read_in(&f, 1.0, 300, true, false), 300);
}

// ---- weeks of work ---------------------------------------------------------------------------

/// A pseudo-random sequence, the same at each run.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % n
    }
}

/// Fable is out here and a session waits for it; the others work with Opus. Everyone goes where Fable
/// has room and stays there until its wall is near: then the ones that work go on where they can, before
/// it stops them, and nobody comes back for its last points.
#[test]
fn the_sessions_of_one_model_take_the_others_along_and_nobody_comes_back_early() {
    let with_fable = |name: &str, week: f64, fable: f64| {
        let ws = [
            ("five_hour", 5.0, 3 * HOUR),
            ("seven_day", week, 4 * DAY),
            ("model:Fable", fable, 4 * DAY),
        ];
        acc(name, &ws)
    };
    let w = world().working(&[OPUS]).waiting(&[FABLE]);
    let x = with_fable("x", 40.0, 100.0);
    let back = [x.clone()];
    assert_eq!(to(&w.decide(&x, &[with_fable("y", 96.0, 40.0)])), "y");
    let d = w.decide(&with_fable("y", 96.0, 40.0), &back);
    assert_eq!((to(&d), d.near.len()), ("", 1));
    for week in [98.0, 99.0] {
        let d = w.decide(&with_fable("y", week, 40.0), &back);
        assert_eq!(to(&d), "x", "{week}");
        let d = w.decide(&x, &[with_fable("y", week, 40.0)]);
        assert_eq!(to(&d), "", "{week}");
    }
    // Nobody else at work: the session on Fable stays with what is left of it.
    let alone = world().working(&[FABLE]);
    let d = alone.decide(&with_fable("y", 98.0, 40.0), &back);
    assert_eq!((to(&d), d.near.len()), ("", 1));
    // At its wall, the ones that work go on without the others.
    let y = with_fable("y", 100.0, 40.0);
    assert_eq!(to(&w.decide(&y, &back)), "x");
    // For less than a few points, nobody is moved.
    let y = [with_fable("y", 98.0, 40.0)];
    let d = w.decide(&x, &y);
    assert_eq!(to(&d), "");
    assert!(d.stuck.unwrap().partly);
    assert_eq!(to(&world().waiting(&[FABLE]).decide(&x, &y)), "");
    // Nor for a few minutes of a small plan.
    let mut y = [with_fable("y", 20.0, 40.0)];
    y[0].size = 1.0;
    y[0].usage.as_mut().unwrap().windows[0].percent = 96.0;
    assert_eq!(to(&w.decide(&x, &y)), "");
    // The session that waits is alone: these minutes are worth it.
    assert_eq!(to(&world().waiting(&[FABLE]).decide(&x, &y)), "y");
}

/// A model out everywhere, that worked lately, is no reason to run into the limit of all the others.
#[test]
fn a_model_that_worked_lately_and_is_out_everywhere_keeps_nobody() {
    let at = |name: &str, five: f64, fable: f64| {
        let ws = [
            ("five_hour", five, 2 * HOUR),
            ("seven_day", 30.0, 4 * DAY),
            ("model:Fable", fable, 4 * DAY),
        ];
        acc(name, &ws)
    };
    let mut w = world().working(&[OPUS]);
    w.need.lately = vec![OPUS.into(), FABLE.into()];
    let x = at("x", 97.0, 100.0);
    assert_eq!(to(&w.decide(&x, &[at("y", 5.0, 100.0)])), "y");
    // One that has it comes first; and with room for it here, nobody goes where it is out.
    assert_eq!(
        to(&w.decide(&x, &[at("y", 5.0, 100.0), at("z", 60.0, 50.0)])),
        "z"
    );
    let d = w.decide(&at("x", 97.0, 60.0), &[at("y", 5.0, 100.0)]);
    assert_eq!((to(&d), d.near.len()), ("", 1));
    // …until the limit is about to stop the ones at work.
    let d = w.decide(&at("x", 98.0, 60.0), &[at("y", 5.0, 100.0)]);
    assert_eq!(to(&d), "y");
}

/// From any situation, the choices made one after the other at the same moment end, and none comes
/// back to an account just left: Claude Code never goes round in circles, whatever the numbers.
#[test]
fn no_situation_makes_claude_code_go_round_in_circles() {
    const PERCENTS: [f64; 10] = [0.0, 40.0, 79.0, 92.0, 94.0, 95.0, 96.0, 97.0, 99.0, 100.0];
    let mut dice = Dice(7);
    for run in 0..6_000 {
        let n = 2 + dice.roll(4) as usize;
        let mut w = world();
        for (level, model) in [(0, FABLE), (0, OPUS), (1, FABLE), (1, OPUS), (2, FABLE)] {
            let models = match level {
                0 => &mut w.need.working,
                1 => &mut w.need.waiting,
                _ => &mut w.need.lately,
            };
            if dice.roll(3) == 0 {
                models.push(model.into());
            }
        }
        w.signed_out = dice.roll(8) == 0;
        if dice.roll(4) == 0 {
            w.settings.threshold_percent = 80.0;
        }
        for window in ["five_hour", "seven_day", "model"] {
            if dice.roll(6) == 0 {
                let percent = [50.0, 80.0, 99.0][dice.roll(3) as usize];
                w.settings.thresholds.insert(window.into(), percent);
            }
        }
        if dice.roll(4) == 0 {
            w.settings.next_account_rule = "order".into();
        }
        let mut accounts: Vec<Candidate> = (0..n)
            .map(|i| {
                let mut window = |name, longest: i64| {
                    let percent = PERCENTS[dice.roll(10) as usize];
                    (name, percent, HOUR / 2 + dice.roll(longest as u64) as i64)
                };
                let ws = [
                    window("five_hour", 4 * HOUR),
                    window("seven_day", 6 * DAY),
                    window("model:Fable", 6 * DAY),
                    window("model:Opus", 6 * DAY),
                ];
                Candidate {
                    size: [1.0, 5.0, 20.0][dice.roll(3) as usize],
                    trust: [Trust::Old, Trust::Fresh, Trust::Fresh][dice.roll(3) as usize],
                    ends: Some(NOW + dice.roll(20 * DAY as u64) as i64),
                    ..acc(&i.to_string(), &ws)
                }
            })
            .collect();
        if dice.roll(3) == 0 {
            let of = dice.roll(n as u64).to_string();
            w = w.marked(&of, "seven_day", DAY);
        }
        let mut seen = vec!["0".to_string()];
        loop {
            let d = w.decide(&accounts[0], &accounts[1..]);
            let Some(pick) = d.go else { break };
            let all = |c: &Candidate| {
                let ws = c.usage.iter().flat_map(|u| &u.windows);
                let ws: Vec<String> = ws.map(|w| format!("{} {}", w.name, w.percent)).collect();
                format!("{} {:?} x{}: {}", c.name, c.trust, c.size, ws.join(", "))
            };
            assert!(
                !seen.contains(&pick.to),
                "run {run}: {seen:?}, then {} for {:?}\n{}\n{:?}\nmarks {:?}, {}, threshold {}",
                pick.to,
                pick.cause,
                accounts.iter().map(all).collect::<Vec<_>>().join("\n"),
                w.need,
                w.marks,
                w.settings.next_account_rule,
                w.settings.threshold_percent,
            );
            let i = accounts.iter().position(|c| c.name == pick.to).unwrap();
            accounts.rotate_left(i);
            seen.push(pick.to);
            // The one it left keeps its sign-in, unless that is why.
            if w.signed_out {
                accounts
                    .iter_mut()
                    .filter(|c| c.name == "0")
                    .for_each(|c| c.available = false);
                w.signed_out = false;
            }
        }
    }
}

/// Two weeks of work on made-up accounts, read every five minutes: the sessions never stop while
/// an account could have taken them, and Claude Code does not go back and forth.
#[test]
fn over_weeks_of_work_nobody_waits_beside_an_account_with_room() {
    const STEP: i64 = 5 * 60_000;
    const DAYS: i64 = 15;
    let mut dice = Dice(19);
    for run in 0..12 {
        let n = 2 + dice.roll(4) as usize;
        let sizes: Vec<f64> = (0..n)
            .map(|_| [1.0, 5.0, 20.0][dice.roll(3) as usize])
            .collect();
        // Each account's five hours and week: percent, and when they end.
        let mut five: Vec<(f64, i64)> = vec![(0.0, 0); n];
        let mut week: Vec<(f64, i64)> = (0..n)
            .map(|_| (dice.roll(100) as f64, NOW + dice.roll(7 * 24) as i64 * HOUR))
            .collect();
        let load = [0.3, 1.0, 2.0][dice.roll(3) as usize];
        let mut own = 0;
        let mut last_switch = i64::MIN / 2;
        let mut left: Vec<i64> = vec![i64::MIN / 2; n];
        let mut started: Vec<i64> = vec![i64::MIN / 2; n];
        let mut switches = 0;
        for step in 0..(DAYS * 24 * 12) {
            let now = NOW + step * STEP;
            for i in 0..n {
                if five[i].1 <= now {
                    five[i] = (0.0, now + 5 * HOUR);
                    started[i] = now;
                }
                if week[i].1 <= now {
                    week[i] = (0.0, week[i].1.max(NOW) + 7 * DAY);
                    started[i] = now;
                }
            }
            // Work on the account in use, unless it is full.
            if five[own].0 < 100.0 && week[own].0 < 100.0 {
                let minutes = STEP as f64 / 60_000.0;
                five[own].0 += load * minutes * pace("five_hour", sizes[own]).1;
                week[own].0 += load * minutes * pace("seven_day", sizes[own]).1;
            }
            let look = |i: usize| Candidate {
                size: sizes[i],
                ends: None,
                ..acc(
                    &i.to_string(),
                    &[
                        ("five_hour", five[i].0.min(100.0).floor(), five[i].1 - NOW),
                        ("seven_day", week[i].0.min(100.0).floor(), week[i].1 - NOW),
                    ],
                )
            };
            let others: Vec<Candidate> = (1..n).map(|k| look((own + k) % n)).collect();
            let w = World {
                just_switched: now - last_switch < 300_000,
                ..world()
            };
            let d = w.decide_at(now, &look(own), &others);
            let full = |i: usize| five[i].0 >= 100.0 || week[i].0 >= 100.0;
            let Some(pick) = d.go else {
                if full(own) {
                    let free: Vec<usize> = (0..n).filter(|i| !full(*i)).collect();
                    assert!(free.is_empty(), "run {run}: {own} is full beside {free:?}");
                    let (_, at) = d.stuck.expect("stuck").back.expect("a return");
                    assert!(at > now);
                }
                continue;
            };
            let to: usize = pick.to.parse().unwrap();
            assert!(!full(to), "run {run}: to {to}, which is full");
            // Back within the hour: at a wall or just before one, or because a window started
            // again there.
            let wall = match &pick.cause {
                Cause::Over(over) => over.iter().any(|(_, p)| *p >= 98.0),
                _ => true,
            };
            assert!(
                now - left[to] >= HOUR || started[to] > left[to] || wall,
                "run {run}, step {step}: back to {to} for {:?}",
                pick.cause
            );
            switches += 1;
            left[own] = now;
            own = to;
            last_switch = now;
        }
        // A week, or five hours of a small plan, are used up between two of them.
        assert!(switches < DAYS * 24, "run {run}: {switches} switches");
    }
}
