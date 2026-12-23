//! The resets Anthropic offers: when one is used with nobody asking, and which one.

use super::*;
use crate::usage::Resets;

const WEEKLY: &[&str] = &["seven_day", "seven_day_overage_included"];
const FULL: &[&str] = &["five_hour", "seven_day", "seven_day_overage_included"];
const FABLES: &[&str] = &["seven_day_overage_included"];

/// An offer that can be used at any time: what it refills, in how long it ends.
fn offer(id: &str, clears: &[&str], ends: i64) -> Grant {
    let ends = chrono::DateTime::from_timestamp_millis(NOW + ends).unwrap();
    Grant {
        id: id.into(),
        resets_total: 1,
        resets_left: 1,
        usable_now: true,
        clears: clears.iter().map(|c| c.to_string()).collect(),
        ends_at: Some(ends.to_rfc3339()),
        ..Default::default()
    }
}

/// The same, kept for a limit: it can be used once one is reached.
fn at_a_limit(g: Grant) -> Grant {
    Grant {
        usable_now: false,
        use_requires_limit: true,
        ..g
    }
}

fn with(mut c: Candidate, grants: &[Grant]) -> Candidate {
    c.usage.as_mut().unwrap().resets = Some(Resets {
        grants: grants.to_vec(),
        ..Default::default()
    });
    c
}

fn by_itself(resets: Mode) -> World {
    World {
        resets,
        ..world().working(&[OPUS])
    }
}

/// What is decided, in a word: a reset (why, whose, which one), a switch, a wait, or nothing.
fn says(d: &Decision) -> String {
    match (&d.refill, &d.go, &d.stuck) {
        (Some(r), None, None) => format!("{} {} {}", r.why, r.account, r.grant),
        (Some(r), ..) if r.why == WOULD_BE_LOST => format!("{} {} {}", r.why, r.account, r.grant),
        (Some(r), ..) => panic!("{r:?} and more: {d:?}"),
        (None, Some(p), _) => format!("go {}", p.to),
        (None, None, Some(_)) => "wait".into(),
        (None, None, None) => "stay".into(),
    }
}

/// The owner's morning of 23 December: one account at 100 % of its week, with one weekly reset that ends
/// on the 25th at 08:59; the other, in use, at 47 %.
#[test]
fn the_morning_of_23_december() {
    let ends = 47 * HOUR;
    let home = |week: f64| at("home", 20.0, week);
    let work = with(at("work", 0.0, 100.0), &[offer("w", WEEKLY, ends)]);
    let morning = |mode, week, later: i64| {
        let w = by_itself(mode);
        says(&w.decide_at(NOW + later, &home(week), std::slice::from_ref(&work)))
    };
    use Mode::{AtLimit, Never, NoneLeft};
    for (mode, week, later, expected) in [
        // The other one has room: nothing to use it for yet.
        (Never, 47.0, 0, "stay"),
        (NoneLeft, 47.0, 0, "stay"),
        (AtLimit, 47.0, 0, "stay"),
        // It is full too: nobody has quota left.
        (Never, 100.0, 0, "wait"),
        (NoneLeft, 100.0, 0, "none_left work w"),
        (AtLimit, 100.0, 0, "none_left work w"),
        // The last day before it ends: that week has nothing more to give, and the reset would be lost.
        (NoneLeft, 47.0, 22 * HOUR, "stay"),
        (NoneLeft, 47.0, 23 * HOUR, "ending work w"),
        (AtLimit, 47.0, 23 * HOUR, "ending work w"),
        (Never, 47.0, 46 * HOUR, "stay"),
        // It has ended.
        (NoneLeft, 47.0, 47 * HOUR, "stay"),
        (NoneLeft, 100.0, 47 * HOUR, "wait"),
    ] {
        let said = morning(mode, week, later);
        assert_eq!(said, expected, "{mode:?}, {week} %, {later}");
    }
}

