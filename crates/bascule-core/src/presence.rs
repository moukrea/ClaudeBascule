//! Whether somebody is at this computer now: the time since the last key press or mouse move, and
//! whether the session is locked. A question is asked when there is somebody to answer it, and what
//! may disturb runs when there is nobody (`renew.rs`).

/// What the system says of the person.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Presence {
    /// Milliseconds since the last input; None when the system does not say.
    pub idle_ms: Option<i64>,
    pub locked: bool,
}

/// Nobody is there after this long without a key press or a mouse move.
const QUIET_MS: i64 = 5 * 60_000;

impl Presence {
    /// What the system does not say counts as somebody.
    pub fn here(self) -> bool {
        !self.locked && self.idle_ms.is_none_or(|i| i < QUIET_MS)
    }
}

/// Whether somebody is at the computer. Takes a few seconds at most.
pub fn here() -> bool {
    look().here()
}

pub fn look() -> Presence {
    #[cfg(target_os = "linux")]
    return linux::look();
    #[cfg(windows)]
    return Presence {
        idle_ms: win_idle(),
        locked: win_locked().unwrap_or(false),
    };
    #[cfg(target_os = "macos")]
    return Presence {
        idle_ms: mac_idle(),
        locked: mac_locked().unwrap_or(false),
    };
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    Presence::default()
}

/// The last whole number in a D-Bus answer, as `gdbus` (`(uint64 11662644,)`) or `busctl`
/// (`t 11662644`) prints it.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn number(text: &str) -> Option<i64> {
    text.split(|c: char| !c.is_alphanumeric())
        .rfind(|w| !w.is_empty() && w.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|w| w.parse().ok())
}

/// logind's view of a session (`loginctl show-session`, `Key=value` lines): locked, and how long idle
/// when the desktop says so there. GNOME 50 leaves `IdleHint=no` after hours without input (screen
/// blanking off): only a `yes` means something.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn logind(text: &str, now_ms: i64) -> Presence {
    let get = |k: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(k)?.strip_prefix('='))
            .unwrap_or("")
    };
    let since = get("IdleSinceHint").parse::<i64>().unwrap_or(0) / 1000;
    Presence {
        idle_ms: (get("IdleHint") == "yes" && since > 0).then_some((now_ms - since).max(0)),
        locked: get("LockedHint") == "yes",
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{logind, number, Presence};
    use std::process::Command;
    use std::time::Duration;

    /// What a command prints, None when it fails, is missing, or takes more than five seconds.
    fn answer(cmd: &mut Command) -> Option<String> {
        let out = crate::platform::output_within(cmd, Duration::from_secs(5)).ok()?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        out.status.success().then_some(text)
    }

    /// The user's graphical session, as logind knows it; None without logind or such a session.
    fn session() -> Option<Presence> {
        use std::os::unix::fs::MetadataExt;
        let uid = std::fs::metadata("/proc/self").ok()?.uid().to_string();
        let id =
            answer(Command::new("loginctl").args(["show-user", &uid, "-p", "Display", "--value"]))?;
        let id = id.trim().to_string();
        if id.is_empty() {
            return None;
        }
        let mut c = Command::new("loginctl");
        c.args(["show-session", &id]);
        for p in ["LockedHint", "IdleHint", "IdleSinceHint"] {
            c.args(["-p", p]);
        }
        Some(logind(&answer(&mut c)?, crate::observe::now_ms()))
    }

    fn call(dest: &str, path: &str, method: &str) -> Option<i64> {
        let (iface, name) = method.rsplit_once('.')?;
        answer(Command::new("gdbus").args([
            "call",
            "--session",
            "--timeout",
            "3",
            "--dest",
            dest,
            "--object-path",
            path,
            "--method",
            method,
        ]))
        .or_else(|| {
            answer(Command::new("busctl").args([
                "--user",
                "--timeout=3",
                "call",
                dest,
                path,
                iface,
                name,
            ]))
        })
        .and_then(|t| number(&t))
    }

    /// Milliseconds since the last input, from the desktop: GNOME's compositor, else the
    /// freedesktop.org screen saver (KDE answers in milliseconds; read as such everywhere, a desktop
    /// that counts in seconds is only thought to be in use for longer).
    fn idle() -> Option<i64> {
        call(
            "org.gnome.Mutter.IdleMonitor",
            "/org/gnome/Mutter/IdleMonitor/Core",
            "org.gnome.Mutter.IdleMonitor.GetIdletime",
        )
        .or_else(|| {
            call(
                "org.freedesktop.ScreenSaver",
                "/org/freedesktop/ScreenSaver",
                "org.freedesktop.ScreenSaver.GetSessionIdleTime",
            )
        })
    }

    pub fn look() -> Presence {
        let at = session().unwrap_or_default();
        Presence {
            idle_ms: idle().or(at.idle_ms),
            locked: at.locked,
        }
    }
}

