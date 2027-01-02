//! Moves against a stand-in for the browser: its Connector answers the service's commands as background.js
//! does, and Claude in Chrome's options page is played.

use super::*;
use crate::cic::Kept;
use crate::observe::now_ms;
use std::path::PathBuf;

/// The browser, and what happened in it, in order.
#[derive(Default)]
struct Room {
    /// The accounts claude.ai and Claude in Chrome are on (None: signed out).
    claude: Option<String>,
    cic: Option<String>,
    /// Claude in Chrome follows claude.ai by itself.
    follows: bool,
    /// The Connector's place among those the options page is opened in, the first one being 0. The others have a
    /// Connector of their own, which says what it sees.
    place: usize,
    others: bool,
    /// That page: out of view, in a browser that does not answer, one nobody knows, or a bug in what reads it.
    hidden: bool,
    busy: bool,
    unknown: bool,
    panics: bool,
    /// The browser does not answer.
    stuck: bool,
    /// How claude.ai answers.
    refuses: Vec<String>,
    offline: bool,
    /// It stops answering once Claude in Chrome's page is open.
    cut: bool,
    in_use: bool,
    /// Its consent page is not accepted for this account, and stays in front of the options page until the Connector
    /// closes it, which takes a moment.
    consent_fails: Option<(String, Value)>,
    behind: bool,
    closing: bool,
    /// By then, the service has given the move up (the computer slept), or Claude in Chrome is on the account after all.
    given_up: bool,
    late: bool,
    /// claude.ai asks for a check that a person is there before it lets this account in, and what they do. Who was to
    /// press each consent.
    check: Option<(String, They)>,
    person: Vec<bool>,
    /// Another switch comes as it is about to be signed out.
    overtaken: bool,
    /// The consent the Connector was asked to press. The person signs in themselves.
    consent: Option<i64>,
    by_hand: bool,
    /// How often it presses each consent before claude.ai answers.
    presses: u32,
    did: Vec<String>,
}

/// What the person does of a check that somebody is there.
#[derive(Clone, Copy, PartialEq)]
enum They {
    Answer,
    ClosePage,
    /// Nothing, for as long as nobody ends it.
    Nothing,
    /// They close the page, having signed it in on another one.
    SignIn,
}

