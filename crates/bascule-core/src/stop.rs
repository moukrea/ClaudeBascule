//! The end of the service, when the system asks for it (Unix: SIGTERM, at a restart for an update, a
//! logout, a shutdown, `systemctl stop`; or Ctrl-C) and when its own watchdog does (`alive::watch`).
//!
//! It starts nothing more, lets what must not be cut finish (`hold`: a token Claude Code is renewing,
//! a switch), and ends. With nothing of the kind under way it ends at once, within some tens of
//! milliseconds: whoever starts it again may not wait for long (launchd refuses a service that has not
//! ended yet).

use crate::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::time::Duration;

static LISTENS: AtomicBool = AtomicBool::new(false);
static ASKED: AtomicBool = AtomicBool::new(false);
static CODE: AtomicI32 = AtomicI32::new(0);
static HELD: AtomicUsize = AtomicUsize::new(0);
static WAKE: Mutex<Option<Box<dyn Fn() + Send>>> = Mutex::new(None);

/// How long what is under way may take from then on; the unit files give a little more.
pub const GRACE: Duration = Duration::from_secs(60);

/// Whether this program is the service (it called `listen`), rather than one a person runs.
pub fn listens() -> bool {
    LISTENS.load(Ordering::SeqCst)
}

/// Whether the service was asked to end: nothing new starts.
pub fn asked() -> bool {
    ASKED.load(Ordering::SeqCst)
}

/// The exit code it then ends with: 0, unless it asked itself (`ask`).
pub fn code() -> i32 {
    CODE.load(Ordering::SeqCst)
}

/// What wakes the loop, which rests for a second between two turns.
pub fn wake_with(wake: impl Fn() + Send + 'static) {
    *WAKE.lock().unwrap() = Some(Box::new(wake));
}

fn wake() {
    if let Some(wake) = WAKE.lock().unwrap().as_ref() {
        wake();
    }
}

/// The service asks itself to end, with this exit code: not 0, so that it is started again.
pub fn ask(code: i32) {
    CODE.store(code, Ordering::SeqCst);
    ASKED.store(true, Ordering::SeqCst);
    wake();
}

/// Something that must not be cut halfway, for as long as this lives.
pub struct Hold(());

pub fn hold() -> Hold {
    HELD.fetch_add(1, Ordering::SeqCst);
    Hold(())
}

impl Drop for Hold {
    fn drop(&mut self) {
        HELD.fetch_sub(1, Ordering::SeqCst);
    }
}

pub fn held() -> bool {
    HELD.load(Ordering::SeqCst) > 0
}

/// From now on SIGTERM and SIGINT ask (`asked`) instead of ending the process at once; Ctrl-C twice
/// still does.
#[cfg(unix)]
pub fn listen() {
    LISTENS.store(true, Ordering::SeqCst);
    use std::io::Read;
    use std::os::fd::IntoRawFd;
    static PIPE: AtomicI32 = AtomicI32::new(-1);
    extern "C" fn heard(signal: libc::c_int) {
        let again = ASKED.swap(true, Ordering::SeqCst);
        // SAFETY: `write` and `_exit` are among the few calls a signal handler may make.
        unsafe {
            if again && signal == libc::SIGINT {
                libc::_exit(130);
            }
            libc::write(PIPE.load(Ordering::SeqCst), b"x".as_ptr().cast(), 1);
        }
    }
    let Ok((mut woken, pipe)) = std::os::unix::net::UnixStream::pair() else {
        return;
    };
    let _ = pipe.set_nonblocking(true);
    PIPE.store(pipe.into_raw_fd(), Ordering::SeqCst);
    let ready = crate::alive::spawn("stop", move || {
        if woken.read_exact(&mut [0]).is_ok() {
            wake();
            // The loop ends by itself after its turn; this is for a turn that lasts.
            std::thread::sleep(GRACE + Duration::from_secs(10));
            std::process::exit(code());
        }
    });
    if ready.is_err() {
        return;
    }
    let handler = heard as extern "C" fn(libc::c_int) as libc::sighandler_t;
    // SAFETY: the handler only stores a flag and writes to a socket that stays open.
    unsafe {
        libc::signal(libc::SIGTERM, handler);
        libc::signal(libc::SIGINT, handler);
    }
}

/// Windows has no such request for a program without a window: it is ended.
#[cfg(not(unix))]
pub fn listen() {
    LISTENS.store(true, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_must_not_be_cut_is_known_until_it_is_over() {
        let (a, b) = (hold(), hold());
        assert!(held());
        drop(a);
        assert!(held());
        // However it ends.
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _b = b;
            panic!("a bug");
        }));
        assert!(r.is_err());
    }
}
