//! The app's window as other programs see it: whether one runs, opening it, bringing it forward,
//! and where it was when it last closed.
//!
//! There is one window per state folder. It holds a lock on `app.lock` until it ends, however it
//! ends: nothing else can be taken for it (a process number can, once another program has it). Who
//! wants it in front (the service, the browser's popup, a second start of the app) touches
//! `app.show`, which the window looks at every second, even while the service is away.

use crate::paths::Paths;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions, TryLockError};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

fn lock_file(paths: &Paths) -> PathBuf {
    paths.state.join("app.lock")
}

fn show_file(paths: &Paths) -> PathBuf {
    paths.state.join("app.show")
}

/// This program is the window, for as long as this lives.
pub struct Held {
    _lock: Option<File>,
    show: PathBuf,
    asked: Option<SystemTime>,
}

/// Become the window. None: another one runs, still after `patience` (one that starts itself again
/// takes a moment to end).
pub fn claim(paths: &Paths, patience: Duration) -> Option<Held> {
    let _ = crate::store::private_dir(&paths.state);
    let show = show_file(paths);
    let held = |lock| {
        Some(Held {
            _lock: lock,
            asked: touched(&show),
            show: show.clone(),
        })
    };
    let open = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock_file(paths));
    // Without the file (a full disk) there is a window all the same.
    let Ok(file) = open else { return held(None) };
    // Who asks whether a window runs holds the lock for an instant.
    let until = Instant::now() + patience;
    loop {
        match file.try_lock() {
            Ok(()) => return held(Some(file)),
            Err(TryLockError::WouldBlock) if Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(TryLockError::WouldBlock) => return None,
            Err(TryLockError::Error(_)) => return held(None),
        }
    }
}

impl Held {
    /// Whether somebody asked for the window since the last look.
    pub fn asked_forward(&mut self) -> bool {
        let now = touched(&self.show);
        let asked = now.is_some() && now != self.asked;
        self.asked = now;
        asked
    }
}

fn touched(file: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(file).and_then(|m| m.modified()).ok()
}

/// Whether the window runs.
pub fn running(paths: &Paths) -> bool {
    let Ok(file) = File::open(lock_file(paths)) else {
        return false;
    };
    matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock))
}

/// Ask the window that runs to come forward.
pub fn ask_forward(paths: &Paths) {
    let now = chrono::Utc::now().timestamp_millis().to_string();
    let _ = std::fs::write(show_file(paths), now);
}

/// Open the window, or bring the one that runs forward. Whether either was possible.
pub fn open(paths: &Paths) -> bool {
    if running(paths) {
        ask_forward(paths);
        return true;
    }
    // The system opens the user's window: not for the folders of a test.
    let users =
        std::env::var_os("BASCULE_STATE").is_none() && paths.state == Paths::from_env().state;
    users && crate::platform::launch_app()
}

/// Where the window was and how large (`window.json`): an update, or the next day, finds it again.
/// Sizes in the page's pixels, the place in the screen's.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct Place {
    pub width: f64,
    pub height: f64,
    pub x: Option<i32>,
    pub y: Option<i32>,
    #[serde(default)]
    pub maximized: bool,
    /// For a window that an update, or itself, opens again; one opened by hand is to be seen.
    #[serde(default)]
    pub minimized: bool,
}

/// What the installer of an update opens the window with: it comes back as it was, minimised when it
/// was minimised.
pub const AFTER_UPDATE: &str = "--after-update";

/// A screen, in its own pixels: left, top, width, height.
pub type Screen = (i32, i32, u32, u32);

impl Place {
    fn file(paths: &Paths) -> PathBuf {
        paths.state.join("window.json")
    }

    pub fn save(&self, paths: &Paths) {
        if let Ok(v) = serde_json::to_value(self) {
            let _ = crate::store::atomic_write(&Self::file(paths), &v);
        }
    }

    /// The last place kept, when it is one: a file cut short or edited by hand gives none.
    pub fn load(paths: &Paths) -> Option<Place> {
        let text = std::fs::read_to_string(Self::file(paths)).ok()?;
        let p: Place = serde_json::from_str(&text).ok()?;
        let fair = |v: f64| (200.0..20_000.0).contains(&v);
        (fair(p.width) && fair(p.height)).then_some(p)
    }

    /// The same, in the middle of the first screen when none shows the window's top any more (a screen
    /// that was unplugged), and no larger than it.
    pub fn on(self, screens: &[Screen], scale: f64) -> Place {
        let seen = |x: i32, y: i32| {
            let right = x.saturating_add((self.width * scale) as i32);
            screens.iter().any(|(left, top, w, h)| {
                let (end, bottom) = (
                    left.saturating_add(*w as i32),
                    top.saturating_add(*h as i32),
                );
                x < end - 80 && right > left + 80 && (*top - 8..bottom - 40).contains(&y)
            })
        };
        match (self.x, self.y) {
            (Some(x), Some(y)) if seen(x, y) => self,
            _ => match screens.first() {
                Some((left, top, w, h)) => {
                    let (w, h) = (*w as f64, *h as f64);
                    let width = self.width.min(w / scale);
                    let height = self.height.min(h / scale);
                    Place {
                        width,
                        height,
                        x: Some(left + ((w - width * scale) / 2.0) as i32),
                        y: Some(top + ((h - height * scale) / 2.0) as i32),
                        ..self
                    }
                }
                None => Place {
                    x: None,
                    y: None,
                    ..self
                },
            },
        }
    }
}

