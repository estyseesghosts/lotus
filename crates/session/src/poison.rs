//! Poison handling for shared mutexes.
//!
//! A thread that panics while holding a lock leaves its data possibly torn.
//! Recovering the guard would continue from that state, so every lock in this
//! crate panics instead and names the owner and field (GSG §Handling poison).

use std::sync::{Mutex, MutexGuard};

/// Lock `mutex`, panicking with `what` (the owner and field) if a thread
/// panicked while holding it.
pub(crate) fn lock<'a, T>(mutex: &'a Mutex<T>, what: &'static str) -> MutexGuard<'a, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(_) => panic!("{what} mutex poisoned: a thread panicked while holding it"),
    }
}
