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
//! Lock order at this owner: `published` may be taken before `visible`,
//! `in_flight` or `active_debug`, never after them, and no lock is held
//! across an await or an IPC call. A loop copies the state it needs
//! under the lock, releases it, then awaits. Inspection selection is a
//! watch channel (F4), not a lock: the newest value wins by replacement.
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::inspection::{
    CpuQuery, DrawArtifact, Inspection, InspectionSelection, InspectionSnapshot, Panel,
    SessionTarget,
};
use crate::presence::{self, Presence};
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
use rmcp::ServiceExt;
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
#[derive(Default)]
pub struct Update {
    pub sessions: Arc<Vec<SessionSummary>>,
    pub cards: Arc<Vec<String>>,
    pub assets: Arc<Vec<String>>,
    pub max_sessions: usize,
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
    pub workspace: lotus_session::workspace::Snapshot,
    /// The most recent refused workspace transaction, if the window has not
    /// restored its projection yet.
    pub workspace_rejection: Option<WorkspaceRejection>,
    /// Newest preview of each session the workspace shows, replaced whole per session.
    /// Sessions no longer shown are removed. Independent per session (lotus#65).
    pub previews: BTreeMap<String, Preview>,
    /// Registers of the inspected session at its last paused frame, with provenance.
    pub registers: Option<(SessionTarget, Arc<Value>)>,
    pub inspection: Option<InspectionSnapshot>,
    pub debug_requests: Arc<VecDeque<DebugRequest>>,
    pub gdb_status: BTreeMap<SessionTarget, lotus_gdb::Status>,
    pub gdb_feedback: BTreeMap<SessionTarget, GdbFeedback>,
    pub error: String,
    /// Activation requests received over the transport (E3); the window
    /// reopens when this advances past what it last consumed.
    pub activation: u64,
    /// Worker operations of this window pending longer than one second.
    pub waiting: Vec<String>,
    /// Artifact catalogue usage against the host quota; refreshed with the catalog.
    pub artifacts: Option<lotus_session::artifacts::Usage>,
    pub mcp: McpLink,
    /// Commands still in flight.
    pub pending: usize,
}

pub use controller_handle::ControllerHandle;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use controller_handle::DetachedController;

pub struct DesktopController {
    pub commands: SyncSender<Command>,
    pub latest: Arc<Mutex<Update>>,
    pub window_updates: tokio::sync::watch::Receiver<()>,
    /// Fetch registers while paused only when the inspector is open.
    pub inspector: Arc<AtomicBool>,
    /// Inspection-selection sender (F4): `select_inspection` replaces
    /// the value for the inspector loop's receiver.
    inspection_tx: tokio::sync::watch::Sender<InspectionSelection>,
    /// Discord Rich Presence; configured from the window's preferences.
    pub presence: Arc<Presence>,
    /// Window-side counters, published as `frontend_metrics.ui` (lotus#74).
    pub ui: Arc<UiMetrics>,
    preview_visible: Arc<AtomicBool>,
    visible: Arc<Mutex<VisibleSet>>,
    routing: Arc<InputRouting>,
    host: Arc<Supervisor>,
    gdb: Arc<lotus_gdb::Manager>,
    runtime: tokio::runtime::Handle,
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// Canonical storage root this host owns; lifecycle state and activation live here.
    root: PathBuf,
    /// Report receiver for the shutdown sequence, taken by the first
    /// `shutdown()` call (shared with the window's handle).
    shutdown_report_rx: Arc<Mutex<Option<crate::shutdown::ShutdownReceiver>>>,
    /// Set by the controller thread when its shutdown sequence completes.
    shutdown_complete: Arc<AtomicBool>,
}

const TICK: Duration = Duration::from_millis(33);
const METRICS_PERIOD: Duration = Duration::from_millis(100);
const CATALOG_PERIOD: Duration = Duration::from_secs(1);
const INSPECT_PERIOD: Duration = Duration::from_millis(500);
/// An operation pending this long is shown as waiting.
const SLOW: Duration = Duration::from_secs(1);

/// A 33 ms ticker on fixed deadlines. `sleep(TICK)` measured 46.6 ms per loop on Windows,
/// whose default timer resolution rounds each sleep up; deadlines keep the average period.
/// A late tick is skipped rather than replayed in a burst.
fn tick() -> tokio::time::Interval {
    let mut ticker = tokio::time::interval(TICK);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticker
}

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

type InspectionReply = Result<Value, (io::ErrorKind, String)>;

