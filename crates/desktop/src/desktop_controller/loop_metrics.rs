use super::OperationStats;
use super::PendingOperation;

/// Desktop loop cadence and per-operation latency, published to `lotus_status`.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct LoopMetrics {
    /// Supervisor loop iterations since startup.
    pub ticks: u64,
    /// Frontend metric snapshots serialized for MCP.
    pub metrics_publications: u64,
    /// Distinct session snapshots handed to the desktop.
    pub session_publications: u64,
    /// Interval between the last two loop iterations; the target is 33 ms.
    pub tick_interval_ms: f64,
    /// Worst tick interval seen.
    pub tick_interval_max_ms: f64,
    /// Preview latency.
    pub preview: OperationStats,
    /// Register read latency.
    pub registers: OperationStats,
    /// Inspection latency.
    pub inspection: OperationStats,
    /// Audio focus hand-off latency.
    pub audio_focus: OperationStats,
    /// Results discarded because the selection, panel or epoch changed meanwhile.
    pub stale_dropped: u64,
    /// Requests not started because the same operation on that session was still in flight.
    pub saturated: u64,
    /// Operations in flight now, with their age.
    pub pending: Vec<PendingOperation>,
    /// Sequence of the newest preview handed to the window.
    pub published_preview_sequence: u64,
}
