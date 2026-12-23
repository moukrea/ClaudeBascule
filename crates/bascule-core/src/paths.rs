//! Where Claude Bascule keeps things on a machine.
//!
//! | | Linux | macOS | Windows |
//! | --- | --- | --- | --- |
//! | state (vault, logs) | `~/.local/state/bascule` | `~/Library/Application Support/ClaudeBascule` | `%LOCALAPPDATA%\ClaudeBascule` |
//! | settings, accounts | `~/.config/bascule` | same as state | `%APPDATA%\ClaudeBascule` |

use crate::store::Slot;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Paths {
    pub home: PathBuf,
    /// Runtime state, private: vault, state.json, logs. Never in git.
    pub state: PathBuf,
    /// One `CLAUDE_CONFIG_DIR` per account.
    pub vault: PathBuf,
    /// Settings and the account list.
    pub config_dir: PathBuf,
    /// The live Claude Code identity Claude Bascule switches.
    pub main: Slot,
    /// The `CLAUDE_CONFIG_DIR` given to Claude Code's CLI (the setting `claude_config_dir`;
    /// `BASCULE_CLAUDE_DIR` in tests); None: Claude Code's own default.
    pub claude_config: Option<PathBuf>,
    /// Vault entries use files only (tests), never the macOS keychain.
    pub files_only: bool,
    /// A second service in the user's own home (a state folder of its own, `BASCULE_STATE`): it sets
    /// nothing up there (the Flatpak browsers' folders, Chrome's launchers), which the first one uses.
    pub isolated: bool,
}

pub fn home_dir() -> PathBuf {
    let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(key)
        .or_else(|| std::env::var_os("HOME"))
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// The state and config folders of this user's service, whatever `BASCULE_*` says.
///
/// Linux: a shell's `XDG_STATE_HOME` and `XDG_CONFIG_HOME` (as many dotfiles set) are not those
/// systemd starts the service with. When nothing of Claude Bascule is in the folders they name, and
/// it is in the usual ones, those are used: the sessions and the command line then meet the service.
pub fn default_folders(home: &Path) -> (PathBuf, PathBuf) {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if cfg!(windows) {
        let local = env("LOCALAPPDATA").unwrap_or_else(|| home.join("AppData").join("Local"));
        let roaming = env("APPDATA").unwrap_or_else(|| home.join("AppData").join("Roaming"));
        (local.join("ClaudeBascule"), roaming.join("ClaudeBascule"))
    } else if cfg!(target_os = "macos") {
        let d = home
            .join("Library")
            .join("Application Support")
            .join("ClaudeBascule");
        (d.clone(), d)
    } else {
        let usual = (
            home.join(".local").join("state").join("bascule"),
            home.join(".config").join("bascule"),
        );
        let named = (
            env("XDG_STATE_HOME").map_or(usual.0.clone(), |d| d.join("bascule")),
            env("XDG_CONFIG_HOME").map_or(usual.1.clone(), |d| d.join("bascule")),
        );
        used_folders(named, usual, |f| f.exists())
    }
}

/// The folders the variables name, unless only the usual ones hold an account list or a service.
fn used_folders(
    named: (PathBuf, PathBuf),
    usual: (PathBuf, PathBuf),
    exists: impl Fn(&Path) -> bool,
) -> (PathBuf, PathBuf) {
    // A shell may move one of the two only: what is in a folder both pairs share says nothing of either.
    let (states, configs) = (named.0 != usual.0, named.1 != usual.1);
    let used = |(state, config): &(PathBuf, PathBuf)| {
        let service = || {
            ["service.lock", "bascule.sock"]
                .iter()
                .any(|f| exists(&state.join(f)))
        };
        (configs && exists(&config.join("accounts.toml"))) || (states && service())
    };
    if named != usual && !used(&named) && used(&usual) {
        usual
    } else {
        named
    }
}

/// Whether `home` is the home folder the system knows for this user, and not one `HOME` was given for a
/// test.
fn is_the_users_home(home: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let mut buf = vec![0; 16 << 10];
        let mut found = std::ptr::null_mut();
        // SAFETY: a plain struct of C, filled by the call below or left as it is.
        let mut record: libc::passwd = unsafe { std::mem::zeroed() };
        // SAFETY: every pointer is to a value of this function, `buf` with its own length; what
        // `found` leads to is in them, and read before they go.
        let known = unsafe {
            let uid = libc::getuid();
            let r = libc::getpwuid_r(uid, &mut record, buf.as_mut_ptr(), buf.len(), &mut found);
            (r == 0 && !found.is_null() && !record.pw_dir.is_null()).then(|| {
                let dir = std::ffi::CStr::from_ptr(record.pw_dir);
                PathBuf::from(std::ffi::OsStr::from_bytes(dir.to_bytes()))
            })
        };
        let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        // Unknown to the system: taken as the user's, where nothing is set up.
        known.is_none_or(|k| real(&k) == real(home))
    }
    #[cfg(not(unix))]
    {
        let _ = home;
        true
    }
}

