//! Service counters: events delivered and dropped, connects and disconnects.

use std::sync::atomic::AtomicU64;

use serde::Serialize;

#[derive(Debug, Default)]
pub(super) struct Counters {
    pub(super) events: AtomicU64,
    /// Events not delivered because the consumer's queue was full.
    pub(super) dropped: AtomicU64,
    pub(super) connects: AtomicU64,
    pub(super) disconnects: AtomicU64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
/// A snapshot of the input service counters.
pub struct Diagnostics {
    /// Events delivered.
    pub events: u64,
    /// Events dropped because the queue was full.
    pub dropped: u64,
    /// Device connections.
    pub connects: u64,
    /// Device disconnections.
    pub disconnects: u64,
    /// Whether the input thread is running.
    pub running: bool,
}
