//! Session identity, the CPU query a panel remembers and the selection the
//! inspector keeps between renders.
use lotus_session::supervisor::SessionSummary;
use serde_json::Value;

use super::Panel;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
/// A session creation and content epoch.
pub struct SessionTarget {
    /// Session ID.
    pub id: String,
    /// Creation time.
    pub created_unix_ms: u64,
    /// Content epoch.
    pub epoch: u64,
}
impl SessionTarget {
    pub(crate) fn from_summary(summary: &SessionSummary) -> Self {
        Self {
            id: summary.info.id.clone(),
            created_unix_ms: summary.info.created_unix_ms,
            epoch: summary.telemetry.epoch,
        }
    }
    /// Reject missing/replaced sessions and responses from a previous guest epoch.
    /// Availability/permission is command-specific and must also be checked.
    pub fn resolve<'a>(&self, sessions: &'a [SessionSummary]) -> Option<&'a SessionSummary> {
        sessions.iter().find(|s| {
            s.info.id == self.id
                && s.info.created_unix_ms == self.created_unix_ms
                && s.telemetry.epoch == self.epoch
        })
    }

    /// Whether the target matches the inspected session summary.
    pub fn is_current(&self, inspected: &str, sessions: &[SessionSummary]) -> bool {
        self.id == inspected && self.resolve(sessions).is_some()
    }

    /// NativeSession::finish tags worker replies with their actual epoch. Host
    /// metadata/errors may omit it; an explicit tag must match the request.
    pub fn accepts_reply(&self, value: &Value) -> bool {
        value
            .get("epoch")
            .is_none_or(|epoch| epoch.as_u64() == Some(self.epoch))
            && value.get("disassembly").is_none_or(|assembly| {
                assembly
                    .get("epoch")
                    .is_none_or(|epoch| epoch.as_u64() == Some(self.epoch))
            })
    }
}

/// An address in the CPU view and whether it is Thumb code.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CpuAddress {
    pub address: u32,
    pub thumb: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CpuQuery {
    pub core: u32,
    pub address: Option<CpuAddress>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
/// Which panel and page the inspector shows.
pub struct InspectionSelection {
    /// Selected panel.
    pub panel: Panel,
    page: Option<(SessionTarget, u64)>,
    cpu: Option<(SessionTarget, CpuQuery)>,
}

impl InspectionSelection {
    /// Selection on a panel's first page.
    pub fn first_page(panel: Panel) -> Self {
        Self {
            panel,
            page: None,
            cpu: None,
        }
    }

    /// Selection of one page offset.
    pub fn with_offset(panel: Panel, target: &SessionTarget, offset: u64) -> Self {
        Self {
            panel,
            page: (offset != 0).then(|| (target.clone(), offset)),
            cpu: None,
        }
    }

    pub(crate) fn with_cpu(mut self, target: &SessionTarget, query: CpuQuery) -> Self {
        if self.panel == Panel::Cpu && query != CpuQuery::default() {
            self.cpu = Some((target.clone(), query));
        }
        self
    }

    pub(crate) fn cpu_for(&self, target: &SessionTarget) -> CpuQuery {
        self.cpu
            .as_ref()
            .filter(|(owner, _)| owner == target)
            .map_or_else(CpuQuery::default, |(_, cpu)| *cpu)
    }

    pub(crate) fn offset_for(&self, target: &SessionTarget) -> u64 {
        self.page
            .as_ref()
            .filter(|(owner, _)| owner == target)
            .map_or(0, |(_, offset)| *offset)
    }
}
