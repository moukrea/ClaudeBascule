//! Locks and flags that a panic leaves usable.
//!
//! `std::sync::Mutex` refuses everybody once a thread panicked while it held it: one failure in a
//! helper would then end, one after the other, the endpoint's threads and the service's loop. What
//! these locks guard are hubs of plain values, as good after a panic as before it.

use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, MutexGuard, PoisonError, TryLockError};

/// `std::sync::Mutex`, never poisoned. `lock` cannot fail: its `Result` keeps the usual
/// `.lock().unwrap()`.
#[derive(Debug, Default)]
pub struct Mutex<T>(std::sync::Mutex<T>);

/// Another thread holds the lock (`Mutex::try_lock`).
#[derive(Debug)]
pub struct Taken;

impl<T> Mutex<T> {
    pub const fn new(v: T) -> Self {
        Mutex(std::sync::Mutex::new(v))
    }

    pub fn lock(&self) -> Result<MutexGuard<'_, T>, Infallible> {
        Ok(self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn try_lock(&self) -> Result<MutexGuard<'_, T>, Taken> {
        match self.0.try_lock() {
            Ok(g) => Ok(g),
            Err(TryLockError::Poisoned(e)) => Ok(e.into_inner()),
            Err(TryLockError::WouldBlock) => Err(Taken),
        }
    }
}

/// A flag raised while something runs, one at a time; lowered when this is dropped, however it
/// ended.
pub struct Raised(Arc<AtomicBool>);

impl Raised {
    /// None: it is raised already.
    pub fn take(flag: &Arc<AtomicBool>) -> Option<Raised> {
        (!flag.swap(true, Ordering::SeqCst)).then(|| Raised(flag.clone()))
    }
}

impl Drop for Raised {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_leaves_the_lock_and_the_flag_free() {
        let hub = Arc::new(Mutex::new(vec![1]));
        let busy = Arc::new(AtomicBool::new(false));
        let (h, b) = (hub.clone(), busy.clone());
        let ended = std::thread::spawn(move || {
            let _busy = Raised::take(&b).unwrap();
            assert!(Raised::take(&b).is_none(), "one at a time");
            let mut g = h.lock().unwrap();
            g.push(2);
            panic!("a bug");
        })
        .join();
        assert!(ended.is_err());
        assert_eq!(*hub.lock().unwrap(), [1, 2]);
        assert!(hub.try_lock().is_ok());
        let g = hub.lock().unwrap();
        assert!(hub.try_lock().is_err());
        drop(g);
        assert!(Raised::take(&busy).is_some());
        assert!(Raised::take(&busy).is_some(), "lowered when dropped");
    }
}
