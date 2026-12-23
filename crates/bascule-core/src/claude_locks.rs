//! Claude Code's own locks (docs/internals.md, « Claude Code's locks »), taken and given back as it
//! does: a folder made next to what it guards (making it fails while it is there), touched every
//! few seconds while it is held, removed after. One nobody touched for its time was left by a
//! program that died: the next one removes it and takes it.
//!
//! Claude Bascule takes them before it changes a file Claude Code changes too: neither side then
//! writes over what the other just wrote, and no token moves while Claude Code has it renewed.

use crate::store::{pause, step, Slot, Step};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// What a lock guards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Guards {
    /// The renewal of a sign-in's token, from Claude Code's request to its save.
    Renewal,
    /// The same, for the versions of Claude Code that only know this one (the newer take both).
    OldRenewal,
    /// The credentials (`.credentials.json`, or the keychain item).
    Credentials,
    /// The global config (`.claude.json`).
    Config,
}

impl Guards {
    /// How long untouched before it counts as abandoned: Claude Code's own times.
    fn abandoned_after(self) -> Duration {
        Duration::from_secs(match self {
            Guards::Renewal | Guards::OldRenewal => 60,
            Guards::Credentials => 15,
            Guards::Config => 10,
        })
    }

    fn held_for(self) -> &'static str {
        match self {
            Guards::Renewal | Guards::OldRenewal => {
                "Claude Code is renewing this account's token: try again in a moment"
            }
            Guards::Credentials => "Claude Code is saving its credentials: try again in a moment",
            Guards::Config => "Claude Code is saving .claude.json: try again in a moment",
        }
    }
}

/// Claude Code (or another of Claude Bascule's programs) holds the lock: nothing was done, and the
/// same thing can be done a moment later.
#[derive(Clone, Debug)]
pub struct Busy {
    guards: Guards,
    lock: PathBuf,
}

impl Busy {
    /// As if this lock were held: what it guards is not whole just now.
    pub fn of((lock, guards): (PathBuf, Guards)) -> Busy {
        Busy { guards, lock }
    }
}

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.guards.held_for())
    }
}

impl std::error::Error for Busy {}

/// Whether an error says that Claude Code holds a lock for a moment.
pub fn busy(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Busy>().is_some()
}

/// Whether the lock it says is held is one of this folder's.
pub fn busy_in(e: &anyhow::Error, slot: &Slot) -> bool {
    let of = |b: &Busy| {
        let locks = slot.renewal_locks().into_iter();
        locks.chain([slot.creds_lock()]).any(|(l, _)| l == b.lock)
    };
    e.downcast_ref::<Busy>().is_some_and(of)
}

/// The part of a second in the times Claude Bascule gives to the folders it makes: a folder with this
/// one was made here. Left by a program that was killed, it is taken over within seconds instead of
/// blocking every session for a minute.
const OURS: u32 = 777_123_400;
/// A lock of ours is touched every `TOUCH`; untouched for `LEFT`, its program is gone.
const TOUCH: Duration = Duration::from_secs(2);
const LEFT: Duration = Duration::from_secs(10);

fn is_ours(t: SystemTime) -> bool {
    t.duration_since(UNIX_EPOCH)
        .is_ok_and(|d| d.subsec_nanos() == OURS)
}