struct Test {
    web: Arc<Mutex<WebHub>>,
    paths: Paths,
    room: Arc<Mutex<Room>>,
    root: PathBuf,
    over: Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for Test {
    fn drop(&mut self) {
        self.over.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn account(name: &str) -> Account {
    Account {
        name: name.into(),
        email: format!("{name}@x.io"),
    }
}

/// claude.ai and Claude in Chrome on a, a session saved for a and b, everything there.
fn test(tag: &str) -> Test {
    let root = std::env::temp_dir().join(format!("bascule-moves-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut paths = Paths::from_env();
    paths.state = root.join("state");
    paths.vault = root.join("state/accounts");
    paths.config_dir = root.join("config");
    std::fs::create_dir_all(&paths.state).unwrap();
    let mut list = crate::config::AccountList::default();
    for n in ["a", "b"] {
        list.add(&account(n).email).unwrap();
        let key = vec![json!({"name": "sessionKey", "value": n, "session": true})];
        super::super::keep(&paths, n, account(n).email, key, None, false, 1).unwrap();
    }
    list.save(&paths.accounts_file()).unwrap();
    let web: Arc<Mutex<WebHub>> = Default::default();
    {
        let mut hub = web.lock().unwrap();
        hub.seen_ms = now_ms();
        hub.abilities = vec![MOVE.into()];
        hub.account = Some("a".into());
        hub.cic = Kept {
            account: Some("a".into()),
            // A session uses it.
            used_ms: Some(now_ms()),
            ..Kept::default()
        };
    }
    let room = Arc::new(Mutex::new(Room {
        claude: Some("a".into()),
        cic: Some("a".into()),
        ..Room::default()
    }));
    let over: Arc<std::sync::atomic::AtomicBool> = Default::default();
    let (w, r, o) = (web.clone(), room.clone(), over.clone());
    std::thread::spawn(move || {
        while !o.load(std::sync::atomic::Ordering::SeqCst) {
            let next = w.lock().unwrap().queue.pop_front();
            if let Some(c) = next {
                let answer = connector(&mut r.lock().unwrap(), &c);
                let gone = c["type"] == "move_page" && answer.as_ref().unwrap()["ok"] == false;
                if gone && r.lock().unwrap().others {
                    w.lock().unwrap().strays(c["page"].as_str().unwrap());
                }
                if let Some(a) = answer {
                    w.lock().unwrap().answered(c["id"].as_i64().unwrap(), a);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    Test {
        web,
        paths,
        room,
        root,
        over,
    }
}

/// What the Connector does and answers; None: later.
fn connector(room: &mut Room, c: &Value) -> Option<Value> {
    let to = c["to"].as_str().unwrap_or("").to_string();
    match c["type"].as_str().unwrap() {
        "move_look" if room.stuck => None,
        "move_look" => {
            let asks = !(c["calm"] == true && room.in_use);
            Some(json!({"ok": true, "in_use": room.in_use, "offline": asks && room.offline}))
        }
        // It sees the pages of its own profile.
        "move_page" => {
            let here = format!("-{}.", room.place);
            Some(json!({"ok": c["page"].as_str().unwrap().ends_with(&here)}))
        }
        "renew_put" => {
            if c["calm"] == true && room.in_use {
                return Some(json!({"ok": false, "in_use": true}));
            }
            if room.offline || room.cut {
                return Some(json!({"ok": false, "offline": true}));
            }
            if room.refuses.contains(&to) {
                return Some(json!({"ok": false, "refused": true}));
            }
            room.did.push(format!("claude.ai on {to}"));
            room.claude = Some(to);
            room.closing = room.behind;
            Some(json!({"ok": true, "checked": true}))
        }
        "move_consent" if room.by_hand => {
            room.did.push(format!("signed in by hand on {to}"));
            Some(json!({"ok": true}))
        }
        "move_consent" => {
            room.consent = c["id"].as_i64();
            None
        }
        other => panic!("not known: {other}"),
    }
}

struct Page {
    web: Arc<Mutex<WebHub>>,
    paths: Paths,
    room: Arc<Mutex<Room>>,
    id: i64,
    n: usize,
}

impl Page {
    /// Its page in the `n`th place.
    fn new(a: &Ask, room: &Arc<Mutex<Room>>, n: usize) -> Page {
        Page {
            web: a.web.clone(),
            paths: a.paths.clone(),
            room: room.clone(),
            id: a.id,
            n,
        }
    }
}

impl Options for Page {
    fn page(&self) -> String {
        cic_options(self.id, self.n)
    }
    fn ask(&mut self) -> Result<()> {
        let page = ["page", "page 1", "page 2"][self.n];
        self.room.lock().unwrap().did.push(page.into());
        Ok(())
    }
    fn show(&mut self) -> Result<()> {
        let mut room = self.room.lock().unwrap();
        if std::mem::take(&mut room.closing) {
            room.behind = false;
        }
        if room.busy {
            bail!("no Chrome window is on the accessibility tree");
        }
        if room.hidden || room.behind {
            bail!(UNSEEN);
        }
        Ok(())
    }
    fn look(&mut self, email: &str) -> Result<Who> {
        let room = self.room.lock().unwrap();
        if room.unknown {
            bail!("Claude in Chrome's options do not show a page that is known");
        }
        Ok(match &room.cic {
            None => Who::Out,
            Some(n) if account(n).email == email => Who::Target,
            Some(_) => Who::Other,
        })
    }
    fn resign(
        &mut self,
        _: &str,
        person: bool,
        may: &dyn Fn() -> bool,
        word: &dyn Fn() -> Word,
        stage: &mut dyn FnMut(&str),
    ) -> Result<How> {
        self.room.lock().unwrap().person.push(person);
        if self.room.lock().unwrap().panics {
            panic!("a bug");
        }
        if self.room.lock().unwrap().behind {
            bail!("Claude in Chrome did not offer to sign in");
        }
        if self.room.lock().unwrap().overtaken {
            let next = crate::cic::Pending::new("a", now_ms());
            self.web.lock().unwrap().cic_pending = Some(next);
        }
        let follows = self.room.lock().unwrap().follows;
        if !follows && self.room.lock().unwrap().cic.is_some() {
            if !may() {
                bail!(LEFT);
            }
            stage(SIGNING_OUT);
        }
        {
            let mut room = self.room.lock().unwrap();
            if room.follows {
                room.cic = room.claude.clone();
                return Ok(How::Followed);
            }
            if room.cic.take().is_some() {
                room.did.push("signed out".into());
            }
        }
        stage(SIGNED_OUT);
        // The Connector presses the consent; the page then names the account claude.ai is on.
        let id = (0..4_000).find_map(|_| {
            std::thread::sleep(Duration::from_millis(5));
            self.room.lock().unwrap().consent.take()
        });
        let id = id.context("the Connector was not asked")?;
        let check = {
            let room = self.room.lock().unwrap();
            let its = |(n, _): &&(String, They)| Some(n) == room.claude.as_ref();
            room.check.as_ref().filter(its).map(|(_, they)| *they)
        };
        assert_eq!(word(), Word::Nothing);
        for _ in 0..self.room.lock().unwrap().presses {
            self.web.lock().unwrap().pressed(now_ms());
            assert!(matches!(word(), Word::Pressed(ago) if (0.0..5.0).contains(&ago)));
        }
        if let Some(they) = check {
            stage(CHECKING);
            if matches!(they, They::ClosePage | They::SignIn) {
                let mut hub = self.web.lock().unwrap();
                if they == They::SignIn {
                    hub.account = Some("b".into());
                    hub.let_in(&self.paths, Some("x"), now_ms());
                    self.room.lock().unwrap().cic = Some("b".into());
                }
                hub.answered(id, json!({"ok": false, "check": true}));
            }
            let end = std::time::Instant::now() + Duration::from_secs(20);
            while they != They::Answer || word() != Word::Theirs {
                if let Word::Over(e) = word() {
                    bail!(e);
                }
                assert!(std::time::Instant::now() < end, "it never ends");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let mut room = self.room.lock().unwrap();
        let fails = room
            .consent_fails
            .clone()
            .filter(|(n, _)| room.claude.as_ref() == Some(n));
        let answer = fails.map_or(json!({"ok": true}), |(_, a)| a);
        self.web.lock().unwrap().answered(id, answer.clone());
        // claude.ai's sign-in page is there, behind the page in view maybe: nothing is waited for.
        let ends = matches!(word(), Word::Over(_));
        assert_eq!(ends, answer["again"] == true);
        if answer["ok"] != true {
            room.behind = true;
            if std::mem::take(&mut room.late) {
                room.cic = room.claude.clone();
            }
            if room.given_up {
                let end = End::Failed(Cause::Slow, "timeout".into());
                self.web.lock().unwrap().end_cic(&self.paths, end);
            }
            bail!("claude.ai's sign-in page did not open");
        }
        room.cic = room.claude.clone();
        let on = format!("signed in on {}", room.cic.as_deref().unwrap_or("nothing"));
        room.did.push(on);
        Ok(How::SignedIn)
    }
    fn place(&self) -> Option<String> {
        Some(format!("chrome/{}", self.n))
    }
}

impl Test {
    fn plan(&self, to: &str) -> Plan {
        let room = self.room.clone();
        Plan {
            to: account(to),
            guided: false,
            by_user: false,
            pressing: false,
            stay: false,
            theirs: false,
            calm: true,
            hands: Hands {
                open: Arc::new(move |a: &Ask| Ok(vec![Box::new(Page::new(a, &room, 0)) as _])),
                look: Arc::new(Presence::default),
            },
        }
    }

    /// The same, `n` places having both extensions.
    fn among(&self, to: &str, n: usize) -> Plan {
        let mut plan = self.plan(to);
        let room = self.room.clone();
        plan.hands.open = Arc::new(move |a: &Ask| {
            let all = (0..n).map(|i| Box::new(Page::new(a, &room, i)) as Box<dyn Options>);
            Ok(all.collect())
        });
        plan
    }

    /// Run a move to its end.
    fn moves(&self, plan: Plan) {
        {
            let mut hub = self.web.lock().unwrap();
            let owed = hub.cic_pending.take().filter(|p| p.to == plan.to.name);
            let new = || crate::cic::Pending::new(&plan.to.name, now_ms());
            hub.cic_pending = Some(owed.unwrap_or_else(new));
        }
        start(&self.web, &self.paths, plan, now_ms()).unwrap();
        for _ in 0..2000 {
            std::thread::sleep(Duration::from_millis(10));
            if !self
                .web
                .lock()
                .unwrap()
                .cic_flow
                .as_ref()
                .is_some_and(moving)
            {
                return;
            }
        }
        panic!("the move never ends");
    }

    fn set(&self, change: impl FnOnce(&mut Room)) {
        change(&mut self.room.lock().unwrap());
    }

    fn did(&self) -> Vec<String> {
        std::mem::take(&mut self.room.lock().unwrap().did)
    }

    fn cic(&self) -> Kept {
        self.web.lock().unwrap().cic.clone()
    }

    fn owes(&self) -> crate::cic::Pending {
        self.web.lock().unwrap().cic_pending.clone().unwrap()
    }

    /// Neither claude.ai nor Claude in Chrome was touched, and it is known.
    fn untouched(&self) {
        let mut did = self.did();
        did.retain(|d| d != "page");
        assert_eq!(did, Vec::<String>::new());
        assert_eq!(self.cic().account.as_deref(), Some("a"));
    }

    fn noted(&self) -> Vec<String> {
        let hub = self.web.lock().unwrap();
        hub.notes.iter().map(|(k, _)| k.clone()).collect()
    }
}

#[test]
fn a_move_reads_first_and_touches_in_order() {
    let t = test("order");
    t.moves(t.plan("b"));
    assert_eq!(
        t.did(),
        ["page", "claude.ai on b", "signed out", "signed in on b"]
    );
    let k = t.cic();
    assert_eq!(
        (k.account.as_deref(), k.out, k.follows_site),
        (Some("b"), false, false)
    );
    assert_eq!(k.place.as_deref(), Some("chrome/0"));
    // As it is on the disk.
    assert_eq!(Kept::load(&t.paths), k);
    let hub = t.web.lock().unwrap();
    assert!(hub.cic_pending.is_none());
    // claude.ai goes back to where it was.
    let back = hub.renew_back.clone().unwrap();
    assert_eq!((back.account.as_deref(), back.moved), (Some("a"), false));
    drop(hub);
    // What signing it out removed is said.
    assert_eq!(t.noted(), ["cic.signed_out", "cic.switched"]);
}

#[test]
fn it_is_not_signed_out_for_nothing() {
    // No session uses it any more: it does not follow claude.ai, and is left as it is.
    let t = test("unused");
    t.web.lock().unwrap().cic.used_ms = None;
    t.web.lock().unwrap().cic.follows_site = true;
    t.moves(t.plan("b"));
    assert_eq!(t.did(), ["page", "claude.ai on b"]);
    let k = t.cic();
    assert_eq!((k.account.as_deref(), k.follows_site), (Some("a"), false));
    assert_eq!(t.owes().wait, Some(Wait::Unused));
    // The user asked: they were told what it costs.
    let t = test("wanted");
    t.web.lock().unwrap().cic.used_ms = None;
    t.moves(Plan {
        by_user: true,
        ..t.plan("b")
    });
    assert_eq!(t.cic().account.as_deref(), Some("b"));
    // Another switch comes at the last moment.
    let t = test("overtaken");
    t.room.lock().unwrap().overtaken = true;
    t.moves(t.plan("b"));
    assert_eq!(t.did(), ["page", "claude.ai on b"]);
    assert_eq!((t.owes().to.as_str(), t.owes().failures), ("a", 0));
    assert!(t.noted().is_empty());
}

#[test]
fn on_the_account_already_nothing_is_touched() {
    let t = test("there");
    t.room.lock().unwrap().cic = Some("b".into());
    t.moves(t.plan("b"));
    assert_eq!(t.did(), ["page"]);
    assert_eq!(t.cic().account.as_deref(), Some("b"));
}

#[test]
fn what_is_missing_is_seen_before_anything_is_touched() {
    type Change = fn(&mut Room);
    let cases: [(&str, Change, bool, Wait); 4] = [
        ("hidden", |r| r.hidden = true, true, Wait::Hidden),
        ("used", |r| r.in_use = true, false, Wait::InUse),
        ("offline", |r| r.offline = true, false, Wait::Offline),
        ("cut", |r| r.cut = true, true, Wait::Offline),
    ];
    for (tag, change, opens, why) in cases {
        let t = test(tag);
        change(&mut t.room.lock().unwrap());
        t.moves(t.plan("b"));
        // Nor does a window open to find it out, every two minutes for as long as the train has no network.
        assert_eq!(
            t.room.lock().unwrap().did.len(),
            usize::from(opens),
            "{tag}"
        );
        t.untouched();
        let p = t.owes();
        assert_eq!((p.wait, p.failures), (Some(why), 0), "{tag}");
        // Nothing went wrong: the journal says what it waits for, once however often it is tried.
        assert_eq!(t.noted(), ["cic.hold"]);
        t.moves(t.plan("b"));
        assert_eq!(t.noted(), ["cic.hold"]);
        assert!(t.web.lock().unwrap().cic_flow.is_none());
        // Then nothing is to be put back.
        let back = t.web.lock().unwrap().renew_back.clone().unwrap();
        assert_eq!(back.untouched, !opens);
    }
    // No session of the account is saved in this browser.
    let t = test("session");
    crate::web::forget(&t.paths, "b");
    t.moves(t.plan("b"));
    t.untouched();
    assert_eq!(t.owes().wait, Some(Wait::SignIn));
    // Asked by the user, it does not wait for them to leave claude.ai.
    let t = test("asked");
    t.room.lock().unwrap().in_use = true;
    t.moves(Plan {
        by_user: true,
        calm: false,
        ..t.plan("b")
    });
    assert_eq!(t.cic().account.as_deref(), Some("b"));
}

#[test]
fn a_window_does_not_open_under_their_fingers_nor_behind_a_locked_screen() {
    let with = |tag: &str, p: Presence, calm: bool| {
        let t = test(tag);
        // Since yesterday: what is owed does not grow impatient.
        let mut owed = crate::cic::Pending::new("b", now_ms());
        owed.since_ms -= 86_400_000;
        t.web.lock().unwrap().cic_pending = Some(owed);
        let mut plan = t.plan("b");
        (plan.hands.look, plan.calm) = (Arc::new(move || p), calm);
        plan.pressing = tag == "pressing";
        t.moves(plan);
        let opened = t.did().contains(&"page".to_string());
        let wait = t
            .web
            .lock()
            .unwrap()
            .cic_pending
            .as_ref()
            .and_then(|p| p.wait);
        (opened, wait)
    };
    let typing = Presence {
        idle_ms: Some(500),
        locked: false,
    };
    assert_eq!(with("typing", typing, true), (false, Some(Wait::InUse)));
    // They asked for it, or a session has waited long enough.
    assert_eq!(with("asked", typing, false), (true, None));
    // A session waits: a short pause is enough.
    let pause = Presence {
        idle_ms: Some(2_000),
        locked: false,
    };
    assert_eq!(with("pause", pause, true), (false, Some(Wait::InUse)));
    assert_eq!(with("pressing", pause, true), (true, None));
    let locked = Presence {
        idle_ms: None,
        locked: true,
    };
    assert_eq!(with("locked", locked, false), (false, Some(Wait::Locked)));
}

/// Anthropic changed the page, say: a window would open every ten minutes for as long as a session uses it. Or Chrome
/// was too busy to answer, and is not a minute later.
#[test]
fn a_page_that_cannot_be_read_is_tried_soon_then_later_and_later() {
    type Change = fn(&mut Room);
    let cases: [(&str, Change, Cause); 2] = [
        ("unknown", |r| r.unknown = true, Cause::Other),
        ("busy", |r| r.busy = true, Cause::Chrome),
    ];
    for (tag, change, cause) in cases {
        let t = test(tag);
        t.set(change);
        let mut waits = vec![];
        for n in 1..=3 {
            t.moves(t.plan("b"));
            t.untouched();
            let p = t.owes();
            assert_eq!((p.wait, p.failures, p.cause), (None, n, Some(cause)));
            waits.push((p.next_ms.unwrap() - now_ms() + 30_000) / 60_000);
        }
        assert_eq!(waits, [1, 5, 15], "{tag}");
    }
}

/// claude.ai is in front, and nobody has been there for an hour.
#[test]
fn what_nobody_looks_at_is_not_in_use() {
    let t = test("left");
    t.set(|r| r.in_use = true);
    let mut plan = t.plan("b");
    plan.hands.look = Arc::new(|| Presence {
        idle_ms: Some(3_600_000),
        locked: false,
    });
    t.moves(plan);
    assert_eq!(t.cic().account.as_deref(), Some("b"));
}

/// Memory is exhausted, say. The page is opened by starting the browser's program again, and a second start that gets no
/// answer ends the first one, with all its windows. They asked for it, or nobody is there: the same.
#[test]
fn a_browser_that_does_not_answer_is_left_alone() {
    let t = test("stuck");
    t.set(|r| r.stuck = true);
    t.moves(Plan {
        calm: false,
        ..t.plan("b")
    });
    assert_eq!(t.did(), Vec::<String>::new());
    let p = t.owes();
    assert_eq!((p.cause, p.failures), (Some(Cause::Slow), 1));
}

/// Several profiles have both extensions, and the likeliest one is not the Connector's.
#[test]
fn the_page_is_looked_for_in_each_place() {
    let t = test("places");
    t.room.lock().unwrap().place = 1;
    t.moves(t.among("b", 3));
    let done = ["page", "page 1", "claude.ai on b", "signed out"];
    assert_eq!(t.did()[..4], done);
    assert_eq!(t.cic().place.as_deref(), Some("chrome/1"));
    // The same when they press its buttons themselves.
    let t = test("places-guided");
    t.set(|r| (r.place, r.by_hand) = (1, true));
    t.moves(Plan {
        guided: true,
        by_user: true,
        ..t.among("b", 3)
    });
    let done = ["claude.ai on b", "page", "page 1", "signed in by hand on b"];
    assert_eq!(t.did(), done);
    assert_eq!(t.cic().account.as_deref(), Some("b"));
}

/// The profiles that have Claude in Chrome are other Connectors': there is nothing to move in the one at work, and no
/// window opens again to know it.
#[test]
fn where_another_connector_was_seen_nothing_opens_again() {
    let t = test("others");
    t.set(|r| (r.place, r.others) = (9, true));
    t.moves(t.among("b", 2));
    assert_eq!(t.did(), ["page", "page 1"]);
    assert_eq!(t.owes().wait, Some(Wait::NotInstalled));
    assert_eq!(t.web.lock().unwrap().cic_here, Some(false));
    let elsewhere = Vec::from_iter(t.cic().elsewhere);
    assert_eq!(elsewhere, ["chrome/0", "chrome/1"]);
    // Another Connector is in charge: they may be its own.
    let mut k = t.cic();
    k.client = Some("x".into());
    k.in_browser(Some("y"));
    assert!(k.elsewhere.is_empty());
    // One of them did not say so: it is tried again later.
    let t = test("some");
    t.room.lock().unwrap().place = 9;
    t.moves(t.among("b", 2));
    assert_eq!(
        (t.owes().cause, t.cic().elsewhere.len()),
        (Some(Cause::Slow), 0)
    );
}

#[test]
fn a_page_in_another_profile_is_not_pressed() {
    let t = test("profile");
    t.room.lock().unwrap().place = 9;
    t.moves(t.plan("b"));
    t.untouched();
    let p = t.owes();
    assert_eq!((p.cause, p.next_ms.is_some()), (Some(Cause::Slow), true));
}

#[test]
fn a_session_claude_ai_refuses_leaves_claude_in_chrome_alone() {
    let t = test("refused");
    t.room.lock().unwrap().refuses.push("b".into());
    t.moves(t.plan("b"));
    t.untouched();
    let p = t.owes();
    assert_eq!((p.cause, p.next_ms), (Some(Cause::SignIn), None));
}

#[test]
fn a_browser_that_closes_is_no_expired_session() {
    let t = test("closed");
    t.over.store(true, std::sync::atomic::Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(50));
    let web = t.web.clone();
    let closes = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        web.lock().unwrap().left();
    });
    t.moves(t.plan("b"));
    closes.join().unwrap();
    t.untouched();
    let p = t.owes();
    assert_eq!(p.cause, Some(Cause::Slow), "{:?}", p.error);
    assert!(p.next_ms.is_some());
}

#[test]
fn where_it_follows_claude_ai_claude_ai_stays() {
    let t = test("follows");
    t.room.lock().unwrap().follows = true;
    t.moves(t.plan("b"));
    assert_eq!(t.did(), ["page", "claude.ai on b"]);
    let k = t.cic();
    assert_eq!((k.account.as_deref(), k.follows_site), (Some("b"), true));
    let back = t.web.lock().unwrap().renew_back.clone().unwrap();
    assert_eq!((back.account.as_deref(), back.moved), (Some("b"), true));
    // Unless claude.ai is on an account of theirs outside the list: that one is never taken away, and
    // Claude in Chrome goes back with it.
    let t = test("theirs");
    t.room.lock().unwrap().follows = true;
    t.web.lock().unwrap().account = None;
    t.moves(Plan {
        theirs: true,
        ..t.plan("b")
    });
    let k = t.cic();
    assert_eq!((k.account, k.other, k.follows_site), (None, true, true));
    assert_eq!(t.owes().wait, Some(Wait::Theirs));
    assert_eq!(
        t.web.lock().unwrap().renew_back.clone().unwrap().account,
        None
    );
}

/// The Connector says when it presses claude.ai's consent, and the journal has what came of that.
#[test]
fn what_came_of_the_presses_of_the_consent_is_kept() {
    let kept = |t: &Test| {
        t.moves(t.plan("b"));
        let hub = t.web.lock().unwrap();
        let (_, last) = hub.notes.back().unwrap();
        last["consent"].clone()
    };
    let t = test("pressed");
    t.set(|r| r.presses = 2);
    let c = kept(&t);
    assert!((0..20_000).contains(&c["ms"].as_i64().unwrap()), "{c}");
    assert_eq!((&c["presses"], c.get("page")), (&json!(2), None));
    // It was not accepted: what its page showed. The one of the way back is another one.
    let t = test("refused");
    let no = json!({"ok": false, "error": "x", "said": "x".repeat(900),
        "page": "claude.ai/oauth/authorize [bob@example.com, Authorize]"});
    t.set(|r| (r.presses, r.consent_fails) = (1, Some(("b".into(), no))));
    let c = kept(&t);
    assert_eq!(
        (&c["presses"], c["said"].as_str().unwrap().len()),
        (&json!(1), 300)
    );
    // Nobody's address.
    assert_eq!(
        c["page"],
        "claude.ai/oauth/authorize [b•••@e•••.com, Authorize]"
    );
    // Nobody pressed it here: there is nothing to say.
    assert_eq!(kept(&test("unpressed")), Value::Null);
}

#[test]
fn signed_out_for_nothing_it_is_signed_in_again_where_it_was() {
    // A trouble that passes is tried again: what was saved in it is gone. claude.ai's own refusal does not pass.
    for (tag, answer, why, tries) in [
        ("back", json!({"ok": false, "error": "x"}), Cause::Other, 3),
        (
            "again",
            json!({"ok": false, "again": true, "reauth": true}),
            Cause::Reauth,
            1,
        ),
        (
            "other",
            json!({"ok": false, "other": true}),
            Cause::SignIn,
            1,
        ),
    ] {
        let t = test(tag);
        t.room.lock().unwrap().consent_fails = Some(("b".into(), answer));
        for n in 1..=tries {
            t.moves(t.plan("b"));
            assert_eq!(
                t.did(),
                [
                    "page",
                    "claude.ai on b",
                    "signed out",
                    "claude.ai on a",
                    "signed in on a"
                ]
            );
            let k = t.cic();
            assert_eq!((k.account.as_deref(), k.out), (Some("a"), false), "{tag}");
            assert_eq!(t.owes().cause, Some(why), "{tag}");
            // What it lost is said all the same.
            let noted = t.noted();
            assert_eq!(noted[2 * n - 2..], ["cic.signed_out", "cic.failed"]);
            assert_eq!(k.gave_up("b"), n == tries, "{tag}, try {n}");
        }
        // That is enough for that account: claude.ai may take it there, nothing else.
        t.moves(t.plan("b"));
        assert_eq!(t.did(), ["page", "claude.ai on b"]);
        assert_eq!(t.owes().wait, Some(Wait::Tried), "{tag}");
        // They signed in with it, say.
        t.web.lock().unwrap().cic.signed_in("b");
        t.set(|r| r.consent_fails = None);
        t.moves(t.plan("b"));
        let k = t.cic();
        assert_eq!((k.account.as_deref(), k.lost), (Some("b"), None), "{tag}");
    }
}

/// claude.ai wants to see a person: a captcha on its consent page. Another consent, to go back, would ask the same.
#[test]
fn a_check_nobody_answers_waits_for_them() {
    let t = test("check");
    t.set(|r| r.check = Some(("b".into(), They::ClosePage)));
    t.moves(t.plan("b"));
    assert_eq!(t.did(), ["page", "claude.ai on b", "signed out"]);
    let (p, k) = (t.owes(), t.cic());
    assert_eq!((p.cause, p.next_ms), (Some(Cause::Check), None));
    assert_eq!((k.check.as_deref(), k.out), (Some("b"), true));
    assert_eq!(Kept::load(&t.paths).check.as_deref(), Some("b"));
    let noted = ["cic.signed_out", "cic.check", "cic.failed"];
    assert_eq!(t.noted(), noted);
    // They open it again, and press the consent themselves.
    t.set(|r| r.check = None);
    t.moves(Plan {
        by_user: true,
        ..t.plan("b")
    });
    assert_eq!(t.room.lock().unwrap().person, [false, true]);
    let k = t.cic();
    assert_eq!((k.account.as_deref(), k.check), (Some("b"), None));
    // They were there the first time: it went on from their answer.
    let t = test("answered");
    t.set(|r| r.check = Some(("b".into(), They::Answer)));
    t.moves(t.plan("b"));
    let k = t.cic();
    assert_eq!((k.account.as_deref(), k.check), (Some("b"), None));
    assert_eq!(t.noted(), ["cic.signed_out", "cic.check", "cic.switched"]);
}

/// It can last: it is known from its first moment, whatever ends the move then.
#[test]
fn a_check_that_shows_is_known_whatever_ends_the_move() {
    // The computer slept, say.
    let t = test("slept");
    t.set(|r| r.check = Some(("b".into(), They::Nothing)));
    let (web, paths) = (t.web.clone(), t.paths.clone());
    let ends = std::thread::spawn(move || {
        let stage = |hub: &WebHub| hub.cic_flow.as_ref().map(|f| f.stage.clone());
        while stage(&web.lock().unwrap()).as_deref() != Some("check") {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(Kept::load(&paths).check.as_deref(), Some("b"));
        let end = End::Failed(Cause::Slow, "timeout".into());
        web.lock().unwrap().end_cic(&paths, end);
    });
    t.moves(t.plan("b"));
    ends.join().unwrap();
    assert_eq!(t.cic().check.as_deref(), Some("b"));
    // Another switch does not wait for their answer, nor one that Claude in Chrome does not follow, and nothing is said
    // to have failed.
    let switched: fn(&mut WebHub) =
        |hub| hub.cic_pending = Some(crate::cic::Pending::new("a", now_ms()));
    let not_followed: fn(&mut WebHub) = |hub| (hub.cic_pending, hub.cic.check) = (None, None);
    for (tag, change) in [("switched", switched), ("not-followed", not_followed)] {
        let t = test(tag);
        t.set(|r| r.check = Some(("b".into(), They::Nothing)));
        let web = t.web.clone();
        let switch = std::thread::spawn(move || loop {
            let mut hub = web.lock().unwrap();
            if hub.cic_flow.as_ref().is_some_and(|f| f.stage == "check") {
                return change(&mut hub);
            }
            drop(hub);
            std::thread::sleep(Duration::from_millis(5));
        });
        t.moves(t.plan("b"));
        switch.join().unwrap();
        assert_eq!(t.did(), ["page", "claude.ai on b", "signed out"], "{tag}");
        assert_eq!(t.noted(), ["cic.signed_out", "cic.check"], "{tag}");
    }
    // Whatever that move said last, another consent on the way back would ask them the same.
    let t = test("unread");
    t.set(|r| {
        r.check = Some(("b".into(), They::Answer));
        r.consent_fails = Some(("b".into(), json!({"ok": false, "error": "x"})));
    });
    t.moves(t.plan("b"));
    assert_eq!(t.did(), ["page", "claude.ai on b", "signed out"]);
    let k = t.cic();
    assert_eq!((k.check.as_deref(), k.out), (Some("b"), true));
}

/// They signed it in themselves, on another page than the one that waited for them.
#[test]
fn signed_in_by_hand_while_a_check_waits_it_is_looked_at() {
    let t = test("by-hand");
    {
        let mut hub = t.web.lock().unwrap();
        hub.client = Some("x".into());
        hub.cic.client = Some("x".into());
    }
    t.set(|r| r.check = Some(("b".into(), They::SignIn)));
    t.moves(t.plan("b"));
    let p = t.owes();
    assert_eq!((t.cic().check, p.next_ms.is_some()), (None, true));
    t.set(|r| r.check = None);
    t.did();
    t.moves(t.plan("b"));
    assert_eq!(
        (t.did(), t.cic().account.as_deref()),
        (vec!["page".to_string()], Some("b"))
    );
}

/// On the way back to the account it was on, nobody asked for a captcha.
#[test]
fn a_check_on_the_way_back_is_not_asked_of_them() {
    let t = test("way-back");
    let again = json!({"ok": false, "again": true, "reauth": true});
    t.set(|r| {
        r.consent_fails = Some(("b".into(), again));
        r.check = Some(("a".into(), They::Nothing));
    });
    t.moves(t.plan("b"));
    let (p, k) = (t.owes(), t.cic());
    assert_eq!((p.cause, k.check, k.out), (Some(Cause::Reauth), None, true));
    assert_eq!(t.noted(), ["cic.signed_out", "cic.failed"]);
}

/// The way back failed too: each later try that fails takes it again.
#[test]
fn it_is_known_where_it_was_until_it_is_signed_in_again() {
    let t = test("was");
    let no = json!({"ok": false, "error": "x"});
    t.set(|r| {
        r.consent_fails = Some(("b".into(), no));
        r.refuses.push("a".into());
    });
    t.moves(t.plan("b"));
    let k = t.cic();
    assert_eq!(
        (k.account, k.out, k.was.as_deref()),
        (None, true, Some("a"))
    );
    assert_eq!(Kept::load(&t.paths).was.as_deref(), Some("a"));
    t.did();
    // Its pages close with the move.
    t.set(|r| {
        (r.behind, r.closing) = (false, false);
        r.refuses.clear();
    });
    t.moves(t.plan("b"));
    assert_eq!(
        t.did()[1..],
        ["claude.ai on b", "claude.ai on a", "signed in on a"]
    );
    let k = t.cic();
    assert_eq!(
        (k.account.as_deref(), k.out, k.was),
        (Some("a"), false, None)
    );
}

/// Its sign-in went through after all, as the move was given up for it: that one is left alone.
#[test]
fn signed_in_meanwhile_it_is_not_signed_out_on_the_way_back() {
    let t = test("late");
    t.set(|r| {
        r.consent_fails = Some(("b".into(), json!({"ok": false, "error": "x"})));
        r.late = true;
    });
    t.moves(t.plan("b"));
    let did = t.did();
    assert_eq!(did[1..], ["claude.ai on b", "signed out", "claude.ai on a"]);
    assert_eq!(t.room.lock().unwrap().cic.as_deref(), Some("b"));
}

/// The computer slept in the middle: claude.ai has gone back since, to an account outside the list, say, whose session
/// is saved nowhere.
#[test]
fn a_move_given_up_touches_claude_ai_no_more() {
    let t = test("given-up");
    t.set(|r| {
        r.consent_fails = Some(("b".into(), json!({"ok": false, "error": "x"})));
        r.given_up = true;
    });
    t.moves(t.plan("b"));
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(t.did(), ["page", "claude.ai on b", "signed out"]);
}

#[test]
fn a_sign_in_known_to_be_too_old_is_made_again_before_anything_is_lost() {
    let old = |t: &Test| crate::web::note(&t.paths, "b", None, |s| s.old_ms = Some(1));
    let t = test("old");
    old(&t);
    t.moves(t.plan("b"));
    assert_eq!(t.did(), ["page", "claude.ai on b"]);
    assert_eq!(t.cic().account.as_deref(), Some("a"));
    let p = t.owes();
    assert_eq!((p.cause, p.next_ms), (Some(Cause::Reauth), None));
    // Where it follows claude.ai, that needs no consent. Nor is what they ask for refused.
    for (tag, by_user) in [("old-follows", false), ("old-asked", true)] {
        let t = test(tag);
        old(&t);
        t.set(|r| r.follows = !by_user);
        t.moves(Plan {
            by_user,
            ..t.plan("b")
        });
        assert_eq!(t.cic().account.as_deref(), Some("b"), "{tag}");
    }
}

#[test]
fn a_service_that_stops_in_the_middle_knows_it_is_signed_out() {
    let t = test("stops");
    // Neither account gets through: it is left signed out, and that is what is written.
    let mut plan = t.plan("b");
    let (room, paths) = (t.room.clone(), t.paths.clone());
    let seen: Arc<Mutex<Option<Kept>>> = Default::default();
    let on_disk = seen.clone();
    plan.hands.open = Arc::new(move |a: &Ask| {
        Ok(vec![Box::new(Stops {
            page: Page::new(a, &room, 0),
            paths: paths.clone(),
            seen: on_disk.clone(),
        }) as _])
    });
    t.moves(plan);
    let k = seen.lock().unwrap().clone().unwrap();
    assert_eq!((k.account, k.out), (None, true));
}

/// Its page, looked at on the disk just after Claude in Chrome was signed out.
struct Stops {
    page: Page,
    paths: Paths,
    seen: Arc<Mutex<Option<Kept>>>,
}

impl Options for Stops {
    fn page(&self) -> String {
        self.page.page()
    }
    fn ask(&mut self) -> Result<()> {
        self.page.ask()
    }
    fn show(&mut self) -> Result<()> {
        self.page.show()
    }
    fn look(&mut self, email: &str) -> Result<Who> {
        self.page.look(email)
    }
    fn resign(
        &mut self,
        _: &str,
        _: bool,
        _: &dyn Fn() -> bool,
        _: &dyn Fn() -> Word,
        stage: &mut dyn FnMut(&str),
    ) -> Result<How> {
        // Already before Log out is pressed, it is shown on no account.
        stage(SIGNING_OUT);
        let k = Kept::load(&self.paths);
        assert_eq!((k.account, k.out, k.other), (None, false, true));
        stage(SIGNED_OUT);
        *self.seen.lock().unwrap() = Some(Kept::load(&self.paths));
        bail!("the sign-in did not finish")
    }
}

#[test]
fn another_switch_ends_it_before_anything_is_touched() {
    let t = test("over");
    let mut plan = t.plan("b");
    let (open, web) = (plan.hands.open.clone(), t.web.clone());
    // Claude Code goes back to a while the page opens.
    plan.hands.open = Arc::new(move |a: &Ask| {
        web.lock().unwrap().cic_pending = Some(crate::cic::Pending::new("a", now_ms()));
        open(a)
    });
    start(&t.web, &t.paths, plan, now_ms()).unwrap();
    std::thread::sleep(Duration::from_millis(400));
    t.untouched();
    assert!(
        t.web.lock().unwrap().cic_flow.is_none(),
        "the next one may start"
    );
    assert!(t.noted().is_empty());
}

#[test]
fn a_bug_in_a_move_does_not_leave_it_running() {
    let t = test("panics");
    t.room.lock().unwrap().panics = true;
    t.moves(t.plan("b"));
    let p = t.owes();
    assert_eq!(
        (p.cause, p.error.as_deref()),
        (
            Some(Cause::Other),
            Some("the move stopped on an error of its own (service.panic in the journal)")
        )
    );
}
