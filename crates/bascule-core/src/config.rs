//! Settings (`~/.config/bascule/config.toml`) and the account list (`accounts.toml`).
//! Every value has a default; a missing file or key means the default.

use crate::sync::Mutex;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Held from the reading of the settings or of the account list to their writing: two changes made
/// at the same moment (the window, the popup, an import) are both kept.
static EDITING: Mutex<()> = Mutex::new(());

pub fn editing() -> std::sync::MutexGuard<'static, ()> {
    EDITING.lock().unwrap()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Master switch for automatic switching (the "pause").
    pub auto_switch: bool,
    /// Switch before the wall.
    pub anticipate: bool,
    /// Anticipation threshold, percent of a window.
    pub threshold_percent: f64,
    /// Per-window thresholds overriding the global one: keys `five_hour`, `seven_day`, `model`.
    pub thresholds: std::collections::BTreeMap<String, f64>,
    /// Switch when a session hits a limit.
    pub switch_on_limit: bool,
    /// After a switch, how long to collect sessions failing on the old account.
    pub collect_seconds: u64,
    /// How long a blocked session may take to restart by itself before it is listed.
    pub spontaneous_restart_seconds: u64,
    /// After sending the resume message, how long to wait for the session to go busy.
    pub confirm_seconds: u64,
    /// Margin after a reset time before an exhausted account is used again.
    pub reset_margin_seconds: u64,
    /// Minimum time between two automatic switches (a real limit overrides it).
    pub min_switch_gap_seconds: u64,
    /// Re-read the quotas of resting accounts this often.
    pub reread_resting_minutes: u64,
    /// Ask for a new sign-in this many days before an account's Claude Code sign-in ends (its
    /// refresh expiry: a sign-in lasts about 30 days and a refresh does not extend it).
    pub refresh_days_before: u64,
    /// Renew an account's Claude Code sign-in by itself, in an open browser: each time the user signs
    /// it in to claude.ai, for whatever reason, and once more near its end (`renew.rs`). On by
    /// default; off, only « Sign in again » does.
    pub auto_renew: bool,
    /// `headroom` (most room on the window concerned) or `order` (the `rotation` order).
    pub next_account_rule: String,
    /// Accounts the automatic switch may use, in order. Empty = every account.
    pub rotation: Vec<String>,
    /// Send the resume message without asking. On by default.
    pub auto_send: bool,
    /// The person set `auto_send` themselves: it is left as it is.
    pub auto_send_chosen: bool,
    /// Custom resume message; empty = the default for the system language.
    pub resume_message: String,
    /// Install the Claude Code mod by itself. On by default; off once the person removes the mod
    /// (or said « Don't ask again » up to 0.18.1).
    pub offer_claude_mod: bool,
    /// Read the active account's quotas from the usage API this often (the only numbers used:
    /// a session's status line lags behind the account, docs/internals.md).
    pub active_poll_seconds: u64,
    /// After Anthropic refuses a quota read (HTTP 429), wait at least this long before reading
    /// that account again.
    pub rate_limit_backoff_minutes: u64,
    /// Let model-scoped windows (e.g. Fable weekly) trigger an anticipated switch (on by default).
    /// Off: a model limit switches only when a session actually hits it.
    pub anticipate_model_windows: bool,
    /// Desktop notifications (switches, sessions to resume).
    pub notify: bool,
    /// Read each account's offered resets (the request presents itself as Claude Code).
    pub read_resets: bool,
    /// When an offered reset is used with nobody asking (`resets::MODES`): `ask` (never), `none_left`
    /// (no account has quota left for the sessions) or `at_limit` (as soon as the account in use reaches
    /// its limit). They are then read whatever `read_resets` says.
    pub use_resets: String,
    /// Display names by account id; a display name hides the account's email everywhere.
    pub display_names: std::collections::BTreeMap<String, String>,
    /// An icon (app/ui/avatars.js) in place of the initial, by account id.
    pub avatar_icons: std::collections::BTreeMap<String, String>,
    /// Demo mode: mask every email address (in the mini-app and in notifications).
    pub hide_emails: bool,
    /// Language of the mini-app, notifications and the default resume message: one of
    /// LANGUAGES, or empty for the system language.
    pub language: String,
    /// Look for a new release on GitHub every hour (and when the window opens).
    pub check_updates: bool,
    /// Install a new release found by the check on its own, once no switch, Claude in Chrome move,
    /// resume or sign-in is under way (`update.rs`). On by default.
    pub auto_update: bool,
    /// When Claude Code switches account, switch claude.ai in the browser too (needs the
    /// Claude Bascule Connector extension and a saved web session for the account). Off by default.
    pub web_follow: bool,
    /// When Claude Code switches account, move the Claude in Chrome extension too (Claude Bascule
    /// signs it out and in again by itself; see `cic.rs`). On by default.
    pub cic_follow: bool,
    /// The browser Claude Bascule works with (`platform::Browser::id`, such as `chrome` or
    /// `chrome-flatpak`); empty: the first one found (Chrome first).
    pub browser: String,
    /// After a switch, publish the open sessions' artifacts again under the new account, from
    /// their files on disk (`artifacts.rs`). Off by default.
    pub republish_artifacts: bool,
    /// Answer Claude Code's "This session belongs to another account" for the listed accounts:
    /// sessions go on with the account Claude Bascule switched to (`vault::approve_moves`). On by
    /// default.
    pub continue_sessions: bool,
    /// The folder Claude Code keeps its files in, where it is not `~/.claude`: its
    /// `CLAUDE_CONFIG_DIR`, to the letter (macOS names the keychain item after that text). Empty:
    /// Claude Code's default. The service starts again when it changes.
    pub claude_config_dir: String,
}

