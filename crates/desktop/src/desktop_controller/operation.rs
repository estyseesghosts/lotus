//! One-slot-per-kind operation claims and latency recording, shared
//! by every controller loop.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use super::{lock, LoopMetrics, Mutex};

/// The shared operation slot table and latency metrics every loop
/// claims through [`begin`] and records through [`timed`].
#[derive(Clone, Default)]
pub(super) struct OperationSlots {
    pub(super) in_flight: Arc<Mutex<BTreeMap<(&'static str, String), Instant>>>,
    pub(super) metrics: Arc<Mutex<LoopMetrics>>,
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
