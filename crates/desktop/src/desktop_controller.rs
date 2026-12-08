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
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::TryRecvError;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::inspection::{
    CpuQuery, DrawArtifact, Inspection, InspectionSelection, InspectionSnapshot, Panel,
    SessionTarget,
};
use crate::presence::Presence;
use crate::ui_metrics::UiMetrics;
use lotus_mcp::server::{Frontend, LotusServer};
use lotus_protocol::debug::DebugCommand;
use lotus_session::native_session::Frame;
use lotus_session::supervisor::{
    debug_requires_control, DebugCancellation, HostConfig, SessionKind, SessionSummary, Supervisor,
};
use lotus_session::telemetry::Actor;

use crate::input_routing::InputRouting;
use lotus_session::SessionState;
use serde_json::Value;

/// What an accepted file is for: a console captured when the panel opened, or
/// a new parentless secondary. Only the captured identity and epoch may authorize
/// replacing that console's content.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum OpenTarget {
    Existing(SessionTarget),
    #[default]
    New,
}

impl OpenTarget {
    #[must_use]
    pub fn existing(target: SessionTarget) -> Self {
        Self::Existing(target)
    }

    #[must_use]
    pub fn new() -> Self {
        Self::New
    }
}

/// Commands from the window. Each completes asynchronously.
#[derive(Debug, Clone)]
pub enum Command {
    Create {
        kind: SessionKind,
        asset: Option<String>,
    },
    /// Approved content for a console captured when the Load menu opened.
    Load {
        target: SessionTarget,
        asset: String,
    },
    /// A file the person picked; approved for this host, then loaded into the
    /// console captured by the panel, or a new parentless secondary.
    OpenFile {
        target: OpenTarget,
        path: PathBuf,
    },
    Select(String),
    /// Point the inspector at one tile's session without selecting it (lotus#71); `None`
    /// returns it to the selection. Ignored unless that session is shown in a split.
    Inspect(Option<String>),
    DebugAt {
        target: SessionTarget,
        panel: Panel,
        command: DebugCommand,
    },
    PatchMemory {
        target: SessionTarget,
        command: DebugCommand,
        original: Vec<u8>,
    },
    ScanAt {
        target: SessionTarget,
        command: DebugCommand,
        generation: u64,
    },
    KernelAt {
        target: SessionTarget,
        process: u32,
        thread: u32,
        command: DebugCommand,
    },
    CompareGpuDraws {
        a: DrawArtifact,
        b: DrawArtifact,
    },
    PreviewGpuTexture {
        draw: DrawArtifact,
        resource: usize,
    },
    CancelDebug(u64),
    Gdb {
        target: SessionTarget,
        action: GdbAction,
    },
    OpenTrace {
        path: PathBuf,
    },
    ExportTrace {
        target: SessionTarget,
        uri: String,
        path: PathBuf,
    },
    Play(String),
    Pause(String),
    /// Advance one frame and stay paused.
    Step(String),
    Reset(String),
    Stop(String),
    Abort(String),
    /// A layout change through the shared workspace (lotus#67), committed before it returns.
    Workspace(lotus_session::workspace::Operation),
    /// As [`Command::Workspace`], refused if the workspace is no longer at this revision
    /// (a drag-and-drop started on an older layout, lotus#68).
    WorkspaceAt(lotus_session::workspace::Operation, u64),
    /// How the window resolved `Auto` for a split (lotus#69); display only.
    WorkspaceResolved(lotus_session::workspace::Resolved),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GdbAction {
    Start { port: u16 },
    Stop,
    Status,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GdbFeedback {
    Pending(GdbAction),
    Failed {
        kind: io::ErrorKind,
        message: String,
    },
}

impl From<&SessionTarget> for lotus_gdb::Target {
    fn from(target: &SessionTarget) -> Self {
        Self {
            session: target.id.clone(),
            created_unix_ms: target.created_unix_ms,
            epoch: target.epoch,
        }
    }
}

/// Whether the window also serves MCP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpMode {
    Off,
    /// Explicitly isolated: one stdio client, its own supervisor.
    Stdio,
    /// The shared desktop host: a window plus one local transport for many clients.
    Shared,
}

/// The platform transport listener a shared host serves.
#[cfg(windows)]
type LocalHost = (
    crate::local_mcp::Endpoint,
    tokio::net::windows::named_pipe::NamedPipeServer,
);
#[cfg(unix)]
type LocalHost = (crate::local_socket::Endpoint, tokio::net::UnixListener);

/// MCP link as shown in the window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum McpLink {
    #[default]
    Off,
    Attached,
    Closed,
    Shared,
}

/// Newest screens of one session; `sequence` changes with every capture.
pub struct Preview {
    pub session: String,
    pub sequence: u64,
    pub frames: Vec<Frame>,
}

/// A refused `WorkspaceAt`, reported so the bridge can drop its pending
/// proposal and restore the acknowledged projection. The sequence lets the
/// window ignore the same failure on later polls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceRejection {
    pub sequence: u64,
    pub message: String,
}