/// The languages Claude Bascule ships.
pub const LANGUAGES: [&str; 6] = ["en", "fr", "de", "es", "it", "pt"];

impl Default for Settings {
    fn default() -> Self {
        Settings {
            auto_switch: true,
            anticipate: true,
            threshold_percent: 95.0,
            thresholds: Default::default(),
            switch_on_limit: true,
            collect_seconds: 30,
            spontaneous_restart_seconds: 10,
            confirm_seconds: 20,
            reset_margin_seconds: 120,
            min_switch_gap_seconds: 300,
            reread_resting_minutes: 15,
            refresh_days_before: 3,
            auto_renew: true,
            next_account_rule: "headroom".into(),
            rotation: vec![],
            auto_send: true,
            auto_send_chosen: false,
            resume_message: String::new(),
            offer_claude_mod: true,
            active_poll_seconds: 300,
            rate_limit_backoff_minutes: 10,
            anticipate_model_windows: true,
            notify: true,
            read_resets: true,
            use_resets: "ask".into(),
            display_names: Default::default(),
            avatar_icons: Default::default(),
            hide_emails: false,
            language: String::new(),
            check_updates: true,
            auto_update: true,
            web_follow: false,
            cic_follow: true,
            browser: String::new(),
            republish_artifacts: false,
            continue_sessions: true,
            claude_config_dir: String::new(),
        }
    }
}

/// Write one of these two files: atomically, on the disk for good, private (0600 on Unix). They hold no
/// token: where somebody put a link (their dotfiles), the file takes its place, as it always did.
fn write(path: &Path, text: &str) -> Result<()> {
    if path.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
        std::fs::remove_file(path)?;
    }
    crate::store::atomic_write_text(path, text, 0o600)
}

impl Settings {
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).with_context(|| format!("parse {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            crate::store::private_dir(dir)?;
        }
        write(path, &toml::to_string_pretty(self)?)
    }

    /// Whether the quotas are read with the resets Anthropic offers.
    pub fn reads_resets(&self) -> bool {
        self.read_resets || crate::resets::Mode::of(self) != crate::resets::Mode::Never
    }

    /// Forget what is kept about an account that is removed. Returns whether anything was. A rotation
    /// that held only this one is every account again.
    pub fn forget(&mut self, name: &str) -> bool {
        let n = self.rotation.len();
        self.rotation.retain(|r| r != name);
        let called = self.display_names.remove(name).is_some();
        let icon = self.avatar_icons.remove(name).is_some();
        called || icon || self.rotation.len() != n
    }

    pub fn threshold_for(&self, window: &str) -> f64 {
        self.thresholds
            .get(window)
            .copied()
            .unwrap_or(self.threshold_percent)
    }

    /// How an account is shown: its display name, else its email (masked in demo mode).
    pub fn label_for(&self, name: &str, email: &str) -> String {
        match self
            .display_names
            .get(name)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            Some(alias) => alias.to_string(),
            None if self.hide_emails => mask_email(email),
            None => email.to_string(),
        }
    }

    /// The language in use: the chosen one, else the system's when Bascule ships it, else English.
    pub fn lang(&self) -> String {
        let pick = |l: &str| LANGUAGES.contains(&l).then(|| l.to_string());
        pick(self.language.trim())
            .or_else(|| pick(&system_language()))
            .unwrap_or_else(|| "en".into())
    }

    /// The resume message: the custom one, or the default in the language in use.
    pub fn resume_text(&self) -> String {
        if !self.resume_message.trim().is_empty() {
            return self.resume_message.trim().to_string();
        }
        default_resume_message(&self.lang())
    }

    /// The same for a session no limit stopped: the API failed its turn (an outage, a sign-in that ended).
    pub fn cut_text(&self) -> String {
        if !self.resume_message.trim().is_empty() {
            return self.resume_message.trim().to_string();
        }
        default_cut_message(&self.lang())
    }
}

