//! Controller startup, the public handle and shutdown.

use std::io;
use std::path::PathBuf;

use std::sync::mpsc;

use super::audio_focus_follower::AudioFocusFollower;
use super::command_executor::CommandExecutor;
use super::inspector_poller::InspectorPoller;
use super::preview_scheduler::PreviewScheduler;
use super::windowed_mcp;
use super::Arc;
use super::AtomicBool;
use super::AtomicU64;
use super::AtomicUsize;
use super::Command;
use super::ControllerHandle;
use super::Controllers;
use super::DesktopController;
use super::HostConfig;
use super::InputRouting;
use super::InspectionSelection;
use super::LocalHost;
use super::Loops;
use super::LotusServer;
use super::McpMode;
use super::Mutex;
use super::Ordering;
use super::Panel;
use super::Presence;
use super::Supervisor;
use super::UiMetrics;
use super::Update;
use super::VisibleSet;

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
        let (runtime, host, local) = start_host(config, mcp, ownership)?;
        host.start_asset_refresh();
        // A desktop host has a window; previews follow what its workspace shows. The window
        // replaces these defaults with the saved ones.
        host.enable_workspace(lotus_session::workspace::SplitDefaults::default());
        let assembled = assemble_controller(&host, runtime, mcp, local)?;
        let (
            routing,
            sender,
            latest,
            window_updates,
            inspector,
            inspection_tx,
            presence,
            ui,
            preview_visible,
            visible,
            shutdown,
            shutdown_complete,
            gdb,
            thread,
        ) = (
            assembled.routing,
            assembled.sender,
            assembled.latest,
            assembled.window_updates,
            assembled.inspector,
            assembled.inspection_tx,
            assembled.presence,
            assembled.ui,
            assembled.preview_visible,
            assembled.visible,
            assembled.shutdown,
            assembled.shutdown_complete,
            assembled.gdb,
            assembled.thread,
        );
        let handle = assembled.handle;
        let root = assembled.root;
        let shutdown_rx = assembled.shutdown_rx;
        Ok(Self {
            routing,
            commands: sender,
            latest,
            window_updates,
            inspector,
            inspection_tx,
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
            shutdown_report_rx: Arc::new(Mutex::new(Some(shutdown_rx))),
            shutdown_complete,
        })
    }

    /// Cloned ends for the window; the controller keeps owning the thread.
    #[must_use]
    pub(crate) fn handle(&self) -> ControllerHandle {
        ControllerHandle::from_controller(self)
    }

    /// Replace the inspector loop's selection (F4). The full value
    /// (panel, per-target offset and CPU query) is replaced atomically;
    /// the loop picks up the newest selection and drops stale replies.
    pub fn select_inspection(&self, selection: InspectionSelection) {
        self.inspection_tx.send_replace(selection);
    }

    /// The current inspector selection (the loop's newest value).
    #[must_use]
    pub fn inspection_selection(&self) -> InspectionSelection {
        self.inspection_tx.borrow().clone()
    }

    pub(crate) fn preview_visible_arc(&self) -> Arc<AtomicBool> {
        self.preview_visible.clone()
    }

    pub(crate) fn visible_arc(&self) -> Arc<Mutex<VisibleSet>> {
        self.visible.clone()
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

    pub(crate) fn shutdown_flag_arc(&self) -> Arc<AtomicBool> {
        self.shutdown.clone()
    }

    pub(crate) fn shutdown_rx_arc(&self) -> Arc<Mutex<Option<crate::shutdown::ShutdownReceiver>>> {
        self.shutdown_report_rx.clone()
    }

    /// Run the controller shutdown sequence on the supervisor thread
    /// (Quitting state, stop accepting, close GDB and host, clear state,
    /// release the root last — E2) and return its report receiver.
    pub fn shutdown(&self) -> crate::shutdown::ShutdownReceiver {
        self.handle().shutdown()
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
}

/// The controller thread exits through its shutdown sequence, which
/// clears `host-state.json` before releasing the storage root — so by
/// the time the join returns, no successor can publish state under this
/// path and the root is free. Dropping without that sequence having run
/// (thread panic, or an exit path that skipped the tail) is a bug.
#[cfg(debug_assertions)]
fn report_unordered_shutdown() {
    debug_assert!(false, "controller dropped without an orderly shutdown");
}

#[cfg(not(debug_assertions))]
fn report_unordered_shutdown() {
    tracing::error!("controller dropped without an orderly shutdown");
}

impl Drop for DesktopController {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            drop(thread.join());
        }
        if !self.shutdown_complete.load(Ordering::Acquire) {
            report_unordered_shutdown();
        }
    }
}

