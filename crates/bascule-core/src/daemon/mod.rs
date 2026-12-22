//! Phase 4, the daemon: observes (phase 1), decides (engine) and acts — anticipated switch,
//! switch on limit with a collection window, scheduled return, resume of blocked sessions.
//! It serves its state and takes commands through `control` (the mini-app's socket).

use crate::claude_mod::{ModHub, Session};
use crate::config::{AccountList, Settings};
use crate::engine::{self, Candidate, Exhausted, ExhaustedMap};
use crate::observe::{log, now_ms, AccountView};
use crate::paths::Paths;
use crate::usage::{self, Usage};
use crate::vault::{self, Where};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::Ordering;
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
    /// Accounts or their sign-ins changed on disk (an import, an account added or removed):
    /// show where each one stands now, and read the ones that changed at once.
    Restate,
}

/// When the account a session stopped on comes back with no switch, Claude Code continues the
/// session by itself after the reset (its own automatic continue, after a random delay: 92 s in a
/// test with Claude Code 2.1.337), and a mod's prompt does not cancel it. Claude Bascule waits this
/// long for that turn before sending its own message, so the session is not continued twice.
/// After a switch Claude Code drops its own continue (the login changed): no wait then.
const OWN_CONTINUE_WAIT_S: i64 = 300;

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
    update_busy: Arc<std::sync::atomic::AtomicBool>,
    update_tried_ms: i64,
    /// Automatic updates: when they were last looked at, and what the one due waits for.
    update_auto_ms: i64,
    update_waits: Option<&'static str>,
    /// The sign-in under way, shared with the control endpoint: no update stops it.
    pub login: Arc<Mutex<Option<crate::login::Login>>>,
    a11y_checked_ms: i64,
    /// A background look at Chrome's accessibility and DevTools is running.
    a11y_busy: Arc<std::sync::atomic::AtomicBool>,
    follow_override: Option<(bool, bool)>,
    /// Accounts the user was asked to sign in to claude.ai for Claude in Chrome (once each), and
    /// has not yet: a move needing it waits instead of asking again.
    sign_in_asked: std::collections::HashSet<String>,
    /// macOS: the user was asked for the Accessibility permission (once per run).
    permission_asked: bool,
    /// Linux: Chrome's launchers were prepared by the service itself (once per run).
    access_prepared: bool,
    /// The Connector was connected at the last look (a new connection is a chance to move).
    was_connected: bool,
    /// The last time claude.ai, found signed out, was put on the active account's saved session.
    web_tried: Option<(String, i64)>,
}

/// Notification strings in the six languages; {n}, {a}, {t} are filled by the caller.
fn tr(lang: &str, key: &str) -> String {
    let row: [&str; 6] = match key {
        "switched" => [
            "Claude account switched",
            "Compte Claude changé",
            "Claude-Konto gewechselt",
            "Cuenta de Claude cambiada",
            "Account Claude cambiato",
            "Conta Claude trocada",
        ],
        "open" => ["Open", "Ouvrir", "Öffnen", "Abrir", "Apri", "Abrir"],
        "cic_sign_in_once_body" => [
            "Sign {a} in to claude.ai once in Chrome (its saved session is missing or no longer accepted). Claude Bascule then moves Claude in Chrome by itself.",
            "Connectez {a} une fois à claude.ai dans Chrome (sa session enregistrée manque ou n'est plus acceptée). Claude Bascule bascule ensuite Claude in Chrome tout seul.",
            "Melden Sie {a} einmal in Chrome bei claude.ai an (die gespeicherte Sitzung fehlt oder wird nicht mehr akzeptiert). Danach wechselt Claude Bascule Claude in Chrome selbst.",
            "Inicia sesión con {a} una vez en claude.ai en Chrome (su sesión guardada falta o ya no se acepta). Después Claude Bascule cambia Claude in Chrome solo.",
            "Accedi con {a} una volta a claude.ai in Chrome (la sessione salvata manca o non è più accettata). Poi Claude Bascule sposta da solo Claude in Chrome.",
            "Inicie sessão com {a} uma vez no claude.ai no Chrome (a sessão guardada falta ou já não é aceite). Depois o Claude Bascule muda o Claude in Chrome sozinho.",
        ],
        "renew_sign_in_title" => [
            "claude.ai: sign in once",
            "claude.ai : une connexion",
            "claude.ai: einmal anmelden",
            "claude.ai: inicia sesión una vez",
            "claude.ai: accedi una volta",
            "claude.ai: inicie sessão uma vez",
        ],
        "renew_sign_in_body" => [
            "Sign {a} in to claude.ai once in Chrome (its saved session is missing or no longer accepted). Claude Bascule then renews its Claude Code sign-in by itself.",
            "Connectez {a} une fois à claude.ai dans Chrome (sa session enregistrée manque ou n'est plus acceptée). Claude Bascule renouvelle ensuite sa connexion Claude Code tout seul.",
            "Melden Sie {a} einmal in Chrome bei claude.ai an (die gespeicherte Sitzung fehlt oder wird nicht mehr akzeptiert). Danach erneuert Claude Bascule seine Claude-Code-Anmeldung selbst.",
            "Inicia sesión con {a} una vez en claude.ai en Chrome (su sesión guardada falta o ya no se acepta). Después Claude Bascule renueva solo su sesión de Claude Code.",
            "Accedi con {a} una volta a claude.ai in Chrome (la sessione salvata manca o non è più accettata). Poi Claude Bascule rinnova da solo il suo accesso a Claude Code.",
            "Inicie sessão com {a} uma vez no claude.ai no Chrome (a sessão guardada falta ou já não é aceite). Depois o Claude Bascule renova sozinho a sessão do Claude Code.",
        ],
        "cic_permission_title" => [
            "Claude in Chrome: one permission",
            "Claude in Chrome : une autorisation",
            "Claude in Chrome: eine Berechtigung",
            "Claude in Chrome: un permiso",
            "Claude in Chrome: un'autorizzazione",
            "Claude in Chrome: uma permissão",
        ],
        "cic_permission_body" => [
            "Allow Claude Bascule once in System Settings → Privacy & Security → Accessibility: Claude in Chrome then follows each switch by itself.",
            "Autorisez Claude Bascule une fois dans Réglages Système → Confidentialité et sécurité → Accessibilité : Claude in Chrome suit ensuite chaque bascule toute seule.",
            "Erlauben Sie Claude Bascule einmal in Systemeinstellungen → Datenschutz & Sicherheit → Bedienungshilfen: Danach folgt Claude in Chrome jedem Wechsel selbst.",
            "Permite Claude Bascule una vez en Ajustes del Sistema → Privacidad y seguridad → Accesibilidad: después Claude in Chrome sigue cada cambio sola.",
            "Consenti Claude Bascule una volta in Impostazioni di Sistema → Privacy e sicurezza → Accessibilità: poi Claude in Chrome segue ogni cambio da sola.",
            "Permita o Claude Bascule uma vez em Definições do Sistema → Privacidade e segurança → Acessibilidade: depois o Claude in Chrome segue cada troca sozinho.",
        ],
        "cic_sign_in_title" => [
            "claude.ai: sign in to finish",
            "claude.ai : connexion pour terminer",
            "claude.ai: zum Abschließen anmelden",
            "claude.ai: inicia sesión para terminar",
            "claude.ai: accedi per finire",
            "claude.ai: inicie sessão para terminar",
        ],
        "cic_sign_in_body" => [
            "claude.ai is signed out in Chrome: sign in to {a} in the tab that opened. Claude Bascule then moves Claude in Chrome by itself.",
            "claude.ai est déconnecté dans Chrome : connectez {a} dans l'onglet ouvert. Claude Bascule bascule ensuite Claude in Chrome tout seul.",
            "claude.ai ist in Chrome abgemeldet: Melden Sie {a} im geöffneten Tab an. Danach wechselt Claude Bascule Claude in Chrome selbst.",
            "claude.ai no tiene sesión en Chrome: inicia sesión con {a} en la pestaña abierta. Claude Bascule cambia después Claude in Chrome solo.",
            "claude.ai è disconnesso in Chrome: accedi con {a} nella scheda aperta. Poi Claude Bascule sposta da solo Claude in Chrome.",
            "O claude.ai está sem sessão no Chrome: inicie sessão com {a} no separador aberto. Depois o Claude Bascule muda o Claude in Chrome sozinho.",
        ],
        "art_title" => [
            "Artifacts republished",
            "Artifacts republiés",
            "Artefakte neu veröffentlicht",
            "Artefactos republicados",
            "Artefatti ripubblicati",
            "Artefactos republicados",
        ],
        "art_body" => [
            "{n} of the open sessions' pages are now on {a} too.",
            "{n} pages des sessions ouvertes sont aussi sur {a}.",
            "{n} Seiten der offenen Sitzungen sind jetzt auch auf {a}.",
            "{n} páginas de las sesiones abiertas están ahora también en {a}.",
            "{n} pagine delle sessioni aperte sono ora anche su {a}.",
            "{n} páginas das sessões abertas estão agora também em {a}.",
        ],
        "art_failed" => [
            "Artifacts not republished",
            "Artifacts non republiés",
            "Artefakte nicht neu veröffentlicht",
            "Artefactos no republicados",
            "Artefatti non ripubblicati",
            "Artefactos não republicados",
        ],
        "resume_one" => [
            "1 session to resume",
            "1 session à relancer",
            "1 Sitzung fortzusetzen",
            "1 sesión por reanudar",
            "1 sessione da riprendere",
            "1 sessão por retomar",
        ],
        "resume_other" => [
            "{n} sessions to resume",
            "{n} sessions à relancer",
            "{n} Sitzungen fortzusetzen",
            "{n} sesiones por reanudar",
            "{n} sessioni da riprendere",
            "{n} sessões por retomar",
        ],
        "all_out" => [
            "No account left.",
            "Plus aucun compte disponible.",
            "Kein Konto mehr verfügbar.",
            "No queda ninguna cuenta.",
            "Nessun account disponibile.",
            "Nenhuma conta disponível.",
        ],
        "back_at" => [
            "Next back: {a} at {t}.",
            "Retour prévu : {a} à {t}.",
            "Zurück: {a} um {t}.",
            "Vuelta prevista: {a} a las {t}.",
            "Ritorno previsto: {a} alle {t}.",
            "Regresso previsto: {a} às {t}.",
        ],
        "offered" => [
            "Offered reset available: {a}.",
            "Reset offert disponible : {a}.",
            "Angebotener Reset verfügbar: {a}.",
            "Reinicio ofrecido disponible: {a}.",
            "Reset offerto disponibile: {a}.",
            "Reposição oferecida disponível: {a}.",
        ],
        "not_connected" => [
            "the session is no longer connected",
            "la session n'est plus connectée",
            "die Sitzung ist nicht mehr verbunden",
            "la sesión ya no está conectada",
            "la sessione non è più collegata",
            "a sessão já não está ligada",
        ],
        "limit_switched" => [
            "Usage limit: Claude Bascule switched to {a}.",
            "Limite d'usage : Claude Bascule est passé sur {a}.",
            "Nutzungslimit: Claude Bascule hat zu {a} gewechselt.",
            "Límite de uso: Claude Bascule ha cambiado a {a}.",
            "Limite di utilizzo: Claude Bascule è passato a {a}.",
            "Limite de utilização: o Claude Bascule mudou para {a}.",
        ],
        "limit_resume_auto" => [
            "This session resumes on its own.",
            "Cette session va repartir toute seule.",
            "Diese Sitzung läuft von selbst weiter.",
            "Esta sesión se reanuda sola.",
            "Questa sessione riprende da sola.",
            "Esta sessão retoma sozinha.",
        ],
        "limit_resume_app" => [
            "Resume it from Claude Bascule.",
            "Relancez-la depuis Claude Bascule.",
            "Setzen Sie sie in Claude Bascule fort.",
            "Reanúdala desde Claude Bascule.",
            "Riprendila da Claude Bascule.",
            "Retome-a a partir do Claude Bascule.",
        ],
        "not_restarted" => [
            "the session did not restart",
            "la session n'est pas repartie",
            "die Sitzung lief nicht wieder an",
            "la sesión no se reanudó",
            "la sessione non è ripartita",
            "a sessão não retomou",
        ],
        "limit_menu_hint" => [
            "Claude Code's own choices: /rate-limit-options.",
            "Les choix de Claude Code : /rate-limit-options.",
            "Die Optionen von Claude Code: /rate-limit-options.",
            "Las opciones de Claude Code: /rate-limit-options.",
            "Le opzioni di Claude Code: /rate-limit-options.",
            "As opções do Claude Code: /rate-limit-options.",
        ],
        "limit_menu_open" => [
            "Claude Code's usage-limit menu is open: once it is closed, the message goes by itself",
            "le menu de limite d'usage de Claude Code est ouvert : dès qu'il est fermé, le message part tout seul",
            "das Nutzungslimit-Menü von Claude Code ist offen: sobald es geschlossen ist, geht die Nachricht von selbst",
            "el menú de límite de uso de Claude Code está abierto: en cuanto se cierre, el mensaje se envía solo",
            "il menu del limite di utilizzo di Claude Code è aperto: appena viene chiuso, il messaggio parte da solo",
            "o menu de limite de utilização do Claude Code está aberto: assim que for fechado, a mensagem segue sozinha",
        ],
        _ => [key; 6],
    };
    let i = crate::config::LANGUAGES
        .iter()
        .position(|l| *l == lang)
        .unwrap_or(0);
    row[i].to_string()
}

