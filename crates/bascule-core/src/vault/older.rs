//! What a version without `switch.json` (0.18.1 and before) leaves to this one at an update, state by
//! state: each of its switches whole or cut before any of its writes, itself started again or not, the
//! former name put back by a session, the token refreshed since, with tokens that say whose they are or
//! not, with an earlier switch in its journal or none, the third account signed out or not. What it had
//! not lost by then is not lost after, and each sign-in is in its own account's place.

use super::*;
use crate::store::atomic_write;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const NAMES: [&str; 3] = ["a", "b", "c"];
const DAY: i64 = 86_400_000;

struct Older {
    p: Paths,
    list: AccountList,
    /// The refresh token of each account that serves now.
    live: BTreeMap<&'static str, String>,
    serial: i64,
    now: i64,
    story: Vec<String>,
}

fn token(slot: &Slot) -> String {
    let o = slot.oauth().unwrap();
    o.and_then(|o| o["refreshToken"].as_str().map(str::to_string))
        .unwrap_or_default()
}

fn object(n: &str) -> Value {
    json!({"emailAddress": format!("{n}@x.io"), "accountUuid": format!("u-{n}"),
        "organizationUuid": format!("o-{n}")})
}

impl Older {
    /// `a` is in use, since a switch of twelve days ago or since ever; each sign-in was made on a day of its
    /// own, and `c`'s may have ended.
    fn new(root: &Path, ids: bool, switched: bool, c_ended: bool) -> Older {
        let mut p = Paths::from_env();
        p.state = root.join("state");
        p.vault = root.join("state/accounts");
        p.config_dir = root.join("config");
        p.files_only = true;
        p.main = Slot::config_dir(root.join("main")).files_only();
        std::fs::create_dir_all(&p.main.dir).unwrap();
        let mut o = Older {
            p,
            list: AccountList::default(),
            live: BTreeMap::new(),
            serial: 0,
            now: chrono::Utc::now().timestamp_millis(),
            story: vec![],
        };
        for (n, ago) in [("a", 18), ("b", 10), ("c", 14)] {
            o.list.add(&format!("{n}@x.io")).unwrap();
            let entry = o.p.account_slot(n);
            let slot = if n == "a" { &o.p.main } else { &entry };
            let mut block = json!({"refreshTokenExpiresAt": o.now + (30 - ago) * DAY});
            if ids {
                block["accountUuid"] = json!(format!("u-{n}"));
                block["organizationUuid"] = json!(format!("o-{n}"));
            }
            let slot = slot.clone();
            o.renew(n, &mut block);
            slot.set_oauth(Some(&block)).unwrap();
            for s in [&slot, &entry] {
                atomic_write(&s.conf, &json!({"oauthAccount": object(n)})).unwrap();
            }
        }
        if switched {
            o.journal("a", 12 * DAY);
        }
        if c_ended {
            let block = json!({"expiresAt": 0, "loginEnded": "time_limit",
                "refreshTokenExpiresAt": o.now - DAY});
            o.p.account_slot("c").set_oauth(Some(&block)).unwrap();
            o.live.remove("c");
        }
        o
    }

    fn renew(&mut self, n: &'static str, block: &mut Value) {
        self.serial += 1;
        let t = format!("{n}-{}", self.serial);
        block["accessToken"] = json!(format!("access {t}"));
        block["refreshToken"] = json!(t);
        block["expiresAt"] = json!(self.now + self.serial * 1000);
        self.live.insert(n, t);
    }

    fn journal(&self, to: &str, ago: i64) {
        let at = chrono::DateTime::from_timestamp_millis(self.now - ago).unwrap();
        let line =
            json!({"at": at.to_rfc3339(), "kind": "switch", "data": {"to": to, "manual": true}});
        let file = self.p.log_file();
        let before = std::fs::read_to_string(&file).unwrap_or_default();
        std::fs::write(file, format!("{before}{line}\n")).unwrap();
    }

    fn say(&mut self, what: &str) {
        let main = (token(&self.p.main), self.p.main.email().unwrap_or_default());
        let entries = NAMES.map(|n| token(&self.p.account_slot(n)));
        self.story
            .push(format!("{what}: {main:?}, entries {entries:?}"));
    }

    /// `vault::switch` of 0.18.1, killed before its write number `cut` (5: it ended).
    fn switch(&mut self, to: &'static str, cut: usize, ago: i64) {
        let p = self.p.clone();
        let from = p.main.email().and_then(|e| self.list.by_email(&e));
        let Some(from) = from.map(|a| a.name.clone()).filter(|f| f != to) else {
            return;
        };
        let (out, named) = (p.main.oauth().unwrap(), p.main.account().unwrap());
        let (kept, new) = (p.account_slot(&from), p.account_slot(to));
        let Some(incoming) = new.oauth().unwrap().filter(whose::usable) else {
            return;
        };
        let ends = |o: &Value| o["refreshTokenExpiresAt"].as_i64();
        let there = kept.oauth().unwrap();
        let newer = there.is_some_and(|k| ends(&k) > out.as_ref().and_then(ends));
        let object = new.account().unwrap();
        let writes: [&dyn Fn() -> Result<()>; 5] = [
            &|| {
                if newer {
                    Ok(())
                } else {
                    kept.set_oauth(out.as_ref())
                }
            },
            &|| kept.set_account(named.as_ref()),
            &|| p.main.set_oauth(Some(&incoming)),
            &|| p.main.set_account(object.as_ref()),
            &|| new.set_oauth(None),
        ];
        writes.iter().take(cut).for_each(|w| w().unwrap());
        if cut == 5 {
            self.journal(to, ago);
        }
        self.say(&format!(
            "0.18.1 switches from {from} to {to}, {cut} of its 5 writes"
        ));
    }

