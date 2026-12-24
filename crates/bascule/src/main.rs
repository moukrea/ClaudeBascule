//! `bascule`: command line for the vault, the switch, quotas and the observer.

use anyhow::{bail, Context, Result};
use bascule_core::alive;
use bascule_core::config::{AccountList, Settings};
use bascule_core::control;
use bascule_core::revive;
mod native_host;
use bascule_core::claude_mod;
use bascule_core::login::{self, Login};
use bascule_core::observe;
use bascule_core::paths::{Here, Paths};
use bascule_core::usage::Usage;
use bascule_core::vault::{self, Where};
use clap::{Parser, Subcommand};
use serde_json::json;
use std::io::{BufRead, Write};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

#[derive(Parser)]
#[command(
    name = "bascule",
    version,
    about = "Switch Claude Code between your accounts before a usage limit"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Accounts, where their tokens are, and (with --quotas) their windows.
    Status {
        #[arg(long)]
        quotas: bool,
        #[arg(long)]
        json: bool,
    },
    /// Switch Claude Code to an account (all running sessions follow at their next request).
    Switch {
        name: String,
        #[arg(long)]
        yes: bool,
    },
    /// Use a reset Anthropic offers an account (« bascule status --quotas » lists them): what it refills
    /// starts again from zero. It cannot be undone.
    Reset {
        name: String,
        #[arg(long)]
        yes: bool,
    },
    /// Sign an account in (or again). Its new sign-in takes its place once it has worked.
    Login { name: String },
    /// Sign in to claude.ai again, in one window of the browser, for the accounts whose Claude Code
    /// sign-in ends within ten days or ended (`name` first, when given): Claude Bascule does the rest.
    Renew { name: Option<String> },
    /// For a program in front of Claude Code (a proxy): report that the active account was
    /// refused for a usage limit; Claude Bascule switches as for a session's limit and prints
    /// its answer as JSON (docs/internals.md, « For other programs »).
    Limit {
        /// Who reports it, for the journal.
        #[arg(long, default_value = "cli")]
        source: String,
        /// anthropic-ratelimit-unified-representative-claim (five_hour, seven_day, ...).
        #[arg(long)]
        claim: Option<String>,
        /// anthropic-ratelimit-unified-reset (Unix seconds).
        #[arg(long)]
        resets_at: Option<i64>,
        /// When the refused request left (Unix milliseconds).
        #[arg(long)]
        request_at_ms: Option<i64>,
    },
    /// Have Claude Code refresh a resting account's token, when it expires within ten minutes.
    Refresh { name: String },
    /// The Claude Code sessions the mod connected to the service.
    Sessions,
    /// The open sessions' artifacts the active account lacks (published under another account);
    /// --publish publishes them again under it now (Claude Code does it).
    Artifacts {
        #[arg(long)]
        publish: bool,
    },
    /// Watch sessions and quotas and record events without acting. --once prints one snapshot.
    Observe {
        #[arg(long)]
        once: bool,
    },
    /// The service: observe, switch, resume, and serve the mini-app's socket.
    Daemon {
        /// Record only: never switch, never send.
        #[arg(long)]
        observe_only: bool,
    },
    /// The running daemon's state (JSON).
    State,
    /// What dist/install.sh and dist/install.ps1 have the program they install do.
    #[command(hide = true)]
    SetupStep {
        #[command(subcommand)]
        step: SetupStep,
    },
    /// Each account's usage windows as the service last read them: percentages and reset times
    /// only (no name, address or token), without any network request. --json for programs.
    Usage {
        #[arg(long)]
        json: bool,
    },
    /// Sessions waiting to be resumed; --send sends them the message (all, or those named).
    Resume {
        #[arg(long)]
        send: bool,
        #[arg(long)]
        add: bool,
        #[arg(long)]
        text: Option<String>,
        sessions: Vec<String>,
    },
    /// Save accounts to a JSON backup: identity, display name, icon, rotation, claude.ai session
    /// and Claude Code sign-in. Every account when none is named; the file goes to the downloads
    /// folder unless --out is given.
    Export {
        names: Vec<String>,
        #[arg(short, long)]
        out: Option<std::path::PathBuf>,
    },
    /// Add the accounts of a backup made by `bascule export`, and give the accounts already
    /// here what they lack, Claude Code sign-in included (nothing here is overwritten).
    Import { file: std::path::PathBuf },
    /// Stop the service, and take out what Claude Bascule put in the browsers, the desktop and Claude Code, before
    /// its programs are removed (the README says how). The accounts and the settings stay.
    Uninstall,
    /// Effective settings.
    Config,
    /// Remove a vault copy of the live tokens left by an interrupted switch.
    Heal,
    /// Claude Bascule's mod for Claude Code, which reports usage limits and resumes sessions.
    Mod {
        #[command(subcommand)]
        cmd: ModCmd,
    },
}

#[derive(Subcommand)]
enum SetupStep {
    /// Swap two folders in a single step (macOS: the app and the one that replaces it).
    Swap {
        a: std::path::PathBuf,
        b: std::path::PathBuf,
    },
    /// The version just installed did not work here and the one before is back: say it.
    WentBack {
        version: String,
        back_to: String,
        why: String,
        #[arg(long)]
        notify: bool,
    },
}

#[derive(Subcommand)]
enum ModCmd {
    /// Install the mod into Claude Code (user scope, through its CLI), or bring it up to date.
    Install,
    /// Remove the mod from Claude Code.
    Remove,
    /// Whether the mod is installed, and the sessions connected now.
    Status,
    /// Run by the mod for a session's life: wait for the service's commands and print them.
    #[command(hide = true)]
    Link,
    /// Run by the mod: send one report (JSON on stdin) and print the service's answer.
    #[command(hide = true)]
    Report,
}

fn main() {
    // Started by Claude Code as `$BROWSER <address>` during a sign-in renewal: hand the address
    // over (login::take_url) and open nothing.
    if bascule_core::login::take_url() {
        return;
    }
    // Started by the service to put a question to the user and wait for the click.
    if bascule_core::question::answer() {
        return;
    }
    // Started by a browser as its native messaging host: `bascule chrome-extension://<id>/ ...`.
    if std::env::args()
        .nth(1)
        .is_some_and(|a| a.starts_with("chrome-extension://"))
    {
        native_host::run();
        return;
    }
    if let Err(e) = run() {
        eprintln!("bascule: {e:#}");
        std::process::exit(1);
    }
}

fn load() -> Result<(Paths, AccountList, Settings)> {
    let paths = Paths::from_env();
    let list = AccountList::load(&paths.accounts_file())?;
    if list.accounts.is_empty() {
        bail!("no account yet: open Claude Bascule and add one, or start its service, which takes the account Claude Code is signed in with");
    }
    let settings = Settings::load(&paths.settings_file())?;
    Ok((paths, list, settings))
}

