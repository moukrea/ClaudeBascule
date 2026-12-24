//! Claude Code sign-ins: where a finished one lands, what is renewed without the user, the sitting,
//! and what they are asked.

use super::*;
use crate::login::Proof;
use crate::opener::Not;
use crate::renew;
use crate::web::SignIn;

const DAY: i64 = 86_400_000;
const HOUR: i64 = 3_600_000;
const MIN: i64 = 60_000;

fn renewal(d: &Daemon, name: &str) -> Value {
    published(d, name)["renew"].clone()
}

/// A sign-in that ends in `days` days.
fn ends_in(rt: &str, days: f64) -> Value {
    let mut o = oauth(rt);
    o["refreshTokenExpiresAt"] = json!(now_ms() + (days * DAY as f64) as i64);
    o
}

/// A claude.ai session saved for the account, from a sign-in made `days` days ago (None: nobody noted
/// when).
fn save_session(d: &Daemon, name: &str, days: Option<i64>) {
    crate::web::save(
        &d.paths,
        name,
        &crate::web::WebSession {
            email: format!("{name}@example.com"),
            cookies: vec![json!({"name": "sessionKey", "value": name, "session": true})],
            saved_at: now_ms(),
            sign_in: SignIn {
                at_ms: days.map(|d| now_ms() - d * DAY),
                ..SignIn::default()
            },
            client: None,
        },
    )
    .unwrap();
}

/// What a test sees of what the service does outside, and what it chooses of the outside.
struct Outside {
    opened: u32,
    here: bool,
    proof: Proof,
    opens: Result<(), Not>,
}

/// Three accounts: perso active, pro and work resting, each signed in to Claude Code and to claude.ai
/// 20 days ago, for 10 more days.
struct Lab {
    d: Daemon,
    _t: Tmp,
    out: Arc<Mutex<Outside>>,
    /// The `renew_end` commands the Connector was given and carried out.
    ended: Vec<Value>,
    /// It does not carry them out.
    stuck: bool,
}

fn hands(out: &Arc<Mutex<Outside>>) -> Hands {
    let (a, b, c) = (out.clone(), out.clone(), out.clone());
    Hands {
        here: Arc::new(move || a.lock().unwrap().here),
        open: Arc::new(move |_| {
            let mut o = b.lock().unwrap();
            o.opened += 1;
            o.opens.clone()
        }),
        prove: Arc::new(move |_, _| c.lock().unwrap().proof.clone()),
        ..quiet_hands()
    }
}

fn lab(tag: &str) -> Lab {
    let (mut d, t) = daemon(tag, false);
    d.list.add("work@example.com").unwrap();
    d.list.save(&d.paths.accounts_file()).unwrap();
    let work = d.paths.account_slot("work");
    work.set_oauth(Some(&oauth("RT-work"))).unwrap();
    work.set_account(Some(&json!({"emailAddress": "work@example.com"})))
        .unwrap();
    d.settings.notify = true;
    d.settings.language = "en".into();
    let out = Arc::new(Mutex::new(Outside {
        opened: 0,
        here: true,
        proof: Proof::Works(Box::default()),
        opens: Ok(()),
    }));
    d.hands = hands(&out);
    let mut l = Lab {
        d,
        _t: t,
        out,
        ended: vec![],
        stuck: false,
    };
    let now = now_ms();
    for n in ["perso", "pro", "work"] {
        l.set(n, &ends_in(&format!("RT-{n}"), 10.5));
        l.d.kept.done.insert(
            n.into(),
            renew::Done {
                at_ms: now - 20 * DAY + MIN,
                ends_ms: Some(now + 10 * DAY),
            },
        );
    }
    l
}

impl Lab {
    fn set(&mut self, name: &str, o: &Value) {
        let slot = if name == "perso" {
            self.d.paths.main.clone()
        } else {
            self.d.paths.account_slot(name)
        };
        slot.set_oauth(Some(o)).unwrap();
        self.d.handle(Cmd::Restate);
    }

    /// One turn at `now`, somebody being at the computer or not as the test says.
    fn turn(&mut self, now: i64) {
        self.puts_back();
        *self.d.here.lock().unwrap() = Some((now, self.out.lock().unwrap().here));
        self.d.take_web_notes();
        self.d.renew_drive_at(now);
    }

    fn told(&self) -> Vec<String> {
        let all = self.d.told.borrow_mut().drain(..).collect::<Vec<_>>();
        let line = |n: crate::platform::Notice| format!("{} | {}", n.title, n.body);
        all.into_iter().map(line).collect()
    }

    /// The Connector is there, and said what it sees of claude.ai: `on`.
    fn connect(&self, now: i64, on: &str) {
        let mut hub = self.d.web.lock().unwrap();
        hub.seen(now);
        hub.hello_ms = hub.connected_ms.max(hub.hello_ms).max(1);
        hub.captured_ms = now;
        hub.abilities = vec![renew::SIGN_IN.into(), crate::web::MOVE.into()];
        hub.version = crate::web::folder_version();
        hub.account = Some(on.into());
        hub.signed_in = true;
    }

    /// The Connector of the browser `client` comes, takes charge, and says what it sees.
    fn there(&self, client: &str, now: i64, on: &str) {
        assert!(self.d.web.lock().unwrap().heard(client, now));
        self.connect(now, on);
    }

    /// The user signs `name` in to claude.ai in their browser, as the Connector reports it.
    fn signs_in_to_claude_ai(&self, name: &str) {
        let cookies =
            vec![json!({"name": "sessionKey", "value": format!("{name}-new"), "session": true})];
        let email = format!("{name}@example.com");
        crate::web::keep(&self.d.paths, name, email, cookies, None, true, now_ms()).unwrap();
        let mut hub = self.d.web.lock().unwrap();
        hub.account = Some(name.into());
        hub.signed_in(name, now_ms());
    }

    fn running(&self) -> Option<String> {
        let hub = self.d.web.lock().unwrap();
        let f = hub.renew_flow.as_ref().filter(|f| renew::running(f));
        f.map(|f| f.account.clone())
    }

