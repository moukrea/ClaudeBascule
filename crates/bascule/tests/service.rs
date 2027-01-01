//! End-to-end tests of the real service: `bascule daemon` runs as a process of its own, on
//! throwaway folders (`HOME`, `BASCULE_STATE`, `BASCULE_CONFIG`, `BASCULE_CLAUDE_DIR`), with a local
//! server in Anthropic's and GitHub's place (`BASCULE_TEST_SERVER`, `net::address`) and stand-ins for
//! the programs it runs (`claude`, `notify-send`, a browser, Python). Nothing leaves the computer and
//! nothing of its user is read.
//!
//! The stand-ins are this same program: it has no libtest harness, and does what the name it is
//! started under says.
//!
//!   cargo test -p bascule --test service [-- <part of a test's name>]

use bascule_core::config::AccountList;
use bascule_core::control;
use bascule_core::paths::Paths;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DAY: i64 = 86_400_000;
const HOUR: i64 = 3_600_000;

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap()
        .to_rfc3339()
}

// ---- the programs the service runs -----------------------------------------------------------

mod fake {
    use super::*;

    fn dir() -> PathBuf {
        PathBuf::from(std::env::var_os("FAKE_DIR").expect("FAKE_DIR"))
    }

    fn record(name: &str, args: &[String]) {
        // Windows' notifications carry their text in the environment.
        let line = json!({"program": name, "args": args, "title": std::env::var("CB_TITLE").ok(),
            "config": std::env::var("CLAUDE_CONFIG_DIR").ok(), "display": std::env::var("DISPLAY").ok()});
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir().join("calls.jsonl"))
            .unwrap();
        // In one write: two programs that start together do not mix their lines.
        f.write_all(format!("{line}\n").as_bytes()).unwrap();
    }

    fn object(path: &Path) -> Value {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(json!({}))
    }

    /// The next sign-in of the account whose tokens these are: `RT.pro.1` gives `RT.pro.2`.
    fn next(oauth: &Value, expires: i64) -> Value {
        let mut parts: Vec<String> = oauth["refreshToken"]
            .as_str()
            .unwrap()
            .split('.')
            .map(str::to_string)
            .collect();
        parts[2] = (parts[2].parse::<u32>().unwrap() + 1).to_string();
        let rt = parts.join(".");
        let mut o = oauth.clone();
        o["accessToken"] = json!(rt.replacen("RT", "AT", 1));
        o["refreshToken"] = json!(rt);
        o["expiresAt"] = json!(now() + 8 * HOUR);
        o["refreshTokenExpiresAt"] = json!(expires);
        o
    }

    pub fn claude(args: &[String]) {
        record("claude", args);
        let slot = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from);
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        match words.as_slice() {
            ["--version"] => println!("2.1.352 (Claude Code)"),
            ["plugin", "list", ..] => println!("[]"),
            ["plugin", "uninstall", ..] => {
                println!("{}", json!({"failureCode": "not_installed"}))
            }
            ["plugin", "marketplace", "remove", ..] => {
                println!("{}", json!({"failureCode": "not_configured"}))
            }
            // Lists the account's connectors, and refreshes an expired token on the way.
            ["mcp", "list"] | ["mcp", "get", ..] => {
                let creds = slot.unwrap().join(".credentials.json");
                let mut all = object(&creds);
                if !dir().join("no-refresh").exists()
                    && all["claudeAiOauth"]["refreshToken"].is_string()
                {
                    // Anthropic answered; the new token is saved a moment later.
                    if let Ok(ms) = std::fs::read_to_string(dir().join("slow-refresh")) {
                        std::thread::sleep(Duration::from_millis(ms.trim().parse().unwrap()));
                    }
                    let ends = all["claudeAiOauth"]["refreshTokenExpiresAt"]
                        .as_i64()
                        .unwrap();
                    all["claudeAiOauth"] = next(&all["claudeAiOauth"], ends);
                    std::fs::write(&creds, all.to_string()).unwrap();
                }
            }
            // Opens its page (with $BROWSER), waits for the consent, writes the new sign-in.
            ["auth", "login", "--email", email] => {
                let url = format!(
                    "https://claude.com/cai/oauth/authorize?code=true&client_id={}&login_hint={email}",
                    bascule_core::pages::CC_CLIENT
                );
                println!("Opening browser to sign in…");
                match std::env::var_os("BROWSER") {
                    Some(b) => {
                        Command::new(b).arg(&url).status().unwrap();
                        let end = Instant::now() + at_most(20);
                        while !dir().join("approved").exists() && Instant::now() < end {
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        if !dir().join("approved").exists() {
                            std::process::exit(1);
                        }
                    }
                    None => println!("If the browser didn't open, visit: {url}"),
                }
                let slot = slot.expect("a sign-in runs in the account's own folder");
                let name = email.split('@').next().unwrap();
                let creds = slot.join(".credentials.json");
                let mut all = object(&creds);
                all["claudeAiOauth"] = next(
                    &json!({"refreshToken": format!("RT.{name}.100")}),
                    now() + 30 * DAY,
                );
                std::fs::write(&creds, all.to_string()).unwrap();
                let conf = slot.join(".claude.json");
                let mut c = object(&conf);
                c["oauthAccount"] = account(name);
                std::fs::write(&conf, c.to_string()).unwrap();
            }
            _ => {}
        }
    }

    /// The accessibility helper: `python3 -I - <what> ...`, its script on stdin; or `python3 -I -c <start>
    /// <length> serve`, its requests after the script. The browser shows the last page opened: Claude in
    /// Chrome's options, which follow the account claude.ai is on, or Claude Code's consent.
    pub fn python(args: &[String]) {
        use std::io::BufRead;
        record("python3", args);
        let mut input = std::io::stdin().lock();
        if args.last().map(String::as_str) != Some("serve") {
            let mut script = String::new();
            let _ = input.read_to_string(&mut script);
            match args.get(2).map(String::as_str) {
                Some("bus") => {
                    // Every process is on it: a browser somebody has open on this computer too.
                    let all = std::fs::read_dir("/proc").unwrap().flatten();
                    let pid = |e: std::fs::DirEntry| e.file_name().to_str()?.parse::<u32>().ok();
                    let pids: Vec<u32> = all.filter_map(pid).collect();
                    println!("{}", json!({"bus": true, "on": true, "pids": pids}))
                }
                _ => println!("{}", json!({"ok": false, "error": "not in this test"})),
            }
            return;
        }
        let mut script = vec![0; args[3].parse().unwrap()];
        input.read_exact(&mut script).unwrap();
        println!("{}", json!({"a": "ready"}));
        let approved = dir().join("approved");
        for line in input.lines().map_while(Result::ok) {
            let asked: Value = serde_json::from_str(&line).unwrap();
            let opened = lines(&dir().join("calls.jsonl"));
            let page = (opened.iter().rev())
                .find(|c| c["program"] == "google-chrome")
                .and_then(|c| c["args"].as_array()?.last()?.as_str())
                .unwrap_or_default();
            let consent = page.contains("client_id=");
            let answer = match asked["do"].as_str() {
                Some("documents") if consent && approved.exists() => json!([]),
                Some("documents") => json!([[
                    0,
                    page.replace("https://claude.com/cai/", "https://claude.ai/")
                ]]),
                Some("page") => {
                    let on = std::fs::read_to_string(dir().join("claude")).unwrap_or_default();
                    let button = if consent { "Authorize" } else { "Log out" };
                    json!({"controls": [[1, "button", button]], "text": format!("{on}@example.com")})
                }
                Some("press") => {
                    std::fs::write(&approved, "").unwrap();
                    json!(true)
                }
                _ => json!(true),
            };
            println!("{}", json!({"a": answer}));
        }
    }

    pub fn other(name: &str, args: &[String]) {
        record(name, args);
        // The desktop systemd's user session knows, when the test has one.
        if name == "systemctl" {
            match std::fs::read_to_string(dir().join("desktop")) {
                Ok(vars) if args.iter().any(|a| a == "show-environment") => print!("{vars}"),
                _ => std::process::exit(1),
            }
        }
        // Somebody is at the computer, unless the test says so.
        if name == "loginctl" {
            let away = dir().join("away").exists();
            match args.iter().any(|a| a == "show-user") {
                true => println!("1"),
                false => println!("LockedHint={}", if away { "yes" } else { "no" }),
            }
        }
        // A question stays until its program takes it back, as on GNOME.
        #[cfg(target_os = "linux")]
        if name == "notify-send"
            && args.iter().any(|a| a == "--wait")
            && dir().join("asks").exists()
        {
            use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
            static BACK: AtomicBool = AtomicBool::new(false);
            extern "C" fn back(_: i32) {
                BACK.store(true, SeqCst)
            }
            extern "C" {
                fn signal(signal: i32, answer: extern "C" fn(i32)) -> usize;
            }
            // SAFETY: SIGINT's answer writes one atomic, nothing else.
            unsafe { signal(2, back) };
            // Not for longer than its test.
            while !BACK.load(SeqCst) && dir().exists() {
                std::thread::sleep(Duration::from_millis(20));
            }
            if dir().exists() {
                record("taken back", args);
            }
        }
        // No systemd here, unless the test says so: what it would have started is started directly.
        if name == "systemd-run" {
            let scope = args.iter().position(|a| a == "--");
            if let Some(i) = scope.filter(|_| dir().join("scopes").exists()) {
                if args[i + 1] == "true" {
                    return;
                }
                let done = Command::new(&args[i + 1]).args(&args[i + 2..]).status();
                std::process::exit(done.unwrap().code().unwrap_or(1));
            }
            std::process::exit(1);
        }
    }
}

fn account(name: &str) -> Value {
    json!({"emailAddress": format!("{name}@example.com"), "accountUuid": format!("u-{name}"),
        "organizationUuid": format!("o-{name}")})
}

fn sign_in(name: &str) -> Value {
    json!({"accessToken": format!("AT.{name}.1"), "refreshToken": format!("RT.{name}.1"),
        "expiresAt": now() + 8 * HOUR, "refreshTokenExpiresAt": now() + 20 * DAY,
        "subscriptionType": "max", "rateLimitTier": "default_claude_max_5x"})
}

// ---- Anthropic's usage API and GitHub's releases ---------------------------------------------

#[derive(Default)]
struct Answers {
    /// Each account's windows: name, percent, reset time (ms).
    usage: HashMap<String, Vec<(String, f64, i64)>>,
    /// Accounts whose reads are refused (429).
    refused: HashSet<String>,
    /// Every access token a quota read carried.
    tokens: Vec<String>,
    /// The weekly resets offered to an account: how many are left.
    offers: HashMap<String, u64>,
    /// The requests to use one: whose, their id, whether one was used for it. The answer to the next one is
    /// lost.
    claims: Vec<(String, String, bool)>,
    lost: bool,
    /// The files GitHub serves, by the end of their address.
    files: BTreeMap<String, String>,
    unknown: Vec<String>,
}

impl Answers {
    /// An offered reset is asked for, as Claude Code does it. One is used for one request; None: the
    /// answer is lost.
    fn claim(&mut self, who: &str, target: &str, body: &str) -> Option<Value> {
        let b: Value = serde_json::from_str(body).unwrap_or_default();
        let (offer, id) = (
            format!("weekly-{who}"),
            b["request_id"].as_str().unwrap_or(""),
        );
        let right = target.ends_with(&format!("/organizations/o-{who}/reset_rate_limits"))
            && b["program"] == "cedar_ember"
            && b["grant_id"] == offer.as_str()
            && id.len() == 36;
        let served = self.claims.iter().any(|(_, i, used)| i == id && *used);
        let left = self.offers.get(who).copied().unwrap_or(0);
        let used = right && !served && left > 0;
        self.claims.push((who.into(), id.into(), used));
        if used {
            self.offers.insert(who.into(), left - 1);
            for w in self.usage.get_mut(who).into_iter().flatten() {
                if w.0 == "seven_day" {
                    w.1 = 0.0;
                }
            }
        }
        let result = match (right, used) {
            (true, true) => "reset",
            (true, false) => "already_used",
            _ => "ineligible",
        };
        (!std::mem::take(&mut self.lost)).then(|| json!({ "result": result }))
    }
}