/// What to do about a page that says nothing: it asks the service for its state several times a
/// minute, so its silence means that its process ended or hangs, with its last picture on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Silence {
    Fine,
    Reload,
    Restart,
}

/// Seconds of silence before the page is loaded again, and before the program starts again when that
/// changed nothing. Counted while the computer is awake.
pub const RELOAD_S: u32 = 90;
pub const RESTART_S: u32 = 150;

pub fn silence(seconds: u32) -> Silence {
    match seconds {
        RELOAD_S => Silence::Reload,
        RESTART_S => Silence::Restart,
        _ => Silence::Fine,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOON: Duration = Duration::from_secs(1);

    struct Tmp(Paths);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0.state);
        }
    }
    fn folder(tag: &str) -> Tmp {
        let mut p = Paths::from_env();
        p.state = std::env::temp_dir().join(format!("bascule-window-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p.state);
        std::fs::create_dir_all(&p.state).unwrap();
        Tmp(p)
    }

    #[test]
    fn one_window_and_it_comes_forward_when_asked() {
        let t = folder("one");
        assert!(!running(&t.0), "no window ever ran here");
        // The number of a program that is alive says nothing: any other may have it now.
        std::fs::write(t.0.state.join("app.pid"), std::process::id().to_string()).unwrap();
        assert!(!running(&t.0));
        let mut first = claim(&t.0, SOON).unwrap();
        assert!(running(&t.0));
        assert!(claim(&t.0, SOON).is_none(), "a second window");
        assert!(!first.asked_forward());
        assert!(open(&t.0), "brought forward");
        assert!(first.asked_forward());
        assert!(!first.asked_forward(), "asked once");
        drop(first);
        assert!(!running(&t.0));
        let mut next = claim(&t.0, SOON).unwrap();
        assert!(!next.asked_forward(), "asked to the one before");
    }

    #[test]
    fn asking_whether_it_runs_does_not_stop_it_from_starting() {
        let t = folder("ask");
        drop(claim(&t.0, SOON));
        let p = t.0.clone();
        let asks = std::thread::spawn(move || (0..2000).filter(|_| running(&p)).count());
        for _ in 0..50 {
            assert!(claim(&t.0, SOON).is_some());
        }
        asks.join().unwrap();
    }

    #[test]
    fn the_window_comes_back_where_it_was_unless_nobody_would_see_it() {
        let t = folder("place");
        assert_eq!(Place::load(&t.0), None);
        let p = Place {
            width: 900.0,
            height: 600.0,
            x: Some(2000),
            y: Some(40),
            maximized: false,
            minimized: false,
        };
        p.save(&t.0);
        assert_eq!(Place::load(&t.0), Some(p));
        let (left, right) = ((0, 0, 1920, 1080), (1920, 0, 1920, 1080));
        assert_eq!(p.on(&[left, right], 1.0), p);
        // The right screen is gone: in the middle of the left one, no larger than it.
        let away = p.on(&[left], 1.0);
        assert_eq!((away.x, away.y, away.width), (Some(510), Some(240), 900.0));
        let small = p.on(&[(0, 0, 1200, 800)], 2.0);
        assert_eq!((small.width, small.height), (600.0, 400.0));
        assert_eq!((small.x, small.y), (Some(0), Some(0)));
        assert_eq!(p.on(&[], 1.0).x, None, "the system chooses");
        // Above the screen, its bar cannot be reached; half out on the left, it can.
        let at = |x, y| Place {
            x: Some(x),
            y: Some(y),
            ..p
        };
        assert_eq!(at(100, -300).on(&[left], 1.0).x, Some(510));
        assert_eq!(at(-500, 20).on(&[left], 1.0).x, Some(-500));
        for bad in [
            "",
            "{\"width\": 900.0, \"hei",
            "{\"width\":0.0,\"height\":1e9,\"x\":null,\"y\":null}",
        ] {
            std::fs::write(t.0.state.join("window.json"), bad).unwrap();
            assert_eq!(Place::load(&t.0), None, "{bad}");
        }
    }

    #[test]
    fn a_silent_page_is_loaded_again_then_the_program_starts_again() {
        let done: Vec<_> = (0..1000)
            .map(silence)
            .filter(|s| *s != Silence::Fine)
            .collect();
        assert_eq!(done, [Silence::Reload, Silence::Restart]);
        // The page asks at least every 20 s, or every minute when the system slows its timers.
        assert_eq!(silence(60), Silence::Fine);
    }
}
