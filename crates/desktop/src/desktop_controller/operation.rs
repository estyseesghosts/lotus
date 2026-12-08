//! One-slot-per-kind operation claims and latency recording, shared
//! by every controller loop.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use std::sync::MutexGuard;
use std::sync::PoisonError;
use std::time::Instant;

#[cfg(debug_assertions)]
use std::cell::RefCell;

use super::{LoopMetrics, Mutex};

/// The shared operation slot table and latency metrics every loop
/// claims through [`begin`] and records through [`timed`].
#[derive(Clone, Default)]
pub(super) struct OperationSlots {
    pub(super) in_flight: Arc<Mutex<BTreeMap<(&'static str, String), Instant>>>,
    pub(super) metrics: Arc<Mutex<LoopMetrics>>,
}

/// A [`lock`] guard. In debug builds it records the locks held per
/// thread and panics on re-entry or inverted acquisition order; the
/// order itself is documented in `desktop_controller.rs`.
pub(super) struct HeldLock<'a, T> {
    guard: MutexGuard<'a, T>,
    #[cfg(debug_assertions)]
    addr: usize,
}

impl<T> Deref for HeldLock<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.guard
    }
}

impl<T> DerefMut for HeldLock<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.guard
    }
}

#[cfg(debug_assertions)]
impl<T> Drop for HeldLock<'_, T> {
    fn drop(&mut self) {
        HELD_LOCKS.with(|held| {
            let mut held = held.borrow_mut();
            if let Some(position) = held.iter().rposition(|&addr| addr == self.addr) {
                held.remove(position);
            }
        });
    }
}

#[cfg(debug_assertions)]
thread_local! {
    static HELD_LOCKS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

#[cfg(debug_assertions)]
static LOCK_ORDER: Mutex<BTreeSet<(usize, usize)>> = Mutex::new(BTreeSet::new());

/// Lock `mutex`, recovering from poison: published state is plain data
/// replaced whole, so a poisoned lock holds no torn state worth
/// cascading. Debug builds assert the held-lock acquisition order.
pub(super) fn lock<T>(mutex: &Mutex<T>) -> HeldLock<'_, T> {
    #[cfg(debug_assertions)]
    let addr = mutex as *const Mutex<T> as usize;
    #[cfg(debug_assertions)]
    note_acquisition(addr);
    let guard = mutex.lock().unwrap_or_else(PoisonError::into_inner);
    #[cfg(debug_assertions)]
    HELD_LOCKS.with(|held| held.borrow_mut().push(addr));
    HeldLock {
        guard,
        #[cfg(debug_assertions)]
        addr,
    }
}

#[cfg(debug_assertions)]
fn note_acquisition(addr: usize) {
    HELD_LOCKS.with(|held| {
        let held = held.borrow();
        assert!(
            !held.contains(&addr),
            "controller lock re-entered; that order deadlocks"
        );
        let Ok(mut order) = LOCK_ORDER.lock() else {
            return;
        };
        for &outer in held.iter() {
            assert!(
                !order.contains(&(addr, outer)),
                "controller lock order inverted: {addr:#x} acquired before {outer:#x} elsewhere"
            );
            order.insert((outer, addr));
        }
    });
}

/// Claim the one slot for `kind` on `session`. False while an earlier
/// request of that kind on that session is still in flight (counted as
/// saturated).
pub(super) fn begin(slots: &OperationSlots, kind: &'static str, session: &str) -> bool {
    let metrics = &slots.metrics;
    let mut in_flight = lock(&slots.in_flight);
    let key = (kind, session.to_string());
    if in_flight.contains_key(&key) {
        drop(in_flight);
        lock(metrics).saturated += 1;
        return false;
    }
    in_flight.insert(key, Instant::now());
    true
}

/// Run one worker operation claimed with [`begin`], recording its host
/// latency. The slot is released when the operation completes, however
/// long the worker takes.
pub(super) async fn timed<T>(
    slots: &OperationSlots,
    kind: &'static str,
    session: &str,
    operation: impl std::future::Future<Output = T>,
) -> T {
    let started = Instant::now();
    let output = operation.await;
    lock(&slots.in_flight).remove(&(kind, session.to_string()));
    let ms = started.elapsed().as_secs_f64() * 1e3;
    let mut metrics = lock(&slots.metrics);
    let stats = match kind {
        "preview" => &mut metrics.preview,
        "registers" => &mut metrics.registers,
        "audio focus" => &mut metrics.audio_focus,
        _ => &mut metrics.inspection,
    };
    stats.count += 1;
    stats.last_ms = ms;
    stats.max_ms = stats.max_ms.max(ms);
    output
}