/// Nobody has quota left: the reset that ends first, then the one the sessions go on with for longest.
#[test]
fn with_nobody_left_the_first_one_to_end_is_used() {
    let w = by_itself(Mode::NoneLeft);
    let out = |name: &str| at(name, 10.0, 100.0);
    let here = with(out("here"), &[offer("h", WEEKLY, 9 * DAY)]);
    let decide = |others: &[Candidate]| says(&w.decide(&here, others));
    assert_eq!(decide(&[out("a")]), "none_left here h");
    let a = with(out("a"), &[offer("a", WEEKLY, 5 * DAY)]);
    let b = with(out("b"), &[offer("b", WEEKLY, 7 * DAY)]);
    assert_eq!(decide(&[b.clone(), a.clone()]), "none_left a a");
    // The same campaign: they end together, and the larger plan gives more.
    let mut small = with(out("small"), &[offer("s", WEEKLY, 9 * DAY)]);
    small.size = 1.0;
    assert_eq!(decide(&[small.clone()]), "none_left here h");
    let two = [here.clone()];
    assert_eq!(says(&w.decide(&small, &two)), "none_left here h");
    // Two on one account: the full one gives five hours too.
    let mut both = at("both", 96.0, 100.0);
    both = with(both, &[offer("week", WEEKLY, DAY), offer("all", FULL, DAY)]);
    assert_eq!(says(&w.decide(&out("x"), &[both])), "none_left both all");
    // An account that has room is taken before anything is used, and so is one nobody could read.
    assert_eq!(decide(&[at("free", 5.0, 60.0)]), "go free");
    let unknown = Candidate {
        available: true,
        ..super::out("unknown")
    };
    assert_eq!(decide(&[unknown]), "go unknown");
}