fn when(ms: Option<i64>) -> String {
    match ms.and_then(chrono::DateTime::from_timestamp_millis) {
        Some(t) => t
            .with_timezone(&chrono::Local)
            .format("%d/%m %H:%M")
            .to_string(),
        None => "-".into(),
    }
}

fn windows(u: &Usage) -> String {
    let mut parts: Vec<String> = u
        .windows
        .iter()
        .map(|w| {
            let reset = w
                .resets_at
                .as_deref()
                .and_then(|r| chrono::DateTime::parse_from_rfc3339(r).ok())
                .map(|t| {
                    t.with_timezone(&chrono::Local)
                        .format(" → %a %H:%M")
                        .to_string()
                })
                .unwrap_or_default();
            format!(
                "{} {:.0}%{}",
                w.name
                    .replace("seven_day", "week")
                    .replace("five_hour", "5h"),
                w.percent,
                reset
            )
        })
        .collect();
    if parts.is_empty() {
        parts.push("no window running".into());
    }
    if let Some(r) = &u.resets {
        let offered: Vec<String> = r
            .available()
            .map(|g| {
                format!(
                    "{}× {}{}",
                    g.resets_left,
                    g.label,
                    if g.usable_now {
                        " (now)"
                    } else if g.use_requires_limit {
                        " (at a limit)"
                    } else {
                        ""
                    }
                )
            })
            .collect();
        parts.push(if offered.is_empty() {
            "no reset left".into()
        } else {
            format!("resets: {}", offered.join("; "))
        });
    }
    parts.join(" · ")
}

/// Why an account is signed out when its Claude Code sign-in ended (`store::sign_in_ended`), and
/// what happens next: its renewal, as the service sees it (`renew_note`), else what to run.
fn ended_note(name: &str, why: &str, next: Option<&str>) -> String {
    let what = match why {
        "time_limit" => "its time was up".to_string(),
        other => other.to_string(),
    };
    match next {
        Some(n) => format!("sign-in ended ({what}): {n}"),
        None => format!("sign-in ended ({what}): bascule login {name}"),
    }
}

/// Where an account's next sign-in stands, from the service's state (`renew` in its view), in the
/// words of the app's card. None when nothing is under way nor asked.
fn renew_note(account: &serde_json::Value) -> Option<String> {
    let r = &account["renew"];
    if !r.is_object() {
        return None;
    }
    let next = when(r["next_ms"].as_i64());
    if r["sitting"] == true {
        return Some("being signed in, in the browser's window".into());
    }
    if r["running"] == true {
        return Some("being renewed in the browser now".into());
    }
    if r["hold"] == "check" {
        return Some(format!(
            "signed in again, being checked before it is used (next try at {next})"
        ));
    }
    if r["asks"] == true {
        let by = match account["renew_by"].as_i64() {
            Some(t) => format!(" before {}", when(Some(t))),
            None => String::new(),
        };
        let name = account["name"].as_str().unwrap_or("");
        return Some(format!(
            "sign in to claude.ai again{by}, one minute: bascule renew {name}"
        ));
    }
    Some(format!(
        "renews by itself (the last try failed, next one at {next})"
    ))
}

/// Each account's `renew_note`, when the service runs.
fn renew_notes(state: &serde_json::Value) -> std::collections::HashMap<String, String> {
    state["accounts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| Some((a["name"].as_str()?.to_string(), renew_note(a)?)))
        .collect()
}

/// The accounts Claude Code cannot use for their plan, and why, in brackets: what a status line ends on.
fn plan_notes(state: &serde_json::Value) -> std::collections::HashMap<String, String> {
    let note = |a: &serde_json::Value| {
        let why = match a["no_plan"].as_str()? {
            "late" => "a payment is late: https://claude.ai/settings/billing",
            "over" => "it has ended: https://claude.ai/settings/billing",
            _ => "Anthropic refuses it for now",
        };
        let name = a["name"].as_str()?.to_string();
        Some((name, format!("  (Claude Code cannot use its plan: {why})")))
    };
    let all = state["accounts"].as_array().into_iter().flatten();
    all.filter_map(note).collect()
}

/// What a status line says of an account's sign-in when no number or date can: it cannot be read just
/// now, it ended (and what is `next`), or Claude Code keeps it where only Claude Code reads it.
fn sign_in_note(s: &vault::AccountState, next: Option<&str>) -> Option<String> {
    let apart = "its sign-in is in Windows' Credential Manager, where only Claude Code reads it";
    if let Some(e) = &s.error {
        return Some(format!("its sign-in cannot be read just now: {e}"));
    }
    let ended = s.ended.as_ref();
    let ended = ended.map(|why| ended_note(&s.name, why, next));
    ended.or_else(|| s.credential_manager.map(|_| apart.to_string()))
}

/// The service's answer to what can be done without it too, started first when it is gone. None when
/// nobody answers here: there is none, or one that has its place and is out of reach (said).
fn by_the_service(
    paths: &Paths,
    method: &str,
    params: serde_json::Value,
) -> Result<Option<serde_json::Value>> {
    match revive::call(paths, "command line", method, params) {
        Err(e) if e.is::<control::NotThere>() => {
            if control::is_running(paths) {
                eprintln!(
                    "bascule: the service does not answer here (a computer that shares this home may \
                     run it): done without it"
                );
            }
            Ok(None)
        }
        r => r.map(Some),
    }
}

/// Ask before something that shows at once, or cannot be undone.
fn confirm(question: &str) -> Result<()> {
    eprint!("{question} [y/N] ");
    std::io::stderr().flush()?;
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer)?;
    if !matches!(answer.trim(), "y" | "Y" | "o" | "O" | "yes" | "oui") {
        bail!("cancelled");
    }
    Ok(())
}