/// `someone@gmail.com` → `s•••@g•••.com`: enough to tell accounts apart in a demo, nothing more.
pub fn mask_email(email: &str) -> String {
    let (local, domain) = email.split_once('@').unwrap_or((email, ""));
    let first = |s: &str| s.chars().next().map(|c| c.to_string()).unwrap_or_default();
    if domain.is_empty() {
        return format!("{}•••", first(local));
    }
    let (host, tld) = domain.rsplit_once('.').unwrap_or((domain, ""));
    let tld = if tld.is_empty() {
        String::new()
    } else {
        format!(".{tld}")
    };
    format!("{}•••@{}•••{}", first(local), first(host), tld)
}

/// `mask_email` on every address in a text.
pub fn mask_emails(text: &str) -> String {
    let local = |c: char| c.is_alphanumeric() || "._%+-".contains(c);
    let host = |c: char| c.is_alphanumeric() || ".-".contains(c);
    let (mut out, mut rest) = (String::new(), text);
    while let Some(at) = rest.find('@') {
        let start = rest[..at]
            .char_indices()
            .rev()
            .take_while(|(_, c)| local(*c))
            .last()
            .map_or(at, |(i, _)| i);
        let after = &rest[at + 1..];
        let len = after.find(|c| !host(c)).unwrap_or(after.len());
        let domain = after[..len].trim_end_matches(['.', '-']);
        let end = at + 1 + domain.len();
        if start < at && domain.contains('.') {
            out += &rest[..start];
            out += &mask_email(&rest[start..end]);
        } else {
            out += &rest[..end];
        }
        rest = &rest[end..];
    }
    out + rest
}

/// What a page of somebody else's said, for the journal: no address in it, nor more than a few lines.
pub fn page_said(text: &str) -> String {
    mask_emails(text).chars().take(300).collect()
}

/// `mask_emails` on every text of a value.
pub fn mask_value(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::String(s) if s.contains('@') => *s = mask_emails(s),
        serde_json::Value::Array(a) => a.iter_mut().for_each(mask_value),
        serde_json::Value::Object(o) => o.values_mut().for_each(mask_value),
        _ => {}
    }
}

/// The person's language (`fr`): from the usual locale variables (`fr_FR.UTF-8`), else from the system
/// itself (Windows and macOS give the service none of them), else English.
pub fn system_language() -> String {
    static SYSTEM: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    let set = ["LC_ALL", "LC_MESSAGES", "LANG", "LANGUAGE"].map(|k| std::env::var(k).ok());
    language_of(
        set.into_iter().flatten(),
        SYSTEM.get_or_init(crate::platform::languages),
    )
}

/// The first of the variables that names a language; else, of the languages the person chose in the
/// system, the first this program speaks.
fn language_of(variables: impl Iterator<Item = String>, chosen: &[String]) -> String {
    let code = |v: &str| {
        let lang: String = v.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
        let none = lang.is_empty() || lang == "C" || lang == "POSIX";
        (!none).then(|| lang.to_lowercase())
    };
    let mut set = variables.filter_map(|v| code(&v));
    let mut known = chosen
        .iter()
        .filter_map(|l| code(l))
        .filter(|l| LANGUAGES.contains(&l.as_str()));
    set.next()
        .or_else(|| known.next())
        .unwrap_or_else(|| "en".into())
}