fn serve(answers: Arc<Mutex<Answers>>) -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let answers = answers.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut first = String::new();
                let _ = r.read_line(&mut first);
                let target = first.split_whitespace().nth(1).unwrap_or("").to_string();
                let (mut token, mut length) = (String::new(), 0);
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':') {
                        if k.eq_ignore_ascii_case("authorization") {
                            token = v.trim().trim_start_matches("Bearer ").to_string();
                        }
                        if k.eq_ignore_ascii_case("content-length") {
                            length = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                let mut sent = vec![0; length];
                let _ = r.read_exact(&mut sent);
                let sent = String::from_utf8_lossy(&sent).to_string();
                let mut a = answers.lock().unwrap();
                let (status, body) = if target.ends_with("/reset_rate_limits") {
                    let who = token.split('.').nth(1).unwrap_or("").to_string();
                    match a.claim(&who, &target, &sent) {
                        Some(v) => ("200 OK", v.to_string()),
                        None => return,
                    }
                } else if target.starts_with("/api.anthropic.com/api/hello") {
                    ("200 OK", String::new())
                } else if target.starts_with("/api.anthropic.com/api/oauth/usage") {
                    let who = token.split('.').nth(1).unwrap_or("").to_string();
                    a.tokens.push(token);
                    if a.refused.contains(&who) {
                        ("429 Too Many Requests", "{}".to_string())
                    } else {
                        let mut v = json!({"limits": []});
                        for (name, percent, resets) in
                            a.usage.get(&who).cloned().unwrap_or_default()
                        {
                            // Its reset passed: the window is empty again.
                            let p = if resets <= now() { 0.0 } else { percent };
                            // A model's weekly window comes in `limits`, the others by name.
                            match name.strip_prefix("model:") {
                                Some(m) => v["limits"].as_array_mut().unwrap().push(json!({
                                    "kind": "weekly_scoped", "percent": p, "resets_at": iso(resets),
                                    "scope": {"model": {"display_name": m}}, "is_active": p >= 100.0})),
                                None => {
                                    v[&name] = json!({"utilization": p, "resets_at": iso(resets)})
                                }
                            }
                        }
                        if let Some(left) = a
                            .offers
                            .get(&who)
                            .filter(|_| target.contains("cedar_ember=1"))
                        {
                            v["cedar_ember"] = json!({"grants": [{"id": format!("weekly-{who}"),
                                "label": "One weekly reset", "resets_total": 2, "resets_left": left,
                                "usable_now": *left > 0, "use_requires_limit": false, "paused": false,
                                "clears": ["seven_day"], "ends_at": iso(now() + 5 * DAY)}]});
                        }
                        ("200 OK", v.to_string())
                    }
                } else {
                    let path = target.split('?').next().unwrap_or("").to_string();
                    let file = a
                        .files
                        .iter()
                        .find(|(k, _)| path.ends_with(k.as_str()))
                        .map(|(_, v)| v.clone());
                    match file {
                        Some(f) => ("200 OK", f),
                        None => {
                            // The service asks for `/<host>/…` (`net::address`). The rest comes from
                            // a program of this computer that looks at whatever listens on it.
                            let path = target.trim_start_matches('/');
                            let host = path.split_once('/').map_or("", |(host, _)| host);
                            if host.contains('.') {
                                a.unknown.push(target);
                            }
                            ("404 Not Found", String::new())
                        }
                    }
                };
                drop(a);
                let mut s = s;
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nRetry-After: 0\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    port
}

// ---- one computer ----------------------------------------------------------------------------

/// A computer of its own: Claude Code signed in with the first account, the others in the vault.
struct World {
    root: PathBuf,
    paths: Paths,
    answers: Arc<Mutex<Answers>>,
    port: u16,
    program: PathBuf,
    /// More variables for the programs, and whether they are told where the folders are.
    more: Vec<(String, String)>,
    told: bool,
    service: Mutex<Option<Child>>,
    children: Mutex<Vec<Child>>,
}

/// Where the service keeps the Claude Code mod's hooks.
const MOD: &str = "state/claude-mod/bascule/hooks";

const SETTINGS: &str =
    "language = \"en\"\nnotify = true\ncheck_updates = false\ncic_follow = false\n\
    collect_seconds = 0\nspontaneous_restart_seconds = 0\nconfirm_seconds = 60\nauto_send = true\n\
    min_switch_gap_seconds = 0\nactive_poll_seconds = 15\nreset_margin_seconds = 0\nread_resets = false\n";

/// The program that shows notifications here.
const NOTIFIER: &str = if cfg!(windows) {
    "powershell"
} else if cfg!(target_os = "macos") {
    "osascript"
} else {
    "notify-send"
};

/// The programs the service may start, all played by this one.
const STAND_INS: &[&str] = &[
    "claude",
    "notify-send",
    "osascript",
    "powershell",
    "systemd-run",
    "systemctl",
    "loginctl",
    "bascule-app",
    "gsettings",
    "google-chrome",
    "python3",
    "xdg-open",
    "update-desktop-database",
];

/// macOS: a home of its own for the whole run, with a throwaway login keychain, where the service
/// (and Claude Code) keeps the sign-ins. Returns it: made here, it is removed at the end.
#[cfg(target_os = "macos")]
fn keychain_home() -> PathBuf {
    let home = scratch().join(format!("bsv-home-{}", std::process::id()));
    for d in ["Library/Keychains", "Library/Preferences"] {
        std::fs::create_dir_all(home.join(d)).unwrap();
    }
    std::env::set_var("HOME", &home);
    let k = home.join("Library/Keychains/login.keychain-db");
    let k = k.to_str().unwrap();
    for args in [
        vec!["create-keychain", "-p", "x", k],
        vec!["list-keychains", "-d", "user", "-s", k],
        vec!["default-keychain", "-d", "user", "-s", k],
        vec!["unlock-keychain", "-p", "x", k],
        vec!["set-keychain-settings", k],
    ] {
        let st = Command::new("/usr/bin/security").args(&args).status();
        println!("security {}: {st:?}", args[0]);
    }
    home
}

/// Where these tests put their folders: a socket's path has about a hundred characters at most, which a
/// temporary folder with a long name (macOS's, a build machine's) uses up.
fn scratch() -> PathBuf {
    let tmp = std::env::temp_dir();
    if cfg!(unix) && tmp.as_os_str().len() > 20 {
        "/tmp".into()
    } else {
        tmp
    }
}

impl World {
    fn new(tag: &str, accounts: &[&str]) -> World {
        let root = scratch().join(format!("bsv-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["home", "state", "config", "claude", "bin", "fake"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let me = std::env::current_exe().unwrap();
        for p in STAND_INS {
            #[cfg(unix)]
            std::os::unix::fs::symlink(&me, root.join("bin").join(p)).unwrap();
            // A copy when the temporary folder is on another drive.
            #[cfg(windows)]
            {
                let to = root.join("bin").join(format!("{p}.exe"));
                std::fs::hard_link(&me, &to)
                    .or_else(|_| std::fs::copy(&me, &to).map(|_| ()))
                    .unwrap();
            }
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink("/bin/sh", root.join("bin/sh")).unwrap();
        #[cfg(target_os = "macos")]
        std::os::unix::fs::symlink("/usr/bin/security", root.join("bin/security")).unwrap();
        let mut paths = Paths::from_env();
        // macOS: the home whose keychain this program reads too (`keychain_home`).
        if !cfg!(target_os = "macos") {
            paths.home = root.join("home");
        }
        paths.state = root.join("state");
        paths.vault = paths.state.join("accounts");
        paths.config_dir = root.join("config");
        // macOS: the vault's sign-ins go to the keychain, as they really do.
        paths.files_only = !cfg!(target_os = "macos");
        paths.main = bascule_core::store::Slot::config_dir(root.join("claude")).files_only();
        // The window counts as open: the service does not start it.
        std::fs::write(paths.state.join("app.pid"), std::process::id().to_string()).unwrap();
        std::fs::write(paths.settings_file(), SETTINGS).unwrap();
        let answers = Arc::new(Mutex::new(Answers::default()));
        let port = serve(answers.clone());
        let w = World {
            root,
            paths,
            answers,
            port,
            program: PathBuf::from(env!("CARGO_BIN_EXE_bascule")),
            more: vec![],
            told: true,
            service: Mutex::new(None),
            children: Mutex::new(vec![]),
        };
        let mut list = AccountList::default();
        for (i, a) in accounts.iter().enumerate() {
            list.add(&format!("{a}@example.com")).unwrap();
            w.usage(
                a,
                &[("five_hour", 10.0, HOUR), ("seven_day", 20.0, 3 * DAY)],
            );
            let slot = if i == 0 {
                w.paths.main.clone()
            } else {
                w.paths.account_slot(a)
            };
            std::fs::create_dir_all(&slot.dir).unwrap();
            write(
                &slot.creds,
                &json!({"mcpOAuth": {"kept": true}, "claudeAiOauth": sign_in(a)}),
            );
            write(
                &slot.conf,
                &json!({"oauthAccount": account(a), "projects": {"kept": true}}),
            );
        }
        list.save(&w.paths.accounts_file()).unwrap();
        w
    }

    /// What Anthropic says of an account from now on: (window, percent, reset in ms from now).
    fn usage(&self, name: &str, windows: &[(&str, f64, i64)]) {
        self.answers.lock().unwrap().usage.insert(
            name.into(),
            windows
                .iter()
                .map(|(n, p, r)| (n.to_string(), *p, now() + r))
                .collect(),
        );
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(&self.program);
        c.args(args)
            .env_clear()
            .envs(
                ["SystemRoot", "SystemDrive", "windir", "USER", "LOGNAME"]
                    .iter()
                    .filter_map(|k| Some((k, std::env::var_os(k)?))),
            )
            .env("HOME", &self.paths.home)
            .env("USERPROFILE", &self.paths.home)
            .env("LOCALAPPDATA", self.paths.home.join("Local"))
            .env("APPDATA", self.paths.home.join("Roaming"))
            .env("TEMP", std::env::temp_dir())
            .env("TMP", std::env::temp_dir())
            .env("PATH", self.root.join("bin"))
            .env("BASCULE_CLAUDE_DIR", &self.paths.main.dir)
            .env(
                "BASCULE_TEST_SERVER",
                format!("http://127.0.0.1:{}", self.port),
            )
            .env("BASCULE_TEST_PYTHON", self.root.join("bin/python3"))
            .env("FAKE_DIR", self.root.join("fake"))
            .env("TMPDIR", std::env::temp_dir())
            .envs(self.more.clone());
        if self.told {
            c.env("BASCULE_STATE", &self.paths.state)
                .env("BASCULE_CONFIG", &self.paths.config_dir);
        }
        c
    }

    /// This computer's folders are where they are for anybody, under its home: the system may start
    /// the service, and nothing says where it is.
    fn usual_folders(&mut self) {
        let home = self.paths.home.clone();
        let (state, config) = if cfg!(windows) {
            (
                home.join("Local/ClaudeBascule"),
                home.join("Roaming/ClaudeBascule"),
            )
        } else if cfg!(target_os = "macos") {
            let d = home.join("Library/Application Support/ClaudeBascule");
            (d.clone(), d)
        } else {
            (
                home.join(".local/state/bascule"),
                home.join(".config/bascule"),
            )
        };
        for (from, to) in [("state", &state), ("config", &config)] {
            std::fs::create_dir_all(to).unwrap();
            for f in std::fs::read_dir(self.root.join(from)).unwrap().flatten() {
                std::fs::rename(f.path(), to.join(f.file_name())).unwrap();
            }
        }
        self.paths.state = state;
        self.paths.vault = self.paths.state.join("accounts");
        self.paths.config_dir = config;
        self.told = false;
    }

    /// The process that answers now.
    fn pid(&self) -> Option<u32> {
        let p = control::ping(&self.paths, at_most(5))?;
        p["pid"].as_u64().map(|p| p as u32)
    }

    /// Start the service and wait for its first answer.
    fn start(&self) {
        self.start_as(&["daemon"])
    }

    fn start_as(&self, args: &[&str]) {
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.root.join("service.log"))
            .unwrap();
        let mut c = self.command(args);
        c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(log);
        let end = Instant::now() + at_most(20);
        let child = loop {
            match c.spawn() {
                // Just copied, and another test's program started meanwhile holds the copy open for
                // the time of its own start (Linux).
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                    assert!(Instant::now() < end, "{e}");
                    std::thread::sleep(Duration::from_millis(20));
                }
                child => break child.unwrap(),
            }
        };
        *self.service.lock().unwrap() = Some(child);
        loop {
            if self
                .call("state", json!({}))
                .is_ok_and(|s| s["accounts"].is_array())
            {
                return;
            }
            let ended = self
                .service
                .lock()
                .unwrap()
                .as_mut()
                .unwrap()
                .try_wait()
                .unwrap();
            if ended.is_some() || Instant::now() > end {
                panic!("the service did not start ({ended:?}): {}", self.log());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The service dies at once, as in a power cut.
    fn kill(&self) {
        if let Some(mut c) = self.service.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.root.join("service.log")).unwrap_or_default()
    }

    fn call(&self, method: &str, params: Value) -> anyhow::Result<Value> {
        control::call(&self.paths, method, params)
    }

    fn state(&self) -> Value {
        self.call("state", json!({})).unwrap_or(Value::Null)
    }

    /// Have the service read every account now, then act on it.
    fn reread(&self) {
        self.call("reread", json!({})).unwrap();
    }

    fn wait(&self, what: &str, secs: u64, cond: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + at_most(secs);
        loop {
            let s = self.state();
            if cond(&s) {
                return s;
            }
            if Instant::now() > end {
                let tail: Vec<String> = self
                    .journal()
                    .iter()
                    .rev()
                    .take(12)
                    .map(|e| format!("  {} {}", e["kind"], e["data"]))
                    .collect();
                panic!(
                    "not within {:?}: {what}\nactive {} resume {}\njournal, latest first:\n{}\n{}",
                    at_most(secs),
                    s["active"],
                    s["resume"],
                    tail.join("\n"),
                    self.log()
                );
            }
            std::thread::sleep(Duration::from_millis(60));
        }
    }

    fn journal(&self) -> Vec<Value> {
        lines(&self.paths.log_file())
    }

    fn events(&self, kind: &str) -> Vec<Value> {
        self.journal()
            .into_iter()
            .filter(|e| e["kind"] == kind)
            .map(|e| e["data"].clone())
            .collect()
    }

    /// The programs the service ran, with their arguments.
    fn calls(&self, program: &str) -> Vec<Value> {
        lines(&self.root.join("fake/calls.jsonl"))
            .into_iter()
            .filter(|c| c["program"] == program)
            .collect()
    }

    /// One live copy of each account's sign-in, and Claude Code's place holds the tokens of the
    /// account it names. Returns that account.
    fn custody(&self, accounts: &[&str]) -> String {
        self.places(accounts).unwrap()
    }

    /// The same, once a service that starts after a kill has put the places right: a lock the one
    /// before left is given back a few seconds later.
    fn custody_comes(&self, accounts: &[&str]) {
        self.wait("every sign-in in one place", 10, |_| {
            self.places(accounts).is_ok()
        });
        self.custody(accounts);
    }

    fn places(&self, accounts: &[&str]) -> Result<String, String> {
        let rt = |o: Option<Value>| o.and_then(|o| o["refreshToken"].as_str().map(str::to_string));
        let main = rt(self.paths.main.oauth().unwrap());
        let mut held: Vec<String> = main.iter().cloned().collect();
        for a in accounts {
            held.extend(rt(self.paths.account_slot(a).oauth().unwrap()));
        }
        let who = |t: &str| t.split('.').nth(1).unwrap().to_string();
        for a in accounts {
            let n = held.iter().filter(|t| who(t) == *a).count();
            if n != 1 {
                return Err(format!("{a}'s sign-in is held {n} times: {held:?}"));
            }
        }
        let named = self.paths.main.email().unwrap();
        let name = named.split('@').next().unwrap().to_string();
        if main.as_deref().map(who).as_ref() != Some(&name) {
            return Err(format!("Claude Code's place says {named}: {held:?}"));
        }
        Ok(name)
    }

    /// A program started for the test, its output line by line.
    fn spawn(&self, args: &[&str], input: &str) -> std::sync::mpsc::Receiver<Value> {
        let mut c = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let out = c.stdout.take().unwrap();
        self.children.lock().unwrap().push(c);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for l in BufReader::new(out).lines().map_while(Result::ok) {
                let _ = tx.send(serde_json::from_str(&l).unwrap_or(json!(l)));
            }
        });
        rx
    }

    /// What the mod does: `bascule mod report`, the report on stdin; the service's answer.
    fn report(&self, body: Value) -> Value {
        self.spawn(&["mod", "report"], &format!("{body}\n"))
            .recv_timeout(at_most(20))
            .expect("an answer to the mod's report")
    }
}

/// The longest a wait may be before it is a failure. The tests say what a computer needs that has
/// nothing else to do; one that builds at the same time is several times slower.
fn at_most(secs: u64) -> Duration {
    Duration::from_secs(secs * 4)
}

/// A service a test started by hand: it ends with the test, failed or not.
struct Own(std::process::Child);

impl Drop for Own {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for World {
    fn drop(&mut self) {
        for c in self
            .children
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter_mut()
        {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Some(mut c) = self
            .service
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = c.kill();
            let _ = c.wait();
        }
        // One that was started again by whoever found it gone: on its way still, when a check failed.
        if !self.told {
            let wait = if std::thread::panicking() { 10 } else { 0 };
            let until = Instant::now() + Duration::from_secs(wait);
            while self.pid().is_none() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(200));
            }
            if let Some(pid) = self.pid() {
                bascule_core::platform::end_process(pid);
            }
        }
        if std::env::var_os("KEEP").is_none() {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
}

fn write(path: &Path, v: &Value) {
    std::fs::write(path, v.to_string()).unwrap();
}

fn lines(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn percent(s: &Value, name: &str, window: &str) -> Option<f64> {
    let a = s["accounts"]
        .as_array()?
        .iter()
        .find(|a| a["name"] == name)?;
    a["usage"]["windows"]
        .as_array()?
        .iter()
        .find(|w| w["name"] == window)?["percent"]
        .as_f64()
}

/// Both accounts read.
fn read(s: &Value) -> bool {
    percent(s, "perso", "five_hour").is_some() && percent(s, "pro", "five_hour").is_some()
}

// ---- the tests -------------------------------------------------------------------------------

/// The first run: the service starts, takes the account Claude Code is signed in with, reads its
/// quotas, answers its socket (its user's only) and refuses a second copy of itself.
fn first_start() {
    let w = World::new("start", &["perso"]);
    std::fs::remove_file(w.paths.accounts_file()).unwrap();
    std::fs::create_dir_all(w.root.join(MOD)).unwrap();
    std::fs::write(w.root.join(MOD).join("register.js"), "// an older mod").unwrap();
    w.usage(
        "perso",
        &[("five_hour", 12.0, HOUR), ("seven_day", 34.0, DAY)],
    );
    w.start();
    let s = w.wait("the signed-in account taken and read", 15, |s| {
        percent(s, "perso", "five_hour") == Some(12.0)
    });
    assert_eq!(s["active"], "perso");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let sock = std::fs::metadata(control::socket_path(&w.paths)).unwrap();
        assert_eq!(sock.permissions().mode() & 0o777, 0o600);
    }
    let second = w.command(&["daemon"]).output().unwrap();
    assert_eq!(second.status.code(), Some(bascule_core::alive::TAKEN));
    assert!(String::from_utf8_lossy(&second.stderr).contains("already runs"));
    assert!(w.command(&["state"]).output().unwrap().status.success());
    // Claude Code was looked at, and a mod installed by an older version was brought up to date.
    w.wait("the mod's status", 10, |s| {
        s["claude_mod"]["status"]["claude"] == "2.1.352"
    });
    let hooks = std::fs::read_to_string(w.root.join(MOD).join("register.js")).unwrap();
    assert!(hooks.contains("bascule mod link"));
    // Nothing else was asked of anyone. (Some programs look at whatever listens on their computer, and ask
    // it this, or what is not HTTP at all.)
    for ask in [
        "GET / HTTP/1.1",
        "GET /json/version HTTP/1.1",
        "\u{16}\u{3}",
    ] {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", w.port)).unwrap();
        s.write_all(format!("{ask}\r\n\r\n").as_bytes()).unwrap();
        let _ = s.read_to_string(&mut String::new());
    }
    let unknown = w.answers.lock().unwrap().unknown.clone();
    assert!(unknown.is_empty(), "{unknown:?}");
}

/// The product's promise: a window of the account in use reaches the threshold, Claude Code moves
/// to the account with room, and nothing is lost on the way.
fn switches_before_the_wall() {
    let w = World::new("before", &["perso", "pro"]);
    w.start();
    w.wait("both accounts read", 15, read);
    w.usage(
        "perso",
        &[("five_hour", 94.0, HOUR), ("seven_day", 20.0, DAY)],
    );
    w.reread();
    assert_eq!(w.state()["active"], "perso", "94 % is under the threshold");
    // Somebody works here: they are told of the switch.
    w.report(stands(json!({"kind": "hello", "status": "busy"})));
    w.usage(
        "perso",
        &[("five_hour", 96.0, HOUR), ("seven_day", 20.0, DAY)],
    );
    // Read by itself: every `active_poll_seconds`.
    w.wait("the switch", 30, |s| s["active"] == "pro");
    assert_eq!(w.custody(&["perso", "pro"]), "pro");
    assert_eq!(w.events("switch")[0]["reason"], "anticipate: five_hour 96%");
    // macOS: the account that rests now is in the keychain, not in a file.
    #[cfg(target_os = "macos")]
    {
        let slot = w.paths.account_slot("perso");
        assert!(!slot.creds.exists());
        let (service, user) = slot.keychain.clone().unwrap();
        let item = bascule_core::platform::keychain_read(&service, &user).unwrap();
        assert!(item.unwrap().contains("RT.perso.1"));
    }
    // Claude Code's own files keep the rest, and its sessions go on with the new account.
    let conf: Value = serde_json::from_slice(&std::fs::read(&w.paths.main.conf).unwrap()).unwrap();
    assert_eq!(conf["projects"]["kept"], true);
    for m in [
        "login:u-perso:o-perso>login:u-pro:o-pro",
        "login:u-pro:o-pro>login:u-perso:o-perso",
    ] {
        assert_eq!(conf["approvedAccountMoves"][m], true, "{m}");
    }
    // The user is told.
    w.wait("the notification", 5, |_| {
        w.calls(NOTIFIER)
            .iter()
            .any(|c| c.to_string().contains("now on pro"))
    });
    // A session writes its older copy of .claude.json back: put right within seconds.
    let mut old = conf.clone();
    old["oauthAccount"] = account("perso");
    write(&w.paths.main.conf, &old);
    w.wait("the account put back", 15, |_| {
        w.paths.main.email().as_deref() == Some("pro@example.com")
    });
}

/// A settings or account file that cannot be read (a hand's mistake, a file cut by a power cut) does
/// not stop the service: it starts, goes on with what it can read, and says so.
fn an_unreadable_file_does_not_stop_the_service() {
    let w = World::new("unreadable", &["perso", "pro"]);
    std::fs::write(
        w.paths.settings_file(),
        format!("{SETTINGS}threshold_percent = 9O\n"),
    )
    .unwrap();
    w.start();
    assert_eq!(w.state()["active"], "perso");
    assert!(w.events("error").iter().any(|e| e["where"] == "settings"));
}

/// The list and the settings were lost while the service was down (a power cut, a folder cleaned):
/// every account is there again, and what the person had paused stays so.
fn what_was_lost_is_made_again() {
    let w = World::new("lost", &["perso", "pro"]);
    w.start();
    w.wait("both accounts read", 15, read);
    w.call("settings.set", json!({"settings": {"auto_switch": false}}))
        .unwrap();
    // The state is written half a minute after the last time at most.
    let file = w.paths.snapshot_file();
    w.wait("the state on the disk", 40, |_| {
        let s: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap_or_default();
        s["settings"]["auto_switch"] == false
    });
    w.kill();
    std::fs::write(w.paths.accounts_file(), "").unwrap();
    std::fs::remove_file(w.paths.settings_file()).unwrap();
    w.usage("perso", &[("five_hour", 100.0, HOUR)]);
    w.start();
    let s = w.state();
    let names: Vec<_> = s["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| &a["name"])
        .collect();
    assert_eq!(names, ["perso", "pro"]);
    // What was read before is there at once.
    assert_eq!(percent(&s, "pro", "five_hour"), Some(10.0));
    w.reread();
    assert_eq!(w.state()["active"], "perso", "still paused");
    assert_eq!(w.events("accounts.rebuilt").len(), 1);
    assert_eq!(w.events("settings.rebuilt").len(), 1);
}

/// Two services started at the same moment: one works, the other waits for its place, gives it up
/// while the first is well, and takes it as soon as the first one ends.
fn one_service_at_a_time() {
    let w = World::new("place", &["perso"]);
    let start = || {
        let mut c = w.command(&["daemon"]);
        c.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        Own(c.spawn().unwrap())
    };
    let starts = || w.events("daemon.start").len();
    let mut two = [start(), start()];
    w.wait("a service", 20, |s| s["accounts"].is_array());
    let end = Instant::now() + at_most(40);
    let left = loop {
        let gone = two
            .iter_mut()
            .position(|c| c.0.try_wait().unwrap().is_some());
        if let Some(i) = gone {
            assert_eq!(
                two[i].0.wait().unwrap().code(),
                Some(bascule_core::alive::TAKEN)
            );
            break 1 - i;
        }
        assert!(Instant::now() < end, "two services stay");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(starts(), 1);
    // An update's restart: the new one starts while the old one ends.
    let mut new = start();
    std::thread::sleep(Duration::from_millis(500));
    let _ = two[left].0.kill();
    let _ = two[left].0.wait();
    w.wait("the new one", 10, |_| starts() == 2);
    assert!(new.0.try_wait().unwrap().is_none());
}

/// A service from before the lock file answers its endpoint, and knows no `ping`: the new one waits
/// until it is gone.
#[cfg(unix)]
fn an_older_service_is_waited_for() {
    let w = World::new("older", &["perso"]);
    let sock = control::socket_path(&w.paths);
    let l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let over = stop.clone();
    let old = std::thread::spawn(move || {
        while !over.load(std::sync::atomic::Ordering::SeqCst) {
            let (mut s, _) = l.accept().unwrap();
            let mut line = String::new();
            let _ = BufReader::new(s.try_clone().unwrap()).read_line(&mut line);
            let _ = s.write_all(b"{\"id\":1,\"ok\":false,\"error\":\"unknown method 'ping'\"}\n");
        }
    });
    let new = w
        .command(&["daemon"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let mut new = Own(new.unwrap());
    std::thread::sleep(Duration::from_secs(2));
    assert!(w.events("daemon.start").is_empty());
    assert!(new.0.try_wait().unwrap().is_none(), "it gave up");
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    old.join().unwrap();
    w.wait("the new service", 10, |s| s["accounts"].is_array());
}

/// systemd, an installer or a logout asks the service to end (SIGTERM): a token being renewed is
/// saved first, however long the next one, started at once, has to wait; and the journal says that it
/// ended.
#[cfg(unix)]
fn asked_to_end_it_finishes_first() {
    let w = World::new("end", &["perso", "pro"]);
    let slot = w.paths.account_slot("pro");
    let mut o = sign_in("pro");
    o["expiresAt"] = json!(now() - HOUR);
    write(&slot.creds, &json!({"claudeAiOauth": o}));
    std::fs::write(w.root.join("fake/slow-refresh"), "18000").unwrap();
    w.start();
    let refreshes = || {
        let calls = w.calls("claude");
        calls.iter().filter(|c| c["args"][0] == "mcp").count()
    };
    w.wait("the renewal begun", 20, |_| refreshes() == 1);
    // The loop does not wait for it.
    std::thread::sleep(Duration::from_millis(1500));
    w.wait("a turn of the loop", 1, |s| {
        s["busy_ms"].as_u64() < Some(1000)
    });
    let held = || slot.oauth().unwrap().unwrap()["refreshToken"].clone();
    assert_eq!(held(), "RT.pro.1", "the renewal is over already");
    let mut child = Own(w.service.lock().unwrap().take().unwrap());
    assert_eq!(
        control::ping(&w.paths, Duration::from_secs(5)).unwrap()["ending"],
        false
    );
    let asked_at = now();
    let asked = Command::new("kill")
        .args(["-TERM", &child.0.id().to_string()])
        .status();
    assert!(asked.unwrap().success());
    let mut next = Own({
        let mut c = w.command(&["daemon"]);
        c.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        c.spawn().unwrap()
    });
    let end = Instant::now() + at_most(30);
    let mut said = false;
    while child.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "it does not end");
        said |=
            control::ping(&w.paths, Duration::from_secs(1)).is_some_and(|p| p["ending"] == true);
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(said, "whoever waits for its place knows that it is ending");
    assert_eq!(child.0.wait().unwrap().code(), Some(0));
    assert_eq!(w.events("daemon.stop").len(), 1);
    // Whatever it had not written yet: the state is saved every half minute only.
    let last = std::fs::read(w.paths.snapshot_file()).unwrap();
    let last: Value = serde_json::from_slice(&last).unwrap();
    assert!(last["at"].as_i64().unwrap() >= asked_at);
    // More than the quarter of a minute one that does not end is given.
    w.wait("the next one", 10, |_| w.events("daemon.start").len() == 2);
    assert!(next.0.try_wait().unwrap().is_none());
    assert_eq!(held(), "RT.pro.2");
    w.custody(&["perso", "pro"]);
}

/// The loop is stuck (here a settings file that never opens, as on a network folder that is gone):
/// the state still answers, so the service says how long it has been so, and ends by itself for the
/// system to start it again.
#[cfg(target_os = "linux")]
fn a_stuck_loop_ends_the_service() {
    let mut w = World::new("hung", &["perso", "pro"]);
    w.more = vec![("BASCULE_TEST_SILENCE_MS".into(), "20000".into())];
    w.start();
    w.wait("both accounts read", 15, read);
    std::fs::remove_file(w.paths.settings_file()).unwrap();
    let made = Command::new("mkfifo").arg(w.paths.settings_file()).status();
    assert!(made.unwrap().success());
    w.wait("a state that says how old it is", 10, |s| {
        s["busy_ms"].as_u64() > Some(1500) && s["step"] == "settings"
    });
    let mut child = Own(w.service.lock().unwrap().take().unwrap());
    let end = Instant::now() + at_most(40);
    while child.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "it stays stuck");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        child.0.wait().unwrap().code(),
        Some(bascule_core::alive::STUCK)
    );
    let e = &w.events("loop.stuck")[0];
    assert_eq!(e["step"], "settings");
}

/// The whole computer hangs (out of memory, say): a program started there does not even say its version. Another service
/// would hang as well: this one stays, and goes on once that is over.
#[cfg(target_os = "linux")]
fn a_computer_that_hangs_does_not_end_the_service() {
    use std::os::unix::fs::PermissionsExt;
    let mut w = World::new("frozen", &["perso", "pro"]);
    let program = w.root.join("slow-program");
    let asked = w.root.join("slow-program.asked");
    std::fs::write(
        &program,
        "#!/bin/sh\n: > \"$0.asked\"\nexec /bin/sleep 60\n",
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    w.more = vec![
        ("BASCULE_TEST_SILENCE_MS".into(), "20000".into()),
        ("BASCULE_TEST_PROGRAM".into(), program.display().to_string()),
    ];
    w.start();
    w.wait("both accounts read", 15, read);
    let settings = w.paths.settings_file();
    let after = settings.with_extension("after");
    std::fs::write(&after, SETTINGS).unwrap();
    std::fs::remove_file(&settings).unwrap();
    assert!(Command::new("mkfifo")
        .arg(&settings)
        .status()
        .unwrap()
        .success());
    w.wait("the loop waits for its settings", 10, |s| {
        s["busy_ms"].as_u64() > Some(1500) && s["step"] == "settings"
    });
    let end = Instant::now() + at_most(40);
    while !asked.exists() {
        assert!(Instant::now() < end, "the computer is not looked at");
        std::thread::sleep(Duration::from_millis(50));
    }
    // Longer than that program is given.
    std::thread::sleep(Duration::from_secs(13));
    let runs = |w: &World| {
        let mut its = w.service.lock().unwrap();
        its.as_mut().unwrap().try_wait().unwrap().is_none()
    };
    assert!(runs(&w), "it ended with the computer");
    // What it waited for answers, and is a file again.
    let mut pipe = std::fs::OpenOptions::new()
        .write(true)
        .open(&settings)
        .unwrap();
    std::fs::rename(&after, &settings).unwrap();
    pipe.write_all(SETTINGS.as_bytes()).unwrap();
    drop(pipe);
    w.wait("the loop turns again", 15, |s| s["busy_ms"].is_null());
    assert!(runs(&w) && w.events("loop.stuck").is_empty());
}

/// The disk the journal is on is what hangs: the service ends all the same.
#[cfg(target_os = "linux")]
fn a_stuck_loop_ends_when_nothing_can_be_written() {
    use std::os::unix::fs::OpenOptionsExt;
    let mut w = World::new("mute", &["perso", "pro"]);
    w.more = vec![("BASCULE_TEST_SILENCE_MS".into(), "20000".into())];
    w.start();
    w.wait("both accounts read", 15, read);
    let log = w.paths.log_file();
    std::fs::rename(&log, log.with_extension("before")).unwrap();
    assert!(Command::new("mkfifo").arg(&log).status().unwrap().success());
    // A pipe that is full: a write there waits for ever.
    let mut full = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(0o4000) // O_NONBLOCK
        .open(&log)
        .unwrap();
    while full.write(&[b'\n'; 4096]).is_ok() {}
    let mut child = Own(w.service.lock().unwrap().take().unwrap());
    // What makes it write there.
    let more = format!("{SETTINGS}hide_emails = true\n");
    std::fs::write(w.paths.settings_file(), more).unwrap();
    let end = Instant::now() + at_most(40);
    while child.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "it waits for its journal");
        std::thread::sleep(Duration::from_millis(50));
    }
    let code = child.0.wait().unwrap().code();
    assert_eq!(code, Some(bascule_core::alive::STUCK));
}

/// Its socket's file is gone: nobody reaches the service any more, and it ends for the system to
/// start it again. Not in the middle of a token's renewal: that account would lose its sign-in.
#[cfg(unix)]
fn a_service_nobody_reaches_ends_once_its_tokens_are_saved() {
    let mut w = World::new("alone", &["perso", "pro"]);
    // Longer than the flushes of a start on a busy disk: they are no loop that is stuck.
    w.more = vec![("BASCULE_TEST_SILENCE_MS".into(), "12000".into())];
    let slot = w.paths.account_slot("pro");
    let mut o = sign_in("pro");
    o["expiresAt"] = json!(now() - HOUR);
    write(&slot.creds, &json!({"claudeAiOauth": o}));
    std::fs::write(w.root.join("fake/slow-refresh"), "20000").unwrap();
    w.start();
    let end = Instant::now() + at_most(20);
    while !w.calls("claude").iter().any(|c| c["args"][0] == "mcp") {
        assert!(Instant::now() < end, "no renewal");
        std::thread::sleep(Duration::from_millis(50));
    }
    std::fs::remove_file(control::socket_path(&w.paths)).unwrap();
    let mut child = Own(w.service.lock().unwrap().take().unwrap());
    let end = Instant::now() + at_most(40);
    while child.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "it stays, out of reach");
        std::thread::sleep(Duration::from_millis(50));
    }
    let code = child.0.wait().unwrap().code();
    assert_eq!(code, Some(bascule_core::alive::STUCK));
    assert_eq!(w.events("endpoint.lost").len(), 1);
    assert_eq!(slot.oauth().unwrap().unwrap()["refreshToken"], "RT.pro.2");
    w.custody(&["perso", "pro"]);
}

/// Under systemd: it says that it is there and that its loop turns; while another one has its place it
/// waits, rather than being started again and again; asked to end meanwhile, it does at once.
#[cfg(target_os = "linux")]
fn systemds_own_waits_and_says_that_it_turns() {
    let mut w = World::new("notify", &["perso"]);
    w.start();
    let to = w.root.join("notify.sock");
    let said = std::os::unix::net::UnixDatagram::bind(&to).unwrap();
    said.set_read_timeout(Some(at_most(10))).unwrap();
    let hear = |what: &str| {
        let mut buf = [0u8; 200];
        let end = Instant::now() + at_most(20);
        loop {
            assert!(Instant::now() < end, "never said: {what}");
            let n = said.recv(&mut buf).expect(what);
            let text = String::from_utf8_lossy(&buf[..n]).to_string();
            if text.contains(what) {
                return text;
            }
        }
    };
    w.more = vec![("NOTIFY_SOCKET".into(), to.display().to_string())];
    let start = || {
        let mut c = w.command(&["daemon"]);
        c.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        Own(c.spawn().unwrap())
    };
    let mut own = start();
    hear("STATUS=waiting");
    // Past the time one started by hand gives up.
    std::thread::sleep(Duration::from_secs(18));
    assert!(own.0.try_wait().unwrap().is_none(), "it gave up");
    let ask = |c: &Own| {
        let pid = c.0.id().to_string();
        assert!(Command::new("kill")
            .args(["-TERM", &pid])
            .status()
            .unwrap()
            .success());
    };
    ask(&own);
    let began = Instant::now();
    assert_eq!(own.0.wait().unwrap().code(), Some(0));
    // It would else wait for that place for ever.
    assert!(began.elapsed() < at_most(10), "{:?}", began.elapsed());
    let own = start();
    hear("STATUS=waiting");
    w.kill();
    hear("READY=1");
    let armed = hear("WATCHDOG_USEC=");
    assert!(armed.contains("=1800000000"), "{armed}");
    hear("WATCHDOG=1");
    ask(&own);
    hear("STOPPING=1");
}

/// Without a systemd session, `bascule uninstall` ends the service itself, and what would start it again.
#[cfg(target_os = "linux")]
fn an_uninstall_ends_the_service_for_good() {
    let mut w = World::new("leave", &["perso", "pro"]);
    w.usual_folders();
    let entry = (w.paths.home).join(".config/autostart/claude-bascule-service.desktop");
    std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
    // As the desktop starts it at login, without systemd.
    let text = format!("[Desktop Entry]\nExec={} daemon\n", w.program.display());
    std::fs::write(&entry, text).unwrap();
    w.start();
    assert!(w.pid().is_some());
    // A question is on the screen.
    std::fs::write(w.root.join("fake/asks"), "").unwrap();
    let mut asks = Command::new(w.root.join("bin/notify-send"));
    asks.args(["--action=open=Restart", "--wait", "title", "body"])
        .env_clear()
        .env("FAKE_DIR", w.root.join("fake"))
        .env("BASCULE_QUESTION", w.paths.state.join("question-1.json"));
    let asks = asks.spawn().unwrap();
    w.children.lock().unwrap().push(asks);
    w.wait("the question", 10, |_| w.calls("notify-send").len() == 1);
    let o = w.command(&["uninstall"]).output().unwrap();
    let said = String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).to_string();
    assert!(o.status.success(), "{said}");
    assert_eq!(w.calls("taken back").len(), 1, "{said}");
    assert!(w.pid().is_none(), "still there: {said}");
    assert_eq!(w.events("daemon.stop").len(), 1, "it ended by itself");
    // One of our programs that finds it gone does not bring it back.
    let o = w.command(&["sessions"]).output().unwrap();
    assert!(String::from_utf8_lossy(&o.stderr).contains("not running"));
    assert!(w.pid().is_none() && w.events("daemon.start").len() == 1);
    // Nothing is left to stop.
    assert!(w.command(&["uninstall"]).output().unwrap().status.success());
}

