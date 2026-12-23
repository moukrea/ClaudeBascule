//! Phase 4, the daemon: observes (phase 1), decides (engine) and acts — anticipated switch,
//! switch on limit with a collection window, scheduled return, resume of blocked sessions.
//! It serves its state and takes commands through `control` (the mini-app's socket).

mod accounts;
mod artifacts;
mod browser;
mod custody;
mod limits;
mod memory;
mod renewal;
mod resume;
mod strings;
mod updates;
mod view;

use self::artifacts::ArtQueue;
use self::strings::tr;
pub use self::updates::update_words;
use crate::claude_mod::{ModHub, Session};
use crate::config::{AccountList, Settings};
use crate::engine::ExhaustedMap;
use crate::observe::{log, now_ms, AccountView};
use crate::paths::Paths;
use crate::vault::{self, Where};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

pub type Reply = Sender<Result<Value, String>>;

pub enum Cmd {
    Switch {
        to: String,
        /// Whether claude.ai and Claude in Chrome follow this switch (None: the settings decide).
        follow: Option<(bool, bool)>,
        reply: Reply,
    },
    Reread {
        reply: Reply,
    },
    /// Another program (a proxy in front of Claude Code) saw the active account refused for a
    /// usage limit: `claim` is Anthropic's `anthropic-ratelimit-unified-representative-claim`,
    /// `resets_at_ms` its `anthropic-ratelimit-unified-reset`, `request_at_ms` when the refused
    /// request left (a request sent before the last switch was for the previous account).
    LimitReport {
        source: String,
        claim: Option<String>,
        resets_at_ms: Option<i64>,
        request_at_ms: Option<i64>,
        reply: Reply,
    },
    /// The Claude Code mod saw a usage limit stop a session's turn: `claim` is the full window
    /// the session saw (`five_hour`, `seven_day`), `at_ms` when the turn stopped.
    ModLimit {
        session: String,
        claim: Option<String>,
        resets_at_ms: Option<i64>,
        at_ms: i64,
        reply: Reply,
    },
    Send {
        sessions: Vec<String>,
        texts: BTreeMap<String, String>,
        reply: Reply,
    },
    Dismiss {
        sessions: Vec<String>,
        reply: Reply,
    },
    /// The user adds sessions to the resume list by hand (ready at once).
    Add {
        sessions: Vec<String>,
        reply: Reply,
    },
    /// A sign-in finished for the active account: move its new tokens into the main slot.
    AdoptLogin {
        account: String,
        reply: Reply,
    },
    /// The user asks to sign an account in again: renewed unattended when a way is there
    /// (`renew.rs`), else they sign in by hand.
    Renew {
        account: String,
        reply: Reply,
    },
    /// The « Update » button: install that version (the latest when none is named).
    Update {
        version: Option<String>,
        reply: Reply,
    },
    /// Accounts or their sign-ins changed on disk (an import, an account added or removed):
    /// show where each one stands now, and read the ones that changed at once.
    Restate,
}

/// An automatic update waits at most this long for a session to resume that waits on the person
/// (« Send », a dialog) or on an account coming back: the resume is then withdrawn, as « Dismiss »
/// does, and the update installs. The list lives in the service's memory, which the update ends.
const UPDATE_HOLD_MS: i64 = 24 * 3600 * 1000;

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum EntryState {
    /// Every account is at its wall: waits for a return.
    Waiting,
    /// Collecting: other sessions may still fail on the old account, or it may restart alone.
    Pending,
    /// Ready to be sent the resume message (the user confirms, unless auto-send).
    Ready,
    Sending,
    Sent,
    Resumed,
    /// A dialog Bascule must not answer covers the prompt.
    NeedsYou,
    Failed,
}

