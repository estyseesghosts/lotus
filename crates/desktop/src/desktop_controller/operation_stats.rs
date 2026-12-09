/// Host latency of one kind of desktop worker operation.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct OperationStats {
    /// Times run.
    pub count: u64,
    /// Latest duration.
    pub last_ms: f64,
    /// Longest duration.
    pub max_ms: f64,
}
