//! The desktop entries that start the browsers, on Linux: their icon, the links other programs open, the
//! session's own start. Chrome joins the desktop's accessibility bus (`a11y.rs`) only as it starts, and
//! when `ACCESSIBILITY_ENABLED=1` is in its environment. A copy of the system's entry in the user's own
//! folder, which the desktop takes first, puts it there.
//!
//! - A copy follows what it copies: written again when the package changes its entry, removed with the
//!   browser. Its first line says whose it is, and what was written: one the user changed since is theirs.
//! - An entry the user wrote is theirs. Its command stays as it is, whatever wraps the browser
//!   (`prime-run chrome`, `env -u A chrome`); the variable only goes in front.
//! - The system's entries are never changed, nor anything written through a link.
//!
//! A browser from Flatpak has it another way: from Flatpak's own file about that application (`override_of`), which
//! counts whatever starts it, its entries or another program. The desktop's switch does nothing for that one: its bus is
//! filtered.

use crate::flatpak;
use crate::platform::Browser;
use crate::store::atomic_write_text;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Chromium joins the bus at its start when this is in its environment
/// (`ui/accessibility/platform/atk_util_auralinux.cc`, `ShouldEnableAccessibility`), whatever the
/// desktop's own switch says.
const ENV: &str = "ACCESSIBILITY_ENABLED=1";
/// Older versions also had Chrome build the accessibility of every page, all the time. A move asks for
/// it when it needs it (`wake` in a11y_linux.py): it only cost processor time.
const FLAG: &str = "--force-renderer-accessibility";
/// Begins the first line of a copy; then what was written, in brackets (`sum`). Up to 0.20.0, it was the
/// whole line.
const MARK: &str = "# Claude Bascule: starts the browser with its accessibility on, for Claude in Chrome (Settings > Browser).";

/// The desktop entries of each browser (`platform::Browser::family`), as its packages name them. Google's
/// package has a hidden `com.google.Chrome.desktop` too, the very name of Flatpak's.
const ENTRIES: &[(&str, &[&str])] = &[
    (
        "chrome",
        &[
            "google-chrome.desktop",
            "com.google.Chrome.desktop",
            "google-chrome-beta.desktop",
        ],
    ),
    (
        "chromium",
        &[
            "chromium-browser.desktop",
            "chromium.desktop",
            "org.chromium.Chromium.desktop",
        ],
    ),
    (
        "brave",
        &["brave-browser.desktop", "com.brave.Browser.desktop"],
    ),
    (
        "edge",
        &["microsoft-edge.desktop", "com.microsoft.Edge.desktop"],
    ),
    (
        "vivaldi",
        &["vivaldi-stable.desktop", "com.vivaldi.Vivaldi.desktop"],
    ),
];

fn all() -> impl Iterator<Item = (&'static str, &'static str)> {
    ENTRIES
        .iter()
        .flat_map(|(family, ids)| ids.iter().map(|id| (*family, *id)))
}

/// Where the desktop looks for its entries.
#[derive(Clone, Debug, Default)]
pub struct Places {
    /// The user's own, taken first.
    pub own: PathBuf,
    /// What the session starts by itself.
    pub autostart: PathBuf,
    /// The system's and Flatpak's, in the desktop's order.
    pub system: Vec<PathBuf>,
    /// Flatpak's among them.
    pub flatpak: Vec<PathBuf>,
    /// What people change of an application from Flatpak, a file for each (`flatpak override --user`, Flatseal).
    pub overrides: PathBuf,
    /// Those where the variable is ours, one on each line: Flatpak writes these files whole again, without what a line
    /// of ours would say of it.
    pub noted: PathBuf,
}

impl Places {
    pub fn here() -> Places {
        if crate::platform::not_in_a_test().is_err() {
            return Places::default();
        }
        let home = crate::paths::home_dir();
        let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty());
        let dir = |k: &str, or: &str| env(k).map_or_else(|| home.join(or), PathBuf::from);
        let flatpak = flatpak::exports(&home).map(|d| d.join("share")).to_vec();
        // The service may have started with less than the desktop: what is usual comes after.
        let mut data: Vec<PathBuf> = env("XDG_DATA_DIRS")
            .map(|v| std::env::split_paths(&v).collect())
            .unwrap_or_default();
        let usual = ["/usr/local/share", "/usr/share"].map(PathBuf::from);
        for d in flatpak.iter().chain(&usual) {
            if !data.contains(d) {
                data.push(d.clone());
            }
        }
        let entries = |d: &PathBuf| d.join("applications");
        Places {
            own: dir("XDG_DATA_HOME", ".local/share").join("applications"),
            autostart: dir("XDG_CONFIG_HOME", ".config").join("autostart"),
            system: data.iter().map(entries).collect(),
            flatpak: flatpak.iter().map(entries).collect(),
            overrides: dir("XDG_DATA_HOME", ".local/share").join("flatpak/overrides"),
            noted: (crate::paths::Paths::from_env().state).join("flatpak-overrides"),
        }
    }

    /// The system's entries named `id`, the one a copy is made from first: Flatpak's when the browser is
    /// installed that way (the desktop takes its folders first, and Google's package has a hidden entry
    /// of the same name).
    fn sources(&self, id: &str) -> Vec<PathBuf> {
        let all = self.flatpak.iter().chain(&self.system).map(|d| d.join(id));
        all.filter(|p| p.is_file()).collect()
    }

    /// Changes when one of the entries does. Costs a look at the folders, no reading.
    pub fn stamp(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let dirs = [&self.own, &self.autostart];
        let entries = dirs.into_iter().chain(&self.system).chain(&self.flatpak);
        let entries = entries.flat_map(|dir| all().map(move |(_, id)| dir.join(id)));
        let apps = flatpak::APPS.iter().map(|a| self.overrides.join(a.id));
        for path in entries.chain(apps) {
            if let Ok(m) = std::fs::metadata(&path) {
                (path, m.len(), m.modified().ok()).hash(&mut h);
            }
        }
        h.finish()
    }

    /// The application from Flatpak the entry `id` is of, when it is installed.
    fn application(&self, id: &str) -> Option<&'static str> {
        let app = flatpak::APPS
            .iter()
            .find(|a| id.strip_suffix(".desktop") == Some(a.id))?;
        // `<folder>/exports/share/applications`, and `<folder>/exports/bin/<id>`.
        let there = |d: &PathBuf| {
            let exports = d.ancestors().nth(2);
            exports.is_some_and(|e| e.join("bin").join(app.id).is_file())
        };
        self.flatpak.iter().any(there).then_some(app.id)
    }

    /// Whether the browser of the entry `id` has the variable from Flatpak, whatever starts it.
    fn by_flatpak(&self, id: &str) -> bool {
        self.application(id).is_some_and(|app| {
            let text = std::fs::read_to_string(self.overrides.join(app)).unwrap_or_default();
            said(&text) == ENV.split_once('=').map(|(_, v)| v)
        })
    }
}

// ---- Flatpak's file about an application ---------------------------------------------------------

const GROUP: &str = "[Environment]";

