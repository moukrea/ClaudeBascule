//! The sign-ins kept in their places: what the service puts right at its start and looks at now and
//! then (`vault::heal`), a switch that waits for what Claude Code has under way, and a disk that takes
//! nothing more.

use super::notices::Why;
use super::strings::tr;
use super::{Cmd, Daemon, Reply};
use crate::engine::Trust;
use crate::vault;
use serde_json::{json, Value};
use std::path::Path;
use std::time::{Duration, Instant};

/// A switch Claude Code holds up: it renews the token there, or saves its credentials.
pub(super) struct HeldSwitch {
    pub(super) to: String,
    pub(super) why: Why,
    manual: bool,
    /// What the user chose for it, and all who wait for its end.
    pub(super) follow: Option<(bool, bool)>,
    pub(super) replies: Vec<Reply>,
    /// The account in use when it was asked for.
    from: Option<String>,
    pub(super) since: Instant,
    /// When something else to do was last looked for.
    pub(super) looked: Option<Instant>,
}

/// How long a switch is tried again: Claude Code waits up to half a minute for each answer to a
/// renewal, and one that hangs is given up by its own rule after a minute.
const HELD_FOR: Duration = Duration::from_secs(100);
/// Most end within a second or two. Each time this went by, another account with room is looked for, for
/// the sessions a limit stopped; without one, the person is told.
const LASTS: Duration = Duration::from_secs(10);
/// It shows in the window from then on.
const SHOWN_AFTER: Duration = Duration::from_secs(3);
/// How often every folder is looked at. On macOS each look runs a program (`security`).
const LOOK_EVERY: Duration = Duration::from_secs(if cfg!(target_os = "macos") { 600 } else { 60 });
/// How long `.claude.json` may name another account than the one in place before it is put right: a
/// `/login` writes the name first, and the tokens a moment later.
const MISNAMED_FOR: Duration = Duration::from_secs(5);

/// What is kept of an address an account left (`Said`): never the address.
fn left(name: &str, email: &str) -> String {
    format!("left {name} {}", crate::store::fp(&email.to_lowercase()))
}

impl Daemon {
    /// How long a switch waits for Claude Code before the service goes on with the rest: it is tried
    /// again at each turn.
    pub(super) fn switch_patience(&self) -> Duration {
        Duration::from_secs(if self.held_switch.is_some() { 1 } else { 3 })
    }

    /// Claude Code holds the switch up: nothing changed, it goes on at the next turns.
    pub(super) fn hold_switch(&mut self, to: &str, why: &Why, manual: bool, error: &str) {
        if let Some(h) = self.held_switch.as_mut().filter(|h| h.to == to) {
            // Chosen by hand meanwhile: it goes to that account and to no other.
            if manual {
                (h.why, h.manual) = (why.clone(), true);
            }
            return;
        }
        self.end_held_switch(Err("another switch was asked for".into()));
        self.event(
            "switch.waits",
            json!({"to": to, "reason": why.to_string(), "error": error}),
        );
        self.held_switch = Some(HeldSwitch {
            to: to.to_string(),
            why: why.clone(),
            manual,
            follow: None,
            replies: vec![],
            from: self.active(),
            since: Instant::now(),
            looked: None,
        });
    }

    /// The switch that waits, once that has lasted, for the window, the popup and a terminal: where it
    /// goes, and what holds it up in words.
    pub(super) fn held_switch_view(&self) -> Value {
        let held = self.held_switch.as_ref();
        held.filter(|h| h.since.elapsed() >= SHOWN_AFTER).map_or(
            Value::Null,
            |h| json!({"to": h.to, "text": self.waits_words(&h.to)}),
        )
    }

    fn waits_words(&self, to: &str) -> String {
        tr(&self.lang(), "switch_waits_body").replace("{a}", &self.label(to))
    }

    /// Since how long a switch waits.
    pub(super) fn switch_held_for(&self) -> Duration {
        let held = self.held_switch.as_ref();
        held.map_or(Duration::ZERO, |h| h.since.elapsed())
    }

    /// The account of the switch that waits.
    pub(super) fn switching_to(&self) -> Option<&str> {
        self.held_switch.as_ref().map(|h| h.to.as_str())
    }

    /// It is over, one way or the other: all who asked for it hear it.
    pub(super) fn end_held_switch(&mut self, answer: Result<Value, String>) {
        let replies = self.held_switch.take().map_or(vec![], |h| h.replies);
        if !replies.is_empty() {
            // Who asked looks at the state as soon as it has the answer.
            self.publish();
        }
        for reply in replies {
            let _ = reply.send(answer.clone());
        }
    }