/// Without a systemd session (WSL, a container) nothing starts the service again: the command line
/// does, and a session's link, once whoever asks, as the desktop's autostart entry says.
#[cfg(target_os = "linux")]
fn a_service_that_is_gone_is_started_again() {
    let mut w = World::new("revive", &["perso", "pro"]);
    w.usual_folders();
    let entry = w
        .paths
        .home
        .join(".config/autostart/claude-bascule-service.desktop");
    std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
    let more = format!("BASCULE_TEST_SERVER=http://127.0.0.1:{}", w.port);
    let text = format!(
        "[Desktop Entry]\nType=Application\nExec=/usr/bin/env PATH={} {more} BASCULE_CLAUDE_DIR={} {} daemon\n",
        w.root.join("bin").display(),
        w.paths.main.dir.display(),
        w.program.display()
    );
    std::fs::write(&entry, text).unwrap();
    // Three terminals at once.
    let ask: Vec<_> = (0..3)
        .map(|_| {
            let mut c = w.command(&["sessions"]);
            c.stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            c.spawn().unwrap()
        })
        .collect();
    for c in ask {
        let o = c.wait_with_output().unwrap();
        let said = String::from_utf8_lossy(&o.stderr).to_string();
        assert!(o.status.success(), "{said}");
    }
    // Its endpoint answers a moment before it says so.
    w.wait("its start", 10, |_| !w.events("daemon.start").is_empty());
    assert_eq!(w.events("daemon.start").len(), 1);
    let r = &w.events("service.revived")[0];
    assert_eq!(
        (&r["by"], &r["how"], &r["up"]),
        (&json!("command line"), &json!("autostart"), &json!(true))
    );
    let entry_text = std::fs::read_to_string(&entry).unwrap();
    let stop = |w: &World| bascule_core::platform::end_process(w.pid().unwrap());
    stop(&w);
    // It fell at once: not started again within the minute, by a session either.
    let started = |ago: i64| {
        let last = json!({"at_ms": now() - ago, "times": 1});
        std::fs::write(w.paths.state.join("revive.json"), last.to_string()).unwrap();
    };
    started(0);
    // The mod names the service's folder to each of its programs.
    w.more = vec![
        ("BASCULE_STATE".into(), w.paths.state.display().to_string()),
        ("CLAUDECODE".into(), "1".into()),
    ];
    let link = w.spawn(&["mod", "link"], "{\"session\":\"s1\",\"pid\":null}\n");
    w.more = vec![];
    std::thread::sleep(Duration::from_secs(3));
    let o = w.command(&["sessions"]).output().unwrap();
    assert!(String::from_utf8_lossy(&o.stderr).contains("not running"));
    // An hour later (the last start's time is of then), the session's link does it by itself.
    started(HOUR);
    assert_eq!(link.recv_timeout(at_most(45)).unwrap()["type"], "hello");
    assert_eq!(w.events("service.revived").last().unwrap()["by"], "session");
    w.wait("its second start", 10, |_| {
        w.events("daemon.start").len() == 2
    });
    // The session closes: Claude Code ends what its programs started, from parent to child. The
    // service is nobody's, and is not of that session.
    let service = w.pid().unwrap();
    let proc = |pid: u32, what: &str| {
        String::from_utf8_lossy(&std::fs::read(format!("/proc/{pid}/{what}")).unwrap()).to_string()
    };
    let session = w.children.lock().unwrap().last().unwrap().id();
    let mut at = service;
    while at > 1 {
        assert_ne!(at, session, "a child of the session's link");
        let stat = proc(at, "stat");
        let after = stat.rsplit(')').next().unwrap().to_string();
        at = after.split_whitespace().nth(1).unwrap().parse().unwrap();
    }
    let env = proc(service, "environ");
    assert!(!env.contains("BASCULE_STATE=") && !env.contains("CLAUDECODE="));
    stop(&w);
    // Nothing during an update, whatever asks.
    let ask = |w: &World| {
        let _ = std::fs::remove_file(w.paths.state.join("revive.json"));
        w.command(&["sessions"]).output().unwrap().status.success()
    };
    let lock = w.paths.state.join("update-lock");
    std::fs::create_dir(&lock).unwrap();
    assert!(!ask(&w));
    std::fs::remove_dir(&lock).unwrap();
    // Nor when the person took it off the desktop's startup programs.
    std::fs::write(
        &entry,
        format!("{entry_text}X-GNOME-Autostart-enabled=false\n"),
    )
    .unwrap();
    assert!(!ask(&w));
    assert_eq!(w.events("daemon.start").len(), 2);
    // A unit is systemd's, where systemd runs: one that is stopped was stopped by somebody.
    std::fs::write(&entry, entry_text).unwrap();
    let unit = w
        .paths
        .home
        .join(".config/systemd/user/claude-bascule.service");
    std::fs::create_dir_all(unit.parent().unwrap()).unwrap();
    if Path::new("/run/systemd/system").is_dir() {
        std::fs::write(&unit, "[Service]\n").unwrap();
        assert!(!ask(&w));
        assert_eq!(w.events("daemon.start").len(), 2);
        std::fs::remove_file(&unit).unwrap();
    }
    assert!(ask(&w), "nothing holds it back any more");
    stop(&w);
    // The browser's host alone (the session is closed), for as long as the browser has the extension:
    // its input stays open.
    let mut link = Own(w.children.lock().unwrap().pop().unwrap());
    let _ = link.0.kill();
    let _ = std::fs::remove_file(w.paths.state.join("revive.json"));
    let mut c = w.command(&["chrome-extension://comipnngbifajjpfbagbmlfgckllcobj/"]);
    c.stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let _host = Own(c.spawn().unwrap());
    // It says so once the service has its place, which may answer before that.
    w.wait("the browser's host starts it", 40, |s| {
        s["accounts"].is_array() && w.events("service.revived").last().unwrap()["by"] == "browser"
    });
}