/// Start the supervisor, claiming the storage root when the launcher
/// already owns it.
fn start_supervisor(
    config: HostConfig,
    ownership: Option<lotus_session::root_lock::HostLock>,
) -> io::Result<Arc<Supervisor>> {
    Ok(Arc::new(match ownership {
        Some(ownership) => Supervisor::new_owned(config, ownership)?,
        None => Supervisor::new(config)?,
    }))
}

/// Spawn the supervisor thread running the controller loops.
fn spawn_supervisor_thread(
    runtime: tokio::runtime::Runtime,
    context: Loops,
    receiver: mpsc::Receiver<Command>,
    mcp: McpMode,
    local: Option<LocalHost>,
    background: BackgroundLoops,
) -> io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("lotus-supervisor".into())
        .spawn(move || {
            runtime.block_on(context.run(receiver, mcp, local, background));
        })
}

/// Listen on the shared-host endpoint. The endpoint may only clear a
/// stale socket/pipe while the root is ours, which the supervisor has
/// just established.
fn listen_endpoint(
    endpoint: Option<crate::shared_host::Endpoint>,
    runtime: &tokio::runtime::Runtime,
    host: &Supervisor,
) -> io::Result<Option<LocalHost>> {
    let Some(endpoint) = endpoint else {
        return Ok(None);
    };
    let _runtime = runtime.enter();
    // A stale socket/pipe may only be cleared under the root lock.
    debug_assert!(host.owns_root(), "listen requires the claimed root");
    #[cfg(windows)]
    let listener = endpoint.listen(crate::local_mcp::PipeInstance::First)?;
    #[cfg(unix)]
    let listener = endpoint.listen()?;
    Ok(Some((endpoint, listener)))
}

/// The audio-focus follower loop, sharing the operation slots.
fn build_follower(
    host: &Arc<Supervisor>,
    selected: tokio::sync::watch::Receiver<String>,
    slots: super::operation::OperationSlots,
) -> AudioFocusFollower {
    AudioFocusFollower {
        host: host.clone(),
        selected,
        slots,
    }
}

/// The preview scheduler loop, sharing the operation slots.
fn build_scheduler(shared: &LoopShared, preview_sequence: Arc<AtomicU64>) -> PreviewScheduler {
    PreviewScheduler {
        host: shared.host.clone(),
        preview_visible: shared.preview_visible.clone(),
        published: shared.published.clone(),
        visible: shared.visible.clone(),
        preview_sequence,
        slots: shared.slots.clone(),
        window_updates: shared.window_updates.clone(),
    }
}

/// The first published snapshot: host limits and the committed workspace.
fn initial_update(host: &Supervisor) -> Arc<Mutex<Update>> {
    Arc::new(Mutex::new(Update {
        max_sessions: host.max_sessions(),
        control: host.allows_control(),
        workspace: host.workspace().snapshot,
        ..Update::default()
    }))
}

/// Device routing and the GDB manager for one host.
fn start_input_stack(
    host: &Arc<Supervisor>,
    runtime: &tokio::runtime::Runtime,
    shutdown: Arc<AtomicBool>,
) -> (
    Arc<InputRouting>,
    Option<Arc<Controllers>>,
    Arc<lotus_gdb::Manager>,
) {
    let routing = InputRouting::new(host.clone());
    let controllers = Controllers::start(routing.clone(), shutdown);
    let gdb = Arc::new(lotus_gdb::Manager::with_runtime(
        host.clone(),
        runtime.handle().clone(),
    ));
    (routing, controllers, gdb)
}

/// The published policy is authoritative for the handshake; recompute
/// only when no Starting document is visible yet.
pub(super) fn served_policy(host: &Supervisor) -> crate::shared_host::RequestPolicy {
    crate::shared_host::read_state(&host.config().storage_root)
        .map(|document| document.policy)
        .unwrap_or_else(|| {
            crate::shared_host::RequestPolicy::of(
                host.config(),
                crate::shared_host::BackendKind::Custom,
            )
        })
}

/// Handles every background loop shares with the status ticker.
struct LoopShared {
    host: Arc<Supervisor>,
    published: Arc<Mutex<Update>>,
    window_updates: tokio::sync::watch::Sender<()>,
    preview_visible: Arc<AtomicBool>,
    visible: Arc<Mutex<VisibleSet>>,
    slots: super::operation::OperationSlots,
}