/// What the text of such a file says of the variable: its last word counts. None: nothing.
fn said(text: &str) -> Option<&str> {
    let name = ENV.split_once('=').map(|(n, _)| n);
    let (mut inside, mut last) = (false, None);
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == GROUP;
        } else if let Some((k, v)) = line.split_once('=').filter(|_| inside) {
            last = (Some(k.trim_end()) == name)
                .then(|| v.trim_start())
                .or(last);
        }
    }
    last
}

/// The text with the variable, in a group of its own after theirs: Flatpak takes both.
fn with_variable(text: &str) -> String {
    let end = if text.is_empty() || text.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    let apart = if text.trim().is_empty() { "" } else { "\n" };
    format!("{text}{end}{apart}{GROUP}\n{ENV}\n")
}

/// The text without it, nor the group it leaves empty.
fn without_variable(text: &str) -> String {
    let mut out: Vec<&str> = vec![];
    // Where the group begins, once the variable was taken out of it.
    let (mut inside, mut emptied) = (None, None);
    let close = |out: &mut Vec<&str>, emptied: Option<usize>| {
        let Some(i) = emptied.filter(|i| out[i + 1..].iter().all(|l| l.trim().is_empty())) else {
            return;
        };
        out.truncate(i);
        if i > 0 && out[i - 1].trim().is_empty() {
            out.pop();
        }
    };
    for line in text.split_inclusive('\n') {
        if line.trim().starts_with('[') {
            close(&mut out, emptied.take());
            inside = (line.trim() == GROUP).then_some(out.len());
        } else if inside.is_some() && line.trim() == ENV {
            emptied = inside;
            continue;
        }
        out.push(line);
    }
    close(&mut out, emptied);
    out.concat()
}

/// Each browser from Flatpak of the families `wanted` has the variable, unless they say something of it themselves; no
/// other one has it from us. The files written, and those it was taken out of.
fn overrides(p: &Places, wanted: impl Fn(&str) -> bool) -> Done {
    let mut done = Done::default();
    let noted = std::fs::read_to_string(&p.noted).unwrap_or_default();
    let mut ours: BTreeSet<&str> = noted.lines().filter(|l| !l.is_empty()).collect();
    let before = ours.clone();
    let note = |ours: &BTreeSet<&str>| {
        if ours.is_empty() {
            let _ = std::fs::remove_file(&p.noted);
            return Ok(());
        }
        let all: String = ours.iter().map(|id| format!("{id}\n")).collect();
        atomic_write_text(&p.noted, &all, 0o600)
    };
    for (family, id) in all() {
        let Some(app) = flatpak::APPS
            .iter()
            .find(|a| id.strip_suffix(".desktop") == Some(a.id))
        else {
            continue;
        };
        let path = p.overrides.join(app.id);
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(_) => continue,
        };
        if is_link(&path) {
            continue;
        }
        let mode = path.metadata().map_or(0o644, |m| {
            use std::os::unix::fs::PermissionsExt;
            m.permissions().mode() & 0o777
        });
        let (name, needed) = (
            format!("flatpak/{}", app.id),
            wanted(family) && p.application(id).is_some(),
        );
        let r = if needed && said(&text).is_none() {
            // Noted first: a service that stops in between knows what is its own.
            ours.insert(app.id);
            let r =
                note(&ours).and_then(|()| atomic_write_text(&path, &with_variable(&text), mode));
            r.map(|()| done.written.push(name.clone()))
        } else if !needed && ours.remove(app.id) {
            let bare = without_variable(&text);
            let r = if bare == text {
                continue;
            } else if bare.trim().is_empty() {
                std::fs::remove_file(&path).map_err(Into::into)
            } else {
                atomic_write_text(&path, &bare, mode)
            };
            r.map(|()| done.removed.push(name.clone()))
        } else {
            continue;
        };
        if let Err(e) = r {
            // Still ours: tried again at the next look.
            ours.insert(app.id);
            done.error = Some(format!("{name}: {e:#}"));
        }
    }
    if ours != before && note(&ours).is_err() && done.error.is_none() {
        done.error = Some(format!("{}", p.noted.display()));
    }
    done
}

// ---- what is written ---------------------------------------------------------------------------

/// The words of a desktop entry's `Exec` value: quoted arguments unquoted, field codes (`%U`...) and
/// Flatpak's file markers (`@@u`, `@@`) removed.
pub(crate) fn exec_words(exec: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Option<(String, bool)> = None;
    let mut quoted = false;
    // The entry's own escapes come first (`\\` is a backslash, `\s` a space).
    let text = exec.replace("\\\\", "\\").replace("\\s", " ");
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default().1 = true;
            }
            '\\' if quoted => {
                if let Some(n) = chars.next() {
                    word.get_or_insert_default().0.push(n);
                }
            }
            c if c.is_whitespace() && !quoted => words.extend(word.take()),
            c => word.get_or_insert_default().0.push(c),
        }
    }
    words.extend(word.take());
    words
        .into_iter()
        .filter(|(w, quoted)| {
            let field = w.len() == 2 && w.starts_with('%') && w != "%%";
            *quoted || !(field || w == "@@" || w == "@@u")
        })
        .map(|(w, _)| w.replace("%%", "%"))
        .filter(|w| !w.is_empty())
        .collect()
}

/// The value of `key` in a desktop entry's main group.
fn main_value<'a>(entry: &'a str, key: &str) -> Option<&'a str> {
    let mut main = false;
    for line in entry.lines() {
        if line.starts_with('[') {
            main = line.trim_end() == "[Desktop Entry]";
        } else if main {
            if let Some((_, v)) = line.split_once('=').filter(|(k, _)| k.trim_end() == key) {
                return Some(v.trim());
            }
        }
    }
    None
}

fn is_flatpak(word: &str) -> bool {
    word.rsplit('/').next() == Some("flatpak")
}

/// A command without what Claude Bascule put in it, this version or an older one: exactly what the entry
/// said before. Up to 0.18.1 the flag went after the first word, even when that one wraps the browser;
/// anywhere else it may be the user's (`without_late`).
fn without_access(cmd: &str) -> String {
    let mut words: Vec<&str> = cmd.split(' ').collect();
    let inside = format!("--env={ENV}");
    let env = |w: &&str| *w == "env" || w.ends_with("/env");
    // Where they put it: behind `env` and its values, or behind the application's id.
    let values = |w: &&&str| w.contains('=') && !w.starts_with('-');
    let program = match words.iter().position(|w| *w == inside) {
        Some(i) => i + 1,
        None if words.first().is_some_and(env) => 1 + words[1..].iter().take_while(values).count(),
        None => 0,
    };
    if words.get(program + 1) == Some(&FLAG) {
        words.remove(program + 1);
    }
    words.retain(|w| *w != inside);
    if words.first() == Some(&"env") && words.get(1) == Some(&ENV) {
        // The user's own `env` was given one more value: it stays.
        let theirs =
            |w: &&str| w.starts_with('-') || w.split('/').next().unwrap_or("").contains('=');
        words.drain(if words.get(2).is_some_and(theirs) {
            1..2
        } else {
            0..2
        });
    }
    words.join(" ")
}