/// The system's own way: launchd on macOS, `bascule-app --service` on Windows. The command line finds
/// the service gone and starts it so; from then on, what ends it starts it again.
#[cfg(any(target_os = "macos", windows))]
fn the_system_takes_the_service_back() {
    // launchd knows the agent by one name for everybody, and Windows' parent is nobody's child: on a
    // runner only, never on somebody's computer.
    if std::env::var_os("GITHUB_ACTIONS").is_none() {
        println!("the_system_takes_the_service_back: not on a runner, not run");
        return;
    }
    let mut w = World::new("system", &["perso"]);
    w.usual_folders();
    #[cfg(target_os = "macos")]
    let end = {
        let id = "io.github.moukrea.claudebascule";
        let plist = w
            .paths
            .home
            .join(format!("Library/LaunchAgents/{id}.plist"));
        std::fs::create_dir_all(plist.parent().unwrap()).unwrap();
        let var = |k: &str, v: String| format!("<key>{k}</key><string>{v}</string>");
        let vars = [
            var("PATH", w.root.join("bin").display().to_string()),
            var("HOME", w.paths.home.display().to_string()),
            var("BASCULE_CLAUDE_DIR", w.paths.main.dir.display().to_string()),
            var(
                "BASCULE_TEST_SERVER",
                format!("http://127.0.0.1:{}", w.port),
            ),
            var("FAKE_DIR", w.root.join("fake").display().to_string()),
        ];
        let text = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict><key>Label</key><string>{id}</string>\
             <key>ProgramArguments</key><array><string>{}</string><string>daemon</string></array>\
             <key>EnvironmentVariables</key><dict>{}</dict><key>StandardErrorPath</key><string>{}</string>\
             <key>RunAtLoad</key><true/><key>KeepAlive</key><true/></dict></plist>\n",
            w.program.display(),
            vars.concat(),
            w.root.join("agent.log").display()
        );
        std::fs::write(&plist, text).unwrap();
        let log = w.root.join("agent.log");
        move || {
            let uid = Command::new("id").arg("-u").output().unwrap().stdout;
            let uid = String::from_utf8(uid).unwrap();
            let agent = format!("gui/{}/{id}", uid.trim());
            if std::thread::panicking() {
                let _ = Command::new("launchctl").args(["print", &agent]).status();
                println!("{}", std::fs::read_to_string(&log).unwrap_or_default());
            }
            let _ = Command::new("launchctl").args(["bootout", &agent]).status();
        }
    };
    #[cfg(windows)]
    let end = {
        let built = w.program.with_file_name("bascule-app.exe");
        if !built.is_file() {
            println!("the_system_takes_the_service_back: bascule-app is not built, not run");
            return;
        }
        let dir = w.paths.home.join("Local/Programs/ClaudeBascule");
        std::fs::create_dir_all(&dir).unwrap();
        for p in [&w.program, &built] {
            std::fs::copy(p, dir.join(p.file_name().unwrap())).unwrap();
        }
        w.program = dir.join("bascule.exe");
        // As the installer leaves it: one of the session's startup programs.
        let run = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        let said = format!("\"{}\" --service", dir.join("bascule-app.exe").display());
        let reg = Command::new("reg")
            .args(["add", run, "/v", "ClaudeBascule", "/d", &said, "/f"])
            .status();
        assert!(reg.unwrap().success());
        let paths = w.paths.clone();
        move || {
            // The parent first, by its number: it would start the service again.
            let pid = control::ping(&paths, Duration::from_secs(5)).map(|p| p["pid"].to_string());
            let find = format!(
                "(Get-CimInstance Win32_Process -Filter 'ProcessId={}').ParentProcessId",
                pid.unwrap_or_default()
            );
            let o = Command::new("powershell")
                .args(["-NoProfile", "-Command", &find])
                .output();
            let said = String::from_utf8_lossy(&o.unwrap().stdout)
                .trim()
                .to_string();
            if let Ok(parent) = said.parse() {
                bascule_core::platform::end_process(parent);
            }
        }
    };
    struct Ends<F: Fn()>(F);
    impl<F: Fn()> Drop for Ends<F> {
        fn drop(&mut self) {
            (self.0)()
        }
    }
    let _ends = Ends(end);
    let o = w.command(&["sessions"]).output().unwrap();
    let said = String::from_utf8_lossy(&o.stderr).to_string();
    assert!(
        o.status.success(),
        "{said}\n{:?}",
        w.events("service.revived")
    );
    let how = if cfg!(windows) { "keeper" } else { "launchd" };
    assert_eq!(w.events("service.revived")[0]["how"], how);
    let first = w.pid().unwrap();
    // Windows: nothing leads from the command to the service's parent. What started it has ended.
    #[cfg(windows)]
    {
        let find = format!(
            "$p = Get-CimInstance Win32_Process -Filter 'ProcessId={first}'; \
             $k = Get-CimInstance Win32_Process -Filter \"ProcessId=$($p.ParentProcessId)\"; \
             \"$($k.Name) $(@(Get-CimInstance Win32_Process -Filter \"ProcessId=$($k.ParentProcessId)\" | \
             Where-Object {{ $_.Name -like 'bascule*' }}).Count)\""
        );
        let o = Command::new("powershell")
            .args(["-NoProfile", "-Command", &find])
            .output();
        let said = String::from_utf8_lossy(&o.unwrap().stdout).to_string();
        assert_eq!(said.trim(), "bascule-app.exe 0");
    }
    bascule_core::platform::end_process(first);
    let end = Instant::now() + at_most(40);
    while w.pid().is_none_or(|p| p == first) {
        assert!(Instant::now() < end, "it does not come back");
        std::thread::sleep(Duration::from_millis(100));
    }
    // By the system, not by a program that found it gone.
    assert_eq!(w.events("service.revived").len(), 1);
    // As an installer restarts it: launchd takes it back once it has ended, which it does at once.
    #[cfg(target_os = "macos")]
    for _ in 0..3 {
        let run = |args: &[&str]| {
            let o = Command::new("launchctl").args(args).output().unwrap();
            (
                o.status.success(),
                String::from_utf8_lossy(&o.stderr).to_string(),
            )
        };
        let uid = String::from_utf8(Command::new("id").arg("-u").output().unwrap().stdout).unwrap();
        let gui = format!("gui/{}", uid.trim());
        let agent = format!("{gui}/io.github.moukrea.claudebascule");
        assert!(run(&["bootout", &agent]).0);
        let began = Instant::now();
        while run(&["print", &agent]).0 {
            assert!(began.elapsed() < at_most(5), "it does not end");
            std::thread::sleep(Duration::from_millis(20));
        }
        println!("ended {:?} after launchd asked", began.elapsed());
        let plist = w
            .paths
            .home
            .join("Library/LaunchAgents/io.github.moukrea.claudebascule.plist");
        let (ok, why) = run(&["bootstrap", &gui, plist.to_str().unwrap()]);
        assert!(ok, "{why}");
        w.wait("it answers again", 20, |s| s["accounts"].is_array());
    }
}

