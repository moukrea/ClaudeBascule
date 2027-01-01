//! Phase 4, the daemon: observes (phase 1), decides (engine) and acts — anticipated switch,
//! switch on limit with a collection window, scheduled return, resume of blocked sessions.
//! It serves its state and takes commands through `control` (the mini-app's socket).

mod accounts;
mod artifacts;
mod auth;
mod browser;
mod custody;
mod cuts;
mod imports;
mod limits;
mod memory;
mod mods;
mod notices;
mod plans;
mod questions;
mod reach;
mod reads;
mod renewal;
mod resets;
mod resume;
mod rules;
mod signin;
mod sitting;
mod steps;
pub(crate) mod strings;
mod turns;
mod unseen;
mod updates;
mod view;

pub use crate::resume::{Entry, EntryState};

use self::artifacts::Pages;
use self::strings::tr;
pub use self::updates::update_words;
use crate::alive;
use crate::claude_mod::{LastTurn, ModHub, Session};
use crate::config::{AccountList, Settings};
use crate::engine::ExhaustedMap;
use crate::kept::{self, Stamp};
use crate::observe::{log, log_within, now_ms, AccountView};
use crate::paths::Paths;
use crate::sync::Mutex;
use crate::vault::{self, Where};
use serde::Serialize;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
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
    /// The Claude Code mod saw a usage limit stop a session's turn: what it says of it
    /// (`claude_mod::limit_of`). The control endpoint answers the mod itself when this takes too long
    /// (`control::take_limit`).
    ModLimit {
        session: String,
        /// A subagent met it: the session itself goes on.
        agent: bool,
        by: LastTurn,
        reply: Reply,
    },
    /// A request of a session was refused in the middle of a turn: answered once it is known whether it can
    /// be made again (`steps.rs`).
    ModStep {
        session: String,
        step: crate::claude_mod::Step,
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
    /// A sign-in finished in the account's sign-in folder: it takes the account's place (Claude
    /// Code's for the active one) once it has worked.
    AdoptLogin {
        account: String,
        reply: Reply,
    },
    /// The user asks to sign accounts in again: `account` first (the card they clicked), then those
    /// that end soon unless `only`; `by`: where they asked. One window opens for all of them
    /// (`sitting.rs`), else they sign in by hand.
    Renew {
        account: Option<String>,
        only: bool,
        by: String,
        reply: Reply,
    },
    /// The user asked something of the browser: it is looked at now.
    Follow,
    /// The user asks for Claude in Chrome on an account.
    MoveCic {
        to: String,
        reply: Reply,
    },
    /// The user goes on without the account whose turn it is.
    SkipSignIn {
        reply: Reply,
    },
    /// Publish now what the active account lacks of the open sessions' pages, by hand.
    Pages {
        reply: Reply,
    },
    /// An import put sign-ins in place for these accounts, with the quotas read on the way. The
    /// account Claude Code uses then is `active` in the answer.
    Imported {
        names: Vec<String>,
        usages: BTreeMap<String, crate::usage::Usage>,
        reply: Reply,
    },
    /// The person uses a reset Anthropic offers an account: the one named (its id), or the first that
    /// serves there; `by`: `person` (the window, the command line), or `notice`.
    UseReset {
        account: String,
        grant: Option<String>,
        by: String,
        reply: Reply,
    },
    /// The « Update » button: install that version (the latest when none is named).
    Update {
        version: Option<String>,
        reply: Reply,
    },
    /// The user clicked « Restart Chrome » (`reach.rs`); `run`: the run of it the question was about.
    RestartBrowser {
        run: Option<String>,
        reply: Reply,
    },
    /// Accounts or their sign-ins changed on disk (an import, an account added or removed):
    /// show where each one stands now, and read the ones that changed at once.
    Restate,
    /// What a person asked and waits for: not carried out once they gave up (`Wish`).
    Asked(Box<Cmd>, Arc<Wish>),
    /// Nothing to do but look at the time: the service was asked to end (`stop`).
    Wake,
}