/// Kept when it would not help: what is full is not what it refills, or comes back by itself in a moment,
/// nobody needs it, or it is not to be used.
#[test]
fn a_reset_that_would_not_help_is_kept() {
    let w = by_itself(Mode::NoneLeft);
    let others = [at("other", 100.0, 40.0)];
    let here = |c: Candidate, g: Grant| says(&w.decide(&with(c, &[g]), &others));
    let weekly = || offer("w", WEEKLY, 9 * DAY);
    // The five hours are out too: the week would wait for them.
    assert_eq!(here(at("x", 100.0, 100.0), weekly()), "wait");
    let all = offer("f", FULL, 9 * DAY);
    assert_eq!(here(at("x", 100.0, 100.0), all.clone()), "none_left x f");
    assert_eq!(here(at("x", 100.0, 30.0), all.clone()), "none_left x f");
    assert_eq!(here(at("x", 100.0, 30.0), weekly()), "wait");
    // A model's week, for the sessions that use it only.
    let fable = |week: f64| {
        let ws = [("seven_day", 40.0, 4 * DAY), ("model:Fable", week, 4 * DAY)];
        with(acc("x", &ws), &[offer("fable", FABLES, 9 * DAY)])
    };
    let stopped = World {
        resets: Mode::NoneLeft,
        ..world().working(&[OPUS]).waiting(&[FABLE])
    };
    assert_eq!(
        says(&stopped.decide(&fable(100.0), &[])),
        "none_left x fable"
    );
    assert_eq!(says(&w.decide(&fable(100.0), &[])), "stay");
    assert_eq!(
        here(at("x", 20.0, 100.0), offer("fable", FABLES, DAY)),
        "wait"
    );
    // Somebody comes back in a quarter of an hour; or in an hour.
    let soon = |back: i64| {
        let ws = [("five_hour", 100.0, back), ("seven_day", 30.0, 4 * DAY)];
        let own = with(at("x", 20.0, 100.0), &[weekly()]);
        says(&w.decide(&own, &[acc("soon", &ws)]))
    };
    assert_eq!(soon(HOUR / 4), "wait");
    assert_eq!(soon(HOUR), "none_left x w");
    // No session works or waits: it is used when one comes.
    let nobody = World {
        wanted: false,
        ..by_itself(Mode::NoneLeft)
    };
    let own = with(at("x", 20.0, 100.0), &[weekly()]);
    assert_eq!(says(&nobody.decide(&own, &others)), "wait");
    // Paused, used, ended, not yet, with no id to name it by, with nothing said of what it refills.
    let bad = |change: &dyn Fn(&mut Grant)| {
        let mut g = weekly();
        change(&mut g);
        here(at("x", 20.0, 100.0), g)
    };
    assert_eq!(bad(&|_| {}), "none_left x w");
    assert_eq!(bad(&|g| g.paused = true), "wait");
    assert_eq!(bad(&|g| g.resets_left = 0), "wait");
    assert_eq!(bad(&|g| g.ends_at = offer("", &[], -1).ends_at), "wait");
    assert_eq!(bad(&|g| g.usable_now = false), "wait");
    assert_eq!(bad(&|g| g.use_requires_limit = true), "none_left x w");
    assert_eq!(bad(&|g| g.id.clear()), "wait");
    assert_eq!(bad(&|g| g.clears.clear()), "wait");
    let kept = here(at("x", 20.0, 100.0), at_a_limit(weekly()));
    assert_eq!(kept, "none_left x w", "a limit is reached");
    // Refused lately; one was used just before; its account cannot be taken; the switch is paused.
    let refused = World {
        left_out: vec!["x w".into()],
        ..by_itself(Mode::NoneLeft)
    };
    assert_eq!(says(&refused.decide(&own, &others)), "wait");
    let twin = with(at("other", 20.0, 100.0), &[weekly()]);
    assert_eq!(
        says(&refused.decide(&own, &[twin])),
        "none_left other w",
        "another account's"
    );
    let mut cooling = own.clone();
    let resets = cooling.usage.as_mut().unwrap().resets.as_mut().unwrap();
    resets.cooldown_until = offer("", &[], HOUR).ends_at;
    assert_eq!(says(&w.decide(&cooling, &others)), "wait");
    let mut gone = own.clone();
    gone.available = false;
    assert_eq!(says(&w.decide(&others[0], &[gone])), "wait");
    let mut paused = by_itself(Mode::AtLimit);
    paused.automatic = false;
    assert_eq!(says(&paused.decide(&own, &others)), "wait");
}

