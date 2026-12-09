//! Bridge between GPUI and the shared supervisor; no emulation on the UI thread.
//!
//! A background thread runs a Tokio runtime. Its main loop only drains UI
//! commands (each its own task) and publishes state every 33 ms; it never awaits
//! a worker. Previews of every session the workspace shows (one, or two when tiled,
//! lotus#65), the selected session's inspector polling and its audio focus run as
//! separate tasks whose stale results are dropped (#21), with at most one
//! request per operation and session in flight, so a stalled worker never delays
//! another session's (#45). Gauges,
//! continuous running and live input belong to each session's own tasks in the
//! supervisor; the window submits input without waiting. With [`McpMode::Stdio`] the same runtime also serves the
//! MCP tools over stdio against the same supervisor, so an agent and the person
//! at the window drive one set of sessions.
//!
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::sync::mpsc::TryRecvError;
use std::sync::Arc;
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::Duration;
use std::time::Instant;

use crate::inspection::CpuQuery;
use crate::inspection::DrawArtifact;
use crate::inspection::Inspection;
use crate::inspection::InspectionSelection;
use crate::inspection::InspectionSnapshot;
use crate::inspection::Panel;
use crate::inspection::SessionTarget;
use crate::presence::Presence;
use crate::ui_metrics::UiMetrics;
use lotus_mcp::server::Frontend;
use lotus_mcp::server::LotusServer;
use lotus_protocol::debug::DebugCommand;
use lotus_session::supervisor::debug_requires_control;
use lotus_session::supervisor::DebugCancellation;
use lotus_session::supervisor::HostConfig;
use lotus_session::supervisor::SessionKind;
use lotus_session::supervisor::SessionSummary;
use lotus_session::supervisor::Supervisor;
use lotus_session::telemetry::Actor;

use crate::input_routing::InputRouting;
use lotus_session::SessionState;
use serde_json::Value;

pub use command::Command;
pub use controller_handle::ControllerHandle;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use controller_handle::DetachedController;
pub use debug_action::DebugAction;
pub use debug_image::DebugImage;
pub use debug_request::DebugRequest;
pub use debug_status::DebugStatus;
pub use desktop_controller::DesktopController;
pub use gdb_action::GdbAction;
pub use gdb_feedback::GdbFeedback;
pub use loop_metrics::LoopMetrics;
pub use mcp_link::McpLink;
pub use mcp_mode::McpMode;
pub use open_target::OpenTarget;
pub use operation_stats::OperationStats;
pub use pending_operation::PendingOperation;
pub use preview::Preview;
pub use update::{RegisterSnapshot, Update};
pub(crate) use visible_set::VisibleSet;
/// A refused workspace change, kept for the window to show.
pub use workspace_rejection::WorkspaceRejection;

use controllers::Controllers;
use local_host::LocalHost;

mod audio_focus_follower;
mod command;
mod command_executor;
mod controller_handle;
mod controllers;
mod debug;
mod debug_action;
mod debug_image;
mod debug_request;
mod debug_result;
mod debug_status;
mod desktop_controller;
mod gdb_action;
mod gdb_feedback;
mod inspector_poller;
mod lifecycle;
mod local_host;
mod loop_metrics;
mod mcp_link;
mod mcp_mode;
mod open_target;
mod operation;
mod operation_stats;
mod pending_operation;
mod preview;
mod preview_scheduler;
mod status_ticker;
mod surface_image;
mod update;
mod visible_set;
mod workspace_rejection;

#[cfg(test)]
mod tests {
    use super::*;
    use lotus_session::supervisor::SessionInfo;
    use lotus_session::telemetry::Telemetry;

    fn summary() -> SessionSummary {
        let mut telemetry = Telemetry::new();
        telemetry.epoch = 4;
        SessionSummary {
            info: SessionInfo {
                id: "a".into(),
                kind: SessionKind::Secondary { parent: None },
                asset: None,
                created_unix_ms: 10,
            },
            telemetry,
        }
    }
    fn reply(target: &SessionTarget) -> InspectionSnapshot {
        InspectionSnapshot {
            target: Some(target.clone()),
            panel: Panel::Memory,
            offset: Some(0),
            cpu: Default::default(),
            view: Arc::new(Inspection::from_value(
                &serde_json::json!({"old_guest": 1}),
                Panel::Memory,
            )),
        }
    }
    fn surface_request(target: &SessionTarget) -> DebugRequest {
        let image = DebugImage::new(target, image::RgbaImage::new(1, 1));
        DebugRequest {
            id: 1,
            target: target.clone(),
            panel: Panel::Gpu,
            requires_control: true,
            operation: "surface".into(),
            action: Arc::new(DebugAction::Native(DebugCommand::Surface {
                address: 0,
                width: 1,
                height: 1,
                format: 0,
            })),
            status: DebugStatus::Finished {
                view: reply(target).view,
                image: Some(Arc::new(image)),
            },
        }
    }