impl Cmd {
    /// Its name, for the journal and for `state` while the loop is at it.
    fn what(&self) -> &'static str {
        match self {
            Cmd::Switch { .. } => "switch",
            Cmd::Reread { .. } => "reread",
            Cmd::LimitReport { .. } => "limit report",
            Cmd::ModLimit { .. } => "session limit",
            Cmd::ModStep { .. } => "a refused request",
            Cmd::Send { .. } => "resume",
            Cmd::Dismiss { .. } => "dismiss",
            Cmd::Add { .. } => "resume list",
            Cmd::AdoptLogin { .. } => "new sign-in",
            Cmd::Renew { .. } | Cmd::SkipSignIn { .. } => "sign-in",
            Cmd::UseReset { .. } => "reset",
            Cmd::Update { .. } => "update",
            Cmd::Restate => "accounts",
            Cmd::Pages { .. } => "pages",
            Cmd::Imported { .. } => "an import",
            Cmd::Follow | Cmd::MoveCic { .. } | Cmd::RestartBrowser { .. } => "browser",
            Cmd::Asked(cmd, _) => cmd.what(),
            Cmd::Wake => "wake",
        }
    }
}

/// Whether what a person asked is still wanted: the loop takes it, or who asked gives it up,
/// whichever comes first. The one who comes second knows it.
#[derive(Default)]
pub struct Wish(AtomicU8);

impl Wish {
    fn settle(&self, to: u8) -> bool {
        let (now, all) = (0, Ordering::SeqCst);
        self.0.compare_exchange(now, to, all, all).is_ok()
    }

    pub fn take(&self) -> bool {
        self.settle(1)
    }