/// Inspector refresh state, updated by the requests' own tasks.
struct InspectorKeys {
    registers: Option<(SessionTarget, u64)>,
    inspection: Option<(SessionTarget, InspectionSelection, u64)>,
    inspected_at: Instant,
    last_view: Option<(InspectionReply, Arc<Inspection>)>,
    cpu_model: Option<(SessionTarget, u32)>,
}

type ActiveDebug = BTreeMap<u64, (SessionTarget, DebugCancellation)>;

#[derive(Clone)]
struct Loops {
    host: Arc<Supervisor>,
    gdb: Arc<lotus_gdb::Manager>,
    /// Physical controllers (lotus#59), routed by [`InputRouting`] (lotus#61).
    controllers: Option<Arc<Controllers>>,
    presence: Arc<Presence>,
    published: Arc<Mutex<Update>>,
    window_updates: tokio::sync::watch::Sender<()>,
    inspector: Arc<AtomicBool>,
    /// Inspection selection receiver (F4): changed() wakes the loop,
    /// borrow() reads the newest full selection.
    inspection_selection: tokio::sync::watch::Receiver<InspectionSelection>,
    debug_sequence: Arc<AtomicU64>,
    active_debug: Arc<Mutex<ActiveDebug>>,
    result_generation: Arc<AtomicU64>,
    shutdown: Arc<AtomicBool>,
    /// Sends the shutdown report when the sequence completes (E2).
    /// Shared so `Loops` stays Clone for its background tasks.
    shutdown_report:
        Arc<Mutex<Option<tokio::sync::oneshot::Sender<crate::shutdown::ControllerShutdown>>>>,
    shutdown_complete: Arc<AtomicBool>,
    /// Activation requests from the transport, published in `Update`.
    activation: Arc<AtomicU64>,
    /// Ends the serve loop in the shutdown sequence (E2 step 2.2).
    serve_shutdown: crate::shared_host::serve::ShutdownSignal,
    pending: Arc<AtomicUsize>,
    /// The selected session, for the preview, inspector and audio tasks.
    selected: Arc<tokio::sync::watch::Sender<String>>,
    /// Set when the selection was chosen (sidebar, focus request, a new or opened session,
    /// or the fallback after the selected one stopped); [`Loops::show_selected`] then shows
    /// it once. Otherwise the committed workspace stands, so an MCP `single` is kept (#112).
    reveal: Arc<AtomicBool>,
    /// The inspected session ([`Update::inspected`]), for the inspector task.
    inspected: Arc<tokio::sync::watch::Sender<String>>,
    /// Increments on every inspected-session change; results carry the value they started with.
    generation: Arc<AtomicU64>,
    /// (operation kind, session) -> start, at most one each; for [`Update::waiting`].
    in_flight: Arc<Mutex<BTreeMap<(&'static str, String), Instant>>>,
    /// Sequence of published previews.
    preview_sequence: Arc<AtomicU64>,
    preview_visible: Arc<AtomicBool>,
    /// Views the mounted workspace measured as actually drawn.
    visible: Arc<Mutex<VisibleSet>>,
    metrics: Arc<Mutex<LoopMetrics>>,
    ui: Arc<UiMetrics>,
}

impl Loops {
    fn wake_window(&self) {
        if self.preview_visible.load(Ordering::Acquire) {
            self.window_updates.send_replace(());
        }
    }