#[derive(Clone, Debug, Serialize)]
pub struct Entry {
    pub session: String,
    pub title: String,
    pub cwd: Option<String>,
    pub blocked_at_ms: i64,
    pub limit_kind: Option<String>,
    pub state: EntryState,
    pub text: Option<String>,
    pub ready_at_ms: i64,
    pub updated_ms: i64,
    pub note: Option<String>,
    /// How many times the resume message was asked for, and the last request's id (the mod
    /// submits each id once).
    #[serde(skip)]
    pub sends: u32,
    #[serde(skip)]
    pub request: Option<String>,
    /// The account in use when the limit stopped the session.
    #[serde(skip)]
    pub account: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SwitchInfo {
    pub at_ms: i64,
    pub from: Option<String>,
    pub to: String,
    pub reason: String,
    pub manual: bool,
}

pub struct Daemon {
    paths: Paths,
    list: AccountList,
    settings: Settings,
    settings_mtime: Option<SystemTime>,
    observe_only: bool,
    accounts: BTreeMap<String, AccountView>,
    read_at: HashMap<String, Instant>,
    /// Usage API answered 429: no read before this instant.
    backoff: HashMap<String, Instant>,
    /// Network failures in a row per account, and when to try again.
    failures: HashMap<String, u32>,
    retry_at: HashMap<String, Instant>,
    exhausted: ExhaustedMap,
    last_switch: Option<SwitchInfo>,
    rechecks: Vec<(Instant, String)>,
    /// A switch Claude Code holds up for a moment (`custody.rs`), and why the last one failed.
    held_switch: Option<custody::HeldSwitch>,
    switch_error: Option<String>,
    /// When every sign-in's place is looked at next, whether what a killed program left was removed,
    /// the last error (said once), and since when `.claude.json` names another account.
    custody_at: Option<Instant>,
    custody_clean: bool,
    custody_error: Option<String>,
    misnamed_at: Option<Instant>,
    /// When `approve_moves` last ran (`vault::approve_moves`).
    moves_at: Option<Instant>,
    /// The last error of `approve_moves`, logged once.
    moves_error: Option<String>,
    /// The sessions the Claude Code mod registered, as of the last `mod_tick`.
    sessions: BTreeMap<String, Session>,
    seen: HashMap<String, String>,
    handled_limits: HashMap<String, i64>,
    /// Last known plan tier per account.
    tiers: HashMap<String, String>,
    /// Model each conversation last answered with (from its transcript): (file mtime, model id).
    models: HashMap<String, (std::time::SystemTime, String)>,
    anticipation_idle_logged: Option<Instant>,
    resume: BTreeMap<String, Entry>,
    waiting_return: Option<(String, i64)>,
    events: VecDeque<Value>,
    /// When the sessions' models were last read from their transcripts.
    models_read: Instant,
    anticipation_miss_logged: Option<Instant>,
    notified_ready: usize,
    shared: Arc<Mutex<Value>>,
    rx: Receiver<Cmd>,
    /// Latest release check, shared with the control endpoint (`update.check`).
    pub updates: Arc<Mutex<crate::update::UpdateState>>,
    /// claude.ai in the browser (the Connector extension), shared with the control endpoint.
    pub web: Arc<Mutex<crate::web::WebHub>>,
    /// The Claude Code mod's sessions and status, shared with the control endpoint.
    pub mods: Arc<Mutex<ModHub>>,
    /// Artifacts to publish again after a switch, one run at a time.
    art: Arc<Mutex<ArtQueue>>,
    /// The service's own updates (`updates.rs`).
    upd: updates::Updates,
    /// What a restart must not forget, as last written to disk (`memory.rs`).
    remembered: memory::Memory,
    /// The sign-in under way, shared with the control endpoint: no update stops it.
    pub login: Arc<Mutex<Option<crate::login::Login>>>,
    a11y_checked_ms: i64,
    /// A background look at Chrome's accessibility and DevTools is running.
    a11y_busy: Arc<std::sync::atomic::AtomicBool>,
    follow_override: Option<(bool, bool)>,
    /// Accounts the user was asked to sign in to claude.ai for Claude in Chrome (once each), and
    /// has not yet: a move needing it waits instead of asking again.
    sign_in_asked: std::collections::HashSet<String>,
    /// macOS: the version the user was asked to give the Accessibility permission to (once each:
    /// macOS ties it to the program, and each version is another one).
    permission_asked: Option<String>,
    /// Linux: Chrome's launchers were prepared by the service itself (once per run).
    access_prepared: bool,
    /// The Connector was connected at the last look (a new connection is a chance to move).
    was_connected: bool,
    /// The last time claude.ai, found signed out, was put on the active account's saved session.
    web_tried: Option<(String, i64)>,
    /// What the user was told, for the tests.
    #[cfg(test)]
    told: std::cell::RefCell<Vec<crate::platform::Notice>>,
}

impl Daemon {
    pub fn new(
        paths: Paths,
        list: AccountList,
        settings: Settings,
        observe_only: bool,
        shared: Arc<Mutex<Value>>,
        rx: Receiver<Cmd>,
    ) -> Self {
        Daemon {
            settings_mtime: std::fs::metadata(paths.settings_file())
                .and_then(|m| m.modified())
                .ok(),
            paths,
            list,
            settings,
            observe_only,
            accounts: BTreeMap::new(),
            read_at: HashMap::new(),
            backoff: HashMap::new(),
            failures: HashMap::new(),
            retry_at: HashMap::new(),
            exhausted: ExhaustedMap::new(),
            last_switch: None,
            rechecks: vec![],
            held_switch: None,
            switch_error: None,
            custody_at: None,
            custody_clean: false,
            custody_error: None,
            misnamed_at: None,
            moves_at: None,
            moves_error: None,
            sessions: BTreeMap::new(),
            seen: HashMap::new(),
            handled_limits: HashMap::new(),
            tiers: HashMap::new(),
            models: HashMap::new(),
            anticipation_idle_logged: None,
            resume: BTreeMap::new(),
            waiting_return: None,
            events: VecDeque::new(),
            models_read: Instant::now() - Duration::from_secs(60),
            anticipation_miss_logged: None,
            notified_ready: 0,
            shared,
            rx,
            upd: Default::default(),
            remembered: Default::default(),
            web: Default::default(),
            mods: Default::default(),
            login: Default::default(),
            a11y_checked_ms: 0,
            a11y_busy: Default::default(),
            follow_override: None,
            art: Arc::new(Mutex::new(ArtQueue::default())),
            sign_in_asked: Default::default(),
            permission_asked: None,
            access_prepared: false,
            was_connected: false,
            web_tried: None,
            #[cfg(test)]
            told: Default::default(),
            updates: Arc::new(Mutex::new(crate::update::UpdateState {
                current: env!("CARGO_PKG_VERSION").into(),
                ..Default::default()
            })),
        }
    }