/// The inspector poller loop, sharing the common handles.
fn build_poller(
    shared: &LoopShared,
    inspected: tokio::sync::watch::Receiver<String>,
    inspection_selection: tokio::sync::watch::Receiver<InspectionSelection>,
    generation: Arc<AtomicU64>,
    active_debug: Arc<Mutex<super::ActiveDebug>>,
    inspector: Arc<AtomicBool>,
) -> InspectorPoller {
    InspectorPoller {
        host: shared.host.clone(),
        published: shared.published.clone(),
        window_updates: shared.window_updates.clone(),
        preview_visible: shared.preview_visible.clone(),
        inspected,
        inspection_selection,
        generation,
        active_debug,
        inspector,
        slots: shared.slots.clone(),
    }
}

/// The command executor the status ticker drives each tick.
fn build_executor(ch: &StartChannels, shared: &LoopShared) -> CommandExecutor {
    CommandExecutor {
        host: shared.host.clone(),
        gdb: ch.gdb.clone(),
        published: shared.published.clone(),
        window_updates: shared.window_updates.clone(),
        preview_visible: shared.preview_visible.clone(),
        pending: ch.pending.clone(),
        result_generation: ch.result_generation.clone(),
        debug_sequence: ch.debug_sequence.clone(),
        active_debug: ch.active_debug.clone(),
        reveal: ch.reveal.clone(),
        inspection_selection: ch.inspection_rx.clone(),
    }
}

/// Runtime, supervisor (root claimed) and the shared-host endpoint.
fn start_host(
    config: HostConfig,
    mcp: McpMode,
    ownership: Option<lotus_session::root_lock::HostLock>,
) -> io::Result<(tokio::runtime::Runtime, Arc<Supervisor>, Option<LocalHost>)> {
    let runtime = tokio::runtime::Runtime::new()?;
    let endpoint = if mcp == McpMode::Shared {
        Some(crate::shared_host::Endpoint::for_config(&config)?)
    } else {
        None
    };
    let host = start_supervisor(config, ownership)?;
    // The endpoint may only clear a stale socket/pipe while the root is
    // ours, which the supervisor has just established.
    let local = listen_endpoint(endpoint, &runtime, &host)?;
    Ok((runtime, host, local))
}

/// Handles every background loop shares with the status ticker.
fn build_shared(
    host: &Arc<Supervisor>,
    published: &Arc<Mutex<Update>>,
    window_updates: tokio::sync::watch::Sender<()>,
    preview_visible: &Arc<AtomicBool>,
    visible: &Arc<Mutex<VisibleSet>>,
    slots: super::operation::OperationSlots,
) -> LoopShared {
    LoopShared {
        host: host.clone(),
        published: published.clone(),
        window_updates,
        preview_visible: preview_visible.clone(),
        visible: visible.clone(),
        slots,
    }
}

/// Remaining `Loops` fields not shared with the background loops.
struct ContextTail {
    controllers: Option<Arc<Controllers>>,
    ui: Arc<UiMetrics>,
    presence: Arc<Presence>,
    generation: Arc<AtomicU64>,
    active_debug: Arc<Mutex<super::ActiveDebug>>,
    preview_sequence: Arc<AtomicU64>,
    shutdown: Arc<AtomicBool>,
    shutdown_report:
        Arc<Mutex<Option<tokio::sync::oneshot::Sender<crate::shutdown::ControllerShutdown>>>>,
    shutdown_complete: Arc<AtomicBool>,
    activation: Arc<AtomicU64>,
    serve_shutdown: crate::shared_host::serve::ShutdownSignal,
    selected: tokio::sync::watch::Sender<String>,
    inspected: tokio::sync::watch::Sender<String>,
    gdb: Arc<lotus_gdb::Manager>,
    pending: Arc<AtomicUsize>,
    reveal: Arc<AtomicBool>,
}

/// Assemble the status-ticker context from the shared handles and tail.
fn build_context(shared: &LoopShared, tail: ContextTail) -> Loops {
    Loops {
        host: shared.host.clone(),
        gdb: tail.gdb,
        controllers: tail.controllers,
        ui: tail.ui,
        presence: tail.presence,
        published: shared.published.clone(),
        window_updates: shared.window_updates.clone(),
        active_debug: tail.active_debug,
        shutdown: tail.shutdown,
        shutdown_report: tail.shutdown_report,
        shutdown_complete: tail.shutdown_complete,
        activation: tail.activation,
        serve_shutdown: tail.serve_shutdown,
        pending: tail.pending,
        selected: tail.selected,
        reveal: tail.reveal,
        inspected: tail.inspected,
        generation: tail.generation,
        slots: shared.slots.clone(),
        preview_sequence: tail.preview_sequence,
        preview_visible: shared.preview_visible.clone(),
    }
}