/// What the mounted workspace reports as actually drawn. Until the first
/// measured layout, previews follow the committed logical workspace so the
/// first capture does not wait for a frame. `generation` changes whenever the
/// set changes, so a late worker reply can be matched to its request.
#[derive(Debug, Clone, Default)]
pub(crate) struct VisibleSet {
    sessions: Vec<String>,
    generation: u64,
    measured: bool,
}

impl VisibleSet {
    pub(crate) fn update(&mut self, sessions: Vec<String>) {
        if self.measured && self.sessions == sessions {
            return;
        }
        self.sessions = sessions;
        self.generation += 1;
        self.measured = true;
    }
}

#[derive(Debug)]
pub struct DebugImage {
    pub target: SessionTarget,
    pub pixels: Arc<gpui::RenderImage>,
}

impl DebugImage {
    fn new(target: &SessionTarget, pixels: image::RgbaImage) -> Self {
        Self {
            target: target.clone(),
            pixels: Arc::new(gpui::RenderImage::new(vec![image::Frame::new(pixels)])),
        }
    }
}

const DEBUG_IN_FLIGHT: usize = 8;
const DEBUG_HISTORY: usize = 24;
const DEBUG_PER_SESSION: usize = 2;

/// One explicit inspector action. The operation and its target survive panel switches.
#[derive(Clone, Debug)]
pub struct DebugRequest {
    pub id: u64,
    pub target: SessionTarget,
    pub panel: Panel,
    pub action: Arc<DebugAction>,
    pub operation: String,
    pub status: DebugStatus,
    pub requires_control: bool,
}

#[derive(Clone, Debug)]
pub enum DebugAction {
    Native(DebugCommand),
    PatchMemory(DebugCommand, Vec<u8>),
    ScanAt(DebugCommand, u64),
    KernelAt(DebugCommand, u32, u32),
    CompareGpuDraws { a: DrawArtifact, b: DrawArtifact },
    PreviewGpuTexture { draw: DrawArtifact, resource: usize },
}

impl DebugRequest {
    pub fn native_command(&self) -> Option<&DebugCommand> {
        match &*self.action {
            DebugAction::Native(command)
            | DebugAction::PatchMemory(command, _)
            | DebugAction::ScanAt(command, _)
            | DebugAction::KernelAt(command, _, _) => Some(command),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub enum DebugStatus {
    Running,
    Finished {
        view: Arc<Inspection>,
        image: Option<Arc<DebugImage>>,
    },
    Failed {
        kind: io::ErrorKind,
        message: String,
    },
    Cancelled {
        dispatched: bool,
    },
    Expired,
}

/// Latest published state. The window takes `previews` when they change.
pub use controller_handle::ControllerHandle;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use controller_handle::DetachedController;
pub use desktop_controller::DesktopController;
pub use update::Update;

/// Host latency of one kind of desktop worker operation.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct OperationStats {
    pub count: u64,
    pub last_ms: f64,
    pub max_ms: f64,
}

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
    pub tick_interval_max_ms: f64,
    pub preview: OperationStats,
    pub registers: OperationStats,
    pub inspection: OperationStats,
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

/// One outstanding desktop worker operation.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PendingOperation {
    pub kind: &'static str,
    pub session: String,
    pub age_ms: f64,
}

type ActiveDebug = BTreeMap<u64, (SessionTarget, DebugCancellation)>;

/// Published state is plain data replaced whole; recover rather than cascade.
/// The host's controller service; one per desktop process, independent of selection.
struct Controllers {
    service: Arc<lotus_input::ControllerService>,
    routing: Arc<InputRouting>,
}

impl Controllers {
    /// Starts the device service and the `lotus-input-router` thread that applies its events
    /// until `shutdown`.
    fn start(routing: Arc<InputRouting>, shutdown: Arc<AtomicBool>) -> Option<Arc<Self>> {
        use lotus_input::gilrs_backend::GilrsBackend;
        let (service, events) = match lotus_input::ControllerService::start(GilrsBackend::new) {
            Ok(started) => started,
            Err(error) => {
                tracing::warn!(%error, "controller service not started");
                return None;
            }
        };
        let service = Arc::new(service);
        let thread_service = service.clone();
        let thread_routing = routing.clone();
        let spawned = std::thread::Builder::new()
            .name("lotus-input-router".into())
            .spawn(move || thread_routing.run(&thread_service, &events, &shutdown));
        if let Err(error) = spawned {
            tracing::warn!(%error, "controller routing not started");
            return None;
        }
        Some(Arc::new(Self { service, routing }))
    }

    /// Devices, service counters and routing for `frontend_metrics.controllers`.
    fn status(&self) -> Value {
        serde_json::json!({
            "devices": self.service.devices(),
            "diagnostics": self.service.diagnostics(),
            "routing": self.routing.status(),
        })
    }
}

mod audio_focus_follower;
mod command_executor;
mod controller_handle;
mod debug;
mod desktop_controller;
mod inspector_poller;
mod lifecycle;
mod operation;
mod preview_scheduler;
mod status_ticker;
mod update;

#[cfg(test)]
mod tests {
    use super::*;
    use lotus_session::{supervisor::SessionInfo, telemetry::Telemetry};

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
            update.registers = Some((target.clone(), Arc::new(serde_json::json!({"r0":1}))));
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