fn hhmm(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|d| d.with_timezone(&chrono::Local).format("%H:%M").to_string())
        .unwrap_or_default()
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
            update_busy: Default::default(),
            web: Default::default(),
            mods: Default::default(),
            update_tried_ms: 0,
            update_auto_ms: 0,
            update_waits: None,
            login: Default::default(),
            a11y_checked_ms: 0,
            a11y_busy: Default::default(),
            follow_override: None,
            art: Arc::new(Mutex::new(ArtQueue::default())),
            sign_in_asked: Default::default(),
            permission_asked: false,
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
        self.events
            .push_back(json!({"at": now_ms(), "kind": kind, "data": data}));
        while self.events.len() > 60 {
            self.events.pop_front();
        }
    }

    fn notify(&self, title: &str, body: &str, open_app: bool) {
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

    // ---- accounts -------------------------------------------------------------------------

    fn read_account(&mut self, name: &str) {
        let states = match vault::states(&self.paths, &self.list) {
            Ok(s) => s,
            Err(e) => {
                self.event(
                    "error",
                    json!({"where": "states", "error": format!("{e:#}")}),
                );
                return;
            }
        };
        let Some(st) = states.into_iter().find(|s| s.name == name) else {
            return;
        };
        let (usage, usage_error) = match st.place {
            Where::SignedOut => (None, Some("signed out".to_string())),
            ref place => {
                let is_main = *place == Where::Active;
                let slot = if is_main {
                    self.paths.main.clone()
                } else {
                    self.paths.account_slot(name)
                };
                match vault::fresh_access(&slot, is_main, 10 * 60 * 1000).and_then(
                    |tok| match tok {
                        Some(tok) => usage::fetch(&tok, self.settings.read_resets),
                        None => anyhow::bail!("no token"),
                    },
                ) {
                    Ok(u) => (Some(u), None),
                    Err(e) => (None, Some(format!("{e:#}"))),
                }
            }
        };
        // A network failure (no connection yet, a proxy, a certificate) is retried soon, with a
        // growing delay, rather than at the next regular read.
        match usage_error.as_deref() {
            // Claude Code did not refresh the token: try again at the next regular read (each try
            // runs Claude Code), never with the expired token, which Anthropic answers with 429s.
            Some(e) if e.starts_with("refresh:") => {
                self.failures.remove(name);
                self.retry_at.remove(name);
            }
            Some(e) if usage::retry_after(e).is_none() && e != "signed out" => {
                let n = self.failures.entry(name.to_string()).or_insert(0);
                *n += 1;
                let delay = (30u64 << (*n - 1).min(4)).min(300);
                self.retry_at.insert(
                    name.to_string(),
                    Instant::now() + Duration::from_secs(delay),
                );
            }
            _ => {
                self.failures.remove(name);
                self.retry_at.remove(name);
            }
        }
        if let Some(wait) = usage_error.as_deref().and_then(usage::retry_after) {
            let wait = wait.max(self.settings.rate_limit_backoff_minutes.max(1) * 60);
            self.backoff
                .insert(name.to_string(), Instant::now() + Duration::from_secs(wait));
            self.event(
                "usage.rate_limited",
                json!({"account": name, "retry_after_s": wait}),
            );
        }
        let state = vault::states(&self.paths, &self.list)
            .ok()
            .and_then(|v| v.into_iter().find(|s| s.name == name))
            .unwrap_or(st);
        if let Some(t) = state.token.as_ref().and_then(|t| t.tier.clone()) {
            self.tiers.insert(name.to_string(), t);
        }
        // Keep the last good numbers when a read fails, unless the account has no usable sign-in
        // (none, or one that ended): nothing could switch to it and its numbers will not move.
        let usage = match state.place {
            Where::SignedOut => None,
            _ => usage.or_else(|| self.accounts.get(name).and_then(|v| v.usage.clone())),
        };
        self.accounts.insert(
            name.to_string(),
            AccountView {
                state,
                usage,
                usage_error,
            },
        );
        self.read_at.insert(name.to_string(), Instant::now());
    }

    fn read_due(&mut self, force_all: bool) {
        let active = self.active();
        let names: Vec<String> = self.list.accounts.iter().map(|a| a.name.clone()).collect();
        // A sign-in runs in a resting account's vault entry: a read could refresh its tokens
        // there meanwhile; it is read once the sign-in ends.
        let signing = crate::login::busy().filter(|n| Some(n) != active.as_ref());
        for name in names {
            if signing.as_ref() == Some(&name) {
                continue;
            }
            let period = if Some(&name) == active.as_ref() {
                Duration::from_secs(self.settings.active_poll_seconds.max(15))
            } else {
                Duration::from_secs(self.settings.reread_resting_minutes.max(1) * 60)
            };
            let held = self
                .backoff
                .get(&name)
                .map(|t| Instant::now() < *t)
                .unwrap_or(false);
            let retry = self
                .retry_at
                .get(&name)
                .map(|t| Instant::now() >= *t)
                .unwrap_or(false);
            let due = !held
                && (force_all
                    || retry
                    || self
                        .read_at
                        .get(&name)
                        .map(|t| t.elapsed() >= period)
                        .unwrap_or(true));
            if due {
                self.read_account(&name);
                if Some(&name) == active.as_ref() {
                    self.after_active_read(&name);
                }
            }
        }
    }

    fn candidates(&mut self, fresh_within: Duration) -> Vec<Candidate> {
        let all: Vec<String> = self.list.accounts.iter().map(|a| a.name.clone()).collect();
        let rot = engine::rotation(&self.settings, &all);
        for n in &rot {
            let held = self
                .backoff
                .get(n)
                .map(|t| Instant::now() < *t)
                .unwrap_or(false);
            if !held
                && self
                    .read_at
                    .get(n)
                    .map(|t| t.elapsed() > fresh_within)
                    .unwrap_or(true)
            {
                self.read_account(n);
            }
        }
        rot.iter()
            .map(|n| {
                let v = self.accounts.get(n);
                Candidate {
                    name: n.clone(),
                    available: v.map(|v| v.state.place == Where::Resting).unwrap_or(false),
                    usage: v.and_then(|v| v.usage.clone()).map(|mut u| {
                        u.expire_resets(now_ms());
                        u
                    }),
                }
            })
            .collect()
    }

    fn mark_exhausted(&mut self, name: &str, windows: Vec<String>, until_ms: i64) {
        let e = self.exhausted.entry(name.to_string()).or_insert(Exhausted {
            windows: vec![],
            until_ms,
        });
        for w in windows {
            if !e.windows.contains(&w) {
                e.windows.push(w);
            }
        }
        e.until_ms = e.until_ms.max(until_ms);
    }

    fn usage_of(&self, name: &str) -> Option<&Usage> {
        self.accounts.get(name).and_then(|v| v.usage.as_ref())
    }

    /// The model a conversation last answered with, read from the end of its transcript
    /// (`<claude dir>/projects/*/<conversation>.jsonl`, assistant entries carry `message.model`).
    fn session_model(&mut self, conversation: &str) -> Option<String> {
        if conversation.is_empty()
            || !conversation
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == '-')
        {
            return None;
        }
        let projects = self.paths.main.dir.join("projects");
        let file = std::fs::read_dir(&projects)
            .ok()?
            .flatten()
            .map(|d| d.path().join(format!("{conversation}.jsonl")))
            .find(|p| p.is_file())?;
        let mtime = std::fs::metadata(&file).and_then(|m| m.modified()).ok()?;
        if let Some((t, m)) = self.models.get(conversation) {
            if *t == mtime {
                return Some(m.clone());
            }
        }
        use std::io::{Read, Seek, SeekFrom};
        let mut f = std::fs::File::open(&file).ok()?;
        let len = f.metadata().ok()?.len();
        let from = len.saturating_sub(512 * 1024);
        f.seek(SeekFrom::Start(from)).ok()?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).ok()?;
        let text = String::from_utf8_lossy(&buf);
        let model = text
            .lines()
            .rev()
            .filter(|l| l.contains("\"assistant\""))
            .find_map(|l| {
                let v: Value = serde_json::from_str(l).ok()?;
                let m = v.pointer("/message/model")?.as_str()?;
                (v.get("type").and_then(Value::as_str) == Some("assistant")
                    && m.starts_with("claude"))
                .then(|| m.to_string())
            })?;
        self.models
            .insert(conversation.to_string(), (mtime, model.clone()));
        Some(model)
    }

    /// Models of the sessions working now (busy, or waiting in the middle of a turn).
    fn working_models(&mut self) -> Vec<String> {
        let convs: Vec<String> = self
            .sessions
            .values()
            .filter(|s| matches!(s.status.as_str(), "busy" | "waiting"))
            .map(|s| s.session.clone())
            .collect();
        let mut out: Vec<String> = convs.iter().filter_map(|c| self.session_model(c)).collect();
        out.sort();
        out.dedup();
        out
    }

    /// After each read of the active account: global walls, anticipation.
    fn after_active_read(&mut self, active: &str) {
        // Its sign-in ended in Claude Code's place (Claude Code's 30 days): Claude Code is signed
        // out, so the automatic switch moves it to another account.
        let ended = self
            .accounts
            .get(active)
            .and_then(|v| v.state.ended.clone());
        if let Some(why) = ended {
            if self.can_auto() {
                self.switch_away(active, &[], &|_| 100.0, &format!("signed_out: {why}"));
            }
            return;
        }
        let Some(mut u) = self.usage_of(active).cloned() else {
            return;
        };
        u.expire_resets(now_ms());
        // A global window at its wall (5 h, week): the account is exhausted, whatever the sessions say.
        let walls: Vec<(String, Option<i64>)> = engine::at_wall(&u)
            .into_iter()
            .filter(|(w, _)| engine::GLOBAL_WINDOWS.contains(&w.as_str()))
            .collect();
        if !walls.is_empty() {
            let until = walls
                .iter()
                .filter_map(|(_, r)| *r)
                .max()
                .unwrap_or(now_ms() + 5 * 3600 * 1000);
            let names: Vec<String> = walls.iter().map(|(w, _)| w.clone()).collect();
            self.mark_exhausted(active, names.clone(), until);
            if self.can_auto() && self.settings.switch_on_limit {
                self.switch_away(
                    active,
                    &names,
                    &|_| 100.0,
                    &format!("wall: {}", names.join(", ")),
                );
            }
            return;
        }
        if !(self.can_auto() && self.settings.anticipate) {
            return;
        }
        if let Some(ls) = &self.last_switch {
            if now_ms() - ls.at_ms < self.settings.min_switch_gap_seconds as i64 * 1000 {
                return;
            }
        }
        let working = self.working_models();
        let over = engine::over_threshold(&self.settings, &u, &working);
        if self.settings.anticipate_model_windows {
            let idle: Vec<String> = u
                .windows
                .iter()
                .filter(|w| {
                    engine::window_model(&w.name).is_some()
                        && !engine::window_in_use(&w.name, &working)
                })
                .filter(|w| {
                    w.percent >= self.settings.threshold_for(engine::threshold_key(&w.name))
                })
                .map(|w| format!("{} {:.0}%", w.name, w.percent))
                .collect();
            if !idle.is_empty()
                && self
                    .anticipation_idle_logged
                    .map(|t| t.elapsed() > Duration::from_secs(1800))
                    .unwrap_or(true)
            {
                self.anticipation_idle_logged = Some(Instant::now());
                self.event(
                    "anticipate.model_idle",
                    json!({"active": active, "over": idle.join(", "), "working_models": working}),
                );
            }
        }
        if over.is_empty() {
            return;
        }
        let names: Vec<String> = over.iter().map(|(w, _)| w.clone()).collect();
        let settings = self.settings.clone();
        let reason = over
            .iter()
            .map(|(w, p)| format!("{w} {p:.0}%"))
            .collect::<Vec<_>>()
            .join(", ");
        let switched = self.switch_away(
            active,
            &names,
            &move |w| settings.threshold_for(engine::threshold_key(w)),
            &format!("anticipate: {reason}"),
        );
        if !switched
            && self
                .anticipation_miss_logged
                .map(|t| t.elapsed() > Duration::from_secs(1800))
                .unwrap_or(true)
        {
            self.anticipation_miss_logged = Some(Instant::now());
            self.event(
                "anticipate.no_room",
                json!({"active": active, "over": reason}),
            );
        }
    }

    fn can_auto(&self) -> bool {
        !self.observe_only && self.settings.auto_switch
    }

    /// Pick an account with room on `needed` and switch to it. Returns whether it switched.
    fn switch_away(
        &mut self,
        active: &str,
        needed: &[String],
        ceiling: &dyn Fn(&str) -> f64,
        reason: &str,
    ) -> bool {
        let cands = self.candidates(Duration::from_secs(120));
        let pick = engine::pick_next(
            &self.settings,
            &cands,
            Some(active),
            &self.exhausted,
            needed,
            ceiling,
            now_ms(),
        );
        match pick {
            Some(to) => self.do_switch(&to, reason, false).is_ok(),
            None => {
                if reason.starts_with("anticipate") {
                    return false;
                }
                let ret = engine::next_return(&self.settings, &self.exhausted, &cands);
                if self.waiting_return != ret {
                    self.waiting_return = ret.clone();
                    let lang = self.lang();
                    let body = match &ret {
                        Some((n, at)) => format!(
                            "{} {}",
                            tr(&lang, "all_out"),
                            tr(&lang, "back_at")
                                .replace("{a}", &self.label(n))
                                .replace("{t}", &hhmm(*at))
                        ),
                        None => tr(&lang, "all_out"),
                    };
                    let offered: Vec<String> = self
                        .accounts
                        .values()
                        .filter_map(|v| {
                            let r = v.usage.as_ref()?.resets.as_ref()?;
                            let n = r
                                .available()
                                .filter(|g| g.usable_now || g.use_requires_limit)
                                .count();
                            (n > 0).then(|| self.label(&v.state.name))
                        })
                        .collect();
                    let body = if offered.is_empty() {
                        body
                    } else {
                        format!(
                            "{body} {}",
                            tr(&lang, "offered").replace("{a}", &offered.join(", "))
                        )
                    };
                    self.event(
                        "all_exhausted",
                        json!({"return": ret, "offered_resets": offered}),
                    );
                    self.notify("Claude Bascule", &body, false);
                }
                false
            }
        }
    }

    fn do_switch(&mut self, to: &str, reason: &str, manual: bool) -> anyhow::Result<Value> {
        let from = self.active();
        // Before the sign-in changes: no session is held by "belongs to another account".
        self.approve_moves(true);
        match vault::switch(&self.paths, &self.list, to) {
            Ok(report) => {
                let now = now_ms();
                if manual {
                    self.exhausted.remove(to);
                }
                self.last_switch = Some(SwitchInfo {
                    at_ms: now,
                    from: from.clone(),
                    to: to.to_string(),
                    reason: reason.to_string(),
                    manual,
                });
                self.waiting_return = None;
                self.rechecks
                    .push((Instant::now() + Duration::from_secs(3), to.to_string()));
                self.rechecks
                    .push((Instant::now() + Duration::from_secs(10), to.to_string()));
                self.event(
                    "switch",
                    json!({"from": from, "to": to, "reason": reason, "manual": manual}),
                );
                self.web_follow(to);
                if self.settings.republish_artifacts && from.as_deref() != Some(to) {
                    self.queue_artifacts(from.clone(), to);
                }
                let lang = self.lang();
                let body = format!(
                    "{} → {} ({reason})",
                    from.as_deref().map(|f| self.label(f)).unwrap_or_default(),
                    self.label(to)
                );
                self.notify(&tr(&lang, "switched"), &body, false);
                // Re-read both sides soon; collect the sessions this account change concerns.
                self.read_at.remove(to);
                if let Some(f) = &from {
                    self.read_at.remove(f);
                }
                let ready_at = now + self.settings.collect_seconds as i64 * 1000;
                let blocked: Vec<Session> = self
                    .sessions
                    .values()
                    .filter(|s| s.interactive && s.hit_limit())
                    .cloned()
                    .collect();
                for s in blocked {
                    self.add_entry(&s, ready_at);
                }
                for e in self.resume.values_mut() {
                    if e.state == EntryState::Waiting {
                        e.state = EntryState::Pending;
                        e.ready_at_ms = ready_at;
                    }
                }
                Ok(serde_json::to_value(report)?)
            }
            Err(e) => {
                self.event(
                    "switch.failed",
                    json!({"to": to, "reason": reason, "error": format!("{e:#}")}),
                );
                Err(e)
            }
        }
    }

    // ---- sessions ---------------------------------------------------------------------------

    fn add_entry(&mut self, s: &Session, ready_at: i64) {
        let now = now_ms();
        let blocked_at = s.last_turn.ended_at_ms.unwrap_or(now);
        let active = self.active();
        let waiting = active
            .clone()
            .map(|a| {
                self.exhausted
                    .get(&a)
                    .map(|e| e.until_ms > now)
                    .unwrap_or(false)
            })
            .unwrap_or(false);
        let entry = self.resume.entry(s.session.clone()).or_insert(Entry {
            session: s.session.clone(),
            title: s.title.clone(),
            cwd: s.cwd.clone(),
            blocked_at_ms: blocked_at,
            limit_kind: s.last_turn.limit_kind.clone(),
            state: EntryState::Pending,
            text: None,
            ready_at_ms: ready_at,
            updated_ms: now,
            note: None,
            sends: 0,
            request: None,
            account: active.clone(),
        });
        if matches!(entry.state, EntryState::Resumed | EntryState::Failed) {
            entry.state = EntryState::Pending;
            entry.note = None;
            entry.account = active;
        }
        entry.blocked_at_ms = blocked_at;
        entry.ready_at_ms = entry.ready_at_ms.max(ready_at);
        if waiting {
            entry.state = EntryState::Waiting;
        }
        entry.updated_ms = now;
    }

    /// A limit reported by another program (`Cmd::LimitReport`, docs/internals.md): the active
    /// account is marked exhausted on that window until its reset, and Claude Bascule switches as
    /// for a session's limit (setting `switch_on_limit`). A report about a request sent before the
    /// last switch changes nothing: it was the previous account's.
    fn limit_report(
        &mut self,
        source: &str,
        claim: Option<String>,
        resets_at_ms: Option<i64>,
        request_at_ms: Option<i64>,
    ) -> anyhow::Result<Value> {
        let now = now_ms();
        let active = self
            .active()
            .ok_or_else(|| anyhow::anyhow!("no active account"))?;
        let source: String = source
            .chars()
            .filter(|c| !c.is_control())
            .take(40)
            .collect();
        let claim = claim.map(|c| {
            c.chars()
                .filter(|c| !c.is_control())
                .take(40)
                .collect::<String>()
        });
        if let (Some(ls), Some(at)) = (&self.last_switch, request_at_ms) {
            if at < ls.at_ms {
                return Ok(
                    json!({"switched": false, "reason": "already_switched", "active": active}),
                );
            }
        }
        self.event(
            "limit.reported",
            json!({"source": source, "account": active, "claim": claim, "resets_at": resets_at_ms}),
        );
        let windows: Vec<String> = match claim.as_deref() {
            Some(w @ ("five_hour" | "seven_day" | "seven_day_opus" | "seven_day_sonnet")) => {
                vec![w.to_string()]
            }
            _ => vec!["seven_day".to_string()],
        };
        let until = resets_at_ms
            .filter(|t| *t > now)
            .unwrap_or(now + 5 * 3600 * 1000);
        let reason = format!(
            "limit ({source}): {}",
            claim.as_deref().unwrap_or("unknown")
        );
        Ok(self.limit_hit(&active, windows, until, &reason))
    }

    /// The active account hit a usage limit on `windows` until `until`: it is marked exhausted,
    /// and Claude Bascule switches as the settings say (`switch_on_limit`). The answer is
    /// `limit.report`'s (docs/internals.md).
    fn limit_hit(&mut self, active: &str, windows: Vec<String>, until: i64, reason: &str) -> Value {
        self.mark_exhausted(active, windows.clone(), until);
        if !(self.can_auto() && self.settings.switch_on_limit) {
            self.publish();
            return json!({"switched": false, "reason": "auto_off", "active": active});
        }
        let switched = self.switch_away(active, &windows, &|_| 100.0, reason);
        self.publish();
        let now_active = self.active();
        if switched {
            return json!({"switched": true, "from": active, "to": now_active, "active": now_active});
        }
        let back = self
            .waiting_return
            .as_ref()
            .map(|(n, at)| json!({"account": n, "at_ms": at}));
        json!({"switched": false, "reason": "none_available", "active": active, "back": back})
    }

    /// What the mod shows in the session after a limit: where Claude Bascule went, and how the
    /// session goes on.
    fn limit_message(&self, answer: &Value) -> Option<String> {
        let lang = self.lang();
        // A straggler of the account Claude Bascule just left: the session is on the new one.
        let to = if answer["switched"] == true {
            answer["to"].as_str()
        } else if answer["reason"] == "already_switched" {
            answer["active"].as_str()
        } else {
            None
        };
        if let Some(to) = to {
            let next = if self.settings.auto_send && !self.observe_only {
                "limit_resume_auto"
            } else {
                "limit_resume_app"
            };
            return Some(format!(
                "{} {}",
                tr(&lang, "limit_switched").replace("{a}", &self.label(to)),
                tr(&lang, next)
            ));
        }
        if answer["reason"] == "none_available" {
            return Some(match self.waiting_return.as_ref() {
                Some((n, at)) => format!(
                    "{} {}",
                    tr(&lang, "all_out"),
                    tr(&lang, "back_at")
                        .replace("{a}", &self.label(n))
                        .replace("{t}", &hhmm(*at))
                ),
                None => tr(&lang, "all_out"),
            });
        }
        None
    }

    /// A usage limit stopped a session's turn (the mod's report). A terminal session joins the
    /// resume list. Unless the turn is a straggler from before the last switch, the active
    /// account is handled as `limit.report` does; the answer is `limit.report`'s, with the
    /// message the mod shows in the session.
    fn on_limit(&mut self, s: &Session) -> Value {
        let now = now_ms();
        let kind = s.last_turn.limit_kind.clone();
        self.event(
            "session.limit",
            json!({"session": s.session, "title": s.title, "lastTurn": s.last_turn}),
        );
        let ended = s.last_turn.ended_at_ms.unwrap_or(now);
        let collect_ms = self.settings.collect_seconds as i64 * 1000;
        let spontaneous = now + self.settings.spontaneous_restart_seconds as i64 * 1000;
        let straggler = self
            .last_switch
            .as_ref()
            .map(|ls| ended <= ls.at_ms + collect_ms)
            .unwrap_or(false);
        let ready = self
            .last_switch
            .as_ref()
            .map(|ls| ls.at_ms + collect_ms)
            .unwrap_or(0)
            .max(spontaneous);
        if s.interactive {
            self.add_entry(s, ready);
        }
        let Some(active) = self.active() else {
            return json!({"switched": false, "reason": "no_account"});
        };
        let mut answer = if straggler {
            json!({"switched": false, "reason": "already_switched", "active": active})
        } else {
            // The session named the full window and its reset: no read needed to act on it.
            let named = matches!(kind.as_deref(), Some("five_hour" | "seven_day"))
                && s.last_turn.resets_at_ms.is_some_and(|t| t > now);
            if !named {
                self.read_account(&active);
            }
            let u = self.usage_of(&active).cloned();
            let windows = engine::windows_of_claim(kind.as_deref(), u.as_ref());
            let until = s
                .last_turn
                .resets_at_ms
                .filter(|t| *t > now)
                .or_else(|| {
                    u.as_ref().and_then(|u| {
                        windows
                            .iter()
                            .filter_map(|w| u.window(w))
                            .filter_map(|w| w.resets_at.as_deref())
                            .filter_map(engine::parse_ms)
                            .max()
                    })
                })
                .unwrap_or(now + 5 * 3600 * 1000);
            let reason = format!("limit: {}", kind.as_deref().unwrap_or("unknown"));
            self.limit_hit(&active, windows, until, &reason)
        };
        if self.waiting_return.is_some() {
            if let Some(e) = self.resume.get_mut(&s.session) {
                e.state = EntryState::Waiting;
            }
        }
        let message = self.limit_message(&answer);
        // Claude Bascule takes the session on (it switched, or resumes it when an account comes
        // back): the mod answers Claude Code's usage-limit menu with this text instead of letting
        // the menu hold the session (docs/internals.md, "The usage-limit menu").
        let takes_on = s.interactive
            && self.resume.contains_key(&s.session)
            && (answer["switched"] == true
                || answer["reason"] == "already_switched"
                || answer["reason"] == "none_available");
        answer["menu"] = match (&message, takes_on) {
            (Some(m), true) => json!(format!("{m} {}", tr(&self.lang(), "limit_menu_hint"))),
            _ => Value::Null,
        };
        answer["message"] = json!(message);
        answer
    }

    /// The sessions the mod registered: take the hub's, log what changed, apply the mod's
    /// answers to resume requests.
    fn mod_tick(&mut self) {
        let now = now_ms();
        let (all, answers) = {
            let mut hub = self.mods.lock().unwrap();
            hub.expire(now);
            (hub.sessions.clone(), std::mem::take(&mut hub.answers))
        };
        for s in all.values() {
            let d = format!(
                "{}|{}|{:?}|{:?}",
                s.status, s.title, s.waiting_for, s.last_turn
            );
            if self.seen.get(&s.session) != Some(&d) {
                log(
                    &self.paths,
                    "session",
                    json!({"session": s.session, "title": s.title, "status": s.status, "lastTurn": s.last_turn, "interactive": s.interactive}),
                );
                self.seen.insert(s.session.clone(), d);
            }
        }
        self.seen.retain(|k, _| all.contains_key(k));
        self.handled_limits.retain(|k, _| all.contains_key(k));
        self.resume.retain(|k, _| all.contains_key(k));
        self.sessions = all;
        if self.models_read.elapsed() >= Duration::from_secs(10) {
            self.models_read = Instant::now();
            let convs: Vec<String> = self.sessions.keys().cloned().collect();
            for c in &convs {
                self.session_model(c);
            }
            self.models.retain(|k, _| convs.contains(k));
        }
        for a in answers {
            self.resume_answer(&a);
        }
    }

    /// The mod's answer to a resume request: `sent`, `busy` (the session went on by itself),
    /// `needs_you` (a prompt waits on the person), `refused` (Claude Code's reason) or `duplicate`.
    fn resume_answer(&mut self, a: &Value) {
        let session = a["session"].as_str().unwrap_or_default().to_string();
        let now = now_ms();
        let note = a["note"].as_str().map(str::to_string);
        let lang = self.lang();
        let Some(e) = self.resume.get_mut(&session) else {
            return;
        };
        if e.request.is_none() || a["id"].as_str() != e.request.as_deref() {
            return;
        }
        match a["outcome"].as_str().unwrap_or_default() {
            // Submitted, possibly after a dialog held it (`needs_you` before): the next turn
            // confirms it within `confirm_seconds`.
            "sent" => {
                if e.state == EntryState::NeedsYou {
                    e.state = EntryState::Sent;
                    e.note = None;
                }
                e.updated_ms = now;
            }
            "busy" => {
                e.state = EntryState::Resumed;
                e.updated_ms = now;
            }
            // The mod holds the request while a dialog is open and sends it once the session is
            // idle again (`limit_menu`: Claude Code's usage-limit menu).
            "needs_you" => {
                let note = match note.as_deref() {
                    Some("limit_menu") => Some(tr(&lang, "limit_menu_open")),
                    _ => note,
                };
                e.state = EntryState::NeedsYou;
                e.note = note.clone();
                e.updated_ms = now;
                self.event(
                    "resume.needs_you",
                    json!({"session": session, "dialog": note}),
                );
            }
            "refused" => {
                e.state = EntryState::Failed;
                e.note = note.clone();
                e.updated_ms = now;
                self.event("resume.failed", json!({"session": session, "error": note}));
            }
            _ => {}
        }
    }

    // ---- resume -----------------------------------------------------------------------------

    fn process_resume(&mut self) {
        let now = now_ms();
        let active_exhausted = self
            .active()
            .and_then(|a| self.exhausted.get(&a).map(|e| e.until_ms > now))
            .unwrap_or(false);
        let keys: Vec<String> = self.resume.keys().cloned().collect();
        for k in keys {
            let s = self.sessions.get(&k).cloned();
            let Some(mut e) = self.resume.get(&k).cloned() else {
                continue;
            };
            if let Some(s) = &s {
                // A turn started after the one the limit stopped (by itself, or on our message).
                let restarted = s.busy_at_ms.unwrap_or(0) > e.blocked_at_ms;
                if restarted && e.state != EntryState::Resumed {
                    e.state = EntryState::Resumed;
                    e.updated_ms = now;
                    self.event("resume.resumed", json!({"session": k}));
                }
            }
            match e.state {
                EntryState::Resumed if now - e.updated_ms > 60_000 => {
                    self.resume.remove(&k);
                    continue;
                }
                EntryState::Waiting if !active_exhausted && self.waiting_return.is_none() => {
                    e.state = EntryState::Pending;
                    let mut wait = self.settings.spontaneous_restart_seconds as i64;
                    // The same account is back: Claude Code continues the session by itself.
                    if e.account.is_some() && e.account == self.active() {
                        wait = wait.max(OWN_CONTINUE_WAIT_S);
                    }
                    e.ready_at_ms = now + wait * 1000;
                }
                EntryState::Pending if now >= e.ready_at_ms && !active_exhausted => {
                    e.state = if self.settings.auto_send && !self.observe_only {
                        EntryState::Sending
                    } else {
                        EntryState::Ready
                    };
                    e.updated_ms = now;
                }
                EntryState::Sending => {
                    self.resume.insert(k.clone(), e.clone());
                    e = self.send_one(&k, e);
                }
                EntryState::Sent
                    if now - e.updated_ms > self.settings.confirm_seconds as i64 * 1000 =>
                {
                    e.state = EntryState::Failed;
                    e.note = Some(tr(&self.lang(), "not_restarted"));
                    self.event("resume.failed", json!({"session": k, "why": "no restart"}));
                }
                _ => {}
            }
            self.resume.insert(k, e);
        }
        let ready = self
            .resume
            .values()
            .filter(|e| e.state == EntryState::Ready)
            .count();
        if ready > self.notified_ready {
            let lang = self.lang();
            let body = if ready == 1 {
                tr(&lang, "resume_one")
            } else {
                tr(&lang, "resume_other").replace("{n}", &ready.to_string())
            };
            self.notify("Claude Bascule", &body, true);
            if !app_running(&self.paths) {
                launch_app(&self.paths);
            }
        }
        self.notified_ready = ready;
    }

    /// Ask the session's mod to submit the resume message. The mod sends it only while the
    /// session is idle, once per request, and answers (`resume_answer`); the turn it starts
    /// confirms it (`Sent`, then `Resumed`).
    fn send_one(&mut self, k: &str, mut e: Entry) -> Entry {
        let now = now_ms();
        e.updated_ms = now;
        let text = e
            .text
            .clone()
            .unwrap_or_else(|| self.settings.resume_text());
        let Some(s) = self.sessions.get(k) else {
            e.state = EntryState::Failed;
            e.note = Some(tr(&self.lang(), "not_connected"));
            self.event(
                "resume.failed",
                json!({"session": k, "why": "not connected"}),
            );
            return e;
        };
        if s.busy_at_ms.unwrap_or(0) > e.blocked_at_ms {
            e.state = EntryState::Resumed;
            return e;
        }
        e.sends += 1;
        let id = format!("{}.{}", e.blocked_at_ms, e.sends);
        {
            let mut hub = self.mods.lock().unwrap();
            let q = hub.queue.entry(k.to_string()).or_default();
            q.retain(|c| c["type"] != "resume");
            q.push_back(json!({"type": "resume", "id": id, "text": text}));
        }
        e.request = Some(id);
        e.state = EntryState::Sent;
        e.note = None;
        self.event("resume.sent", json!({"session": k, "text": text}));
        e
    }

    // ---- commands, state ------------------------------------------------------------------

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Switch { to, follow, reply } => {
                self.follow_override = follow;
                let r = self
                    .do_switch(&to, "manual", true)
                    .map_err(|e| format!("{e:#}"));
                self.follow_override = None;
                let _ = reply.send(r);
            }
            Cmd::Restate => {
                if let Ok(l) = AccountList::load(&self.paths.accounts_file()) {
                    self.list = l;
                }
                if let Ok(states) = vault::states(&self.paths, &self.list) {
                    for st in states {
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
                let _ = reply.send(Ok(json!({"ok": true})));
            }
            Cmd::Send {
                sessions,
                texts,
                reply,
            } => {
                for s in &sessions {
                    if let Some(e) = self.resume.get_mut(s) {
                        if let Some(t) = texts.get(s) {
                            e.text = Some(t.clone());
                        }
                        e.state = EntryState::Sending;
                        e.note = None;
                    }
                }
                self.process_resume();
                let _ = reply.send(Ok(json!({"ok": true})));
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
                let _ = reply.send(Ok(json!({"added": added})));
            }
            Cmd::Dismiss { sessions, reply } => {
                for s in &sessions {
                    self.withdraw_resume(s);
                }
                let _ = reply.send(Ok(json!({"ok": true})));
            }
            Cmd::AdoptLogin { account, reply } => {
                let r = self.adopt_login(&account);
                let _ = reply.send(r.map_err(|e| format!("{e:#}")));
            }
            Cmd::Renew { account, reply } => {
                let r = self.renew_now(&account);
                let _ = reply.send(r.map_err(|e| format!("{e:#}")));
            }
        }
    }

    /// After a switch: the open sessions' artifacts are published again under the new account
    /// (setting `republish_artifacts`), in the background, one run at a time; a switch during a
    /// run waits its turn, and only the last one waiting counts.
    fn queue_artifacts(&mut self, from: Option<String>, to: &str) {
        let convs: Vec<String> = self.sessions.keys().cloned().collect();
        let transcripts = crate::artifacts::transcripts(&self.paths.main.dir, &convs);
        if transcripts.is_empty() {
            return;
        }
        let mut q = self.art.lock().unwrap();
        q.next = Some(ArtRequest {
            from,
            to: to.to_string(),
            transcripts,
        });
        if q.busy {
            return;
        }
        q.busy = true;
        drop(q);
        let (art, web, paths, list) = (
            self.art.clone(),
            self.web.clone(),
            self.paths.clone(),
            self.list.clone(),
        );
        std::thread::spawn(move || artifacts_worker(art, web, paths, list));
    }

    /// After Claude Code switched: claude.ai in the browser follows, when the Connector is there,
    /// and Claude in Chrome follows (`cic_drive`): a switch is a new chance for the move it owes.
    fn web_follow(&mut self, to: &str) {
        let (web, cic) = self
            .follow_override
            .unwrap_or((self.settings.web_follow, self.settings.cic_follow));
        if !web && !cic {
            return;
        }
        let now = now_ms();
        let mut hub = self.web.lock().unwrap();
        let mut missing = false;
        // A sign-in renewal has claude.ai on its account: claude.ai follows once it is done.
        if let Some(f) = hub
            .renew_flow
            .as_mut()
            .filter(|f| web && crate::renew::running(f))
        {
            f.follow = Some(to.to_string());
        } else if web && hub.connected(now) && hub.account.as_deref() != Some(to) {
            missing |= hub.push_switch(&self.paths, to).is_err();
        }
        hub.cic_by_hand = false;
        if cic {
            match hub.cic_pending.as_mut() {
                Some(p) if p.to == to => p.nudge(now),
                _ => hub.cic_pending = Some(crate::cic::Pending::new(to, now)),
            }
        }
        drop(hub);
        if cic {
            self.cic_drive();
        }
        if missing {
            self.event("web.no_session", json!({"account": to}));
        }
    }

    /// Chrome's accessibility state and whether a DevTools connection is already allowed, looked
    /// at in the background every 30 s. On Linux, when Claude in Chrome follows and Chrome's
    /// launchers are not prepared, they are prepared here (`a11y::prepare`: it only writes the
    /// user's own launcher overrides; Chrome is never restarted).
    fn a11y_tick(&mut self) {
        let now = now_ms();
        if now - self.a11y_checked_ms < 30_000 || self.a11y_busy.swap(true, Ordering::SeqCst) {
            return;
        }
        self.a11y_checked_ms = now;
        let (_, cic) = self
            .follow_override
            .unwrap_or((self.settings.web_follow, self.settings.cic_follow));
        let prepare = {
            let hub = self.web.lock().unwrap();
            cfg!(target_os = "linux")
                && cic
                && !self.access_prepared
                && hub.a11y_state == "off"
                && (hub.connected(now) || hub.browser.is_some())
                && crate::cdp::cic_installed() != Some(false)
        };
        self.access_prepared |= prepare;
        let (web, paths, busy) = (self.web.clone(), self.paths.clone(), self.a11y_busy.clone());
        std::thread::spawn(move || {
            if prepare {
                let r = crate::a11y::prepare();
                let mut hub = web.lock().unwrap();
                hub.notes.push_back((
                    "cic.prepared".into(),
                    json!({"launchers": r.as_ref().ok(), "error": r.err().map(|e| format!("{e:#}"))}),
                ));
            }
            let st = crate::a11y::state();
            let devtools = crate::web::devtools_ready(&web, &paths);
            let mut hub = web.lock().unwrap();
            // Chrome reachable again (started again with its accessibility, the bus back, the
            // permission granted) or DevTools allowed: the move it owes runs now.
            let newly = (st == "ready" && hub.a11y_state != "ready") || (devtools && !hub.devtools);
            hub.a11y_state = st;
            hub.devtools = devtools;
            if newly {
                let now = now_ms();
                if let Some(p) = hub.cic_pending.as_mut() {
                    p.nudge(now);
                }
                for p in hub.renew_pending.values_mut() {
                    p.nudge(now);
                }
            }
            busy.store(false, Ordering::SeqCst);
        });
    }

    /// A guided Claude in Chrome move waits for the user at most 10 minutes (one Claude Bascule
    /// drives ends with its helper, which has its own deadlines, 20 minutes at most); an outcome
    /// shows 30 s.
    fn cic_tick(&mut self) {
        let mut hub = self.web.lock().unwrap();
        let now = now_ms();
        let Some(f) = hub.cic_flow.as_ref() else {
            return;
        };
        let limit = if f.mode == "auto" { 1_200_000 } else { 600_000 };
        if crate::web::moving(f) && now - f.started_ms > limit {
            hub.queue.push_back(json!({"type": "cic_stop"}));
            hub.end_cic(
                &self.paths,
                false,
                Some("timeout".into()),
                Some(crate::cic::Cause::Slow),
            );
        } else if f.ended_ms.is_some_and(|t| now - t > 30_000) {
            hub.cic_flow = None;
        }
    }

    /// claude.ai signed out in the browser (a dead session, a browser just restarted) gets the
    /// active account's saved session, once per 30 minutes or per new sign-in; then Claude in
    /// Chrome follows Claude Code (`cic_drive`).
    fn cic_reconcile(&mut self) {
        let (web, _) = self
            .follow_override
            .unwrap_or((self.settings.web_follow, self.settings.cic_follow));
        let Some(active) = self.active() else {
            return;
        };
        let now = now_ms();
        if web
            && !self
                .web_tried
                .as_ref()
                .is_some_and(|(a, t)| *a == active && now - t < 1_800_000)
        {
            let mut hub = self.web.lock().unwrap();
            if hub.connected(now)
                && hub.captured_ms > 0
                && hub.account.is_none()
                && !hub.cic_flow.as_ref().is_some_and(crate::web::moving)
                && !hub.renew_flow.as_ref().is_some_and(crate::renew::running)
                && crate::web::has(&self.paths, &active)
            {
                self.web_tried = Some((active.clone(), now));
                let _ = hub.push_switch(&self.paths, &active);
                return;
            }
        }
        self.cic_drive();
    }

    /// Claude in Chrome follows Claude Code's account with nothing asked of the user
    /// (`cic::decide`): a move runs as soon as a way is there, a failed one is tried again later
    /// and later, and one that cannot run waits for its chance (Chrome started again, the
    /// accessibility back). Only what needs the user is asked, once: the Accessibility permission
    /// on macOS here, claude.ai's sign-in when a move meets it (`cic.sign_in`, `cic.failed`).
    fn cic_drive(&mut self) {
        let (web, follow) = self
            .follow_override
            .unwrap_or((self.settings.web_follow, self.settings.cic_follow));
        let target = self.active();
        let now = now_ms();
        let has_session = target
            .as_deref()
            .is_some_and(|t| crate::web::has(&self.paths, t));
        let sign_in_asked = target
            .as_deref()
            .is_some_and(|t| self.sign_in_asked.contains(t));
        let mut hub = self.web.lock().unwrap();
        let connected = hub.connected(now);
        if connected && !self.was_connected {
            // The browser (re)connected: a chance for a move or a renewal that waited.
            if let Some(p) = hub.cic_pending.as_mut() {
                p.nudge(now);
            }
            for p in hub.renew_pending.values_mut() {
                p.nudge(now);
            }
        }
        self.was_connected = connected;
        let pending = hub.cic_pending.clone();
        let decision = crate::cic::decide(&crate::cic::Situation {
            now_ms: now,
            follow,
            by_hand: hub.cic_by_hand,
            target: target.as_deref(),
            cic_account: hub.cic_account.as_deref(),
            // A sign-in renewal also changes claude.ai's account: the move waits for it.
            moving: hub.cic_flow.as_ref().is_some_and(crate::web::moving)
                || hub.renew_flow.as_ref().is_some_and(crate::renew::running),
            means: crate::cic::Means {
                extension: connected,
                access: hub.a11y_state == "ready",
                devtools: hub.devtools,
            },
            access: &hub.a11y_state,
            has_session,
            sign_in_asked,
            pending: pending.as_ref(),
        });
        let Some(target) = target else {
            return;
        };
        // What it owes is for this account now.
        let owe = |hub: &mut crate::web::WebHub| {
            if hub.cic_pending.as_ref().is_none_or(|p| p.to != target) {
                hub.cic_pending = Some(crate::cic::Pending::new(&target, now));
            }
        };
        match decision {
            crate::cic::Decision::Idle => {
                if !follow || hub.cic_by_hand {
                    hub.cic_pending = None;
                    hub.cic_hold = None;
                }
            }
            crate::cic::Decision::Done => {
                hub.cic_pending = None;
                hub.cic_hold = None;
            }
            crate::cic::Decision::Hold(why) => {
                owe(&mut hub);
                hub.cic_hold = Some(why.into());
                drop(hub);
                // Only the user grants it: asked once per run (not when Claude in Chrome is not
                // installed), with macOS's own prompt; the move runs once it is granted
                // (a11y_tick sees it).
                if why == "permission" && !self.permission_asked && cfg!(target_os = "macos") {
                    self.permission_asked = true;
                    if crate::cdp::cic_installed() == Some(false) {
                        return;
                    }
                    let lang = self.lang();
                    self.notify(
                        &tr(&lang, "cic_permission_title"),
                        &tr(&lang, "cic_permission_body"),
                        true,
                    );
                    std::thread::spawn(|| {
                        let _ = crate::a11y::prepare();
                    });
                }
            }
            crate::cic::Decision::Start(ways) => {
                owe(&mut hub);
                hub.cic_hold = None;
                drop(hub);
                if let Err(e) =
                    crate::web::start_cic(&self.web, &self.paths, &target, web, now, &ways, false)
                {
                    let e = format!("{e:#}");
                    if let Some(p) = self.web.lock().unwrap().cic_pending.as_mut() {
                        p.failed(crate::cic::Cause::Other, &e, now);
                    }
                }
            }
        }
    }

    /// A sign-in finished in the vault entry of `account` (by hand or renewed): when it is the
    /// active account, its new tokens move into Claude Code's place.
    fn adopt_login(&mut self, account: &str) -> anyhow::Result<Value> {
        let r = (|| -> anyhow::Result<Value> {
            // A switch may have run since the sign-in finished: the account then rests, and its
            // new sign-in stays in its vault entry.
            if self.active().as_deref() != Some(account) {
                return Ok(json!({"adopted": false}));
            }
            let slot = self.paths.account_slot(account);
            let o = slot.oauth()?.ok_or_else(|| anyhow::anyhow!("no tokens"))?;
            self.paths.main.set_oauth(Some(&o))?;
            if let Some(a) = slot.account()? {
                self.paths.main.set_account(Some(&a))?;
            }
            slot.set_oauth(None)?;
            Ok(json!({"adopted": account}))
        })();
        self.event(
            "login.adopted",
            json!({"account": account, "ok": r.is_ok()}),
        );
        self.read_at.remove(account);
        r
    }

    /// What can drive the browser now, as last looked at (`a11y_tick`).
    fn means(hub: &crate::web::WebHub, now: i64) -> crate::cic::Means {
        crate::cic::Means {
            extension: hub.connected(now),
            access: hub.a11y_state == "ready",
            devtools: hub.devtools,
        }
    }

    /// Whether something else drives the browser or signs in now.
    fn renew_busy(hub: &crate::web::WebHub) -> bool {
        hub.renew_flow.as_ref().is_some_and(crate::renew::running)
            || hub.cic_flow.as_ref().is_some_and(crate::web::moving)
            || crate::login::busy().is_some()
    }

    /// Claude Code sign-ins renew with nothing asked of the user (`renew::decide`): each one that
    /// ends within the days set (`refresh_days_before`) is owed a renewal, which runs as soon as a
    /// way is there, one at a time; a failed one is tried again later and later, and one that
    /// cannot run waits for its chance. An ended sign-in stays owed only when it already was (it
    /// ended before it could be renewed) or the user asked (`renew_now`). Only claude.ai's own
    /// sign-in needs the user: asked once per account.
    fn renew_drive(&mut self) {
        // An update installing stops the service soon: nothing starts that it would cut halfway.
        if self.observe_only || self.updates.lock().unwrap().installing.is_some() {
            return;
        }
        let now = now_ms();
        let days = self.settings.refresh_days_before;
        let mut hub = self.web.lock().unwrap();
        // A renewal ended a while ago (its outcome shown); one stuck past every deadline of its
        // steps counts as failed.
        if let Some(f) = hub.renew_flow.clone() {
            if f.ended_ms.is_some_and(|t| now - t > 30_000) {
                hub.renew_flow = None;
            } else if crate::renew::running(&f) && now - f.started_ms > 900_000 {
                if let Some(rf) = hub.renew_flow.as_mut() {
                    rf.stage = "failed".into();
                    rf.ended_ms = Some(now);
                }
                hub.renew_pending
                    .entry(f.account.clone())
                    .or_insert_with(|| crate::cic::Pending::new(&f.account, now))
                    .failed(crate::cic::Cause::Slow, "timeout", now);
            }
        }
        for a in &self.list.accounts {
            let st = self.accounts.get(&a.name).map(|v| &v.state);
            let soon = st.and_then(|s| vault::renew_by(s, now, days)).is_some();
            let ended = st.is_some_and(|s| s.ended.is_some());
            // Renewed a moment ago: owed nothing until its new sign-in is read.
            let renewed = hub
                .renew_flow
                .as_ref()
                .is_some_and(|f| f.account == a.name && f.stage == "done");
            if soon && !renewed && !hub.renew_pending.contains_key(&a.name) {
                hub.renew_pending
                    .insert(a.name.clone(), crate::cic::Pending::new(&a.name, now));
            }
            if (!soon && !ended) || renewed {
                hub.renew_pending.remove(&a.name);
            }
        }
        let names: Vec<String> = self.list.accounts.iter().map(|a| a.name.clone()).collect();
        hub.renew_pending.retain(|k, _| names.contains(k));
        let owed: Vec<String> = names
            .into_iter()
            .filter(|n| hub.renew_pending.contains_key(n))
            .collect();
        let pending = hub.renew_pending.clone();
        hub.renew_hold.retain(|k, _| pending.contains_key(k));
        let means = Self::means(&hub, now);
        let access = hub.a11y_state.clone();
        let mut busy = Self::renew_busy(&hub);
        let mut start = None;
        let mut ask = Vec::new();
        for name in owed {
            let decision = crate::renew::decide(&crate::renew::Situation {
                now_ms: now,
                owed: true,
                busy,
                means,
                access: &access,
                has_session: crate::web::has(&self.paths, &name),
                pending: pending.get(&name),
            });
            match decision {
                crate::renew::Decision::Idle => {}
                crate::renew::Decision::Hold(why) => {
                    if why == "sign_in" {
                        ask.push(name.clone());
                    }
                    hub.renew_hold.insert(name, why.into());
                }
                crate::renew::Decision::Start(ways) => {
                    hub.renew_hold.remove(&name);
                    busy = true;
                    start = Some((name, ways));
                }
            }
        }
        drop(hub);
        for name in ask {
            self.ask_web_sign_in(&name);
        }
        let Some((name, ways)) = start else {
            return;
        };
        let Some(account) = self.list.by_name(&name).cloned() else {
            return;
        };
        if let Err(e) = crate::renew::start(&self.web, &self.paths, &account, &ways, false, now) {
            if let Some(p) = self.web.lock().unwrap().renew_pending.get_mut(&name) {
                p.failed(crate::cic::Cause::Other, &format!("{e:#}"), now);
            }
        }
    }

    /// The user asks to sign `name` in again: it is owed a renewal from now on, tried at once
    /// when a way is there ({"mode": "auto"}); else they sign in by hand ({"mode": "manual"},
    /// with why it could not run unattended).
    fn renew_now(&mut self, name: &str) -> anyhow::Result<Value> {
        let account = self
            .list
            .by_name(name)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("unknown account '{name}'"))?;
        let now = now_ms();
        let mut hub = self.web.lock().unwrap();
        if hub
            .renew_flow
            .as_ref()
            .is_some_and(|f| f.account == name && crate::renew::running(f))
        {
            return Ok(json!({"mode": "auto"}));
        }
        hub.renew_pending
            .entry(name.to_string())
            .or_insert_with(|| crate::cic::Pending::new(name, now))
            .nudge(now);
        let decision = if self.observe_only {
            crate::renew::Decision::Hold("later")
        } else {
            crate::renew::decide(&crate::renew::Situation {
                now_ms: now,
                owed: true,
                busy: Self::renew_busy(&hub),
                means: Self::means(&hub, now),
                access: &hub.a11y_state,
                has_session: crate::web::has(&self.paths, name),
                pending: hub.renew_pending.get(name),
            })
        };
        match decision {
            crate::renew::Decision::Start(ways) => {
                hub.renew_hold.remove(name);
                drop(hub);
                crate::renew::start(&self.web, &self.paths, &account, &ways, true, now)?;
                Ok(json!({"mode": "auto"}))
            }
            crate::renew::Decision::Hold(why) => {
                hub.renew_hold.insert(name.to_string(), why.into());
                Ok(json!({"mode": "manual", "hold": why}))
            }
            crate::renew::Decision::Idle => Ok(json!({"mode": "manual", "hold": "busy"})),
        }
    }

    /// Ask the user, once per account, to sign `name` in to claude.ai in the browser: only they
    /// can (a password or a code), and both the Claude in Chrome moves and the sign-in renewals
    /// wait for it.
    fn ask_web_sign_in(&mut self, name: &str) {
        if !self.sign_in_asked.insert(name.to_string()) {
            return;
        }
        let lang = self.lang();
        self.notify(
            &tr(&lang, "renew_sign_in_title"),
            &tr(&lang, "renew_sign_in_body").replace("{a}", &self.label(name)),
            false,
        );
    }

    /// A Claude in Chrome move failed (what it owes now was updated by `WebHub::end_cic`): what
    /// needs the user (claude.ai's sign-in: no saved session, or one claude.ai no longer accepts)
    /// is asked once per account.
    fn cic_failed(&mut self, data: &Value) {
        let Some(to) = data["account"].as_str().map(str::to_string) else {
            return;
        };
        let cause =
            serde_json::from_value(data["cause"].clone()).unwrap_or(crate::cic::Cause::Other);
        if cause == crate::cic::Cause::SignIn && self.sign_in_asked.insert(to.clone()) {
            let lang = self.lang();
            self.notify(
                &tr(&lang, "cic_sign_in_title"),
                &tr(&lang, "cic_sign_in_once_body").replace("{a}", &self.label(&to)),
                false,
            );
        }
    }

    /// Releases: checked at start, then every hour of wall-clock time (a laptop that slept all
    /// night checks as soon as it wakes), in the background.
    fn update_tick(&mut self) {
        if !self.settings.check_updates || self.update_busy.load(Ordering::SeqCst) {
            return;
        }
        let now = now_ms();
        let last = self.updates.lock().unwrap().checked_at.unwrap_or(0);
        if now - last.max(self.update_tried_ms) < 3_600_000 {
            return;
        }
        self.update_tried_ms = now;
        self.update_busy.store(true, Ordering::SeqCst);
        let (updates, busy) = (self.updates.clone(), self.update_busy.clone());
        std::thread::spawn(move || {
            let st = crate::update::check(env!("CARGO_PKG_VERSION"));
            updates.lock().unwrap().refresh(st);
            busy.store(false, Ordering::SeqCst);
        });
    }

    /// At start: the update that started this version (the service's own, or the « Update »
    /// button's) installed. The journal and the app say so.
    fn update_start(&mut self) {
        self.update_start_on(env!("CARGO_PKG_VERSION"));
    }

    fn update_start_on(&mut self, current: &str) {
        use crate::update::{self, Outcome};
        let Some(a) = update::load_attempt(&self.paths) else {
            return;
        };
        if update::outcome(&a, current, None, now_ms()) != Outcome::Installed {
            return;
        }
        let done = update::Attempt {
            to: current.into(),
            at_ms: now_ms(),
            failed: None,
            ..a
        };
        self.event(
            "update.installed",
            json!({"from": done.from, "to": done.to, "auto": done.auto}),
        );
        self.updates.lock().unwrap().installed = Some(done);
        let _ = std::fs::remove_file(update::attempt_file(&self.paths));
        let _ = std::fs::remove_file(update::exit_file(&self.paths));
    }

    /// Automatic updates: a newer release the check found is installed once nothing is under way
    /// (`update_blocker`), with the release's installer, as the « Update » button does. An update
    /// under way is followed until the service restarts on it, or reported failed.
    fn auto_update_tick(&mut self) {
        use crate::update::{self, Outcome};
        let now = now_ms();
        if now - self.update_auto_ms < 15_000 {
            return;
        }
        self.update_auto_ms = now;
        let mut attempt = update::load_attempt(&self.paths);
        if let Some(a) = attempt.clone().filter(|a| a.failed.is_none()) {
            let exit = std::fs::read_to_string(update::exit_file(&self.paths)).ok();
            match update::outcome(&a, env!("CARGO_PKG_VERSION"), exit.as_deref(), now) {
                Outcome::Running => return,
                // An update from an older version than this one: done with.
                Outcome::Installed => {
                    let _ = std::fs::remove_file(update::attempt_file(&self.paths));
                    attempt = None;
                }
                Outcome::Failed(why) => {
                    self.event(
                        "update.failed",
                        json!({"to": a.to, "why": why, "auto": a.auto,
                            "log": update::log_file(&self.paths)}),
                    );
                    let failed = update::Attempt {
                        failed: Some(why),
                        ..a
                    };
                    let _ = update::save_attempt(&self.paths, &failed);
                    attempt = Some(failed);
                    self.updates.lock().unwrap().installing = None;
                    self.publish();
                }
            }
        }
        if !self.settings.check_updates
            || !self.settings.auto_update
            || self.observe_only
            || !update::installed_copy()
        {
            return;
        }
        let st = self.updates.lock().unwrap().clone();
        let Some(to) = update::due(&st, attempt.as_ref(), now) else {
            return;
        };
        if let Some(what) = self.update_blocker() {
            if self.update_waits != Some(what) {
                self.update_waits = Some(what);
                log(&self.paths, "update.waits", json!({"to": to, "for": what}));
            }
            return;
        }
        self.update_waits = None;
        self.withdraw_stale_resumes(&to);
        let a = match update::begin(&self.paths, &to, true) {
            Ok(a) => a,
            Err(e) => {
                log(
                    &self.paths,
                    "update.error",
                    json!({"to": to, "error": format!("{e:#}")}),
                );
                return;
            }
        };
        self.updates.lock().unwrap().installing = Some(a.to.clone());
        self.event("update.installing", json!({"from": a.from, "to": a.to}));
        // The window shows it before the installer closes it.
        self.publish();
        let (paths, open_window) = (self.paths.clone(), app_running(&self.paths));
        std::thread::spawn(move || update::install(&paths, &a.to, open_window));
    }

    /// Remove a session from the list to resume; a request the mod may still hold (behind a
    /// dialog) is withdrawn from it.
    fn withdraw_resume(&mut self, s: &str) -> Option<Entry> {
        let e = self.resume.remove(s)?;
        if let Some(id) = e.request.clone().filter(|_| e.state != EntryState::Resumed) {
            let mut hub = self.mods.lock().unwrap();
            let q = hub.queue.entry(s.to_string()).or_default();
            q.retain(|c| c["type"] != "resume");
            q.push_back(json!({"type": "cancel", "id": id}));
        }
        Some(e)
    }

    /// Before an automatic update: the sessions that waited longer than `UPDATE_HOLD_MS` on the
    /// person or on an account are withdrawn from the list to resume, as « Dismiss » does, and
    /// the journal says so (the update would end the list anyway).
    fn withdraw_stale_resumes(&mut self, to: &str) {
        let now = now_ms();
        let stale: Vec<String> = self
            .resume
            .iter()
            .filter(|(_, e)| {
                matches!(
                    e.state,
                    EntryState::Waiting | EntryState::Ready | EntryState::NeedsYou
                ) && now - e.updated_ms >= UPDATE_HOLD_MS
            })
            .map(|(k, _)| k.clone())
            .collect();
        for k in stale {
            if let Some(e) = self.withdraw_resume(&k) {
                self.event(
                    "resume.withdrawn",
                    json!({"session": k, "title": e.title, "why": "update", "to": to}),
                );
            }
        }
    }

    /// What an automatic update waits for. Installing stops the service and the window, and with
    /// them a switch settling, a Claude in Chrome move, a resume (the sessions to resume, kept in
    /// memory), a sign-in (by hand or renewed), or the Claude Code mod's install.
    fn update_blocker(&self) -> Option<&'static str> {
        let now = now_ms();
        let settle = (self.settings.collect_seconds as i64 + 60) * 1000;
        if self
            .last_switch
            .as_ref()
            .is_some_and(|s| now - s.at_ms < settle)
            || !self.rechecks.is_empty()
            || self.art.lock().unwrap().busy
        {
            return Some("switch");
        }
        // A resume under way holds the update; one waiting on the person or on an account, for
        // a day at most (`UPDATE_HOLD_MS`).
        if self.resume.values().any(|e| match e.state {
            EntryState::Resumed | EntryState::Failed => false,
            EntryState::Waiting | EntryState::Ready | EntryState::NeedsYou => {
                now - e.updated_ms < UPDATE_HOLD_MS
            }
            EntryState::Pending | EntryState::Sending | EntryState::Sent => true,
        }) {
            return Some("resume");
        }
        if self
            .web
            .lock()
            .unwrap()
            .cic_flow
            .as_ref()
            .is_some_and(crate::web::moving)
        {
            return Some("claude_in_chrome");
        }
        if self.mods.lock().unwrap().working {
            return Some("claude_mod");
        }
        // A sign-in by hand, or one Claude Bascule renews (`renew.rs`: its `claude auth login`
        // and claude.ai's account in the browser, put back when it ends).
        if self.login.lock().unwrap().is_some()
            || crate::login::busy().is_some()
            || self
                .web
                .lock()
                .unwrap()
                .renew_flow
                .as_ref()
                .is_some_and(crate::renew::running)
        {
            return Some("sign_in");
        }
        None
    }

    fn web_view(&self) -> Value {
        let hub = self.web.lock().unwrap();
        let sessions: Vec<&str> = self
            .list
            .accounts
            .iter()
            .filter(|a| crate::web::has(&self.paths, &a.name))
            .map(|a| a.name.as_str())
            .collect();
        json!({"connected": hub.connected(now_ms()), "browser": hub.browser, "version": hub.version,
            "cic_account": hub.cic_account, "cic_flow": hub.cic_flow, "cdp": cdp_state(&hub), "a11y": hub.a11y_state,
            "cic_pending": hub.cic_pending, "cic_hold": hub.cic_hold,
            "account": hub.account, "unknown_email": hub.unknown_email, "last_error": hub.last_error,
            "pending": !hub.queue.is_empty(), "sessions": sessions,
            "extension_dir": crate::platform::extension_dir().map(|p| p.display().to_string())})
    }

    fn publish(&self) {
        let active = self.active();
        // Where each owed renewal stands (`renew_drive`): running, or why it waits, and its last
        // failure.
        let renewals: HashMap<String, Value> = {
            let hub = self.web.lock().unwrap();
            let running = hub
                .renew_flow
                .as_ref()
                .filter(|f| crate::renew::running(f))
                .map(|f| f.account.clone());
            hub.renew_pending
                .iter()
                .map(|(n, p)| {
                    (n.clone(), json!({"running": running.as_deref() == Some(n.as_str()),
                        "hold": hub.renew_hold.get(n), "cause": p.cause, "error": p.error, "next_ms": p.next_ms}))
                })
                .collect()
        };
        let accounts: Vec<Value> = self
            .list
            .accounts
            .iter()
            .map(|a| {
                let v = self.accounts.get(&a.name);
                // In demo mode the email never leaves the daemon unmasked.
                let shown_email = if self.settings.hide_emails { crate::config::mask_email(&a.email) } else { a.email.clone() };
                let has_alias = self.settings.display_names.get(&a.name).map(|s| !s.trim().is_empty()).unwrap_or(false);
                json!({
                    "name": a.name, "email": shown_email, "label": self.settings.label_for(&a.name, &a.email), "has_alias": has_alias,
                    "place": v.map(|v| json!(v.state.place)).unwrap_or(json!("unknown")),
                    "token": v.and_then(|v| v.state.token.as_ref()).map(|t| json!({"expires_at": t.expires_at, "refresh_expires_at": t.refresh_expires_at})),
                    // Its sign-in ended (why), or must be renewed by this time (ms): the card offers
                    // a new sign-in.
                    "ended": v.and_then(|v| v.state.ended.clone()),
                    "renew_by": v.and_then(|v| vault::renew_by(&v.state, now_ms(), self.settings.refresh_days_before)),
                    // A renewal owed: Claude Bascule signs it in again by itself (`renew.rs`).
                    "renew": renewals.get(&a.name),
                    // Plan tier (e.g. default_claude_max_20x): the mini-app greys the 5 h row on Max 20x.
                    "tier": v.and_then(|v| v.state.token.as_ref()).and_then(|t| t.tier.clone()).or_else(|| self.tiers.get(&a.name).cloned()),
                    "subscription": v.and_then(|v| v.state.token.as_ref()).and_then(|t| t.subscription.clone()),
                    "usage": v.and_then(|v| v.usage.clone()),
                    "usage_error": v.and_then(|v| v.usage_error.clone()),
                    "exhausted": self.exhausted.get(&a.name),
                    "in_rotation": engine::rotation(&self.settings, &self.list.accounts.iter().map(|x| x.name.clone()).collect::<Vec<_>>()).contains(&a.name),
                })
            })
            .collect();
        let models: HashMap<String, String> = self
            .models
            .iter()
            .map(|(k, (_, m))| (k.clone(), m.clone()))
            .collect();
        let sessions: Vec<Value> = self
            .sessions
            .values()
            .map(|s| {
                let model = models.get(&s.session).cloned();
                json!({"session": s.session, "title": s.title, "cwd": s.cwd, "status": s.status, "lastTurn": s.last_turn,
                    "dialog": s.waiting_for, "model": model, "interactive": s.interactive, "mod_version": s.mod_version})
            })
            .collect();
        let claude_mod = {
            let hub = self.mods.lock().unwrap();
            json!({"status": hub.status, "working": hub.working, "sessions": hub.sessions.len(),
                "version": env!("CARGO_PKG_VERSION"), "min_claude": crate::claude_mod::MIN_CLAUDE})
        };
        let v = json!({
            "at": now_ms(), "version": env!("CARGO_PKG_VERSION"), "observe_only": self.observe_only,
            "language": self.lang(), "system_language": crate::config::system_language(), "default_message": self.settings.resume_text(),
            "settings": self.settings, "active": active, "last_switch": self.last_switch,
            "waiting_return": self.waiting_return, "accounts": accounts, "sessions": sessions,
            "resume": self.resume.values().collect::<Vec<_>>(), "events": self.events, "claude_mod": claude_mod,
            "update": *self.updates.lock().unwrap(), "platform": std::env::consts::OS, "web": self.web_view(),
        });
        if let Ok(mut g) = self.shared.lock() {
            *g = v.clone();
        }
        let _ = crate::store::atomic_write(&self.paths.snapshot_file(), &v);
    }

    /// Keep Claude Code's "Continue, and don't ask again" answer written for every pair of the
    /// listed accounts (`vault::approve_moves`): at once when `now`, else once a minute, since a
    /// session that rewrites `.claude.json` from an older copy, a new account or a new sign-in
    /// can each leave one missing.
    fn approve_moves(&mut self, now: bool) {
        if !self.settings.continue_sessions || self.observe_only {
            return;
        }
        if !now
            && self
                .moves_at
                .is_some_and(|t| t.elapsed() < Duration::from_secs(60))
        {
            return;
        }
        self.moves_at = Some(Instant::now());
        match vault::approve_moves(&self.paths, &self.list) {
            Ok(added) => {
                self.moves_error = None;
                if added > 0 {
                    self.event("moves.approved", json!({"added": added}));
                }
            }
            Err(e) => {
                let e = format!("{e:#}");
                if self.moves_error.as_deref() != Some(e.as_str()) {
                    self.event("error", json!({"where": "approve_moves", "error": e}));
                    self.moves_error = Some(e);
                }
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

    /// At start: an installed mod follows this version; then its status, for the app.
    fn mod_start(&self) {
        let paths = self.paths.clone();
        let mods = self.mods.clone();
        std::thread::spawn(move || {
            mods.lock().unwrap().working = true;
            let st = crate::claude_mod::sync(&paths);
            log(&paths, "claude_mod.status", json!(st));
            let mut hub = mods.lock().unwrap();
            hub.status = Some(st);
            hub.working = false;
        });
    }

    /// What the browser side noted (the Connector, the Claude in Chrome moves, the sign-in
    /// renewals): acted on, then logged.
    fn take_web_notes(&mut self) {
        let notes: Vec<(String, Value)> = self.web.lock().unwrap().notes.drain(..).collect();
        for (kind, data) in notes {
            // claude.ai newly signed in with an account: the sign-in a Claude in Chrome move
            // waited for is done, it may follow at once. Not when the move itself put claude.ai
            // on it (that would start a failed move again at once).
            if kind == "web.account" {
                self.web_tried = None;
                let by_move = data["cic_move"].as_bool().unwrap_or(false);
                if let Some(a) = data["account"].as_str().filter(|_| !by_move) {
                    self.sign_in_asked.remove(a);
                    let mut hub = self.web.lock().unwrap();
                    if let Some(p) = hub
                        .cic_pending
                        .as_mut()
                        .filter(|p| p.to == a && p.cause == Some(crate::cic::Cause::SignIn))
                    {
                        p.solved(now_ms());
                    }
                    if let Some(p) = hub
                        .renew_pending
                        .get_mut(a)
                        .filter(|p| p.cause == Some(crate::cic::Cause::SignIn))
                    {
                        p.solved(now_ms());
                    }
                }
            }
            if kind == "cic.failed" {
                self.cic_failed(&data);
            }
            // A renewal finished: the active account's new sign-in moves into Claude Code's
            // place; where each account stands is looked at again (its card no longer asks to
            // renew) and the account is read at the next turn.
            if kind == "renew.done" {
                if let Some(a) = data["account"].as_str().map(str::to_string) {
                    let _ = self.adopt_login(&a);
                    self.handle(Cmd::Restate);
                    self.read_at.remove(&a);
                }
            }
            if kind == "renew.failed" && data["cause"].as_str() == Some("sign_in") {
                if let Some(a) = data["account"].as_str().map(str::to_string) {
                    self.ask_web_sign_in(&a);
                }
            }
            if kind == "artifacts.republished" || kind == "artifacts.failed" {
                let lang = self.lang();
                let to = data["to"].as_str().unwrap_or_default().to_string();
                let (title, body) = if kind == "artifacts.failed" {
                    (
                        tr(&lang, "art_failed"),
                        data["error"].as_str().unwrap_or_default().to_string(),
                    )
                } else {
                    let n = data["items"].as_array().map(Vec::len).unwrap_or(0);
                    (
                        tr(&lang, "art_title"),
                        tr(&lang, "art_body")
                            .replace("{n}", &n.to_string())
                            .replace("{a}", &self.label(&to)),
                    )
                };
                self.notify(&title, &body, false);
            }
            if kind == "cic.sign_in" {
                let to = data["account"].as_str().unwrap_or_default().to_string();
                self.sign_in_asked.insert(to.clone());
                let lang = self.lang();
                self.notify(
                    &tr(&lang, "cic_sign_in_title"),
                    &tr(&lang, "cic_sign_in_body").replace("{a}", &self.label(&to)),
                    false,
                );
            }
            self.event(&kind, data);
        }
    }

    pub fn run(&mut self, stop: &dyn Fn() -> bool) -> anyhow::Result<()> {
        crate::store::private_dir(&self.paths.state)?;
        if let Ok(fixed) = vault::heal(&self.paths, &self.list) {
            if !fixed.is_empty() {
                self.event("heal", json!({"removed_copies": fixed}));
            }
        }
        self.event("daemon.start", json!({"version": env!("CARGO_PKG_VERSION"), "observe_only": self.observe_only, "settings": self.settings}));
        self.update_start();
        // First run: the account Claude Code is signed in with becomes the first account.
        if self.list.accounts.is_empty() {
            if let Some(email) = self.paths.main.email() {
                if self.list.add(&email).is_ok()
                    && self.list.save(&self.paths.accounts_file()).is_ok()
                {
                    self.event("accounts.imported", json!({"email": email}));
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
            self.renew_drive();
            self.approve_moves(false);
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
                self.approve_moves(true);
            }
            self.publish();
            self.wait();
        }
        self.event("daemon.stop", json!({}));
        Ok(())
    }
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

/// The browser's remote debugging as the app shows it.
fn cdp_state(hub: &crate::web::WebHub) -> String {
    match hub.cdp_state.as_str() {
        "connected" | "connecting" => hub.cdp_state.clone(),
        _ if crate::cdp::endpoint().is_none() => "off".into(),
        "" | "off" => "available".into(),
        other => other.into(),
    }
}

/// A switch whose artifacts are to be published again.
struct ArtRequest {
    from: Option<String>,
    to: String,
    transcripts: Vec<std::path::PathBuf>,
}

#[derive(Default)]
struct ArtQueue {
    busy: bool,
    next: Option<ArtRequest>,
}

/// Publishes the open sessions' artifacts under the account switched to (`artifacts.rs`), then
/// the next switch waiting, if any; reports through the browser hub's notes (journal and
/// notification).
fn artifacts_worker(
    art: Arc<Mutex<ArtQueue>>,
    web: Arc<Mutex<crate::web::WebHub>>,
    paths: Paths,
    list: AccountList,
) {
    use crate::artifacts::{plan, republish, scan, timeline, Copy, Registry};
    let note = |kind: &str, data: Value| {
        web.lock()
            .unwrap()
            .notes
            .push_back((kind.to_string(), data))
    };
    let active = || vault::active_account(&paths, &list).map(|a| a.name.clone());
    loop {
        // Let the switch settle first (it is checked again 3 and 10 s after).
        std::thread::sleep(Duration::from_secs(20));
        let req = {
            let mut q = art.lock().unwrap();
            let r = q.next.take();
            if r.is_none() {
                q.busy = false;
            }
            r
        };
        let Some(req) = req else { return };
        if active().as_deref() != Some(req.to.as_str()) {
            continue;
        }
        let found: Vec<_> = req.transcripts.iter().flat_map(|t| scan(t)).collect();
        let reg_path = paths.state.join("artifacts.json");
        let mut reg = Registry::load(&reg_path);
        let jobs = plan(&found, &reg, &timeline(&paths), &req.to, &req.to);
        if jobs.is_empty() {
            continue;
        }
        match republish(
            &jobs,
            &paths.state.join("republish"),
            Duration::from_secs(900),
        ) {
            Ok(done) => {
                // A switch during the run leaves the copies' owner unknown: not recorded then.
                if active().as_deref() == Some(req.to.as_str()) {
                    for d in &done {
                        reg.copies.push(Copy {
                            origin: d.origin.clone(),
                            url: d.url.clone(),
                            account: req.to.clone(),
                            at_ms: now_ms(),
                        });
                    }
                    let _ = reg.save(&reg_path);
                }
                note(
                    "artifacts.republished",
                    json!({"from": req.from, "to": req.to, "items": done, "missed": jobs.len() - done.len()}),
                );
            }
            Err(e) => note(
                "artifacts.failed",
                json!({"to": req.to, "count": jobs.len(), "error": format!("{e:#}")}),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::Window;
    use std::path::PathBuf;

    /// A scratch folder removed at the end of the test.
    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn oauth(rt: &str) -> Value {
        json!({"accessToken": format!("A-{rt}"), "refreshToken": rt, "expiresAt": 4102444800000_i64,
            "refreshTokenExpiresAt": 4102444800000_i64})
    }

    fn usage(ws: &[(&str, f64)]) -> Usage {
        Usage {
            fetched_at: now_ms(),
            windows: ws
                .iter()
                .map(|(n, p)| Window {
                    name: n.to_string(),
                    percent: *p,
                    resets_at: None,
                    active: false,
                    severity: None,
                })
                .collect(),
            resets: None,
        }
    }

    /// Two accounts in throwaway folders: perso is active, pro rests in the vault with room.
    /// Nothing reaches the network, the browser, the desktop or the mini-app.
    fn daemon(tag: &str, auto_send: bool) -> (Daemon, Tmp) {
        let root =
            std::env::temp_dir().join(format!("bascule-daemon-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let tmp = Tmp(root.clone());
        let mut p = Paths::from_env();
        p.home = root.join("home");
        p.state = root.join("state");
        p.vault = root.join("state/accounts");
        p.config_dir = root.join("config");
        p.files_only = true;
        p.claude_config = Some(root.join("main"));
        p.main = crate::store::Slot::config_dir(root.join("main")).files_only();
        std::fs::create_dir_all(&p.state).unwrap();
        // The mini-app counts as open: nothing starts it.
        std::fs::write(p.state.join("app.pid"), std::process::id().to_string()).unwrap();
        let mut list = AccountList::default();
        list.add("perso@example.com").unwrap();
        list.add("pro@example.com").unwrap();
        list.save(&p.accounts_file()).unwrap();
        p.main.set_oauth(Some(&oauth("RT-perso"))).unwrap();
        p.main
            .set_account(Some(&json!({"emailAddress": "perso@example.com"})))
            .unwrap();
        let pro = p.account_slot("pro");
        pro.set_oauth(Some(&oauth("RT-pro"))).unwrap();
        pro.set_account(Some(&json!({"emailAddress": "pro@example.com"})))
            .unwrap();
        let settings = Settings {
            notify: false,
            web_follow: false,
            cic_follow: false,
            read_resets: false,
            auto_send,
            collect_seconds: 0,
            spontaneous_restart_seconds: 0,
            ..Default::default()
        };
        let (_tx, rx) = std::sync::mpsc::channel();
        let mut d = Daemon::new(
            p,
            list,
            settings,
            false,
            Arc::new(Mutex::new(json!({}))),
            rx,
        );
        d.handle(Cmd::Restate);
        for n in ["perso", "pro"] {
            d.read_at.insert(n.into(), Instant::now());
            d.backoff
                .insert(n.into(), Instant::now() + Duration::from_secs(3600));
        }
        d.accounts.get_mut("pro").unwrap().usage =
            Some(usage(&[("five_hour", 10.0), ("seven_day", 20.0)]));
        d.accounts.get_mut("perso").unwrap().usage =
            Some(usage(&[("five_hour", 100.0), ("seven_day", 40.0)]));
        (d, tmp)
    }

    fn hello(d: &Daemon, id: &str, interactive: bool) {
        let now = now_ms();
        let mut hub = d.mods.lock().unwrap();
        hub.report(
            &json!({"kind": "hello", "session": id, "title": "Fix the login", "cwd": "/w",
                "interactive": interactive, "status": "busy", "busy_at_ms": now - 60_000}),
            now,
        );
    }

    fn limit(d: &mut Daemon, id: &str, at: i64) -> Value {
        let (tx, rx) = std::sync::mpsc::channel();
        d.handle(Cmd::ModLimit {
            session: id.into(),
            claim: Some("five_hour".into()),
            resets_at_ms: Some(at + 3_600_000),
            at_ms: at,
            reply: tx,
        });
        rx.recv().unwrap().unwrap()
    }

    fn state(d: &Daemon, id: &str) -> EntryState {
        d.resume[id].state.clone()
    }

    #[test]
    fn a_limit_switches_and_the_mod_resumes_the_session() {
        let (mut d, _t) = daemon("switch", true);
        hello(&d, "s1", true);
        d.mod_tick();
        let at = now_ms();
        let r = limit(&mut d, "s1", at);
        assert_eq!(r["switched"], true, "{r}");
        assert_eq!(r["to"], "pro");
        assert!(
            r["message"].as_str().unwrap().contains("pro@example.com"),
            "{r}"
        );
        // Claude Bascule takes the session on: the mod answers Claude Code's usage-limit menu
        // with the message, and says where Claude Code's own choices are.
        let menu = r["menu"].as_str().unwrap();
        assert!(menu.starts_with(r["message"].as_str().unwrap()), "{r}");
        assert!(menu.ends_with("/rate-limit-options."), "{r}");
        assert_eq!(d.active().as_deref(), Some("pro"));
        assert_eq!(d.exhausted["perso"].windows, vec!["five_hour".to_string()]);
        // The same limit reported twice changes nothing, as does a second report of the same stop
        // (no turn started since: the StopFailure hook and turn.complete both saw it).
        assert_eq!(limit(&mut d, "s1", at)["reason"], "duplicate");
        assert_eq!(limit(&mut d, "s1", at + 1)["reason"], "duplicate");
        // Collected, then sent through the mod (auto_send).
        assert_eq!(state(&d, "s1"), EntryState::Pending);
        d.process_resume();
        assert_eq!(state(&d, "s1"), EntryState::Sending);
        d.process_resume();
        assert_eq!(state(&d, "s1"), EntryState::Sent);
        let cmd = d.mods.lock().unwrap().next("s1", now_ms()).unwrap();
        assert_eq!(cmd["type"], "resume");
        assert_eq!(cmd["text"], d.settings.resume_text());
        let id = cmd["id"].as_str().unwrap().to_string();
        // Nothing else waits: the request is made once.
        d.process_resume();
        assert_eq!(d.mods.lock().unwrap().next("s1", now_ms()), None);
        // The mod submits it and the turn starts.
        {
            let mut hub = d.mods.lock().unwrap();
            hub.report(
                &json!({"kind": "resume", "session": "s1", "id": id, "outcome": "sent"}),
                now_ms(),
            );
            hub.report(
                &json!({"kind": "state", "session": "s1", "status": "busy", "at_ms": at + 5}),
                now_ms(),
            );
        }
        d.mod_tick();
        d.process_resume();
        assert_eq!(state(&d, "s1"), EntryState::Resumed);
    }

    #[test]
    fn with_no_account_left_the_session_waits_for_one_to_come_back() {
        let (mut d, _t) = daemon("wait", true);
        d.accounts.get_mut("pro").unwrap().usage =
            Some(usage(&[("five_hour", 100.0), ("seven_day", 20.0)]));
        hello(&d, "s1", true);
        d.mod_tick();
        let r = limit(&mut d, "s1", now_ms());
        assert_eq!(r["reason"], "none_available", "{r}");
        assert!(r["message"].as_str().is_some());
        // Resumed when an account comes back: the menu does not hold the session meanwhile.
        assert!(r["menu"].as_str().is_some(), "{r}");
        assert_eq!(d.active().as_deref(), Some("perso"));
        d.process_resume();
        assert_eq!(state(&d, "s1"), EntryState::Waiting);
        assert_eq!(d.mods.lock().unwrap().next("s1", now_ms()), None);
        // The active account's window resets: Claude Code continues the session by itself, so
        // Claude Bascule waits for that first, and sends nothing when it comes.
        d.exhausted.clear();
        d.waiting_return = None;
        d.process_resume();
        assert_eq!(state(&d, "s1"), EntryState::Pending);
        assert!(d.resume["s1"].ready_at_ms >= now_ms() + (OWN_CONTINUE_WAIT_S - 1) * 1000);
        d.process_resume();
        assert_eq!(state(&d, "s1"), EntryState::Pending);
        d.mods.lock().unwrap().report(
            &json!({"kind": "state", "session": "s1", "status": "busy", "at_ms": now_ms() + 1}),
            now_ms(),
        );
        d.mod_tick();
        d.process_resume();
        assert_eq!(state(&d, "s1"), EntryState::Resumed);
        assert_eq!(d.mods.lock().unwrap().next("s1", now_ms()), None);
    }

    #[test]
    fn with_no_account_left_the_session_is_resumed_when_claude_code_does_not() {
        let (mut d, _t) = daemon("wait-send", true);
        d.accounts.get_mut("pro").unwrap().usage =
            Some(usage(&[("five_hour", 100.0), ("seven_day", 20.0)]));
        hello(&d, "s1", true);
        d.mod_tick();
        limit(&mut d, "s1", now_ms());
        d.process_resume();
        assert_eq!(state(&d, "s1"), EntryState::Waiting);
        d.exhausted.clear();
        d.waiting_return = None;
        d.process_resume();
        assert_eq!(state(&d, "s1"), EntryState::Pending);
        // The wait is over and the session did not start: Claude Bascule resumes it.
        d.resume.get_mut("s1").unwrap().ready_at_ms = now_ms();
        d.process_resume();
        d.process_resume();
        assert_eq!(state(&d, "s1"), EntryState::Sent);
        assert_eq!(
            d.mods.lock().unwrap().next("s1", now_ms()).unwrap()["type"],
            "resume"
        );
    }

    #[test]
    fn without_auto_send_the_user_resumes_it_by_hand() {
        let (mut d, _t) = daemon("manual", false);
        hello(&d, "s1", true);
        d.mod_tick();
        limit(&mut d, "s1", now_ms());
        d.process_resume();
        assert_eq!(state(&d, "s1"), EntryState::Ready);
        d.process_resume();
        assert_eq!(d.mods.lock().unwrap().next("s1", now_ms()), None);
        let (tx, rx) = std::sync::mpsc::channel();
        let texts = BTreeMap::from([("s1".to_string(), "Go on.".to_string())]);
        d.handle(Cmd::Send {
            sessions: vec!["s1".into()],
            texts,
            reply: tx,
        });
        rx.recv().unwrap().unwrap();
        assert_eq!(state(&d, "s1"), EntryState::Sent);
        let cmd = d.mods.lock().unwrap().next("s1", now_ms()).unwrap();
        assert_eq!(cmd["text"], "Go on.");
        // A prompt waits on the person: the mod sends nothing and says so.
        d.mods.lock().unwrap().report(
            &json!({"kind": "resume", "session": "s1", "id": cmd["id"], "outcome": "needs_you", "note": "permission prompt"}),
            now_ms(),
        );
        d.mod_tick();
        assert_eq!(state(&d, "s1"), EntryState::NeedsYou);
        assert_eq!(d.resume["s1"].note.as_deref(), Some("permission prompt"));
        // Sent again by hand: a new request, which Claude Code refuses.
        let (tx, rx) = std::sync::mpsc::channel();
        d.handle(Cmd::Send {
            sessions: vec!["s1".into()],
            texts: BTreeMap::new(),
            reply: tx,
        });
        rx.recv().unwrap().unwrap();
        let again = d.mods.lock().unwrap().next("s1", now_ms()).unwrap();
        assert_ne!(again["id"], cmd["id"]);
        d.mods.lock().unwrap().report(
            &json!({"kind": "resume", "session": "s1", "id": again["id"], "outcome": "refused", "note": "stopped"}),
            now_ms(),
        );
        d.mod_tick();
        assert_eq!(state(&d, "s1"), EntryState::Failed);
    }

    #[test]
    fn headless_and_vanished_sessions_are_not_offered() {
        let (mut d, _t) = daemon("gone", true);
        hello(&d, "p1", false);
        hello(&d, "s1", true);
        d.mod_tick();
        let at = now_ms();
        let r = limit(&mut d, "p1", at);
        // A headless run (claude -p) is not resumed; its limit still counts for the account.
        assert!(!d.resume.contains_key("p1"));
        assert_eq!(d.active().as_deref(), Some("pro"));
        assert_eq!(r["menu"], Value::Null, "{r}");
        // A limit from a session the mod never introduced: handled, nothing to resume.
        let r = limit(&mut d, "unknown", at + 1);
        assert!(!d.resume.contains_key("unknown"));
        assert_eq!(r["menu"], Value::Null, "{r}");
        // s1 stopped later, as a straggler of the old account: listed, no second switch, and
        // told where Claude Bascule went.
        let r = limit(&mut d, "s1", at + 2);
        assert!(d.resume.contains_key("s1"));
        assert_eq!(r["reason"], "already_switched", "{r}");
        assert!(
            r["message"].as_str().unwrap().contains("pro@example.com"),
            "{r}"
        );
        assert!(r["menu"].as_str().is_some(), "{r}");
        // Its link goes silent: it leaves the list.
        d.mods
            .lock()
            .unwrap()
            .sessions
            .get_mut("s1")
            .unwrap()
            .seen_ms = 0;
        d.mod_tick();
        assert!(!d.resume.contains_key("s1"));
        assert!(!d.sessions.contains_key("s1"));
    }

    /// What Claude Code (2.1.352) leaves once a sign-in's 30 days are over.
    fn ended() -> Value {
        json!({"expiresAt": 0, "loginEnded": "time_limit", "refreshTokenExpiresAt": 1_700_000_000_000_i64,
            "subscriptionType": "max", "rateLimitTier": "default_claude_max_20x", "scopes": ["user:inference"],
            "accountUuid": "u", "organizationUuid": "o"})
    }

    fn published(d: &Daemon, name: &str) -> Value {
        d.publish();
        let v = d.shared.lock().unwrap().clone();
        v["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["name"] == name)
            .unwrap()
            .clone()
    }

    #[test]
    fn a_resting_sign_in_that_ended_is_signed_out_and_never_picked() {
        let (mut d, _t) = daemon("ended", false);
        d.paths
            .account_slot("pro")
            .set_oauth(Some(&ended()))
            .unwrap();
        // Read like any resting account: Claude Code is not run (no refresh token, nothing to
        // refresh), no quota is read, and the numbers kept from before are dropped.
        d.read_account("pro");
        let v = &d.accounts["pro"];
        assert_eq!(v.state.place, Where::SignedOut);
        assert_eq!(v.state.ended.as_deref(), Some("time_limit"));
        assert!(v.usage.is_none());
        let c = d.candidates(Duration::from_secs(3600));
        assert!(c.iter().all(|c| !c.available));
        // The active account at its wall finds nowhere to go.
        d.settings.switch_on_limit = true;
        d.after_active_read("perso");
        assert_eq!(d.active().as_deref(), Some("perso"));
        // A manual switch is refused, and says why.
        let e = d.do_switch("pro", "manual", true).unwrap_err().to_string();
        assert!(e.contains("sign-in ended"), "{e}");
        let a = published(&d, "pro");
        assert_eq!(a["place"], "signed_out");
        assert_eq!(a["ended"], "time_limit");
        assert_eq!(a["renew_by"], Value::Null);
        assert_eq!(a["tier"], "default_claude_max_20x");
    }

    #[test]
    fn when_the_active_sign_in_ended_the_automatic_switch_moves_claude_code_away() {
        let (mut d, _t) = daemon("ended-active", false);
        d.paths.main.set_oauth(Some(&ended())).unwrap();
        d.read_account("perso");
        assert_eq!(d.accounts["perso"].state.place, Where::SignedOut);
        // Off: nothing moves, the card says it.
        d.settings.auto_switch = false;
        d.after_active_read("perso");
        assert_eq!(d.active().as_deref(), Some("perso"));
        d.settings.auto_switch = true;
        d.after_active_read("perso");
        assert_eq!(d.active().as_deref(), Some("pro"));
        assert_eq!(
            d.paths.main.oauth().unwrap().unwrap()["refreshToken"],
            "RT-pro"
        );
        assert_eq!(
            d.last_switch.as_ref().unwrap().reason,
            "signed_out: time_limit"
        );
        // perso's entry keeps why its sign-in ended.
        let st = vault::states(&d.paths, &d.list).unwrap();
        assert_eq!(st[0].ended.as_deref(), Some("time_limit"));
    }

    #[test]
    fn a_renewal_is_asked_three_days_ahead_and_lands_in_the_right_place() {
        let (mut d, _t) = daemon("renew", false);
        let soon = now_ms() + 2 * 86_400_000;
        let mut o = oauth("RT-perso");
        o["refreshTokenExpiresAt"] = json!(soon);
        d.paths.main.set_oauth(Some(&o)).unwrap();
        d.handle(Cmd::Restate);
        assert_eq!(published(&d, "perso")["renew_by"], soon);
        assert_eq!(published(&d, "pro")["renew_by"], Value::Null);
        // A new sign-in of the active account lands in its (empty) vault entry; the service
        // moves it into Claude Code's place and clears the entry.
        let entry = d.paths.account_slot("perso");
        entry.set_oauth(Some(&oauth("RT-perso-2"))).unwrap();
        entry
            .set_account(Some(&json!({"emailAddress": "perso@example.com"})))
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        d.handle(Cmd::AdoptLogin {
            account: "perso".into(),
            reply: tx,
        });
        assert_eq!(rx.recv().unwrap().unwrap()["adopted"], "perso");
        assert_eq!(
            d.paths.main.oauth().unwrap().unwrap()["refreshToken"],
            "RT-perso-2"
        );
        assert!(entry.oauth().unwrap().is_none(), "one live copy");
        d.handle(Cmd::Restate);
        assert_eq!(published(&d, "perso")["renew_by"], Value::Null);
        // A switch ran before the service moved a new sign-in: it stays with its account,
        // and the account now in Claude Code's place keeps its own tokens.
        d.do_switch("pro", "manual", true).unwrap();
        entry.set_oauth(Some(&oauth("RT-perso-3"))).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        d.handle(Cmd::AdoptLogin {
            account: "perso".into(),
            reply: tx,
        });
        assert_eq!(rx.recv().unwrap().unwrap()["adopted"], false);
        assert_eq!(
            d.paths.main.oauth().unwrap().unwrap()["refreshToken"],
            "RT-pro"
        );
        assert_eq!(
            entry.oauth().unwrap().unwrap()["refreshToken"],
            "RT-perso-3"
        );
    }

    #[test]
    fn with_automatic_switching_off_claude_codes_menu_stays() {
        let (mut d, _t) = daemon("auto-off", true);
        d.settings.switch_on_limit = false;
        hello(&d, "s1", true);
        d.mod_tick();
        let r = limit(&mut d, "s1", now_ms());
        assert_eq!(r["reason"], "auto_off", "{r}");
        assert_eq!(r["menu"], Value::Null, "{r}");
    }

    #[test]
    fn a_resume_held_behind_the_limit_menu_is_shown_then_confirmed() {
        let (mut d, _t) = daemon("menu", true);
        hello(&d, "s1", true);
        d.mod_tick();
        let at = now_ms();
        limit(&mut d, "s1", at);
        d.process_resume();
        d.process_resume();
        let cmd = d.mods.lock().unwrap().next("s1", now_ms()).unwrap();
        // Claude Code's usage-limit menu holds the session: the mod waits and says so.
        d.mods.lock().unwrap().report(
            &json!({"kind": "resume", "session": "s1", "id": cmd["id"], "outcome": "needs_you", "note": "limit_menu"}),
            now_ms(),
        );
        d.mod_tick();
        assert_eq!(state(&d, "s1"), EntryState::NeedsYou);
        let note = d.resume["s1"].note.clone().unwrap();
        assert_eq!(note, tr(&d.lang(), "limit_menu_open"));
        let journal = d
            .events
            .iter()
            .rev()
            .find(|e| e["kind"] == "resume.needs_you");
        assert_eq!(journal.unwrap()["data"]["dialog"], json!(note));
        // Nothing times out while it waits on the person.
        d.resume.get_mut("s1").unwrap().updated_ms = 0;
        d.process_resume();
        assert_eq!(state(&d, "s1"), EntryState::NeedsYou);
        // The menu closed: the mod sent it, and the next turn confirms it.
        d.mods.lock().unwrap().report(
            &json!({"kind": "resume", "session": "s1", "id": cmd["id"], "outcome": "sent"}),
            now_ms(),
        );
        d.mod_tick();
        assert_eq!(state(&d, "s1"), EntryState::Sent);
        assert_eq!(d.resume["s1"].note, None);
        d.mods.lock().unwrap().report(
            &json!({"kind": "state", "session": "s1", "status": "busy", "at_ms": at + 5}),
            now_ms(),
        );
        d.mod_tick();
        d.process_resume();
        assert_eq!(state(&d, "s1"), EntryState::Resumed);
    }

    #[test]
    fn a_sent_resume_that_never_starts_is_reported() {
        let (mut d, _t) = daemon("confirm", true);
        hello(&d, "s1", true);
        d.mod_tick();
        limit(&mut d, "s1", now_ms());
        d.process_resume();
        d.process_resume();
        assert_eq!(state(&d, "s1"), EntryState::Sent);
        d.resume.get_mut("s1").unwrap().updated_ms = now_ms() - 60_000;
        d.process_resume();
        assert_eq!(state(&d, "s1"), EntryState::Failed);
        assert!(d.events.iter().any(|e| e["kind"] == "resume.failed"));
    }

    #[test]
    fn dismissing_a_held_resume_withdraws_it_from_the_mod() {
        let (mut d, _t) = daemon("dismiss", true);
        hello(&d, "s1", true);
        d.mod_tick();
        limit(&mut d, "s1", now_ms());
        d.process_resume();
        d.process_resume();
        let cmd = d.mods.lock().unwrap().next("s1", now_ms()).unwrap();
        d.mods.lock().unwrap().report(
            &json!({"kind": "resume", "session": "s1", "id": cmd["id"], "outcome": "needs_you", "note": "limit_menu"}),
            now_ms(),
        );
        d.mod_tick();
        let (tx, rx) = std::sync::mpsc::channel();
        d.handle(Cmd::Dismiss {
            sessions: vec!["s1".into()],
            reply: tx,
        });
        rx.recv().unwrap().unwrap();
        assert!(!d.resume.contains_key("s1"));
        let cancel = d.mods.lock().unwrap().next("s1", now_ms()).unwrap();
        assert_eq!(cancel, json!({"type": "cancel", "id": cmd["id"]}));
        assert_eq!(d.mods.lock().unwrap().next("s1", now_ms()), None);
    }

    #[test]
    fn a_session_gone_before_its_resume_is_in_the_journal() {
        let (mut d, _t) = daemon("not-connected", true);
        hello(&d, "s1", true);
        d.mod_tick();
        limit(&mut d, "s1", now_ms());
        d.process_resume();
        // The session's link stops just before the request goes.
        d.sessions.remove("s1");
        d.process_resume();
        assert_eq!(state(&d, "s1"), EntryState::Failed);
        let failed = d.events.iter().rev().find(|e| e["kind"] == "resume.failed");
        assert_eq!(failed.unwrap()["data"]["why"], "not connected");
    }

    fn events_of<'a>(d: &'a Daemon, kind: &str) -> Vec<&'a Value> {
        d.events.iter().filter(|e| e["kind"] == kind).collect()
    }

    fn entry(session: &str, state: EntryState, updated_ms: i64) -> Entry {
        Entry {
            session: session.into(),
            title: format!("title of {session}"),
            cwd: None,
            blocked_at_ms: 0,
            limit_kind: None,
            state,
            text: None,
            ready_at_ms: 0,
            updated_ms,
            note: None,
            sends: 0,
            request: None,
            account: None,
        }
    }

    #[test]
    fn an_update_withdraws_a_resume_that_waited_a_day_and_keeps_the_others() {
        let (mut d, _t) = daemon("upd-stale", false);
        let old = now_ms() - UPDATE_HOLD_MS - 1000;
        d.resume
            .insert("ready".into(), entry("ready", EntryState::Ready, old));
        // Held behind a dialog in the session: its request is withdrawn from the mod too.
        let mut held = entry("held", EntryState::NeedsYou, old);
        held.request = Some("held.1".into());
        d.resume.insert("held".into(), held);
        d.resume
            .insert("waiting".into(), entry("waiting", EntryState::Waiting, old));
        d.resume
            .insert("fresh".into(), entry("fresh", EntryState::Ready, now_ms()));
        d.resume
            .insert("sent".into(), entry("sent", EntryState::Sent, old));
        d.withdraw_stale_resumes("0.99.0");
        let left: Vec<&str> = d.resume.keys().map(String::as_str).collect();
        assert_eq!(left, vec!["fresh", "sent"]);
        let ev = events_of(&d, "resume.withdrawn");
        assert_eq!(ev.len(), 3);
        assert!(ev
            .iter()
            .all(|e| e["data"]["why"] == "update" && e["data"]["to"] == "0.99.0"));
        let hub = d.mods.lock().unwrap();
        assert_eq!(
            hub.queue["held"].back().unwrap(),
            &json!({"type": "cancel", "id": "held.1"})
        );
    }

    #[test]
    fn the_service_says_the_update_installed() {
        let (mut d, _t) = daemon("upd-installed", false);
        // Builds from source are 0.0.0: the release sets the version.
        let current = "0.17.0";
        crate::update::save_attempt(
            &d.paths,
            &crate::update::Attempt {
                from: "0.16.1".into(),
                to: current.into(),
                at_ms: now_ms() - 60_000,
                auto: true,
                failed: None,
            },
        )
        .unwrap();
        // The same version as before: not installed (yet).
        d.update_start_on("0.16.1");
        assert!(events_of(&d, "update.installed").is_empty());
        d.update_start_on(current);
        let done = d.updates.lock().unwrap().installed.clone().unwrap();
        assert_eq!(
            (done.from.as_str(), done.to.as_str(), done.auto),
            ("0.16.1", current, true)
        );
        let ev = events_of(&d, "update.installed");
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0]["data"]["to"], current);
        assert!(crate::update::load_attempt(&d.paths).is_none());
        // A later check keeps it for the app's « updated to ».
        d.updates
            .lock()
            .unwrap()
            .refresh(crate::update::UpdateState::default());
        assert!(d.updates.lock().unwrap().installed.is_some());
        // Nothing to say at the next start.
        d.update_start_on(current);
        assert_eq!(events_of(&d, "update.installed").len(), 1);
    }

    #[test]
    fn an_update_that_did_not_install_is_reported_once() {
        let (mut d, _t) = daemon("upd-failed", false);
        let a = crate::update::begin(&d.paths, "99.0.0", true).unwrap();
        d.updates.lock().unwrap().installing = Some(a.to.clone());
        // The installer runs: nothing to say.
        d.auto_update_tick();
        assert!(events_of(&d, "update.failed").is_empty());
        // The service restarted on the same version: not installed.
        d.update_start();
        assert!(events_of(&d, "update.installed").is_empty());
        // The installer stopped (a download that does not match its checksum, for one).
        std::fs::write(crate::update::exit_file(&d.paths), "1\n").unwrap();
        d.update_auto_ms = 0;
        d.auto_update_tick();
        let ev = events_of(&d, "update.failed");
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0]["data"]["to"], "99.0.0");
        assert_eq!(ev[0]["data"]["why"], "the installer stopped (exit code 1)");
        assert!(d.updates.lock().unwrap().installing.is_none());
        let kept = crate::update::load_attempt(&d.paths).unwrap();
        assert!(kept.failed.is_some());
        // Not reported again, and that version is not due again today.
        d.update_auto_ms = 0;
        d.auto_update_tick();
        assert_eq!(events_of(&d, "update.failed").len(), 1);
        let st = crate::update::UpdateState {
            current: env!("CARGO_PKG_VERSION").into(),
            latest: Some("99.0.0".into()),
            available: true,
            ..Default::default()
        };
        assert_eq!(crate::update::due(&st, Some(&kept), now_ms()), None);
    }

    #[test]
    fn an_update_waits_for_a_switch_a_resume_a_move_or_the_mod() {
        let (mut d, _t) = daemon("upd-waits", false);
        assert_eq!(d.update_blocker(), None);
        d.last_switch = Some(SwitchInfo {
            at_ms: now_ms(),
            from: Some("perso".into()),
            to: "pro".into(),
            reason: "limit".into(),
            manual: false,
        });
        assert_eq!(d.update_blocker(), Some("switch"));
        d.last_switch.as_mut().unwrap().at_ms = now_ms() - 10 * 60_000;
        assert_eq!(d.update_blocker(), None);
        // A session to resume, even one waiting for the person to send it.
        for state in [
            EntryState::Waiting,
            EntryState::Pending,
            EntryState::Ready,
            EntryState::Sending,
            EntryState::Sent,
            EntryState::NeedsYou,
        ] {
            d.resume
                .insert("s1".into(), entry("s1", state.clone(), now_ms()));
            assert_eq!(d.update_blocker(), Some("resume"));
            // One waiting on the person or on an account for a day no longer holds it; one
            // under way does.
            d.resume.get_mut("s1").unwrap().updated_ms = now_ms() - UPDATE_HOLD_MS;
            let waits = matches!(
                state,
                EntryState::Waiting | EntryState::Ready | EntryState::NeedsYou
            );
            assert_eq!(
                d.update_blocker(),
                if waits { None } else { Some("resume") },
                "{state:?}"
            );
        }
        d.resume.get_mut("s1").unwrap().state = EntryState::Resumed;
        assert_eq!(d.update_blocker(), None);
        d.resume.get_mut("s1").unwrap().state = EntryState::Failed;
        assert_eq!(d.update_blocker(), None);
        let flow = |stage: &str| crate::web::CicFlow {
            id: 1,
            to: "pro".into(),
            restore: None,
            started_ms: now_ms(),
            stage: stage.into(),
            error: None,
            mode: "auto".into(),
            ended_ms: None,
            by_user: false,
        };
        d.web.lock().unwrap().cic_flow = Some(flow("working"));
        assert_eq!(d.update_blocker(), Some("claude_in_chrome"));
        d.web.lock().unwrap().cic_flow = Some(flow("done"));
        assert_eq!(d.update_blocker(), None);
        // A sign-in renewal runs (`renew.rs`): installing would stop it halfway.
        let renewal = |stage: &str| crate::renew::Flow {
            id: 1,
            account: "pro".into(),
            stage: stage.into(),
            by_user: false,
            started_ms: now_ms(),
            ended_ms: None,
            error: None,
            restore: None,
            follow: None,
        };
        d.web.lock().unwrap().renew_flow = Some(renewal("working"));
        assert_eq!(d.update_blocker(), Some("sign_in"));
        d.web.lock().unwrap().renew_flow = Some(renewal("done"));
        assert_eq!(d.update_blocker(), None);
        d.mods.lock().unwrap().working = true;
        assert_eq!(d.update_blocker(), Some("claude_mod"));
        d.mods.lock().unwrap().working = false;
        assert_eq!(d.update_blocker(), None);
    }

    #[test]
    fn a_build_outside_the_install_folder_never_updates_itself() {
        // The tests run from the build folder: the service would not start an installer.
        assert!(!crate::update::installed_copy());
        let (mut d, _t) = daemon("upd-copy", false);
        *d.updates.lock().unwrap() = crate::update::UpdateState {
            current: env!("CARGO_PKG_VERSION").into(),
            latest: Some("99.0.0".into()),
            available: true,
            ..Default::default()
        };
        d.auto_update_tick();
        assert!(crate::update::load_attempt(&d.paths).is_none());
        assert!(d.updates.lock().unwrap().installing.is_none());
    }

    fn renewal(d: &Daemon, name: &str) -> Value {
        published(d, name)["renew"].clone()
    }

    #[test]
    fn a_sign_in_ending_soon_is_renewed_once_a_way_is_there_and_says_what_is_missing() {
        let (mut d, _t) = daemon("renew-hold", false);
        let mut o = oauth("RT-perso");
        o["refreshTokenExpiresAt"] = json!(now_ms() + 2 * 86_400_000);
        d.paths.main.set_oauth(Some(&o)).unwrap();
        d.handle(Cmd::Restate);
        d.renew_drive();
        // Neither the Connector nor DevTools: it waits for the browser.
        assert_eq!(renewal(&d, "perso")["hold"], "browser");
        assert_eq!(renewal(&d, "perso")["running"], false);
        assert_eq!(renewal(&d, "pro"), Value::Null);
        // The Connector and Chrome's accessibility are there, but no claude.ai session is saved
        // for perso: the user is asked once to sign it in to claude.ai.
        {
            let mut hub = d.web.lock().unwrap();
            hub.seen_ms = now_ms();
            hub.a11y_state = "ready".into();
        }
        d.renew_drive();
        d.renew_drive();
        assert_eq!(renewal(&d, "perso")["hold"], "sign_in");
        assert!(d.sign_in_asked.contains("perso"));
        // Something else drives the browser: nothing starts, nothing changes.
        crate::web::save(
            &d.paths,
            "perso",
            &crate::web::WebSession {
                email: "perso@example.com".into(),
                cookies: vec![],
                saved_at: now_ms(),
            },
        )
        .unwrap();
        d.web.lock().unwrap().cic_flow = Some(crate::web::CicFlow {
            id: 1,
            to: "pro".into(),
            restore: None,
            started_ms: now_ms(),
            stage: "working".into(),
            error: None,
            mode: "auto".into(),
            ended_ms: None,
            by_user: false,
        });
        d.renew_drive();
        assert!(d.web.lock().unwrap().renew_flow.is_none());
        // Renewed: owed nothing more.
        d.paths.main.set_oauth(Some(&oauth("RT-perso"))).unwrap();
        d.handle(Cmd::Restate);
        d.renew_drive();
        assert_eq!(renewal(&d, "perso"), Value::Null);
    }

    #[test]
    fn signing_an_ended_account_in_again_is_owed_until_done_and_falls_back_to_the_user() {
        let (mut d, _t) = daemon("renew-ended", false);
        d.paths
            .account_slot("pro")
            .set_oauth(Some(&ended()))
            .unwrap();
        d.handle(Cmd::Restate);
        d.renew_drive();
        // Ended before it could be renewed, and nobody asked: nothing owed.
        assert_eq!(renewal(&d, "pro"), Value::Null);
        // The user asks; with no way to do it unattended, they sign in by hand, and the renewal
        // stays owed (it runs by itself once a way is there).
        let (tx, rx) = std::sync::mpsc::channel();
        d.handle(Cmd::Renew {
            account: "pro".into(),
            reply: tx,
        });
        let r = rx.recv().unwrap().unwrap();
        assert_eq!(r["mode"], "manual");
        assert_eq!(r["hold"], "browser");
        d.renew_drive();
        assert_eq!(renewal(&d, "pro")["hold"], "browser");
        // Signed in again (by hand): owed nothing more.
        d.paths
            .account_slot("pro")
            .set_oauth(Some(&oauth("RT-pro-2")))
            .unwrap();
        d.handle(Cmd::Restate);
        d.renew_drive();
        assert_eq!(renewal(&d, "pro"), Value::Null);
    }

    #[test]
    fn a_renewal_done_moves_the_active_sign_in_and_one_needing_claude_ai_asks_once() {
        let (mut d, _t) = daemon("renew-done", false);
        let mut o = oauth("RT-perso");
        o["refreshTokenExpiresAt"] = json!(now_ms() + 86_400_000);
        d.paths.main.set_oauth(Some(&o)).unwrap();
        d.handle(Cmd::Restate);
        d.renew_drive();
        assert!(renewal(&d, "perso").is_object());
        // The renewal of the active account landed in its vault entry.
        let entry = d.paths.account_slot("perso");
        entry.set_oauth(Some(&oauth("RT-perso-2"))).unwrap();
        entry
            .set_account(Some(&json!({"emailAddress": "perso@example.com"})))
            .unwrap();
        {
            let mut hub = d.web.lock().unwrap();
            hub.renew_pending.remove("perso");
            hub.notes
                .push_back(("renew.done".into(), json!({"account": "perso"})));
        }
        d.take_web_notes();
        assert_eq!(
            d.paths.main.oauth().unwrap().unwrap()["refreshToken"],
            "RT-perso-2"
        );
        assert!(entry.oauth().unwrap().is_none(), "one live copy");
        d.renew_drive();
        assert_eq!(renewal(&d, "perso"), Value::Null);
        assert_eq!(published(&d, "perso")["renew_by"], Value::Null);
        // claude.ai's saved session for pro expired: the user is asked once, whatever the
        // retries, and asked again only after signing it in to claude.ai once more.
        for _ in 0..3 {
            d.web.lock().unwrap().notes.push_back((
                "renew.failed".into(),
                json!({"account": "pro", "cause": "sign_in", "error": "saved session has expired"}),
            ));
            d.take_web_notes();
        }
        assert!(d.sign_in_asked.contains("pro"));
        d.web
            .lock()
            .unwrap()
            .notes
            .push_back(("web.account".into(), json!({"account": "pro"})));
        d.take_web_notes();
        assert!(!d.sign_in_asked.contains("pro"));
    }
}