/// The background loops the controller thread spawns beside the ticker.
pub(super) struct BackgroundLoops {
    pub(super) follower: AudioFocusFollower,
    pub(super) scheduler: PreviewScheduler,
    pub(super) poller: InspectorPoller,
    pub(super) executor: CommandExecutor,
}

/// Everything `start_owned` needs from the assembled controller loops.
struct Assembled {
    thread: std::thread::JoinHandle<()>,
    sender: mpsc::SyncSender<Command>,
    latest: Arc<Mutex<Update>>,
    window_updates: tokio::sync::watch::Receiver<()>,
    inspector: Arc<AtomicBool>,
    inspection_tx: tokio::sync::watch::Sender<InspectionSelection>,
    presence: Arc<Presence>,
    ui: Arc<UiMetrics>,
    preview_visible: Arc<AtomicBool>,
    visible: Arc<Mutex<VisibleSet>>,
    shutdown: Arc<AtomicBool>,
    shutdown_complete: Arc<AtomicBool>,
    handle: tokio::runtime::Handle,
    root: PathBuf,
    shutdown_rx: tokio::sync::oneshot::Receiver<crate::shutdown::ControllerShutdown>,
    routing: Arc<InputRouting>,
    gdb: Arc<lotus_gdb::Manager>,
}

/// Build the loop context and background loops, spawn the thread.
fn assemble_controller(
    host: &Arc<Supervisor>,
    runtime: tokio::runtime::Runtime,
    mcp: McpMode,
    local: Option<LocalHost>,
) -> io::Result<Assembled> {
    let ch = start_channels(host, &runtime);
    spawn_loops(ch, runtime, mcp, local, host)
}

/// Channel and shared-state handles created before the loops assemble.
struct StartChannels {
    sender: mpsc::SyncSender<Command>,
    receiver: mpsc::Receiver<Command>,
    latest: Arc<Mutex<Update>>,
    inspector: Arc<AtomicBool>,
    inspection_tx: tokio::sync::watch::Sender<InspectionSelection>,
    inspection_rx: tokio::sync::watch::Receiver<InspectionSelection>,
    shutdown: Arc<AtomicBool>,
    presence: Arc<Presence>,
    ui: Arc<UiMetrics>,
    preview_visible: Arc<AtomicBool>,
    visible: Arc<Mutex<VisibleSet>>,
    routing: Arc<InputRouting>,
    controllers: Option<Arc<Controllers>>,
    gdb: Arc<lotus_gdb::Manager>,
    window_updates_tx: tokio::sync::watch::Sender<()>,
    window_updates: tokio::sync::watch::Receiver<()>,
    selected_tx: tokio::sync::watch::Sender<String>,
    selected_rx: tokio::sync::watch::Receiver<String>,
    inspected_tx: tokio::sync::watch::Sender<String>,
    inspected_rx: tokio::sync::watch::Receiver<String>,
    slots: super::operation::OperationSlots,
    pending: Arc<AtomicUsize>,
    debug_sequence: Arc<AtomicU64>,
    result_generation: Arc<AtomicU64>,
    reveal: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
    active_debug: Arc<Mutex<super::ActiveDebug>>,
    preview_sequence: Arc<AtomicU64>,
    shutdown_tx: tokio::sync::oneshot::Sender<crate::shutdown::ControllerShutdown>,
    shutdown_rx: tokio::sync::oneshot::Receiver<crate::shutdown::ControllerShutdown>,
    shutdown_complete: Arc<AtomicBool>,
    serve_shutdown: crate::shared_host::serve::ShutdownSignal,
    activation: Arc<AtomicU64>,
    handle: tokio::runtime::Handle,
}