    /// Samples supervisor state each tick without awaiting any worker. Preview, inspector polling
    /// and audio focus run as their own tasks; a slow worker delays only its own results.
    async fn run(
        mut self,
        receiver: mpsc::Receiver<Command>,
        mcp: McpMode,
        local: Option<LocalHost>,
    ) {
        let mut background = Vec::new();
        // Serve tasks are aborted first in the shutdown sequence (E2
        // stop-accepting step), ahead of the other background loops.
        let mut serve_tasks = Vec::new();
        if mcp == McpMode::Stdio {
            serve_tasks.push(tokio::spawn(self.clone().serve_mcp()));
        }
        if let Some((endpoint, listener)) = local {
            lock(&self.published).mcp = McpLink::Shared;
            let server = windowed_mcp(self.gdb.clone());
            let published = self.published.clone();
            // The published policy is authoritative for the handshake;
            // recompute only when no Starting document is visible yet.
            let served_policy = crate::shared_host::read_state(&self.host.config().storage_root)
                .map(|document| document.policy)
                .unwrap_or_else(|| {
                    crate::shared_host::RequestPolicy::of(
                        self.host.config(),
                        crate::shared_host::BackendKind::Custom,
                    )
                });
            let activation = self.activation.clone();
            let serve_shutdown = self.serve_shutdown.clone();
            serve_tasks.push(tokio::spawn(async move {
                if let Err(error) = endpoint
                    .serve(
                        listener,
                        server,
                        served_policy,
                        activation,
                        serve_shutdown,
                        &published,
                    )
                    .await
                {
                    let mut update = lock(&published);
                    update.error = format!("Local MCP: {error}");
                    update.mcp = McpLink::Closed;
                }
            }));
        }
        background.push(tokio::spawn(self.clone().preview_loop()));
        background.push(tokio::spawn(self.clone().inspector_loop()));
        background.push(tokio::spawn(self.clone().audio_focus_loop()));
        let mut catalog_at: Option<Instant> = None;
        let mut ticked_at: Option<Instant> = None;
        let mut metrics_at: Option<Instant> = None;
        let mut ticker = tick();
        // Handle -> (canonical path, file name); resolved once per handle.
        let mut content_names: BTreeMap<String, Option<(String, String)>> = BTreeMap::new();
        while !self.shutdown.load(Ordering::Acquire) {
            if !self.drain_commands(&receiver) {
                break;
            }
            if let Some(id) = self.host.take_focus_request() {
                self.select(id);
            }
            if catalog_at.is_none_or(|at| at.elapsed() >= CATALOG_PERIOD) {
                let cards = self.host.cards().unwrap_or_default();
                let assets = self.host.assets();
                let artifacts = self.host.artifact_usage();
                let mut update = lock(&self.published);
                if *update.cards != cards {
                    update.cards = Arc::new(cards);
                }
                if *update.assets != assets {
                    update.assets = Arc::new(assets);
                }
                update.artifacts = Some(artifacts);
                catalog_at = Some(Instant::now());
            }
            let sessions = self.host.summaries();
            let gdb_status = sessions
                .iter()
                .filter_map(|summary| {
                    let target = SessionTarget::from_summary(summary);
                    self.gdb
                        .status(&(&target).into())
                        .ok()
                        .map(|status| (target, status))
                })
                .collect();
            self.presence
                .publish(presence::live_content(&sessions, |handle| {
                    content_names
                        .entry(handle.to_string())
                        .or_insert_with(|| {
                            let path = self.host.asset_path(handle)?;
                            let name = path.file_name()?.to_string_lossy().into_owned();
                            Some((path.to_string_lossy().into_owned(), name))
                        })
                        .clone()
                }));
            let waiting = self.waiting();
            let (selected, reveal, rows_changed, feedback_changed) = {
                let mut update = lock(&self.published);
                if !sessions.iter().any(|s| s.info.id == update.selected) {
                    // A stopped tile collapses the split to the other one (lotus#67); keep
                    // showing that rather than replacing it with the first session.
                    let visible = self.host.workspace().snapshot.layout;
                    update.selected = visible
                        .visible()
                        .into_iter()
                        .find(|id| sessions.iter().any(|s| s.info.id == *id))
                        .map(str::to_string)
                        .or_else(|| sessions.first().map(|s| s.info.id.clone()))
                        .unwrap_or_default();
                    self.reveal.store(true, Ordering::Release);
                }
                let gdb_changed = update.gdb_status != gdb_status;
                if gdb_changed {
                    update.gdb_status = gdb_status;
                }
                update.activation = self.activation.load(Ordering::Relaxed);
                update
                    .gdb_feedback
                    .retain(|target, _| target.resolve(&sessions).is_some());
                let rows_changed = !crate::gauges::same_session_rows(&update.sessions, &sessions);
                if rows_changed {
                    update.sessions = Arc::new(sessions);
                }
                let pending = self.pending.load(Ordering::Acquire);
                let progress_changed =
                    (pending > 0) != (update.pending > 0) || update.waiting != waiting;
                update.pending = pending;
                if update.waiting != waiting {
                    update.waiting = waiting;
                }
                (
                    update.selected.clone(),
                    self.reveal.swap(false, Ordering::AcqRel),
                    rows_changed,
                    gdb_changed || progress_changed,
                )
            };
            let changed = self.selected.send_if_modified(|current| {
                let changed = *current != selected;
                if changed {
                    current.clone_from(&selected);
                }
                changed
            });
            if changed && !selected.is_empty() {
                self.host.set_focus(&selected);
            }
            let layout_changed = self.show_selected(&selected, reveal);
            let inspected = {
                let mut update = lock(&self.published);
                let shown = update.workspace.layout.visible();
                let split = matches!(
                    update.workspace.layout,
                    lotus_session::workspace::Layout::Split { .. }
                );
                let valid = update.inspect_tile.as_ref().is_some_and(|tile| {
                    split
                        && shown.contains(&tile.as_str())
                        && update.sessions.iter().any(|s| s.info.id == *tile)
                });
                if !valid {
                    update.inspect_tile = None;
                }
                update.inspected = update
                    .inspect_tile
                    .clone()
                    .unwrap_or_else(|| selected.clone());
                update.retain_current_inspection();
                for (target, cancellation) in lock(&self.active_debug).values() {
                    if target.resolve(&update.sessions).is_none() {
                        cancellation.cancel();
                    }
                }
                update.inspected.clone()
            };
            let inspector_changed = self.inspected.send_if_modified(|current| {
                let changed = *current != inspected;
                if changed {
                    current.clone_from(&inspected);
                    self.generation.fetch_add(1, Ordering::AcqRel);
                }
                changed
            });
            if rows_changed || feedback_changed || changed || layout_changed || inspector_changed {
                self.wake_window();
            }
            let now = Instant::now();
            if let Some(previous) = ticked_at {
                let interval = now.duration_since(previous).as_secs_f64() * 1e3;
                let mut metrics = lock(&self.metrics);
                metrics.ticks += 1;
                metrics.session_publications += u64::from(rows_changed);
                metrics.tick_interval_ms = interval;
                metrics.tick_interval_max_ms = metrics.tick_interval_max_ms.max(interval);
                metrics.pending = self.pending_operations();
                metrics.published_preview_sequence = self.preview_sequence.load(Ordering::Acquire);
                if metrics_at.is_none_or(|previous| now.duration_since(previous) >= METRICS_PERIOD)
                {
                    metrics.metrics_publications += 1;
                    let mut value = serde_json::to_value(&*metrics).unwrap_or_default();
                    drop(metrics);
                    value["ui"] = self.ui.snapshot();
                    if let Some(controllers) = &self.controllers {
                        value["controllers"] = controllers.status();
                    }
                    self.host.set_frontend_metrics(value);
                    metrics_at = Some(now);
                }
            }
            ticked_at = Some(now);
            ticker.tick().await;
        }
        self.shutdown_sequence(serve_tasks, background).await;
    }