    #[test]
    fn cached_and_late_inspection_cannot_cross_epoch_identity_or_target_changes() {
        for transition in 0..4 {
            let summary = summary();
            let target = SessionTarget::from_summary(&summary);
            let mut update = Update {
                sessions: Arc::new(vec![summary]),
                inspected: "a".into(),
                ..Default::default()
            };
            assert!(
                update.publish_inspection(reply(&target)),
                "current reply accepted"
            );
            update.registers = Some(RegisterSnapshot {
                target: target.clone(),
                registers: Arc::new(serde_json::json!({"r0":1})),
            });
            Arc::make_mut(&mut update.debug_requests).push_back(surface_request(&target));
            match transition {
                0 => Arc::make_mut(&mut update.sessions)[0].telemetry.epoch += 1,
                1 => Arc::make_mut(&mut update.sessions)[0].info.created_unix_ms += 1,
                2 => update.inspected = "b".into(),
                _ => Arc::make_mut(&mut update.sessions).clear(),
            }
            update.retain_current_inspection();
            assert!(update.inspection.is_none());
            assert!(update.registers.is_none());
            assert!(update.debug_result(Panel::Gpu).is_none());
            // The request captured its target before the transition; it now
            // finishes after the publication lock has moved to the new state.
            assert!(
                !update.publish_inspection(reply(&target)),
                "late reply rejected"
            );
            assert!(update.inspection.is_none());
        }
    }

    #[test]
    fn local_trace_keeps_its_own_provenance_and_never_inherits_a_surface() {
        let summary = summary();
        let target = SessionTarget::from_summary(&summary);
        let mut update = Update {
            sessions: Arc::new(vec![summary]),
            inspected: "a".into(),
            ..Default::default()
        };
        let trace = Inspection::from_value(&serde_json::json!({"trace":"local"}), Panel::Result);
        assert!(update.publish_inspection(InspectionSnapshot {
            target: None,
            panel: Panel::Result,
            offset: None,
            cpu: Default::default(),
            view: Arc::new(trace),
        }));
        Arc::make_mut(&mut update.debug_requests).push_back(surface_request(&target));
        Arc::make_mut(&mut update.sessions).clear();
        update.inspected.clear();
        update.retain_current_inspection();
        assert!(update.inspection.as_ref().unwrap().target.is_none());
        assert_eq!(update.inspection.as_ref().unwrap().view.rows.len(), 1);
        assert!(update.debug_result(Panel::Gpu).is_none());
    }

    #[test]
    fn late_previews_are_rejected_by_generation_session_and_epoch() {
        let visible = (vec!["a".to_string(), "b".to_string()], 7);
        assert!(preview_scheduler::preview_is_current(
            7, "a", &visible, false
        ));
        assert!(preview_scheduler::preview_is_current(
            7, "b", &visible, false
        ));
        // A newer layout moved the half-open.
        assert!(!preview_scheduler::preview_is_current(
            6, "a", &visible, false
        ));
        // The pane stopped being drawn.
        assert!(!preview_scheduler::preview_is_current(
            7, "c", &visible, false
        ));
        // Replacement content advanced the epoch.
        assert!(!preview_scheduler::preview_is_current(
            7, "a", &visible, true
        ));
    }

    #[test]
    fn visible_set_generation_changes_only_with_the_set() {
        let mut visible = VisibleSet::default();
        visible.update(vec!["a".to_string()]);
        assert_eq!(visible.generation, 1);
        assert!(visible.measured);
        visible.update(vec!["a".to_string()]);
        assert_eq!(visible.generation, 1);
        visible.update(vec!["b".to_string()]);
        assert_eq!(visible.generation, 2);
        visible.update(Vec::new());
        assert_eq!(visible.generation, 3);
        assert!(visible.sessions.is_empty());
    }
}