    /// `vault::heal` of 0.18.1, at its start.
    fn start(&mut self) {
        let main = token(&self.p.main);
        for n in NAMES {
            let entry = self.p.account_slot(n);
            if token(&entry) == main {
                entry.set_oauth(None).unwrap();
            }
        }
        self.say("0.18.1 starts again");
    }

    /// A session refreshes the token in Claude Code's place, which the server takes if it serves.
    fn refresh(&mut self) {
        let mut block = self.p.main.oauth().unwrap().unwrap();
        let sent = token(&self.p.main);
        let n = NAMES.into_iter().find(|n| sent.starts_with(n)).unwrap();
        assert_eq!(self.live[n], sent, "{:#?}", self.story);
        self.renew(n, &mut block);
        self.p.main.set_oauth(Some(&block)).unwrap();
        self.say("a session refreshes");
    }

    fn lost(&self) -> bool {
        let there = |t: &String| {
            let entry = |n: &str| token(&self.p.account_slot(n)) == *t;
            token(&self.p.main) == *t || NAMES.into_iter().any(entry)
        };
        !self.live.values().all(there)
    }

    /// This version starts, then goes from one account to the next.
    fn this_version(&mut self) -> Vec<String> {
        let (p, list) = (self.p.clone(), self.list.clone());
        let look = || {
            heal(&p, &list).unwrap();
            if let Some(n) = waiting(&p, &list) {
                place(&p, &list, &n, &p.account_slot(&n), PATIENCE, true).unwrap();
            }
        };
        look();
        self.say("this version starts");
        let mut wrong = vec![];
        for to in ["c", "a", "b"] {
            if !self.live.contains_key(to) {
                continue;
            }
            if token(&p.main) != self.live[to] {
                if let Err(e) = switch(&p, &list, to) {
                    wrong.push(format!("{to} cannot be switched to: {e:#}"));
                    break;
                }
                self.say(&format!("this version switches to {to}"));
            }
            self.refresh();
            look();
            for (n, live) in &self.live {
                let entry = p.account_slot(n);
                let own = if *n == to { &p.main } else { &entry };
                if token(own) != *live {
                    wrong.push(format!("{n}'s {live} is not in its place"));
                }
            }
            let named = p.main.email().unwrap_or_default();
            if !named.starts_with(to) {
                wrong.push(format!("{to} is in use under the name of {named}"));
            }
            if !wrong.is_empty() {
                break;
            }
        }
        wrong
    }
}

/// One state: whether the tokens say whose they are, whether an earlier switch was made, whether `c`
/// is signed out, how many of its writes the first switch made, what happened since (started again, the
/// former name back, a refresh), the second switch.
type Case = ([bool; 3], usize, [bool; 3], Option<(&'static str, usize)>);

fn cases() -> Vec<Case> {
    let mut out = vec![];
    for bits in 0..32 {
        let bit = |i: u32| bits & (1 << i) != 0;
        let (since, before) = ([bit(0), bit(1), bit(2)], [bit(3), bit(4)]);
        for cut in 1..=5 {
            for ids in [true, false] {
                out.push(([ids, before[0], before[1]], cut, since, None));
            }
            for to in ["a", "c"] {
                let first = [false, before[0], before[1]];
                out.extend((1..=5).map(|second| (first, cut, since, Some((to, second)))));
            }
        }
    }
    out
}

#[test]
fn nothing_is_lost_of_what_an_older_version_left() {
    let root = std::env::temp_dir().join(format!("bascule-older-{}", std::process::id()));
    let all = cases();
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get());
    let one = |i: usize, root: PathBuf| -> Option<String> {
        let ([ids, switched, c_ended], cut, [again, name_back, refreshed], second) = all[i];
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("state")).unwrap();
        let mut o = Older::new(&root, ids, switched, c_ended);
        let former = std::fs::read(&o.p.main.conf).unwrap();
        o.switch("b", cut, 5 * DAY);
        if again {
            o.start();
        }
        if name_back {
            std::fs::write(&o.p.main.conf, former).unwrap();
            o.say("a session writes the former name back");
        }
        if refreshed {
            o.refresh();
        }
        if let Some((to, cut)) = second {
            o.switch(to, cut, 3 * DAY);
            if again {
                o.start();
            }
        }
        if o.lost() {
            return None;
        }
        let wrong = o.this_version();
        let _ = std::fs::remove_dir_all(&root);
        (!wrong.is_empty()).then(|| format!("{wrong:#?}\n{:#?}", o.story))
    };
    let bad: Vec<String> = std::thread::scope(|s| {
        let (one, all, root) = (&one, &all, &root);
        let work: Vec<_> = (0..threads)
            .map(|t| {
                s.spawn(move || {
                    let mine = (t..all.len()).step_by(threads);
                    let run = |i| one(i, root.join(t.to_string()));
                    mine.filter_map(run).collect::<Vec<_>>()
                })
            })
            .collect();
        work.into_iter().flat_map(|w| w.join().unwrap()).collect()
    });
    let _ = std::fs::remove_dir_all(&root);
    let shortest = bad.iter().min_by_key(|b| b.len());
    assert!(
        bad.is_empty(),
        "{} of {} states; the shortest:\n{}",
        bad.len(),
        all.len(),
        shortest.unwrap()
    );
}