impl Paths {
    /// Defaults, with test overrides: `BASCULE_STATE`, `BASCULE_VAULT`, `BASCULE_CONFIG`, `BASCULE_CLAUDE_DIR`
    /// (a `CLAUDE_CONFIG_DIR`-style directory used instead of `~/.claude`, files only).
    pub fn from_env() -> Self {
        let home = home_dir();
        let env = |k: &str| {
            std::env::var_os(k)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let (state_default, config_default) = default_folders(&home);
        let state = env("BASCULE_STATE").unwrap_or(state_default);
        let config_dir = env("BASCULE_CONFIG").unwrap_or(config_default);
        let test = env("BASCULE_CLAUDE_DIR");
        let main = match &test {
            Some(dir) => Slot::config_dir(dir).files_only(),
            None => Slot::main(&home),
        };
        let paths = Paths {
            vault: env("BASCULE_VAULT").unwrap_or_else(|| state.join("accounts")),
            claude_config: test,
            isolated: env("BASCULE_STATE").is_some() && is_the_users_home(&home),
            home,
            state,
            config_dir,
            main,
            files_only: false,
        };
        // As the service has it: a settings file that cannot be read changes nothing.
        let settings = crate::kept::settings(&paths, None).value;
        paths.with_claude_in(&settings.claude_config_dir)
    }

    /// For the Claude Code whose files are in this folder (the setting `claude_config_dir`): an absolute
    /// one, or one of the home (`~/…`); any other text means its default one, and so does a folder of
    /// Claude Bascule's own. A test has its own.
    pub fn with_claude_in(mut self, folder: &str) -> Self {
        if std::env::var_os("BASCULE_CLAUDE_DIR").is_some_and(|v| !v.is_empty()) {
            return self;
        }
        let dir = match folder.trim().strip_prefix("~/") {
            Some(rest) => self.home.join(rest),
            None => PathBuf::from(folder.trim()),
        };
        self.claude_config = Some(dir).filter(|d| d.is_absolute() && !self.owns(d));
        let main = match &self.claude_config {
            Some(dir) => Slot::config_dir(dir),
            None => Slot::main(&self.home),
        };
        self.main = main.with_its_config();
        self
    }

    /// Whether this folder is one of Claude Bascule's own. Each account's is laid out like Claude Code's:
    /// taken for its place, the only copy of a sign-in would be a second one.
    fn owns(&self, dir: &Path) -> bool {
        let dir = real(dir);
        [&self.state, &self.vault]
            .iter()
            .any(|own| dir.starts_with(real(own)))
    }

    /// Have this `claude` work in the folder Claude Bascule switches, whatever the environment says.
    pub fn tell_claude(&self, c: &mut std::process::Command) {
        match &self.claude_config {
            Some(dir) => c.env("CLAUDE_CONFIG_DIR", dir),
            None => c.env_remove("CLAUDE_CONFIG_DIR"),
        };
    }

    pub fn account_slot(&self, name: &str) -> Slot {
        let mut slot = Slot::config_dir(self.vault.join(name));
        slot.ours = true;
        if self.files_only {
            slot.files_only()
        } else {
            slot
        }
    }

    /// Where a sign-in of the account runs (`login.rs`): a folder of its own, so that what the
    /// account has stays untouched until the new sign-in is known to work.
    pub fn signin_slot(&self, name: &str) -> Slot {
        self.account_slot(&format!(".signin-{name}"))
    }

    pub fn settings_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    pub fn accounts_file(&self) -> PathBuf {
        self.config_dir.join("accounts.toml")
    }

    pub fn state_file(&self) -> PathBuf {
        self.state.join("state.json")
    }

    pub fn log_file(&self) -> PathBuf {
        self.state.join("events.jsonl")
    }

    pub fn snapshot_file(&self) -> PathBuf {
        self.state.join("snapshot.json")
    }
}

/// This folder, links followed as far as it exists.
fn real(dir: &Path) -> PathBuf {
    let whole = |up: &Path| {
        let there = std::fs::canonicalize(up).ok()?;
        Some(there.join(dir.strip_prefix(up).ok()?))
    };
    dir.ancestors()
        .find_map(whole)
        .unwrap_or_else(|| dir.to_path_buf())
}

/// Where the Claude Code of a terminal keeps its files, next to the one Claude Bascule switches.
#[derive(Clone, Debug, PartialEq)]
pub enum Here {
    Same,
    /// It is this folder: nothing was ever chosen, and nobody was ever signed in where Claude Bascule
    /// looks (signed out for a moment, it is not another one), or the sign-in is the same.
    Take(PathBuf),
    /// Another one, whose account is named in this file: a switch does not reach its sessions.
    Other(PathBuf),
}

impl Paths {
    /// Compare with the folder this terminal gives its Claude Code (`var`: its `CLAUDE_CONFIG_DIR`).
    pub fn here(&self, var: Option<PathBuf>) -> Here {
        let mut there = match &var {
            Some(dir) if dir.is_absolute() && !self.owns(dir) => Slot::config_dir(dir),
            // From the folder the terminal happens to be in; or an account's, looked at by hand.
            Some(_) => return Here::Same,
            None => Slot::main(&self.home),
        };
        there = there.with_its_config();
        if self.files_only {
            there = there.files_only();
        }
        // The default folder, named by the variable, has another config; on macOS, another item of the
        // keychain too.
        let sign_in = |s: &Slot| (real(&s.creds), s.keychain.clone());
        let shared = sign_in(&there) == sign_in(&self.main);
        if shared && real(&there.conf) == real(&self.main.conf) {
            return Here::Same;
        }
        // Known to be so: a keychain that is locked just now says nothing, and Windows' Credential Manager
        // hides one.
        let nobody = matches!(self.main.oauth(), Ok(None))
            && crate::credman::took(&self.main).is_none()
            && !crate::vault::was_in_place(self);
        // Used there, by a Claude Code that made its config.
        let shared = shared && there.conf.exists();
        let new = self.claude_config.is_none() && (nobody || shared);
        match (var, there.oauth()) {
            (Some(dir), _) if new && dir.to_str().is_some() => Here::Take(dir),
            // Its default folder: only where it is one that serves.
            (Some(_), _) | (None, Ok(Some(_))) => Here::Other(there.conf),
            (None, _) => Here::Same,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[cfg(unix)]
    #[test]
    fn a_home_given_for_a_test_is_not_the_users() {
        assert!(!is_the_users_home(&std::env::temp_dir()));
    }

    #[test]
    fn a_shells_own_folders_do_not_cut_it_from_the_service() {
        let at = |s: &str, c: &str| (PathBuf::from(s), PathBuf::from(c));
        let named = at("/x/state/bascule", "/x/config/bascule");
        let usual = at("/h/.local/state/bascule", "/h/.config/bascule");
        let go = |there: &[&str]| {
            used_folders(named.clone(), usual.clone(), |f| {
                there.iter().any(|t| Path::new(t) == f)
            })
        };
        // The service runs in the usual folders (systemd does not know the shell's variables).
        assert_eq!(go(&["/h/.config/bascule/accounts.toml"]), usual);
        assert_eq!(go(&["/h/.local/state/bascule/service.lock"]), usual);
        // Installed with the variables, or never installed: where they say.
        assert_eq!(go(&[]), named);
        assert_eq!(go(&["/x/config/bascule/accounts.toml"]), named);
        assert_eq!(
            go(&[
                "/x/state/bascule/bascule.sock",
                "/h/.config/bascule/accounts.toml"
            ]),
            named
        );
        // The settings' folder alone: the service is in the one both share.
        let one = (usual.0.clone(), named.1.clone());
        let go = |there: &[&str]| {
            used_folders(one.clone(), usual.clone(), |f| {
                there.iter().any(|t| Path::new(t) == f)
            })
        };
        let lock = "/h/.local/state/bascule/service.lock";
        assert_eq!(go(&[lock, "/h/.config/bascule/accounts.toml"]), usual);
        assert_eq!(go(&[lock, "/x/config/bascule/accounts.toml"]), one);
        assert_eq!(go(&[lock]), one);
        // The state's folder alone: the list is in the one both share.
        let named = (named.0, usual.1.clone());
        let go = |there: &[&str]| {
            used_folders(named.clone(), usual.clone(), |f| {
                there.iter().any(|t| Path::new(t) == f)
            })
        };
        let list = "/h/.config/bascule/accounts.toml";
        assert_eq!(go(&[list, "/h/.local/state/bascule/service.lock"]), usual);
        assert_eq!(go(&[list, "/x/state/bascule/service.lock"]), named);
        assert_eq!(go(&[list]), named);
    }

    fn home(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bascule-paths-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_folder_set_for_claude_code_is_the_one_that_counts() {
        let h = home("set");
        let mut p = Paths::from_env();
        p.home = h.clone();
        let set = |folder: &str| {
            let p = p.clone().with_claude_in(folder);
            (p.claude_config, p.main.dir)
        };
        for text in ["", "relative"] {
            assert_eq!(set(text), (None, h.join(".claude")), "{text}");
        }
        let there = h.join(".config/claude");
        assert_eq!(set("~/.config/claude"), (Some(there.clone()), there));
        // To the letter: macOS names the keychain item after this text.
        let dir = h.join("claude").display().to_string() + "/";
        assert_eq!(set(&dir).0.unwrap().as_os_str(), dir.as_str());
        std::fs::remove_dir_all(h).unwrap();
    }

    #[test]
    fn claude_codes_older_config_file_is_the_one_it_uses() {
        let h = home("older");
        let conf = |h: &Path| {
            let c = Slot::main(h).with_its_config().conf;
            c.strip_prefix(h).unwrap().to_path_buf()
        };
        std::fs::create_dir_all(h.join(".claude")).unwrap();
        assert_eq!(conf(&h), Path::new(".claude.json"));
        std::fs::write(h.join(".claude/.config.json"), "").unwrap();
        assert_eq!(conf(&h), Path::new(".claude/.config.json"), "the only one");
        std::fs::write(h.join(".claude.json"), "{}").unwrap();
        assert_eq!(conf(&h), Path::new(".claude.json"), "the other is empty");
        std::fs::write(h.join(".claude/.config.json"), "{}").unwrap();
        assert_eq!(conf(&h), Path::new(".claude/.config.json"));
        std::fs::remove_dir_all(h).unwrap();
    }

    #[test]
    fn a_terminals_claude_code_is_compared_with_the_one_that_is_switched() {
        let h = home("here");
        let mut p = Paths::from_env();
        p.home = h.clone();
        p.files_only = true;
        p.claude_config = None;
        p.main = Slot::main(&h).files_only();
        let mine = h.join("mine");
        let sign_in = |s: &Slot| {
            let o = json!({"accessToken": "a", "refreshToken": "r"});
            s.set_oauth(Some(&o)).unwrap();
        };
        for d in [h.join(".claude"), mine.clone()] {
            std::fs::create_dir_all(d).unwrap();
        }
        let other = |dir: &Path| Here::Other(dir.join(".claude.json"));
        assert_eq!(p.here(None), Here::Same);
        assert_eq!(p.here(Some("relative".into())), Here::Same);
        // An account's own folder, looked at by hand, is never taken for Claude Code's.
        (p.state, p.vault) = (h.join("state"), h.join("state/accounts"));
        let entry = p.vault.join("pro");
        assert_eq!(
            p.here(Some(entry.clone())),
            Here::Same,
            "even before it is made"
        );
        std::fs::create_dir_all(&entry).unwrap();
        assert_eq!(p.here(Some(entry.clone())), Here::Same);
        let set = p.clone().with_claude_in(&entry.display().to_string());
        assert_eq!((set.claude_config, set.main.dir), (None, h.join(".claude")));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&p.vault, h.join("link")).unwrap();
            assert_eq!(p.here(Some(h.join("link/pro"))), Here::Same);
        }
        // Nobody signed in to the default folder: this terminal says where Claude Code works.
        assert_eq!(p.here(Some(mine.clone())), Here::Take(mine.clone()));
        // On Windows, somebody may be, out of reach; not once Anthropic turned that off again.
        let hidden = crate::credman::tests::turned_on_in(&p.main, || p.here(Some(mine.clone())));
        assert_eq!(hidden, other(&mine));
        assert_eq!(p.here(Some(mine.clone())), Here::Take(mine.clone()));
        // Somebody was signed in there before: signed out for a moment, it stays the one.
        let last = json!({"refresh": "x", "ends": null, "expires": null, "who": null});
        let book = json!({"last": {"at_ms": 1, "account": "a", "sign_in": last}});
        std::fs::write(p.state.join("switch.json"), book.to_string()).unwrap();
        assert_eq!(p.here(Some(mine.clone())), other(&mine));
        std::fs::remove_file(p.state.join("switch.json")).unwrap();
        // It cannot be read just now.
        std::fs::create_dir(&p.main.creds).unwrap();
        assert_eq!(p.here(Some(mine.clone())), other(&mine));
        std::fs::remove_dir(&p.main.creds).unwrap();
        sign_in(&p.main);
        assert_eq!(p.here(Some(mine.clone())), other(&mine));
        // The default folder named by the variable: the same sign-in, and a config of its own, once a
        // Claude Code made it.
        let default = h.join(".claude");
        assert_eq!(p.here(Some(default.clone())), other(&default));
        std::fs::write(default.join(".claude.json"), "{}").unwrap();
        assert_eq!(p.here(Some(default.clone())), Here::Take(default));
        // Once chosen, it stays, and a terminal without the variable uses the default one.
        let default = p.main.clone();
        p.claude_config = Some(mine.clone());
        p.main = Slot::config_dir(&mine).files_only();
        assert_eq!(p.here(Some(mine.clone())), Here::Same);
        assert_eq!(p.here(None), other(&h));
        default.set_oauth(None).unwrap();
        assert_eq!(p.here(None), Here::Same, "nobody uses it");
        std::fs::remove_dir_all(h).unwrap();
    }
}