    /// Shutdown sequence (E2), in contract order. Every failure is
    /// recorded; no failed step aborts the ones after it.
    async fn shutdown_sequence(
        &mut self,
        serve_tasks: Vec<tokio::task::JoinHandle<()>>,
        background: Vec<tokio::task::JoinHandle<()>>,
    ) {
        // Shutdown sequence (E2), in contract order. Every failure is
        // recorded and logged; no failed step aborts the ones after it.
        // Tell bridges this host is going away before sessions and the
        // transport stop, so they report quitting instead of a missing host.
        let mut failures: Vec<crate::shutdown::StepFailure> = Vec::new();
        let config = self.host.config();
        // Reuse the published policy (the backend classification is the
        // launcher's to make; only the state transition matters here).
        let policy = crate::shared_host::read_state(&config.storage_root)
            .map(|document| document.policy)
            .unwrap_or_else(|| {
                crate::shared_host::RequestPolicy::of(
                    config,
                    crate::shared_host::BackendKind::Custom,
                )
            });
        if let Err(error) = crate::shared_host::write_state(
            &config.storage_root,
            &policy,
            crate::shared_host::HostState::Quitting,
            None,
        ) {
            tracing::error!("cannot publish the quitting state: {error}");
            failures.push(crate::shutdown::StepFailure {
                step: "quitting",
                error: error.to_string(),
            });
        }
        // Stop accepting clients: signal the serve loop to end cleanly
        // (E4), then await it briefly (abort is the fallback if stuck,
        // applied by the timeout dropping the handle future).
        self.serve_shutdown.shutdown();
        for task in serve_tasks {
            match tokio::time::timeout(Duration::from_secs(5), task).await {
                Ok(_) | Err(_) => {}
            }
        }
        for (_, cancellation) in lock(&self.active_debug).values() {
            cancellation.cancel();
        }
        for task in background {
            task.abort();
        }
        self.gdb.close().await;
        for (id, result) in self.host.close().await {
            if let Err(error) = result {
                failures.push(crate::shutdown::StepFailure {
                    step: "host.close",
                    error: format!("{id}: {error}"),
                });
            }
        }
        // Clear our state while we still own the root, then release it
        // last: a successor may claim the root only after this point.
        let clear_error = crate::shared_host::clear_state(&config.storage_root).err();
        if let Some(error) = &clear_error {
            tracing::error!("cannot clear host state: {error}");
            failures.push(crate::shutdown::StepFailure {
                step: "clear_state",
                error: error.to_string(),
            });
        }
        let phase = if clear_error.is_some() {
            crate::shutdown::ShutdownPhase::ClearingState
        } else {
            crate::shutdown::ShutdownPhase::Released
        };
        match self.host.release_root() {
            Some(root_lock) => drop(root_lock),
            None => failures.push(crate::shutdown::StepFailure {
                step: "release_root",
                error: "root already released".to_string(),
            }),
        }
        self.shutdown_complete.store(true, Ordering::Release);
        let report = self
            .shutdown_report
            .lock()
            .expect("shutdown report lock")
            .take();
        if let Some(report) = report {
            drop(report.send(crate::shutdown::ControllerShutdown { failures, phase }));
        }
    }