    /// The switch that waits, tried again.
    pub(super) fn held_switch_tick(&mut self) {
        let Some(h) = &self.held_switch else { return };
        if self.active() != h.from {
            self.end_held_switch(Err("Claude Code changed account meanwhile".into()));
            return;
        }
        let (to, why, manual) = (h.to.clone(), h.why.clone(), h.manual);
        // Learnt since: its sessions would be refused there.
        if !manual && self.no_plan(&to) {
            self.end_held_switch(Err(format!("{to}: Claude Code cannot use its plan")));
            self.rules.look_again = true;
            return;
        }
        let waited = h.since.elapsed();
        let looked = h.looked.unwrap_or(h.since);
        self.follow_override = h.follow;
        let r = self.take(&to, &why, manual, Trust::Fresh);
        self.follow_override = None;
        let Err(e) = r else { return };
        let held = crate::claude_locks::busy(&e);
        let stopped = !manual && !matches!(why, Why::Over(_));
        if held && looked.elapsed() > LASTS {
            if let Some(h) = &mut self.held_switch {
                h.looked = Some(Instant::now());
            }
            // On Windows, a folder that cannot be written looks like one another program holds.
            if self.cannot_save() {
                let error = self.obstacle.as_ref().map(|o| o.to_string());
                self.end_held_switch(Err(error.unwrap_or_default()));
                return;
            }
            // Before a limit, nobody waits for it: the sessions still work.
            if stopped {
                let target = crate::claude_locks::busy_in(&e, &self.paths.account_slot(&to));
                if target && self.take_another(&to, &why) {
                    return;
                }
                if self.used_lately() && self.said.again_after("held", &to, 0, 3_600_000) {
                    let title = tr(&self.lang(), "switch_waits_title");
                    self.notify(&title, &self.waits_words(&to), true);
                }
            }
        }
        if held && waited <= HELD_FOR {
            return;
        }
        let e = format!("{e:#}");
        if held && stopped {
            // It has room and no other account can take them all: it is not given up. Everything is looked at
            // again, a first sign-in included.
            self.end_held_switch(Err(e));
            if self.active().is_some() {
                let _ = self.settle(why.windows(), Some(why.clone()));
            } else {
                self.rules.arrived.push(to);
            }
            return;
        }
        if held {
            self.event(
                "switch.failed",
                json!({"to": to, "reason": why.to_string(), "error": e}),
            );
            if !manual {
                self.leave_out_for_now(&to, &e);
            }
        }
        self.end_held_switch(Err(e));
    }

    /// Put each sign-in in its place: at the start (what a service that was killed left), once a
    /// minute, and when `.claude.json` goes on naming another account than the one in place.
    pub(super) fn custody_tick(&mut self) {
        let now = Instant::now();
        if self.custody_at.is_some_and(|t| now < t) {
            // A session may have written an older name since.
            if !vault::misnamed(&self.paths, &self.list) {
                self.misnamed_at = None;
                return;
            }
            let since = *self.misnamed_at.get_or_insert(now);
            if now - since < MISNAMED_FOR || self.custody_error.is_some() {
                return;
            }
        }
        self.misnamed_at = None;
        self.custody_clean = self.custody_clean || vault::clean(&self.paths);
        let mut whole = true;
        let (mut healed, error) = match vault::heal(&self.paths, &self.list) {
            Ok(mut healed) => {
                let misnamed = healed.misnamed.take();
                (healed, misnamed)
            }
            // Held by Claude Code: in a moment.
            Err(e) if crate::claude_locks::busy(&e) => {
                self.custody_at = Some(now + Duration::from_secs(2));
                return;
            }
            Err(e) => {
                whole = false;
                (Default::default(), Some(format!("{e:#}")))
            }
        };
        // What is in the way is said once, and holds nothing of what comes next.
        if error != self.custody_error {
            if let Some(e) = &error {
                self.event("error", json!({"where": "custody", "error": e}));
            }
            self.custody_error = error;
        }
        let next = match &self.custody_error {
            _ if !self.custody_clean => Duration::from_secs(5),
            Some(_) => Duration::from_secs(60),
            None => LOOK_EVERY,
        };
        self.custody_at = Some(now + next);
        if !healed.is_empty() {
            if let Some(to) = healed.renamed.take() {
                self.event("switch.account_rewritten", json!({"to": to}));
            }
            if !healed.is_empty() {
                self.event("heal", json!(healed));
            }
            self.handle(Cmd::Restate);
        }
        self.look_at_addresses();
        if whole {
            self.the_one_left();
        }
        self.adopt_waiting();
    }

    /// Another sign-in than this account's is in Claude Code's place since, and no switch put it there: what
    /// became of its own is looked at once every sign-in is in its place.
    pub(super) fn look_for(&mut self, name: Option<String>) {
        if name.is_some() {
            self.rules.left = name;
            self.custody_at = None;
        }
    }

