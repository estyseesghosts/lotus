//! The published update model: inspection replacement and target retention.

use crate::inspection;

use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::Arc;
use super::DebugRequest;
use super::DebugStatus;
use super::GdbFeedback;
use super::InspectionSnapshot;
use super::McpLink;
use super::Panel;
use super::Preview;
use super::SessionSummary;
use super::SessionTarget;
use super::Value;
use super::WorkspaceRejection;

/// Latest published state. The window takes `previews` when they change.
#[derive(Default)]
pub struct Update {
    /// Live sessions, as the supervisor lists them.
    pub sessions: Arc<Vec<SessionSummary>>,
    /// Card IDs.
    pub cards: Arc<Vec<String>>,
    /// Approved content handles.
    pub assets: Arc<Vec<String>>,
    /// Configured session limit.
    pub max_sessions: usize,
    /// Whether clients may control sessions.
    pub control: bool,
    /// Inspector target: preview of a single view, inspector panels, audio focus. Distinct
    /// from `workspace`, which says what the window shows (lotus#67).
    pub selected: String,
    /// Session the inspector panels, registers and debug commands target: the tile asked
    /// for with [`Command::Inspect`] while it stays in a split, otherwise `selected`.
    /// Opening it never changes `selected`, audio focus or controller assignment.
    pub inspected: String,
    /// The tile session the inspector overlay was opened for; cleared by the controller
    /// once that session leaves the split, stops or the split ends (lotus#71).
    pub inspect_tile: Option<String>,
    /// What the window shows.
    pub workspace: lotus_session::workspace::Snapshot,
    /// The most recent refused workspace transaction, if the window has not
    /// restored its projection yet.
    pub workspace_rejection: Option<WorkspaceRejection>,
    /// Newest preview of each session the workspace shows, replaced whole per session.
    /// Sessions no longer shown are removed. Independent per session (lotus#65).
    pub previews: BTreeMap<String, Preview>,
    /// Registers of the inspected session at its last paused frame, with provenance.
    pub registers: Option<RegisterSnapshot>,
    /// Latest inspector reply.
    pub inspection: Option<InspectionSnapshot>,
    /// Debug requests and their status.
    pub debug_requests: Arc<VecDeque<DebugRequest>>,
    /// GDB listener state per session.
    pub gdb_status: BTreeMap<SessionTarget, lotus_gdb::Status>,
    /// Last GDB action outcome per session.
    pub gdb_feedback: BTreeMap<SessionTarget, GdbFeedback>,
    /// Last error shown in the status bar.
    pub error: String,
    /// Activation requests received over the transport (E3); the window
    /// reopens when this advances past what it last consumed.
    pub activation: u64,
    /// Worker operations of this window pending longer than one second.
    pub waiting: Vec<String>,
    /// Artifact catalogue usage against the host quota; refreshed with the catalog.
    pub artifacts: Option<lotus_session::artifacts::Usage>,
    /// MCP link state.
    pub mcp: McpLink,
    /// Commands still in flight.
    pub pending: usize,
}

/// Registers of one session at a paused frame, with the target that produced them.
#[derive(Clone)]
pub struct RegisterSnapshot {
    /// Session the registers came from.
    pub target: SessionTarget,
    /// The register values.
    pub registers: Arc<Value>,
}

impl Update {
    // Recheck under the publication lock after the live-host/generation check.
    pub(super) fn publish_inspection(&mut self, snapshot: InspectionSnapshot) -> bool {
        if !inspection::snapshot_current(&snapshot, &self.inspected, &self.sessions) {
            return false;
        }
        self.inspection = Some(snapshot);
        true
    }

    /// A target/epoch transition invalidates cached data even before another
    /// request completes. UI consumers also validate the provenance they hold.
    pub(super) fn retain_current_inspection(&mut self) {
        self.registers = self
            .registers
            .take()
            .filter(|snapshot| snapshot.target.is_current(&self.inspected, &self.sessions));
        self.inspection = self.inspection.take().filter(|snapshot| {
            inspection::snapshot_current(snapshot, &self.inspected, &self.sessions)
        });
        if self.debug_requests.iter().any(|request| {
            !matches!(request.status, DebugStatus::Expired)
                && request.target.resolve(&self.sessions).is_none()
        }) {
            for request in Arc::make_mut(&mut self.debug_requests) {
                if request.target.resolve(&self.sessions).is_none() {
                    request.status = DebugStatus::Expired;
                }
            }
        }
    }

    /// Requests in submission order.
    pub fn debug_requests(&self) -> impl DoubleEndedIterator<Item = &DebugRequest> {
        self.debug_requests.iter()
    }

    /// The request that produced a panel's shown result.
    pub fn debug_result(&self, panel: Panel) -> Option<&DebugRequest> {
        if panel == Panel::Result
            && self
                .inspection
                .as_ref()
                .is_some_and(|item| item.target.is_none())
        {
            return None;
        }
        self.debug_requests().rev().find(|request| {
            request.panel == panel
                && request.target.is_current(&self.inspected, &self.sessions)
                && !matches!(request.status, DebugStatus::Expired)
        })
    }
}

/// Wake the window after a published-state change, unless hidden.
pub(super) fn wake_window(updates: &tokio::sync::watch::Sender<()>, visible: &AtomicBool) {
    if visible.load(Ordering::Acquire) {
        updates.send_replace(());
    }
}

const TICK: Duration = Duration::from_millis(33);

/// A 33 ms ticker on fixed deadlines. `sleep(TICK)` measured 46.6 ms per loop on Windows,
/// whose default timer resolution rounds each sleep up; deadlines keep the average period.
/// A late tick is skipped rather than replayed in a burst.
pub(super) fn tick() -> tokio::time::Interval {
    let mut ticker = tokio::time::interval(TICK);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticker
}