/// « As soon as an account reaches its limit »: before another account takes over, and not sooner than
/// its last points.
#[test]
fn at_the_limit_the_accounts_own_reset_comes_first() {
    let free = [at("free", 5.0, 10.0)];
    let weekly = offer("w", WEEKLY, 9 * DAY);
    let kept = at_a_limit(weekly.clone());
    for (mode, week, offer, expected) in [
        (Mode::NoneLeft, 96.0, &weekly, "go free"),
        (Mode::NoneLeft, 100.0, &weekly, "go free"),
        (Mode::AtLimit, 90.0, &weekly, "stay"),
        // Over the threshold: the account is not left, its reset serves in a moment.
        (Mode::AtLimit, 96.0, &weekly, "stay"),
        (Mode::AtLimit, 98.0, &weekly, "limit x w"),
        (Mode::AtLimit, 100.0, &weekly, "limit x w"),
        // One that asks for a limit waits for it.
        (Mode::AtLimit, 98.0, &kept, "stay"),
        (Mode::AtLimit, 99.5, &kept, "stay"),
        (Mode::AtLimit, 100.0, &kept, "limit x w"),
    ] {
        let own = with(at("x", 20.0, week), std::slice::from_ref(offer));
        let said = says(&by_itself(mode).decide(&own, &free));
        assert_eq!(said, expected, "{mode:?} at {week} %");
        // Nobody else could take over: the same, or nobody is left.
        let alone = says(&by_itself(mode).decide(&own, &[]));
        let nobody = match expected {
            "go free" if week == 100.0 => "none_left x w",
            "go free" => "stay",
            same => same,
        };
        assert_eq!(alone, nobody, "{mode:?} at {week} %, alone");
    }
    // Nobody works here: it is kept for the session that comes, and the account with it.
    let idle = World {
        wanted: false,
        ..by_itself(Mode::AtLimit)
    };
    for week in [96.0, 98.0, 100.0] {
        let own = with(at("x", 20.0, week), std::slice::from_ref(&weekly));
        assert_eq!(says(&idle.decide(&own, &free)), "stay", "{week}");
    }
    // What it refills is not what is full, or is back in a moment: the other account, as ever.
    let w = by_itself(Mode::AtLimit);
    let own = with(at("x", 97.0, 97.0), std::slice::from_ref(&weekly));
    assert_eq!(says(&w.decide(&own, &free)), "go free");
    let ws = [("five_hour", 100.0, HOUR / 4), ("seven_day", 30.0, DAY)];
    let own = with(acc("x", &ws), &[offer("f", FULL, 9 * DAY)]);
    assert_eq!(says(&w.decide(&own, &free)), "go free");
    // The mark of a limit counts as well as the numbers read before it.
    let marked = by_itself(Mode::AtLimit).marked("x", "seven_day", 4 * DAY);
    let own = with(at("x", 20.0, 99.0), &[kept]);
    assert_eq!(says(&marked.decide(&own, &free)), "limit x w");
    // Its sign-in ended: a reset would be of no use there.
    let mut ended = by_itself(Mode::AtLimit);
    ended.signed_out = true;
    let own = with(at("x", 20.0, 100.0), std::slice::from_ref(&weekly));
    assert_eq!(says(&ended.decide(&own, &free)), "go free");
}

/// A reset about to end is used once what it refills is nearly used up; one that ends later, or whose
/// window has much left, is not.
#[test]
fn a_reset_about_to_be_lost_is_used_once_it_is_worth_it() {
    let w = by_itself(Mode::NoneLeft);
    let free = [at("free", 5.0, 10.0)];
    for (hours, week, used) in [
        (30, 100.0, false),
        (24, 100.0, true),
        (24, 98.0, true),
        (24, 97.0, false),
        (13, 90.0, false),
        (12, 90.0, true),
        (12, 80.0, true),
        (12, 79.0, false),
        (1, 79.0, false),
        (1, 5.0, false),
    ] {
        // Resting, and in use under its threshold.
        let one = with(at("x", 20.0, week), &[offer("w", WEEKLY, hours * HOUR)]);
        let expected = if used { "ending x w" } else { "stay" };
        let said = says(&w.decide(&free[0], std::slice::from_ref(&one)));
        assert_eq!(said, expected, "{hours} h, {week} %");
        if week < 95.0 {
            assert_eq!(
                says(&w.decide(&one, &free)),
                expected,
                "{hours} h, {week} %"
            );
        }
    }
    let ends =
        |g: Grant, ws: &[(&str, f64, i64)]| says(&w.decide(&free[0], &[with(acc("x", ws), &[g])]));
    // The fullest of the windows it refills counts, unless it starts again in a moment.
    let ws = |back| [("five_hour", 85.0, back), ("seven_day", 10.0, 4 * DAY)];
    let last = || offer("f", FULL, 3 * HOUR);
    assert_eq!(ends(last(), &ws(2 * HOUR)), "ending x f");
    assert_eq!(ends(last(), &ws(HOUR / 4)), "stay");
    assert_eq!(ends(offer("w", WEEKLY, 3 * HOUR), &ws(2 * HOUR)), "stay");
    // One that asks for a limit cannot be used before it.
    let kept = at_a_limit(offer("w", WEEKLY, 3 * HOUR));
    assert_eq!(ends(kept, &[("seven_day", 90.0, 4 * DAY)]), "stay");
    // Never with the setting on « when I ask », nor with the automatic switch paused.
    let own = [with(at("x", 20.0, 100.0), &[offer("w", WEEKLY, HOUR)])];
    assert_eq!(says(&by_itself(Mode::Never).decide(&free[0], &own)), "stay");
    let mut paused = by_itself(Mode::NoneLeft);
    paused.automatic = false;
    assert_eq!(says(&paused.decide(&free[0], &own)), "stay");
}