    fn lang(&self) -> String {
        self.settings.lang()
    }

    fn event(&mut self, kind: &str, data: Value) {
        log(&self.paths, kind, data.clone());
        self.events
            .push_back(json!({"at": now_ms(), "kind": kind, "data": data}));
        while self.events.len() > 60 {
            self.events.pop_front();
        }
    }

    /// Tell the user what Claude Bascule did. They may turn these notices off.
    fn notify(&self, title: &str, body: &str, open_app: bool) {
        if self.settings.notify {
            self.tell(title, body, open_app, false);
        }
    }

    /// Tell the user what only they can do (a sign-in, a permission, a session to resume): always,
    /// and until they close it. What waits for them would otherwise wait unseen.
    fn notify_you(&self, title: &str, body: &str, open_app: bool) {
        self.tell(title, body, open_app, true);
    }

    fn tell(&self, title: &str, body: &str, open_app: bool, for_you: bool) {
        let hide = |t: &str| {
            if self.settings.hide_emails {
                crate::config::mask_emails(t)
            } else {
                t.to_string()
            }
        };
        let notice = crate::platform::Notice {
            title: hide(title),
            body: hide(body),
            action: open_app.then(|| tr(&self.lang(), "open")),
            for_you,
        };
        // The tests look at what would be shown; nothing of theirs reaches a desktop.
        #[cfg(test)]
        self.told.borrow_mut().push(notice);
        #[cfg(not(test))]
        {
            let (paths, web) = (self.paths.clone(), self.web.clone());
            std::thread::spawn(move || {
                let minute = Duration::from_secs(60);
                deliver(&notice, &paths, &web, crate::platform::notify, minute)
            });
        }
    }

    /// An account as the user wants it shown (display name, email, or masked email).
    fn label(&self, name: &str) -> String {
        let email = self
            .list
            .by_name(name)
            .map(|a| a.email.clone())
            .unwrap_or_default();
        self.settings.label_for(name, &email)
    }

    fn active(&self) -> Option<String> {
        vault::active_account(&self.paths, &self.list).map(|a| a.name.clone())
    }