/// A command without what 0.19.0 and 0.20.0 put in it where the user may have the same: the flag before the
/// address (the first field code) or last, the variable among the values of an `env` they name by its path. Only
/// one that has the variable, and only once (`take_over`).
fn without_late(cmd: &str) -> String {
    let mut words: Vec<&str> = cmd.split(' ').collect();
    if !words.contains(&ENV) {
        return cmd.to_string();
    }
    let field = |w: &&str| w.starts_with('%') || *w == "@@u";
    let end = words.iter().position(field).unwrap_or(words.len());
    if end > 0 && words[end - 1] == FLAG {
        words.remove(end - 1);
    }
    if words[0].ends_with("/env") && words[1] == ENV {
        words.remove(1);
    }
    words.join(" ")
}

/// A command that starts the browser with the variable: in front of it as it stands, or among flatpak's
/// options, which starts the application in an environment of its own.
pub(crate) fn with_access(cmd: &str) -> String {
    let cmd = without_access(cmd);
    match cmd.split_once(' ').filter(|(first, _)| is_flatpak(first)) {
        Some((flatpak, rest)) => match rest.strip_prefix("run ") {
            Some(rest) => format!("{flatpak} run --env={ENV} {rest}"),
            None => cmd,
        },
        None => format!("env {ENV} {cmd}"),
    }
}

/// An entry's text with each of its commands changed by `f`; not a byte more.
fn commands(entry: &str, f: impl Fn(&str) -> String) -> String {
    let line = |line: &str| -> Option<String> {
        let (key, value) = line
            .split_once('=')
            .filter(|(k, _)| k.trim_end() == "Exec")?;
        let cmd = value.trim();
        let at = value.find(cmd)?;
        let (before, after) = (&value[..at], &value[at + cmd.len()..]);
        Some(format!("{key}={before}{}{after}", f(cmd)))
    };
    entry
        .split_inclusive('\n')
        .map(|l| line(l).unwrap_or_else(|| l.to_string()))
        .collect()
}

/// The program a command starts, behind `env` and its values. None behind an option of `env`'s: which word is
/// its value depends on the option.
fn program(cmd: &str) -> Option<String> {
    let mut words = exec_words(cmd).into_iter();
    let first = words.next()?;
    if first.rsplit('/').next() != Some("env") {
        return Some(first);
    }
    words
        .find(|w| !w.contains('='))
        .filter(|w| !w.starts_with('-'))
}

fn sum(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(text.as_bytes());
    h.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// The copy of the system's entry `text` (the file `from`).
fn copy(text: &str, from: &Path) -> String {
    // The desktop hides an entry whose program is gone: that is the browser's, for one that starts with
    // `env` or `flatpak`. So a copy goes with its browser even when Claude Bascule is gone too.
    let program = main_value(text, "Exec").and_then(program).and_then(|p| {
        if !is_flatpak(&p) {
            return Some(p);
        }
        // `<folder>/exports/share/applications/<id>.desktop`, and `<folder>/exports/bin/<id>`.
        let bin = from.ancestors().nth(3)?.join("bin").join(from.file_stem()?);
        bin.is_file().then(|| bin.display().to_string())
    });
    let try_exec = program.filter(|_| main_value(text, "TryExec").is_none());
    let mut body = String::new();
    let mut main = false;
    for line in commands(text, with_access).lines() {
        if line.starts_with('[') {
            main = line.trim_end() == "[Desktop Entry]";
        }
        // Started through D-Bus, the desktop would leave the command alone.
        let line = match line {
            "DBusActivatable=true" => "DBusActivatable=false",
            l => l,
        };
        body += line;
        body.push('\n');
        if let Some(p) = try_exec
            .as_ref()
            .filter(|_| main && line.starts_with("Exec="))
        {
            body += &format!("TryExec={p}\n");
            main = false;
        }
    }
    format!("{MARK} [{}]\n{body}", sum(&body))
}

/// The user's own entry, its commands as they are with the variable in front, when they name the browser.
fn patched(text: &str, family: &str) -> String {
    let name = if matches!(family, "chrome" | "chromium") {
        "chrom"
    } else {
        family
    };
    commands(unmarked(text), |cmd| {
        if cmd.to_lowercase().contains(name) {
            with_access(cmd)
        } else {
            cmd.to_string()
        }
    })
}

/// Whether something of ours is in the entry `text`, of this version or an older one.
fn touched(text: &str) -> bool {
    commands(unmarked(text), without_access) != text
}

/// An entry without the first line of ours.
fn unmarked(text: &str) -> &str {
    match text.split_once('\n') {
        Some((first, rest)) if first.starts_with(MARK) => rest,
        _ => text,
    }
}

/// Whether the entry `text` (the file `at`) is a copy of ours nobody changed since; `sources`: the system's
/// entries of that name, as they are now.
fn is_ours(text: &str, at: &Path, sources: &[PathBuf]) -> bool {
    let body = unmarked(text);
    let marked = body.len() < text.len();
    let first = text.lines().next().unwrap_or("");
    if let Some(said) = first.strip_prefix(MARK).and_then(|s| s.strip_prefix(" [")) {
        return said.strip_suffix(']') == Some(sum(body).as_str());
    }
    let ours = |t: &str| commands(t, without_access) != t;
    if !marked && !ours(text) {
        return false;
    }
    // Up to 0.20.0 a copy did not say what was written. It is the system's entry with our words, or what
    // that one was before the package changed it, after the copy was made.
    let plain = |c: &str| {
        let c = without_access(c);
        let words: Vec<&str> = c.split(' ').filter(|w| *w != FLAG).collect();
        words.join(" ")
    };
    let bare = |t: &str| commands(t, plain).trim_end().to_string();
    let same = |p: &PathBuf| std::fs::read_to_string(p).is_ok_and(|t| bare(&t) == bare(body));
    match sources.first() {
        Some(from) => sources.iter().any(same) || (marked && changed_after(from, at)),
        // Its browser is gone, or it never had another entry than this one, which is then the user's.
        None => {
            marked
                && !main_value(text, "Exec")
                    .and_then(program)
                    .is_some_and(there)
        }
    }
}

/// Whether an entry's program is installed (flatpak itself says nothing of its application).
fn there(program: String) -> bool {
    let found = Path::new(&program).is_file() || crate::platform::which(&program).is_some();
    found && !is_flatpak(&program)
}

/// Whether the file `a` came to its place after `b` was last written (a package keeps the date its files
/// were made at: the system's own date is the one that counts).
fn changed_after(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let meta = |p: &Path| std::fs::metadata(p).ok();
    matches!((meta(a), meta(b)), (Some(a), Some(b)) if a.ctime() > b.mtime())
}

// ---- looking and writing -----------------------------------------------------------------------

/// What `prepare` did: the entries written, and those that went with their browser.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Done {
    pub written: Vec<String>,
    pub removed: Vec<String>,
    /// The last thing the disk refused.
    pub error: Option<String>,
}

impl Done {
    pub fn nothing(&self) -> bool {
        *self == Done::default()
    }
}

fn is_link(p: &Path) -> bool {
    p.symlink_metadata().is_ok_and(|m| m.is_symlink())
}