#[cfg(windows)]
fn win_idle() -> Option<i64> {
    use windows::Win32::System::SystemInformation::GetTickCount;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut info = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    let (ok, now) = unsafe { (GetLastInputInfo(&mut info), GetTickCount()) };
    // Both count milliseconds since the start and wrap after 49 days.
    ok.as_bool()
        .then(|| i64::from(now.wrapping_sub(info.dwTime)))
}

/// None: Windows does not say.
#[cfg(windows)]
fn win_locked() -> Option<bool> {
    use windows::Win32::System::RemoteDesktop::*;
    let (mut buffer, mut len) = (windows::core::PWSTR::null(), 0u32);
    // SAFETY: what is given back is a `WTSINFOEXW`, checked by its size and level, and freed once.
    unsafe {
        let ask = (WTS_CURRENT_SESSION, WTSSessionInfoEx);
        WTSQuerySessionInformationW(None, ask.0, ask.1, &mut buffer, &mut len).ok()?;
        let info = buffer.0 as *const WTSINFOEXW;
        let whole = len as usize >= std::mem::size_of::<WTSINFOEXW>() && (*info).Level == 1;
        let locked = whole.then(|| (*info).Data.WTSInfoExLevel1.SessionFlags as u32);
        WTSFreeMemory(buffer.0 as *mut _);
        locked.map(|flags| flags == WTS_SESSIONSTATE_LOCK)
    }
}

/// None: no session of the desktop's, or it does not say, which is so while it is not locked.
#[cfg(target_os = "macos")]
fn mac_locked() -> Option<bool> {
    use core_foundation::base::{CFType, TCFType};
    use core_foundation::boolean::CFBoolean;
    use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
    use core_foundation::number::CFNumber;
    use core_foundation::string::CFString;
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGSessionCopyCurrentDictionary() -> CFDictionaryRef;
    }
    // SAFETY: a dictionary of ours to release, or none.
    let of: CFDictionary<CFString, CFType> = unsafe {
        let of = CGSessionCopyCurrentDictionary();
        (!of.is_null()).then(|| CFDictionary::wrap_under_create_rule(of))?
    };
    let v = of.find(CFString::from_static_string("CGSSessionScreenIsLocked"))?;
    let number = || v.downcast::<CFNumber>()?.to_i32().map(|n| n != 0);
    v.downcast::<CFBoolean>().map(bool::from).or_else(number)
}

#[cfg(target_os = "macos")]
fn mac_idle() -> Option<i64> {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventSourceSecondsSinceLastEventType(state: i32, event: u32) -> f64;
    }
    // The hardware's events only (what programs post does not count), of any type.
    const HID_SYSTEM_STATE: i32 = 1;
    const ANY_INPUT: u32 = u32::MAX;
    let secs = unsafe { CGEventSourceSecondsSinceLastEventType(HID_SYSTEM_STATE, ANY_INPUT) };
    (secs.is_finite() && secs >= 0.0).then_some((secs * 1000.0) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_is_there() {
        let here = |idle_ms, locked| Presence { idle_ms, locked }.here();
        assert!(here(Some(0), false));
        assert!(here(Some(QUIET_MS - 1), false));
        assert!(!here(Some(QUIET_MS), false));
        assert!(!here(Some(0), true), "locked");
        assert!(here(None, false), "what is not said counts as somebody");
    }

    /// Whether the computer that runs this test is locked is not known here; that Windows says it is. macOS does while it
    /// is locked only (`tools/winmac-e2e.py` locks both).
    #[cfg(windows)]
    #[test]
    fn windows_says_whether_it_is_locked() {
        assert!(win_locked().is_some());
    }

    #[test]
    fn the_desktops_answers_are_read() {
        // GNOME Shell 50.6 (gdbus), the same through busctl, and a refusal's text.
        assert_eq!(number("(uint64 11662644,)\n"), Some(11_662_644));
        assert_eq!(number("t 11662644\n"), Some(11_662_644));
        assert_eq!(number("(uint32 0,)"), Some(0));
        assert_eq!(number(""), None);
        assert_eq!(number("(true,)"), None);
    }

    #[test]
    fn logind_says_what_it_knows() {
        // systemd 259, GNOME 50 on Wayland, three hours without input and screen blanking off.
        let p = logind("IdleHint=no\nIdleSinceHint=0\nLockedHint=no\n", 1_000_000);
        assert_eq!(p, Presence::default(), "« no » says nothing");
        let p = logind(
            "IdleHint=yes\nIdleSinceHint=400000000\nLockedHint=yes\n",
            1_000_000,
        );
        assert_eq!((p.idle_ms, p.locked), (Some(600_000), true));
        assert_eq!(logind("", 0), Presence::default());
    }
}