/// Create the command channel and every handle the loops share.
fn start_channels(host: &Arc<Supervisor>, runtime: &tokio::runtime::Runtime) -> StartChannels {
    let (sender, receiver) = mpsc::sync_channel::<Command>(32);
    let latest = initial_update(host);
    let inspector = Arc::new(AtomicBool::new(false));
    let (inspection_tx, inspection_rx) =
        tokio::sync::watch::channel(InspectionSelection::first_page(Panel::Cpu));
    let shutdown = Arc::new(AtomicBool::new(false));
    let presence = Arc::new(Presence::start());
    let ui = Arc::new(UiMetrics::default());
    let preview_visible = Arc::new(AtomicBool::new(true));
    let visible = Arc::new(Mutex::new(VisibleSet::default()));
    let (routing, controllers, gdb) = start_input_stack(host, runtime, shutdown.clone());
    let (window_updates_tx, window_updates) = tokio::sync::watch::channel(());
    let (selected_tx, selected_rx) = tokio::sync::watch::channel(String::new());
    let (inspected_tx, inspected_rx) = tokio::sync::watch::channel(String::new());
    let slots = super::operation::OperationSlots::default();
    let pending = Arc::new(AtomicUsize::new(0));
    let debug_sequence: Arc<AtomicU64> = Arc::default();
    let result_generation: Arc<AtomicU64> = Arc::default();
    let reveal = Arc::new(AtomicBool::new(false));
    let generation = Arc::new(AtomicU64::new(0));
    let active_debug: Arc<Mutex<super::ActiveDebug>> = Arc::default();
    let preview_sequence: Arc<AtomicU64> = Arc::default();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    let shutdown_complete = Arc::new(AtomicBool::new(false));
    let serve_shutdown = crate::shared_host::serve::ShutdownSignal::new();
    let activation = Arc::new(AtomicU64::new(0));
    let handle = runtime.handle().clone();
    StartChannels {
        sender,
        receiver,
        latest,
        inspector,
        inspection_tx,
        inspection_rx,
        shutdown,
        presence,
        ui,
        preview_visible,
        visible,
        routing,
        controllers,
        gdb,
        window_updates_tx,
        window_updates,
        selected_tx,
        selected_rx,
        inspected_tx,
        inspected_rx,
        slots,
        pending,
        debug_sequence,
        result_generation,
        reveal,
        generation,
        active_debug,
        preview_sequence,
        shutdown_tx,
        shutdown_rx,
        shutdown_complete,
        serve_shutdown,
        activation,
        handle,
    }
}

/// Build the context and background loops, spawn the supervisor thread.
fn spawn_loops(
    ch: StartChannels,
    runtime: tokio::runtime::Runtime,
    mcp: McpMode,
    local: Option<LocalHost>,
    host: &Arc<Supervisor>,
) -> io::Result<Assembled> {
    let shared = build_shared(
        host,
        &ch.latest,
        ch.window_updates_tx.clone(),
        &ch.preview_visible,
        &ch.visible,
        ch.slots.clone(),
    );
    let executor = build_executor(&ch, &shared);
    let context = build_context(
        &shared,
        ContextTail {
            controllers: ch.controllers.clone(),
            ui: ch.ui.clone(),
            presence: ch.presence.clone(),
            generation: ch.generation.clone(),
            active_debug: ch.active_debug.clone(),
            preview_sequence: ch.preview_sequence.clone(),
            shutdown: ch.shutdown.clone(),
            shutdown_report: Arc::new(Mutex::new(Some(ch.shutdown_tx))),
            shutdown_complete: ch.shutdown_complete.clone(),
            activation: ch.activation.clone(),
            serve_shutdown: ch.serve_shutdown,
            selected: ch.selected_tx,
            inspected: ch.inspected_tx,
            gdb: ch.gdb.clone(),
            pending: ch.pending.clone(),
            reveal: ch.reveal.clone(),
        },
    );
    let follower = build_follower(host, ch.selected_rx, ch.slots.clone());
    let scheduler = build_scheduler(&shared, ch.preview_sequence.clone());
    let poller = build_poller(
        &shared,
        ch.inspected_rx,
        ch.inspection_rx,
        ch.generation.clone(),
        ch.active_debug.clone(),
        ch.inspector.clone(),
    );
    let thread = spawn_supervisor_thread(
        runtime,
        context,
        ch.receiver,
        mcp,
        local,
        BackgroundLoops {
            follower,
            scheduler,
            poller,
            executor,
        },
    )?;
    Ok(Assembled {
        thread,
        sender: ch.sender,
        latest: ch.latest,
        window_updates: ch.window_updates,
        inspector: ch.inspector,
        inspection_tx: ch.inspection_tx,
        presence: ch.presence,
        ui: ch.ui,
        preview_visible: ch.preview_visible,
        visible: ch.visible,
        shutdown: ch.shutdown,
        shutdown_complete: ch.shutdown_complete,
        handle: ch.handle,
        root: host.config().storage_root.clone(),
        shutdown_rx: ch.shutdown_rx,
        routing: ch.routing,
        gdb: ch.gdb,
    })
}
