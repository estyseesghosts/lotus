/// One outstanding desktop worker operation.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PendingOperation {
    pub kind: &'static str,
    pub session: String,
    pub age_ms: f64,
}
