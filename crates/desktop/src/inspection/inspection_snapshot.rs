//! The retained inspector view of one target at one moment.

use std::sync::Arc;

use super::target::CpuQuery;
use super::{Inspection, Panel, SessionTarget};

#[derive(Clone, Debug)]
pub struct InspectionSnapshot {
    /// Imported traces have no worker target.
    pub target: Option<SessionTarget>,
    pub panel: Panel,
    /// Present only for background polls. Explicit results have their own request ID.
    pub offset: Option<u64>,
    pub view: Arc<Inspection>,
    pub(crate) cpu: CpuQuery,
}