/// Use an offered reset: the service does it, whatever becomes of this terminal.
fn use_reset(paths: &Paths, name: &str, yes: bool) -> Result<()> {
    let state = || by_the_service(paths, "state", json!({}));
    let account = |state: &serde_json::Value| {
        let all = state["accounts"].as_array().into_iter().flatten();
        all.into_iter().find(|a| a["name"] == name).cloned()
    };
    let now = observe::now_ms();
    let first = state()?.context("the Claude Bascule service is not running: it uses the reset")?;
    let a = account(&first).with_context(|| format!("unknown account '{name}'"))?;
    let usage: Option<Usage> = serde_json::from_value(a["usage"].clone()).unwrap_or_default();
    let usage = usage.with_context(|| format!("the quotas of {name} are not known yet"))?;
    let g = bascule_core::resets::first(&usage, now)
        .with_context(|| format!("no reset can be used on {name} now"))?;
    let its = usage.windows.iter().filter(|w| g.refills(&w.name));
    let its: Vec<String> = its
        .map(|w| format!("{} {:.0} %", w.name, w.percent))
        .collect();
    let left = 100.0 - bascule_core::resets::fullest(&usage, g, now);
    println!("{}: back to 0 % on {name} ({}).", g.label, its.join(", "));
    println!(
        "{} left, until {}.{}",
        g.resets_left,
        when(g.ends_ms()),
        if left >= 1.0 {
            format!(" This account is not at its limit: {left:.0} % is still to use, and would be lost.")
        } else {
            String::new()
        }
    );
    if !yes {
        confirm("Use this reset? It cannot be undone.")?;
    }
    let ask = json!({"account": name, "grant": g.id});
    by_the_service(paths, "reset.use", ask)?.context("the service is not running any more")?;
    let mut said = false;
    loop {
        std::thread::sleep(Duration::from_secs(1));
        // It starts again, at an update: the reset goes on with it.
        let Ok(Some(s)) = state() else { continue };
        let ended = s["events"]
            .as_array()
            .into_iter()
            .flatten()
            .rev()
            .find(|e| {
                let kinds = ["reset.used", "reset.failed"];
                let its = e["kind"].as_str().is_some_and(|k| kinds.contains(&k));
                its && e["at"].as_i64() >= Some(now) && e["data"]["account"] == name
            });
        let reset = account(&s).map(|a| a["reset"].clone()).unwrap_or_default();
        match ended {
            Some(e) if e["kind"] == "reset.used" => {
                println!("Used. {name} starts again from zero.");
                return Ok(());
            }
            Some(e) => bail!(
                "not used: {}",
                e["data"]["why"].as_str().unwrap_or("unknown")
            ),
            None if reset["running"] != true => {
                bail!("the service says no more of it: see its log")
            }
            None if reset["checking"] == true && !said => {
                said = true;
                eprintln!("Anthropic has not said whether it was used: finding out, without asking for another one…");
            }
            None => {}
        }
    }
}

fn run_daemon(paths: Paths, observe_only: bool) -> Result<()> {
    let code = bascule_core::daemon::run_service(paths, observe_only)?;
    if code == alive::TAKEN {
        eprintln!("bascule: the Claude Bascule service already runs");
    }
    std::process::exit(code)
}

/// Before a command a person types: this terminal may give Claude Code another folder than the one
/// Claude Bascule switches (`CLAUDE_CONFIG_DIR`). Taken where nobody is signed in to the other, else
/// said: « Switched » would be true of a Claude Code they do not use. The installers show the lines
/// that hold the folder, exactly as the variable gives it.
fn look_at_this_terminal() -> Result<()> {
    if std::env::var_os("BASCULE_CLAUDE_DIR").is_some() {
        return Ok(());
    }
    let paths = Paths::from_env();
    let var = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty());
    match paths.here(var.clone().map(Into::into)) {
        Here::Same => {}
        Here::Take(dir) => {
            let ran = control::is_running(&paths);
            let file = paths.settings_file();
            let mut settings = Settings::load(&file)?;
            settings.claude_config_dir = dir.to_string_lossy().into_owned();
            settings.save(&file)?;
            eprintln!(
                "Claude Code keeps its files in {}: Claude Bascule switches that one from now on.",
                dir.display()
            );
            // The service ends, and starts again there; from here when nothing else does it.
            let folder = dir.display().to_string();
            let there = || match control::call(&paths, "state", json!({})) {
                Ok(state) => state["claude_dir"] == folder[..],
                Err(_) => {
                    revive::missed(&paths, "command line");
                    false
                }
            };
            let until = Instant::now() + Duration::from_secs(45);
            while ran && !there() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(300));
            }
        }
        Here::Other(conf) => eprintln!(
            "This terminal's Claude Code keeps its account in {}. Claude Bascule switches the one that has it in {}: the sessions of this terminal do not follow. To switch this one instead, give the setting below this value in {}. The account in use in the other folder stays there: sign it in again afterwards.\nclaude_config_dir = {}",
            conf.display(),
            paths.main.conf.display(),
            paths.settings_file().display(),
            as_toml(&var.unwrap_or_default().to_string_lossy()),
        ),
    }
    Ok(())
}

/// A text as the settings file takes it: to the letter between single quotes (`C:\…`), unless it holds one.
fn as_toml(text: &str) -> String {
    if text.contains(['\'', '\n']) {
        toml::Value::from(text).to_string()
    } else {
        format!("'{text}'")
    }
}