/// Make the folder `dir`, with our mark in its time from the first instant: made in its place and marked
/// after, it would look like one of Claude Code's when its program is killed in between. An error of
/// the kind `AlreadyExists` when there is one.
fn make(dir: &Path) -> std::io::Result<SystemTime> {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    if dir.symlink_metadata().is_ok() {
        return Err(ErrorKind::AlreadyExists.into());
    }
    let (Some(up), Some(name)) = (dir.parent(), dir.file_name()) else {
        return Err(ErrorKind::InvalidInput.into());
    };
    let aside = up.join(format!(
        ".{}.bascule.{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        COUNT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir(&aside);
    std::fs::create_dir(&aside)?;
    let marked = touch(&aside, Duration::ZERO);
    let refused = match (step(Step::Lock(dir)), marked) {
        (Err(e), _) => Some(e),
        (Ok(()), Ok(t)) => match crate::platform::rename_new(&aside, dir) {
            Ok(()) => return Ok(t),
            Err(e) => Some(e).filter(|e| e.kind() == ErrorKind::AlreadyExists),
        },
        (Ok(()), Err(_)) => None,
    };
    if !crate::store::stopped() {
        let _ = std::fs::remove_dir(&aside);
    }
    if let Some(e) = refused {
        return Err(e);
    }
    // A disk that keeps no such time or has no such rename (some network folders), a program that has
    // the folder open for an instant (Windows): made in its place, and marked after.
    std::fs::create_dir(dir)?;
    touch(dir, Duration::ZERO).or_else(|_| std::fs::metadata(dir)?.modified())
}

/// Give the folder a time of ours, now or `ago`; returns the time the disk kept.
fn touch(dir: &Path, ago: Duration) -> std::io::Result<SystemTime> {
    let now = SystemTime::now() - ago;
    let whole = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let t = UNIX_EPOCH + Duration::new(whole, OURS);
    let mut opts = std::fs::OpenOptions::new();
    #[cfg(not(windows))]
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_WRITE_ATTRIBUTES, and FILE_FLAG_BACKUP_SEMANTICS, without which no folder opens.
        opts.access_mode(0x0100).custom_flags(0x0200_0000);
    }
    opts.open(dir)?.set_modified(t)?;
    std::fs::metadata(dir)?.modified()
}

/// How long a lock that looks abandoned is watched first. After a sleep every lock looks old, and the
/// program that holds it goes on: it touches it again within its interval (five seconds for a
/// renewal, two for ours), or gives it back at once.
fn watched_for(ours: bool, guards: Guards) -> Duration {
    let d = Duration::from_millis(match guards {
        _ if ours => 3000,
        Guards::Renewal | Guards::OldRenewal => 6000,
        Guards::Credentials | Guards::Config => 1500,
    });
    // The tests wait for real; in the model of `vault::sim` no time passes.
    match () {
        #[cfg(test)]
        () if crate::store::simulated() => Duration::ZERO,
        () if cfg!(test) => d / 20,
        () => d,
    }
}

/// Which process holds Claude Code's renewal locks, as it notes it in the folder of the token
/// (`.oauth_refresh.lock.owner`; 2.1.332 to 2.1.357): its number, the computer and the view of its
/// processes that number counts in, and when it made each of the two folders.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Holder {
    pid: u32,
    proc_start: Option<String>,
    pid_domain: String,
    pid_space: String,
    lock_birthtime_ms: f64,
    legacy_lock_birthtime_ms: Option<f64>,
}

impl Holder {
    fn ended(&self) -> bool {
        #[cfg(test)]
        if crate::store::simulated() {
            return crate::store::sim::has_died(self.pid);
        }
        let here = crate::platform::pid_space().is_some_and(|(domain, space)| {
            domain.eq_ignore_ascii_case(&self.pid_domain)
                && space.eq_ignore_ascii_case(&self.pid_space)
        });
        here && crate::platform::processes_show()
            && crate::platform::process_ended(self.pid, self.proc_start.as_deref())
    }
}