/// « Open » where `systemd-run` is there and no systemd session is (a container, WSL): the window
/// opens all the same, once however often it is asked.
#[cfg(target_os = "linux")]
fn the_window_opens_without_a_systemd_session() {
    let mut w = World::new("window", &["perso"]);
    // The system opens the person's window: never for a service of other folders (a test's).
    w.usual_folders();
    let dir = w.root.join("programs");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(&w.program, dir.join("bascule")).unwrap();
    std::os::unix::fs::symlink(std::env::current_exe().unwrap(), dir.join("bascule-app")).unwrap();
    w.program = dir.join("bascule");
    w.start();
    std::fs::remove_file(w.paths.state.join("app.pid")).unwrap();
    let began = Instant::now();
    for _ in 0..5 {
        assert_eq!(w.call("popup.open", json!({})).unwrap()["opened"], true);
    }
    // Once every five seconds, whoever asks (`turns::may_open_window`).
    let most = 1 + began.elapsed().as_secs() as usize / 5;
    w.wait("the window", 20, |_| !w.calls("bascule-app").is_empty());
    std::thread::sleep(Duration::from_millis(500));
    for program in ["bascule-app", "systemd-run"] {
        let n = w.calls(program).len();
        assert!((1..=most).contains(&n), "{program}: {n} times");
    }
}