/// While the service switches: what Claude Code holds it up with, once that lasts. Until what this gives
/// is dropped.
fn say_what_it_waits_for(paths: &Paths) -> Sender<()> {
    let (done, over) = channel();
    let paths = paths.clone();
    std::thread::spawn(move || {
        while over.recv_timeout(Duration::from_secs(2)) == Err(RecvTimeoutError::Timeout) {
            let state = control::call(&paths, "state", json!({})).unwrap_or_default();
            if let Some(text) = state["switching"]["text"].as_str() {
                eprintln!("{text}");
                return;
            }
        }
    });
    done
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    if matches!(
        cli.cmd,
        Cmd::Status { .. }
            | Cmd::Switch { .. }
            | Cmd::Login { .. }
            | Cmd::Refresh { .. }
            | Cmd::Import { .. }
            | Cmd::Mod {
                cmd: ModCmd::Install
            }
    ) {
        look_at_this_terminal()?;
    }
    match cli.cmd {
        Cmd::Status { quotas, json } => {
            let (paths, list, settings) = load()?;
            let state = (!json).then(|| control::call(&paths, "state", json!({})));
            let state = state.and_then(Result::ok).unwrap_or_default();
            let next = renew_notes(&state);
            let plans = plan_notes(&state);
            let plan = |name: &str| plans.get(name).map(String::as_str).unwrap_or_default();
            // Why nothing can be saved on this computer, and what a switch waits for.
            for what in ["obstacle", "switching"] {
                if let Some(text) = state[what]["text"].as_str() {
                    eprintln!("{text}");
                }
            }
            if quotas {
                let views = observe::read_accounts(&paths, &list, settings.reads_resets())?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&views)?);
                    return Ok(());
                }
                for v in views {
                    let tag = match v.state.place {
                        Where::Active => "ACTIVE ",
                        Where::Resting => "resting",
                        Where::SignedOut => "signed out",
                    };
                    let next = next.get(&v.state.name).map(String::as_str);
                    let detail = match (&v.usage, &v.usage_error, sign_in_note(&v.state, next)) {
                        (_, _, Some(note)) => note,
                        (Some(u), _, _) => windows(u) + plan(&v.state.name),
                        (None, Some(e), _) => e.clone() + plan(&v.state.name),
                        _ => String::new(),
                    };
                    println!(
                        "{:<8} {:<10} {:<24} {}",
                        v.state.name, tag, v.state.email, detail
                    );
                }
            } else {
                let states = vault::states(&paths, &list)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&states)?);
                    return Ok(());
                }
                for s in states {
                    let t = s.token.as_ref();
                    let place = match s.place {
                        Where::Active => "active",
                        Where::Resting => "resting",
                        Where::SignedOut => "signed out",
                    };
                    match sign_in_note(&s, next.get(&s.name).map(String::as_str)) {
                        Some(note) => {
                            println!("{:<8} {:<10} {:<24} {note}", s.name, place, s.email)
                        }
                        None => println!(
                            "{:<8} {:<10} {:<24} token until {}  refresh until {}{}{}",
                            s.name,
                            place,
                            s.email,
                            when(t.and_then(|t| t.expires_at)),
                            when(t.and_then(|t| t.refresh_expires_at)),
                            next.get(&s.name)
                                .map(|n| format!("  ({n})"))
                                .unwrap_or_default(),
                            plan(&s.name)
                        ),
                    }
                }
            }
        }
        Cmd::Export { names, out } => {
            let paths = Paths::from_env();
            let backup = bascule_core::backup::export(&paths, &names, chrono::Utc::now())?;
            if backup.accounts.is_empty() {
                bail!("no accounts to export");
            }
            let path = match out {
                Some(o) => std::path::absolute(o)?,
                None => bascule_core::backup::free_path(
                    &bascule_core::platform::downloads_dir(&paths.home),
                    &names,
                    chrono::Local::now(),
                ),
            };
            bascule_core::backup::write(&path, &backup)?;
            let with_web = backup
                .accounts
                .iter()
                .filter(|e| e.claude_ai.is_some())
                .count();
            observe::log(
                &paths,
                "accounts.export",
                json!({"accounts": backup.accounts.len(), "with_web": with_web}),
            );
            // Accounts whose Claude Code sign-in ended or could not be read: the file has none.
            let without: Vec<&str> = backup
                .accounts
                .iter()
                .filter(|e| e.claude_code.is_none())
                .map(|e| e.email.as_str())
                .collect();
            println!(
                "{} account(s) saved to {} ({} with a claude.ai session, {} with a Claude Code sign-in).\nThe file holds these sign-ins: keep it like a password.",
                backup.accounts.len(),
                path.display(),
                with_web,
                backup.accounts.len() - without.len()
            );
            if !without.is_empty() {
                println!("Without a Claude Code sign-in: {}.", without.join(", "));
            }
        }
        Cmd::Import { file } => {
            use bascule_core::backup;
            let paths = Paths::from_env();
            let text = std::fs::read_to_string(&file)
                .with_context(|| format!("read {}", file.display()))?;
            // Through the service when it runs: it shows the accounts at once, and puts Claude Code
            // on one of them when it has none.
            let report = if control::is_running(&paths) {
                control::call(&paths, "accounts.import", json!({"data": text}))?
            } else {
                let file = backup::parse(&text)?;
                let mut r = backup::import(&paths, &file)?;
                backup::settle(&paths, Some(&file), &mut r, &backup::check)?;
                let list = AccountList::load(&paths.accounts_file())?;
                let first = r.accounts.iter().find(|i| i.cli.brought());
                if let Some(first) = first.filter(|_| backup::nobody_signed_in(&paths)) {
                    let s = vault::switch(&paths, &list, &first.name)?;
                    observe::log(
                        &paths,
                        "switch",
                        json!({"from": s.from, "to": s.to, "reason": "first sign-in", "manual": false}),
                    );
                    r.active = Some(s.to);
                }
                observe::log(&paths, "accounts.import", serde_json::to_value(&r)?);
                serde_json::to_value(r)?
            };
            for i in report["accounts"].as_array().into_iter().flatten() {
                let text = |k: &str| i[k].as_str().unwrap_or("");
                let cli = match text("cli") {
                    "restored" => "Claude Code restored",
                    "restored_elsewhere" => "Claude Code restored from another computer (if it stays signed in there, the first to renew keeps it)",
                    "unchecked" => "Claude Code put back, not checked yet",
                    "unchecked_elsewhere" => "Claude Code put back from another computer, not checked yet (if it stays signed in there, the first to renew keeps it)",
                    "here" => "Claude Code already signed in",
                    "retired" => "Claude Code: renewed since the backup, sign in again",
                    "expired" => "Claude Code: its 30 days are over, sign in again",
                    "not_theirs" => "Claude Code: the sign-in in the file is another account's, not kept",
                    "error" => "Claude Code: could not be put back",
                    _ => "Claude Code: not in the backup",
                };
                let web = match text("web") {
                    "restored" => "claude.ai restored",
                    "here" => "claude.ai already saved",
                    "other_machine" => "claude.ai: sign in once in this computer's browser",
                    _ => "no claude.ai session",
                };
                println!("{:<10} {:<12} {cli}; {web}", text("status"), text("name"));
                if let Some(e) = i["error"].as_str() {
                    println!("{:<10} {:<12} {e}", "", "");
                }
            }
            if let Some(e) = report["error"].as_str() {
                println!("The names, icons and rotation could not be written: {e}");
            }
            if let Some(a) = report["active"].as_str() {
                println!("Claude Code now uses {a}.");
            }
        }
        Cmd::Limit {
            source,
            claim,
            resets_at,
            request_at_ms,
        } => {
            let paths = Paths::from_env();
            let r = revive::call(
                &paths,
                "command line",
                "limit.report",
                json!({"source": source, "claim": claim, "resets_at": resets_at, "request_at_ms": request_at_ms}),
            )?;
            println!("{r}");
        }
        Cmd::Switch { name, yes } => {
            let (paths, list, _) = load()?;
            let from = vault::active_account(&paths, &list)
                .map(|a| a.name.clone())
                .unwrap_or_else(|| "?".into());
            if !yes {
                confirm(&format!("Switch Claude Code from {from} to {name}? Every running session follows at its next request."))?;
            }
            // Through the service: it then knows, and resumes blocked sessions.
            let waits = say_what_it_waits_for(&paths);
            let done = by_the_service(&paths, "switch", json!({"to": name}));
            drop(waits);
            if done?.is_some() {
                println!("Switched {from} → {name}.");
                return Ok(());
            }
            if Settings::load(&paths.settings_file())
                .unwrap_or_default()
                .continue_sessions
            {
                vault::approve_moves(&paths, &list)?;
            }
            let report = vault::switch(&paths, &list, &name)?;
            observe::log(
                &paths,
                "switch",
                json!({"from": report.from, "to": report.to, "reason": "manual", "manual": true}),
            );
            std::thread::sleep(Duration::from_secs(3));
            if vault::recheck_account(&paths, &list, &name)? {
                observe::log(&paths, "switch.account_rewritten", json!({"to": name}));
            }
            println!(
                "Switched {} → {}.",
                report.from.as_deref().unwrap_or("?"),
                report.to
            );
            if let Some(e) = &report.name_error {
                eprintln!("Claude Code's config still names the other account: {e}");
            }
        }
        Cmd::Reset { name, yes } => use_reset(&load()?.0, &name, yes)?,
        Cmd::Login { name } => {
            let (paths, list, settings) = load()?;
            let account = list
                .by_name(&name)
                .with_context(|| format!("unknown account '{name}'"))?
                .clone();
            let mut l = Login::start(&paths, &account, None, None, &Default::default())?;
            eprintln!("Signing in {} ({}). Claude Code opens your browser; if the page shows a code, paste it here.", account.name, account.email);
            let (tx, rx) = channel::<String>();
            std::thread::spawn(move || {
                for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            });
            loop {
                while let Ok(line) = l.lines.try_recv() {
                    eprintln!("  {line}");
                }
                if let Ok(code) = rx.try_recv() {
                    if !code.trim().is_empty() {
                        l.submit_code(&code)?;
                    }
                }
                if let Some(status) = l.child.try_wait()? {
                    while let Ok(line) = l.lines.try_recv() {
                        eprintln!("  {line}");
                    }
                    if !status.success() {
                        bail!("claude auth login failed ({status})");
                    }
                    break;
                }
                std::thread::sleep(Duration::from_millis(150));
            }
            login::verify(&paths, &account)?;
            observe::log(&paths, "login", json!({"account": account.name}));
            // Its place is Claude Code's when it is the active account: the service puts it there, or
            // this command when the service does not run.
            let waits = if control::is_running(&paths) {
                let r = control::call(&paths, "login.adopt", json!({"account": account.name}))?;
                r["waits"].as_str().map(str::to_string)
            } else {
                match login::settle(&paths, &list, &account, &|s| {
                    login::prove(s, settings.reads_resets())
                })? {
                    login::Settled::Waits { why, .. } => Some(why),
                    _ => None,
                }
            };
            match waits {
                None => println!("{} signed in.", account.name),
                Some(why) => println!(
                    "{} signed in, but the new sign-in could not be checked yet ({why}): the current one stays until then{}.",
                    account.name,
                    if control::is_running(&paths) { "" } else { "; run `bascule daemon`, which tries again" }
                ),
            }
        }
        Cmd::Renew { name } => renew(name)?,
        Cmd::Refresh { name } => {
            let (paths, list, _) = load()?;
            let is_main = vault::active_account(&paths, &list)
                .map(|a| a.name == name)
                .unwrap_or(false);
            let slot = if is_main {
                paths.main.clone()
            } else {
                paths.account_slot(&name)
            };
            if !list.accounts.iter().any(|a| a.name == name) {
                bail!("'{name}' is not in the list of accounts");
            }
            let now = chrono::Utc::now().timestamp_millis();
            match slot.oauth()? {
                None => bail!("{name} is signed out of Claude Code: bascule login {name}"),
                Some(o) => {
                    if let Some(why) = bascule_core::store::sign_in_ended(&o, now) {
                        bail!("{name}: {}", ended_note(&name, &why, None));
                    }
                }
            }
            let before = vault::describe(&slot);
            vault::refresh(&slot, is_main, 10 * 60 * 1000)?;
            let after = vault::describe(&slot);
            if after == before {
                println!("{name}: {before}: still valid, nothing to refresh");
            } else {
                println!("{name}: {before} → {after}");
            }
        }
        Cmd::Artifacts { publish } => {
            let paths = Paths::from_env();
            let st = control::call(&paths, "artifacts.list", json!({}))?;
            let list = |key: &str| st[key].as_array().cloned().unwrap_or_default();
            let (lacks, left) = (list("lacks"), list("left"));
            let text = |v: &serde_json::Value| v.as_str().unwrap_or("?").to_string();
            println!(
                "{} pages in {} open sessions; {} lacks {}:",
                st["pages"],
                st["sessions"],
                text(&st["account"]),
                lacks.len()
            );
            for l in &lacks {
                let older = if l["update"] == true {
                    " (it has an older version)"
                } else {
                    ""
                };
                println!("  {}{older}", text(&l["url"]));
            }
            for l in &left {
                println!("  {} cannot follow: {}", text(&l["url"]), text(&l["why"]));
            }
            if publish && !lacks.is_empty() {
                // The service publishes them, and says in its journal what became of each.
                let since = chrono::Utc::now().timestamp_millis();
                control::call(&paths, "artifacts.publish", json!({}))?;
                loop {
                    std::thread::sleep(Duration::from_millis(500));
                    let st = control::call(&paths, "state", json!({}))?;
                    let ended = st["events"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .rev()
                        .find(|e| {
                            e["at"].as_i64() >= Some(since)
                                && e["kind"]
                                    .as_str()
                                    .is_some_and(|k| k.starts_with("artifacts."))
                        });
                    if let Some(e) = ended {
                        for i in e["data"]["items"].as_array().into_iter().flatten() {
                            println!("  {} → {}", text(&i["from_url"]), text(&i["url"]));
                        }
                        for l in e["data"]["left"].as_array().into_iter().flatten() {
                            let said = l["said"].as_str().map(|s| format!(" ({s})"));
                            println!(
                                "  {} cannot follow: {}{}",
                                text(&l["url"]),
                                text(&l["why"]),
                                said.unwrap_or_default()
                            );
                        }
                        if let Some(error) = e["data"]["error"].as_str() {
                            bail!("{error}");
                        }
                        break;
                    }
                    if st["pages"]["to"].is_null() {
                        break;
                    }
                    if st["pages"]["tries"].as_u64() > Some(0) {
                        println!("  not all could be published yet: Claude Bascule tries again by itself.");
                        break;
                    }
                }
            }
        }
        Cmd::Sessions => {
            let paths = Paths::from_env();
            let st = revive::call(&paths, "command line", "state", json!({}))?;
            for s in st["sessions"].as_array().into_iter().flatten() {
                let lt = &s["lastTurn"];
                println!(
                    "{:<44} {:<8} {:<34} {}{}{}",
                    s["session"].as_str().unwrap_or(""),
                    s["status"].as_str().unwrap_or("-"),
                    s["title"]
                        .as_str()
                        .unwrap_or("")
                        .chars()
                        .take(34)
                        .collect::<String>(),
                    if s["interactive"] == true {
                        ""
                    } else {
                        "(claude -p) "
                    },
                    if s["old_mod"] == true {
                        "(older mod) "
                    } else {
                        ""
                    },
                    match (lt["reason"].as_str(), lt["limit_kind"].as_str()) {
                        (Some("limit"), Some(k)) => format!("usage limit ({k})"),
                        (Some("limit"), None) => "usage limit".to_string(),
                        _ => String::new(),
                    }
                );
            }
        }
        Cmd::Observe { once } => {
            let (paths, list, settings) = load()?;
            if once {
                let views = observe::read_accounts(&paths, &list, settings.reads_resets())?;
                // The sessions come from the running service (the mod reports to it).
                let sessions = control::call(&paths, "state", json!({}))
                    .map(|st| st["sessions"].clone())
                    .unwrap_or(json!([]));
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &json!({"accounts": views, "sessions": sessions})
                    )?
                );
            } else {
                run_daemon(paths, true)?;
            }
        }
        Cmd::Daemon { observe_only } => {
            // Starts with no account too: the first run imports the signed-in one, the app adds more.
            run_daemon(Paths::from_env(), observe_only)?;
        }
        Cmd::Resume {
            send,
            add,
            text,
            sessions,
        } => {
            let paths = Paths::from_env();
            if add {
                let all = json!({"sessions": sessions});
                let r = revive::call(&paths, "command line", "resume.add", all)?;
                println!("{r}");
                return Ok(());
            }
            let st = revive::call(&paths, "command line", "state", json!({}))?;
            let entries = st["resume"].as_array().cloned().unwrap_or_default();
            if send {
                let ids: Vec<String> = if sessions.is_empty() {
                    entries
                        .iter()
                        .filter(|e| {
                            e["state"] == "ready"
                                || e["state"] == "needs_you"
                                || e["state"] == "failed"
                        })
                        .filter_map(|e| e["session"].as_str().map(str::to_string))
                        .collect()
                } else {
                    sessions
                };
                let texts: serde_json::Map<String, serde_json::Value> = match &text {
                    Some(t) => ids.iter().map(|i| (i.clone(), json!(t))).collect(),
                    None => Default::default(),
                };
                if ids.is_empty() {
                    bail!("no session waits to be resumed");
                }
                let r = control::call(
                    &paths,
                    "resume.send",
                    json!({"sessions": ids, "texts": texts}),
                )?;
                let left: Vec<&str> = r["unknown"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|s| s.as_str())
                    .collect();
                if !left.is_empty() {
                    eprintln!("not waiting to be resumed: {}", left.join(", "));
                }
                if left.len() == ids.len() {
                    bail!("nothing was sent");
                }
                println!("sent to {} session(s)", ids.len() - left.len());
            } else {
                for e in entries {
                    println!(
                        "{:<44} {:<10} {}  {}",
                        e["session"].as_str().unwrap_or(""),
                        e["state"].as_str().unwrap_or(""),
                        e["title"].as_str().unwrap_or(""),
                        e["note"].as_str().unwrap_or("")
                    );
                }
                println!("message: {}", st["default_message"].as_str().unwrap_or(""));
            }
        }
        Cmd::Usage { json } => {
            let paths = Paths::from_env();
            let state = control::call(&paths, "state", json!({}))?;
            let out = usage_view(&state, chrono::Utc::now().timestamp_millis());
            let none = |v: &serde_json::Value| v.as_array().is_none_or(Vec::is_empty);
            if none(&out["accounts"]) && !none(&state["accounts"]) {
                bail!("the service has just started and does not know its accounts yet: ask again in a moment");
            }
            if json {
                println!("{}", serde_json::to_string(&out)?);
            } else {
                for (i, a) in out["accounts"].as_array().into_iter().flatten().enumerate() {
                    let wins: Vec<String> = a["windows"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|w| {
                            format!(
                                "{} {:.0}%",
                                w["name"].as_str().unwrap_or("?"),
                                w["percent"].as_f64().unwrap_or(0.0)
                            )
                        })
                        .collect();
                    println!(
                        "{} {:<6} {}",
                        i + 1,
                        a["place"].as_str().unwrap_or(""),
                        wins.join(" · ")
                    );
                }
            }
        }
        Cmd::SetupStep { step } => match step {
            SetupStep::Swap { a, b } => bascule_core::platform::swap_folders(&a, &b)?,
            SetupStep::WentBack {
                version,
                back_to,
                why,
                notify,
            } => {
                let paths = Paths::from_env();
                bascule_core::update::went_back(&paths, &version, &back_to, &why, notify);
            }
        },
        Cmd::State => {
            let paths = Paths::from_env();
            let state = control::call(&paths, "state", json!({}))?;
            println!("{}", serde_json::to_string_pretty(&state)?);
        }
        Cmd::Config => {
            let (paths, _, settings) = load()?;
            println!(
                "# {}\n{}",
                paths.settings_file().display(),
                toml::to_string_pretty(&settings)?
            );
            println!("# resume message: {}", settings.resume_text());
        }
        Cmd::Uninstall => {
            let paths = Paths::from_env();
            // Running, it would put everything back.
            bascule_core::revive::end(&paths).context("nothing was taken out")?;
            let mut failed = false;
            for p in bascule_core::leave::run(&paths) {
                if let Some(e) = p.error {
                    failed = true;
                    println!("{}: {e}", p.what);
                } else if !p.gone.is_empty() {
                    println!("{}: {}", p.what, p.gone.join(", "));
                }
            }
            println!("Accounts and settings stay in {}", paths.state.display());
            if failed {
                std::process::exit(1);
            }
        }
        Cmd::Mod { cmd } => run_mod(cmd)?,
        Cmd::Heal => {
            let (paths, list, _) = load()?;
            let healed = vault::heal(&paths, &list)?;
            println!(
                "{}",
                if healed.is_empty() {
                    "nothing to heal".to_string()
                } else {
                    format!("put right: {}", json!(healed))
                }
            );
        }
    }
    Ok(())
}

