use serde::Serialize;

use crate::telemetry::Telemetry;

use super::SessionInfo;

/// One session row: identity plus latest gauges.
#[derive(Debug, Clone, Serialize)]
pub struct SessionSummary {
    /// Identity and kind of the session.
    #[serde(flatten)]
    pub info: SessionInfo,
    /// Latest gauges.
    pub telemetry: Telemetry,
}