/// What a stopped session is told, as if its user had typed it: true after a switch and after a
/// return, and that its last turn was cut. Its agents were, too: it knows which ones failed, and nothing else
/// has them go on. It speaks to Claude: the familiar form.
pub fn default_resume_message(lang: &str) -> String {
    match lang {
        "fr" => "Reprends là où tu t'étais arrêté : une limite d'utilisation t'a interrompu. Vérifie d'abord ce qui est resté à moitié fait, et relance les agents et les workflows qu'elle a arrêtés.",
        "de" => "Mach dort weiter, wo du aufgehört hast: Ein Nutzungslimit hat dich unterbrochen. Prüfe zuerst, was halb fertig geblieben ist, und starte die Agenten und Workflows neu, die es gestoppt hat.",
        "es" => "Continúa donde lo dejaste: un límite de uso te interrumpió. Comprueba primero qué quedó a medias y reinicia los agentes y los workflows que detuvo.",
        "it" => "Riprendi da dove ti eri fermato: un limite di utilizzo ti ha interrotto. Controlla prima che cosa è rimasto a metà e riavvia gli agenti e i workflow che ha fermato.",
        "pt" => "Continua onde paraste: um limite de utilização interrompeu-te. Verifica primeiro o que ficou a meio e reinicia os agentes e os workflows que ele parou.",
        _ => "Continue where you stopped: a usage limit cut you off. First check what was left half done, and restart the agents and workflows it stopped.",
    }
    .into()
}

/// The same after an error of the API: no answer at all, a server's error, a refused sign-in.
pub fn default_cut_message(lang: &str) -> String {
    match lang {
        "fr" => "Reprends là où tu t'étais arrêté : une erreur de l'API t'a interrompu. Vérifie d'abord ce qui est resté à moitié fait, et relance les agents et les workflows qu'elle a arrêtés.",
        "de" => "Mach dort weiter, wo du aufgehört hast: Ein API-Fehler hat dich unterbrochen. Prüfe zuerst, was halb fertig geblieben ist, und starte die Agenten und Workflows neu, die er gestoppt hat.",
        "es" => "Continúa donde lo dejaste: un error de la API te interrumpió. Comprueba primero qué quedó a medias y reinicia los agentes y los workflows que detuvo.",
        "it" => "Riprendi da dove ti eri fermato: un errore dell'API ti ha interrotto. Controlla prima che cosa è rimasto a metà e riavvia gli agenti e i workflow che ha fermato.",
        "pt" => "Continua onde paraste: um erro da API interrompeu-te. Verifica primeiro o que ficou a meio e reinicia os agentes e os workflows que ele parou.",
        _ => "Continue where you stopped: an API error cut you off. First check what was left half done, and restart the agents and workflows it stopped.",
    }
    .into()
}