    pub fn give_up(&self) -> bool {
        self.settle(2)
    }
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
    /// The settings file as last read.
    settings_seen: Option<Stamp>,
    /// The account list as last read.
    list_seen: Option<Stamp>,
    /// The settings and the account list, when they are gone or empty: since when (`kept::gone`).
    settings_gone: Option<Instant>,
    list_gone: Option<Instant>,
    /// What `snapshot.json` holds, but for the time, and when it was written (`save_snapshot`).
    saved: RefCell<Option<(Instant, Value)>>,
    /// The loop: the steps that panicked, the clock, systemd's watchdog as last fed.
    failing: turns::Failing,
    clock: turns::Clock,
    fed: Option<Instant>,
    /// macOS: the keychain is locked, and that was said.
    keychain_said: bool,
    /// The quota reads under way.
    reader: reads::Reader,
    /// When a sign-in last changed place: what a read that began before says of it is of before.
    switched_at: Option<Instant>,
    observe_only: bool,
    accounts: BTreeMap<String, AccountView>,
    read_at: HashMap<String, Instant>,
    /// Usage API answered 429: no read before this instant (`read_held`).
    backoff: HashMap<String, Instant>,
    /// Network failures in a row per account, and when to try again.
    failures: HashMap<String, u32>,
    retry_at: HashMap<String, Instant>,
    exhausted: ExhaustedMap,
    /// The accounts whose plan Claude Code cannot use, and what their profiles say of it (`plans.rs`).
    plans: plans::Plans,
    plan_looks: plans::Looks,
    steps: Vec<steps::Held>,
    /// The account last read for one of them, and when; how many of these reads found nothing in a row.
    steps_looked: Option<(String, Instant, i64)>,
    steps_vain: u32,
    /// The offered resets being used (`resets.rs`).
    claims: resets::Claims,
    /// What the rules keep between two looks, what was told already, and the sessions the mod does
    /// not see.
    rules: rules::Rules,
    said: notices::Said,
    unseen: unseen::Unseen,
    auth: auth::Auth,
    last_switch: Option<SwitchInfo>,
    rechecks: Vec<(Instant, String)>,
    /// When the sign-ins an import left aside were last looked for.
    imports_at: Option<Instant>,
    /// A switch Claude Code holds up for a moment (`custody.rs`).
    held_switch: Option<custody::HeldSwitch>,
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
    /// The turns the API failed (`cuts.rs`).
    cuts: cuts::Cuts,
    /// Last known plan tier per account.
    tiers: HashMap<String, String>,
    /// Model each conversation last answered with (from its transcript): (file mtime, model id).
    models: HashMap<String, (std::time::SystemTime, String)>,
    /// Each conversation's transcript, once found.
    transcripts: HashMap<String, std::path::PathBuf>,
    /// The sessions to resume (`crate::resume`), and the list as last written to disk.
    resume: BTreeMap<String, Entry>,
    resume_saved: Value,
    /// When the sessions were last looked at (`mod_tick`): a gap is a sleep.
    ticked_ms: i64,
    waiting_return: Option<(String, i64)>,
    events: VecDeque<Value>,
    /// When the sessions' models were last read from their transcripts.
    models_read: Option<Instant>,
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
    /// The mod's code each open session was last asked to load, and when.
    mod_asked: HashMap<String, (String, i64)>,
    /// The open sessions' pages to publish again after a switch, one run at a time.
    pages: Pages,
    /// The service's own updates (`updates.rs`).
    upd: updates::Updates,
    /// What a restart must not forget, as last written to disk (`memory.rs`).
    remembered: memory::Memory,
    /// The sign-in under way, shared with the control endpoint: no update stops it.
    pub login: Arc<Mutex<Option<crate::login::Login>>>,
    /// The looks at how the browser can be reached (`reach.rs`), in the background.
    reach: Arc<Mutex<reach::Reach>>,
    reach_at: Option<Instant>,
    /// The browser the last look was about.
    reach_pid: Option<u32>,
    reach_busy: Arc<std::sync::atomic::AtomicBool>,
    /// What the user was asked to do so that the browser can be reached, in the state folder.
    reach_kept: reach::Kept,
    /// What is missing, and since when; looked at more often until then (a browser started again).
    reach_since: Option<(String, i64)>,
    reach_soon: Option<Instant>,
    follow_override: Option<(bool, bool)>,
    /// macOS: the version the user was asked to give the Accessibility permission to (once each:
    /// macOS ties it to the program, and each version is another one).
    permission_asked: Option<String>,
    /// The Connector was connected at the last look (a new connection is a chance to move).
    was_connected: bool,
    /// Windows: Claude Code keeps its sign-in in the Credential Manager, as last looked at: nothing
    /// is switched any more (`credman.rs`).
    credman: Option<crate::credman::Credman>,
    /// The account of Claude Code's the use of Claude in Chrome was last looked for, and when (`look_for_use`).
    use_looked: Option<(String, i64)>,
    /// What the renewals keep in the state folder (`renew::Kept`), and as it was last written.
    kept: crate::renew::Kept,
    kept_written: crate::renew::Kept,
    /// New sign-ins on their way to their place (`signin.rs`): those that could not take it yet, those
    /// being checked with who waits for them, and what came of the checks.
    signins: BTreeMap<String, signin::Kept>,
    proving: BTreeMap<String, signin::Waiter>,
    proofs: Arc<Mutex<Vec<signin::Proved>>>,
    /// The user signs accounts in to claude.ai, one after the other (`sitting.rs`); the browser being
    /// opened for it, and how that went.
    sitting: Option<sitting::Sitting>,
    opening: Option<sitting::Opening>,
    opened: Arc<Mutex<Option<Result<(), crate::opener::Not>>>>,
    /// Where each account's sign-in stands, as the last turn worked it out.
    stood: BTreeMap<String, renewal::Stood>,
    /// Whether somebody is at the computer, when it was last looked at, in the background.
    here: Arc<Mutex<Option<(i64, bool)>>>,
    here_busy: Arc<std::sync::atomic::AtomicBool>,
    /// Since when a question waits for somebody to be there.
    ask_since: Option<i64>,
    /// The Connector was connected at the renewals' last turn.
    renew_linked: bool,
    /// Why each renewal that needs nobody waits, as last journaled.
    hold_said: BTreeMap<String, String>,
    /// Accounts whose renewal ended in another organization: named in the next one's address.
    name_org: std::collections::HashSet<String>,
    /// New sign-ins Anthropic refused, in a row, by account.
    refused: BTreeMap<String, u32>,
    look_minute: i64,
    keep_error: Option<String>,
    /// Why nothing can be saved on this computer (`cannot_save`), and when that was last looked at.
    obstacle: Option<vault::Obstacle>,
    obstacle_at: Instant,
    /// The folder of Claude Code's the last run worked in, when it is another one: the mod leaves it.
    former: Option<Paths>,
    /// The questions that may be on the screen.
    questions: Arc<Mutex<Vec<questions::Put>>>,
    started_ms: i64,
    /// Nothing is asked of the user this long after the start: the browser may be connecting.
    quiet_start_ms: i64,
    hands: Hands,
    /// What the user was told, for the tests.
    #[cfg(test)]
    told: std::cell::RefCell<Vec<crate::platform::Notice>>,
}

