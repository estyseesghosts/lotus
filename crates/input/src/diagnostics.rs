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
pub struct Diagnostics {
    pub events: u64,
    pub dropped: u64,
    pub connects: u64,
    pub disconnects: u64,
    pub running: bool,
}