/// The pause is respected by the running service, at a wall too; turned on again, it switches.
fn a_paused_service_never_switches() {
    let w = World::new("pause", &["perso", "pro"]);
    w.start();
    w.wait("both accounts read", 15, read);
    w.call("settings.set", json!({"settings": {"auto_switch": false}}))
        .unwrap();
    w.wait("the setting taken", 5, |s| {
        s["settings"]["auto_switch"] == false
    });
    // The other settings stay.
    assert_eq!(w.state()["settings"]["min_switch_gap_seconds"], 0);
    w.usage("perso", &[("five_hour", 100.0, HOUR)]);
    w.reread();
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(w.state()["active"], "perso");
    w.call("settings.set", json!({"settings": {"auto_switch": true}}))
        .unwrap();
    w.wait("the setting taken", 5, |s| {
        s["settings"]["auto_switch"] == true
    });
    w.reread();
    w.wait("the switch", 5, |s| s["active"] == "pro");
    assert_eq!(w.events("switch")[0]["reason"], "wall: five_hour");
}

/// What the mod says with each of its reports: where its session stands.
fn stands(more: Value) -> Value {
    let mut r = json!({"kind": "state", "protocol": 2, "session": "s1", "conversation": "c1", "title": "Fix it",
        "cwd": "/w", "interactive": true, "status": "idle", "stop": null});
    for (k, v) in more.as_object().unwrap() {
        r[k] = v.clone();
    }
    r
}

/// The next message its link is given to send; the service also tells each session where Claude Code went.
fn message(link: &std::sync::mpsc::Receiver<Value>, secs: u64) -> Option<Value> {
    let end = Instant::now() + at_most(secs);
    loop {
        let c = link
            .recv_timeout(end.saturating_duration_since(Instant::now()))
            .ok()?;
        if c["type"] != "account" {
            return Some(c);
        }
    }
}

/// Its report of a five-hour limit that stopped the session.
fn limit(at: i64, resets_at: i64) -> Value {
    let stop = json!({"at_ms": at, "claim": "five_hour", "resets_at_ms": resets_at, "menu": false});
    stands(
        json!({"kind": "limit", "at_ms": at, "claim": "five_hour", "resets_at_ms": resets_at, "stop": stop}),
    )
}

/// A usage limit stops a session: the mod's own commands report it, the service switches, and the
/// session gets the message that resumes it.
fn a_stopped_session_goes_on_by_itself() {
    let w = World::new("resume", &["perso", "pro"]);
    w.start();
    w.wait("both accounts read", 15, read);
    let link = w.spawn(&["mod", "link"], "{\"session\":\"s1\",\"pid\":null}\n");
    assert_eq!(
        link.recv_timeout(at_most(5)).unwrap()["type"],
        "hello",
        "the service asks who it is"
    );
    w.report(stands(json!({"kind": "hello"})));
    let t = now();
    w.usage("perso", &[("five_hour", 100.0, HOUR)]);
    let stopped = limit(t, t + HOUR);
    // Answered at once, before the switch if that takes a moment.
    let a = w.report(stopped.clone());
    assert!(a["menu"].is_string(), "{a}");
    w.wait("the switch", 10, |s| s["active"] == "pro");
    let c = message(&link, 10).expect("the resume message");
    assert_eq!(
        (c["type"].clone(), c["text"].clone()),
        (
            json!("resume"),
            json!(bascule_core::config::default_resume_message("en"))
        )
    );
    w.report(stands(
        json!({"kind": "resume", "id": c["id"], "outcome": "sent", "stop": stopped["stop"]}),
    ));
    // Claude's answer is what ends it, not the turn that starts.
    let turn = now();
    w.report(stands(json!({"status": "busy", "turn_at_ms": turn})));
    w.wait("the message taken", 5, |s| {
        s["resume"][0]["state"] == "sent"
    });
    w.report(stands(json!({"turn_at_ms": turn, "turn_end": "answer"})));
    w.wait("resumed", 5, |s| s["resume"][0]["state"] == "resumed");
    assert_eq!(w.custody(&["perso", "pro"]), "pro");
}

/// No account left: the first one back is switched to at its reset, and the session goes on.
fn the_first_account_back_is_taken() {
    let w = World::new("return", &["perso", "pro"]);
    w.start();
    w.wait("both accounts read", 15, read);
    let link = w.spawn(&["mod", "link"], "{\"session\":\"s1\",\"pid\":null}\n");
    link.recv_timeout(at_most(5)).unwrap();
    let began = now();
    w.report(stands(json!({"kind": "hello"})));
    let t = now();
    // It comes back once the other one is at its limit too: later on a slower computer.
    let back = t + 20_000 + 20 * (t - began);
    w.usage("perso", &[("five_hour", 100.0, back - t)]);
    w.report(limit(t, back));
    w.wait("the switch", 10, |s| s["active"] == "pro");
    message(&link, 10).expect("the first resume message");
    // It goes on, and meets the other account's limit.
    let turn = now();
    w.report(stands(json!({"status": "busy", "turn_at_ms": turn})));
    w.usage("pro", &[("five_hour", 100.0, 2 * HOUR)]);
    w.report(limit(now() + 1, t + 2 * HOUR));
    let s = w.wait("no account left", 10, |s| s["waiting_return"].is_array());
    assert_eq!(s["waiting_return"][0], "perso", "{s}");
    assert!(
        message(&link, 0).is_none(),
        "nothing is sent while no account is there"
    );
    w.wait("back on the first account", 40, |s| s["active"] == "perso");
    assert!(now() >= back);
    // At the time it had, or by the read of the other one's quota that comes in the same second.
    let last = w.events("switch").pop().unwrap();
    let why = last["reason"].as_str().unwrap();
    assert!(
        ["return after reset", "wall: five_hour"].contains(&why),
        "{last}"
    );
    message(&link, 10).expect("the resume message");
    assert_eq!(w.custody(&["perso", "pro"]), "perso");
}

/// A resting account's expired token: Claude Code refreshes it in the account's own folder, and no
/// quota read ever carries the expired one (Anthropic then refuses the account for an hour).
fn an_expired_token_is_never_used() {
    for refreshes in [true, false] {
        let w = World::new(
            if refreshes { "expired" } else { "stuck" },
            &["perso", "pro"],
        );
        let slot = w.paths.account_slot("pro");
        let mut o = sign_in("pro");
        o["expiresAt"] = json!(now() - HOUR);
        write(&slot.creds, &json!({"claudeAiOauth": o}));
        if !refreshes {
            std::fs::write(w.root.join("fake/no-refresh"), "").unwrap();
        }
        w.start();
        let s = w.wait("both accounts looked at", 20, |s| {
            s["accounts"].as_array().is_some_and(|a| {
                a.iter()
                    .all(|a| a["usage"].is_object() || a["usage_error"].is_string())
            })
        });
        let tokens = w.answers.lock().unwrap().tokens.clone();
        assert!(
            !tokens.contains(&"AT.pro.1".to_string()),
            "the expired token was sent: {tokens:?}"
        );
        assert_eq!(percent(&s, "pro", "five_hour").is_some(), refreshes);
        let ran: Vec<Value> = w
            .calls("claude")
            .into_iter()
            .filter(|c| c["args"][0] == "mcp")
            .collect();
        assert!(!ran.is_empty());
        for c in ran {
            assert_eq!(
                c["config"],
                json!(slot.dir),
                "only in the resting account's folder"
            );
        }
        w.custody(&["perso", "pro"]);
    }
}

/// A read Anthropic refuses (429) keeps the numbers read before, and is not tried again before the
/// wait is over.
fn a_refused_read_waits() {
    let w = World::new("refused", &["perso", "pro"]);
    w.start();
    w.wait("both accounts read", 15, read);
    w.answers.lock().unwrap().refused.insert("pro".into());
    w.reread();
    w.wait("the refusal", 5, |_| {
        !w.events("usage.rate_limited").is_empty()
    });
    w.reread();
    w.reread();
    let sent = w.answers.lock().unwrap().tokens.clone();
    let n = sent.iter().filter(|t| *t == "AT.pro.1").count();
    assert_eq!(n, 2, "read again after a refusal");
    assert_eq!(percent(&w.state(), "pro", "five_hour"), Some(10.0));
}