/// `bascule renew`: start a sitting in the browser, and follow it.
fn renew(name: Option<String>) -> Result<()> {
    let paths = Paths::from_env();
    let r = control::call(
        &paths,
        "renew.start",
        json!({"account": name, "by": "command"}),
    )?;
    match r["mode"].as_str() {
        Some("none") => {
            println!("No sign-in ends within ten days.");
            return Ok(());
        }
        Some("auto") => {}
        _ => {
            let account = r["account"].as_str().unwrap_or("?");
            let why = match r["why"].as_str() {
                Some("connector") => "Claude Bascule Connector is turned off in the browser",
                Some("missing") => "no browser here has Claude Bascule Connector",
                Some("no_session") => "there is no desktop here for a browser to open in",
                _ => "the browser did not open",
            };
            bail!("{why}. Sign in by hand: bascule login {account}");
        }
    }
    println!(
        "Sign in to claude.ai in the window that opens in the browser ({} account(s)); closing it stops there.",
        r["accounts"].as_u64().unwrap_or(1)
    );
    // Followed until it is over: the service says who was signed in.
    let asked = chrono::Utc::now().timestamp_millis() - 5_000;
    let mut said = None;
    let mut lost = 0;
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let state = control::call(&paths, "state", json!({}))?;
        let label = |n: &str| {
            let all = state["accounts"].as_array().into_iter().flatten();
            let a = all.into_iter().find(|a| a["name"] == n);
            a.and_then(|a| a["label"].as_str()).unwrap_or(n).to_string()
        };
        let sitting = &state["sitting"];
        if sitting.is_object() {
            if let Some(a) = sitting["account"]
                .as_str()
                .filter(|a| said.as_deref() != Some(*a))
            {
                println!("  {} of {}: {}", sitting["n"], sitting["of"], label(a));
                said = Some(a.to_string());
            }
            continue;
        }
        let end =
            state["events"].as_array().into_iter().flatten().rfind(|e| {
                e["kind"] == "sitting.end" && e["at"].as_i64().is_some_and(|t| t > asked)
            });
        let Some(end) = end else {
            lost += 1;
            if lost > 20 {
                bail!("the service restarted meanwhile: `bascule status` says where each account stands");
            }
            continue;
        };
        let names = |k: &str| -> Vec<String> {
            let all = end["data"][k].as_array().into_iter().flatten();
            all.filter_map(|n| n.as_str().or(n["account"].as_str()))
                .map(label)
                .collect()
        };
        let (done, failed, left) = (names("done"), names("failed"), names("left"));
        let skipped = names("skipped");
        if !done.is_empty() {
            println!("Signed in again: {}.", done.join(", "));
        }
        for f in end["data"]["failed"].as_array().into_iter().flatten() {
            println!(
                "{} was not signed in: {}",
                label(f["account"].as_str().unwrap_or("?")),
                f["error"].as_str().unwrap_or("?")
            );
        }
        if !skipped.is_empty() {
            println!("Skipped: {}.", skipped.join(", "));
        }
        if !left.is_empty() {
            println!("Not done: {}.", left.join(", "));
        }
        if done.is_empty() || !failed.is_empty() {
            std::process::exit(1);
        }
        return Ok(());
    }
}