type HereFn = dyn Fn() -> bool + Send + Sync;
type OpenFn = dyn Fn(&Paths) -> Result<(), crate::opener::Not> + Send + Sync;
type ProveFn = dyn Fn(&crate::store::Slot, bool) -> crate::login::Proof + Send + Sync;
type RestartFn = dyn Fn(&Paths, Option<u32>) -> Result<(), crate::opener::Not> + Send + Sync;
type RunFn = dyn Fn(Box<dyn FnOnce() + Send>) + Send + Sync;
type ClaimFn =
    dyn Fn(&Paths, &AccountList, &crate::resets::Claim) -> crate::resets::Said + Send + Sync;

/// What the renewals ask of the system and of Anthropic, replaced in tests.
#[derive(Clone)]
struct Hands {
    here: Arc<HereFn>,
    open: Arc<OpenFn>,
    restart: Arc<RestartFn>,
    prove: Arc<ProveFn>,
    /// Asks Anthropic to use an offered reset.
    claim: Arc<ClaimFn>,
    /// The program that signs in.
    program: crate::login::Program,
    /// How what takes its time is run: beside the service's loop; in it, in tests.
    run: Arc<RunFn>,
    /// What a move of Claude in Chrome asks of the browser.
    moves: crate::web::moves::Hands,
}