/// Another program reports a limit (`bascule limit`): the service switches once, whatever reports
/// of the previous account come late. `bascule switch` goes through the service too.
fn the_command_line_reaches_the_service() {
    let w = World::new("cli", &["perso", "pro"]);
    w.start();
    w.wait("both accounts read", 15, read);
    let run = |args: &[&str]| -> Value {
        let o = w.command(args).output().unwrap();
        let text = String::from_utf8_lossy(&o.stdout).to_string();
        assert!(
            o.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        serde_json::from_str(text.trim()).unwrap_or(json!(text.trim()))
    };
    let limit = |sent: i64| {
        let (sent, resets) = (sent.to_string(), (now() / 1000 + 3600).to_string());
        run(&[
            "limit",
            "--source",
            "proxy",
            "--claim",
            "five_hour",
            "--resets-at",
            &resets,
            "--request-at-ms",
            &sent,
        ])
    };
    let sent = now();
    w.usage("perso", &[("five_hour", 100.0, HOUR)]);
    let a = limit(sent);
    assert_eq!(
        (&a["switched"], &a["to"]),
        (&json!(true), &json!("pro")),
        "{a}"
    );
    let late = limit(sent);
    assert_eq!(late["reason"], "already_switched", "{late}");
    // An account that still has room is left as it is: a refusal can pass.
    let a = limit(now());
    assert_eq!(a["reason"], "room", "{a}");
    assert_eq!(w.state()["active"], "pro");
    w.usage("perso", &[("five_hour", 10.0, HOUR)]);
    // Seen before it is taken again: an account that its last read found at its limit is left at once,
    // whoever chose it.
    w.wait("its new numbers", 15, |s| {
        let seen = percent(s, "perso", "five_hour") == Some(10.0);
        if !seen {
            w.reread();
        }
        seen
    });
    run(&["switch", "perso", "--yes"]);
    assert_eq!(w.events("switch").last().unwrap()["reason"], "manual");
    assert_eq!(w.custody(&["perso", "pro"]), "perso");
    // The active account cannot be removed; another one leaves with its folder.
    let e = w
        .call("accounts.remove", json!({"name": "perso"}))
        .unwrap_err();
    assert!(e.to_string().contains("active"), "{e}");
    w.call("accounts.remove", json!({"name": "pro"})).unwrap();
    assert!(!w.paths.account_slot("pro").dir.exists());
}

/// `bascule reset`, whose answer is lost: the account's quotas say that the reset was used, and no other
/// one is. Then nobody has quota left, and another account's is used by itself.
fn an_offered_reset_is_used_once() {
    let w = World::new("reset", &["perso", "pro", "third"]);
    let set = format!("{SETTINGS}use_resets = \"none_left\"\n");
    std::fs::write(w.paths.settings_file(), set).unwrap();
    let used = |name: &str, five_hours: f64, week: f64| {
        let windows = [
            ("five_hour", five_hours, HOUR),
            ("seven_day", week, 3 * DAY),
        ];
        w.usage(name, &windows);
    };
    for (name, offers) in [("pro", 2), ("third", 1)] {
        used(name, 10.0, 100.0);
        w.answers.lock().unwrap().offers.insert(name.into(), offers);
    }
    w.start();
    let left = |s: &Value, name: &str| -> Option<u64> {
        let all = s["accounts"].as_array()?;
        let a = all.iter().find(|a| a["name"] == name)?;
        a["usage"]["resets"]["grants"][0]["resets_left"].as_u64()
    };
    w.wait("the offers", 15, |s| {
        read(s) && left(s, "pro") == Some(2) && left(s, "third") == Some(1)
    });
    w.answers.lock().unwrap().lost = true;
    let o = w.command(&["reset", "pro", "--yes"]).output().unwrap();
    let said = String::from_utf8_lossy(&o.stdout).to_string();
    let error = String::from_utf8_lossy(&o.stderr).to_string();
    assert!(o.status.success(), "{said}{error}");
    let words = ["One weekly reset", "seven_day 100 %"];
    assert!(words.iter().all(|x| said.contains(x)), "{said}");
    let s = w.wait("one is left", 15, |s| left(s, "pro") == Some(1));
    assert_eq!(percent(&s, "pro", "seven_day"), Some(0.0));
    let claims = || w.answers.lock().unwrap().claims.clone();
    assert_eq!(claims().len(), 1, "{:?}", claims());
    // Its five hours are used up, which that reset does not refill; then the last account is out.
    used("pro", 100.0, 0.0);
    w.wait("pro is out", 15, |s| {
        let seen = percent(s, "pro", "five_hour") == Some(100.0);
        if !seen {
            w.reread();
        }
        seen
    });
    used("perso", 10.0, 100.0);
    let (now, resets) = (now().to_string(), (now() / 1000 + 3600).to_string());
    let mut report = w.command(&["limit", "--claim", "seven_day", "--resets-at", &resets]);
    let o = report.args(["--request-at-ms", &now]).output().unwrap();
    let a: Value = serde_json::from_slice(&o.stdout).unwrap_or_default();
    // A read a moment before may have had it begin already.
    let begun = a["reason"] == "switching" && a["reset"] == true;
    assert!(begun || a["active"] == "third", "{a}");
    w.wait("Claude Code goes on with third", 30, |s| {
        s["active"] == "third"
    });
    let all = claims();
    let whose: Vec<&str> = all.iter().map(|(who, ..)| who.as_str()).collect();
    assert_eq!(whose, ["pro", "third"]);
    assert!(all.iter().all(|(_, _, used)| *used), "{all:?}");
    assert_eq!(w.events("reset.used").len(), 2);
}

/// A question about an offered reset is on the screen; an update restarts the service, which finds it there,
/// with one that an older version put. Once the account has room again both leave the screen, and nothing waits
/// behind them.
#[cfg(target_os = "linux")]
fn a_question_leaves_the_screen_with_its_reason() {
    let w = World::new("question", &["perso", "pro"]);
    std::fs::write(w.root.join("fake/asks"), "").unwrap();
    let settings = SETTINGS.replace("read_resets = false", "read_resets = true");
    std::fs::write(w.paths.settings_file(), settings).unwrap();
    let set = |percent: f64| {
        for name in ["perso", "pro"] {
            let windows = [("five_hour", 10.0, HOUR), ("seven_day", percent, 3 * DAY)];
            w.usage(name, &windows);
        }
    };
    set(50.0);
    w.answers.lock().unwrap().offers.insert("pro".into(), 1);
    w.start();
    w.wait("the offer", 15, |s| {
        let all = s["accounts"].as_array().unwrap();
        let grants = |a: &Value| a["usage"]["resets"]["grants"][0]["resets_left"] == 1;
        read(s) && all.iter().any(grants)
    });
    set(100.0);
    w.reread();
    let shown = || w.calls("notify-send").len();
    w.wait("the question", 30, |_| shown() == 1);
    let asks = w.calls("notify-send")[0]["args"].to_string();
    assert!(asks.contains("--action=open=Use the reset"), "{asks}");
    // What waits for its answer, known by the file it was given.
    let named = format!("BASCULE_QUESTION={}", w.paths.state.display());
    let waiting = || {
        let its = |e: &std::fs::DirEntry| {
            let read = |f: &str| std::fs::read_to_string(e.path().join(f)).unwrap_or_default();
            ["notify-send", "bascule"].contains(&read("comm").trim())
                && read("environ").contains(&named)
        };
        let all = std::fs::read_dir("/proc").unwrap().flatten();
        all.filter(its).count()
    };
    assert_eq!(
        waiting(),
        2,
        "Claude Bascule's program, and the notification"
    );
    let mut old = Command::new(w.root.join("bin/notify-send"));
    old.args(["--action=open=Use the reset", "--wait", "title", "body"])
        .env_clear()
        .env("FAKE_DIR", w.root.join("fake"))
        .env("BASCULE_QUESTION", w.paths.state.join("question-1.json"));
    w.children.lock().unwrap().push(old.spawn().unwrap());
    w.wait("the older one", 10, |_| shown() == 2);
    w.kill();
    w.start();
    // They stand: neither goes, and nothing is asked twice.
    std::thread::sleep(Duration::from_secs(13));
    assert_eq!((waiting(), shown()), (3, 2), "{}", w.log());
    set(3.0);
    w.reread();
    w.wait("nothing waits any more", 40, |_| waiting() == 0);
    assert_eq!(w.calls("taken back").len(), 2);
    assert_eq!(w.events("question.over").len(), 2);
}

/// The service has its place and nobody answers here (a home two computers share, the service on the
/// other one): the command line does the switch itself, and says so.
#[cfg(target_os = "linux")]
fn the_command_line_does_without_a_service_out_of_reach() {
    let w = World::new("shared", &["perso", "pro"]);
    let place = std::fs::File::create(bascule_core::alive::place_file(&w.paths)).unwrap();
    place.try_lock().unwrap();
    let o = w.command(&["switch", "pro", "--yes"]).output().unwrap();
    let said = String::from_utf8_lossy(&o.stderr).to_string();
    assert!(o.status.success() && said.contains("without it"), "{said}");
    assert_eq!(w.custody(&["perso", "pro"]), "pro");
}

/// A model's weekly limit names no window: the service looks the account up and goes where that
/// model has room, not where the week alone has.
fn a_model_limit_goes_where_the_model_has_room() {
    let w = World::new("model", &["perso", "pro", "third"]);
    let week = |p: f64, model: f64| [("seven_day", p, DAY), ("model:Fable", model, DAY)];
    w.usage("perso", &week(50.0, 99.0));
    w.usage("pro", &week(5.0, 100.0));
    w.usage("third", &week(60.0, 10.0));
    w.start();
    w.wait("the accounts read", 15, |s| {
        ["perso", "pro", "third"]
            .iter()
            .all(|a| percent(s, a, "model:Fable").is_some())
    });
    w.usage("perso", &week(50.0, 100.0));
    let t = now();
    w.report(json!({"kind": "hello", "session": "s1", "title": "Fix it", "interactive": true, "status": "busy", "busy_at_ms": t - 5000}));
    let a = w.report(
        json!({"kind": "limit", "session": "s1", "claim": null, "resets_at_ms": null, "at_ms": t}),
    );
    // Answered at once: it names the account only when the switch was over by then.
    assert!(a["menu"].is_string(), "{a}");
    let s = w.wait("the switch", 10, |s| s["active"] != "perso");
    assert_eq!(s["active"], "third");
}

/// `bascule observe` records and changes nothing.
fn observing_changes_nothing() {
    let w = World::new("observe", &["perso", "pro"]);
    w.usage("perso", &[("five_hour", 100.0, HOUR)]);
    w.start_as(&["observe"]);
    w.wait("both accounts read", 15, read);
    w.reread();
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(w.state()["active"], "perso");
    assert!(w.events("switch").is_empty());
}

/// The active account signs in again by hand: the new sign-in reaches Claude Code's place.
fn a_new_sign_in_reaches_claude_code() {
    let w = World::new("login", &["perso", "pro"]);
    w.start();
    w.wait("both accounts read", 15, read);
    w.call("login.start", json!({"account": "perso"})).unwrap();
    w.wait("the sign-in", 15, |s| s["login"]["status"] == "done");
    assert_eq!(
        w.paths.main.oauth().unwrap().unwrap()["refreshToken"],
        "RT.perso.101"
    );
    assert_eq!(w.custody(&["perso", "pro"]), "perso");
    // A resting account's sign-in stays in its own entry.
    w.call("login.start", json!({"account": "pro"})).unwrap();
    w.wait("the sign-in", 15, |s| {
        s["login"]["status"] == "done" && s["login"]["account"] == "pro"
    });
    assert_eq!(
        w.paths.account_slot("pro").oauth().unwrap().unwrap()["refreshToken"],
        "RT.pro.101"
    );
    assert_eq!(w.custody(&["perso", "pro"]), "perso");
}

/// A sign-in by hand: Claude Code opens the page itself. Under systemd, the browser that starts then is
/// not the service's: the next update would close it with all its tabs.
#[cfg(target_os = "linux")]
fn a_sign_ins_browser_is_not_the_services() {
    let mut w = World::new("browser", &["perso", "pro"]);
    w.more = vec![("INVOCATION_ID".into(), "0123".into())];
    std::fs::write(w.root.join("fake/scopes"), "").unwrap();
    w.start();
    w.wait("both accounts read", 15, read);
    // The desktop came after the service, which systemd starts with the user's session.
    std::fs::write(w.root.join("fake/desktop"), "DISPLAY=:7\n").unwrap();
    w.call("login.start", json!({"account": "pro"})).unwrap();
    w.wait("the sign-in", 15, |s| s["login"]["status"] == "done");
    let apart = w.calls("systemd-run");
    let of = |c: &Value, what: &str| c["args"].as_array().unwrap().iter().any(|a| a == what);
    let ours = |c: &&Value| of(c, "--scope") && of(c, "claude") && of(c, "login");
    assert_eq!(apart.iter().filter(ours).count(), 1, "{apart:?}");
    let calls = w.calls("claude");
    let login = calls.iter().find(|c| c["args"][1] == "login").unwrap();
    assert_eq!(login["display"], ":7");
}

/// The Connector, as the service sees it: it says hello, polls for as long as that computer is there, puts
/// claude.ai on the account asked, and approves Claude Code's page. Returns the accounts it was asked for. Claude
/// in Chrome follows claude.ai here: no consent of its own comes.
#[cfg(target_os = "linux")]
fn connector(w: &World, accounts: &[&str]) -> Arc<Mutex<Vec<String>>> {
    let capture = |who: &str| {
        json!({"client": "c1", "email": format!("{who}@example.com"), "session": "valid",
            "signed_in": false, "cookies": [
            {"name": "sessionKey", "value": format!("web-{who}"), "domain": ".claude.ai"},
            {"name": "lastActiveOrg", "value": format!("o-{who}"), "domain": ".claude.ai"}]})
    };
    let hello = json!({"client": "c1", "version": "0.0.0", "browser": "Chrome", "self_update": true,
        "can": ["sign_in", "move"]});
    let fake = w.root.join("fake");
    for a in accounts {
        // Nothing uses it before it said who it is and what it sees then: claude.ai is on the last one.
        if Some(a) == accounts.last() {
            w.call("web.hello", hello.clone()).unwrap();
        }
        w.call("web.capture", capture(a)).unwrap();
        std::fs::write(fake.join("claude"), a).unwrap();
    }
    let asked = Arc::new(Mutex::new(vec![]));
    let (a2, paths) = (asked.clone(), w.paths.clone());
    std::thread::spawn(move || {
        while paths.state.exists() {
            let next = json!({"timeout_ms": 1000, "client": "c1"});
            let Ok(c) = control::call(&paths, "web.next", next) else {
                // As the real one: again a moment later.
                std::thread::sleep(Duration::from_millis(200));
                continue;
            };
            match (c["type"].as_str().unwrap_or_default(), c["to"].as_str()) {
                ("switch" | "renew_put" | "renew_end", Some(to)) => {
                    std::fs::write(fake.join("claude"), to).unwrap();
                    let _ = control::call(&paths, "web.capture", capture(to));
                    a2.lock().unwrap().push(to.to_string());
                }
                ("renew_consent", _) => {
                    assert!(c["url"].as_str().unwrap().contains("client_id="));
                    std::fs::write(fake.join("approved"), "").unwrap();
                }
                ("move_look" | "move_page" | "renew_end", _) => {}
                _ => continue,
            }
            // Each is answered by its number.
            let _ = control::call(&paths, "web.result", json!({"id": c["id"], "ok": true}));
        }
    });
    asked
}

/// A sign-in ends in two days and nobody is at the computer: claude.ai goes to the account, the
/// Connector approves Claude Code's page, the new sign-in reaches Claude Code once it has worked, and
/// claude.ai goes back. Nobody is asked, and no browser is started.
#[cfg(target_os = "linux")]
fn a_sign_in_ending_soon_is_renewed() {
    let w = World::new("renew", &["perso", "pro"]);
    let mut o = sign_in("perso");
    o["refreshTokenExpiresAt"] = json!(now() + 2 * DAY);
    write(&w.paths.main.creds, &json!({"claudeAiOauth": o}));
    std::fs::write(w.root.join("fake/away"), "").unwrap();
    w.start();
    // claude.ai has been on perso, and is on pro.
    let asked = connector(&w, &["perso", "pro"]);
    w.wait("the renewal", 40, |_| {
        !w.events("renew.done").is_empty() || !w.events("renew.failed").is_empty()
    });
    assert_eq!(w.events("renew.failed"), Vec::<Value>::new());
    w.wait("the new sign-in in Claude Code's place", 5, |_| {
        w.paths.main.oauth().unwrap().unwrap()["refreshToken"] == "RT.perso.101"
    });
    assert_eq!(w.custody(&["perso", "pro"]), "perso");
    w.wait("claude.ai back on its account", 5, |_| {
        *asked.lock().unwrap() == ["perso", "pro"]
    });
    assert!(w.calls("google-chrome").is_empty());
    w.wait("nothing owed", 5, |s| {
        s["accounts"][0]["renew_by"].is_null()
    });
}

/// A Chrome whose accessibility answers (its launcher as `launcher::prepare` leaves it), which runs, with the
/// Connector and Claude in Chrome in its profile.
#[cfg(target_os = "linux")]
fn prepared_chrome(w: &World) {
    let root = w.paths.home.join(".config/google-chrome");
    std::fs::create_dir_all(root.join("Default")).unwrap();
    let on = json!({"location": 4, "disable_reasons": []});
    let mut all = json!({});
    for id in [
        bascule_core::flatpak::EXTENSION_ID,
        bascule_core::pages::CIC_ID,
    ] {
        all[id] = on.clone();
    }
    let prefs = json!({"extensions": {"ui": {"developer_mode": true}, "settings": all}});
    write(&root.join("Default/Preferences"), &prefs);
    let runs = format!("a-computer-{}", std::process::id());
    std::os::unix::fs::symlink(runs, root.join("SingletonLock")).unwrap();
    // The launcher's own program.
    std::os::unix::fs::symlink("/usr/bin/env", w.root.join("bin/env")).unwrap();
    let apps = w.paths.home.join(".local/share/applications");
    std::fs::create_dir_all(&apps).unwrap();
    // Whole: another entry is looked for otherwise, down to the computer's own Chrome.
    let exec = "[Desktop Entry]\nExec=env ACCESSIBILITY_ENABLED=1 google-chrome %U\n";
    std::fs::write(apps.join("google-chrome.desktop"), exec).unwrap();
}

/// claude.ai alone follows a switch when only that is asked.
#[cfg(target_os = "linux")]
fn claude_ai_alone_follows_a_switch() {
    let w = World::new("web", &["perso", "pro"]);
    std::fs::write(
        w.paths.settings_file(),
        format!("{SETTINGS}web_follow = true\n"),
    )
    .unwrap();
    w.start();
    let asked = connector(&w, &["pro", "perso"]);
    w.call("switch", json!({"to": "pro"})).unwrap();
    w.wait("claude.ai on the new account", 5, |s| {
        s["web"]["account"] == "pro" && !asked.lock().unwrap().is_empty()
    });
    assert_eq!(*asked.lock().unwrap(), ["pro"]);
}

/// After a switch, claude.ai in the browser and Claude in Chrome go to the new account by
/// themselves; a claude.ai session that died is forgotten, never restored.
#[cfg(target_os = "linux")]
fn the_browser_follows_a_switch() {
    let mut w = World::new("follow", &["perso", "pro"]);
    // What the page shows is in the service's output when this fails.
    w.more = vec![("BASCULE_A11Y_DEBUG".into(), "1".into())];
    prepared_chrome(&w);
    let s = SETTINGS.replace("cic_follow = false", "cic_follow = true\nweb_follow = true");
    std::fs::write(w.paths.settings_file(), s).unwrap();
    // On perso, and used by a session a moment ago (as 0.19.0 left it).
    let kept = json!({"account": "perso", "follows_site": false, "used_ms": now()});
    write(&w.paths.state.join("claude-in-chrome.json"), &kept);
    w.start();
    let asked = connector(&w, &["pro", "perso"]);
    w.wait("both sessions saved", 5, |s| {
        s["web"]["sessions"]
            .as_array()
            .is_some_and(|a| a.len() == 2)
    });
    w.call("switch", json!({"to": "pro"})).unwrap();
    w.wait("Claude in Chrome moved", 40, |s| {
        s["web"]["cic_account"] == "pro"
    });
    w.wait("claude.ai on the new account", 5, |s| {
        s["web"]["account"] == "pro"
    });
    // The second time once the move is over: its pages close, and claude.ai stays.
    w.wait("the move's end", 10, |_| asked.lock().unwrap().len() >= 2);
    assert!(asked.lock().unwrap().iter().all(|a| a == "pro"));
    // Known by its organisation when claude.ai does not say who it is; then refused: dead.
    let cookies = json!([{"name": "sessionKey", "value": "web-pro", "domain": ".claude.ai"},
        {"name": "lastActiveOrg", "value": "o-pro", "domain": ".claude.ai"}]);
    let r = w
        .call(
            "web.capture",
            json!({"client": "c1", "cookies": cookies, "session": "unknown"}),
        )
        .unwrap();
    assert_eq!(r["account"], "pro");
    w.call(
        "web.capture",
        json!({"client": "c1", "cookies": cookies, "session": "invalid"}),
    )
    .unwrap();
    w.wait("the dead session forgotten", 5, |s| {
        s["web"]["sessions"] == json!(["perso"])
    });
}

/// A browser's socket (made for a Flatpak browser's sandbox) answers the browser's methods only.
#[cfg(target_os = "linux")]
fn a_flatpak_browser_reaches_nothing_else() {
    let w = World::new("flatpak", &["perso", "pro"]);
    let bin = w.paths.home.join(".local/share/flatpak/exports/bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("com.google.Chrome"), "").unwrap();
    w.start();
    let sock = w
        .paths
        .home
        .join(".var/app/com.google.Chrome/data/claude-bascule/bascule.sock");
    let ask = |m: &str| control::call_socket(&sock, m, json!({}));
    // It is made after the service's own, which answers already.
    w.wait("the browser's socket", 5, |_| ask("popup.state").is_ok());
    for m in [
        "state",
        "accounts.export",
        "switch",
        "settings.get",
        "mod.status",
        "login.start",
    ] {
        assert!(
            ask(m).unwrap_err().to_string().contains("not allowed"),
            "{m}"
        );
    }
}

/// The service dies at any moment of a switch: no sign-in is lost or doubled once it runs again.
fn a_crash_loses_no_sign_in() {
    let all = ["perso", "pro", "third"];
    let w = World::new("crash", &all);
    for round in 0..24 {
        w.start();
        let active = w.state()["active"].as_str().unwrap().to_string();
        let to = all[(all.iter().position(|a| *a == active).unwrap() + 1) % 3];
        let paths = w.paths.clone();
        let t = std::thread::spawn(move || {
            let _ = control::call(&paths, "switch", json!({"to": to}));
        });
        std::thread::sleep(Duration::from_millis(round * 3));
        w.kill();
        let _ = t.join();
        w.start();
        w.custody_comes(&all);
        w.kill();
    }
}

/// A version just installed is on trial (its download and its install: bascule-core's
/// tests/updates.rs, tools/update-lab.py). A start that did not last counts against it; one beside the
/// service, which ends before it reads anything, does not, nor does a service that was asked to end. At
/// the third in a row, the version before is put back.
#[cfg(target_os = "linux")]
fn a_version_on_trial_counts_what_did_not_last() {
    let mut w = World::new("trial", &["perso"]);
    w.usual_folders();
    // Where the installer puts it: no other copy is on trial.
    let bin = w.paths.home.join(".local/bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::copy(&w.program, bin.join("bascule")).unwrap();
    w.program = bin.join("bascule");
    let trial = w.paths.state.join("update-trial");
    std::fs::create_dir_all(&trial).unwrap();
    write(
        &trial.join("trial.json"),
        &json!({"version": env!("CARGO_PKG_VERSION"), "from": "0.18.1", "at_ms": now(), "good": 1}),
    );
    std::fs::write(
        trial.join("install.sh"),
        "echo \"put back: $CLAUDE_BASCULE_PUT_BACK\" > \"$FAKE_DIR/put-back\"\n",
    )
    .unwrap();
    let starts = || {
        let text = std::fs::read(trial.join("trial.json")).unwrap();
        serde_json::from_slice::<Value>(&text).unwrap()["starts"].clone()
    };
    w.start();
    assert_eq!(starts(), 1);
    // Somebody starts it by hand, beside the one that works.
    let beside = w.command(&["daemon"]).output().unwrap();
    assert_eq!(beside.status.code(), Some(bascule_core::alive::TAKEN));
    assert_eq!(starts(), 1);
    // A logout, an update.
    let mut child = Own(w.service.lock().unwrap().take().unwrap());
    let asked = Command::new("kill")
        .args(["-TERM", &child.0.id().to_string()])
        .status();
    assert!(asked.unwrap().success());
    assert_eq!(child.0.wait().unwrap().code(), Some(0));
    assert_eq!(starts(), 0);
    for n in 1..=2 {
        w.start();
        assert_eq!(starts(), n);
        w.kill();
    }
    assert!(w.events("update.giving_up").is_empty());
    w.start();
    let put_back = w.root.join("fake/put-back");
    w.wait("the version before asked for", 10, |_| put_back.exists());
    assert_eq!(w.events("update.giving_up")[0]["back_to"], "0.18.1");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // Unix: a symlink, known by the name it was started under; Windows: a link to the file itself.
    let me = if cfg!(windows) {
        std::env::current_exe().unwrap()
    } else {
        PathBuf::from(&args[0])
    };
    let name = me.file_stem().unwrap().to_string_lossy().to_string();
    let rest = &args[1..];
    match name.as_str() {
        "claude" => return fake::claude(rest),
        "python3" => return fake::python(rest),
        n if STAND_INS.contains(&n) => return fake::other(n, rest),
        _ => {}
    }
    let tests: &[(&str, fn())] = &[
        ("first_start", first_start),
        ("switches_before_the_wall", switches_before_the_wall),
        (
            "an_unreadable_file_does_not_stop_the_service",
            an_unreadable_file_does_not_stop_the_service,
        ),
        ("what_was_lost_is_made_again", what_was_lost_is_made_again),
        ("one_service_at_a_time", one_service_at_a_time),
        #[cfg(unix)]
        (
            "an_older_service_is_waited_for",
            an_older_service_is_waited_for,
        ),
        #[cfg(unix)]
        (
            "asked_to_end_it_finishes_first",
            asked_to_end_it_finishes_first,
        ),
        #[cfg(target_os = "linux")]
        (
            "a_stuck_loop_ends_the_service",
            a_stuck_loop_ends_the_service,
        ),
        #[cfg(target_os = "linux")]
        (
            "a_computer_that_hangs_does_not_end_the_service",
            a_computer_that_hangs_does_not_end_the_service,
        ),
        #[cfg(target_os = "linux")]
        (
            "a_stuck_loop_ends_when_nothing_can_be_written",
            a_stuck_loop_ends_when_nothing_can_be_written,
        ),
        #[cfg(unix)]
        (
            "a_service_nobody_reaches_ends_once_its_tokens_are_saved",
            a_service_nobody_reaches_ends_once_its_tokens_are_saved,
        ),
        #[cfg(target_os = "linux")]
        (
            "systemds_own_waits_and_says_that_it_turns",
            systemds_own_waits_and_says_that_it_turns,
        ),
        #[cfg(target_os = "linux")]
        (
            "a_sign_ins_browser_is_not_the_services",
            a_sign_ins_browser_is_not_the_services,
        ),
        #[cfg(any(target_os = "macos", windows))]
        (
            "the_system_takes_the_service_back",
            the_system_takes_the_service_back,
        ),
        #[cfg(target_os = "linux")]
        (
            "the_window_opens_without_a_systemd_session",
            the_window_opens_without_a_systemd_session,
        ),
        #[cfg(target_os = "linux")]
        (
            "a_service_that_is_gone_is_started_again",
            a_service_that_is_gone_is_started_again,
        ),
        #[cfg(target_os = "linux")]
        (
            "an_uninstall_ends_the_service_for_good",
            an_uninstall_ends_the_service_for_good,
        ),
        (
            "a_paused_service_never_switches",
            a_paused_service_never_switches,
        ),
        (
            "a_stopped_session_goes_on_by_itself",
            a_stopped_session_goes_on_by_itself,
        ),
        (
            "the_first_account_back_is_taken",
            the_first_account_back_is_taken,
        ),
        (
            "an_expired_token_is_never_used",
            an_expired_token_is_never_used,
        ),
        ("a_refused_read_waits", a_refused_read_waits),
        (
            "the_command_line_reaches_the_service",
            the_command_line_reaches_the_service,
        ),
        (
            "an_offered_reset_is_used_once",
            an_offered_reset_is_used_once,
        ),
        #[cfg(target_os = "linux")]
        (
            "a_question_leaves_the_screen_with_its_reason",
            a_question_leaves_the_screen_with_its_reason,
        ),
        #[cfg(target_os = "linux")]
        (
            "the_command_line_does_without_a_service_out_of_reach",
            the_command_line_does_without_a_service_out_of_reach,
        ),
        (
            "a_model_limit_goes_where_the_model_has_room",
            a_model_limit_goes_where_the_model_has_room,
        ),
        ("observing_changes_nothing", observing_changes_nothing),
        #[cfg(target_os = "linux")]
        ("the_browser_follows_a_switch", the_browser_follows_a_switch),
        #[cfg(target_os = "linux")]
        (
            "claude_ai_alone_follows_a_switch",
            claude_ai_alone_follows_a_switch,
        ),
        (
            "a_new_sign_in_reaches_claude_code",
            a_new_sign_in_reaches_claude_code,
        ),
        #[cfg(target_os = "linux")]
        (
            "a_sign_in_ending_soon_is_renewed",
            a_sign_in_ending_soon_is_renewed,
        ),
        #[cfg(target_os = "linux")]
        (
            "a_flatpak_browser_reaches_nothing_else",
            a_flatpak_browser_reaches_nothing_else,
        ),
        ("a_crash_loses_no_sign_in", a_crash_loses_no_sign_in),
        #[cfg(target_os = "linux")]
        (
            "a_version_on_trial_counts_what_did_not_last",
            a_version_on_trial_counts_what_did_not_last,
        ),
    ];
    #[cfg(target_os = "macos")]
    let made = keychain_home();
    let wanted: Vec<&String> = rest.iter().filter(|a| !a.starts_with('-')).collect();
    let run: Vec<_> = tests
        .iter()
        .filter(|(n, _)| wanted.is_empty() || wanted.iter().any(|w| n.contains(w.as_str())))
        .collect();
    let started = Instant::now();
    let threads: Vec<_> = run
        .iter()
        .map(|(n, f)| {
            let f = *f;
            (
                n,
                std::thread::Builder::new()
                    .name(n.to_string())
                    .spawn(move || {
                        let t = Instant::now();
                        f();
                        t.elapsed()
                    })
                    .unwrap(),
            )
        })
        .collect();
    let mut failed = 0;
    for (n, t) in threads {
        match t.join() {
            Ok(d) => println!("test {n} ... ok ({:.1}s)", d.as_secs_f64()),
            Err(_) => {
                failed += 1;
                println!("test {n} ... FAILED");
            }
        }
    }
    #[cfg(target_os = "macos")]
    let _ = std::fs::remove_dir_all(made);
    println!(
        "test result: {}. {} passed; {failed} failed; finished in {:.1}s",
        if failed == 0 { "ok" } else { "FAILED" },
        run.len() - failed,
        started.elapsed().as_secs_f64()
    );
    std::process::exit(i32::from(failed > 0));
}
