//! claude.ai and Claude in Chrome follow Claude Code: when, what is waited for, what is asked, and what
//! survives a restart. What a move does is in `web/moves_tests.rs`.

use super::*;
use crate::cic::{Cause, Kept, Wait};
use crate::web::{moving, MOVE};

/// Claude Code, claude.ai and Claude in Chrome on perso, a claude.ai session saved for perso and pro, the
/// settings « claude.ai follows » and « Claude in Chrome follows » as given.
struct Lab {
    d: Daemon,
    _t: Tmp,
    /// The accounts moves were started for.
    moves: Arc<Mutex<Vec<String>>>,
    /// Whether each move minded somebody at the computer, and where the last one has claude.ai go back.
    calm: Vec<bool>,
    back: Option<crate::renew::Back>,
}

fn save(d: &Daemon, name: &str) {
    let key = vec![json!({"name": "sessionKey", "domain": ".claude.ai", "value": name})];
    let email = format!("{name}@example.com");
    crate::web::keep(&d.paths, name, email, key, None, false, now_ms()).unwrap();
}

fn lab(tag: &str, web: bool, cic: bool) -> Lab {
    let (mut d, t) = daemon(&format!("br-{tag}"), false);
    (d.settings.web_follow, d.settings.cic_follow) = (web, cic);
    d.settings.language = "en".into();
    save(&d, "perso");
    save(&d, "pro");
    {
        let mut hub = d.web.lock().unwrap();
        hub.cic.account = Some("perso".into());
        // A session uses it.
        hub.cic.used_ms = Some(now_ms());
    }
    let mut l = Lab {
        d,
        _t: t,
        moves: Default::default(),
        calm: vec![],
        back: None,
    };
    l.hands();
    l.d.followed_so_far();
    l
}

impl Lab {
    fn hands(&mut self) {
        let moves = self.moves.clone();
        // Each move ends as soon as it has begun.
        self.d.hands.moves.open = Arc::new(move |a| {
            let hub = a.web.lock().unwrap();
            let to = hub.cic_flow.as_ref().unwrap().to.clone();
            moves.lock().unwrap().push(to);
            anyhow::bail!("a test")
        });
    }

    /// The browser is there: its Connector said what it sees of claude.ai (None: signed out), and Claude in
    /// Chrome can be reached.
    fn opens(&mut self, on: Option<&str>) {
        let now = now_ms();
        let mut hub = self.d.web.lock().unwrap();
        hub.left_ms = 0;
        hub.seen(now);
        hub.connected_ms = now - 2;
        (hub.hello_ms, hub.captured_ms) = (now - 1, now);
        hub.version = crate::web::folder_version();
        hub.abilities = vec![renew_word(), MOVE.into()];
        hub.a11y_state = "ready".into();
        hub.account = on.map(str::to_string);
        hub.signed_in = on.is_some();
        *self.d.here.lock().unwrap() = Some((now, true));
    }