/// Whether the Claude Code that made this renewal lock is known to have ended, by the rule Claude
/// Code has for it: its note is about this very folder, and about this computer, where that process
/// is no more. A session killed while it renewed its token would hold a switch up for a minute.
fn holder_ended(lock: &Path, guards: Guards) -> bool {
    let known = || -> Option<bool> {
        let (folder, old) = match guards {
            Guards::Renewal => (lock.parent()?.to_path_buf(), false),
            // Next to the folder: `<folder>.lock`.
            Guards::OldRenewal => (lock.with_extension(""), true),
            Guards::Credentials | Guards::Config => return None,
        };
        let note = std::fs::read(folder.join(".oauth_refresh.lock.owner")).ok()?;
        let holder: Holder = serde_json::from_slice(&note).ok()?;
        let noted = if old {
            holder.legacy_lock_birthtime_ms?
        } else {
            holder.lock_birthtime_ms
        };
        let made = std::fs::metadata(lock).ok()?.created().ok()?;
        let made = made.duration_since(UNIX_EPOCH).ok()?.as_secs_f64() * 1000.0;
        // As JavaScript rounds it.
        Some((made - noted).abs() < 0.01 && holder.ended())
    };
    known().unwrap_or(false)
}

/// It has not moved for that long, as Claude Code asks too: a live holder touches it every five seconds,
/// whatever is thought of its process. And a new holder writes its note just after it made the folder:
/// until then the note is that of the one before, whose folder can say that it was made at the same time
/// (half a millisecond apart on Windows' disks, more where times are coarser).
const STILL: Duration = Duration::from_millis(7500);

/// Whether the program that made the folder is gone: it is known to have ended; or it did not touch
/// it for its time, and the folder does not move while it is looked at. The computer's clock can be
/// set back, which makes an old folder look new: one that has not moved for as long while it was
/// looked at counts too. Returns the time the folder had then, None when its program may be at work.
fn abandoned(dir: &Path, guards: Guards) -> std::io::Result<Option<SystemTime>> {
    static SEEN: Mutex<Option<HashMap<PathBuf, (SystemTime, Instant)>>> = Mutex::new(None);
    let t = std::fs::metadata(dir)?.modified()?;
    let ours = is_ours(t);
    let untouched_for = |d: Duration| {
        let age = crate::store::now().duration_since(t);
        age.is_ok_and(|age| age > d)
    };
    if !ours && untouched_for(STILL) && holder_ended(dir, guards) {
        return Ok(Some(t));
    }
    let limit = if ours {
        LEFT.min(guards.abandoned_after())
    } else {
        guards.abandoned_after()
    };
    let old = untouched_for(limit);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let seen = seen.get_or_insert_with(HashMap::new);
    let watched = match seen.get(dir) {
        // No time passes in the model.
        #[cfg(test)]
        Some((then, _)) if *then == t && crate::store::simulated() => Duration::ZERO,
        Some((then, since)) if *then == t => since.elapsed(),
        _ => {
            seen.retain(|_, (_, since)| since.elapsed() < Duration::from_secs(3600));
            seen.insert(dir.to_path_buf(), (t, Instant::now()));
            Duration::ZERO
        }
    };
    let gone = watched > limit || (old && watched >= watched_for(ours, guards));
    Ok(gone.then_some(t))
}

/// Remove an abandoned lock, or give ours back, unless another program took it over since: it has
/// another time then.
fn remove(dir: &Path, known: SystemTime) {
    let time = std::fs::metadata(dir).and_then(|m| m.modified());
    if !time.is_ok_and(|t| t == known) {
        return;
    }
    let mut waited = Duration::ZERO;
    while let Err(e) = std::fs::remove_dir(dir) {
        // Open for an instant in another program (an index, an antivirus): as `store::replace`.
        let open = cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32 | 33));
        if !open || waited > Duration::from_secs(2) {
            break;
        }
        waited += pause(Duration::from_millis(50));
    }
    // Somebody put a file in it (a sync tool, a file manager): it would count as held for ever. Set
    // aside, as Claude Code does since 2.1.354.
    if dir.is_dir() {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let mut aside = dir.as_os_str().to_os_string();
        aside.push(format!(".set-aside-{}", now.map_or(0, |d| d.as_millis())));
        let _ = std::fs::rename(dir, aside);
    }
}