    /// The account that was in use when somebody typed `/login` and signed in as another one: Claude Code
    /// wrote over its sign-in, which was nowhere else. It is renewed or asked for like one that ended.
    fn the_one_left(&mut self) {
        let new = |n: &String| !self.kept.replaced.contains(n);
        let Some(name) = self.rules.left.take().filter(new) else {
            return;
        };
        self.restate();
        let state = self.accounts.get(&name).map(|v| &v.state);
        let there = self.paths.main.oauth();
        if there.is_err() || state.is_some_and(|s| s.error.is_some()) {
            // Nothing is known of it just now.
            self.rules.left = Some(name);
            return;
        }
        let lost = state.is_some_and(|s| s.place == vault::Where::SignedOut && s.ended.is_none());
        let now = crate::observe::now_ms();
        let usable = |o: Value| crate::store::sign_in_ended(&o, now).is_none();
        // After a /logout nobody's is there: the person meant it.
        let another = there.ok().flatten().is_some_and(usable);
        if !(lost && another) {
            return;
        }
        self.event(
            "claude.replaced",
            json!({"account": name, "by": self.active()}),
        );
        self.kept.told.remove(&name);
        self.kept.replaced.insert(name);
        self.keep();
    }

    /// Claude Code's own config gives an account another address than the list: it changed at Anthropic, and
    /// the account goes by it from then on. Not back to one it left less than a day ago, which an older
    /// session can write there.
    fn look_at_addresses(&mut self) {
        let Some((name, object)) = vault::new_address(&self.paths, &self.list) else {
            return;
        };
        let email = crate::store::email_of(&object).unwrap_or_default();
        if self.said.lately(&left(&name, &email), 86_400_000) {
            return;
        }
        match vault::readdress(&self.paths, &name, &object) {
            Ok(_) => self.has_new_address(&name, &email),
            // Tried again in a minute.
            Err(e) => {
                let e = format!("{e:#}");
                if self.said.first("address", &e, 0) {
                    self.event("error", json!({"where": "accounts.address", "error": e}));
                }
            }
        }
    }

    /// The list just gave this account its new address: it is the same account, and the person hears of
    /// it once.
    pub(super) fn has_new_address(&mut self, name: &str, email: &str) {
        let former = self.label(name);
        if let Some(a) = self.list.by_name(name) {
            self.said.again_after(&left(name, &a.email), "", 0, 0);
        }
        self.list_seen = None;
        self.load_accounts();
        self.event("accounts.email_changed", json!({"account": name}));
        let lang = self.lang();
        let body = tr(&lang, "new_address_body")
            .replace("{a}", &former)
            .replace("{b}", email);
        self.notify(&tr(&lang, "new_address_title"), &body, false);
        self.publish();
    }

    /// Something could not be written. Whether it is that nothing can be saved on this computer: then no
    /// account is at fault, the person hears what to put right, and nothing that would fail is tried until
    /// it is (`obstacle_tick`).
    pub(super) fn cannot_save(&mut self) -> bool {
        self.obstacle_at = Instant::now();
        let found = vault::obstacle(&self.paths);
        if found != self.obstacle {
            self.obstacle = found;
            let data = self.obstacle.as_ref().map_or(
                json!({"over": true}),
                |o| json!({"full": o.full, "folder": o.folder.display().to_string()}),
            );
            self.event("obstacle", data);
            match self.obstacle.clone() {
                Some(o) => {
                    let what = if o.full { "full" } else { "read-only" };
                    // A disk can fill up and empty all day.
                    if self.said.again_after("obstacle", what, 0, 3_600_000) {
                        let title = tr(&self.lang(), "obstacle_title");
                        self.notify_you(&title, &self.obstacle_words(&o), true);
                    }
                }
                None => {
                    // What failed meanwhile is tried again now, not at its next regular time.
                    (self.custody_at, self.custody_error) = (None, None);
                    self.moves_at = None;
                    self.rules.look_again = true;
                    for (name, v) in &self.accounts {
                        if v.usage_error
                            .as_ref()
                            .is_some_and(|e| e.starts_with("disk:"))
                        {
                            self.failures.remove(name);
                            self.retry_at.remove(name);
                            self.read_at.remove(name);
                        }
                    }
                }
            }
        }
        self.obstacle.is_some()
    }

    /// Whether it is over.
    pub(super) fn obstacle_tick(&mut self) {
        if self.obstacle.is_some() && self.obstacle_at.elapsed() >= Duration::from_secs(5) {
            self.cannot_save();
        }
    }

    pub(super) fn obstacle_words(&self, o: &vault::Obstacle) -> String {
        let key = if o.full {
            "obstacle_full"
        } else {
            "obstacle_read_only"
        };
        let folder = match o.folder.strip_prefix(&self.paths.home) {
            Ok(rest) => Path::new("~").join(rest),
            Err(_) => o.folder.clone(),
        };
        tr(&self.lang(), key).replace("{f}", &folder.display().to_string())
    }

    /// A new sign-in of the active account that waits in its vault entry (`bascule login`, or a move
    /// that could not be made then) goes in Claude Code's place.
    fn adopt_waiting(&mut self) {
        // Not while it is being made.
        if self.web.lock().unwrap().signing.busy().is_some() || self.login.lock().unwrap().is_some()
        {
            return;
        }
        if let Some(name) = vault::waiting(&self.paths, &self.list) {
            // One that could not be checked is tried again in its own time.
            if !self.on_its_way(&name) {
                self.take_in(&name, super::signin::Then::Nothing, None);
            }
        }
    }
}