/// Bring the entries up to date: a copy for each browser of the families `wanted` that has none, the ones
/// there are as their package has them now, the user's own with the variable. A link (dotfiles kept
/// elsewhere) is left alone. Those of a browser from Flatpak have nothing of ours, once it has the variable from
/// there (`overrides`).
pub fn prepare(p: &Places, wanted: impl Fn(&str) -> bool) -> Done {
    let mut done = overrides(p, &wanted);
    let mut write =
        |path: &Path, text: &str, name: String| match atomic_write_text(path, text, 0o644) {
            Ok(()) => done.written.push(name),
            Err(e) => done.error = Some(format!("{name}: {e:#}")),
        };
    let mut gone = vec![];
    for (family, id) in all() {
        let path = p.own.join(id);
        if is_link(&path) {
            continue;
        }
        let sources = p.sources(id);
        let mine = std::fs::read_to_string(&path).ok();
        if mine.is_none() && (!wanted(family) || path.exists()) {
            continue;
        }
        let ours = mine.as_deref().is_none_or(|t| is_ours(t, &path, &sources));
        if p.by_flatpak(id) {
            match &mine {
                Some(_) if ours => gone.push((path, id)),
                Some(t) if touched(t) => {
                    let bare = commands(unmarked(t), without_access);
                    write(&path, &bare, id.to_string());
                }
                _ => {}
            }
            continue;
        }
        let text = match (&mine, sources.first()) {
            // Theirs, with nothing of ours in it, and nobody needs it.
            (Some(t), _) if !ours && !wanted(family) && !touched(t) => continue,
            (Some(t), _) if !ours => patched(t, family),
            (_, Some(from)) => match std::fs::read_to_string(from) {
                Ok(t) => copy(&t, from),
                Err(_) => continue,
            },
            (Some(_), None) => {
                gone.push((path, id));
                continue;
            }
            (None, None) => continue,
        };
        if mine.as_deref() != Some(text.as_str()) {
            write(&path, &text, id.to_string());
        }
    }
    for (family, id) in all() {
        let path = p.autostart.join(id);
        let text = std::fs::read_to_string(&path).ok();
        let Some(text) = text.filter(|_| !is_link(&path)) else {
            continue;
        };
        if !wanted(family) && !touched(&text) {
            continue;
        }
        let new = if p.by_flatpak(id) {
            commands(&text, without_access)
        } else {
            patched(&text, family)
        };
        if new != text {
            write(&path, &new, format!("autostart/{id}"));
        }
    }
    for (path, id) in gone {
        if std::fs::remove_file(&path).is_ok() {
            done.removed.push(id.to_string());
        }
    }
    if !done.nothing() {
        refresh(&p.own);
    }
    done
}

/// At the first start after a version up to 0.20.0, once: what it had put in the entries the user wrote, where
/// `prepare` leaves it (`without_late`). A copy of ours is made anew by `prepare`. Whether such a version had
/// prepared the launchers here, and the entries written.
pub fn take_over(p: &Places) -> (bool, Vec<String>) {
    let (mut older, mut out) = (false, vec![]);
    for (_, id) in all() {
        for (dir, name) in [(&p.own, ""), (&p.autostart, "autostart/")] {
            let path = dir.join(id);
            let text = std::fs::read_to_string(&path).ok();
            let Some(text) = text.filter(|_| !is_link(&path)) else {
                continue;
            };
            older |= text.contains(ENV) || text.starts_with(MARK);
            if name.is_empty() && is_ours(&text, &path, &p.sources(id)) {
                continue;
            }
            let new = commands(&text, without_late);
            if new != text && atomic_write_text(&path, &new, 0o644).is_ok() {
                out.push(format!("{name}{id}"));
            }
        }
    }
    (older, out)
}

/// Take out all that `prepare` wrote, this version or an older one: the copies go, the user's own entries
/// are as they were.
pub fn undo(p: &Places) -> Vec<String> {
    let mut out = overrides(p, |_| false).removed;
    for (_, id) in all() {
        for (dir, name) in [(&p.own, ""), (&p.autostart, "autostart/")] {
            let path = dir.join(id);
            let text = std::fs::read_to_string(&path).ok();
            let Some(text) = text.filter(|_| !is_link(&path)) else {
                continue;
            };
            let copied = name.is_empty() && is_ours(&text, &path, &p.sources(id));
            let bare = commands(unmarked(&text), without_access);
            let done = if copied {
                std::fs::remove_file(&path).is_ok()
            } else {
                bare != text && atomic_write_text(&path, &bare, 0o644).is_ok()
            };
            if done {
                out.push(format!("{name}{id}"));
            }
        }
    }
    if !out.is_empty() {
        refresh(&p.own);
    }
    out
}

/// The desktop's list of what opens what, for links.
fn refresh(own: &Path) {
    let mut c = std::process::Command::new("update-desktop-database");
    let _ = crate::platform::output_within(c.arg(own), std::time::Duration::from_secs(20));
}

/// Whether a browser of this family starts with the variable: by the user's own entries, or from Flatpak.
pub fn prepared(p: &Places, family: &str) -> bool {
    all().filter(|(f, _)| *f == family).any(|(_, id)| {
        let mine = std::fs::read_to_string(p.own.join(id));
        mine.is_ok_and(|t| t.contains(ENV)) || p.by_flatpak(id)
    })
}

// ---- starting a browser ------------------------------------------------------------------------

/// The Flatpak application's id, for a browser installed that way.
pub fn flatpak_id(b: &Browser) -> Option<&'static str> {
    let app = flatpak::APPS.iter().find(|a| a.family == b.family());
    app.filter(|_| b.id.ends_with("-flatpak")).map(|a| a.id)
}

/// What the browser's icon runs: the user's own launcher, else the system's. Its options matter: another
/// keyring or folder would open another browser, or make this one drop the cookies it cannot read. Without
/// any launcher, its program.
pub fn exec(p: &Places, b: &Browser) -> String {
    let app = flatpak_id(b);
    let ids = all().filter(|(f, id)| *f == b.family() && !id.contains("-beta"));
    let ids: Vec<&str> = ids.map(|(_, id)| id).collect();
    for dir in std::iter::once(&p.own).chain(&p.flatpak).chain(&p.system) {
        for id in &ids {
            let text = std::fs::read_to_string(dir.join(id)).unwrap_or_default();
            let Some(exec) = main_value(&text, "Exec") else {
                continue;
            };
            let words = exec_words(exec);
            let flatpak = words.iter().any(|w| is_flatpak(w));
            let theirs = match app {
                Some(id) => flatpak && words.iter().any(|w| w == id),
                None => !flatpak && !words.is_empty(),
            };
            if theirs {
                return exec.to_string();
            }
        }
    }
    match app {
        Some(id) => format!("flatpak run {id}"),
        None => b.exe.display().to_string(),
    }
}