/// One try. None: another program holds it.
fn try_one(dir: &Path, guards: Guards) -> Result<Option<SystemTime>> {
    for first in [true, false] {
        step(Step::Lock(dir))?;
        match make(dir) {
            Ok(t) => return Ok(Some(t)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            // Windows, while the folder is being removed.
            Err(e) if cfg!(windows) && e.kind() == ErrorKind::PermissionDenied => return Ok(None),
            Err(e) if e.kind() == ErrorKind::NotFound && first => {
                if let Some(up) = dir.parent() {
                    crate::store::private_dir(up)?;
                }
                continue;
            }
            Err(e) => return Err(e).context("take Claude Code's lock"),
        }
        if !first {
            break;
        }
        match abandoned(dir, guards) {
            Ok(None) => return Ok(None),
            Ok(Some(t)) => {
                step(Step::Unlock(dir))?;
                remove(dir, t);
            }
            // Given back since.
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e).context("look at Claude Code's lock"),
        }
    }
    Ok(None)
}

struct Folder {
    dir: PathBuf,
    /// The time it was last given here: another one means that another program took it.
    time: SystemTime,
}

#[derive(Default)]
struct Folders {
    held: Vec<Folder>,
    lost: bool,
}

impl Folders {
    /// Whether every folder is still the one made here; touched again when `touching`.
    fn look(&mut self, touching: bool) -> bool {
        for f in &mut self.held {
            let same = std::fs::metadata(&f.dir)
                .and_then(|m| m.modified())
                .is_ok_and(|t| t == f.time);
            if !same {
                self.lost = true;
            } else if touching {
                match touch(&f.dir, Duration::ZERO) {
                    Ok(t) => f.time = t,
                    Err(e) if e.kind() == ErrorKind::NotFound => self.lost = true,
                    Err(_) => {}
                }
            }
        }
        !self.lost
    }
}

/// Locks held until dropped, touched meanwhile.
pub struct Held {
    folders: Arc<Mutex<Folders>>,
    _touching: Option<Sender<()>>,
}

