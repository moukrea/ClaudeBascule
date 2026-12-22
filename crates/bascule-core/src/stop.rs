//! The end of the service when the system asks for it (Unix: SIGTERM, at a restart for an update, a
//! logout, a shutdown, `systemctl stop`). It starts nothing more, lets a `claude` that may be renewing
//! a token finish, and ends with code 0.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

static ASKED: AtomicBool = AtomicBool::new(false);

/// How long what is under way may take from then on; the unit files give a little more.
pub const GRACE: Duration = Duration::from_secs(60);

/// Whether the service was asked to end: nothing new starts.
pub fn asked() -> bool {
    ASKED.load(Ordering::SeqCst)
}

/// From now on SIGTERM asks (`asked`) instead of ending the process at once.
#[cfg(unix)]
pub fn listen() {
    use std::io::Read;
    use std::os::fd::IntoRawFd;
    use std::sync::atomic::AtomicI32;
    static WAKE: AtomicI32 = AtomicI32::new(-1);
    extern "C" fn on_term(_: libc::c_int) {
        ASKED.store(true, Ordering::SeqCst);
        // SAFETY: `write` is one of the few calls a signal handler may make.
        unsafe { libc::write(WAKE.load(Ordering::SeqCst), b"x".as_ptr().cast(), 1) };
    }
    let Ok((mut woken, wake)) = std::os::unix::net::UnixStream::pair() else {
        return;
    };
    WAKE.store(wake.into_raw_fd(), Ordering::SeqCst);
    // SAFETY: the handler only stores a flag and writes to a socket that stays open.
    unsafe {
        libc::signal(
            libc::SIGTERM,
            on_term as extern "C" fn(libc::c_int) as libc::sighandler_t,
        )
    };
    std::thread::spawn(move || {
        if woken.read_exact(&mut [0]).is_ok() {
            // The loop ends by itself after its turn; this is for a turn that lasts.
            std::thread::sleep(GRACE);
            std::process::exit(0);
        }
    });
}

/// Windows has no such request for a program without a window: it is ended.
#[cfg(not(unix))]
pub fn listen() {}