    /// The renewal under way asked the Connector for claude.ai: its first command.
    fn put(&self) -> Value {
        for _ in 0..500 {
            let mut hub = self.d.web.lock().unwrap();
            if let Some(i) = hub.queue.iter().position(|c| c["type"] == "renew_put") {
                return hub.queue.remove(i).unwrap();
            }
            drop(hub);
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("no renew_put");
    }

    /// The renewal under way ends as this test says: its own try is refused at once (there is no
    /// browser), and `note` takes the place of what it reports; `left`: Claude Code left the sign-in
    /// of this refresh token.
    fn ends(&mut self, note: &str, data: Value, left: Option<&str>, now: i64) {
        let name = self.running().expect("a renewal runs");
        let started = {
            let c = self.put();
            let mut hub = self.d.web.lock().unwrap();
            hub.answered(
                c["id"].as_i64().unwrap(),
                json!({"ok": false, "error": "a test"}),
            );
            hub.renew_flow.as_ref().unwrap().started_ms
        };
        for _ in 0..500 {
            if self.running().is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if let Some(rt) = left {
            signs_in(&self.d, &name, rt);
        }
        let mut hub = self.d.web.lock().unwrap();
        let own = {
            let (_, v) = hub.notes.iter().find(|(k, _)| k == "renew.failed").unwrap();
            v.clone()
        };
        hub.notes.retain(|(k, _)| k != "renew.failed");
        hub.renew_flow = None;
        hub.renew_pending.remove(&name);
        let mut v = json!({"account": name, "started_ms": started, "why": own["why"], "sitting": own["sitting"]});
        for (k, x) in data.as_object().unwrap() {
            v[k] = x.clone();
        }
        hub.notes.push_back((note.into(), v));
        drop(hub);
        self.turn(now);
    }

    /// It worked: Claude Code left its new sign-in.
    fn works(&mut self, now: i64) {
        let rt = format!("RT-{}-new", self.running().expect("a renewal runs"));
        self.ends("renew.done", json!({"way": "connector"}), Some(&rt), now);
    }

    fn asks_again(&mut self, now: i64) {
        self.ends(
            "renew.failed",
            json!({"cause": "reauth", "error": renew::REAUTH}),
            None,
            now,
        );
    }

    /// The same, for one whose first command this test has already taken.
    fn stops_here(&mut self, why: renew::Stop, now: i64) {
        let id = {
            let hub = self.d.web.lock().unwrap();
            let f = hub.renew_flow.as_ref().unwrap();
            assert!(renew::running(f));
            hub.last_command()
        };
        let mut hub = self.d.web.lock().unwrap();
        hub.queue.retain(|c| c["type"] != "renew_put");
        hub.queue.push_back(json!({"type": "renew_put", "id": id}));
        drop(hub);
        self.stops(why, now);
    }

    fn stops(&mut self, why: renew::Stop, now: i64) {
        self.ends(
            "renew.failed",
            json!({"cause": "other", "error": why.to_string(), "stop": why}),
            None,
            now,
        );
    }

    /// The Connector puts claude.ai back where it was asked to, and says so.
    fn puts_back(&mut self) {
        let mut hub = self.d.web.lock().unwrap();
        while let Some(i) = hub.queue.iter().position(|c| c["type"] == "renew_end") {
            let c = hub.queue.remove(i).unwrap();
            if !self.stuck {
                hub.answered(c["id"].as_i64().unwrap(), json!({"ok": true}));
                if let Some(to) = c["to"].as_str() {
                    hub.account = Some(to.into());
                }
            }
            self.ended.push(c);
        }
    }

    /// The commands the Connector was given beside, those that ended the renewals first.
    fn commands(&mut self) -> Vec<Value> {
        self.puts_back();
        let mut all = std::mem::take(&mut self.ended);
        all.extend(self.d.web.lock().unwrap().queue.drain(..));
        all
    }

    fn token(&self, name: &str) -> String {
        if name == "perso" {
            refresh_token(&self.d.paths.main)
        } else {
            refresh_token(&self.d.paths.account_slot(name))
        }
    }

    /// A new service on the same folders, as after an update.
    fn restarts(&mut self) {
        self.d.keep();
        let (_tx, rx) = std::sync::mpsc::channel();
        let mut d = Daemon::new(
            self.d.paths.clone(),
            self.d.list.clone(),
            self.d.settings.clone(),
            false,
            Default::default(),
            rx,
        );
        d.hands = self.d.hands.clone();
        d.quiet_start_ms = 0;
        d.handle(Cmd::Restate);
        // What was told stays on the desktop.
        d.told.swap(&self.d.told);
        self.d = d;
    }
}

fn adopt(d: &mut Daemon, name: &str) -> Value {
    let (tx, rx) = std::sync::mpsc::channel();
    d.handle(Cmd::AdoptLogin {
        account: name.into(),
        reply: tx,
    });
    rx.recv().unwrap().unwrap()
}

fn sit(d: &mut Daemon, first: Option<&str>, only: bool) -> Value {
    try_sit(d, first, only).unwrap()
}

fn try_sit(d: &mut Daemon, first: Option<&str>, only: bool) -> Result<Value, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    d.handle(Cmd::Renew {
        account: first.map(str::to_string),
        only,
        by: "test".into(),
        reply: tx,
    });
    rx.recv().unwrap()
}

// ---- where a finished sign-in lands ----

#[test]
fn a_finished_sign_in_lands_in_its_accounts_place() {
    let mut l = lab("lands");
    l.set("perso", &ends_in("RT-perso", 2.0));
    // The active account's: Claude Code's place, one live copy.
    signs_in(&l.d, "perso", "RT-perso-2");
    assert_eq!(adopt(&mut l.d, "perso")["adopted"], "perso");
    assert_eq!(refresh_token(&l.d.paths.main), "RT-perso-2");
    assert_eq!(refresh_token(&l.d.paths.account_slot("perso")), "");
    assert!(!l.d.paths.signin_slot("perso").dir.exists());
    assert_eq!(published(&l.d, "perso")["renew_by"], Value::Null);
    // A switch ran before the service moved a new sign-in: it stays with its account, and the
    // account now in Claude Code's place keeps its own tokens.
    l.d.do_switch("pro", "manual", true).unwrap();
    signs_in(&l.d, "perso", "RT-perso-3");
    assert_eq!(adopt(&mut l.d, "perso")["adopted"], false);
    assert_eq!(refresh_token(&l.d.paths.main), "RT-pro");
    assert_eq!(
        refresh_token(&l.d.paths.account_slot("perso")),
        "RT-perso-3"
    );
}

#[test]
fn a_new_sign_in_that_does_not_work_leaves_the_active_one_and_counts_as_a_failure() {
    let mut l = lab("refused");
    l.out.lock().unwrap().proof = Proof::Refused("usage: HTTP 401".into());
    let mut now = now_ms();
    l.connect(now, "perso");
    l.signs_in_to_claude_ai("perso");
    for n in 1..=3 {
        l.connect(now, "perso");
        l.turn(now);
        l.works(now);
        assert_eq!(l.token("perso"), "RT-perso", "untouched");
        assert!(!l.d.paths.signin_slot("perso").dir.exists());
        let p = l.d.web.lock().unwrap().renew_pending["perso"].clone();
        assert_eq!(p.failures, n, "later and later, not again at once");
        assert!(p.error.unwrap().contains("refused"));
        now = p.next_ms.unwrap();
    }
    assert!(events_of(&l.d, "login.adopted")
        .iter()
        .all(|e| e["data"]["ok"] == false && e["data"]["error"].is_string()));
}

#[test]
fn a_new_sign_in_nobody_could_check_waits_and_moves_in_once_it_worked() {
    let mut l = lab("check");
    l.out.lock().unwrap().proof = Proof::Unknown("usage: request failed".into());
    let now = now_ms();
    l.connect(now, "perso");
    l.signs_in_to_claude_ai("perso");
    l.turn(now);
    l.works(now);
    assert_eq!(l.token("perso"), "RT-perso");
    assert_eq!(renewal(&l.d, "perso")["hold"], "check");
    // Not renewed again meanwhile, and nothing is asked: it comes by itself.
    l.turn(now + 1_000);
    assert_eq!(l.running(), None);
    assert!(l.told().is_empty());
    // The network is back; a minute later it is checked and moves in.
    l.out.lock().unwrap().proof = Proof::Works(Box::default());
    l.turn(now_ms() + 2 * MIN);
    assert_eq!(l.token("perso"), "RT-perso-new");
    assert_eq!(renewal(&l.d, "perso"), Value::Null);
}

#[test]
fn a_sign_in_a_stopped_service_left_is_taken_at_the_next_start() {
    let mut l = lab("left");
    signs_in(&l.d, "perso", "RT-perso-2");
    // Its folder is two minutes old.
    let dir = l.d.paths.signin_slot("perso").dir;
    let old = std::time::SystemTime::now() - Duration::from_secs(120);
    let aged = std::fs::File::open(&dir)
        .and_then(|f| f.set_modified(old))
        .is_ok();
    l.restarts();
    l.turn(now_ms());
    if aged {
        assert_eq!(l.token("perso"), "RT-perso-2");
    }
}

#[test]
fn a_sign_in_an_older_command_line_left_reaches_claude_code() {
    let mut l = lab("cli");
    l.set("perso", &ends_in("RT-perso", 2.0));
    let entry = l.d.paths.account_slot("perso");
    entry.set_oauth(Some(&oauth("RT-perso-2"))).unwrap();
    entry
        .set_account(Some(&json!({"emailAddress": "perso@example.com"})))
        .unwrap();
    l.d.custody_at = None;
    l.d.custody_tick();
    assert_eq!(refresh_token(&l.d.paths.main), "RT-perso-2");
    assert_eq!(refresh_token(&entry), "", "one live copy");
}

/// The ids of `who` in the organization `org`, in the slot's tokens and account object.
fn ids(slot: &crate::store::Slot, name: &str, org: &str) {
    let who = format!("u-{name}");
    let email = format!("{name}@example.com");
    let object = json!({"emailAddress": email, "accountUuid": who, "organizationUuid": org});
    slot.set_account(Some(&object)).unwrap();
    let mut o = slot.oauth().unwrap().unwrap();
    o["accountUuid"] = json!(who);
    o["organizationUuid"] = json!(org);
    slot.set_oauth(Some(&o)).unwrap();
}

fn aged(dir: &std::path::Path, secs: u64) -> bool {
    let old = std::time::SystemTime::now() - Duration::from_secs(secs);
    let dir = std::fs::File::open(dir);
    dir.and_then(|f| f.set_modified(old)).is_ok()
}

#[test]
fn another_organizations_sign_in_is_not_taken_after_a_restart() {
    let mut l = lab("org");
    ids(&l.d.paths.account_slot("pro"), "pro", "max");
    signs_in(&l.d, "pro", "RT-team");
    ids(&l.d.paths.signin_slot("pro"), "pro", "team");
    let dir = l.d.paths.signin_slot("pro").dir;
    if !aged(&dir, 120) {
        return;
    }
    l.restarts();
    l.turn(now_ms());
    assert_eq!(l.token("pro"), "RT-pro");
    assert!(!dir.exists());
    let event = &events_of(&l.d, "login.adopted")[0]["data"];
    assert!(event["error"]
        .as_str()
        .unwrap()
        .contains("another organization"));
    // Nothing is held up by it.
    assert!(!l.d.on_its_way("pro"));
}

impl Lab {
    /// `/login` in Claude Code, with this account.
    fn logs_in(&mut self, name: &str, rt: &str) {
        let main = self.d.paths.main.clone();
        let object = json!({"emailAddress": format!("{name}@example.com")});
        main.set_account(Some(&object)).unwrap();
        main.set_oauth(Some(&ends_in(rt, 29.9))).unwrap();
    }