/// Whether this is an address. It is given to Claude Code on its command line, which on Windows may go
/// through cmd.exe: what that one reads as its own is refused there.
pub fn is_email(s: &str) -> bool {
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    let fits = |c: char| {
        let own = cfg!(windows) && "&|^%".contains(c);
        (c.is_alphanumeric() || "@.!#$%&'*+-/=?^_`{|}~".contains(c)) && !own
    };
    s.len() <= 254
        && !local.is_empty()
        && !local.starts_with('-')
        && !domain.is_empty()
        && !domain.contains('@')
        && s.chars().all(fits)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Account {
    pub name: String,
    pub email: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AccountList {
    #[serde(default, rename = "account")]
    pub accounts: Vec<Account>,
}

impl AccountList {
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).with_context(|| format!("parse {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(AccountList::default()),
            Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
        }
    }

    pub fn by_email(&self, email: &str) -> Option<&Account> {
        self.accounts
            .iter()
            .find(|a| a.email.eq_ignore_ascii_case(email))
    }

    pub fn by_name(&self, name: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.name == name)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            crate::store::private_dir(dir)?;
        }
        let text = format!(
            "# Claude Bascule accounts on this machine (local only).\n\n{}",
            toml::to_string_pretty(self)?
        );
        write(path, &text)
    }

    /// Add an account by email; its id comes from the email (`some.one@example.com` → `some-one`, then
    /// `some-one-2`...). Returns the id; an email already listed returns the existing id.
    pub fn add(&mut self, email: &str) -> Result<String> {
        self.add_where(email, |_| true)
    }

    /// `add`, with an id that `free` says yes to: an account's folder is named after its id, and may
    /// still hold what another one left (`vault::folder_free`).
    pub fn add_where(&mut self, email: &str, free: impl Fn(&str) -> bool) -> Result<String> {
        let email = email.trim();
        if !is_email(email) {
            anyhow::bail!("not an email address: {email}");
        }
        if let Some(a) = self.by_email(email) {
            return Ok(a.name.clone());
        }
        let base: String = email
            .split('@')
            .next()
            .unwrap_or("account")
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let base = if base.trim_matches('-').is_empty() {
            "account".to_string()
        } else {
            base.trim_matches('-').to_string()
        };
        let mut name = base.clone();
        let mut i = 2;
        // Names of Windows' own, which no folder can have.
        let device = |n: &str| {
            let port = ["com", "lpt"].iter().find_map(|p| n.strip_prefix(p));
            matches!(n, "con" | "prn" | "aux" | "nul")
                || port.is_some_and(|d| d.len() == 1 && d.as_bytes()[0].is_ascii_digit())
        };
        while self.by_name(&name).is_some() || device(&name) || !free(&name) {
            name = format!("{base}-{i}");
            i += 1;
        }
        self.accounts.push(Account {
            name: name.clone(),
            email: email.to_string(),
        });
        Ok(name)
    }

    /// Give an account another address (it changed at Anthropic): false when it is not listed, or when
    /// that address is another account's.
    pub fn set_email(&mut self, name: &str, email: &str) -> bool {
        if self.by_email(email).is_some_and(|a| a.name != name) {
            return false;
        }
        let account = self.accounts.iter_mut().find(|a| a.name == name);
        account
            .map(|a| a.email = email.trim().to_string())
            .is_some()
    }

    pub fn remove(&mut self, name: &str) -> bool {
        let n = self.accounts.len();
        self.accounts.retain(|a| a.name != name);
        n != self.accounts.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// True whichever way the session goes on: nothing was reset when the account changed.
    #[test]
    fn the_resume_message_says_what_happened_and_no_more() {
        for (lang, limit) in LANGUAGES
            .iter()
            .zip(["limit", "limite", "limit", "límite", "limite", "limite"])
        {
            let m = default_resume_message(lang).to_lowercase();
            assert!(m.contains(limit), "{lang}: {m}");
            for untrue in [
                "reset",
                "réinitialis",
                "zurückgesetzt",
                "restablecid",
                "reimpostat",
                "redefinid",
            ] {
                assert!(!m.contains(untrue), "{lang}: {m}");
            }
        }
    }

    /// No limit cut it: its message speaks of none.
    #[test]
    fn the_message_after_an_outage_says_so() {
        for lang in LANGUAGES {
            let m = default_cut_message(lang).to_lowercase();
            assert!(
                m.contains("api") && !m.contains("limit") && !m.contains("límit"),
                "{lang}: {m}"
            );
            assert_ne!(default_cut_message(lang), default_resume_message(lang));
        }
        let s = Settings {
            resume_message: "Go on.".into(),
            ..Default::default()
        };
        assert_eq!(s.cut_text(), "Go on.");
    }

    #[test]
    fn every_address_in_a_text_is_hidden() {
        for (text, shown) in [
            (
                "claude.ai is not signed in with some.one+x@mail.example.com.",
                "claude.ai is not signed in with s•••@m•••.com.",
            ),
            (
                "(a@b.io, c@d.org) said",
                "(a•••@b•••.io, c•••@d•••.org) said",
            ),
            (
                "plugin bascule@bascule, @x/node, 5 @ 6, end@",
                "plugin bascule@bascule, @x/node, 5 @ 6, end@",
            ),
            ("é@ü.de", "é•••@ü•••.de"),
            ("", ""),
        ] {
            assert_eq!(mask_emails(text), shown);
        }
        let mut v = serde_json::json!({"a": ["x@y.io", {"b": "to z@y.io"}], "n": 1});
        mask_value(&mut v);
        assert_eq!(v.to_string().matches("•••@y•••.io").count(), 2, "{v}");
    }

    #[test]
    fn partial_file_keeps_defaults() {
        let s: Settings =
            toml::from_str("threshold_percent = 90\n[thresholds]\nseven_day = 97\n").unwrap();
        assert_eq!(s.threshold_percent, 90.0);
        assert_eq!(s.threshold_for("seven_day"), 97.0);
        assert_eq!(s.threshold_for("five_hour"), 90.0);
        assert_eq!(s.collect_seconds, 30);
        assert!(s.anticipate);
    }

    #[test]
    fn custom_message_overrides_language() {
        let s = Settings {
            resume_message: "Go on, quotas are back.".into(),
            ..Default::default()
        };
        assert_eq!(s.resume_text(), "Go on, quotas are back.");
        assert_eq!(
            default_resume_message("fr"),
            "Reprends là où tu t'étais arrêté : une limite d'utilisation t'a interrompu. Vérifie d'abord ce qui est resté à moitié fait, et relance les agents et les workflows qu'elle a arrêtés."
        );
    }

    #[test]
    fn language_choice() {
        let s = Settings {
            language: "de".into(),
            ..Default::default()
        };
        assert_eq!(s.lang(), "de");
        assert_eq!(s.resume_text(), default_resume_message("de"));
        let s = Settings {
            language: "xx".into(),
            ..Default::default()
        };
        assert!(LANGUAGES.contains(&s.lang().as_str()));
    }

    #[test]
    fn the_language_comes_from_the_variables_then_from_the_system() {
        let of = |vars: &[&str], chosen: &[&str]| {
            let chosen: Vec<String> = chosen.iter().map(|s| s.to_string()).collect();
            language_of(vars.iter().map(|s| s.to_string()), &chosen)
        };
        assert_eq!(of(&["fr_FR.UTF-8", "en_US"], &["de-DE"]), "fr");
        // What launchd and Windows give the service: nothing.
        assert_eq!(of(&[], &["fr-FR", "en-US"]), "fr");
        assert_eq!(of(&["C.UTF-8", ""], &["pt-BR"]), "pt");
        // Catalan, then Spanish: the one this program speaks.
        assert_eq!(of(&[], &["ca-ES", "es-ES", "en-US"]), "es");
        assert_eq!(of(&[], &["ja-JP"]), "en");
        assert_eq!(of(&[], &[]), "en");
    }

    #[test]
    fn labels_and_masking() {
        let mut s = Settings::default();
        assert_eq!(s.label_for("a", "someone@gmail.com"), "someone@gmail.com");
        s.hide_emails = true;
        assert_eq!(s.label_for("a", "someone@gmail.com"), "s•••@g•••.com");
        assert_eq!(mask_email("admin@example.earth"), "a•••@e•••.earth");
        s.display_names.insert("a".into(), "Perso".into());
        assert_eq!(s.label_for("a", "someone@gmail.com"), "Perso");
    }

    #[test]
    fn a_removed_account_leaves_nothing_to_the_next_one() {
        let mut s = Settings {
            rotation: vec!["contact".into()],
            ..Default::default()
        };
        s.display_names.insert("contact".into(), "Work".into());
        s.avatar_icons.insert("contact".into(), "briefcase".into());
        s.avatar_icons.insert("other".into(), "cat".into());
        assert!(s.forget("contact"));
        assert!(s.rotation.is_empty() && s.display_names.is_empty());
        assert_eq!(s.avatar_icons.len(), 1);
        assert!(!s.forget("contact"));
    }

    #[test]
    fn add_and_remove_accounts() {
        let mut l = AccountList::default();
        assert_eq!(l.add("Some.One@example.com").unwrap(), "some-one");
        assert_eq!(l.add("some.one@other.org").unwrap(), "some-one-2");
        assert_eq!(l.add("Some.One@example.com").unwrap(), "some-one");
        for bad in [
            "not an email",
            "-x@y.io",
            "@y.io",
            "a@",
            "a@b@c",
            "a\"b@y.io",
            "a@b\nc",
            "a\u{1b}[2J@example.com",
        ] {
            assert!(l.add(bad).is_err(), "{bad}");
        }
        assert_eq!(l.add("r&d@y.io").is_err(), cfg!(windows));
        l.remove("r-d");
        assert_eq!(l.add("com1@y.io").unwrap(), "com1-2");
        l.remove("com1-2");
        assert!(l.add("o'neil+claude_1@sub.example.com").is_ok());
        assert!(l.remove("o-neil-claude-1"));
        // An id whose folder is somebody else's is left alone.
        let free = |n: &str| n != "pro";
        assert_eq!(l.add_where("pro@example.com", free).unwrap(), "pro-2");
        assert!(l.remove("pro-2"));
        assert!(!l.set_email("some-one", "Some.One@other.org"), "taken");
        assert!(l.set_email("some-one", "new@example.com") && !l.set_email("nobody", "a@b.c"));
        assert_eq!(l.by_email("New@example.com").unwrap().name, "some-one");
        assert!(l.remove("some-one"));
        assert_eq!(l.accounts.len(), 1);
    }

    #[test]
    fn accounts_file() {
        let l: AccountList =
            toml::from_str("[[account]]\nname = \"a\"\nemail = \"A@x.io\"\n").unwrap();
        assert_eq!(l.by_email("a@x.io").unwrap().name, "a");
    }
}
