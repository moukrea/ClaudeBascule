//! Phase 4, the daemon: observes (phase 1), decides (engine) and acts — anticipated switch,
//! switch on limit with a collection window, scheduled return, resume of blocked sessions.
//! It serves its state and takes commands through `control` (the mini-app's socket).

mod accounts;
mod artifacts;
mod browser;
mod custody;
mod limits;
mod memory;
mod mods;
mod renewal;
mod resume;
pub(crate) mod strings;
mod updates;
mod view;

pub use crate::resume::{Entry, EntryState};

use self::artifacts::ArtQueue;
use self::strings::tr;
pub use self::updates::update_words;
use crate::claude_mod::{LastTurn, ModHub, Session};
use crate::config::{AccountList, Settings};
use crate::engine::ExhaustedMap;
use crate::observe::{log, now_ms, AccountView};
use crate::paths::Paths;
use crate::vault::{self, Where};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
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
    /// the session saw (`five_hour`, `seven_day`), `at_ms` when the turn stopped. The control
    /// endpoint answers the mod itself when this takes too long (`control::take_limit`).
    ModLimit {
        session: String,
        /// A subagent met it: the session itself goes on.
        agent: bool,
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
    /// The stop of each session handled last (`take_stop`), and the sessions of older mods whose
    /// transcript was read as they came.
    handled_limits: HashMap<String, i64>,
    looked_at: HashSet<String>,
    /// Last known plan tier per account.
    tiers: HashMap<String, String>,
    /// Model each conversation last answered with (from its transcript): (file mtime, model id).
    models: HashMap<String, (std::time::SystemTime, String)>,
    anticipation_idle_logged: Option<Instant>,
    /// The sessions to resume (`crate::resume`), and the list as last written to disk.
    resume: BTreeMap<String, Entry>,
    resume_saved: Value,
    /// When the sessions were last looked at (`mod_tick`): a gap is a sleep.
    ticked_ms: i64,
    waiting_return: Option<(String, i64)>,
    events: VecDeque<Value>,
    /// When the sessions' models were last read from their transcripts.
    models_read: Instant,
    anticipation_miss_logged: Option<Instant>,
    shared: Arc<Mutex<Value>>,
    rx: Receiver<Cmd>,
    /// Latest release check, shared with the control endpoint (`update.check`).
    pub updates: Arc<Mutex<crate::update::UpdateState>>,
    /// claude.ai in the browser (the Connector extension), shared with the control endpoint.
    pub web: Arc<Mutex<crate::web::WebHub>>,
    /// The Claude Code mod's sessions and status, shared with the control endpoint.
    pub mods: Arc<Mutex<ModHub>>,
    /// When the mod was last looked at (`mods.rs`), and with which `claude`.
    mod_looked: Option<(i64, Option<(PathBuf, SystemTime)>)>,
    claude_checked: Option<Instant>,
    /// « Resume without asking » was turned on, and the person does not know yet.
    say_auto_send: bool,
    /// The moment the last request to a session is named after.
    last_asked: i64,
    #[cfg(test)]
    told: std::cell::RefCell<Vec<(String, String)>>,
    /// The mod's code each open session was last asked to load, and when.
    mod_asked: HashMap<String, (String, i64)>,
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
        // The sessions that waited when the service last stopped, and the account it had left.
        let resume = if observe_only {
            BTreeMap::new()
        } else {
            crate::resume::load(&paths, now_ms())
        };
        let last_switch = last_switch(&paths);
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
            last_switch,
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
            looked_at: HashSet::new(),
            tiers: HashMap::new(),
            models: HashMap::new(),
            anticipation_idle_logged: None,
            resume_saved: crate::resume::to_disk(&resume),
            ticked_ms: 0,
            resume,
            waiting_return: None,
            events: VecDeque::new(),
            models_read: Instant::now() - Duration::from_secs(60),
            anticipation_miss_logged: None,
            shared,
            rx,
            upd: Default::default(),
            remembered: Default::default(),
            web: Default::default(),
            mods: Default::default(),
            mod_looked: None,
            claude_checked: None,
            say_auto_send: false,
            last_asked: 0,
            #[cfg(test)]
            told: Default::default(),
            mod_asked: HashMap::new(),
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
        self.show_event(kind, data);
    }

    /// An event of a session. The journal's file names it by its id: its title is the first line
    /// of what the person typed, which only the window shows, with its folder.
    fn session_event(&mut self, kind: &str, session: &str, mut data: Value) {
        data["session"] = json!(session);
        log(&self.paths, kind, data.clone());
        let listed = self.resume.values().find(|e| e.session == session);
        let listed = listed.map(|e| (e.title.clone(), e.cwd.clone()));
        let open = || {
            let s = self.sessions.get(session)?;
            Some((s.title.clone(), s.cwd.clone()))
        };
        if let Some((title, cwd)) = listed.or_else(open) {
            data["title"] = json!(title);
            data["cwd"] = json!(cwd);
        }
        self.show_event(kind, data);
    }

    /// The window's log keeps the last events.
    fn show_event(&mut self, kind: &str, data: Value) {
        self.events
            .push_back(json!({"at": now_ms(), "kind": kind, "data": data}));
        while self.events.len() > 60 {
            self.events.pop_front();
        }
    }

    fn notify(&self, title: &str, body: &str, open_app: bool) {
        #[cfg(test)]
        self.told.borrow_mut().push((title.into(), body.into()));
        if !self.settings.notify {
            return;
        }
        let (title, body) = (title.to_string(), body.to_string());
        let open_label = tr(&self.lang(), "open");
        let paths = self.paths.clone();
        std::thread::spawn(move || {
            if crate::platform::notify(&title, &body, open_app.then_some(open_label.as_str())) {
                launch_app(&paths);
            }
        });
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
                agent,
                claim,
                resets_at_ms,
                at_ms,
                reply,
            } => {
                let by = LastTurn::limit(claim, resets_at_ms, at_ms);
                let _ = reply.send(Ok(self.mod_limit(&session, by, agent)));
            }
            Cmd::Reread { reply } => {
                self.read_due(true);
                let _ = reply.send(Ok(json!({"ok": true})));
            }
            Cmd::Send {
                sessions,
                texts,
                reply,
            } => {
                let (sent, unknown): (Vec<_>, Vec<_>) = sessions
                    .into_iter()
                    .partition(|s| self.send_now(s, texts.get(s).cloned()));
                self.process_resume();
                let _ = reply.send(Ok(json!({"ok": true, "sent": sent, "unknown": unknown})));
            }
            Cmd::Add { sessions, reply } => {
                let mut added = vec![];
                for id in &sessions {
                    if self.offer_by_hand(id) {
                        added.push(id.clone());
                    }
                }
                self.save_resume();
                let _ = reply.send(Ok(json!({"added": added})));
            }
            Cmd::Dismiss { sessions, reply } => {
                let (gone, unknown): (Vec<_>, Vec<_>) =
                    sessions.into_iter().partition(|s| self.dismiss_resume(s));
                self.save_resume();
                let answer = json!({"ok": true, "dismissed": gone, "unknown": unknown});
                let _ = reply.send(Ok(answer));
            }
            Cmd::AdoptLogin { account, reply } => {
                let r = self.adopt_login(&account);
                let _ = reply.send(r.map_err(|e| format!("{e:#}")));
            }
            Cmd::Renew { account, reply } => {
                let r = self.renew_now(&account);
                let _ = reply.send(r.map_err(|e| format!("{e:#}")));
            }
            Cmd::Update { version, reply } => {
                let r = self.update_asked(version);
                let _ = reply.send(r.map_err(|e| format!("{e:#}")));
            }
        }
    }

    /// « Resume without asking » is on unless the person turned it off. A settings file written by
    /// a version up to 0.18.1 holds every setting, this one off with nobody having chosen it: it
    /// is turned on once, and said once the mod is there to do it (`mod_is_there`).
    fn resume_by_default(&mut self) {
        if self.observe_only || self.settings.auto_send || self.settings.auto_send_chosen {
            return;
        }
        self.settings.auto_send = true;
        if self.settings.save(&self.paths.settings_file()).is_ok() {
            self.event("settings.auto_send", json!({"auto_send": true}));
            self.say_auto_send = true;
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
        if !self.resume.is_empty() {
            let ids: Vec<String> = self.resume.keys().cloned().collect();
            self.event("resume.restored", json!({"sessions": ids}));
        }
        self.look_after_mod();
        self.resume_by_default();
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
            self.look_after_mod();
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

/// The last switch, from the journal: what a session stopped before it is the previous account's
/// limit, also for a service that just started.
fn last_switch(paths: &Paths) -> Option<SwitchInfo> {
    let e = crate::observe::last_event(paths, &["switch"])?;
    let at = chrono::DateTime::parse_from_rfc3339(e["at"].as_str()?).ok()?;
    let d = &e["data"];
    Some(SwitchInfo {
        at_ms: at.timestamp_millis(),
        from: d["from"].as_str().map(str::to_string),
        to: d["to"].as_str()?.to_string(),
        reason: d["reason"].as_str().unwrap_or("").to_string(),
        manual: d["manual"] == true,
    })
}

/// The mini-app writes its pid here while it runs.
pub fn app_running(paths: &Paths) -> bool {
    std::fs::read_to_string(paths.state.join("app.pid"))
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .map(crate::platform::pid_alive)
        .unwrap_or(false)
}

/// Start the mini-app on its own, unless it already runs.
pub fn launch_app(paths: &Paths) {
    if !app_running(paths) {
        crate::platform::launch_app();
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