    fn can_auto(&self) -> bool {
        !self.observe_only && self.settings.auto_switch
    }

    // ---- commands, state ------------------------------------------------------------------

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Switch { to, follow, reply } => {
                self.follow_override = follow;
                let r = self.do_switch(&to, "manual", true);
                self.follow_override = None;
                // Who asked looks at the state as soon as it has the answer.
                self.publish();
                match (&r, self.held_switch.as_mut()) {
                    // Answered once Claude Code lets it go on (`held_switch_tick`).
                    (Err(e), Some(h)) if crate::claude_locks::busy(e) => {
                        h.follow = follow;
                        h.replies.push(reply);
                    }
                    _ => {
                        let _ = reply.send(r.map_err(|e| format!("{e:#}")));
                    }
                }
            }
            Cmd::Restate => {
                // Settings may have changed too: the state shown next has them.
                self.reload_settings();
                if let Ok(l) = AccountList::load(&self.paths.accounts_file()) {
                    self.list = l;
                }
                if let Ok(states) = vault::states(&self.paths, &self.list) {
                    for st in states {
                        // It cannot be read just now: what was known of it holds.
                        if let (Some(e), Some(v)) = (&st.error, self.accounts.get_mut(&st.name)) {
                            v.state.error = Some(e.clone());
                            continue;
                        }
                        let changed = self
                            .accounts
                            .get(&st.name)
                            .is_none_or(|v| v.state.place != st.place);
                        if changed {
                            // Read at the next turn rather than at the next regular read.
                            self.read_at.remove(&st.name);
                            self.retry_at.remove(&st.name);
                        }
                        let name = st.name.clone();
                        match self.accounts.get_mut(&name) {
                            Some(v) => {
                                if st.place == Where::SignedOut {
                                    v.usage = None;
                                }
                                v.state = st;
                            }
                            None => {
                                self.accounts.insert(
                                    name,
                                    AccountView {
                                        state: st,
                                        usage: None,
                                        usage_error: None,
                                    },
                                );
                            }
                        }
                    }
                }
                let names: Vec<&String> = self.list.accounts.iter().map(|a| &a.name).collect();
                self.accounts.retain(|k, _| names.contains(&k));
                self.publish();
            }
            Cmd::LimitReport {
                source,
                claim,
                resets_at_ms,
                request_at_ms,
                reply,
            } => {
                let r = self.limit_report(&source, claim, resets_at_ms, request_at_ms);
                let _ = reply.send(r.map_err(|e| format!("{e:#}")));
            }
            Cmd::ModLimit {
                session,
                claim,
                resets_at_ms,
                at_ms,
                reply,
            } => {
                // The same stop reported twice: no turn started since the last limit.
                let again = self
                    .mods
                    .lock()
                    .unwrap()
                    .sessions
                    .get(&session)
                    .is_some_and(|s| s.hit_limit());
                if again || self.handled_limits.get(&session) == Some(&at_ms) {
                    let _ = reply.send(Ok(json!({"switched": false, "reason": "duplicate"})));
                    return;
                }
                self.handled_limits.insert(session.clone(), at_ms);
                let known = {
                    let mut hub = self.mods.lock().unwrap();
                    hub.limit(&session, claim.clone(), resets_at_ms, at_ms);
                    hub.sessions.get(&session).cloned()
                };
                // A session the mod did not register (it started before the service): the
                // account is handled all the same; nothing to resume.
                let s = known.clone().unwrap_or_else(|| Session {
                    session: session.clone(),
                    last_turn: crate::claude_mod::LastTurn {
                        reason: Some("limit".into()),
                        limit_kind: claim,
                        resets_at_ms,
                        ended_at_ms: Some(at_ms),
                    },
                    ..Default::default()
                });
                if known.is_some() {
                    self.sessions.insert(session, s.clone());
                }
                let r = self.on_limit(&s);
                let _ = reply.send(Ok(r));
            }
            Cmd::Reread { reply } => {
                self.read_due(true);
                self.publish();
                let _ = reply.send(Ok(self.read_report()));
            }
            Cmd::Send {
                sessions,
                texts,
                reply,
            } => {
                // One may have left the list since the page was drawn: who asked is told.
                let (sent, unknown): (Vec<_>, Vec<_>) = sessions
                    .iter()
                    .partition(|s| self.resume.contains_key(s.as_str()));
                for s in &sent {
                    if let Some(e) = self.resume.get_mut(s.as_str()) {
                        if let Some(t) = texts.get(s.as_str()) {
                            e.text = Some(t.clone());
                        }
                        e.state = EntryState::Sending;
                        e.note = None;
                    }
                }
                self.process_resume();
                self.publish();
                let _ = reply.send(Ok(json!({"ok": true, "sent": sent, "unknown": unknown})));
            }
            Cmd::Add { sessions, reply } => {
                let now = now_ms();
                let mut added = vec![];
                for id in &sessions {
                    if let Some(s) = self.sessions.get(id).filter(|s| s.interactive).cloned() {
                        self.add_entry(&s, now);
                        if let Some(e) = self.resume.get_mut(id) {
                            e.state = EntryState::Ready;
                            e.blocked_at_ms = now;
                        }
                        added.push(id.clone());
                    }
                }
                self.publish();
                let _ = reply.send(Ok(json!({"added": added})));
            }
            Cmd::Dismiss { sessions, reply } => {
                for s in &sessions {
                    self.withdraw_resume(s);
                }
                self.publish();
                let _ = reply.send(Ok(json!({"ok": true})));
            }
            Cmd::AdoptLogin { account, reply } => {
                let r = self.adopt_login(&account);
                self.publish();
                let _ = reply.send(r.map_err(|e| format!("{e:#}")));
            }
            Cmd::Renew { account, reply } => {
                let r = self.renew_now(&account);
                self.publish();
                let _ = reply.send(r.map_err(|e| format!("{e:#}")));
            }
            Cmd::Update { version, reply } => {
                let r = self.update_asked(version);
                let _ = reply.send(r.map_err(|e| format!("{e:#}")));
            }
        }
    }

    fn reload_settings(&mut self) {
        let m = std::fs::metadata(self.paths.settings_file())
            .and_then(|m| m.modified())
            .ok();
        if m != self.settings_mtime {
            self.settings_mtime = m;
            match Settings::load(&self.paths.settings_file()) {
                Ok(s) => {
                    self.settings = s;
                    self.event("settings.reloaded", json!(self.settings));
                }
                Err(e) => self.event(
                    "error",
                    json!({"where": "settings", "error": format!("{e:#}")}),
                ),
            }
        }
        if let Ok(l) = AccountList::load(&self.paths.accounts_file()) {
            self.list = l;
        }
    }

    fn wait(&mut self) {
        if let Ok(cmd) = self.rx.recv_timeout(Duration::from_secs(1)) {
            self.handle(cmd);
        }
    }

    pub fn run(&mut self, stop: &dyn Fn() -> bool) -> anyhow::Result<()> {
        crate::store::private_dir(&self.paths.state)?;
        // Before anything looks at the accounts: a switch that was cut short is finished or undone.
        self.custody_tick();
        self.event("daemon.start", json!({"version": env!("CARGO_PKG_VERSION"), "observe_only": self.observe_only, "settings": self.settings}));
        self.recall();
        self.update_start();
        if let Some(why) = crate::proxy::current().unusable() {
            self.event("error", json!({"where": "proxy", "error": why}));
        }
        if !crate::platform::has_claude() {
            log(&self.paths, "claude.missing", json!({}));
        }
        // First run: the account Claude Code is signed in with becomes the first account.
        if self.list.accounts.is_empty() {
            if let Some(email) = self.paths.main.email() {
                if self.list.add(&email).is_ok()
                    && self.list.save(&self.paths.accounts_file()).is_ok()
                {
                    self.event("accounts.imported", json!({"email": email}));
                    self.custody_at = None;
                }
            }
        }
        self.web.lock().unwrap().cic_account = crate::web::load_cic(&self.paths);
        if !self.observe_only {
            self.mod_start();
        }
        // The app can show the accounts at once, before the first (possibly slow) quota reads.
        self.publish();
        while !stop() {
            self.reload_settings();
            self.update_tick();
            self.auto_update_tick();
            self.cic_tick();
            self.cic_reconcile();
            self.a11y_tick();
            self.take_web_notes();
            while let Ok(cmd) = self.rx.try_recv() {
                self.handle(cmd);
            }
            if !self.observe_only {
                self.custody_tick();
            }
            self.held_switch_tick();
            self.renew_drive();
            let _ = self.approve_moves(false);
            self.read_due(false);
            self.mod_tick();
            let now = now_ms();
            self.exhausted.retain(|_, e| e.until_ms + 120_000 > now);
            if let Some((name, at)) = self.waiting_return.clone() {
                if now >= at {
                    self.waiting_return = None;
                    self.read_account(&name);
                    if Some(&name) != self.active().as_ref() && self.can_auto() {
                        let _ = self.do_switch(&name, "return after reset", false);
                    }
                }
            }
            self.process_resume();
            let due: Vec<String> = self
                .rechecks
                .iter()
                .filter(|(t, _)| Instant::now() >= *t)
                .map(|(_, n)| n.clone())
                .collect();
            self.rechecks.retain(|(t, _)| Instant::now() < *t);
            for n in due {
                if let Ok(true) = vault::recheck_account(&self.paths, &self.list, &n) {
                    self.event("switch.account_rewritten", json!({"to": n}));
                }
                // A session that rewrote `.claude.json` from an older copy may have dropped them.
                let _ = self.approve_moves(true);
            }
            self.remember();
            self.publish();
            self.wait();
        }
        if self.upd.lived() < crate::update::PROVEN {
            crate::update::on_stop(&self.paths);
        }
        self.event("daemon.stop", json!({}));
        Ok(())
    }
}