/// The launcher's command (`exec`) with its accessibility on and our `args` last, whatever wraps the
/// browser's program. Options of the same name in it give way.
pub fn command(exec: &str, args: &[String]) -> Vec<String> {
    let mut words = exec_words(&with_access(exec));
    for a in args {
        if let Some((option, _)) = a.split_once('=').filter(|(o, _)| o.starts_with("--")) {
            words.retain(|w| w.split('=').next() != Some(option));
        }
    }
    words.extend(args.iter().cloned());
    words
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const CHROME: &str = "/usr/bin/google-chrome-stable %U";

    #[test]
    fn the_command_stays_as_it_is_with_the_variable_in_front() {
        for cmd in [
            CHROME,
            "prime-run google-chrome-stable %U",
            "firejail --private google-chrome-stable %U",
            "nice -n 5 google-chrome-stable %U",
            "env -u WAYLAND_DISPLAY /usr/bin/google-chrome-stable %U",
            "env FOO=1 BAR=2 /usr/bin/chromium %U",
            "/usr/bin/env -i A=1 chromium",
            r#""/opt/my browsers/chrome" "--proxy-server=a b" %U"#,
            "sh -c \"google-chrome --force-renderer-accessibility\"",
            // The user's own choice of the flag, among the arguments.
            "google-chrome --incognito --force-renderer-accessibility %U",
        ] {
            let got = with_access(cmd);
            assert_eq!(got, format!("env ACCESSIBILITY_ENABLED=1 {cmd}"));
            assert_eq!(with_access(&got), got, "nothing twice");
            assert_eq!(without_access(&got), cmd, "and back");
        }
    }

    #[test]
    fn a_flatpak_application_gets_it_among_flatpaks_options() {
        let cmd = "/usr/bin/flatpak run --branch=stable --arch=x86_64 --command=/app/bin/chrome --file-forwarding com.google.Chrome @@u %U @@";
        let got = with_access(cmd);
        assert_eq!(got, "/usr/bin/flatpak run --env=ACCESSIBILITY_ENABLED=1 --branch=stable --arch=x86_64 --command=/app/bin/chrome --file-forwarding com.google.Chrome @@u %U @@");
        assert_eq!(with_access(&got), got);
        assert_eq!(without_access(&got), cmd);
        assert_eq!(with_access("flatpak update"), "flatpak update");
    }

    /// What 0.19.0 and 0.20.0 made of a command, word for word.
    fn by_0_20(cmd: &str) -> String {
        let mut words: Vec<&str> = cmd.split(' ').collect();
        let with_env = words[0] == "env" || words[0].ends_with("/env");
        if !words.contains(&FLAG) {
            let field = words.iter().position(|w| w.starts_with('%') || *w == "@@u");
            words.insert(field.unwrap_or(words.len()), FLAG);
        }
        if with_env {
            words.insert(1, ENV);
        } else {
            words.splice(0..0, ["env", ENV]);
        }
        words.join(" ")
    }

    /// In the launchers the user wrote, those two put the flag before the address, or last: it goes at the first
    /// start since, once. One they put there afterwards is theirs.
    #[test]
    fn what_0_20_put_in_the_users_own_launcher_goes_once() {
        assert_eq!(
            by_0_20("prime-run google-chrome-stable %U"),
            "env ACCESSIBILITY_ENABLED=1 prime-run google-chrome-stable --force-renderer-accessibility %U"
        );
        let d = Desk::new("late");
        let id = "google-chrome.desktop";
        d.install(id, "google-chrome-stable", "");
        for (dir, name) in [
            (&d.p.own, id),
            (&d.p.autostart, "autostart/google-chrome.desktop"),
        ] {
            for theirs in [
                "prime-run google-chrome-stable %U",
                "google-chrome-stable --ozone-platform=x11 --no-startup-window",
                "env -u WAYLAND_DISPLAY google-chrome-stable %U",
                "/usr/bin/env FOO=1 google-chrome-stable --incognito %U",
                "sh -c \"google-chrome-stable\" @@u %U @@",
            ] {
                let entry = |cmd: &str| format!("[Desktop Entry]\nName=Mine\nExec={cmd}\n");
                let read = || std::fs::read_to_string(dir.join(id)).unwrap();
                d.put(&dir.join(id), &entry(&by_0_20(theirs)));
                assert_eq!(take_over(&d.p), (true, vec![name.to_string()]), "{theirs}");
                d.prepare();
                assert_eq!(read(), entry(&format!("env {ENV} {theirs}")));
                // As they want it since.
                let end = if theirs.ends_with(" %U") { " %U" } else { "" };
                let flagged = format!("{} {FLAG}{end}", theirs.strip_suffix(end).unwrap());
                d.put(&dir.join(id), &entry(&format!("env {ENV} {flagged}")));
                d.prepare();
                assert_eq!(read(), entry(&format!("env {ENV} {flagged}")));
                undo(&d.p);
                assert_eq!(read(), entry(&flagged));
                std::fs::remove_file(dir.join(id)).unwrap();
            }
        }
        // Nothing of an older version: nothing to take over. A copy of its own is made anew by `prepare`.
        d.prepare();
        std::fs::remove_file(d.p.own.join(id)).unwrap();
        d.put(
            &d.p.autostart.join(id),
            "[Desktop Entry]\nExec=google-chrome-stable --force-renderer-accessibility\n",
        );
        assert_eq!(take_over(&d.p), (false, vec![]));
        let system = std::fs::read_to_string(d.p.system[1].join(id)).unwrap();
        let copy = format!("{MARK}\n{}", commands(&system, by_0_20));
        d.put(&d.p.own.join(id), &copy);
        assert_eq!(take_over(&d.p), (true, vec![]));
        assert_eq!(d.own(id).unwrap(), copy);
    }

    /// What 0.13 to 0.18.1 wrote, each with what the entry said before.
    #[test]
    fn what_older_versions_wrote_is_taken_out() {
        for (old, before) in [
            ("/usr/bin/google-chrome-stable --force-renderer-accessibility %U", CHROME),
            ("env ACCESSIBILITY_ENABLED=1 /usr/bin/google-chrome-stable --force-renderer-accessibility %U", CHROME),
            ("env ACCESSIBILITY_ENABLED=1 /usr/bin/google-chrome-stable --force-renderer-accessibility --incognito", "/usr/bin/google-chrome-stable --incognito"),
            ("env ACCESSIBILITY_ENABLED=1 FOO=1 /usr/bin/chromium --force-renderer-accessibility %U", "env FOO=1 /usr/bin/chromium %U"),
            // The ones that no longer started.
            ("env ACCESSIBILITY_ENABLED=1 prime-run --force-renderer-accessibility google-chrome-stable %U", "prime-run google-chrome-stable %U"),
            ("env ACCESSIBILITY_ENABLED=1 nice --force-renderer-accessibility -n 5 google-chrome-stable %U", "nice -n 5 google-chrome-stable %U"),
            ("env ACCESSIBILITY_ENABLED=1 -u --force-renderer-accessibility WAYLAND_DISPLAY google-chrome-stable %U", "env -u WAYLAND_DISPLAY google-chrome-stable %U"),
            ("/usr/bin/flatpak run --file-forwarding com.google.Chrome --force-renderer-accessibility @@u %U @@", "/usr/bin/flatpak run --file-forwarding com.google.Chrome --force-renderer-accessibility @@u %U @@"),
            ("/usr/bin/flatpak run --file-forwarding --env=ACCESSIBILITY_ENABLED=1 com.google.Chrome --force-renderer-accessibility @@u %U @@", "/usr/bin/flatpak run --file-forwarding com.google.Chrome @@u %U @@"),
        ] {
            assert_eq!(without_access(old), before, "{old}");
        }
    }

    #[test]
    fn a_launchers_command_is_split_as_the_desktop_does() {
        let entry = "[Desktop Entry]\nName=Chrome\nExec=a \"b c\" \"say \\\\\"hi\\\\\"\" 100%% %u\n\n[Desktop Action new]\nExec=other\n";
        assert_eq!(
            exec_words(main_value(entry, "Exec").unwrap()),
            ["a", "b c", "say \"hi\"", "100%"]
        );
        assert_eq!(main_value("[Desktop Action x]\nExec=other\n", "Exec"), None);
        assert!(exec_words("").is_empty());
    }

    #[test]
    fn the_launchers_command_takes_our_arguments_last() {
        let args = ["--profile-directory=Default", "--app=PAGE"].map(String::from);
        let built = |exec: &str| command(exec, &args).join("|");
        assert_eq!(
            built(r#"/usr/bin/google-chrome-stable "--proxy-server=a b" --password-store=basic %U"#),
            "env|ACCESSIBILITY_ENABLED=1|/usr/bin/google-chrome-stable|--proxy-server=a b|--password-store=basic|--profile-directory=Default|--app=PAGE"
        );
        // The profile the user's launcher names gives way.
        assert_eq!(
            built("prime-run google-chrome-stable --profile-directory=Work %U"),
            "env|ACCESSIBILITY_ENABLED=1|prime-run|google-chrome-stable|--profile-directory=Default|--app=PAGE"
        );
        assert_eq!(
            built("/usr/bin/flatpak run --file-forwarding com.google.Chrome @@u %U @@"),
            "/usr/bin/flatpak|run|--env=ACCESSIBILITY_ENABLED=1|--file-forwarding|com.google.Chrome|--profile-directory=Default|--app=PAGE"
        );
    }

    // ---- on folders ----

    struct Desk {
        root: PathBuf,
        p: Places,
    }

    impl Drop for Desk {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    impl Desk {
        fn new(tag: &str) -> Desk {
            let root =
                std::env::temp_dir().join(format!("bascule-launcher-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let at = |d: &str| root.join(d);
            let p = Places {
                own: at("home/applications"),
                autostart: at("home/autostart"),
                system: vec![
                    at("flatpak/exports/share/applications"),
                    at("usr/share/applications"),
                ],
                flatpak: vec![at("flatpak/exports/share/applications")],
                overrides: at("home/flatpak/overrides"),
                noted: at("state/flatpak-overrides"),
            };
            for d in p.system.iter().chain([&p.own, &p.autostart]) {
                std::fs::create_dir_all(d).unwrap();
            }
            Desk { root, p }
        }

        /// The program of a package, and its entry (as Google's: two actions, a `TryExec` nowhere).
        fn install(&self, id: &str, program: &str, more: &str) -> PathBuf {
            let exe = self.root.join("usr/bin").join(program);
            std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
            std::fs::write(&exe, "").unwrap();
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
            let exec = exe.display();
            self.put(&self.p.system[1].join(id), &format!("[Desktop Entry]\nName=Browser\nExec={exec} %U\n{more}Type=Application\n\n[Desktop Action new-window]\nName=New\nExec={exec}\n"));
            exe
        }

        fn flatpak(&self, id: &str) {
            let bin = self.root.join("flatpak/exports/bin");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::write(bin.join(id), "").unwrap();
            self.put(
                &self.p.flatpak[0].join(format!("{id}.desktop")),
                &format!("[Desktop Entry]\nName=Browser (Flatpak)\nExec=/usr/bin/flatpak run --file-forwarding {id} @@u %U @@\n"),
            );
        }

        fn put(&self, path: &Path, text: &str) {
            std::fs::write(path, text).unwrap();
        }

        fn own(&self, id: &str) -> Option<String> {
            std::fs::read_to_string(self.p.own.join(id)).ok()
        }

        fn prepare(&self) -> Done {
            prepare(&self.p, |_| true)
        }
    }

    fn execs(text: &str) -> Vec<&str> {
        text.lines()
            .filter_map(|l| l.strip_prefix("Exec="))
            .collect()
    }

    #[test]
    fn a_copy_follows_its_package_and_leaves_with_it() {
        let d = Desk::new("follow");
        let id = "google-chrome.desktop";
        let exe = d.install(id, "google-chrome-stable", "");
        let stamp = d.p.stamp();
        assert_eq!(d.prepare().written, [id]);
        let text = d.own(id).unwrap();
        assert!(text.starts_with(MARK));
        let run = format!("env ACCESSIBILITY_ENABLED=1 {}", exe.display());
        assert_eq!(execs(&text), [format!("{run} %U"), run.clone()]);
        assert_eq!(
            main_value(&text, "TryExec"),
            Some(exe.display().to_string().as_str()),
            "the desktop hides it once the browser is gone"
        );
        assert!(prepared(&d.p, "chrome") && !prepared(&d.p, "brave"));
        assert_ne!(d.p.stamp(), stamp, "something changed");
        // Nothing to do: nothing is written.
        let stamp = d.p.stamp();
        assert!(d.prepare().nothing());
        assert_eq!(d.p.stamp(), stamp);
        // The package's next version: another program, a new line.
        let exe = d.install(id, "google-chrome-next", "StartupWMClass=x\n");
        assert_eq!(d.prepare().written, [id]);
        let text = d.own(id).unwrap();
        assert!(
            text.contains("StartupWMClass=x") && execs(&text)[0].contains("google-chrome-next")
        );
        // The copy is removed by hand, then the browser is.
        std::fs::remove_file(d.p.own.join(id)).unwrap();
        assert_eq!(d.prepare().written, [id]);
        std::fs::remove_file(d.p.system[1].join(id)).unwrap();
        std::fs::remove_file(exe).unwrap();
        assert_eq!(d.prepare().removed, [id]);
        assert_eq!(d.own(id), None);
    }

    /// The desktop hides an entry whose `TryExec` is no program.
    #[test]
    fn a_copy_names_a_program_or_none() {
        for (exec, named) in [
            ("env FOO=1 /usr/bin/chrome %U", Some("/usr/bin/chrome")),
            ("env -u WAYLAND_DISPLAY /usr/bin/chrome %U", None),
            ("/usr/bin/env -i A=1 /usr/bin/chrome %U", None),
            ("env A=1 -S chrome", None),
        ] {
            let text = copy(
                &format!("[Desktop Entry]\nExec={exec}\n"),
                Path::new("x.desktop"),
            );
            assert_eq!(main_value(&text, "TryExec"), named, "{exec}");
        }
    }

    #[test]
    fn only_the_browsers_wanted_get_a_copy() {
        let d = Desk::new("wanted");
        d.install("google-chrome.desktop", "google-chrome-stable", "");
        d.install("brave-browser.desktop", "brave", "");
        let done = prepare(&d.p, |f| f == "brave");
        assert_eq!(done.written, ["brave-browser.desktop"]);
        // Another one is chosen later: the copy there is goes on following its package.
        d.install("brave-browser.desktop", "brave", "Comment=new\n");
        let done = prepare(&d.p, |f| f == "chrome");
        assert_eq!(
            done.written,
            ["google-chrome.desktop", "brave-browser.desktop"]
        );
    }

    #[test]
    fn the_users_own_entry_stays_theirs() {
        let d = Desk::new("own");
        let id = "google-chrome.desktop";
        d.install(id, "google-chrome-stable", "");
        // Without a line break at its end, with one of Windows.
        let theirs = "[Desktop Entry]\r\nName=My Chrome\nExec=env -u WAYLAND_DISPLAY prime-run google-chrome-stable --ozone-platform=x11 %U\r\nIcon=mine";
        d.put(&d.p.own.join(id), theirs);
        let auto = "[Desktop Entry]\nExec=google-chrome-stable --no-startup-window\n";
        d.put(&d.p.autostart.join(id), auto);
        assert_eq!(d.prepare().written, [id, "autostart/google-chrome.desktop"]);
        let text = d.own(id).unwrap();
        assert_eq!(
            text,
            theirs.replace("Exec=", "Exec=env ACCESSIBILITY_ENABLED=1 ")
        );
        assert!(d.prepare().nothing());
        // It stays when the package goes, and is given back as it was.
        std::fs::remove_file(d.p.system[1].join(id)).unwrap();
        assert!(d.prepare().nothing());
        assert_eq!(undo(&d.p).len(), 2);
        assert_eq!(d.own(id).unwrap(), theirs);
        let left = std::fs::read_to_string(d.p.autostart.join(id)).unwrap();
        assert_eq!(left, auto);
        // One that starts something else is not touched.
        std::fs::remove_file(d.p.autostart.join(id)).unwrap();
        d.put(&d.p.own.join(id), "[Desktop Entry]\nExec=firefox %u\n");
        assert!(d.prepare().nothing());
    }

    /// Claude in Chrome does not follow, or that browser is not the one: what they wrote is not touched, and what
    /// an older version had put there still goes.
    #[test]
    fn an_entry_of_theirs_is_left_alone_when_nobody_needs_it() {
        let d = Desk::new("unwanted");
        let (id, auto) = ("google-chrome.desktop", "brave-browser.desktop");
        d.install(id, "google-chrome-stable", "");
        d.put(
            &d.p.own.join(id),
            "[Desktop Entry]\nExec=google-chrome-stable --incognito %U\n",
        );
        d.put(
            &d.p.autostart.join(auto),
            "[Desktop Entry]\nExec=brave --no-startup-window\n",
        );
        assert!(prepare(&d.p, |_| false).nothing());
        let before = "[Desktop Entry]\nExec=google-chrome-stable --force-renderer-accessibility --incognito %U\n";
        d.put(&d.p.own.join(id), before);
        take_over(&d.p);
        prepare(&d.p, |_| false);
        assert!(!d.own(id).unwrap().contains("accessibility"));
    }

    const FLATPAK: &str = "com.google.Chrome";

    impl Desk {
        /// Flatpak's file about Chrome, as they have it, then as it is.
        fn say(&self, text: &str) {
            std::fs::create_dir_all(&self.p.overrides).unwrap();
            std::fs::write(self.p.overrides.join(FLATPAK), text).unwrap();
        }

        fn says(&self) -> Option<String> {
            std::fs::read_to_string(self.p.overrides.join(FLATPAK)).ok()
        }
    }

    /// Its entries start it with the variable, but a web app's own, a terminal or another program do not.
    #[test]
    fn a_browser_from_flatpak_has_the_variable_whatever_starts_it() {
        let d = Desk::new("flatpak");
        d.flatpak(FLATPAK);
        let entry = format!("{FLATPAK}.desktop");
        assert!(!prepared(&d.p, "chrome"));
        assert!(prepare(&d.p, |f| f == "brave").nothing() && d.says().is_none());
        // As up to 0.20.0: a copy of ours, and an entry of theirs with our option in it.
        let from = d.p.flatpak[0].join(&entry);
        let text = std::fs::read_to_string(&from).unwrap();
        d.put(&d.p.own.join(&entry), &copy(&text, &from));
        let theirs = format!("[Desktop Entry]\nExec=/usr/bin/flatpak run {FLATPAK} --incognito\n");
        let auto = d.p.autostart.join(&entry);
        d.put(&auto, &commands(&theirs, with_access));
        let done = d.prepare();
        assert_eq!(
            done.written,
            [format!("flatpak/{FLATPAK}"), format!("autostart/{entry}")]
        );
        assert_eq!(done.removed, std::slice::from_ref(&entry));
        assert_eq!(
            d.says().unwrap(),
            "[Environment]\nACCESSIBILITY_ENABLED=1\n"
        );
        assert_eq!(std::fs::read_to_string(&auto).unwrap(), theirs);
        assert!(prepared(&d.p, "chrome") && d.prepare().nothing());
        // Another start of ours says it all the same: this one may have changed since.
        let b = Browser {
            id: "chrome-flatpak".into(),
            name: String::new(),
            exe: PathBuf::new(),
            page: String::new(),
            extension_dir: None,
            works: true,
        };
        assert!(command(&exec(&d.p, &b), &[]).contains(&format!("--env={ENV}")));
        // No move needs it any more, it is not there any more, or Claude Bascule goes.
        let gone = |done: Vec<String>| {
            assert_eq!(done, [format!("flatpak/{FLATPAK}")]);
            assert!(d.says().is_none() && !d.p.noted.exists());
        };
        gone(prepare(&d.p, |_| false).removed);
        d.prepare();
        let program = d.root.join("flatpak/exports/bin").join(FLATPAK);
        std::fs::remove_file(&program).unwrap();
        gone(d.prepare().removed);
        std::fs::write(&program, "").unwrap();
        d.prepare();
        gone(undo(&d.p));
    }

    #[test]
    fn what_they_changed_of_a_browser_from_flatpak_stays_as_it_is() {
        for theirs in [
            "# mine\n[Context]\nfilesystems=~/Work;!home;\n",
            "[Context]\nshared=network;\n\n",
            "[Environment]\nGTK_THEME = Adwaita:dark\n\n[Context]\nshared=network;\n",
            "[Environment]\nFOO=1",
            "[Environment]\n[Context]\nshared=network;\n",
        ] {
            let d = Desk::new("theirs");
            d.flatpak(FLATPAK);
            d.say(theirs);
            d.prepare();
            let text = d.says().unwrap();
            assert_eq!(said(&text), Some("1"), "{text}");
            assert!(text.starts_with(theirs), "{text}");
            undo(&d.p);
            // But for the end of their last line, which Flatpak itself always writes.
            assert_eq!(d.says().unwrap().trim_end(), theirs.trim_end());
            assert!(!theirs.ends_with('\n') || d.says().as_deref() == Some(theirs));
        }
        // Flatpak wrote it whole again since, as when they allow it something else.
        let d = Desk::new("whole");
        d.flatpak(FLATPAK);
        d.prepare();
        d.say("[Context]\nfilesystems=home;\n\n[Environment]\nACCESSIBILITY_ENABLED=1\nFOO=1\n");
        undo(&d.p);
        let left = "[Context]\nfilesystems=home;\n\n[Environment]\nFOO=1\n";
        assert_eq!(d.says().as_deref(), Some(left));
        // They said something of it themselves: that stands, and its launcher has it, as another browser's.
        for value in ["1", "0", ""] {
            let d = Desk::new("said");
            d.flatpak(FLATPAK);
            let theirs = format!("[Environment]\nACCESSIBILITY_ENABLED={value}\n");
            d.say(&theirs);
            d.prepare();
            let copied = d.own(&format!("{FLATPAK}.desktop"));
            assert_eq!(copied.is_some(), value != "1", "{value}");
            if let Some(text) = copied {
                let exec = "/usr/bin/flatpak run --env=ACCESSIBILITY_ENABLED=1 ";
                assert!(execs(&text)[0].starts_with(exec));
                let program = main_value(&text, "TryExec").unwrap();
                assert!(program.ends_with(&format!("exports/bin/{FLATPAK}")));
            }
            undo(&d.p);
            assert_eq!(d.says(), Some(theirs));
        }
        // Dotfiles kept elsewhere.
        let d = Desk::new("linked");
        d.flatpak(FLATPAK);
        std::fs::create_dir_all(&d.p.overrides).unwrap();
        std::fs::write(d.root.join("elsewhere"), "").unwrap();
        std::os::unix::fs::symlink(d.root.join("elsewhere"), d.p.overrides.join(FLATPAK)).unwrap();
        d.prepare();
        assert_eq!(d.says().as_deref(), Some(""));
        assert!(d.own(&format!("{FLATPAK}.desktop")).is_some());
    }

    #[test]
    fn a_copy_the_user_changed_becomes_theirs() {
        let d = Desk::new("changed");
        let id = "google-chrome.desktop";
        d.install(id, "google-chrome-stable", "");
        d.prepare();
        let edited = d.own(id).unwrap().replace(" %U", " --incognito %U");
        d.put(&d.p.own.join(id), &edited);
        assert_eq!(d.prepare().written, [id]);
        let text = d.own(id).unwrap();
        assert!(!text.contains(MARK) && execs(&text)[0].ends_with(" --incognito %U"));
        d.install(id, "google-chrome-stable", "Comment=new\n");
        assert!(
            d.prepare().nothing(),
            "the package's changes are not theirs"
        );
        assert!(execs(&d.own(id).unwrap())[0].starts_with("env ACCESSIBILITY_ENABLED=1 "));
        assert_eq!(undo(&d.p).len(), 1);
        let text = d.own(id).unwrap();
        assert!(!text.contains(ENV) && text.contains("--incognito"));
    }

    /// The files older versions left: made anew when nobody changed them, repaired when somebody did.
    #[test]
    fn the_copies_of_older_versions_are_taken_over() {
        let d = Desk::new("older");
        let id = "google-chrome.desktop";
        d.install(id, "google-chrome-stable", "");
        let system = std::fs::read_to_string(d.p.system[1].join(id)).unwrap();
        // As 0.18.1 wrote them: the flag right after the first word.
        let flagged = commands(&system, |c| {
            let (program, rest) = c.split_once(' ').unwrap_or((c, ""));
            format!("env {ENV} {program} {FLAG} {rest}")
                .trim_end()
                .to_string()
        });
        // 0.19.0 and 0.20.0: before the address.
        let late = commands(&system, by_0_20);
        for old in [
            format!("{MARK}\n{flagged}"),
            format!("{MARK}\n{late}"),
            flagged.clone(),
        ] {
            d.put(&d.p.own.join(id), &old);
            assert_eq!(d.prepare().written, [id]);
            let text = d.own(id).unwrap();
            assert!(!text.contains(FLAG) && text.starts_with(MARK), "{text}");
            assert_eq!(undo(&d.p).len(), 1);
            assert_eq!(d.own(id), None, "a copy goes");
        }
        // The user had added an option in it, since the package last changed its entry.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let edited = format!("{MARK}\n{}", flagged.replace(" %U", " --incognito %U"));
        d.put(&d.p.own.join(id), &edited);
        d.prepare();
        let text = d.own(id).unwrap();
        assert!(!text.contains(FLAG) && !text.contains(MARK));
        assert!(execs(&text)[0].ends_with(" --incognito %U"), "{text}");
        // The package has changed its entry after such a copy was made: it follows.
        d.put(&d.p.own.join(id), &format!("{MARK}\n{flagged}"));
        std::thread::sleep(std::time::Duration::from_millis(1100));
        d.install(id, "google-chrome-next", "");
        d.prepare();
        assert!(execs(&d.own(id).unwrap())[0].contains("google-chrome-next"));
        // Their own launcher, which 0.18.1 broke, starts again.
        let broken =
            format!("[Desktop Entry]\nExec=env {ENV} prime-run {FLAG} google-chrome-stable %U\n");
        d.put(&d.p.own.join(id), &broken);
        d.prepare();
        assert_eq!(
            execs(&d.own(id).unwrap()),
            ["env ACCESSIBILITY_ENABLED=1 prime-run google-chrome-stable %U"]
        );
    }

    /// Google's package has a hidden entry of the name Flatpak's has: the icon of the Flatpak Chrome must
    /// not vanish, nor open the other one.
    #[test]
    fn each_browser_is_copied_from_its_own_entry() {
        let d = Desk::new("both");
        let id = "com.google.Chrome.desktop";
        d.install("google-chrome.desktop", "google-chrome-stable", "");
        d.install(id, "google-chrome-stable", "NoDisplay=true\n");
        d.prepare();
        assert!(d.own(id).unwrap().contains("NoDisplay=true"));
        // The Flatpak comes, and has the variable from there: the entry of that name is its own, without a copy.
        d.flatpak(FLATPAK);
        let done = d.prepare();
        assert_eq!(done.written, [format!("flatpak/{FLATPAK}")]);
        assert_eq!(done.removed, [id]);
        // As 0.20.0 left it: made from the package's, though the Flatpak was there.
        let alias = std::fs::read_to_string(d.p.system[1].join(id)).unwrap();
        d.put(
            &d.p.own.join(id),
            &format!("{MARK}\n{}", commands(&alias, |c| format!("env {ENV} {c}"))),
        );
        d.prepare();
        assert!(d.own(id).is_none());
        // It goes: the package's hidden entry again.
        std::fs::remove_dir_all(d.root.join("flatpak/exports")).unwrap();
        d.prepare();
        assert!(d.own(id).unwrap().contains("NoDisplay=true"));
    }

    #[test]
    fn a_link_is_left_alone() {
        let d = Desk::new("link");
        let id = "google-chrome.desktop";
        d.install(id, "google-chrome-stable", "");
        let kept = d.root.join("dotfiles");
        d.put(&kept, "[Desktop Entry]\nExec=google-chrome-stable\n");
        std::os::unix::fs::symlink(&kept, d.p.own.join(id)).unwrap();
        assert!(d.prepare().nothing());
        assert!(undo(&d.p).is_empty());
        assert!(!std::fs::read_to_string(kept).unwrap().contains(ENV));
    }

    #[test]
    fn the_browsers_command_is_its_own() {
        let d = Desk::new("exec");
        let b = |id: &str| Browser {
            id: id.into(),
            name: String::new(),
            exe: "/opt/chrome".into(),
            page: String::new(),
            extension_dir: None,
            works: true,
        };
        assert_eq!(exec(&d.p, &b("chrome")), "/opt/chrome");
        assert_eq!(
            exec(&d.p, &b("chrome-flatpak")),
            "flatpak run com.google.Chrome"
        );
        d.flatpak("com.google.Chrome");
        assert_eq!(exec(&d.p, &b("chrome")), "/opt/chrome", "not the Flatpak's");
        assert!(exec(&d.p, &b("chrome-flatpak")).contains("--file-forwarding"));
        d.install("google-chrome.desktop", "google-chrome-stable", "");
        d.prepare();
        assert!(exec(&d.p, &b("chrome")).starts_with("env ACCESSIBILITY_ENABLED=1 "));
    }
}
