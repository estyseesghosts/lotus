/// One outstanding desktop worker operation.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PendingOperation {
    /// Operation kind.
    pub kind: &'static str,
    /// Session ID.
    pub session: String,
    /// Host milliseconds it has been pending.
    pub age_ms: f64,
}