pub fn app_running(paths: &Paths) -> bool {
    crate::window::running(paths)
}

/// Open the mini-app's window, or bring the one that runs forward. Whether either was possible.
pub fn launch_app(paths: &Paths) -> bool {
    crate::window::open(paths)
}

/// Show a notice (`show`), and open the window when it is clicked. The desktop may not be there yet
/// (the service starts before it at login): a notice that could not be shown is tried again every
/// minute (`pause`), for an hour when it waits for the user, a few minutes when it is only news. The
/// first failure is journaled, and what was shown too: nobody could tell later otherwise.
fn deliver(
    notice: &crate::platform::Notice,
    paths: &Paths,
    web: &Arc<Mutex<crate::web::WebHub>>,
    show: impl Fn(&crate::platform::Notice) -> anyhow::Result<bool>,
    pause: Duration,
) {
    static FAILED: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
    let last = || FAILED.lock().unwrap_or_else(|e| e.into_inner());
    for _ in 0..if notice.for_you { 60 } else { 5 } {
        match show(notice) {
            Ok(clicked) => {
                *last() = None;
                log(
                    paths,
                    "notified",
                    json!({"title": notice.title, "for_you": notice.for_you}),
                );
                if clicked {
                    launch_app(paths);
                }
                return;
            }
            Err(e) => {
                let e = format!("{e:#}");
                let new = last().as_deref() != Some(e.as_str());
                if new {
                    let note = json!({"error": e.clone(), "title": notice.title});
                    let mut hub = web.lock().unwrap();
                    hub.notes.push_back(("notify.failed".into(), note));
                    *last() = Some(e);
                }
                std::thread::sleep(pause);
            }
        }
    }
}

/// The service: control endpoint plus the daemon loop (used by `bascule daemon` and `bascule-daemon`).
pub fn run_service(
    paths: Paths,
    list: AccountList,
    settings: Settings,
    observe_only: bool,
) -> anyhow::Result<()> {
    crate::store::private_dir(&paths.state)?;
    if crate::control::is_running(&paths) {
        anyhow::bail!("the Claude Bascule service already runs");
    }
    let shared = Arc::new(Mutex::new(json!({})));
    let (tx, rx) = std::sync::mpsc::channel();
    let daemon = Daemon::new(
        paths.clone(),
        list,
        settings,
        observe_only,
        shared.clone(),
        rx,
    );
    crate::control::serve(
        paths,
        shared,
        tx,
        daemon.updates.clone(),
        daemon.web.clone(),
        daemon.mods.clone(),
        daemon.login.clone(),
    )?;
    let mut daemon = daemon;
    daemon.run(&|| false)
}

#[cfg(test)]
mod tests;