    /// Operations older than [`SLOW`], for the toolbar instead of a frozen window.
    fn waiting(&self) -> Vec<String> {
        lock(&self.in_flight)
            .iter()
            .filter(|(_, started)| started.elapsed() >= SLOW)
            .map(|((kind, session), started)| {
                let short = session.get(..8).unwrap_or(session);
                format!("{kind} on {short} {:.1} s", started.elapsed().as_secs_f64())
            })
            .collect()
    }

    /// Every outstanding desktop operation with its age, for `frontend_metrics.pending`.
    fn pending_operations(&self) -> Vec<PendingOperation> {
        lock(&self.in_flight)
            .iter()
            .map(|((kind, session), started)| PendingOperation {
                kind,
                session: session.clone(),
                age_ms: started.elapsed().as_secs_f64() * 1e3,
            })
            .collect()
    }

    /// Claim the one slot for `kind` on `session`. False while an earlier request of that
    /// kind on that session is still in flight (counted as saturated).
    fn begin(&self, kind: &'static str, session: &str) -> bool {
        let mut in_flight = lock(&self.in_flight);
        let key = (kind, session.to_string());
        if in_flight.contains_key(&key) {
            drop(in_flight);
            lock(&self.metrics).saturated += 1;
            return false;
        }
        in_flight.insert(key, Instant::now());
        true
    }

    /// Run one worker operation claimed with [`Self::begin`], recording its host latency.
    /// The slot is released when the operation completes, however long the worker takes.
    async fn timed<T>(
        &self,
        kind: &'static str,
        session: &str,
        operation: impl std::future::Future<Output = T>,
    ) -> T {
        let started = Instant::now();
        let output = operation.await;
        lock(&self.in_flight).remove(&(kind, session.to_string()));
        let ms = started.elapsed().as_secs_f64() * 1e3;
        let mut metrics = lock(&self.metrics);
        let stats = match kind {
            "preview" => &mut metrics.preview,
            "registers" => &mut metrics.registers,
            "audio focus" => &mut metrics.audio_focus,
            _ => &mut metrics.inspection,
        };
        stats.count += 1;
        stats.last_ms = ms;
        stats.max_ms = stats.max_ms.max(ms);
        output
    }

    async fn serve_mcp(self) {
        let server = windowed_mcp(self.gdb.clone());
        let link = match server.serve(rmcp::transport::stdio()).await {
            Ok(service) => {
                lock(&self.published).mcp = McpLink::Attached;
                drop(service.waiting().await);
                McpLink::Closed
            }
            Err(error) => {
                lock(&self.published).error = format!("MCP: {error}");
                McpLink::Closed
            }
        };
        lock(&self.published).mcp = link;
    }
}

fn windowed_mcp(gdb: Arc<lotus_gdb::Manager>) -> LotusServer {
    LotusServer::with_gdb(gdb, Frontend::Windowed, BTreeMap::new())
}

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

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

mod audio;
mod commands;
mod controller_handle;
mod debug;
mod lifecycle;
mod polling;
mod preview;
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
        assert!(Loops::preview_is_current(7, "a", &visible, false));
        assert!(Loops::preview_is_current(7, "b", &visible, false));
        // A newer layout moved the half-open.
        assert!(!Loops::preview_is_current(6, "a", &visible, false));
        // The pane stopped being drawn.
        assert!(!Loops::preview_is_current(7, "c", &visible, false));
        // Replacement content advanced the epoch.
        assert!(!Loops::preview_is_current(7, "a", &visible, true));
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