impl Held {
    /// Take all of these, or none: `Busy` when one stays held for `wait`. Give them in Claude Code's
    /// order (renewal, old renewal, credentials).
    pub fn take(wanted: &[(PathBuf, Guards)], wait: Duration) -> Result<Held> {
        let mut waited = Duration::ZERO;
        loop {
            let held = Held {
                folders: Default::default(),
                _touching: None,
            };
            let mut other = None;
            for (dir, guards) in wanted {
                match try_one(dir, *guards) {
                    Ok(Some(time)) => {
                        let dir = dir.clone();
                        held.lock().held.push(Folder { dir, time });
                    }
                    Ok(None) => {
                        other = Some(Busy::of((dir.clone(), *guards)));
                        break;
                    }
                    // Claude Code goes on without this one as well when it cannot be made (it stands
                    // next to the folder, not in it).
                    Err(_) if *guards == Guards::OldRenewal && !crate::store::stopped() => {}
                    Err(e) => return Err(e),
                }
            }
            let Some(busy) = other else {
                return Ok(held.kept_touched());
            };
            // Given back while waiting: Claude Code may want one of them to finish.
            drop(held);
            if waited >= wait {
                bail!(busy);
            }
            waited += pause(Duration::from_millis(40));
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Folders> {
        self.folders.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn kept_touched(mut self) -> Held {
        #[cfg(test)]
        if crate::store::simulated() {
            return self;
        }
        let (tx, rx) = channel::<()>();
        let folders = self.folders.clone();
        std::thread::spawn(move || {
            while matches!(rx.recv_timeout(TOUCH), Err(RecvTimeoutError::Timeout)) {
                let mut f = folders.lock().unwrap_or_else(|e| e.into_inner());
                if !f.look(true) {
                    return;
                }
            }
        });
        self._touching = Some(tx);
        self
    }

    /// An error when a lock was taken over meanwhile (this program did not run for a while, a
    /// computer put to sleep): what was read under it may no longer be true.
    pub fn check(&self) -> Result<()> {
        if !self.lock().look(false) {
            bail!("Claude Code's lock was lost while it was held here: nothing more is written");
        }
        Ok(())
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut f = self.lock();
        while let Some(one) = f.held.pop() {
            if step(Step::Unlock(&one.dir)).is_err() {
                return;
            }
            remove(&one.dir, one.time);
        }
    }
}

/// Whether another program holds the lock now (and is alive): it is only looked at.
pub fn is_held(dir: &Path, guards: Guards) -> bool {
    abandoned(dir, guards).is_ok_and(|gone| gone.is_none())
}

/// Remove a lock one of Claude Bascule's programs left when it was killed. Returns false while it
/// cannot be told yet (too recent: it may be at work).
pub fn free_left(dir: &Path) -> bool {
    let Ok(t) = std::fs::metadata(dir).and_then(|m| m.modified()) else {
        return true;
    };
    if !is_ours(t) {
        return true;
    }
    match abandoned(dir, Guards::Renewal) {
        Ok(None) => return false,
        Ok(Some(t)) => remove(dir, t),
        Err(_) => {}
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bascule-locks-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    const SOON: Duration = Duration::from_millis(500);

    #[test]
    fn a_lock_is_one_programs_at_a_time_and_given_back() {
        let d = tmp("one");
        let wanted = [
            (d.join(".oauth_refresh.lock"), Guards::Renewal),
            (d.join(".storage-write.lock"), Guards::Credentials),
        ];
        let held = Held::take(&wanted, SOON).unwrap();
        assert!(is_held(&wanted[0].0, Guards::Renewal));
        held.check().unwrap();
        let e = Held::take(&wanted[1..], SOON).err().unwrap();
        assert!(busy(&e), "{e:#}");
        // Claude Code's own library sees a folder touched a moment ago: held.
        let age = |p: &Path| {
            SystemTime::now()
                .duration_since(std::fs::metadata(p).unwrap().modified().unwrap())
                .unwrap_or_default()
        };
        assert!(age(&wanted[1].0) < Guards::Credentials.abandoned_after() / 2);
        drop(held);
        assert!(wanted.iter().all(|(p, _)| !p.exists()));
        // Nothing half taken stays behind when one of them is busy.
        std::fs::create_dir(&wanted[1].0).unwrap();
        assert!(busy(&Held::take(&wanted, SOON).err().unwrap()));
        assert!(!wanted[0].0.exists());
        std::fs::remove_dir_all(d).unwrap();
    }

    fn set(dir: &Path, t: SystemTime) {
        let mut opts = std::fs::OpenOptions::new();
        #[cfg(not(windows))]
        opts.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            opts.access_mode(0x0100).custom_flags(0x0200_0000);
        }
        opts.open(dir).unwrap().set_modified(t).unwrap();
    }

    /// Give the folder a time `ago`, as a program that stopped touching it leaves it.
    fn age(dir: &Path, ago: u64, ours: bool) {
        if ours {
            touch(dir, Duration::from_secs(ago)).unwrap();
        } else {
            let t = SystemTime::now() - Duration::from_secs(ago);
            let ms = t.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
            set(dir, UNIX_EPOCH + Duration::from_millis(ms));
        }
    }

    #[test]
    fn an_abandoned_lock_is_taken_over_by_claude_codes_rule() {
        let d = tmp("left");
        for (name, guards, alive, dead) in [
            (".oauth_refresh.lock", Guards::Renewal, 50, 61),
            (".storage-write.lock", Guards::Credentials, 8, 16),
            (".claude.json.lock", Guards::Config, 4, 11),
        ] {
            let lock = d.join(name);
            std::fs::create_dir(&lock).unwrap();
            age(&lock, alive, false);
            let wanted = [(lock.clone(), guards)];
            assert!(busy(&Held::take(&wanted, SOON).err().unwrap()), "{name}");
            age(&lock, dead, false);
            drop(Held::take(&wanted, SOON).unwrap());
            assert!(!lock.exists());
        }
        // One of ours is known by its time, and taken back much sooner.
        let lock = d.join(".oauth_refresh.lock");
        std::fs::create_dir(&lock).unwrap();
        age(&lock, 3, true);
        assert!(!free_left(&lock), "its program may be at work");
        assert!(lock.exists());
        age(&lock, 11, true);
        assert!(!free_left(&lock), "watched first");
        std::thread::sleep(SOON);
        assert!(free_left(&lock));
        assert!(!lock.exists());
        // Claude Code's is never removed that way.
        std::fs::create_dir(&lock).unwrap();
        age(&lock, 11, false);
        assert!(free_left(&lock));
        assert!(lock.exists());
        std::fs::remove_dir_all(d).unwrap();
    }

    /// The computer wakes up: this lock looks old, and its holder touches it at its next interval. It is
    /// looked at for a while first, so it stays its holder's.
    fn wakes_up(lock: &Path) {
        let wanted = [(lock.to_path_buf(), Guards::Renewal)];
        assert!(busy(&Held::take(&wanted, Duration::ZERO).err().unwrap()));
        age(lock, 0, false);
        assert!(busy(&Held::take(&wanted, SOON).err().unwrap()));
        assert!(lock.exists());
    }

    /// Every lock of a Claude Code but its first has the time `mkdir` gave it, until it touches it. It
    /// is not one of ours for all that: its holder has its full minute.
    #[test]
    fn a_lock_nobody_touched_yet_is_claude_codes_as_long_as_the_others() {
        let d = tmp("untouched");
        let lock = d.join(".oauth_refresh.lock");
        let made = |ago: u64| {
            let _ = std::fs::remove_dir(&lock);
            std::fs::create_dir(&lock).unwrap();
            age(&lock, ago, false);
            let t = std::fs::metadata(&lock).unwrap().modified().unwrap();
            set(&lock, t + Duration::from_nanos(123_500));
        };
        let wanted = [(lock.clone(), Guards::Renewal)];
        made(14);
        assert!(busy(&Held::take(&wanted, SOON).err().unwrap()));
        assert!(free_left(&lock) && lock.exists(), "at the service's start");
        made(7200);
        wakes_up(&lock);
        // Ours has our mark whenever it is looked at, and nothing else is left next to it.
        std::fs::remove_dir(&lock).unwrap();
        let ours = make(&lock).unwrap();
        assert!(is_ours(ours) && ours == std::fs::metadata(&lock).unwrap().modified().unwrap());
        assert_eq!(make(&lock).unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_renewal_lock_goes_with_the_session_that_noted_it_holds_it() {
        let d = tmp("dead");
        let folder = d.join("claude.home");
        let locks = [
            (folder.join(".oauth_refresh.lock"), Guards::Renewal),
            (d.join("claude.home.lock"), Guards::OldRenewal),
        ];
        let mut c = std::process::Command::new(if cfg!(windows) { "ping" } else { "sleep" });
        c.args(if cfg!(windows) {
            &["-n", "60", "127.0.0.1"][..]
        } else {
            &["60"]
        });
        let mut session = crate::platform::detach(&mut c).spawn().unwrap();
        let number = session.id();
        let made = |lock: &Path| {
            let t = std::fs::metadata(lock).unwrap().created().unwrap();
            t.duration_since(UNIX_EPOCH).unwrap().as_secs_f64() * 1000.0
        };
        // What Claude Code does, then notes: the names it gives this computer are its own.
        let (domain, space) = crate::platform::pid_space().unwrap();
        let takes = |ago: u64| {
            for (l, _) in &locks {
                std::fs::create_dir_all(l).unwrap();
                age(l, ago, false);
            }
        };
        let notes = |space: &str| {
            let note = serde_json::json!({"pid": number, "pidDomain": domain, "pidSpace": space,
                "lockBirthtimeMs": made(&locks[0].0), "legacyLockBirthtimeMs": made(&locks[1].0), "parentPid": 1});
            std::fs::write(folder.join(".oauth_refresh.lock.owner"), note.to_string()).unwrap();
        };
        let taken = || Held::take(&locks, Duration::ZERO).map(drop).is_ok();
        takes(8);
        notes(&space);
        assert!(!taken(), "it runs");
        notes("elsewhere");
        session.kill().unwrap();
        session.wait().unwrap();
        assert!(
            !taken(),
            "a process of another computer cannot be seen here"
        );
        notes(&space);
        let seen = crate::platform::processes_show();
        assert_eq!(is_held(&locks[0].0, Guards::Renewal), !seen);
        // Taken by another one a moment ago, the note is still that of the one before; and a live holder
        // touches it every five seconds, whatever is thought of its process.
        for ago in [0, 6] {
            takes(ago);
            assert!(!taken(), "{ago} s");
        }
        takes(8);
        assert_eq!(taken(), seen);
        // Another session took it since, and has not noted it yet.
        for (l, _) in &locks {
            let _ = std::fs::remove_dir(l);
        }
        std::thread::sleep(Duration::from_millis(5));
        takes(0);
        assert!(!taken());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_lock_that_looks_old_after_a_sleep_is_its_holders_as_long_as_it_moves() {
        let d = tmp("sleep");
        let lock = d.join(".oauth_refresh.lock");
        std::fs::create_dir(&lock).unwrap();
        age(&lock, 7200, false);
        wakes_up(&lock);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_lock_with_a_file_in_it_is_set_aside() {
        let d = tmp("filled");
        let lock = d.join(".oauth_refresh.lock");
        let wanted = [(lock.clone(), Guards::Renewal)];
        let aside = || {
            let all = std::fs::read_dir(&d).unwrap().flatten();
            let name = |e: std::fs::DirEntry| e.file_name().to_string_lossy().into_owned();
            let left = all
                .map(name)
                .filter(|n| n.contains(".lock.set-aside-"))
                .count();
            (left, lock.exists())
        };
        // Left by a Claude Code that was killed, then found by a file manager.
        std::fs::create_dir(&lock).unwrap();
        std::fs::write(lock.join(".DS_Store"), "").unwrap();
        age(&lock, 61, false);
        let held = Held::take(&wanted, SOON).unwrap();
        assert_eq!(aside(), (1, true));
        // Into ours, while it is held: a new file changes the folder's time, which is given back.
        std::fs::write(lock.join(".DS_Store"), "").unwrap();
        held.lock().held[0].time = touch(&lock, Duration::ZERO).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        drop(held);
        assert_eq!(aside(), (2, false));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_lock_taken_over_is_noticed_and_left_to_its_new_holder() {
        let d = tmp("lost");
        let lock = d.join(".storage-write.lock");
        let held = Held::take(&[(lock.clone(), Guards::Credentials)], SOON).unwrap();
        // This program slept; Claude Code found the lock untouched and took it.
        std::fs::remove_dir(&lock).unwrap();
        std::fs::create_dir(&lock).unwrap();
        assert!(held.check().is_err());
        drop(held);
        assert!(lock.exists(), "not ours any more");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_held_lock_stays_fresh() {
        let d = tmp("fresh");
        let lock = d.join(".claude.json.lock");
        let held = Held::take(&[(lock.clone(), Guards::Config)], SOON).unwrap();
        let time = || std::fs::metadata(&lock).unwrap().modified().unwrap();
        let (first, start) = (time(), Instant::now());
        while time() == first && start.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(time() > first);
        held.check().unwrap();
        std::fs::remove_dir_all(&d).unwrap();
        drop(held);
    }
}