    /// A few turns of the service's loop, which switches nothing by itself.
    fn turns(&mut self) {
        self.d.settings.auto_switch = false;
        for _ in 0..4 {
            self.d.custody_tick();
            self.turn(now_ms());
            self.d.accounts_tick();
        }
    }

    fn replaced(&self) -> Vec<Value> {
        let all = events_of(&self.d, "claude.replaced");
        all.into_iter().map(|e| e["data"].clone()).collect()
    }
}

/// Somebody types `/login` in Claude Code and signs in as another account. What the one in use had was
/// nowhere else: it is asked for once, like one that ended, and says why, until it has a sign-in again.
#[test]
fn an_account_whose_sign_in_a_login_replaced_is_asked_for() {
    let mut l = lab("replaced");
    l.turns();
    l.logs_in("pro", "RT-pro-2");
    l.turns();
    assert_eq!(l.replaced(), [json!({"account": "perso", "by": "pro"})]);
    let one = |t: &&String| t.starts_with("1 account to sign in again") && t.contains("a /login");
    let asked = |l: &Lab| l.told().iter().filter(one).count();
    assert_eq!(asked(&l), 1);
    for _ in 0..2 {
        let p = published(&l.d, "perso");
        assert_eq!(
            (&p["place"], &p["ended"]),
            (&json!("signed_out"), &json!("replaced"))
        );
        assert_eq!(p["renew"]["asks"], true);
        // An update restarts the service.
        l.restarts();
        l.turns();
    }
    assert_eq!((l.replaced().len(), asked(&l)), (0, 0), "said once");
    // It is renewed by itself where claude.ai's sign-in is recent enough.
    save_session(&l.d, "perso", Some(2));
    let own = |l: &Lab| l.d.stand(now_ms())["perso"].own;
    l.d.kept.done.get_mut("perso").unwrap().at_ms = now_ms() - DAY;
    assert_eq!(own(&l), Some(renew::Try::Due));
    signs_in(&l.d, "perso", "RT-perso-2");
    adopt(&mut l.d, "perso");
    let p = published(&l.d, "perso");
    assert_eq!(
        (&p["place"], &p["ended"]),
        (&json!("resting"), &Value::Null)
    );
    assert!(l.d.kept.replaced.is_empty());
}

/// The same while no service runs: it is seen at the next start.
#[test]
fn a_login_made_while_no_service_ran_is_seen() {
    let mut l = lab("replaced-away");
    l.turns();
    l.d.remember();
    l.logs_in("pro", "RT-pro-2");
    l.restarts();
    l.d.recall();
    l.turns();
    assert_eq!(l.replaced(), [json!({"account": "perso", "by": "pro"})]);
    // It goes on with the account it finds.
    l.d.remember();
    l.restarts();
    l.d.recall();
    l.turns();
    assert!(l.replaced().is_empty());
    // Nor is one that stays signed in in another folder, which is no longer the one: it is there still.
    let mut l = lab("replaced-elsewhere");
    l.turns();
    l.d.remember();
    let dir = l.d.paths.main.dir.with_file_name("another");
    l.d.paths.main = crate::store::Slot::config_dir(&dir).files_only();
    l.logs_in("pro", "RT-pro-2");
    l.restarts();
    l.d.recall();
    l.turns();
    assert_eq!(l.d.active().as_deref(), Some("pro"));
    assert!(l.replaced().is_empty() && l.d.kept.replaced.is_empty());
}

/// A sign-in that is still somewhere is put back, never asked for; and a `/logout` is the person's word.
#[test]
fn a_sign_in_that_is_not_lost_is_not_asked_for() {
    // A move cut short left a second copy in the account's entry.
    let mut l = lab("not-lost");
    l.turns();
    let copy = l.d.paths.main.oauth().unwrap();
    l.d.paths
        .account_slot("perso")
        .set_oauth(copy.as_ref())
        .unwrap();
    l.logs_in("pro", "RT-pro-2");
    l.turns();
    assert_eq!(published(&l.d, "perso")["place"], "resting");
    // An older version left it in another one's.
    let mut l = lab("not-lost-2");
    let main = l.d.paths.main.clone();
    ids(&main, "perso", "max");
    l.turns();
    let own = main.oauth().unwrap();
    l.logs_in("pro", "RT-pro-2");
    let work = l.d.paths.account_slot("work");
    work.set_oauth(own.as_ref()).unwrap();
    l.turns();
    assert_eq!(refresh_token(&work), "", "it was not work's");
    assert_eq!(refresh_token(&l.d.paths.account_slot("perso")), "RT-perso");
    assert!(l.replaced().is_empty());
    // Signed out, then in as another one.
    let mut l = lab("logged-out");
    l.turns();
    l.d.paths.main.set_oauth(None).unwrap();
    l.d.paths.main.set_account(None).unwrap();
    l.turns();
    assert_eq!(events_of(&l.d, "claude.signed_out").len(), 1);
    l.logs_in("pro", "RT-pro-2");
    l.turns();
    assert_eq!(l.d.active().as_deref(), Some("pro"));
    assert!(l.replaced().is_empty() && published(&l.d, "perso")["ended"].is_null());
}

#[test]
fn a_removed_account_leaves_no_sign_in_behind() {
    let mut l = lab("removed");
    signs_in(&l.d, "work", "RT-work-late");
    let dir = l.d.paths.signin_slot("work").dir;
    l.d.list.remove("work");
    l.turn(now_ms());
    assert!(!dir.exists());
    assert_eq!(l.token("work"), "RT-work", "its entry is not this one's");
}

#[test]
fn a_sign_in_that_cannot_be_written_yet_is_not_made_twice() {
    let mut l = lab("full");
    l.set("pro", &ended());
    let now = now_ms();
    l.connect(now, "perso");
    sit(&mut l.d, Some("pro"), true);
    // A full disk, a file held: it works, and waits in its folder.
    let creds = l.d.paths.account_slot("pro").creds;
    std::fs::remove_file(&creds).unwrap();
    std::fs::create_dir_all(creds.join("held")).unwrap();
    l.works(now);
    assert_eq!(l.running(), None, "they are not asked to sign in again");
    assert!(l.d.on_its_way("pro"));
    assert!(!l.told().iter().any(|t| t.contains("did not finish")));
    // A minute later it is written.
    std::fs::remove_dir_all(&creds).unwrap();
    l.turn(now_ms() + 2 * MIN);
    assert_eq!(l.token("pro"), "RT-pro-new");
    assert!(!l.d.on_its_way("pro"));
}

#[test]
fn an_account_a_terminal_signs_in_is_not_renewed_meanwhile() {
    let mut l = lab("terminal");
    let now = now_ms();
    // `bascule login pro`: its folder is there, and they have just signed in to claude.ai for it.
    let dir = l.d.paths.signin_slot("pro").dir;
    std::fs::create_dir_all(&dir).unwrap();
    l.connect(now, "pro");
    l.signs_in_to_claude_ai("pro");
    l.turn(now);
    assert!(l.running().is_none() && dir.exists());
    // They gave it up.
    std::fs::remove_dir_all(&dir).unwrap();
    l.turn(now + 1_000);
    assert_eq!(l.running().as_deref(), Some("pro"));
}

#[test]
fn a_renewal_that_failed_leaves_nothing_in_its_folder() {
    let mut l = lab("leaves");
    l.set("pro", &ended());
    save_session(&l.d, "pro", Some(20));
    l.out.lock().unwrap().here = false;
    let now = now_ms();
    l.connect(now, "perso");
    l.turn(now);
    // Claude Code saves its sign-in just as it is given up.
    signs_in(&l.d, "pro", "RT-late");
    l.asks_again(now);
    assert!(!l.d.paths.signin_slot("pro").dir.exists());
    assert_eq!(l.token("pro"), "");
}

// ---- by itself ----

#[test]
fn signing_in_to_claude_ai_for_any_reason_renews_claude_code_without_a_word() {
    let mut l = lab("fresh");
    let now = now_ms();
    l.connect(now, "perso");
    l.turn(now);
    assert_eq!(l.running(), None, "nothing to do ten days before");
    // The same account claude.ai was on, or another: only that one is renewed.
    for name in ["perso", "pro"] {
        l.signs_in_to_claude_ai(name);
        l.turn(now);
        assert_eq!(l.running().as_deref(), Some(name));
        assert_eq!(renewal(&l.d, name)["running"], true);
        l.works(now);
        assert_eq!(l.token(name), format!("RT-{name}-new"));
        // Claude.ai stays where they put it.
        let end = l.commands();
        assert_eq!(end.last().unwrap()["type"], "renew_end");
        assert_eq!(end.last().unwrap()["to"], name, "{end:?}");
        assert_eq!(l.running(), None);
    }
    assert_eq!(l.token("work"), "RT-work");
    assert!(l.told().is_empty(), "without a word");
    assert_eq!(events_of(&l.d, "web.signed_in").len(), 2);
    let done = events_of(&l.d, "renew.done");
    assert_eq!(done[0]["data"]["why"], "fresh");
    assert_eq!(done[0]["data"]["web_age_h"], 0.0);
    // Less than a day old now: signing in again starts nothing.
    l.signs_in_to_claude_ai("pro");
    l.turn(now + 60 * MIN);
    assert_eq!(l.running(), None);
    // Nor later on: reported just after a renewal, it is the one that renewal used.
    l.set("pro", &ends_in("RT-pro-new", 30.0));
    l.connect(now + 30 * HOUR, "pro");
    l.turn(now + 30 * HOUR);
    assert_eq!(l.running(), None);
}

#[test]
fn an_account_that_ended_comes_back_when_the_user_signs_in_to_claude_ai() {
    let mut l = lab("fresh-ended");
    l.set("pro", &ended());
    let now = now_ms();
    l.connect(now, "perso");
    l.signs_in_to_claude_ai("pro");
    l.turn(now);
    assert_eq!(l.running().as_deref(), Some("pro"));
    // What they are about to get is not asked for.
    assert!(l.told().is_empty());
    l.works(now);
    assert_eq!(l.token("pro"), "RT-pro-new");
}

#[test]
fn what_anthropic_wants_made_again_is_tried_once_and_its_session_kept() {
    let mut l = lab("again");
    l.set("pro", &ended());
    save_session(&l.d, "pro", Some(20));
    l.out.lock().unwrap().here = false;
    let now = now_ms();
    l.connect(now, "perso");
    l.turn(now);
    assert_eq!(l.running().as_deref(), Some("pro"));
    l.asks_again(now);
    let event = events_of(&l.d, "renew.again")[0]["data"].clone();
    assert_eq!(event["web_age_h"], 20.0 * 24.0);
    assert!(crate::web::has(&l.d.paths, "pro"), "it works for claude.ai");
    assert!(l.d.kept.recent.refused_ms >= 20 * DAY);
    // Not again, nor after a restart, whatever comes back.
    for i in 1..4 {
        l.turn(now + i * HOUR);
        l.connect(now + i * HOUR, "perso");
        assert_eq!(l.running(), None);
    }
    l.restarts();
    l.connect(now, "perso");
    l.turn(now);
    assert_eq!(l.running(), None);
    // They sign in: at once.
    l.signs_in_to_claude_ai("pro");
    l.turn(now);
    assert_eq!(l.running().as_deref(), Some("pro"));
    l.works(now);
}

#[test]
fn a_try_by_itself_waits_until_nobody_is_there_and_never_opens_the_browser() {
    let mut l = lab("calm");
    l.d.settings.notify = false;
    l.set("pro", &ends_in("RT-pro", 2.0));
    save_session(&l.d, "pro", None);
    let now = now_ms();
    l.turn(now);
    l.connect(now + 1_000, "perso");
    l.turn(now + 1_000);
    assert_eq!(l.running(), None);
    let holds: Vec<&Value> = events_of(&l.d, "renew.hold")
        .iter()
        .map(|e| &e["data"]["hold"])
        .collect();
    assert_eq!(holds, ["browser", "calm"], "each once, in the journal");
    assert_eq!(l.out.lock().unwrap().opened, 0);
    l.out.lock().unwrap().here = false;
    l.turn(now + 2_000);
    assert_eq!(l.running().as_deref(), Some("pro"));
    l.asks_again(now + 2_000);
}

/// The ways of the last renewal that started.
fn ways(d: &Daemon) -> Value {
    events_of(d, "renew.start").last().unwrap()["data"]["ways"].clone()
}

#[test]
fn what_shows_a_page_waits_until_nobody_is_there() {
    // They have just signed in: the Connector does it in a tab behind theirs, or nobody does.
    for (here, all) in [
        (true, json!(["connector"])),
        (false, json!(["connector", "access"])),
    ] {
        let mut l = lab(&format!("in-view-{here}"));
        l.out.lock().unwrap().here = here;
        let now = now_ms();
        l.connect(now, "pro");
        {
            l.d.web.lock().unwrap().a11y_state = "ready".into();
        }
        l.signs_in_to_claude_ai("pro");
        l.turn(now);
        assert_eq!(ways(&l.d), all);
        l.d.web.lock().unwrap().left();
    }
}

#[test]
fn they_come_back_in_the_middle_of_a_series() {
    let mut l = lab("series");
    for n in ["pro", "work"] {
        l.set(n, &ended());
        save_session(&l.d, n, None);
    }
    l.out.lock().unwrap().here = false;
    let now = now_ms();
    l.connect(now, "perso");
    l.turn(now);
    assert!(l.running().is_some());
    // Back a moment later, while the last look still says that nobody is there.
    l.out.lock().unwrap().here = true;
    let look = Some((now, false));
    *l.d.here.lock().unwrap() = look;
    l.d.hands.here = Arc::new(|| true);
    let later = now + 20_000;
    l.ends(
        "renew.failed",
        json!({"cause": "reauth", "error": renew::REAUTH}),
        None,
        now,
    );
    *l.d.here.lock().unwrap() = look;
    l.connect(later, "perso");
    l.d.renew_drive_at(later);
    assert_eq!(l.running(), None, "looked at again first");
    for _ in 0..500 {
        if *l.d.here.lock().unwrap() != look {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    l.d.renew_drive_at(later + 1_000);
    assert_eq!(l.running(), None);
}

/// A sitting is cut by its browser that closes; they go on in another one, or in the same one whose
/// Connector was removed and added again.
#[test]
fn what_a_closed_browser_is_owed_holds_nothing_in_another_one() {
    let mut l = lab("owed");
    l.set("pro", &ended());
    l.set("work", &ended());
    let now = now_ms();
    l.there("a", now, "perso");
    sit(&mut l.d, Some("pro"), true);
    assert_eq!(l.running().as_deref(), Some("pro"));
    l.d.web.lock().unwrap().left();
    for _ in 0..500 {
        if l.running().is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    l.turn(now + 1_000);
    assert!(l.d.sitting.is_none());
    l.restarts();
    l.there("b", now_ms(), "work");
    assert_eq!(sit(&mut l.d, Some("pro"), true)["mode"], "auto");
    assert_eq!(l.running().as_deref(), Some("pro"), "at once");
    l.stops(renew::Stop::Closed, now_ms());
    let backs = |l: &mut Lab| -> Vec<Value> {
        let all = l.commands().into_iter();
        all.filter(|c| c["type"] == "renew_end").collect()
    };
    assert_eq!(backs(&mut l).len(), 1);
    // The first one opens again: claude.ai goes back there too, to its own account.
    save_session(&l.d, "perso", None);
    l.d.web.lock().unwrap().left();
    l.there("a", now_ms(), "pro");
    l.turn(now_ms());
    let c = backs(&mut l);
    assert_eq!((c.len(), &c[0]["to"]), (1, &json!("perso")));
    l.turn(now_ms());
    assert!(l.d.kept.back.is_none());
    // The second one closed as claude.ai went back there: looked at again when it comes.
    let owed: Vec<_> = l.d.kept.owed.iter().map(|b| b.client.as_deref()).collect();
    assert_eq!(owed, [Some("b")]);
}

/// A move of Claude in Chrome that did not begin: the screen is locked.
fn a_move_waits(l: &Lab) {
    let mut hands = quiet_hands().moves;
    hands.look = Arc::new(|| crate::presence::Presence {
        idle_ms: None,
        locked: true,
    });
    let plan = crate::web::moves::Plan {
        to: l.d.list.by_name("work").cloned().unwrap(),
        guided: false,
        by_user: false,
        pressing: false,
        stay: false,
        theirs: false,
        calm: true,
        hands,
    };
    crate::web::moves::start(&l.d.web, &l.d.paths, plan, now_ms()).unwrap();
    let moves = || {
        let hub = l.d.web.lock().unwrap();
        hub.cic_flow.as_ref().is_some_and(crate::web::moving)
    };
    for _ in 0..500 {
        if !moves() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!moves());
}

/// The browser closes right after claude.ai went back, and may not have written it.
#[test]
fn a_move_that_waited_does_not_forget_a_quick_close() {
    for waited in [false, true] {
        let mut l = lab(&format!("quick-{waited}"));
        l.set("pro", &ended());
        for n in ["perso", "pro"] {
            save_session(&l.d, n, None);
        }
        l.out.lock().unwrap().here = false;
        let now = now_ms();
        l.there("a", now, "perso");
        l.turn(now);
        assert_eq!(l.running().as_deref(), Some("pro"));
        l.asks_again(now);
        for _ in 0..2 {
            l.turn(now_ms());
        }
        assert!(l.d.web.lock().unwrap().renew_back.is_none());
        if waited {
            a_move_waits(&l);
            l.turn(now_ms());
        }
        l.commands();
        l.d.web.lock().unwrap().left();
        // It comes back on pro: the change was lost.
        l.there("a", now_ms(), "pro");
        l.turn(now_ms());
        let c = l.commands();
        assert_eq!((c.len(), &c[0]["to"]), (1, &json!("perso")), "{waited}");
    }
}

#[test]
fn a_move_that_waited_does_not_forget_what_another_browser_is_owed() {
    for waited in [false, true] {
        let mut l = lab(&format!("owed-{waited}"));
        l.set("pro", &ended());
        let now = now_ms();
        l.there("a", now, "perso");
        sit(&mut l.d, Some("pro"), true);
        assert_eq!(l.running().as_deref(), Some("pro"));
        l.d.web.lock().unwrap().left();
        for _ in 0..500 {
            if l.running().is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        l.turn(now + 1_000);
        l.there("b", now_ms(), "work");
        l.turn(now_ms());
        if waited {
            a_move_waits(&l);
            l.turn(now_ms());
        }
        save_session(&l.d, "perso", None);
        l.d.web.lock().unwrap().left();
        l.commands();
        l.there("a", now_ms(), "pro");
        l.turn(now_ms());
        let c = l.commands();
        assert_eq!((c.len(), &c[0]["to"]), (1, &json!("perso")), "{waited}");
    }
}

#[test]
fn with_the_setting_off_nothing_runs_without_a_click() {
    let mut l = lab("off");
    l.d.settings.auto_renew = false;
    l.out.lock().unwrap().here = false;
    l.set("pro", &ended());
    save_session(&l.d, "pro", Some(1));
    let now = now_ms();
    l.connect(now, "perso");
    l.signs_in_to_claude_ai("pro");
    l.turn(now);
    assert_eq!(l.running(), None);
    // They are asked all the same, and one click does it.
    assert_eq!(renewal(&l.d, "pro")["asks"], true);
    assert_eq!(sit(&mut l.d, Some("pro"), true)["mode"], "auto");
    assert_eq!(l.running().as_deref(), Some("pro"));
    l.works(now);
}

#[test]
fn a_restart_in_the_middle_puts_claude_ai_back() {
    let mut l = lab("back");
    save_session(&l.d, "perso", Some(25));
    // The one claude.ai was put on ended, and could be tried.
    save_session(&l.d, "pro", Some(25));
    l.set("pro", &ended());
    l.d.web.lock().unwrap().renew_back = Some(renew::Back {
        account: Some("perso".into()),
        ..Default::default()
    });
    l.restarts();
    let now = now_ms();
    // The browser is not there yet: it is not forgotten.
    l.turn(now);
    assert!(l.d.web.lock().unwrap().renew_back.is_some());
    // It is, but its Connector has not said what it is and what it sees since this service started.
    {
        let mut hub = l.d.web.lock().unwrap();
        hub.seen(now);
        hub.account = Some("pro".into());
    }
    l.turn(now + 1_000);
    // The user asks for something meanwhile: it waits too.
    assert_eq!(sit(&mut l.d, Some("work"), true)["mode"], "auto");
    l.turn(now + 2_000);
    assert!(l.commands().is_empty());
    assert_eq!(l.running(), None);
    l.connect(now + 3_000, "pro");
    l.turn(now + 3_000);
    assert_eq!(l.running(), None, "claude.ai goes back before anything");
    let end = l.commands();
    assert_eq!(end.len(), 1);
    assert_eq!(
        (&end[0]["type"], &end[0]["to"]),
        (&json!("renew_end"), &json!("perso"))
    );
    assert!(l.d.web.lock().unwrap().renew_back.is_none());
    l.turn(now + 4_000);
    assert_eq!(l.running().as_deref(), Some("work"));
    l.works(now + 4_000);
}

#[test]
fn claude_ai_going_back_is_waited_for_and_asked_again() {
    let mut l = lab("going-back");
    l.d.settings.auto_renew = false;
    save_session(&l.d, "perso", Some(25));
    save_session(&l.d, "pro", Some(25));
    l.set("pro", &ended());
    let now = now_ms();
    l.connect(now, "perso");
    sit(&mut l.d, Some("pro"), true);
    // The sitting has claude.ai on pro when the user closes its window.
    l.d.web.lock().unwrap().account = Some("pro".into());
    l.stuck = true;
    l.stops(renew::Stop::Closed, now);
    // Nobody can say yet where claude.ai is: nothing starts, and the way back is not forgotten.
    l.turn(now + 1_000);
    assert_eq!(l.running(), None);
    assert!(l.d.web.lock().unwrap().renew_back.is_some());
    let first = l.commands();
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(first[0]["to"], "perso");
    // No answer: asked again. Claude Code switched meanwhile, claude.ai follows it.
    l.d.settings.web_follow = true;
    l.d.do_switch("work", "manual", true).unwrap();
    save_session(&l.d, "work", Some(25));
    l.connect(now + 160_000, "pro");
    l.turn(now + 160_000);
    let second = l.commands();
    assert_eq!((second.len(), &second[0]["to"]), (1, &json!("work")));
    // Three times at most.
    for i in 2..6 {
        l.connect(now + i * 160_000, "pro");
        l.turn(now + i * 160_000);
    }
    assert_eq!(l.commands().len(), 1);
    assert!(l.d.web.lock().unwrap().renew_back.is_none());
}

#[test]
fn a_switch_while_claude_ai_goes_back_sends_it_on() {
    let mut l = lab("back-switch");
    l.d.settings.auto_renew = false;
    l.d.settings.web_follow = true;
    save_session(&l.d, "perso", Some(25));
    save_session(&l.d, "pro", Some(25));
    let now = now_ms();
    l.connect(now, "work");
    l.d.web.lock().unwrap().renew_back = Some(renew::Back {
        account: Some("perso".into()),
        ..Default::default()
    });
    l.d.renew_drive_at(now);
    l.d.do_switch("pro", "manual", true).unwrap();
    // It answers for perso, the first one asked.
    l.turn(now);
    l.turn(now);
    let to: Vec<Value> = l.commands().iter().map(|c| c["to"].clone()).collect();
    assert_eq!(to, ["perso", "pro"]);
    assert_eq!(l.d.web.lock().unwrap().account.as_deref(), Some("pro"));
    assert!(l.d.web.lock().unwrap().renew_back.is_none());
}

#[test]
fn claude_ai_follows_a_switch_made_during_a_renewal() {
    let mut l = lab("follow");
    l.d.settings.web_follow = true;
    l.d.settings.auto_renew = false;
    save_session(&l.d, "pro", Some(25));
    let now = now_ms();
    l.connect(now, "perso");
    l.d.web.lock().unwrap().renew_back = Some(renew::Back {
        account: Some("perso".into()),
        ..Default::default()
    });
    l.d.do_switch("pro", "manual", true).unwrap();
    // Nothing is sent to the browser in the middle.
    assert!(l.commands().is_empty());
    l.turn(now);
    let end = l.commands();
    assert_eq!(
        (&end[0]["type"], &end[0]["to"]),
        (&json!("renew_end"), &json!("pro"))
    );
    // Their claude.ai pages are loaded again, with the account they switched to.
    assert_eq!(end[0]["reload"], true);
}

// ---- the sitting ----

#[test]
fn one_click_signs_in_every_account_that_ends_soon_in_one_window() {
    let mut l = lab("sitting");
    l.set("perso", &ends_in("RT-perso", 2.0));
    l.set("pro", &ended());
    l.set("work", &ends_in("RT-work", 8.0));
    save_session(&l.d, "perso", Some(28));
    let now = now_ms();
    // The browser is closed: it opens.
    let r = sit(&mut l.d, None, false);
    assert_eq!(r, json!({"mode": "auto", "accounts": 3, "opens": true}));
    assert_eq!(l.out.lock().unwrap().opened, 1);
    assert_eq!(l.running(), None);
    let v = l.d.sitting_view();
    assert_eq!((&v["n"], &v["of"]), (&json!(1), &json!(3)));
    assert_eq!(l.d.update_blocker(), Some("sign_in"), "an update waits");
    l.connect(now, "perso");
    let mut order = vec![];
    for n in 1..=3 {
        l.turn(now);
        let name = l.running().unwrap();
        let v = l.d.sitting_view();
        assert_eq!((&v["account"], &v["n"]), (&json!(name), &json!(n)));
        assert_eq!(renewal(&l.d, &name)["sitting"], true);
        assert!(l.told().is_empty());
        order.push(name);
        l.works(now);
    }
    // What works no longer first, the active account last.
    assert_eq!(order, ["pro", "work", "perso"]);
    for n in &order {
        assert_eq!(l.token(n), format!("RT-{n}-new"));
    }
    let told = l.told();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(
        told[0].contains("pro@example.com, work@example.com, perso@example.com"),
        "{told:?}"
    );
    // claude.ai goes back where it was, and the window closes, once.
    let end: Vec<Value> = l
        .commands()
        .into_iter()
        .filter(|c| c["type"] == "renew_end")
        .collect();
    assert_eq!(end.len(), 1);
    assert_eq!(end[0]["to"], "perso");
    assert_eq!(end[0]["show"]["done"].as_array().unwrap().len(), 3);
    assert_eq!(l.d.sitting_view(), Value::Null);
    let event = events_of(&l.d, "sitting.end")[0]["data"].clone();
    assert_eq!(event["why"], "done");
    assert_eq!(event["left"], json!([]));
}

#[test]
fn the_window_shows_first_then_the_account_without_a_session_signs_in_there() {
    let mut l = lab("window");
    let now = now_ms();
    l.connect(now, "perso");
    // An account just added: alone, though another one ends soon.
    l.set("pro", &ended());
    l.d.paths.account_slot("work").set_oauth(None).unwrap();
    l.d.handle(Cmd::Restate);
    let r = sit(&mut l.d, Some("work"), true);
    assert_eq!(r, json!({"mode": "auto", "accounts": 1, "opens": false}));
    let c = l.put();
    assert_eq!((&c["to"], &c["cookies"]), (&json!("work"), &json!([])));
    let show = &c["show"];
    assert_eq!(
        (&show["label"], &show["n"], &show["of"], &show["open"]),
        (
            &json!("work@example.com"),
            &json!(1),
            &json!(1),
            &json!(true)
        )
    );
    l.d.web.lock().unwrap().queue.push_front(c);
    l.works(now);
    assert_eq!(l.token("work"), "RT-work-new");
    assert_eq!(l.running(), None);
}

#[test]
fn closing_the_window_ends_the_sitting_without_a_complaint() {
    for why in [renew::Stop::Closed, renew::Stop::Late] {
        let mut l = lab(if why == renew::Stop::Closed {
            "closed"
        } else {
            "late"
        });
        l.set("pro", &ended());
        l.set("work", &ended());
        save_session(&l.d, "pro", Some(28));
        let now = now_ms();
        l.connect(now, "perso");
        sit(&mut l.d, None, false);
        l.stops(why, now);
        assert_eq!(l.running(), None);
        assert_eq!(l.d.sitting_view(), Value::Null);
        assert!(crate::web::has(&l.d.paths, "pro"));
        let c = l.commands();
        assert_eq!(c.iter().filter(|c| c["type"] == "renew_end").count(), 1);
        assert_eq!(events_of(&l.d, "renew.failed").len(), 0);
        let end = events_of(&l.d, "sitting.end")[0]["data"].clone();
        assert_eq!(end["left"], json!(["pro", "work"]));
        // They know: the question does not come on top of it. The card still has its button.
        l.turn(now + MIN);
        assert!(l.told().is_empty());
        assert_eq!(renewal(&l.d, "pro")["asks"], true);
    }
}

#[test]
fn signing_in_with_another_account_renews_that_one_then_asks_again() {
    let mut l = lab("other");
    l.set("pro", &ended());
    let now = now_ms();
    l.connect(now, "perso");
    sit(&mut l.d, Some("pro"), true);
    assert_eq!(l.running().as_deref(), Some("pro"));
    // They signed in with work, which had 10 days left.
    l.signs_in_to_claude_ai("work");
    l.stops(renew::Stop::Other, now);
    assert_eq!(l.running().as_deref(), Some("work"));
    l.works(now);
    assert_eq!(l.running().as_deref(), Some("pro"));
    // Again the wrong one: the sitting ends, and says which account is left.
    l.stops(renew::Stop::Other, now);
    assert_eq!(l.running(), None);
    let told = l.told();
    assert!(told
        .iter()
        .any(|t| t.contains("did not finish") && t.contains("pro@")));
    assert!(told
        .iter()
        .any(|t| t.contains("Signed in again") && t.contains("work@")));
}

#[test]
fn a_turn_that_fails_has_one_more_and_does_not_stop_the_others() {
    let mut l = lab("fails");
    l.set("pro", &ended());
    l.set("work", &ended());
    let now = now_ms();
    l.connect(now, "perso");
    sit(&mut l.d, Some("pro"), false);
    for _ in 0..2 {
        assert_eq!(l.running().as_deref(), Some("pro"));
        l.ends(
            "renew.failed",
            json!({"cause": "slow", "error": "timed out"}),
            None,
            now,
        );
    }
    assert_eq!(l.running().as_deref(), Some("work"));
    l.works(now);
    let end = events_of(&l.d, "sitting.end")[0]["data"].clone();
    assert_eq!(end["done"], json!(["work"]));
    assert_eq!(end["failed"][0]["error"], "timed out");
}

#[test]
fn a_sitting_the_browser_cannot_do_is_done_by_hand() {
    let mut l = lab("by-hand");
    l.set("pro", &ended());
    for (not, why) in [(Not::Off, "connector"), (Not::Missing, "missing")] {
        l.out.lock().unwrap().opens = Err(not);
        let r = sit(&mut l.d, None, false);
        assert_eq!(r, json!({"mode": "manual", "account": "pro", "why": why}));
        assert!(l.d.sitting.is_none());
    }
    // A Connector from before this one is there, and stays as it is.
    l.connect(now_ms(), "perso");
    l.d.web.lock().unwrap().abilities.clear();
    assert_eq!(sit(&mut l.d, None, false)["why"], "connector");
    l.d.web.lock().unwrap().left();
    // It opened, and its Connector does not answer: what to look at is said, once.
    l.out.lock().unwrap().opens = Ok(());
    sit(&mut l.d, None, false);
    let now = now_ms();
    l.turn(now + MIN);
    assert!(l.told().is_empty());
    l.turn(now + 2 * MIN);
    l.turn(now + 3 * MIN);
    let told = l.told();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("chrome://extensions"));
    // A computer that takes its time: it goes on when it comes.
    l.connect(now + 4 * MIN, "perso");
    l.turn(now + 4 * MIN);
    assert_eq!(l.running().as_deref(), Some("pro"));
    l.stops(renew::Stop::Closed, now + 4 * MIN);
    // Or it never does; asked again meanwhile, it is opened again.
    l.d.web.lock().unwrap().left();
    sit(&mut l.d, None, false);
    let opened = l.out.lock().unwrap().opened;
    sit(&mut l.d, None, false);
    assert_eq!(l.out.lock().unwrap().opened, opened, "it is on its way");
    l.d.sitting.as_mut().unwrap().waits_ms -= MIN;
    sit(&mut l.d, None, false);
    assert_eq!(l.out.lock().unwrap().opened, opened + 1);
    l.turn(now_ms() + 11 * MIN);
    assert!(l.d.sitting.is_none() && !l.d.web.lock().unwrap().sitting);
    assert_eq!(
        events_of(&l.d, "sitting.end").last().unwrap()["data"]["why"],
        "no_answer"
    );
    // Nothing ends soon: nothing opens.
    for n in ["perso", "pro", "work"] {
        l.set(n, &ends_in(&format!("RT-{n}"), 20.0));
    }
    assert_eq!(sit(&mut l.d, None, false), json!({"mode": "none"}));
    assert!(try_sit(&mut l.d, Some("nobody"), false).is_err());
}

#[test]
fn the_browser_closed_between_two_accounts_ends_the_sitting() {
    let mut l = lab("between");
    l.set("pro", &ended());
    l.set("work", &ended());
    let now = now_ms();
    l.connect(now, "perso");
    sit(&mut l.d, None, false);
    // It closes as the first one ends: the second one's turn has nowhere to take place.
    l.stuck = true;
    let restoring = renew::Restoring {
        id: 1,
        since_ms: now,
        back: None,
    };
    l.d.web.lock().unwrap().restoring = Some(restoring);
    l.works(now);
    assert!(l.d.sitting.is_some() && l.running().is_none());
    l.d.web.lock().unwrap().left();
    l.turn(now + 1_000);
    assert!(l.d.sitting.is_some(), "its Connector may start again");
    l.turn(now + 7_000);
    assert!(l.d.sitting.is_none());
    let end = events_of(&l.d, "sitting.end")[0]["data"].clone();
    assert_eq!(
        (&end["why"], &end["left"]),
        (&json!("closed"), &json!(["work"]))
    );
}

#[test]
fn an_update_under_way_opens_no_window() {
    let mut l = lab("updating");
    l.set("pro", &ended());
    l.connect(now_ms(), "perso");
    l.d.updates.lock().unwrap().installing = Some("9.9.9".into());
    let e = try_sit(&mut l.d, None, false).unwrap_err();
    assert!(e.contains("an update is being installed"), "{e}");
    assert!(l.d.sitting.is_none() && l.running().is_none());
}

#[test]
fn an_account_they_cannot_sign_in_does_not_stop_the_others() {
    let mut l = lab("skip");
    l.set("pro", &ended());
    l.set("work", &ended());
    let now = now_ms();
    l.connect(now, "perso");
    sit(&mut l.d, None, false);
    let bar = l.put()["show"]["bar"].clone();
    assert!(bar["who"]
        .as_str()
        .unwrap()
        .contains("pro@example.com (1 of 2)"));
    assert_eq!(bar["skip"], "Skip this account");
    l.d.web
        .lock()
        .unwrap()
        .queue
        .push_back(json!({"type": "renew_put", "id": 1}));
    l.stops_here(renew::Stop::Skipped, now);
    assert_eq!(l.running().as_deref(), Some("work"));
    l.works(now);
    let end = events_of(&l.d, "sitting.end")[0]["data"].clone();
    assert_eq!(
        (&end["skipped"], &end["done"]),
        (&json!(["pro"]), &json!(["work"]))
    );
    assert_eq!((&end["why"], &end["failed"]), (&json!("done"), &json!([])));
}

#[test]
fn an_account_out_of_the_rotation_is_asked_for_on_its_card_only() {
    let mut l = lab("aside");
    l.d.settings.rotation = vec!["perso".into(), "pro".into()];
    l.set("work", &ended());
    let now = now_ms();
    l.turn(now);
    assert!(l.told().is_empty());
    assert_eq!(
        renewal(&l.d, "work")["asks"],
        true,
        "its card has the button"
    );
    let state = l.d.shared.lock().unwrap().clone();
    assert_eq!(state["sign_in"], Value::Null);
    // Another one ends: it is asked for alone.
    l.set("pro", &ended());
    l.turn(now + MIN);
    let told = l.told();
    assert!(
        told[0].starts_with("1 account ") && !told[0].contains("work@"),
        "{told:?}"
    );
    // A click on its card takes it.
    l.connect(now, "perso");
    assert_eq!(sit(&mut l.d, Some("work"), false)["accounts"], 2);
    assert_eq!(l.running().as_deref(), Some("work"));
    l.works(now);
    l.works(now);
}

#[test]
fn asking_again_during_a_sitting_brings_its_window_back() {
    let mut l = lab("again-click");
    l.set("pro", &ended());
    let now = now_ms();
    l.connect(now, "perso");
    sit(&mut l.d, Some("pro"), true);
    let r = sit(&mut l.d, Some("work"), false);
    assert_eq!((&r["mode"], &r["accounts"]), (&json!("auto"), &json!(2)));
    assert!(l
        .d
        .web
        .lock()
        .unwrap()
        .queue
        .iter()
        .any(|c| c["type"] == "renew_show"));
    // The same account twice counts once.
    assert_eq!(sit(&mut l.d, Some("pro"), false)["accounts"], 2);
    l.works(now);
    assert_eq!(l.running().as_deref(), Some("work"));
    l.works(now);
}

#[test]
fn nothing_else_drives_the_browser_during_a_sitting() {
    let mut l = lab("alone");
    l.d.settings.cic_follow = true;
    l.d.settings.web_follow = true;
    save_session(&l.d, "perso", Some(1));
    l.set("pro", &ended());
    sit(&mut l.d, Some("pro"), true);
    let now = now_ms();
    l.connect(now, "perso");
    {
        // claude.ai signed out for the sitting, a Claude in Chrome move owed.
        let mut hub = l.d.web.lock().unwrap();
        hub.a11y_state = "ready".into();
        (hub.cic.account, hub.cic.used_ms) = (Some("work".into()), Some(now));
        hub.account = None;
    }
    l.d.cic_reconcile();
    assert!(l.commands().is_empty());
    assert!(l.d.web.lock().unwrap().cic_flow.is_none());
}

#[test]
fn a_sign_in_by_hand_has_the_browser_to_itself() {
    let mut l = lab("hand");
    l.d.settings.cic_follow = true;
    l.d.settings.web_follow = true;
    l.d.settings.auto_renew = false;
    save_session(&l.d, "perso", Some(25));
    save_session(&l.d, "pro", Some(25));
    let now = now_ms();
    l.connect(now, "perso");
    let turn = {
        // They signed claude.ai out on Claude Code's page; a Claude in Chrome move is owed.
        let mut hub = l.d.web.lock().unwrap();
        hub.a11y_state = "ready".into();
        (hub.cic.account, hub.cic.used_ms) = (Some("work".into()), Some(now));
        hub.account = None;
        hub.signing.take("work").unwrap()
    };
    l.d.cic_reconcile();
    l.d.do_switch("pro", "manual", true).unwrap();
    l.turn(now);
    assert!(l.commands().is_empty());
    assert!(l.d.web.lock().unwrap().cic_flow.is_none());
    // Done: claude.ai follows the switch made meanwhile.
    drop(turn);
    l.turn(now);
    let c = l.commands();
    assert_eq!((c.len(), &c[0]["to"]), (1, &json!("pro")));
}

// ---- what is asked ----

#[test]
fn the_user_is_asked_once_for_all_when_they_are_there() {
    let mut l = lab("ask");
    l.set("perso", &ends_in("RT-perso", 2.0));
    l.set("work", &ends_in("RT-work", 8.0));
    l.out.lock().unwrap().here = false;
    let now = now_ms();
    l.turn(now);
    assert!(l.told().is_empty(), "nobody is there");
    l.out.lock().unwrap().here = true;
    l.turn(now + MIN);
    let told = l.told();
    assert_eq!(told.len(), 1, "{told:?}");
    // What one click does: both, and before when.
    assert!(told[0].starts_with("2 accounts to sign in again on this computer before "));
    assert!(told[0].contains("work@example.com, perso@example.com"));
    assert!(told[0].contains("a minute each") && told[0].contains("does the rest"));
    // Once, even after an update restarts the service.
    l.turn(now + 2 * MIN);
    l.restarts();
    l.turn(now + 3 * MIN);
    assert!(l.told().is_empty());
    // Again on the last day, and when it ended.
    l.set("perso", &ends_in("RT-perso", 0.9));
    l.turn(now + 4 * MIN);
    assert_eq!(l.told().len(), 1);
    l.turn(now + 5 * MIN);
    l.set("perso", &ended());
    l.turn(now + 6 * MIN);
    assert_eq!(l.told().len(), 1);
    let stages: Vec<&Value> = events_of(&l.d, "renew.ask")
        .iter()
        .map(|e| &e["data"]["stage"])
        .collect();
    assert_eq!(stages, ["last_day", "ended"]);
    // The notifications are off: only they can do it, it is asked all the same.
    l.set("pro", &ended());
    l.d.settings.notify = false;
    l.turn(now + 7 * MIN);
    assert_eq!(l.told().len(), 1);
}

#[test]
fn accounts_signed_in_one_after_the_other_make_one_question() {
    let mut l = lab("month");
    let now = now_ms();
    // A month after a sitting: they end 40 seconds apart.
    for (i, n) in ["pro", "work", "perso"].iter().enumerate() {
        let ends = 3.0 + i as f64 * 40.0 / 86_400.0;
        l.set(n, &ends_in(&format!("RT-{n}"), ends));
    }
    let mut told = vec![];
    for t in (0..40).map(|i| now + i * 10_000) {
        l.turn(t);
        told.extend(l.told());
    }
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].starts_with("3 accounts to sign in again on this computer before "));
    // On the last day, once; when they ended, once.
    for left in [2 * DAY + HOUR, 3 * DAY + MIN] {
        for t in (0..40).map(|i| now + left + i * 10_000) {
            l.turn(t);
        }
        l.restarts();
        l.turn(now + left + 10 * MIN);
    }
    assert_eq!(l.told().len(), 1, "the last day");
}

#[test]
fn a_browser_closed_too_soon_after_the_sign_in_is_no_reason_to_stay_silent() {
    for name in ["pro", "perso"] {
        let mut l = lab(&format!("too-soon-{name}"));
        l.set(name, &ends_in(&format!("RT-{name}"), 2.0));
        let now = now_ms();
        l.connect(now, "work");
        // They sign in to claude.ai, and close the browser before Claude Code's page was approved.
        l.signs_in_to_claude_ai(name);
        l.d.take_web_notes();
        l.d.web.lock().unwrap().left();
        l.turn(now + MIN);
        assert!(l.told().is_empty(), "it may still get through");
        l.turn(now + 61 * MIN);
        assert_eq!(l.told().len(), 1, "{name}");
        assert_eq!(renewal(&l.d, name)["asks"], true);
    }
}

#[test]
fn claude_ai_is_never_taken_from_the_account_somebody_is_using() {
    let mut l = lab("hands");
    let now = now_ms();
    // pro was signed in to claude.ai hours ago; they are back on perso, and at the computer.
    l.signs_in_to_claude_ai("pro");
    l.connect(now, "perso");
    for t in 0..5 {
        l.turn(now + t * HOUR);
        l.connect(now + t * HOUR, "perso");
        assert_eq!(l.running(), None);
    }
    // They leave: now.
    l.out.lock().unwrap().here = false;
    l.connect(now + 5 * HOUR, "perso");
    l.turn(now + 5 * HOUR);
    assert_eq!(l.running().as_deref(), Some("pro"));
    l.works(now + 5 * HOUR);
}

#[test]
fn an_ended_sign_in_is_said_even_if_nobody_ever_sits_there() {
    let mut l = lab("ask-away");
    l.set("pro", &ended());
    l.out.lock().unwrap().here = false;
    let now = now_ms();
    l.turn(now);
    l.turn(now + 30 * MIN);
    assert!(l.told().is_empty());
    l.turn(now + 2 * HOUR);
    assert_eq!(l.told().len(), 1);
    // The banner and `bascule status` say it from the start.
    l.d.publish();
    let state = l.d.shared.lock().unwrap().clone();
    assert_eq!(state["sign_in"]["n"], 1);
    assert_eq!(state["sign_in"]["before_ms"], Value::Null);
}

#[test]
fn a_click_on_the_notification_starts_the_sitting() {
    let mut l = lab("click");
    l.set("pro", &ended());
    let now = now_ms();
    l.connect(now, "perso");
    l.turn(now);
    assert_eq!(l.told().len(), 1);
    // The program that put the question asks for it (`question::answer`).
    sit(&mut l.d, None, false);
    assert_eq!(l.running().as_deref(), Some("pro"));
    l.works(now);
    // They had been asked: they hear that it is done.
    assert!(l.told().iter().any(|t| t.contains("Signed in again")));
}

#[test]
fn a_question_goes_once_its_accounts_are_signed_in_again() {
    let mut l = lab("question-goes");
    let now = now_ms();
    for n in ["pro", "work"] {
        l.set(n, &ends_in(&format!("RT-{n}"), 2.5));
    }
    l.turn(now);
    assert_eq!(l.told().len(), 1);
    assert_eq!(on_screen(&mut l.d), 1);
    // On the last day, a newer one takes its place.
    let last = now + 2 * DAY;
    l.turn(last);
    assert_eq!(l.told().len(), 1);
    assert_eq!(l.d.questions.lock().unwrap().len(), 2);
    assert_eq!(on_screen(&mut l.d), 1);
    l.set("work", &ends_in("RT-work-new", 30.0));
    l.turn(last);
    assert_eq!(on_screen(&mut l.d), 1, "pro is still to be signed in");
    l.set("pro", &ends_in("RT-pro-new", 30.0));
    l.turn(last);
    assert_eq!(on_screen(&mut l.d), 0);
}

#[test]
fn a_renewal_that_never_ends_is_given_up() {
    let mut l = lab("never-ends");
    let now = now_ms();
    l.connect(now, "perso");
    let flow = |started_ms| renew::Flow {
        id: 1,
        account: "pro".into(),
        stage: "working".into(),
        sitting: false,
        started_ms,
        ended_ms: None,
        error: None,
    };
    l.d.web.lock().unwrap().renew_flow = Some(flow(now - 14 * MIN));
    l.turn(now);
    assert_eq!(l.running().as_deref(), Some("pro"));
    l.d.web.lock().unwrap().renew_flow = Some(flow(now - 16 * MIN));
    l.turn(now);
    assert_eq!(l.running(), None);
    l.turn(now);
    assert_eq!(
        events_of(&l.d, "renew.failed")[0]["data"]["error"],
        "timeout"
    );
}

#[test]
fn an_account_the_user_signed_out_asks_for_nothing() {
    let mut l = lab("signed-out");
    l.d.paths.account_slot("pro").set_oauth(None).unwrap();
    save_session(&l.d, "pro", Some(1));
    l.d.handle(Cmd::Restate);
    let now = now_ms();
    l.connect(now, "perso");
    l.turn(now);
    assert!(l.told().is_empty());
    assert_eq!(l.running(), None);
    assert_eq!(renewal(&l.d, "pro"), Value::Null);
}

#[test]
fn every_notice_has_its_words_in_the_six_languages() {
    use crate::daemon::strings::{day, tr};
    for lang in crate::config::LANGUAGES {
        for key in [
            "renewed_title",
            "renewed_body",
            "renewed_body_plain",
            "ask_one",
            "ask_other",
            "ask_before_one",
            "ask_before_other",
            "ask_mixed_one",
            "ask_mixed_other",
            "bar_who",
            "bar_who_of",
            "bar_wait",
            "bar_skip",
            "ask_body",
            "ask_where",
            "web_ask_where",
            "cic_stayed_title",
            "cic_stayed_body",
            "ask_action",
            "sitting_failed_title",
            "sitting_failed_body",
            "connector_silent",
        ] {
            assert_ne!(tr(lang, key), key, "{lang} {key}");
        }
        let now = 1_800_000_000_000;
        assert!(!day(lang, now + 3 * DAY, now).contains(':'));
        assert!(day(lang, now + HOUR, now).contains(':'));
    }
}

/// claude.ai is on an account of theirs outside the list, whose session is saved nowhere. They close the window of a
/// sign-in, the browser ends with it, and they click « Sign in » again: claude.ai goes back before anything else.
#[test]
fn claude_ai_goes_back_before_a_second_sign_in_takes_it() {
    let mut l = lab("twice");
    l.set("pro", &ended());
    let now = now_ms();
    l.there("a", now, "perso");
    {
        let mut hub = l.d.web.lock().unwrap();
        (hub.account, hub.unknown_email) = (None, Some("zed@example.org".into()));
    }
    sit(&mut l.d, Some("pro"), true);
    assert_eq!(l.put()["to"], "pro");
    l.d.web.lock().unwrap().left();
    let end = Instant::now() + Duration::from_secs(20);
    while l.running().is_some() {
        assert!(Instant::now() < end, "it never ends");
        std::thread::sleep(Duration::from_millis(5));
    }
    l.turn(now + 1_000);
    assert!(l.d.sitting.is_none());
    sit(&mut l.d, Some("pro"), true);
    l.there("a", now_ms(), "pro");
    l.turn(now_ms());
    let asked = l.commands();
    assert_eq!(asked[0]["type"], "renew_end", "{asked:?}");
}

/// A question is on the screen as an update restarts the service: it stays there for as long as it stands, since
/// it is not put again.
#[test]
fn a_question_on_the_screen_outlives_an_update() {
    for (tag, left) in [("soon", Some(2.5)), ("ended", None)] {
        let mut l = lab(&format!("question-{tag}"));
        let now = now_ms();
        match left {
            Some(days) => l.set("pro", &ends_in("RT-pro", days)),
            None => l.set("pro", &ended()),
        }
        l.turn(now);
        assert_eq!((l.told().len(), on_screen(&mut l.d)), (1, 1), "{tag}");
        l.restarts();
        // The desktop keeps it: the service that starts finds it again (`questions::look`).
        let file = l.d.paths.state.join("question-0.json");
        let asks = Some(crate::question::Asks::SignIn);
        let open = crate::question::Open { file, asks };
        l.d.questions.lock().unwrap().push(open.into());
        for h in 0..3 {
            l.turn(now + MIN + h * HOUR);
        }
        assert_eq!((l.told().len(), on_screen(&mut l.d)), (0, 1), "{tag}");
    }
}