impl Default for Hands {
    fn default() -> Self {
        Hands {
            here: Arc::new(crate::presence::here),
            open: Arc::new(crate::opener::open),
            restart: Arc::new(crate::opener::restart),
            prove: Arc::new(crate::login::prove),
            claim: Arc::new(crate::resets::send),
            program: Default::default(),
            run: Arc::new(|work| {
                let _ = alive::spawn("request", work);
            }),
            moves: Default::default(),
        }
    }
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
        // What an earlier run left: where claude.ai goes back, what the user was asked.
        let kept = crate::renew::Kept::load(&paths);
        let claims = if observe_only {
            Default::default()
        } else {
            resets::Claims::load(&paths)
        };
        let web: Arc<Mutex<crate::web::WebHub>> = Default::default();
        {
            let mut hub = web.lock().unwrap();
            hub.renew_back = kept.back.clone();
            hub.owed = kept.owed.clone();
            hub.restore_first = kept.back.is_some();
            hub.cic = crate::cic::Kept::load(&paths);
        }
        Daemon {
            kept_written: kept.clone(),
            reach_kept: reach::Kept::load(&paths),
            kept,
            signins: BTreeMap::new(),
            proving: BTreeMap::new(),
            proofs: Default::default(),
            sitting: None,
            opening: None,
            opened: Default::default(),
            stood: BTreeMap::new(),
            here: Default::default(),
            here_busy: Default::default(),
            ask_since: None,
            renew_linked: false,
            hold_said: BTreeMap::new(),
            name_org: Default::default(),
            refused: BTreeMap::new(),
            look_minute: 0,
            keep_error: None,
            obstacle: None,
            obstacle_at: Instant::now(),
            former: None,
            questions: Default::default(),
            started_ms: now_ms(),
            quiet_start_ms: 3 * 60_000,
            hands: Hands::default(),
            pages: Pages::new(&paths),
            settings_seen: Some(kept::stamp(&paths.settings_file())),
            paths,
            list,
            settings,
            list_seen: None,
            settings_gone: None,
            list_gone: None,
            saved: Default::default(),
            failing: Default::default(),
            clock: turns::Clock::new(now_ms()),
            fed: None,
            keychain_said: false,
            reader: Default::default(),
            switched_at: None,
            observe_only,
            accounts: BTreeMap::new(),
            read_at: HashMap::new(),
            backoff: HashMap::new(),
            failures: HashMap::new(),
            retry_at: HashMap::new(),
            exhausted: ExhaustedMap::new(),
            plans: plans::Plans::new(),
            plan_looks: Default::default(),
            steps: vec![],
            steps_looked: None,
            steps_vain: 0,
            claims,
            rules: Default::default(),
            said: Default::default(),
            unseen: Default::default(),
            auth: Default::default(),
            last_switch,
            rechecks: vec![],
            held_switch: None,
            imports_at: None,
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
            cuts: Default::default(),
            tiers: HashMap::new(),
            models: HashMap::new(),
            transcripts: HashMap::new(),
            resume_saved: crate::resume::to_disk(&resume),
            ticked_ms: 0,
            resume,
            waiting_return: None,
            events: VecDeque::new(),
            models_read: None,
            shared,
            rx,
            upd: Default::default(),
            remembered: Default::default(),
            web,
            mods: Default::default(),
            mod_looked: None,
            claude_checked: None,
            say_auto_send: false,
            last_asked: 0,
            mod_asked: HashMap::new(),
            login: Default::default(),
            reach: Default::default(),
            reach_at: None,
            reach_pid: None,
            reach_since: None,
            reach_soon: None,
            reach_busy: Default::default(),
            follow_override: None,
            permission_asked: None,
            was_connected: false,
            credman: None,
            use_looked: None,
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
            let _ = alive::spawn("notification", move || {
                let minute = Duration::from_secs(60);
                deliver(&notice, &paths, &web, crate::platform::notify, minute)
            });
        }
    }

    /// Put the question with its button (`question.rs`); where notifications take no click, without.
    fn put_question(&self, q: crate::question::Question) {
        self.replaces(&q.asks);
        #[cfg(test)]
        {
            self.told.borrow_mut().push(q.notice());
            let file = self.paths.state.join("question-0.json");
            let asks = Some(q.asks);
            let open = crate::question::Open { file, asks };
            self.questions.lock().unwrap().push(open.into());
        }
        #[cfg(not(test))]
        {
            let (paths, web) = (self.paths.clone(), self.web.clone());
            let questions = self.questions.clone();
            let _ = alive::spawn("question", move || match crate::question::put(&paths, &q) {
                Ok(()) => questions::look(&paths, &questions),
                Err(_) => {
                    let mut notice = q.notice();
                    notice.action = None;
                    let minute = Duration::from_secs(60);
                    deliver(&notice, &paths, &web, crate::platform::notify, minute)
                }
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
        let can = !self.observe_only && self.credman.is_none() && self.obstacle.is_none();
        can && self.settings.auto_switch
    }

    // ---- commands, state ------------------------------------------------------------------

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Switch { to, follow, reply } => {
                self.follow_override = follow;
                let r = self.take(
                    &to,
                    &notices::Why::Manual,
                    true,
                    crate::engine::Trust::Fresh,
                );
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
            Cmd::Asked(cmd, wish) => {
                if wish.take() {
                    self.handle(*cmd);
                } else {
                    self.event("request.dropped", json!({"what": cmd.what()}));
                }
            }
            Cmd::Wake => {}
            Cmd::Restate => {
                // Settings may have changed too: the state shown next has them.
                self.reload_settings();
                self.sessions_restored();
                self.restate();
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
                by,
                reply,
            } => {
                let _ = reply.send(Ok(self.mod_limit(&session, by, agent)));
            }
            Cmd::ModStep {
                session,
                step,
                reply,
            } => self.step_refused(&session, step, reply),
            // Answered once they are read (`take_reads`).
            Cmd::Reread { reply } => {
                let names = self.read_due(true);
                self.reader.rereads.push((reply, names));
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
                self.save_resume();
                self.publish();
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
                self.publish();
                let _ = reply.send(Ok(json!({"added": added})));
            }
            Cmd::Dismiss { sessions, reply } => {
                let (gone, unknown): (Vec<_>, Vec<_>) =
                    sessions.into_iter().partition(|s| self.dismiss_resume(s));
                self.save_resume();
                self.publish();
                let answer = json!({"ok": true, "dismissed": gone, "unknown": unknown});
                let _ = reply.send(Ok(answer));
            }
            Cmd::AdoptLogin { account, reply } => {
                self.take_in(&account, signin::Then::Nothing, Some(reply));
            }
            Cmd::Imported {
                names,
                usages,
                reply,
            } => {
                let active = self.imported(&names, usages);
                let _ = reply.send(Ok(json!({"active": active})));
            }
            Cmd::Pages { reply } => {
                let r = match self.active() {
                    Some(to) => {
                        self.pages_owed(None, &to, true);
                        Ok(json!({"to": to}))
                    }
                    None => Err("no active account".into()),
                };
                let _ = reply.send(r);
            }
            Cmd::Renew {
                account,
                only,
                by,
                reply,
            } => self.sit(account.as_deref(), only, &by, Some(reply), now_ms()),
            Cmd::Follow => self.cic_reconcile(),
            Cmd::MoveCic { to, reply } => {
                let r = self.move_cic(&to);
                let _ = reply.send(r.map_err(|e| format!("{e:#}")));
            }
            Cmd::RestartBrowser { run, reply } => {
                let _ = reply.send(self.restart_browser(run.as_deref()));
            }
            Cmd::SkipSignIn { reply } => {
                let skip = json!({"type": "renew_skip"});
                self.web.lock().unwrap().queue.push_front(skip);
                let _ = reply.send(Ok(json!({"ok": self.sitting.is_some()})));
            }
            Cmd::UseReset {
                account,
                grant,
                by,
                reply,
            } => {
                let r = self.use_reset(&account, grant.as_deref(), &by);
                self.publish();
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
    pub(super) fn resume_by_default(&mut self) {
        let file = self.paths.settings_file();
        if self.observe_only || self.settings.auto_send || self.settings.auto_send_chosen {
            return;
        }
        // One that cannot be read may say otherwise, and is not written over.
        if Settings::load(&file).is_err() {
            return;
        }
        let _one = crate::config::editing();
        self.settings.auto_send = true;
        if self.settings.save(&file).is_ok() {
            self.event("settings.auto_send", json!({"auto_send": true}));
            self.say_auto_send = true;
        }
    }

    /// Where each listed account stands now, from the disk; the ones that moved are read at the
    /// next turn rather than at their next regular read.
    fn restate(&mut self) {
        self.switched_at = Some(Instant::now());
        self.load_accounts();
        if let Ok(states) = vault::states(&self.paths, &self.list) {
            for st in states {
                // It cannot be read just now: what was known of it holds, but nothing goes to it
                // meanwhile.
                if let (Some(e), Some(v)) = (&st.error, self.accounts.get_mut(&st.name)) {
                    v.state.error = Some(e.clone());
                    continue;
                }
                let before = self.accounts.get(&st.name).map(|v| v.state.place.clone());
                self.place_changed(&st.name, before, &st.place);
                if st.place != Where::SignedOut {
                    self.kept.replaced.remove(&st.name);
                }
                let name = st.name.clone();
                match self.accounts.get_mut(&name) {
                    Some(v) => {
                        if st.place == Where::SignedOut || st.credential_manager.is_some() {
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
        // Nothing of a removed account is kept for another of the same name.
        let names: Vec<String> = self.list.accounts.iter().map(|a| a.name.clone()).collect();
        self.accounts.retain(|k, _| names.contains(k));
        self.exhausted.retain(|k, _| names.contains(k));
        self.plans.retain(|k, _| names.contains(k));
        self.backoff.retain(|k, _| names.contains(k));
        self.reader.forget(&names);
        self.look_for_a_new_sign_in();
    }

    /// The account list, read again when its file changed. One that is gone or cannot be read is
    /// made again (`kept::accounts`), and said.
    fn load_accounts(&mut self) {
        let file = self.paths.accounts_file();
        let stamp = kept::stamp(&file);
        if self.list_seen.as_ref() == Some(&stamp) {
            return;
        }
        let some = !self.list.accounts.is_empty();
        if left_alone(&file, &mut self.list_gone, some) {
            return;
        }
        let found = {
            let _one = crate::config::editing();
            let found = kept::accounts(&self.paths, &self.list);
            self.list_seen = Some(kept::stamp(&file));
            found
        };
        self.list = found.value;
        if let Some(wrong) = found.wrong {
            self.accounts_rebuilt(&wrong);
        }
    }

    fn accounts_rebuilt(&mut self, wrong: &str) {
        let n = self.list.accounts.len();
        self.event("accounts.rebuilt", json!({"file": wrong, "accounts": n}));
        let lang = self.lang();
        let body = tr(&lang, "accounts_rebuilt").replace("{n}", &n.to_string());
        self.notify("Claude Bascule", &body, true);
    }

    fn reload_settings(&mut self) {
        let file = self.paths.settings_file();
        let stamp = kept::stamp(&file);
        let changed = self.settings_seen.as_ref() != Some(&stamp);
        if changed && !left_alone(&file, &mut self.settings_gone, true) {
            let found = kept::settings(&self.paths, Some(&self.settings));
            self.settings_seen = Some(stamp);
            let folder = std::mem::take(&mut self.settings.claude_config_dir);
            self.settings = found.value;
            // All that is known here is of the folder it leaves: the service starts again in the other.
            if folder != self.settings.claude_config_dir && crate::stop::listens() {
                crate::stop::ask(1);
            }
            // A new order, new thresholds, the automatic switch turned on: they count now.
            self.rules.look_again = true;
            match found.wrong {
                None => self.event("settings.reloaded", json!(self.settings)),
                Some(wrong) => self.settings_unreadable(&wrong),
            }
        }
        self.load_accounts();
    }

    /// The settings file cannot be read: the settings stay as they were, and the person is told where
    /// it stops. One that was lost is written again, with every value: nothing to do about it.
    fn settings_unreadable(&mut self, wrong: &str) {
        if wrong == kept::LOST {
            let file = self.paths.settings_file();
            let _one = crate::config::editing();
            // Somebody wrote it meanwhile: read at the next look.
            if kept::gone(&file) && self.settings.save(&file).is_ok() {
                self.settings_seen = Some(kept::stamp(&file));
                self.event("settings.rebuilt", json!(self.settings));
            } else {
                self.settings_seen = None;
            }
            return;
        }
        let error = format!("cannot be read: {wrong}");
        self.event("error", json!({"where": "settings", "error": error}));
        let lang = self.lang();
        let body = tr(&lang, "settings_unreadable");
        let body = match wrong.strip_prefix("line ") {
            Some(n) => body.replace("{k}", &tr(&lang, "at_line").replace("{n}", n)),
            // The system's own words stay in the journal.
            None => body.replace(" ({k})", ""),
        };
        self.notify_you("Claude Bascule", &body, true);
    }

    pub fn run(&mut self, stop: &dyn Fn() -> bool) -> anyhow::Result<()> {
        crate::store::private_dir(&self.paths.state)?;
        self.begin();
        while !stop() {
            self.look_at_clock();
            self.look_at_keychain(crate::platform::keychain_locked());
            self.step("settings", |d| d.reload_settings());
            self.step("updates", |d| {
                d.update_tick();
                d.auto_update_tick();
            });
            self.step("claude in chrome", |d| {
                d.cic_tick();
                d.cic_reconcile();
            });
            self.step("chrome", |d| {
                d.reach_tick();
                d.reach_ask(now_ms());
            });
            self.step("browser", |d| d.take_web_notes());
            self.commands();
            self.step("sign-ins", |d| {
                d.obstacle_tick();
                if !d.observe_only {
                    d.custody_tick();
                    d.imports_tick();
                }
                d.held_switch_tick();
            });
            self.step("renewals", |d| d.renew_drive());
            self.step("moves", |d| {
                let _ = d.approve_moves(false);
            });
            self.step("mod", |d| d.look_after_mod());
            self.step("sessions", |d| d.mod_tick());
            self.accounts_tick();
            self.step("refused requests", |d| d.steps_tick());
            self.step("conversations read again", |d| d.rereads_tick());
            self.step("resume", |d| d.process_resume());
            self.step("pages", |d| d.pages_tick());
            self.step("recheck", |d| d.recheck());
            self.step("questions", |d| d.questions_tick());
            self.step("state", |d| {
                d.remember();
                d.publish();
            });
            self.wait()?;
        }
        alive::tell_systemd("STOPPING=1");
        if self.upd.lived() < crate::update::PROVEN {
            crate::update::on_stop(&self.paths);
        }
        self.pages_stop();
        self.finish_renewals();
        self.step(turns::LAST, |d| {
            // An answer that came meanwhile is not lost.
            d.claims_tick();
            d.publish_last();
        });
        self.event("daemon.stop", json!({}));
        Ok(())
    }
}

/// The watchdog ends the service. On a computer that hangs itself, that says nothing of its version.
fn gives_out(paths: &Paths, l: alive::Lost) {
    if l.computer {
        crate::update::on_hang(paths);
    }
    let data = json!({"step": l.step, "s": l.silent.as_secs(), "computer": l.computer});
    log_within(paths, l.why, data, Duration::from_secs(2));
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

/// Whether a file of ours that is gone or empty is left alone for now: `since`, for a few seconds only,
/// somebody may be writing it. `held`: the service has what it said.
fn left_alone(file: &std::path::Path, since: &mut Option<Instant>, held: bool) -> bool {
    if !held || !kept::gone(file) {
        *since = None;
        return false;
    }
    since.get_or_insert_with(Instant::now).elapsed() < kept::LEFT
}

/// Whether what an older version had put in the user's launchers was taken out (`launcher::take_over`).
pub fn took_over(paths: &Paths) -> bool {
    reach::Kept::load(paths).took_over
}

/// Whether the mini-app's window runs.
pub fn app_running(paths: &Paths) -> bool {
    crate::window::running(paths)
}

/// Open the mini-app's window, or bring the one that runs forward. Whether either was possible. Not
/// from the loop: systemd is asked first, and may take a moment to answer.
pub fn launch_app(paths: &Paths) -> bool {
    let on_its_way = !app_running(paths) && !turns::may_open_window();
    on_its_way || crate::window::open(paths)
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
    static FAILED: Mutex<Option<String>> = Mutex::new(None);
    let last = || FAILED.lock().unwrap();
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

/// The service: control endpoint plus the daemon loop (used by `bascule daemon` and `bascule-app
/// --service`). Returns the exit code to end with (`stop::code`, `alive::TAKEN`).
pub fn run_service(paths: Paths, observe_only: bool) -> anyhow::Result<i32> {
    crate::stop::listen();
    alive::tell_systemd("STATUS=waiting for the service that is ending");
    crate::store::private_dir(&paths.state)?;
    alive::journal_panics(&paths);
    let Some(_place) = alive::Place::take(&paths, alive::patience())? else {
        let asked = crate::stop::asked();
        return Ok(if asked { 0 } else { alive::TAKEN });
    };
    // Only the one that has the place counts, and before it reads or writes anything.
    crate::update::on_start(&paths);
    // A file that cannot be read stops nothing: what the service had before counts, Claude Code's folder
    // too.
    let settings = kept::settings(&paths, None);
    let paths = paths.with_claude_in(&settings.value.claude_config_dir);
    let list = kept::accounts(&paths, &AccountList::default());
    let shared = Arc::new(Mutex::new(json!({})));
    let (tx, rx) = std::sync::mpsc::channel();
    let mut daemon = Daemon::new(
        paths.clone(),
        list.value,
        settings.value,
        observe_only,
        shared.clone(),
        rx,
    );
    if let Some(wrong) = &list.wrong {
        daemon.accounts_rebuilt(wrong);
    }
    if let Some(wrong) = &settings.wrong {
        daemon.settings_unreadable(wrong);
    }
    let wake = tx.clone();
    crate::stop::wake_with(move || {
        let _ = wake.send(Cmd::Wake);
    });
    crate::control::serve(
        paths.clone(),
        shared,
        tx,
        daemon.updates.clone(),
        daemon.web.clone(),
        daemon.mods.clone(),
        daemon.login.clone(),
    )?;
    let (asked, lost) = (paths.clone(), paths.clone());
    alive::watch(
        alive::silence(),
        move || crate::control::is_open(&asked),
        alive::computer_hangs,
        move |l| gives_out(&lost, l),
    )?;
    alive::tell_systemd("READY=1\nSTATUS=");
    daemon.run(&crate::stop::asked)?;
    Ok(crate::stop::code())
}

#[cfg(test)]
mod tests;