/// From any situation: a reset used for the sessions gives them room where it was used, the next look does
/// not use another one for the same need, and with the setting on « when I ask » none ever is.
#[test]
fn a_reset_is_never_used_twice_for_one_need() {
    const PERCENTS: [f64; 8] = [0.0, 40.0, 80.0, 94.0, 96.0, 98.0, 100.0, 100.0];
    let mut dice = Dice(23);
    let mut used = 0;
    for run in 0..6_000 {
        let mut w = by_itself([Mode::Never, Mode::NoneLeft, Mode::AtLimit][dice.roll(3) as usize]);
        if dice.roll(3) == 0 {
            w.need.waiting = vec![FABLE.into()];
        }
        let n = 1 + dice.roll(4) as usize;
        let mut accounts: Vec<Candidate> = (0..n)
            .map(|i| {
                let mut window = |name, longest: i64| {
                    let percent = PERCENTS[dice.roll(8) as usize];
                    (name, percent, HOUR / 4 + dice.roll(longest as u64) as i64)
                };
                let ws = [
                    window("five_hour", 4 * HOUR),
                    window("seven_day", 6 * DAY),
                    window("model:Fable", 6 * DAY),
                ];
                let grants: Vec<Grant> = (0..dice.roll(3))
                    .map(|k| {
                        let clears = [WEEKLY, FULL, FABLES][dice.roll(3) as usize];
                        let g = offer(
                            &format!("{i}.{k}"),
                            clears,
                            dice.roll(5 * DAY as u64) as i64,
                        );
                        if dice.roll(3) == 0 {
                            at_a_limit(g)
                        } else {
                            g
                        }
                    })
                    .collect();
                with(acc(&i.to_string(), &ws), &grants)
            })
            .collect();
        // Used one after the other, at the same moment, for as long as something is to be used.
        let mut for_sessions = 0;
        for step in 0.. {
            let d = w.decide(&accounts[0], &accounts[1..]);
            let Some(r) = d.refill else { break };
            assert!(w.resets != Mode::Never, "run {run}");
            assert!(step < 10, "run {run}: {r:?} once more");
            assert!(d.go.is_none(), "run {run}: a switch and a reset");
            for_sessions += usize::from(r.why != WOULD_BE_LOST);
            assert!(for_sessions <= 1, "run {run}: {r:?} for the same need");
            let c = accounts.iter_mut().find(|c| c.name == r.account).unwrap();
            let u = c.usage.as_mut().unwrap();
            let g = u.resets.as_mut().unwrap();
            let g = g.grants.iter_mut().find(|g| g.id == r.grant).unwrap();
            assert!(g.resets_left == 1 && g.barred(NOW).is_none(), "run {run}");
            g.resets_left = 0;
            let g = g.clone();
            for x in u.windows.iter_mut().filter(|x| g.refills(&x.name)) {
                x.percent = 0.0;
            }
            used += 1;
            // Whoever it was used on has room for them now.
            if r.why != WOULD_BE_LOST {
                let here = w.decide(&accounts[0], &accounts[1..]);
                let there = accounts[0].name == r.account || !to(&here).is_empty();
                let model_only = here.stuck.as_ref().is_some_and(|s| s.partly);
                assert!(
                    there && here.stuck.is_none() || model_only,
                    "run {run}: {r:?}, then {here:?}"
                );
            }
        }
    }
    assert!(used > 500, "{used}");
}
