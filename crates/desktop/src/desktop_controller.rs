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
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::inspection::{
    self, CpuQuery, DrawArtifact, Inspection, InspectionSelection, InspectionSnapshot, Panel,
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
    #[cfg(feature = "silvestris-ui")]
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
struct VisibleSet {
    sessions: Vec<String>,
    generation: u64,
    measured: bool,
}

impl VisibleSet {
    fn update(&mut self, sessions: Vec<String>) {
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
    /// Worker operations of this window pending longer than one second.
    pub waiting: Vec<String>,
    /// Artifact catalogue usage against the host quota; refreshed with the catalog.
    pub artifacts: Option<lotus_session::artifacts::Usage>,
    pub mcp: McpLink,
    /// Commands still in flight.
    pub pending: usize,
}

impl Update {
    // Recheck under the publication lock after the live-host/generation check.
    fn publish_inspection(&mut self, snapshot: InspectionSnapshot) -> bool {
        if !inspection::snapshot_current(&snapshot, &self.inspected, &self.sessions) {
            return false;
        }
        self.inspection = Some(snapshot);
        true
    }

    /// A target/epoch transition invalidates cached data even before another
    /// request completes. UI consumers also validate the provenance they hold.
    fn retain_current_inspection(&mut self) {
        self.registers = self
            .registers
            .take()
            .filter(|(target, _)| target.is_current(&self.inspected, &self.sessions));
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

    pub fn debug_requests(&self) -> impl DoubleEndedIterator<Item = &DebugRequest> {
        self.debug_requests.iter()
    }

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

pub struct DesktopController {
    pub commands: SyncSender<Command>,
    pub latest: Arc<Mutex<Update>>,
    pub window_updates: tokio::sync::watch::Receiver<()>,
    /// Fetch registers while paused only when the inspector is open.
    pub inspector: Arc<AtomicBool>,
    pub inspection_selection: Arc<Mutex<InspectionSelection>>,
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
    /// Last activation nonce consumed from the root.
    activation_seen: AtomicU64,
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

impl DesktopController {
    pub fn start(config: HostConfig, mcp: McpMode) -> io::Result<Self> {
        Self::start_owned(config, mcp, None)
    }

    /// Start a controller that already owns its storage root. The launcher claims the root
    /// before any store is opened, so a losing second launch never mutates the live host's
    /// capture catalog.
    pub fn start_owned(
        config: HostConfig,
        mcp: McpMode,
        ownership: Option<lotus_session::root_lock::HostLock>,
    ) -> io::Result<Self> {
        let runtime = tokio::runtime::Runtime::new()?;
        let endpoint = if mcp == McpMode::Shared {
            Some(crate::shared_host::Endpoint::for_config(&config)?)
        } else {
            None
        };
        let host = Arc::new(match ownership {
            Some(ownership) => Supervisor::new_owned(config, ownership)?,
            None => Supervisor::new(config)?,
        });
        // The endpoint may only clear a stale socket/pipe while the root is ours, which the
        // supervisor has just established.
        let local = match endpoint {
            Some(endpoint) => {
                let _runtime = runtime.enter();
                let listener = endpoint.listen(true)?;
                Some((endpoint, listener))
            }
            None => None,
        };
        host.start_asset_refresh();
        // A desktop host has a window; previews follow what its workspace shows. The window
        // replaces these defaults with the saved ones.
        host.enable_workspace(lotus_session::workspace::SplitDefaults::default());
        let (sender, receiver) = mpsc::sync_channel::<Command>(32);
        let latest = Arc::new(Mutex::new(Update {
            max_sessions: host.max_sessions(),
            control: host.allows_control(),
            workspace: host.workspace().snapshot,
            ..Update::default()
        }));
        let inspector = Arc::new(AtomicBool::new(false));
        let inspection_selection =
            Arc::new(Mutex::new(InspectionSelection::first_page(Panel::Cpu)));
        let shutdown = Arc::new(AtomicBool::new(false));
        let presence = Arc::new(Presence::start());
        let ui = Arc::new(UiMetrics::default());
        let preview_visible = Arc::new(AtomicBool::new(true));
        let visible = Arc::new(Mutex::new(VisibleSet::default()));
        let routing = InputRouting::new(host.clone());
        let controllers = Controllers::start(routing.clone(), shutdown.clone());
        let gdb = Arc::new(lotus_gdb::Manager::with_runtime(
            host.clone(),
            runtime.handle().clone(),
        ));
        let (window_updates_tx, window_updates) = tokio::sync::watch::channel(());
        let handle = runtime.handle().clone();
        let context = Loops {
            controllers,
            ui: ui.clone(),
            presence: presence.clone(),
            host: host.clone(),
            gdb: gdb.clone(),
            published: latest.clone(),
            window_updates: window_updates_tx,
            inspector: inspector.clone(),
            inspection_selection: inspection_selection.clone(),
            debug_sequence: Arc::default(),
            active_debug: Arc::default(),
            result_generation: Arc::default(),
            shutdown: shutdown.clone(),
            pending: Arc::new(AtomicUsize::new(0)),
            selected: Arc::new(tokio::sync::watch::channel(String::new()).0),
            reveal: Arc::new(AtomicBool::new(false)),
            inspected: Arc::new(tokio::sync::watch::channel(String::new()).0),
            generation: Arc::new(AtomicU64::new(0)),
            in_flight: Arc::default(),
            preview_sequence: Arc::default(),
            preview_visible: preview_visible.clone(),
            visible: visible.clone(),
            metrics: Arc::default(),
        };
        let root = host.config().storage_root.clone();
        let thread = std::thread::Builder::new()
            .name("lotus-supervisor".into())
            .spawn(move || {
                runtime.block_on(context.run(receiver, mcp, local));
            })?;
        Ok(Self {
            routing,
            commands: sender,
            latest,
            window_updates,
            inspector,
            inspection_selection,
            presence,
            ui,
            preview_visible,
            visible,
            host,
            gdb,
            runtime: handle,
            shutdown,
            thread: Some(thread),
            root,
            activation_seen: AtomicU64::new(0),
        })
    }

    /// Keyboard, pointer and controller routing to sessions (lotus#61).
    #[must_use]
    pub fn input(&self) -> &Arc<InputRouting> {
        &self.routing
    }

    /// The supervisor shared with MCP, for tests and embedding.
    #[must_use]
    pub fn host(&self) -> &Arc<Supervisor> {
        &self.host
    }

    /// Canonical storage root this host owns.
    #[must_use]
    pub fn root(&self) -> &std::path::Path {
        &self.root
    }

    /// Consume an activation request from another launch. The window restores and focuses
    /// itself on the next poll.
    pub fn take_activation(&self) -> bool {
        let mut seen = self.activation_seen.load(Ordering::Relaxed);
        if crate::shared_host::take_activation(&self.root, &mut seen) {
            self.activation_seen.store(seen, Ordering::Relaxed);
            return true;
        }
        false
    }

    /// The supervisor's runtime, for windows that await supervisor operations.
    #[must_use]
    pub fn runtime(&self) -> &tokio::runtime::Handle {
        &self.runtime
    }

    /// An embedded MCP server shares the window's GDB listeners and sessions.
    #[must_use]
    pub fn mcp_server(&self) -> LotusServer {
        windowed_mcp(self.gdb.clone())
    }

    pub(crate) fn set_preview_visible(&self, visible: bool) {
        self.preview_visible.store(visible, Ordering::Release);
    }

    pub(crate) fn preview_visible(&self) -> bool {
        self.preview_visible.load(Ordering::Acquire)
    }

    /// The mounted workspace reports the consoles a layout actually drew. The
    /// order is the public tile order; hidden fallback panes are absent. Before
    /// the first report the loop keeps using the logical workspace.
    pub(crate) fn set_visible_sessions(&self, sessions: Vec<String>) {
        lock(&self.visible).update(sessions);
    }

    /// The measured visible set and the generation for request matching.
    #[cfg(test)]
    pub(crate) fn visible_sessions(&self) -> (Vec<String>, u64, bool) {
        let measured = lock(&self.visible);
        if measured.measured {
            return (measured.sessions.clone(), measured.generation, true);
        }
        let generation = measured.generation;
        drop(measured);
        let logical = self
            .host
            .workspace()
            .snapshot
            .layout
            .visible()
            .into_iter()
            .map(str::to_string)
            .collect();
        (logical, generation, false)
    }
}

impl Drop for DesktopController {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        // Sessions stopped and the runtime thread is gone. The root is still ours, so no
        // successor can have published its own state under this path.
        crate::shared_host::clear_state(&self.root);
    }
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
    inspection_selection: Arc<Mutex<InspectionSelection>>,
    debug_sequence: Arc<AtomicU64>,
    active_debug: Arc<Mutex<ActiveDebug>>,
    result_generation: Arc<AtomicU64>,
    shutdown: Arc<AtomicBool>,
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
    async fn run(self, receiver: mpsc::Receiver<Command>, mcp: McpMode, local: Option<LocalHost>) {
        let mut background = Vec::new();
        if mcp == McpMode::Stdio {
            background.push(tokio::spawn(self.clone().serve_mcp()));
        }
        if let Some((endpoint, listener)) = local {
            lock(&self.published).mcp = McpLink::Shared;
            let server = windowed_mcp(self.gdb.clone());
            let published = self.published.clone();
            background.push(tokio::spawn(async move {
                if let Err(error) = endpoint.serve(listener, server).await {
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
        // Explicit quit: tell bridges this host is going away before sessions and the
        // transport stop, so they report quitting instead of a missing host.
        let config = self.host.config();
        let _ = crate::shared_host::write_state(
            &config.storage_root,
            &crate::shared_host::RequestPolicy::of(config),
            crate::shared_host::HostState::Quitting,
            None,
        );
        for (_, cancellation) in lock(&self.active_debug).values() {
            cancellation.cancel();
        }
        for task in background {
            task.abort();
        }
        self.gdb.close().await;
        self.host.close().await;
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

    /// Whether a result's target and request generation still match the view.
    fn current(&self, target: &SessionTarget, generation: u64) -> bool {
        let current = *self.inspected.borrow() == target.id
            && self.generation.load(Ordering::Acquire) == generation
            && self
                .host
                .summary(&target.id)
                .is_ok_and(|summary| target.resolve(std::slice::from_ref(&summary)).is_some());
        if !current {
            lock(&self.metrics).stale_dropped += 1;
        }
        current
    }

    fn current_reply(&self, target: &SessionTarget, generation: u64, value: &Value) -> bool {
        if !target.accepts_reply(value) {
            lock(&self.metrics).stale_dropped += 1;
            return false;
        }
        self.current(target, generation)
    }

    /// Whether a finished preview still matches the request that asked for it.
    /// The visible generation catches a layout change, the session check catches
    /// a pane that stopped being drawn and the epoch check catches replacement
    /// content. Any mismatch is late and must not reach the window.
    fn preview_is_current(
        requested_generation: u64,
        session: &str,
        current: &(Vec<String>, u64),
        newer_epoch: bool,
    ) -> bool {
        !newer_epoch
            && requested_generation == current.1
            && current.0.iter().any(|current| current == session)
    }

    /// The measured visible set, or the logical workspace before the first
    /// layout reported one, with the generation of that set.
    fn visible_state(&self) -> (Vec<String>, u64) {
        let measured = lock(&self.visible);
        if measured.measured {
            return (measured.sessions.clone(), measured.generation);
        }
        let generation = measured.generation;
        drop(measured);
        let snapshot = self.host.workspace().snapshot;
        let sessions = snapshot
            .layout
            .visible()
            .into_iter()
            .map(str::to_string)
            .collect();
        (sessions, generation)
    }

    /// Live screens of every session actually drawn (lotus#65, lotus#74). Each
    /// request runs in its own task, at most one per session (#45): a stalled
    /// worker keeps its own exchange, which is never cancelled (dropping it would
    /// leave its reply on the pipe), and never delays another tile's. A result is
    /// published only if its workspace generation, session and epoch still match
    /// the request. No new requests are issued while the window is hidden.
    async fn preview_loop(self) {
        let mut previewed: Vec<String> = Vec::new();
        let mut ticker = tick();
        loop {
            ticker.tick().await;
            let (visible, generation) = self.visible_state();
            for session in &visible {
                if !previewed.contains(session) {
                    // The window drops a tile's images when it stops being shown.
                    self.host.forget_preview(session);
                }
            }
            if previewed != visible {
                lock(&self.published)
                    .previews
                    .retain(|session, _| visible.contains(session));
                previewed.clone_from(&visible);
            }
            if !self.preview_visible.load(Ordering::Acquire) {
                continue;
            }
            for session in visible {
                if !self.begin("preview", &session) {
                    continue;
                }
                let loops = self.clone();
                tokio::spawn(async move {
                    let Some(frames) = loops
                        .timed("preview", &session, loops.host.preview(&session))
                        .await
                    else {
                        return;
                    };
                    let epoch = frames.first().map_or(0, |frame| frame.lease.epoch);
                    let newer_epoch = loops
                        .host
                        .summary(&session)
                        .is_ok_and(|summary| summary.telemetry.epoch > epoch);
                    let current = loops.visible_state();
                    if !Loops::preview_is_current(generation, &session, &current, newer_epoch) {
                        lock(&loops.metrics).stale_dropped += 1;
                        return;
                    }
                    let sequence = loops.preview_sequence.fetch_add(1, Ordering::AcqRel) + 1;
                    lock(&loops.published).previews.insert(
                        session.clone(),
                        Preview {
                            session,
                            sequence,
                            frames,
                        },
                    );
                    loops.wake_window();
                });
            }
        }
    }

    /// Inspector data for the inspected session while the inspector is open. Live panels
    /// refresh every 500 ms; on-change panels ([`Panel::live`]) only when the view or the
    /// paused frame changes. Registers and inspection each run as their own task, one per
    /// session at a time, so a worker stalled on the previous selection never delays the
    /// new one (#45) and a slow worker never piles requests up.
    async fn inspector_loop(self) {
        let state = Arc::new(Mutex::new(InspectorKeys {
            registers: None,
            inspection: None,
            inspected_at: Instant::now(),
            last_view: None,
            cpu_model: None,
        }));
        let mut ticker = tick();
        loop {
            ticker.tick().await;
            if !self.inspector.load(Ordering::Acquire) {
                continue;
            }
            let selected = self.inspected.borrow().clone();
            // New inspector polls yield to explicit commands on this worker.
            if lock(&self.active_debug)
                .values()
                .any(|(target, _)| target.id == selected)
            {
                continue;
            }
            let generation = self.generation.load(Ordering::Acquire);
            let Ok(summary) = self.host.summary(&selected) else {
                continue;
            };
            let target = SessionTarget::from_summary(&summary);
            let telemetry = &summary.telemetry;
            let paused = telemetry.state == SessionState::Paused && !telemetry.playing;
            let key = paused.then(|| (target.clone(), telemetry.frames));
            let registers_due = {
                let mut keys = lock(&state);
                if key.is_none() {
                    keys.registers = None;
                }
                key.is_some() && key != keys.registers
            };
            if registers_due && self.begin("registers", &selected) {
                let (loops, state, selected, key) =
                    (self.clone(), state.clone(), selected.clone(), key.clone());
                let target = target.clone();
                tokio::spawn(async move {
                    let result = loops
                        .timed("registers", &selected, loops.host.registers(&selected, 0))
                        .await;
                    if let Ok(value) = result {
                        let mut update = lock(&loops.published);
                        if loops.current_reply(&target, generation, &value)
                            && target.is_current(&update.inspected, &update.sessions)
                        {
                            update.registers = Some((target, Arc::new(value)));
                            lock(&state).registers = key;
                        }
                    }
                });
            }
            let selection = lock(&self.inspection_selection).clone();
            let panel = selection.panel;
            let offset = selection.offset_for(&target);
            let cpu = selection.cpu_for(&target);
            let view_key = (target.clone(), selection, telemetry.frames);
            let due = {
                let keys = lock(&state);
                match &keys.inspection {
                    None => true,
                    Some((old_target, old_selection, frame)) => {
                        (old_target, old_selection) != (&target, &view_key.1)
                            || if panel.live() {
                                keys.inspected_at.elapsed() >= INSPECT_PERIOD
                            } else {
                                paused
                                    && (*frame != view_key.2
                                        || panel == Panel::Memory
                                            && offset != 0
                                            && keys.inspected_at.elapsed() >= INSPECT_PERIOD)
                            }
                    }
                }
            };
            if !due {
                continue;
            }
            let command = if panel == Panel::Cpu {
                Some(DebugCommand::Registers { core: cpu.core })
            } else {
                panel.command(offset)
            };
            let Some(command) = command else {
                let mut keys = lock(&state);
                keys.inspection = Some(view_key);
                keys.last_view = None;
                continue;
            };
            if !self.begin("inspection", &selected) {
                continue;
            }
            let (loops, state) = (self.clone(), state.clone());
            tokio::spawn(async move {
                let result: io::Result<Value> = loops
                    .timed("inspection", &selected, async {
                        let mut value =
                            loops.inspect(&target, panel, offset, cpu, &command).await?;
                        if panel == Panel::Cpu {
                            let known = lock(&state)
                                .cpu_model
                                .as_ref()
                                .filter(|(owner, _)| owner == &target)
                                .map(|(_, count)| *count);
                            let count = if let Some(count) = known {
                                Some(count)
                            } else {
                                let profile = loops
                                    .dispatch_debug(
                                        &target,
                                        &DebugCommand::SettingsGet {
                                            name: "is_new_3ds".into(),
                                        },
                                    )
                                    .await;
                                profile
                                    .ok()
                                    .filter(|reply| target.accepts_reply(reply))
                                    .and_then(|reply| {
                                        // Both pinned workers use two or four ARM11 cores from this boot setting.
                                        reply["value"].as_bool().map(|new| if new { 4 } else { 2 })
                                    })
                            };
                            if let Some(count) = count {
                                value["arm11_cores"] = count.into();
                                lock(&state).cpu_model = Some((target.clone(), count));
                            }
                        }
                        Ok(value)
                    })
                    .await;
                let reply = match result {
                    Ok(value) if loops.current_reply(&target, generation, &value) => Ok(value),
                    Ok(_) => return,
                    Err(error) => Err((error.kind(), error.to_string())),
                };
                let cached = {
                    let keys = lock(&state);
                    keys.inspection
                        .as_ref()
                        .filter(|(old_target, old_selection, _)| {
                            old_target == &target && old_selection == &view_key.1
                        })
                        .and(keys.last_view.as_ref())
                        .filter(|(previous, _)| previous == &reply)
                        .map(|(_, view)| view.clone())
                };
                let view = cached.unwrap_or_else(|| {
                    Arc::new(match &reply {
                        Ok(value) => Inspection::from_value(value, panel),
                        Err((kind, message)) => {
                            Inspection::failed(io::Error::new(*kind, message.clone()))
                        }
                    })
                });
                let mut update = lock(&loops.published);
                let current = lock(&loops.inspection_selection);
                let already_published = update
                    .inspection
                    .as_ref()
                    .is_some_and(|snapshot| Arc::ptr_eq(&snapshot.view, &view));
                let mut keys = lock(&state);
                keys.inspected_at = Instant::now();
                if loops.current(&target, generation)
                    && current.panel == panel
                    && current.offset_for(&target) == offset
                    && current.cpu_for(&target) == cpu
                    && (already_published
                        || update.publish_inspection(InspectionSnapshot {
                            target: Some(target),
                            panel,
                            offset: Some(offset),
                            cpu,
                            view: view.clone(),
                        }))
                {
                    keys.inspection = Some(view_key);
                    keys.last_view = Some((reply, view));
                    if !already_published {
                        loops.wake_window();
                    }
                }
            });
        }
    }

    async fn inspect(
        &self,
        target: &SessionTarget,
        panel: Panel,
        offset: u64,
        cpu: CpuQuery,
        command: &DebugCommand,
    ) -> io::Result<Value> {
        let mut value = self.dispatch_debug(target, command).await?;
        #[cfg(feature = "silvestris-ui")]
        if matches!(panel, Panel::Timeline | Panel::Ipc) {
            let status = self.dispatch_debug(target, &DebugCommand::Status).await?;
            if !target.accepts_reply(&status) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "Guest changed"));
            }
            value["subscriptions"] = status["events"].clone();
            if panel == Panel::Timeline {
                value["citrace"] = match self
                    .dispatch_debug(target, &DebugCommand::CitraceStatus)
                    .await
                {
                    Ok(reply) if target.accepts_reply(&reply) => reply,
                    Ok(_) => {
                        return Err(io::Error::new(io::ErrorKind::Interrupted, "Guest changed"))
                    }
                    Err(error) => serde_json::json!({"error": error.to_string()}),
                };
            }
        }
        #[cfg(feature = "silvestris-ui")]
        if panel == Panel::States {
            let paused = value["paused"] == true && value["state"] != "idle";
            for (key, command) in [
                ("movie", DebugCommand::MovieStatus),
                ("rewind", DebugCommand::RewindStatus),
                ("checkpoints", DebugCommand::States),
            ] {
                if key == "checkpoints" && !paused {
                    continue;
                }
                match self.dispatch_debug(target, &command).await {
                    Ok(reply) if target.accepts_reply(&reply) => value[key] = reply,
                    Ok(_) => {
                        return Err(io::Error::new(io::ErrorKind::Interrupted, "Guest changed"))
                    }
                    Err(error) => value[key] = serde_json::json!({"error": error.to_string()}),
                }
            }
            value["rewind_policy"] = self.host.policy_status()["rewind"].clone();
        }
        if panel == Panel::Cpu {
            let pc = value["registers"][15]
                .as_u64()
                .and_then(|pc| u32::try_from(pc).ok());
            let location = cpu
                .address
                .or_else(|| pc.map(|pc| (pc, value["cpsr"].as_u64().unwrap_or(0) & 32 != 0)));
            if let Some((address, thumb)) = location {
                // Keep the automatic preview inside the guest page containing
                // the PC. The neighboring page may not be mapped.
                const PAGE_SIZE: u32 = 4096;
                let command = DebugCommand::Disassemble {
                    address,
                    length: 64.min(PAGE_SIZE - address % PAGE_SIZE),
                    thumb,
                };
                match self.dispatch_debug(target, &command).await {
                    Ok(assembly) => value["disassembly"] = assembly,
                    Err(error) => {
                        value["disassembly_error"] = format!("0x{address:08x} · {error}").into();
                    }
                }
            } else {
                value["disassembly_error"] = "The worker did not return a program counter".into();
            }
            // The source around the shown code's DWARF line (#77), with the source
            // breakpoints so the inspector can mark and toggle lines.
            let source = &value["disassembly"]["source"];
            let location = source["file"].as_str().map(str::to_owned).zip(
                source["line"]
                    .as_u64()
                    .and_then(|line| u32::try_from(line).ok()),
            );
            if let Some((file, line)) = location {
                let excerpt = DebugCommand::SourceExcerpt {
                    file,
                    line,
                    context: 6,
                };
                for (key, command) in [
                    ("source_excerpt", excerpt),
                    ("source_breakpoints", DebugCommand::SourceBreakpoints),
                ] {
                    match self.dispatch_debug(target, &command).await {
                        Ok(reply) if target.accepts_reply(&reply) => value[key] = reply,
                        Ok(_) => {
                            return Err(io::Error::new(io::ErrorKind::Interrupted, "Guest changed"))
                        }
                        Err(error) => value[format!("{key}_error")] = error.to_string().into(),
                    }
                }
            }
            // The stopped frame's DWARF variables (#78); the worker refuses while running.
            if value["paused"] == true && !value["disassembly"]["source"].is_null() {
                let command = DebugCommand::InspectVariable {
                    core: cpu.core,
                    frame: 0,
                    name: None,
                    depth: 1,
                };
                match self.dispatch_debug(target, &command).await {
                    Ok(reply) if target.accepts_reply(&reply) => value["variables"] = reply,
                    Ok(_) => {
                        return Err(io::Error::new(io::ErrorKind::Interrupted, "Guest changed"))
                    }
                    Err(error) => value["variables_error"] = error.to_string().into(),
                }
            }
        }
        if panel == Panel::Memory {
            if let Some(address) = inspection::memory_address(offset) {
                let command = DebugCommand::ReadMemory {
                    address,
                    length: inspection::memory_length(address),
                };
                match self.dispatch_debug(target, &command).await {
                    Ok(bytes) if target.accepts_reply(&bytes) => value["memory_page"] = bytes,
                    Ok(_) => {
                        return Err(io::Error::new(
                            io::ErrorKind::Interrupted,
                            "Guest changed during memory read",
                        ))
                    }
                    Err(error) => {
                        value["memory_error"] = format!("0x{address:08x} · {error}").into()
                    }
                }
            }
        }
        Ok(value)
    }

    /// Exclusive audio follows the selection, latest selection wins. Each hand-off runs as
    /// its own task, so one stalled worker never delays focus moving to another (#45);
    /// [`Supervisor::focus_audio`] orders hand-offs per worker. A failed hand-off is retried
    /// after a second unless the selection moves on first.
    async fn audio_focus_loop(self) {
        if !self.host.allows_control() {
            return;
        }
        let mut selection = self.selected.subscribe();
        // Last target requested and whether it has failed since.
        let requested = Arc::new(Mutex::new((String::new(), false)));
        let failed_wake = Arc::new(tokio::sync::Notify::new());
        loop {
            let target = selection.borrow_and_update().clone();
            let retry = {
                let mut requested = lock(&requested);
                let start = !target.is_empty() && (requested.0 != target || requested.1);
                if start {
                    *requested = (target.clone(), false);
                }
                start
            };
            if retry && self.begin("audio focus", &target) {
                let (loops, requested, wake) =
                    (self.clone(), requested.clone(), failed_wake.clone());
                tokio::spawn(async move {
                    let result = loops
                        .timed(
                            "audio focus",
                            &target,
                            loops.host.focus_audio(&target, true),
                        )
                        .await;
                    if result.is_err() {
                        let mut requested = lock(&requested);
                        if requested.0 == target {
                            requested.1 = true;
                            wake.notify_one();
                        }
                    }
                });
            }
            let failed = lock(&requested).1;
            tokio::select! {
                changed = selection.changed() => if changed.is_err() { return },
                // A failure: wait a second, unless the selection moves on first.
                () = failed_wake.notified(), if !failed => {
                    tokio::select! {
                        changed = selection.changed() => if changed.is_err() { return },
                        () = tokio::time::sleep(Duration::from_secs(1)) => {}
                    }
                }
                () = tokio::time::sleep(Duration::from_secs(1)), if failed => {}
            }
        }
    }

    /// Selects `id` and asks [`Loops::show_selected`] to show it.
    fn select(&self, id: String) {
        // Under the same lock the loop reads both with, so it never shows a stale id.
        let mut update = lock(&self.published);
        update.selected = id;
        self.reveal.store(true, Ordering::Release);
    }

    /// Outside a split, a newly chosen selection is shown; this goes through the shared
    /// workspace operation so MCP sees the same revision. A split is never collapsed by
    /// selection, and an unchanged selection never overrides the committed workspace.
    /// A session that vanished meanwhile is refused and retried next tick.
    fn show_selected(&self, selected: &str, reveal: bool) -> bool {
        use lotus_session::workspace::{Layout, Operation};
        let status = self.host.workspace();
        let shown = match &status.snapshot.layout {
            Layout::Split { .. } => true,
            Layout::Single { session, .. } => session == selected,
            Layout::Empty => selected.is_empty(),
        };
        let snapshot = if !reveal || shown {
            status.snapshot
        } else {
            let single = Operation::Single {
                session: selected.to_string(),
            };
            self.host
                .update_workspace(&single, None, Actor::Desktop)
                .unwrap_or_else(|_| {
                    self.reveal.store(true, Ordering::Release);
                    status.snapshot
                })
        };
        let mut update = lock(&self.published);
        let changed = update.workspace != snapshot;
        if changed {
            update.workspace = snapshot;
        }
        changed
    }

    /// Returns false once the window side has gone away.
    fn drain_commands(&self, receiver: &mpsc::Receiver<Command>) -> bool {
        for _ in 0..32 {
            let command = match receiver.try_recv() {
                Ok(command) => command,
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => return false,
            };
            if let Command::Select(id) = command {
                self.select(id);
                continue;
            }
            if let Command::Inspect(tile) = command {
                // Validated against the workspace on the next publish.
                lock(&self.published).inspect_tile = tile;
                continue;
            }
            if let Command::DebugAt {
                target,
                panel,
                command,
            } = command
            {
                self.start_debug(target, panel, DebugAction::Native(command));
                continue;
            }
            if let Command::PatchMemory {
                target,
                command,
                original,
            } = command
            {
                self.start_debug(
                    target,
                    Panel::Memory,
                    DebugAction::PatchMemory(command, original),
                );
                continue;
            }
            if let Command::ScanAt {
                target,
                command,
                generation,
            } = command
            {
                self.start_debug(
                    target,
                    Panel::Memory,
                    DebugAction::ScanAt(command, generation),
                );
                continue;
            }
            if let Command::KernelAt {
                target,
                process,
                thread,
                command,
            } = command
            {
                self.start_debug(
                    target,
                    Panel::Threads,
                    DebugAction::KernelAt(command, process, thread),
                );
                continue;
            }
            if let Command::CompareGpuDraws { a, b } = command {
                self.start_debug(
                    b.target.clone(),
                    Panel::Gpu,
                    DebugAction::CompareGpuDraws { a, b },
                );
                continue;
            }
            if let Command::PreviewGpuTexture { draw, resource } = command {
                self.start_debug(
                    draw.target.clone(),
                    Panel::Gpu,
                    DebugAction::PreviewGpuTexture { draw, resource },
                );
                continue;
            }
            if let Command::CancelDebug(id) = command {
                self.cancel_debug(id);
                continue;
            }
            if let Command::Gdb { target, action } = command {
                self.request_gdb(target, action);
                continue;
            }
            let trace_generation = matches!(command, Command::OpenTrace { .. })
                .then(|| self.result_generation.fetch_add(1, Ordering::AcqRel) + 1);
            self.pending.fetch_add(1, Ordering::AcqRel);
            let loops = self.clone();
            tokio::spawn(async move {
                let result = loops.execute(command, trace_generation).await;
                let mut update = lock(&loops.published);
                match result {
                    Ok(()) => update.error.clear(),
                    Err(error) => update.error = error.to_string(),
                }
                loops.pending.fetch_sub(1, Ordering::AcqRel);
                loops.wake_window();
            });
        }
        true
    }

    fn request_gdb(&self, target: SessionTarget, action: GdbAction) {
        let gdb_target = lotus_gdb::Target::from(&target);
        if !gdb_target.current(&self.host) {
            return;
        }
        {
            let mut update = lock(&self.published);
            if matches!(
                update.gdb_feedback.get(&target),
                Some(GdbFeedback::Pending(_))
            ) {
                return;
            }
            update
                .gdb_feedback
                .insert(target.clone(), GdbFeedback::Pending(action));
            self.wake_window();
        }
        let loops = self.clone();
        tokio::spawn(async move {
            let result = match action {
                GdbAction::Start { port } => {
                    loops.gdb.start(gdb_target.clone(), port).await.map(|_| ())
                }
                GdbAction::Stop => loops.gdb.stop(&gdb_target).await,
                GdbAction::Status => loops.gdb.status(&gdb_target).map(|_| ()),
            };
            let mut update = lock(&loops.published);
            if gdb_target.current(&loops.host) && target.resolve(&update.sessions).is_some() {
                match result {
                    Ok(()) => {
                        update.gdb_feedback.remove(&target);
                    }
                    Err(error) => {
                        let feedback = GdbFeedback::Failed {
                            kind: error.kind(),
                            message: error.to_string(),
                        };
                        update.gdb_feedback.insert(target, feedback);
                    }
                }
                loops.wake_window();
            }
        });
    }

    fn start_debug(&self, target: SessionTarget, panel: Panel, action: DebugAction) {
        let id = self.debug_sequence.fetch_add(1, Ordering::Relaxed);
        let (operation, requires_control) = match &action {
            DebugAction::Native(command)
            | DebugAction::PatchMemory(command, _)
            | DebugAction::ScanAt(command, _)
            | DebugAction::KernelAt(command, _, _) => (
                serde_json::to_value(command)
                    .ok()
                    .and_then(|value| value["operation"].as_str().map(str::to_owned))
                    .unwrap_or_default(),
                debug_requires_control(command),
            ),
            DebugAction::CompareGpuDraws { .. } => ("compare_draws".into(), false),
            DebugAction::PreviewGpuTexture { .. } => ("preview_saved_texture".into(), false),
        };
        let mut update = lock(&self.published);
        let mut active = lock(&self.active_debug);
        let allowed = active.len() < DEBUG_IN_FLIGHT
            && active
                .values()
                .filter(|(waiting, _)| waiting.id == target.id)
                .count()
                < DEBUG_PER_SESSION;
        let action = Arc::new(action);
        if panel == Panel::Result {
            self.result_generation.fetch_add(1, Ordering::AcqRel);
            if update
                .inspection
                .as_ref()
                .is_some_and(|item| item.target.is_none())
            {
                update.inspection = None;
            }
        }
        if update.debug_requests.len() == DEBUG_HISTORY {
            // The in-flight cap leaves space for completed entries to be evicted.
            let evict = update
                .debug_requests
                .iter()
                .position(|item| !matches!(item.status, DebugStatus::Running))
                .expect("bounded debugger queue has completed entries");
            Arc::make_mut(&mut update.debug_requests).remove(evict);
        }
        Arc::make_mut(&mut update.debug_requests).push_back(DebugRequest {
            id,
            target: target.clone(),
            panel,
            action: action.clone(),
            operation,
            requires_control,
            status: if allowed {
                DebugStatus::Running
            } else {
                DebugStatus::Failed {
                    kind: io::ErrorKind::WouldBlock,
                    message: "Debugger queue is full".into(),
                }
            },
        });
        self.wake_window();
        if !allowed {
            return;
        }
        let cancellation = DebugCancellation::default();
        active.insert(id, (target.clone(), cancellation.clone()));
        drop(active);
        drop(update);
        let loops = self.clone();
        tokio::spawn(async move {
            let status = loops.run_debug(&target, panel, action, cancellation).await;
            let mut update = lock(&loops.published);
            if let Some(request) = Arc::make_mut(&mut update.debug_requests)
                .iter_mut()
                .find(|request| request.id == id && matches!(request.status, DebugStatus::Running))
            {
                request.status = status;
                loops.wake_window();
            }
            lock(&loops.active_debug).remove(&id);
        });
    }

    fn cancel_debug(&self, id: u64) {
        let mut update = lock(&self.published);
        if let Some(request) = Arc::make_mut(&mut update.debug_requests)
            .iter_mut()
            .find(|request| request.id == id && matches!(request.status, DebugStatus::Running))
        {
            let mut active = lock(&self.active_debug);
            if let Some((_, cancellation)) = active.get(&id) {
                let dispatched = cancellation.cancel();
                if !dispatched {
                    active.remove(&id);
                }
                request.status = DebugStatus::Cancelled { dispatched };
                self.wake_window();
            }
        }
    }

    async fn dispatch_debug(
        &self,
        target: &SessionTarget,
        command: &DebugCommand,
    ) -> io::Result<Value> {
        self.host
            .debug_at(
                &target.id,
                target.created_unix_ms,
                target.epoch,
                command,
                Actor::Desktop,
            )
            .await
    }

    fn target_exists(&self, target: &SessionTarget) -> bool {
        self.host
            .summary(&target.id)
            .is_ok_and(|summary| target.resolve(std::slice::from_ref(&summary)).is_some())
    }

    async fn run_debug(
        &self,
        target: &SessionTarget,
        panel: Panel,
        action: Arc<DebugAction>,
        cancellation: DebugCancellation,
    ) -> DebugStatus {
        if !self.target_exists(target) {
            return DebugStatus::Expired;
        }
        use lotus_session::supervisor::DebugPrecondition;
        let reply = match &*action {
            DebugAction::Native(command)
            | DebugAction::PatchMemory(command, _)
            | DebugAction::ScanAt(command, _)
            | DebugAction::KernelAt(command, _, _) => {
                let precondition = match &*action {
                    DebugAction::PatchMemory(_, original) => {
                        DebugPrecondition::MemoryBytes(original)
                    }
                    DebugAction::ScanAt(_, generation) => {
                        DebugPrecondition::ScanGeneration(*generation)
                    }
                    DebugAction::KernelAt(_, process, thread) => DebugPrecondition::Thread {
                        process: *process,
                        thread: *thread,
                    },
                    _ if matches!(
                        (panel, command),
                        (
                            Panel::Cpu,
                            DebugCommand::Step { .. }
                                | DebugCommand::StepOver { .. }
                                | DebugCommand::StepOut { .. }
                                | DebugCommand::SourceStep { .. }
                                | DebugCommand::RunTo { .. }
                                | DebugCommand::ReverseStep { .. }
                                | DebugCommand::WriteRegister { .. }
                        ) | (
                            Panel::States,
                            DebugCommand::SaveState { .. }
                                | DebugCommand::LoadState { .. }
                                | DebugCommand::ReverseStep { .. }
                                | DebugCommand::ReverseContinue
                        ) | (
                            Panel::Timeline,
                            DebugCommand::CitraceStart | DebugCommand::CitraceReplay
                        )
                    ) =>
                    {
                        DebugPrecondition::Paused
                    }
                    _ => DebugPrecondition::None,
                };
                self.host
                    .debug_at_cancellable(
                        &target.id,
                        (target.created_unix_ms, target.epoch),
                        command,
                        Actor::Desktop,
                        &cancellation,
                        precondition,
                    )
                    .await
            }
            DebugAction::CompareGpuDraws { .. } | DebugAction::PreviewGpuTexture { .. } => {
                Ok(Value::Null)
            }
        };
        let status = match reply {
            Ok(value)
                if cancellation.check().is_ok()
                    && target.accepts_reply(&value)
                    && self.target_exists(target) =>
            {
                let loops = self.clone();
                let target = target.clone();
                tokio::task::spawn_blocking(move || match &*action {
                    DebugAction::Native(command)
                    | DebugAction::PatchMemory(command, _)
                    | DebugAction::ScanAt(command, _)
                    | DebugAction::KernelAt(command, _, _) => {
                        loops.format_debug(&target, command, value, &cancellation)
                    }
                    DebugAction::CompareGpuDraws { a, b } => {
                        if a.target != target || b.target != target || a.draw == b.draw {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidInput,
                                "Choose two different snapshots from this guest",
                            ));
                        }
                        let first = loops.load_draw_capture(a, &cancellation).map_err(|err| {
                            io::Error::new(err.kind(), format!("Draw A ({}) · {err}", a.draw))
                        })?;
                        let second = loops.load_draw_capture(b, &cancellation).map_err(|err| {
                            io::Error::new(err.kind(), format!("Draw B ({}) · {err}", b.draw))
                        })?;
                        let view = Inspection::compare_draws(&first, &second, target.epoch);
                        cancellation.check()?;
                        Ok((view, None))
                    }
                    DebugAction::PreviewGpuTexture { draw, resource } => {
                        let capture = loops.load_draw_capture(draw, &cancellation)?;
                        let texture = &capture["resources"][*resource];
                        let layout = crate::pica_texture::Layout::from_resource(texture)?;
                        let pixels = layout.decode(texture, &cancellation)?;
                        let mut view = Inspection::from_value(
                            &serde_json::json!({"capture": capture}),
                            Panel::Result,
                        );
                        view.source = format!(
                            "Saved texture {} · draw {} · epoch {}",
                            resource, draw.draw, target.epoch
                        );
                        view.draw_artifact = Some(draw.clone());
                        cancellation.check()?;
                        Ok((view, Some(DebugImage::new(&target, pixels))))
                    }
                })
                .await
                .map_err(io::Error::other)
                .and_then(|result| result)
            }
            Ok(_) => return DebugStatus::Expired,
            Err(error) => Err(error),
        };
        if !self.target_exists(target) {
            return DebugStatus::Expired;
        }
        match status {
            Ok((view, image)) => DebugStatus::Finished {
                view: Arc::new(view),
                image: image.map(Arc::new),
            },
            Err(error) => DebugStatus::Failed {
                kind: error.kind(),
                message: error.to_string(),
            },
        }
    }

    fn load_draw_capture(
        &self,
        artifact: &DrawArtifact,
        cancellation: &DebugCancellation,
    ) -> io::Result<Value> {
        let bytes = self.host.read_debug_artifact(
            &artifact.target.id,
            &artifact.uri,
            16 << 20,
            cancellation,
        )?;
        cancellation.check()?;
        let capture: Value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        cancellation.check()?;
        if capture["draw"].as_u64() != Some(artifact.draw) {
            return Err(io::Error::other(
                "Capture artifact does not match the requested draw",
            ));
        }
        Ok(capture)
    }

    fn format_debug(
        &self,
        target: &SessionTarget,
        command: &DebugCommand,
        mut value: Value,
        cancellation: &DebugCancellation,
    ) -> io::Result<(Inspection, Option<DebugImage>)> {
        cancellation.check()?;
        let mut draw_artifact = None;
        if let DebugCommand::GpuDraw { draw } | DebugCommand::ShaderTrace { draw, .. } = command {
            let artifact = &value["artifacts"][0];
            let uri = artifact["uri"]
                .as_str()
                .filter(|_| artifact["session"].as_str() == Some(&target.id))
                .ok_or_else(|| io::Error::other("Capture artifact unavailable for this session"))?;
            let artifact = DrawArtifact {
                target: target.clone(),
                draw: *draw,
                uri: uri.to_owned(),
            };
            let capture = self.load_draw_capture(&artifact, cancellation)?;
            if matches!(command, DebugCommand::ShaderTrace { vertex, .. }
                    if capture["vertex"].as_u64() != Some(u64::from(*vertex)))
            {
                return Err(io::Error::other(
                    "Capture artifact does not match the requested vertex",
                ));
            }
            if matches!(command, DebugCommand::GpuDraw { .. }) && capture["registers"].is_array() {
                draw_artifact = Some(artifact);
            }
            value["capture"] = capture;
        }
        let mut image = None;
        if matches!(command, DebugCommand::Surface { .. }) {
            if let (Some(uri), Some(width), Some(height)) = (
                value["artifacts"][0]["uri"].as_str(),
                value["width"].as_u64(),
                value["height"].as_u64(),
            ) {
                if width == 0 || height == 0 || width > 1024 || height > 1024 {
                    return Err(io::Error::other("invalid surface image bounds"));
                }
                let size = (width * height * 4) as usize;
                let bytes = self
                    .host
                    .read_debug_artifact(&target.id, uri, size, cancellation)?;
                let pixels = image::RgbaImage::from_raw(width as u32, height as u32, bytes)
                    .filter(|pixels| pixels.as_raw().len() == size)
                    .ok_or_else(|| io::Error::other("invalid surface image bounds"))?;
                image = Some(DebugImage::new(target, pixels));
            }
        }
        cancellation.check()?;
        let mut view = Inspection::from_value(&value, Panel::Result);
        view.draw_artifact = draw_artifact;
        view.guest_actions(command, &value);
        if matches!(
            command,
            DebugCommand::BuildStatus { .. }
                | DebugCommand::CompareBuilds { .. }
                | DebugCommand::Scan { .. }
                | DebugCommand::ScanNarrow { .. }
                | DebugCommand::ScanResults { .. }
                | DebugCommand::PointerChain { .. }
                | DebugCommand::RewindConfigure { .. }
                | DebugCommand::RewindStatus
                | DebugCommand::MovieRecord { .. }
                | DebugCommand::MoviePlay { .. }
                | DebugCommand::MovieStop
                | DebugCommand::MovieStatus
                | DebugCommand::EventsConfigure { .. }
                | DebugCommand::Events { .. }
                | DebugCommand::CitraceStart
                | DebugCommand::CitraceStop
                | DebugCommand::CitraceStatus
                | DebugCommand::CitraceReplay
                | DebugCommand::ThreadRegisters { .. }
                | DebugCommand::WriteThreadRegister { .. }
                | DebugCommand::Backtrace { .. }
                | DebugCommand::Handles
                | DebugCommand::Deadlocks
                | DebugCommand::Processes
                | DebugCommand::Threads
        ) {
            view.data = Some(Arc::new(value));
        }
        Ok((view, image))
    }

    async fn execute(&self, command: Command, trace_generation: Option<u64>) -> io::Result<()> {
        let host = &self.host;
        let actor = Actor::Desktop;
        match command {
            Command::Create { kind, asset } => {
                let info = host.create(kind, asset.as_deref(), actor).await?;
                self.select(info.id.clone());
                if info.asset.is_some() {
                    host.run(&info.id, actor).await?;
                }
            }
            Command::Load { target, asset } => {
                let (info, epoch) = host
                    .load_at(
                        &target.id,
                        target.created_unix_ms,
                        target.epoch,
                        &asset,
                        actor,
                    )
                    .await?;
                host.run_at(&info.id, info.created_unix_ms, epoch, actor)
                    .await?;
            }
            Command::OpenFile { target, path } => {
                let asset = host.approve_local_asset(&path)?;
                let session = match target {
                    OpenTarget::Existing(target) => {
                        let (info, epoch) = host
                            .load_at(
                                &target.id,
                                target.created_unix_ms,
                                target.epoch,
                                &asset,
                                actor,
                            )
                            .await?;
                        // A reset between load and run must not autoplay unrelated
                        // content in this console.
                        host.run_at(&info.id, info.created_unix_ms, epoch, actor)
                            .await?;
                        info.id
                    }
                    OpenTarget::New => {
                        let kind = SessionKind::Secondary { parent: None };
                        let info = host.create(kind, Some(&asset), actor).await?;
                        host.run(&info.id, actor).await?;
                        info.id
                    }
                };
                self.select(session);
            }
            Command::Select(_) | Command::Inspect(_) => {}
            Command::DebugAt { .. }
            | Command::PatchMemory { .. }
            | Command::ScanAt { .. }
            | Command::KernelAt { .. }
            | Command::CompareGpuDraws { .. }
            | Command::PreviewGpuTexture { .. }
            | Command::CancelDebug(_)
            | Command::Gdb { .. } => {
                unreachable!("dispatched by drain_commands")
            }
            #[cfg(feature = "silvestris-ui")]
            Command::ExportTrace { target, uri, path } => {
                let host = self.host.clone();
                tokio::task::spawn_blocking(move || {
                    if !host
                        .debug_target_current(&target.id, (target.created_unix_ms, target.epoch))
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::NotFound,
                            "Guest changed before export",
                        ));
                    }
                    let data = host.read_debug_artifact(
                        &target.id,
                        &uri,
                        lotus_session::artifacts::MAX_ARTIFACT_BYTES as usize,
                        &DebugCancellation::default(),
                    )?;
                    let mut file = std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(path)?;
                    std::io::Write::write_all(&mut file, &data)
                })
                .await
                .map_err(io::Error::other)??;
            }
            Command::OpenTrace { path } => {
                let view = tokio::task::spawn_blocking(move || Inspection::load_trace(&path)).await;
                let mut update = lock(&self.published);
                if trace_generation == Some(self.result_generation.load(Ordering::Acquire))
                    && lock(&self.inspection_selection).panel == Panel::Result
                {
                    update.publish_inspection(InspectionSnapshot {
                        target: None,
                        panel: Panel::Result,
                        offset: None,
                        cpu: Default::default(),
                        view: Arc::new(view.map_err(io::Error::other)??),
                    });
                }
            }
            Command::Play(id) => host.run(&id, actor).await?,
            Command::Pause(id) => {
                host.pause(&id, actor).await?;
            }
            Command::Step(id) => {
                host.advance(&id, 1, actor).await?;
            }
            Command::Reset(id) => {
                host.reset(&id, actor).await?;
            }
            Command::Stop(id) => host.stop(&id, actor).await?,
            Command::Abort(id) => host.abort(&id, actor).await?,
            Command::Workspace(operation) => {
                let snapshot = host.update_workspace(&operation, None, actor)?;
                lock(&self.published).workspace = snapshot;
            }
            Command::WorkspaceAt(operation, revision) => {
                let snapshot = match host.update_workspace(&operation, Some(revision), actor) {
                    Ok(snapshot) => snapshot,
                    Err(error) => {
                        let mut update = lock(&self.published);
                        let sequence = update
                            .workspace_rejection
                            .as_ref()
                            .map_or(1, |rejection| rejection.sequence + 1);
                        update.workspace_rejection = Some(WorkspaceRejection {
                            sequence,
                            message: error.to_string(),
                        });
                        return Err(error);
                    }
                };
                let mut update = lock(&self.published);
                if let lotus_session::workspace::Layout::Single { session, .. } = &snapshot.layout {
                    // A desktop drop returning to single view also selects the remaining
                    // tile, but only after the revision check succeeds.
                    update.selected.clone_from(session);
                    self.reveal.store(false, Ordering::Release);
                }
                update.workspace = snapshot;
            }
            Command::WorkspaceResolved(resolved) => host.report_workspace_resolved(resolved),
        }
        Ok(())
    }

    async fn serve_mcp(self) {
        let server = windowed_mcp(self.gdb.clone());
        let link = match server.serve(rmcp::transport::stdio()).await {
            Ok(service) => {
                lock(&self.published).mcp = McpLink::Attached;
                let _ = service.waiting().await;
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