/// The conversations the sessions in the service's state show.
fn conversations(state: &serde_json::Value) -> Vec<String> {
    state["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s["conversation"].as_str().map(str::to_string))
        .collect()
}

fn run_mod(cmd: ModCmd) -> Result<()> {
    let paths = Paths::from_env();
    // Install, remove and status go through the service when it runs, so the app sees the result.
    let through = |method: &str,
                   direct: fn(&Paths) -> Result<claude_mod::ModStatus>|
     -> Result<serde_json::Value> {
        match by_the_service(&paths, method, json!({"refresh": true}))? {
            Some(st) => Ok(st),
            None => Ok(json!(direct(&paths)?)),
        }
    };
    match cmd {
        ModCmd::Install => println!("{}", through("mod.install", claude_mod::install)?),
        ModCmd::Remove => println!("{}", through("mod.remove", claude_mod::remove)?),
        ModCmd::Status => {
            println!("{}", through("mod.status", |p| Ok(claude_mod::status(p)))?);
            if let Ok(st) = control::call(&paths, "state", json!({})) {
                println!("sessions connected: {}", conversations(&st).len());
            }
        }
        ModCmd::Link => mod_link(&paths)?,
        ModCmd::Report => {
            use std::io::Read;
            let mut text = String::new();
            std::io::stdin().take(64 * 1024).read_to_string(&mut text)?;
            let report: serde_json::Value =
                serde_json::from_str(&whole_characters(text.trim())).context("report")?;
            println!("{}", control::call(&paths, "mod.report", report)?);
        }
    }
    Ok(())
}

/// A mod up to 0.18.1 cuts a title inside an emoji: half a character, which JSON writes as a lone
/// `\ud83d`, makes the whole report unreadable, and with it the session unknown. Each such half
/// becomes « � ».
fn whole_characters(json: &str) -> String {
    // The value of the escape at `i`, when it is one half of a character.
    let half = |i: usize| -> Option<u32> {
        let hex = json.get(i..i + 6)?.strip_prefix("\\u")?;
        let v = u32::from_str_radix(hex, 16).ok()?;
        (0xD800..0xE000).contains(&v).then_some(v)
    };
    let mut out = String::with_capacity(json.len());
    let mut i = 0;
    while let Some(c) = json[i..].chars().next() {
        let (len, lone) = match (half(i), half(i + 6)) {
            (Some(high), Some(low)) if high < 0xDC00 && low >= 0xDC00 => (12, false),
            (Some(_), _) => (6, true),
            // An escaped backslash is no start of another escape.
            _ if json[i..].starts_with("\\\\") => (2, false),
            _ => (c.len_utf8(), false),
        };
        out.push_str(if lone { "\\ufffd" } else { &json[i..i + len] });
        i += len;
    }
    out
}

/// The mod is told that the service is gone when it has not answered for this long: longer than
/// an update takes to restart it.
const AWAY: Duration = Duration::from_secs(120);

/// `bascule mod link`: started by the mod for a session's life. Reads `{session, pid}` on stdin,
/// then polls the service for that session's commands and prints each as a JSON line. Waits for
/// the service while it is down, says so when that lasts, and ends with the Claude Code process it
/// was started for.
fn mod_link(paths: &Paths) -> Result<()> {
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    let intro: serde_json::Value = serde_json::from_str(line.trim()).context("introduction")?;
    let session = intro["session"].as_str().context("no session")?.to_string();
    let pid = intro["pid"].as_u64().map(|p| p as u32);
    // The mod names the service's folder each time. The usual one needs no name: what this program
    // starts would be taken for a test's.
    if paths.state == bascule_core::paths::default_folders(&paths.home).0 {
        std::env::remove_var("BASCULE_STATE");
    }
    #[cfg(unix)]
    let parent = std::os::unix::process::parent_id();
    let alive = || {
        #[cfg(unix)]
        if std::os::unix::process::parent_id() != parent {
            return false;
        }
        pid.is_none_or(bascule_core::platform::pid_alive)
    };
    // The mod is gone when its end of the pipe is: stop with it.
    let say = |c: &serde_json::Value| -> Result<()> {
        let mut out = std::io::stdout();
        writeln!(out, "{c}")?;
        Ok(out.flush()?)
    };
    let mut silent: Option<std::time::Instant> = None;
    let mut away = false;
    while alive() {
        let next = control::call(
            paths,
            "mod.next",
            json!({"session": session, "timeout_ms": 20_000}),
        );
        let Ok(command) = next else {
            // Gone for a while: where the system does not start it again, the session does.
            revive::missed(paths, "session");
            let since = *silent.get_or_insert_with(std::time::Instant::now);
            if !away && since.elapsed() >= AWAY {
                away = true;
                say(&json!({"type": "service", "up": false}))?;
            }
            std::thread::sleep(Duration::from_secs(5));
            continue;
        };
        (silent, away) = (None, false);
        if !command.is_null() {
            say(&command)?;
            if command["type"] == "hello" {
                std::thread::sleep(Duration::from_secs(2));
            }
        }
    }
    Ok(())
}

/// `bascule usage`: numbers only. A window whose reset time has passed counts as 0 % (the service
/// may not have read the account again since). An account whose place is not known yet is left out.
fn usage_view(state: &serde_json::Value, now_ms: i64) -> serde_json::Value {
    use serde_json::Value;
    let iso = |ms: i64| {
        chrono::DateTime::from_timestamp_millis(ms)
            .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
    };
    let mut latest: Option<i64> = None;
    let accounts: Vec<Value> = state["accounts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| a["place"] != "unknown")
        .map(|a| {
            let place = if a["place"].as_str() == Some("active") { "active" } else { "rest" };
            let fetched = a["usage"]["fetched_at"].as_i64();
            if let Some(f) = fetched {
                latest = Some(latest.map_or(f, |l| l.max(f)));
            }
            let windows: Vec<Value> = a["usage"]["windows"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|w| {
                    let resets = w["resets_at"].as_str().map(str::to_string);
                    let passed = resets
                        .as_deref()
                        .and_then(|r| chrono::DateTime::parse_from_rfc3339(r).ok())
                        .is_some_and(|t| t.timestamp_millis() <= now_ms);
                    json!({
                        "name": w["name"],
                        "percent": if passed { 0.0 } else { w["percent"].as_f64().unwrap_or(0.0) },
                        "resets_at": resets
                            .as_deref()
                            .and_then(|r| chrono::DateTime::parse_from_rfc3339(r).ok())
                            .map(|t| t.with_timezone(&chrono::Utc).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
                    })
                })
                .collect();
            json!({"place": place, "fetched_at": fetched.and_then(iso), "windows": windows})
        })
        .collect();
    json!({"fetched_at": latest.and_then(iso), "accounts": accounts})
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The line a person pastes in the settings file, whatever the folder is called.
    #[test]
    fn a_folder_is_written_as_the_settings_file_takes_it() {
        assert_eq!(as_toml(r"C:\Users\u\claude"), r"'C:\Users\u\claude'");
        for folder in ["", "/home/u/it's here", "/a b", "C:\\x"] {
            let line = format!("claude_config_dir = {}", as_toml(folder));
            let read: Settings = toml::from_str(&line).unwrap();
            assert_eq!(read.claude_config_dir, folder);
        }
    }

    #[test]
    fn a_status_line_asks_for_a_sign_in_only_when_one_ended() {
        let mut s = vault::AccountState {
            name: "a".into(),
            email: "a@example.com".into(),
            place: Where::Resting,
            token: None,
            ended: None,
            credential_manager: None,
            error: None,
        };
        assert_eq!(sign_in_note(&s, None), None);
        s.error = Some("the login keychain is locked".into());
        let unread = sign_in_note(&s, None).unwrap();
        s.error = None;
        s.credential_manager = Some(bascule_core::credman::Credman::Anthropic);
        let apart = sign_in_note(&s, None).unwrap();
        assert!(unread.contains("keychain is locked") && apart.contains("Credential Manager"));
        assert!(!unread.contains("bascule login") && !apart.contains("bascule login"));
        s.credential_manager = None;
        s.ended = Some("time_limit".into());
        assert!(sign_in_note(&s, None).unwrap().ends_with("bascule login a"));
    }

    #[test]
    fn what_happens_next_to_a_sign_in_is_said_in_words() {
        let by = 1_800_000_000_000i64;
        let note = |renew: serde_json::Value| {
            renew_note(&json!({"name": "a", "renew": renew, "renew_by": by})).unwrap_or_default()
        };
        assert_eq!(
            note(json!({"running": false, "asks": true})),
            format!(
                "sign in to claude.ai again before {}, one minute: bascule renew a",
                when(Some(by))
            )
        );
        assert!(note(json!({"running": true, "sitting": false})).contains("now"));
        assert!(note(json!({"running": true, "sitting": true})).contains("window"));
        assert!(note(json!({"hold": "later", "next_ms": by})).contains("next one at"));
        assert!(note(json!({"hold": "check", "next_ms": by})).contains("checked"));
        assert_eq!(renew_note(&json!({"renew": null})), None);
        assert_eq!(
            ended_note("a", "time_limit", None),
            "sign-in ended (its time was up): bascule login a"
        );
        assert_eq!(
            ended_note("a", "revoked", Some("being renewed in the browser now")),
            "sign-in ended (revoked): being renewed in the browser now"
        );
    }

    #[test]
    fn a_report_with_half_an_emoji_is_read() {
        let read = |json: &str| {
            let r = serde_json::from_str::<serde_json::Value>(&whole_characters(json));
            r.unwrap()["title"].as_str().unwrap().to_string()
        };
        assert_eq!(read(r#"{"title": "xx\ud83d…"}"#), "xx\u{fffd}…");
        assert_eq!(read(r#"{"title": "\ude80 xx"}"#), "\u{fffd} xx");
        // A whole one, an escaped backslash before a « u », a plain text: as they are.
        assert_eq!(read(r#"{"title": "\ud83d\ude80 xx"}"#), "🚀 xx");
        assert_eq!(read(r#"{"title": "C:\\ud83d"}"#), r"C:\ud83d");
        assert_eq!(read(r#"{"title": "é 🚀 \n"}"#), "é 🚀 \n");
    }

    #[test]
    fn usage_is_numbers_only() {
        let state = json!({"accounts": [
            {"name": "perso", "email": "someone@example.com", "label": "Perso", "place": "active",
             "token": {"expires_at": 1}, "usage": {"fetched_at": 1795000000000i64, "windows": [
                {"name": "seven_day", "percent": 71.0, "resets_at": "2026-11-24T07:00:00+00:00", "severity": "warning", "active": true},
                {"name": "model:Fable", "percent": 100.0, "resets_at": "2026-11-01T00:00:00+00:00"}]}},
            {"name": "work", "email": "w@example.com", "place": "resting", "usage": null},
            {"name": "new", "email": "n@example.com", "place": "unknown", "usage": null}]});
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-20T00:00:00+00:00")
            .unwrap()
            .timestamp_millis();
        let v = usage_view(&state, now);
        let text = v.to_string();
        for secret in [
            "perso",
            "someone",
            "Perso",
            "example.com",
            "work",
            "token",
            "severity",
        ] {
            assert!(!text.contains(secret), "{secret} leaked: {text}");
        }
        assert_eq!(v["accounts"][0]["place"], "active");
        assert_eq!(v["accounts"][0]["windows"][0]["percent"], 71.0);
        assert_eq!(
            v["accounts"][0]["windows"][0]["resets_at"],
            "2026-11-24T07:00:00Z"
        );
        assert_eq!(v["accounts"][0]["windows"][1]["percent"], 0.0); // reset already passed
        assert_eq!(v["accounts"].as_array().unwrap().len(), 2);
        assert_eq!(v["accounts"][1]["place"], "rest");
        assert_eq!(v["accounts"][1]["windows"].as_array().unwrap().len(), 0);
        assert!(v["fetched_at"].as_str().unwrap().starts_with("2026-11-18T"));
    }
}