    fn switch(&mut self, to: &str, follow: Option<(bool, bool)>) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.d.handle(Cmd::Switch {
            to: to.into(),
            follow,
            reply: tx,
        });
        rx.recv().unwrap().unwrap();
    }

    /// A turn of the service, once the moves it started are over.
    fn turn(&mut self) {
        self.d.cic_reconcile();
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            {
                let mut hub = self.d.web.lock().unwrap();
                if !hub.cic_flow.as_ref().is_some_and(moving) {
                    break;
                }
                assert!(Instant::now() < end, "the move never ends");
                // Nobody uses claude.ai, which takes the account.
                let mut asked = vec![];
                hub.queue.retain(|c| {
                    let its = c["type"].as_str().is_some_and(|t| t.starts_with("move_"));
                    let its = its || c["type"] == "renew_put";
                    asked.extend(its.then(|| c.clone()));
                    !its
                });
                for c in asked {
                    self.calm
                        .extend(c["calm"].as_bool().filter(|_| c["type"] == "move_look"));
                    let yes =
                        json!({"ok": true, "checked": true, "in_use": false, "offline": false});
                    hub.answered(c["id"].as_i64().unwrap(), yes);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.d.take_web_notes();
        // claude.ai goes back to what it was, as far as this move is concerned.
        self.back = self.d.web.lock().unwrap().renew_back.take();
    }

    fn moved(&self) -> Vec<String> {
        std::mem::take(&mut self.moves.lock().unwrap())
    }

    /// The accounts claude.ai is sent to, by the commands the Connector finds; it carries them out.
    fn goes(&mut self) -> Vec<String> {
        // What it decided to send is queued by a thread of its own.
        let end = Instant::now() + Duration::from_secs(20);
        let sent = |hub: &crate::web::WebHub| {
            !hub.web_goes || hub.queue.iter().any(|c| c["type"] == "switch")
        };
        while !sent(&self.d.web.lock().unwrap()) {
            assert!(Instant::now() < end, "claude.ai is sent nowhere");
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut hub = self.d.web.lock().unwrap();
        let all: Vec<Value> = hub
            .queue
            .drain(..)
            .filter(|c| c["type"] == "switch")
            .collect();
        let mut out = vec![];
        for c in all {
            let to = c["to"].as_str().unwrap().to_string();
            hub.account = Some(to.clone());
            hub.answered(c["id"].as_i64().unwrap(), json!({"ok": true}));
            out.push(to);
        }
        drop(hub);
        while self.d.web.lock().unwrap().web_goes {
            assert!(Instant::now() < end, "it never ends");
            std::thread::sleep(Duration::from_millis(10));
        }
        out
    }

    /// The Connector's answer to the command that sends claude.ai somewhere, taken by who waits for it.
    fn answers(&mut self, how: Value) -> Value {
        let end = Instant::now() + Duration::from_secs(20);
        let mut sent = Value::Null;
        loop {
            let mut hub = self.d.web.lock().unwrap();
            if let Some(i) = hub.queue.iter().position(|c| c["type"] == "switch") {
                sent = hub.queue.remove(i).unwrap();
                hub.answered(sent["id"].as_i64().unwrap(), how.clone());
            }
            if !sent.is_null() && !hub.web_goes {
                return sent;
            }
            drop(hub);
            assert!(Instant::now() < end, "claude.ai is sent nowhere");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The next service on the same folders, the browser having to connect again.
    fn restarts(&mut self) {
        self.d.keep();
        let (_tx, rx) = std::sync::mpsc::channel();
        let (paths, list) = (self.d.paths.clone(), self.d.list.clone());
        let mut d = Daemon::new(
            paths,
            list,
            self.d.settings.clone(),
            false,
            Default::default(),
            rx,
        );
        d.hands = quiet_hands();
        d.handle(Cmd::Restate);
        self.d = d;
        self.hands();
        self.d.followed_so_far();
    }

    /// What they were told of the browser, since last asked.
    fn told(&self) -> Vec<String> {
        let mut all = told(&self.d);
        all.retain(|t| t.contains("claude.ai") || t.contains("Claude in Chrome"));
        all
    }

    fn holds(&self) -> (Option<Wait>, Option<Wait>) {
        let hub = self.d.web.lock().unwrap();
        (hub.web_hold, hub.cic_hold)
    }

    /// As the Connector reports a sign-in the user made on a page of claude.ai's.
    fn signs_in(&mut self, name: &str) {
        save(&self.d, name);
        let active = self.d.active();
        let mut hub = self.d.web.lock().unwrap();
        hub.account = Some(name.into());
        hub.signed_in = true;
        hub.signed_in(name, now_ms());
        hub.put_by_hand(&self.d.paths, active.as_deref());
        hub.went_along(&self.d.paths, Some(name), || active.clone());
        hub.keep_cic(&self.d.paths, |k| {
            k.sign_in_told.remove(name);
        });
    }
}

fn renew_word() -> String {
    crate::renew::SIGN_IN.into()
}

const NONE: Vec<String> = vec![];

#[test]
fn both_follow_a_switch_and_go_there_once() {
    let mut l = lab("both", true, true);
    l.opens(Some("perso"));
    l.switch("pro", None);
    assert_eq!(l.goes(), ["pro"]);
    // Claude in Chrome's turn once claude.ai is there.
    l.turn();
    assert_eq!(l.moved(), ["pro"]);
    l.turn();
    assert_eq!((l.goes(), l.moved()), (NONE, NONE), "tried again later");
    let hub = l.d.web.lock().unwrap();
    let p = hub.cic_pending.clone().unwrap();
    assert_eq!((p.failures, p.cause), (1, Some(Cause::Other)));
    assert_eq!(hub.cic.web_for.as_deref(), Some("pro"));
}

/// 0.19.0 and 0.20.0 kept an account on their list of those they had asked them to sign in to, though they had
/// done it since, on a page of the move's or in the sitting's window.
#[test]
fn an_account_an_older_version_asked_for_is_followed_once_it_has_its_session() {
    let mut l = lab("asked-before", false, true);
    l.d.list.add("third@example.com").unwrap();
    let left = json!({"sign_in_asked": ["pro", "third", "gone"]});
    crate::store::atomic_write(&l.d.paths.state_file(), &left).unwrap();
    l.d.recall();
    let waited = l.d.web.lock().unwrap().cic.sign_in_told.clone();
    assert_eq!(Vec::from_iter(waited), ["third"], "nothing is saved for it");
    l.opens(Some("perso"));
    l.switch("pro", None);
    l.turn();
    assert_eq!((l.moved(), l.told()), (vec!["pro".into()], NONE));
}

#[test]
fn a_switch_of_claude_code_alone_leaves_the_browser_alone() {
    let mut l = lab("alone", true, true);
    l.opens(Some("perso"));
    l.switch("pro", Some((false, false)));
    l.turn();
    assert_eq!((l.goes(), l.moved()), (NONE, NONE));
    // An update restarts the service: the choice was for this switch, which still holds.
    l.restarts();
    l.opens(Some("perso"));
    l.turn();
    assert_eq!((l.goes(), l.moved()), (NONE, NONE));
    // The next switch is as the settings say.
    l.switch("perso", None);
    l.turn();
    l.switch("pro", None);
    assert_eq!(l.goes(), ["pro"]);
}

#[test]
fn a_move_chosen_for_one_switch_waits_for_its_chance() {
    let mut l = lab("once", false, false);
    l.opens(Some("perso"));
    l.d.web.lock().unwrap().a11y_state = "restart".into();
    l.switch("pro", Some((false, true)));
    l.turn();
    assert_eq!(l.holds().1, Some(Wait::Chrome));
    l.restarts();
    l.opens(Some("perso"));
    l.turn();
    assert_eq!(l.moved(), ["pro"]);
}

#[test]
fn claude_ai_follows_a_switch_made_with_the_browser_closed() {
    for restarts in [false, true] {
        let mut l = lab(if restarts { "night" } else { "closed" }, true, false);
        l.switch("pro", None);
        l.turn();
        assert_eq!((l.goes(), l.holds().0), (NONE, Some(Wait::Browser)));
        if restarts {
            l.restarts();
        }
        l.opens(Some("perso"));
        l.turn();
        assert_eq!(l.goes(), ["pro"]);
        // Once: where the user puts it afterwards is theirs.
        l.turn();
        l.signs_in("perso");
        l.turn();
        assert_eq!(l.goes(), NONE);
    }
}

#[test]
fn what_a_browser_that_left_was_asked_is_worked_out_again() {
    let mut l = lab("stale", true, false);
    l.opens(Some("perso"));
    l.switch("pro", None);
    // It closes before it took the command, and Claude Code goes back meanwhile.
    std::thread::sleep(Duration::from_millis(50));
    l.d.web.lock().unwrap().left();
    std::thread::sleep(Duration::from_millis(250));
    l.switch("perso", None);
    l.opens(Some("perso"));
    l.turn();
    assert_eq!(l.goes(), NONE);
    assert_eq!(
        l.d.web.lock().unwrap().cic.web_for.as_deref(),
        Some("perso")
    );
}

#[test]
fn an_account_outside_the_list_keeps_claude_ai() {
    let mut l = lab("theirs", true, false);
    l.opens(None);
    {
        let mut hub = l.d.web.lock().unwrap();
        (hub.signed_in, hub.unknown_email) = (true, Some("work@example.org".into()));
    }
    l.turn();
    assert_eq!((l.goes(), l.holds().0), (NONE, None));
    l.switch("pro", None);
    l.turn();
    assert_eq!((l.goes(), l.holds().0), (NONE, Some(Wait::Theirs)));
    // They signed out of it: claude.ai follows.
    l.opens(None);
    l.turn();
    assert_eq!(l.goes(), ["pro"]);
}

#[test]
fn claude_ai_signed_out_comes_back_and_is_not_tried_in_a_loop() {
    let mut l = lab("out", true, false);
    l.opens(None);
    l.turn();
    let id = {
        std::thread::sleep(Duration::from_millis(60));
        let hub = l.d.web.lock().unwrap();
        let c = &hub.queue[0];
        assert_eq!(
            (&c["type"], &c["to"], &c["calm"]),
            (&json!("switch"), &json!("perso"), &json!(true))
        );
        c["id"].as_i64().unwrap()
    };
    // claude.ai does not answer.
    let bad = json!({"ok": false, "error": "claude.ai did not answer"});
    l.d.web.lock().unwrap().answered(id, bad);
    std::thread::sleep(Duration::from_millis(250));
    l.d.web.lock().unwrap().queue.clear();
    l.turn();
    assert_eq!((l.goes(), l.holds().0), (NONE, Some(Wait::Later)));
    assert!(l.d.web.lock().unwrap().last_error.is_some());
}

#[test]
fn nothing_changes_while_they_use_claude_ai() {
    let mut l = lab("used", true, false);
    l.opens(Some("perso"));
    // Nobody was there three minutes ago: they are back.
    *l.d.here.lock().unwrap() = Some((now_ms() - 170_000, false));
    l.switch("pro", None);
    let end = Instant::now() + Duration::from_secs(20);
    while !l.d.web.lock().unwrap().web_goes {
        assert!(Instant::now() < end, "claude.ai is sent nowhere");
        std::thread::sleep(Duration::from_millis(20));
        l.d.cic_reconcile();
    }
    let calm = l.answers(json!({"ok": false, "in_use": true}));
    assert_eq!(calm["calm"], true);
    l.turn();
    assert_eq!((l.goes(), l.holds().0), (NONE, Some(Wait::InUse)));
    assert!(
        events_of(&l.d, "web.switch_failed").is_empty(),
        "nothing failed"
    );
    // What they ask for does not wait.
    {
        let mut hub = l.d.web.lock().unwrap();
        hub.web_pending = None;
        hub.cic.web_asked = Some("pro".into());
    }
    l.d.cic_reconcile();
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(l.d.web.lock().unwrap().queue[0]["calm"], false);
}

/// Claude Code went to pro, and claude.ai is on its way there: perso's sign-in, which may be renewed at once, waits for
/// that, or claude.ai would go back to perso afterwards.
#[test]
fn a_renewal_waits_for_claude_ai_on_its_way() {
    let mut l = lab("on-its-way", true, false);
    l.d.settings.auto_renew = true;
    let mut o = oauth("RT-perso");
    o["refreshTokenExpiresAt"] = json!(now_ms() + 10 * 86_400_000);
    l.d.paths.main.set_oauth(Some(&o)).unwrap();
    // They have just signed it in to claude.ai.
    let now = Some(now_ms());
    crate::web::note(&l.d.paths, "perso", None, |s| s.at_ms = now);
    l.d.handle(Cmd::Restate);
    l.opens(Some("perso"));
    l.switch("pro", None);
    let renews = |l: &mut Lab| {
        *l.d.here.lock().unwrap() = Some((now_ms(), false));
        l.d.renew_drive();
        l.d.web.lock().unwrap().renew_flow.is_some()
    };
    assert!(!renews(&mut l));
    assert_eq!(l.goes(), ["pro"]);
    assert!(renews(&mut l));
}

/// claude.ai has to follow, and they are on it; meanwhile the sign-in of that very account is renewed.
#[test]
fn a_renewal_that_puts_claude_ai_on_the_account_is_not_claude_ai_following() {
    let mut l = lab("renewed", true, false);
    l.opens(Some("perso"));
    l.switch("pro", None);
    l.answers(json!({"ok": false, "in_use": true}));
    l.d.cic_reconcile();
    assert_eq!(l.holds().0, Some(Wait::InUse));
    let pro = l.d.list.by_name("pro").cloned().unwrap();
    let plan = crate::renew::Plan {
        ways: vec![crate::renew::Way::Connector],
        own: Some(crate::renew::Try::Due),
        ..Default::default()
    };
    crate::renew::start(&l.d.web, &l.d.paths, &pro, plan, now_ms()).unwrap();
    l.d.web.lock().unwrap().account = Some("pro".into());
    l.d.cic_reconcile();
    // It is over, and claude.ai went back.
    l.d.web.lock().unwrap().left();
    let end = Instant::now() + Duration::from_secs(20);
    let runs = |l: &Lab| {
        let hub = l.d.web.lock().unwrap();
        hub.renew_flow.as_ref().is_some_and(crate::renew::running)
    };
    while runs(&l) {
        assert!(Instant::now() < end, "it never ends");
        std::thread::sleep(Duration::from_millis(5));
    }
    {
        let mut hub = l.d.web.lock().unwrap();
        (hub.renew_flow, hub.renew_back, hub.restore_first) = (None, None, false);
        hub.nudge(now_ms());
    }
    l.opens(Some("perso"));
    l.d.cic_reconcile();
    assert_eq!(l.goes(), ["pro"]);
}

/// claude.ai no longer takes the session of the account: they are asked, and sign in in the window opened for that.
/// claude.ai goes back to what it was, then follows.
#[test]
fn once_they_signed_in_where_they_were_asked_to_claude_ai_follows() {
    let mut l = lab("window", true, false);
    l.opens(Some("perso"));
    l.switch("pro", None);
    l.answers(json!({"ok": false, "refused": true}));
    crate::web::forget(&l.d.paths, "pro");
    l.turn();
    assert_eq!((l.holds().0, l.told().len()), (Some(Wait::SignIn), 1));
    save(&l.d, "pro");
    {
        let mut hub = l.d.web.lock().unwrap();
        hub.keep_cic(&l.d.paths, |k| {
            k.sign_in_told.remove("pro");
        });
        hub.signed_in("pro", now_ms());
    }
    l.opens(Some("perso"));
    l.turn();
    assert_eq!(l.goes(), ["pro"]);
}

#[test]
fn claude_in_chrome_left_signed_out_is_signed_in_after_a_switch_back() {
    let mut l = lab("left", false, true);
    l.switch("pro", None);
    l.d.web.lock().unwrap().cic = Kept {
        out: true,
        used_ms: Some(now_ms()),
        ..Kept::default()
    };
    l.switch("perso", None);
    // Not on perso as it was before: a sign-in is owed.
    l.opens(Some("perso"));
    l.turn();
    assert_eq!(l.moved(), ["perso"]);
}

#[test]
fn without_a_claude_ai_session_they_are_asked_once() {
    let mut l = lab("ask", false, true);
    crate::web::forget(&l.d.paths, "pro");
    l.opens(Some("perso"));
    l.switch("pro", None);
    l.turn();
    assert_eq!(l.holds().1, Some(Wait::SignIn));
    assert_eq!(l.moved(), NONE, "nothing is touched");
    let told = l.told();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("pro@example.com"));
    // Where a notification takes no click, it names the button that serves: the window has it for this account.
    let button =
        told[0].contains("“Sign in in the browser”") && told[0].contains("Settings → Browser");
    assert_eq!(button, !cfg!(target_os = "linux"), "{told:?}");
    assert_eq!(l.d.web_view()["asked"], json!(["pro"]));
    // Not again, after another switch there nor an update.
    l.switch("perso", None);
    l.switch("pro", None);
    l.restarts();
    l.opens(Some("perso"));
    l.turn();
    assert_eq!((l.told(), l.moved()), (NONE, NONE));
    // They sign in: it goes there by itself.
    l.signs_in("pro");
    l.turn();
    assert_eq!((l.told(), l.moved()), (NONE, vec!["pro".to_string()]));
    // Its session is lost again later on: asked anew.
    crate::web::forget(&l.d.paths, "pro");
    l.turn();
    assert_eq!(l.told().len(), 1);
}

#[test]
fn what_they_were_asked_leaves_the_screen_once_it_is_done() {
    let mut l = lab("asked-gone", false, true);
    crate::web::forget(&l.d.paths, "pro");
    l.opens(Some("perso"));
    l.switch("pro", None);
    l.turn();
    assert_eq!(on_screen(&mut l.d), 1);
    // Asked about another account too: neither takes the place of the other.
    crate::web::forget(&l.d.paths, "perso");
    l.d.ask_web_sign_in("perso");
    assert_eq!(on_screen(&mut l.d), 2);
    l.signs_in("pro");
    assert_eq!(on_screen(&mut l.d), 1);
    l.signs_in("perso");
    assert_eq!(on_screen(&mut l.d), 0);
}

/// Two browsers with the Connector: only the first one has a session of the account.
#[test]
fn what_they_were_asked_in_another_browser_does_not_hold_this_one() {
    let mut l = lab("two-browsers", false, true);
    for n in ["perso", "pro"] {
        let key = vec![json!({"name": "sessionKey", "domain": ".claude.ai", "value": n})];
        let email = format!("{n}@example.com");
        crate::web::keep(&l.d.paths, n, email, key, Some("x"), false, now_ms()).unwrap();
    }
    let comes = |l: &mut Lab, who: &str| {
        let mut hub = l.d.web.lock().unwrap();
        hub.left();
        assert!(hub.heard(who, now_ms()));
        drop(hub);
        l.opens(Some("perso"));
        // Its page is looked at first.
        l.turn();
        l.moved();
        let mut hub = l.d.web.lock().unwrap();
        hub.cic_pending = None;
        hub.keep_cic(&l.d.paths, |k| k.looked(crate::a11y::Who::Target, "perso"));
    };
    comes(&mut l, "y");
    l.switch("pro", None);
    l.turn();
    assert_eq!((l.holds().1, l.told().len()), (Some(Wait::SignIn), 1));
    comes(&mut l, "x");
    l.turn();
    assert_eq!(l.moved(), ["pro"]);
}

#[test]
fn a_claude_ai_sign_in_too_old_is_asked_for_and_kept() {
    let mut l = lab("old", false, true);
    l.opens(Some("perso"));
    l.switch("pro", None);
    l.turn();
    l.moved();
    {
        let mut hub = l.d.web.lock().unwrap();
        let p = hub.cic_pending.as_mut().unwrap();
        p.failed(Cause::Reauth, crate::renew::REAUTH, now_ms());
        let data = json!({"account": "pro", "cause": "reauth", "error": "x"});
        hub.notes.push_back(("cic.failed".into(), data));
    }
    l.turn();
    assert_eq!((l.told().len(), l.moved()), (1, NONE));
    assert!(crate::web::has(&l.d.paths, "pro"), "it works for claude.ai");
    // Nor is it tried again after a restart.
    l.restarts();
    l.opens(Some("perso"));
    l.turn();
    assert_eq!(
        (l.told(), l.moved(), l.holds().1),
        (NONE, NONE, Some(Wait::SignIn))
    );
    l.signs_in("pro");
    l.turn();
    assert_eq!(l.moved(), ["pro"]);
}

/// claude.ai wanted to see a person before it let Claude in Chrome in, and nobody was there.
#[test]
fn a_check_that_a_person_is_there_is_theirs_to_begin_again() {
    let mut l = lab("check", false, true);
    let paths = l.d.paths.clone();
    l.opens(Some("perso"));
    l.switch("pro", None);
    l.turn();
    assert_eq!(l.moved(), ["pro"]);
    // It waits for them: its page is in front of them.
    let note = |l: &mut Lab, kind: &str, data: Value| {
        let mut hub = l.d.web.lock().unwrap();
        hub.notes.push_back((kind.into(), data));
        drop(hub);
        l.d.take_web_notes();
        l.told()
    };
    let flow = |stage: &str| crate::web::moves::CicFlow {
        to: "pro".into(),
        stage: stage.into(),
        ..Default::default()
    };
    l.d.web.lock().unwrap().cic_flow = Some(flow("check"));
    let told = note(&mut l, "cic.check", json!({"account": "pro"}));
    assert!(
        told.len() == 1 && told[0].contains("press “Authorize” there"),
        "{told:?}"
    );
    assert_eq!(on_screen(&mut l.d), 1);
    // Their click brings it to the front, and starts nothing.
    let r = l.d.move_cic("pro").unwrap();
    assert_eq!((r["mode"].as_str(), l.moved()), (Some("auto"), NONE));
    let shown = |c: &Value| c["type"] == "move_show";
    assert!(l.d.web.lock().unwrap().queue.iter().any(shown));
    assert!(l.d.move_cic("perso").is_err());
    // Answered, the question goes.
    l.d.web.lock().unwrap().cic_flow = Some(flow("done"));
    assert_eq!(on_screen(&mut l.d), 0);
    {
        let mut hub = l.d.web.lock().unwrap();
        hub.cic_flow = None;
        hub.keep_cic(&paths, |k| {
            (k.account, k.out, k.check) = (None, true, Some("pro".into()));
        });
        let p = hub.cic_pending.as_mut().unwrap();
        p.failed(Cause::Check, crate::a11y::CHECK, now_ms());
    }
    let told = note(
        &mut l,
        "cic.failed",
        json!({"account": "pro", "cause": "check"}),
    );
    assert!(
        told.len() == 1 && told[0].contains("Nobody answered"),
        "{told:?}"
    );
    // Never without them, however long it is, and whichever service is there.
    l.turn();
    let waits = Some(Wait::Check);
    assert_eq!(
        (l.moved(), l.holds().1, on_screen(&mut l.d)),
        (NONE, waits, 1)
    );
    l.restarts();
    l.opens(Some("perso"));
    l.turn();
    assert_eq!((l.told(), l.moved(), l.holds().1), (NONE, NONE, waits));
    // What they were asked stays on the screen, whatever the browser is at.
    l.d.ask_check("pro", "cic_check_ask");
    l.d.web.lock().unwrap().cic_pending = None;
    assert_eq!((l.told().len(), on_screen(&mut l.d)), (1, 1));
    // Their click begins it again, once: not for the next service, which has it from the disk that they asked.
    let r = l.d.move_cic("pro").unwrap();
    assert_eq!(r["mode"], "auto");
    l.turn();
    assert_eq!(l.moved(), ["pro"]);
    l.turn();
    assert_eq!((l.moved(), l.holds().1), (NONE, waits));
    l.restarts();
    l.opens(Some("perso"));
    l.turn();
    l.turn();
    let asked = l.d.web.lock().unwrap().cic.asked.clone();
    assert_eq!(asked.as_deref(), Some("pro"));
    assert_eq!((l.moved(), l.holds().1), (NONE, waits));
    // They signed it in themselves meanwhile: it is looked at. Not on another account, nor in another browser.
    {
        let mut hub = l.d.web.lock().unwrap();
        hub.keep_cic(&paths, |k| (k.asked, k.client) = (None, Some("x".into())));
        hub.client = Some("x".into());
        for (on, client) in [("perso", "x"), ("pro", "y")] {
            hub.account = Some(on.into());
            hub.let_in(&paths, Some(client), now_ms());
            assert_eq!(hub.cic.check.as_deref(), Some("pro"));
        }
        let p = hub.cic_pending.as_mut().unwrap();
        p.failed(Cause::Check, crate::a11y::CHECK, now_ms());
    }
    l.turn();
    assert_eq!((l.moved(), l.holds().1), (NONE, waits));
    l.d.web.lock().unwrap().let_in(&paths, Some("x"), now_ms());
    l.turn();
    assert_eq!(l.moved(), ["pro"]);
    // Claude Code goes elsewhere: what is owed there begins afresh.
    let again = |k: &mut Kept| k.check = Some("pro".into());
    l.d.web.lock().unwrap().keep_cic(&paths, again);
    l.switch("perso", None);
    l.turn();
    assert_eq!(l.moved(), ["perso"]);
    assert_eq!(l.d.web.lock().unwrap().cic.check, None);
    // It does not follow Claude Code any more: nobody is asked for anything.
    let again = |k: &mut Kept| k.check = Some("perso".into());
    l.d.web.lock().unwrap().keep_cic(&paths, again);
    l.d.ask_check("perso", "cic_check_ask");
    assert_eq!(on_screen(&mut l.d), 1);
    l.d.settings.cic_follow = false;
    l.turn();
    assert_eq!(on_screen(&mut l.d), 0);
    assert_eq!(l.d.web.lock().unwrap().cic.check, None);
}

#[test]
fn a_move_asked_for_stays_where_it_was_put() {
    let mut l = lab("hand", false, true);
    l.opens(Some("perso"));
    let r = l.d.move_cic("pro").unwrap();
    assert_eq!(r["mode"], "auto");
    l.turn();
    assert_eq!(l.moved(), ["pro"]);
    // It failed: it is still what they asked for, after an update too.
    l.restarts();
    l.opens(Some("perso"));
    l.turn();
    assert_eq!(l.moved(), ["pro"]);
    // Done: it stays there while Claude Code is on perso, after an update too.
    let paths = l.d.paths.clone();
    let there = |k: &mut Kept| k.looked(crate::a11y::Who::Target, "pro");
    l.d.web.lock().unwrap().keep_cic(&paths, there);
    l.turn();
    l.restarts();
    l.opens(Some("perso"));
    l.turn();
    assert_eq!(l.moved(), NONE);
    // Until the next switch.
    l.switch("pro", None);
    l.switch("perso", None);
    l.turn();
    assert_eq!(l.moved(), ["perso"]);
    assert!(l.d.move_cic("nobody").is_err());
}

#[test]
fn a_move_asked_for_that_cannot_run_says_what_it_waits_for() {
    let mut l = lab("why", false, true);
    let r = l.d.move_cic("pro").unwrap();
    assert_eq!(r, json!({"mode": "waits", "why": "browser"}));
    l.opens(Some("perso"));
    l.d.web.lock().unwrap().cic_here = Some(false);
    let r = l.d.move_cic("pro").unwrap();
    assert_eq!(r["why"], "not_installed");
    assert_eq!(l.moved(), NONE);
    l.d.web.lock().unwrap().cic_here = Some(true);
    l.turn();
    assert_eq!(l.moved(), ["pro"]);
}

#[test]
fn where_claude_in_chrome_follows_claude_ai_the_two_go_together() {
    let mut l = lab("site", false, true);
    l.d.web.lock().unwrap().cic.follows_site = true;
    l.opens(Some("perso"));
    // claude.ai goes too, whatever its own setting.
    l.switch("pro", None);
    assert_eq!(l.goes(), ["pro"]);
    l.turn();
    assert_eq!(l.moved(), ["pro"], "and it is looked at");
    // They sign claude.ai in elsewhere: Claude in Chrome went along, and both stay.
    l.signs_in("perso");
    l.turn();
    assert_eq!((l.goes(), l.moved()), (NONE, NONE));
    // claude.ai is on an account outside the list: neither is taken from there.
    l.opens(None);
    {
        let mut hub = l.d.web.lock().unwrap();
        hub.signed_in = true;
        hub.went_along(&l.d.paths, None, || Some("pro".into()));
    }
    l.switch("perso", None);
    l.turn();
    assert_eq!((l.goes(), l.moved()), (NONE, NONE));
    assert_eq!(l.holds(), (Some(Wait::Theirs), Some(Wait::Theirs)));
}

/// Claude Code switched in the night, and nobody was there three minutes ago: what counts is that they type now.
#[test]
fn however_late_nothing_opens_while_they_type() {
    let mut l = lab("types", false, true);
    let idle = Arc::new(Mutex::new(500));
    let seen = idle.clone();
    l.d.hands.moves.look = Arc::new(move || crate::presence::Presence {
        idle_ms: Some(*seen.lock().unwrap()),
        locked: false,
    });
    l.opens(Some("perso"));
    let mut owed = crate::cic::Pending::new("pro", now_ms());
    owed.since_ms -= 8 * 3_600_000;
    l.d.web.lock().unwrap().cic_pending = Some(owed);
    *l.d.here.lock().unwrap() = Some((now_ms() - 170_000, false));
    l.switch("pro", None);
    l.turn();
    assert_eq!((l.moved(), l.holds().1), (NONE, Some(Wait::InUse)));
    // They stop for a moment.
    *idle.lock().unwrap() = 12_000;
    l.d.web.lock().unwrap().nudge(now_ms());
    l.turn();
    assert_eq!(l.moved(), ["pro"]);
}

/// The service starts, and claude.ai takes its time to say whose session it has.
#[test]
fn a_move_waits_to_know_whose_claude_ai_is() {
    let mut l = lab("slow", false, true);
    l.d.web.lock().unwrap().cic.follows_site = true;
    l.opens(None);
    let captured = std::mem::take(&mut l.d.web.lock().unwrap().captured_ms);
    l.switch("pro", None);
    l.turn();
    assert_eq!((l.goes(), l.moved()), (NONE, NONE));
    // An account of theirs outside the list.
    let mut hub = l.d.web.lock().unwrap();
    (hub.captured_ms, hub.signed_in) = (captured, true);
    drop(hub);
    l.turn();
    assert_eq!((l.goes(), l.moved()), (NONE, NONE));
    assert_eq!(l.holds(), (Some(Wait::Theirs), Some(Wait::Theirs)));
}

#[test]
fn nothing_starts_while_an_update_is_installed_nor_when_only_observing() {
    for observe in [false, true] {
        let mut l = lab(if observe { "observe" } else { "update" }, true, true);
        l.opens(Some("perso"));
        l.d.updates.lock().unwrap().installing = (!observe).then(Default::default);
        l.d.observe_only = observe;
        l.d.web.lock().unwrap().cic.account = Some("pro".into());
        l.d.web.lock().unwrap().cic.web_for = Some("pro".into());
        l.turn();
        assert_eq!((l.goes(), l.moved()), (NONE, NONE));
    }
}

#[test]
fn a_switch_nobody_needs_it_for_leaves_it_alone() {
    let mut l = lab("unused", false, true);
    let paths = l.d.paths.clone();
    let never = |k: &mut Kept| k.used_ms = None;
    l.d.web.lock().unwrap().keep_cic(&paths, never);
    l.opens(Some("perso"));
    l.switch("pro", None);
    l.turn();
    assert_eq!((l.moved(), l.holds().1), (NONE, Some(Wait::Unused)));
    // Nor does a new start of the service.
    l.restarts();
    l.opens(Some("perso"));
    l.turn();
    assert_eq!((l.moved(), l.holds().1), (NONE, Some(Wait::Unused)));
    assert!(events_of(&l.d, "cic.hold").is_empty(), "it is no news");
    // A session is about to use it.
    l.d.web.lock().unwrap().cic_used(&paths, now_ms());
    l.turn();
    assert_eq!(l.moved(), ["pro"]);
    // It is kept: an update restarts the service.
    assert!(Kept::load(&paths).used(now_ms()));
}

#[test]
fn a_session_that_used_it_before_is_found_in_its_transcript() {
    let mut l = lab("transcript", false, true);
    l.d.web.lock().unwrap().cic.used_ms = None;
    let dir = l.d.paths.main.dir.join("projects/-work");
    std::fs::create_dir_all(&dir).unwrap();
    let call =
        json!([{"type": "tool_use", "name": "mcp__claude-in-chrome__navigate", "input": {}}]);
    let at = chrono::Utc::now().to_rfc3339();
    let line = json!({"type": "assistant", "timestamp": at, "message": {"content": call}});
    std::fs::write(dir.join("c.jsonl"), format!("{line}\n")).unwrap();
    l.opens(Some("perso"));
    l.switch("pro", None);
    let end = Instant::now() + Duration::from_secs(20);
    while !l.d.web.lock().unwrap().cic.used(now_ms()) {
        assert!(Instant::now() < end, "the transcript is not read");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_call_is_known_to_wait_for_as_long_as_it_does() {
    let mut hub = crate::web::WebHub::default();
    let now = now_ms();
    for s in 0..30 {
        hub.call_waits(now + s * 1000);
    }
    assert_eq!(hub.pressing(now + 29_500), Some(29_500));
    // It went on, or gave up.
    assert_eq!(hub.pressing(now + 33_000), None);
    hub.call_waits(now + 40_000);
    assert_eq!(hub.pressing(now + 40_000), Some(0));
}

/// Where it follows claude.ai, that is what tells where it is.
#[test]
fn it_is_shown_where_claude_ai_took_it() {
    let mut l = lab("shown", false, true);
    l.opens(Some("perso"));
    let paths = l.d.paths.clone();
    let went = |l: &Lab, to: Option<&str>| {
        let mut hub = l.d.web.lock().unwrap();
        hub.went_along(&paths, to, || Some("perso".into()));
        (hub.cic.account.clone(), hub.cic.guessed)
    };
    // It does not follow claude.ai, as far as is known.
    let perso = Some("perso".to_string());
    assert_eq!(went(&l, Some("pro")), (perso, false));
    l.d.web.lock().unwrap().cic.follows_site = true;
    assert_eq!(went(&l, Some("pro")), (Some("pro".into()), true));
    // They put it there: it is left there until the next switch.
    l.turn();
    assert_eq!((l.moved(), l.holds().1), (NONE, None));
    assert_eq!(went(&l, None), (None, false));
    l.turn();
    assert_eq!(l.moved(), NONE);
    // claude.ai goes first.
    l.switch("pro", None);
    assert_eq!(l.goes(), ["pro"]);
    l.turn();
    assert_eq!(l.moved(), ["pro"]);
}

/// Moves signed it out, failed, and put it back where it was, three times: that is enough.
#[test]
fn it_is_not_signed_out_for_nothing_for_ever() {
    let mut l = lab("tried", false, true);
    let paths = l.d.paths.clone();
    let tried = |l: &Lab, account: Option<&str>| {
        let mut hub = l.d.web.lock().unwrap();
        hub.keep_cic(&paths, |k| {
            (k.account, k.out) = (account.map(str::to_string), account.is_none());
            k.lost = Some(("pro".into(), crate::cic::TRIES));
        });
        hub.cic_pending = None;
    };
    l.opens(Some("perso"));
    l.switch("pro", None);
    l.turn();
    assert_eq!(l.moved(), ["pro"]);
    // Less often, it goes on, and nobody is told anything.
    let fails = |l: &mut Lab, times: u32| {
        tried(l, Some("perso"));
        let data = json!({"account": "pro", "cause": "other", "error": "x"});
        let mut hub = l.d.web.lock().unwrap();
        hub.cic.lost = Some(("pro".into(), times));
        hub.notes.push_back(("cic.failed".into(), data));
        drop(hub);
        l.d.take_web_notes();
        l.told()
    };
    assert_eq!(fails(&mut l, 2), NONE);
    l.turn();
    assert_eq!(l.moved(), ["pro"]);
    // Said as that begins, with what to press.
    let said = fails(&mut l, 3);
    assert!(
        said.len() == 1
            && said[0].contains("Claude in Chrome stayed on perso@example.com")
            && said[0].contains("Going to pro@example.com failed")
            && said[0].contains("“Move it now”"),
        "{said:?}"
    );
    l.turn();
    assert_eq!((l.moved(), l.holds().1), (NONE, Some(Wait::Tried)));
    // Nor by the next service.
    l.restarts();
    l.opens(Some("perso"));
    l.turn();
    assert_eq!((l.moved(), l.holds().1), (NONE, Some(Wait::Tried)));
    // They ask for it; then it is put back again, and Claude Code goes elsewhere and comes back.
    l.d.move_cic("pro").unwrap();
    l.turn();
    assert_eq!(l.moved(), ["pro"]);
    tried(&l, Some("perso"));
    l.switch("perso", None);
    l.switch("pro", None);
    l.turn();
    assert_eq!(l.moved(), ["pro"]);
    // It could not be put back: it has nothing more to lose.
    tried(&l, None);
    l.turn();
    assert_eq!(l.moved(), ["pro"]);
}

/// claude.ai refused the account though its session is saved here: the move waits for them, whatever is saved.
#[test]
fn a_question_stays_for_as_long_as_the_move_waits_for_it() {
    for (tag, why) in [
        (
            "out",
            "claude.ai is signed out in this browser: pro@example.com's saved session has expired",
        ),
        (
            "other",
            "claude.ai is not signed in with pro@example.com in this browser",
        ),
        ("reauth", "claude.ai asks to sign in to claude.ai again"),
    ] {
        let mut l = lab(&format!("asked-{tag}"), false, true);
        l.d.hands.moves.open = Arc::new(move |_| anyhow::bail!("{why}"));
        l.opens(Some("perso"));
        l.switch("pro", None);
        l.turn();
        assert_eq!(l.told().len(), 1, "{tag}");
        l.turn();
        assert_eq!(l.holds().1, Some(Wait::SignIn), "{tag}");
        assert_eq!(on_screen(&mut l.d), 1, "{tag}");
        l.signs_in("pro");
        assert_eq!(on_screen(&mut l.d), 0, "{tag}");
    }
}

/// They chose the wrong account, and go back while claude.ai is on its way there.
#[test]
fn claude_ai_goes_back_with_claude_code_however_soon() {
    for follows in [false, true] {
        let mut l = lab(&format!("at-once-{follows}"), !follows, follows);
        l.d.web.lock().unwrap().cic.follows_site = follows;
        l.opens(Some("perso"));
        l.switch("pro", None);
        let end = Instant::now() + Duration::from_secs(20);
        // The Connector has put claude.ai on it, and has not answered yet.
        let id = loop {
            let mut hub = l.d.web.lock().unwrap();
            if let Some(i) = hub.queue.iter().position(|c| c["type"] == "switch") {
                hub.account = Some("pro".into());
                break hub.queue.remove(i).unwrap()["id"].as_i64().unwrap();
            }
            drop(hub);
            assert!(Instant::now() < end, "claude.ai is sent nowhere");
            std::thread::sleep(Duration::from_millis(5));
        };
        l.switch("perso", None);
        l.d.web.lock().unwrap().answered(id, json!({"ok": true}));
        while l.d.web.lock().unwrap().web_goes {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(5));
        }
        l.d.cic_reconcile();
        assert_eq!(l.goes(), ["perso"], "Claude in Chrome follows: {follows}");
    }
}

/// claude.ai has followed, they put it elsewhere by hand, and a session uses Claude in Chrome later: the move only
/// borrows claude.ai.
#[test]
fn a_move_leaves_claude_ai_where_they_put_it_since() {
    for (tag, by_hand, back) in [("since", true, "perso"), ("there", false, "pro")] {
        let mut l = lab(tag, true, true);
        let paths = l.d.paths.clone();
        l.d.web
            .lock()
            .unwrap()
            .keep_cic(&paths, |k| k.used_ms = None);
        l.d.hands.moves.open = Arc::new(|_| Ok(vec![Box::new(Its) as _]));
        l.opens(Some("perso"));
        l.switch("pro", None);
        assert_eq!(l.goes(), ["pro"]);
        l.turn();
        assert_eq!(l.holds().1, Some(Wait::Unused));
        if by_hand {
            l.signs_in("perso");
            l.turn();
        }
        l.d.web.lock().unwrap().cic_used(&paths, now_ms());
        l.turn();
        let on = l.d.web.lock().unwrap().cic.account.clone();
        assert_eq!(on.as_deref(), Some("pro"), "{tag}");
        let to = l.back.take().unwrap().account;
        assert_eq!(to.as_deref(), Some(back), "{tag}");
    }
}

/// Claude in Chrome's page, on another account than Claude Code's: it signs in where claude.ai is.
struct Its;

impl crate::web::moves::Options for Its {
    fn page(&self) -> String {
        "its page".into()
    }
    fn ask(&mut self) -> anyhow::Result<()> {
        Ok(())
    }
    fn show(&mut self) -> anyhow::Result<()> {
        Ok(())
    }
    fn look(&mut self, _: &str) -> anyhow::Result<crate::a11y::Who> {
        Ok(crate::a11y::Who::Other)
    }
    fn resign(
        &mut self,
        _: &str,
        _: bool,
        may: &dyn Fn() -> bool,
        _: &dyn Fn() -> crate::a11y::Word,
        stage: &mut dyn FnMut(&str),
    ) -> anyhow::Result<crate::a11y::How> {
        assert!(may());
        stage(crate::a11y::SIGNING_OUT);
        stage(crate::a11y::SIGNED_OUT);
        Ok(crate::a11y::How::SignedIn)
    }
}

/// A session's call that waits does not wait for them to leave claude.ai for ever.
#[test]
fn a_call_that_has_waited_long_enough_is_given_its_turn() {
    let mut l = lab("manners", false, true);
    l.opens(Some("perso"));
    l.switch("pro", None);
    for waits_s in [1, 21] {
        let mut hub = l.d.web.lock().unwrap();
        hub.cic_pending = None;
        for s in 0..=waits_s {
            hub.call_waits(now_ms() - 1000 * (waits_s - s));
        }
        drop(hub);
        l.turn();
    }
    assert_eq!(l.calm, [true, false]);
}

#[test]
fn what_it_lost_is_said_once() {
    let mut l = lab("lost", false, true);
    let note = |l: &mut Lab, by_user: bool| {
        let note = json!({"account": "pro", "by_user": by_user});
        let mut hub = l.d.web.lock().unwrap();
        hub.notes.push_back(("cic.signed_out".into(), note));
        drop(hub);
        l.d.take_web_notes();
        l.told()
    };
    // They asked for it, and saw what it costs.
    assert!(note(&mut l, true).is_empty());
    let said = note(&mut l, false);
    assert!(
        said.len() == 1 && said[0].contains("pro@example.com"),
        "{said:?}"
    );
    assert!(
        said[0].contains("shortcuts and scheduled tasks"),
        "{said:?}"
    );
    assert!(note(&mut l, false).is_empty());
    assert!(Kept::load(&l.d.paths).told);
}

/// Where the accessibility cannot work, they press Claude in Chrome's buttons themselves: claude.ai is on the account
/// for that, then goes back.
#[test]
fn a_move_the_person_makes_in_part_puts_claude_ai_back() {
    let mut l = lab("guided", false, true);
    l.opens(Some("perso"));
    l.d.web.lock().unwrap().a11y_state = "no_gi".into();
    assert_eq!(l.d.move_cic("pro").unwrap()["mode"], "guided");
    let end = Instant::now() + Duration::from_secs(20);
    let mut put = false;
    loop {
        let mut hub = l.d.web.lock().unwrap();
        if let Some(i) = hub.queue.iter().position(|c| c["type"] == "renew_put") {
            let c = hub.queue.remove(i).unwrap();
            hub.account = Some("pro".into());
            let done = json!({"ok": true, "checked": true});
            hub.answered(c["id"].as_i64().unwrap(), done);
            put = true;
        }
        if put && !hub.cic_flow.as_ref().is_some_and(moving) {
            break;
        }
        drop(hub);
        assert!(Instant::now() < end, "it never ends");
        std::thread::sleep(Duration::from_millis(5));
    }
    l.d.renew_drive();
    let hub = l.d.web.lock().unwrap();
    let back = hub.queue.iter().find(|c| c["type"] == "renew_end");
    assert_eq!(back.expect("claude.ai is left there")["to"], "perso");
}

/// Up to 0.20.0, a small program of ours kept a connection to Chrome's DevTools, which they had allowed there: they
/// are told once that it can be turned off.
#[test]
fn what_the_keeper_left_goes() {
    let l = lab("keeper", false, false);
    let state = l.d.paths.state.clone();
    // Its number is another program's by now: this test's.
    let gone = json!({"pid": std::process::id()});
    std::fs::write(state.join("cdp.json"), gone.to_string()).unwrap();
    std::fs::write(state.join("cdp.sock"), "").unwrap();
    l.d.end_keeper();
    assert!(!state.join("cdp.json").exists() && !state.join("cdp.sock").exists());
    let said = told(&l.d);
    let where_ = "chrome://inspect/#remote-debugging";
    assert!(said.len() == 1 && said[0].contains(where_), "{said:?}");
    // The next service has nothing to say.
    l.d.end_keeper();
    assert!(told(&l.d).is_empty());
    // One that still answers where it said is ended.
    #[cfg(unix)]
    {
        let _there = std::os::unix::net::UnixListener::bind(state.join("cdp.sock")).unwrap();
        let mut keeper = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let left = json!({"pid": keeper.id()});
        std::fs::write(state.join("cdp.json"), left.to_string()).unwrap();
        crate::web::end_keeper(&l.d.paths);
        assert!(!keeper.wait().unwrap().success());
        assert!(!state.join("cdp.json").exists());
    }
}
