//! Controller startup, the public handle and shutdown.

use std::io;
use std::path::PathBuf;

use std::sync::mpsc;

use super::audio_focus_follower::AudioFocusFollower;
use super::command_executor::CommandExecutor;
use super::inspector_poller::InspectorPoller;
use super::preview_scheduler::PreviewScheduler;
use super::status_ticker::ShutdownState;
use super::status_ticker::StatusTicker;
use super::Arc;
use super::AtomicBool;
use super::AtomicU64;
use super::AtomicUsize;
use super::Command;
use super::Controllers;
use super::HostConfig;
use super::InputRouting;
use super::InspectionSelection;
use super::LocalHost;
use super::McpMode;
use super::Mutex;
use super::Panel;
use super::Presence;
use super::Supervisor;
use super::UiMetrics;
use super::Update;
use super::VisibleSet;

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
    ticker: StatusTicker,
    receiver: mpsc::Receiver<Command>,
    mcp: McpMode,
    local: Option<LocalHost>,
    background: BackgroundLoops,
) -> io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("lotus-supervisor".into())
        .spawn(move || {
            runtime.block_on(ticker.run(receiver, mcp, local, background));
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
    debug_assert!(
        host.root_ownership().owns_root(),
        "listen requires the claimed root"
    );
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
        max_sessions: host.config().max_sessions(),
        control: host.config().allows_control(),
        workspace: host.workspace_authority().workspace().snapshot,
        ..Update::default()
    }))
}

/// Device routing and the GDB manager for one host.
fn start_input_stack(
    host: &Arc<Supervisor>,
    runtime: &tokio::runtime::Runtime,
    shutdown: Arc<AtomicBool>,
) -> InputStack {
    let routing = InputRouting::new(host.clone());
    let controllers = Controllers::start(routing.clone(), shutdown);
    let gdb = Arc::new(lotus_gdb::Manager::with_runtime(
        host.clone(),
        runtime.handle().clone(),
    ));
    InputStack {
        routing,
        controllers,
        gdb,
    }
}

/// Device routing and the GDB manager for one host.
struct InputStack {
    routing: Arc<InputRouting>,
    controllers: Option<Arc<Controllers>>,
    gdb: Arc<lotus_gdb::Manager>,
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
#[derive(Clone)]
pub(super) struct LoopShared {
    pub(super) host: Arc<Supervisor>,
    pub(super) published: Arc<Mutex<Update>>,
    pub(super) window_updates: tokio::sync::watch::Sender<()>,
    pub(super) preview_visible: Arc<AtomicBool>,
    pub(super) visible: Arc<Mutex<VisibleSet>>,
    pub(super) slots: super::operation::OperationSlots,
}

/// The inspector poller loop, sharing the common handles.
fn build_poller(
    shared: &LoopShared,
    inspected: tokio::sync::watch::Receiver<String>,
    inspection_selection: tokio::sync::watch::Receiver<InspectionSelection>,
    generation: Arc<AtomicU64>,
    active_debug: Arc<Mutex<super::debug::ActiveDebug>>,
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

/// Assemble the status ticker from the shared handles and channel tails.
fn build_ticker(
    shared: LoopShared,
    ch: &StartChannels,
    shutdown_tx: tokio::sync::oneshot::Sender<crate::shutdown::ControllerShutdown>,
) -> StatusTicker {
    StatusTicker {
        shared,
        gdb: ch.gdb.clone(),
        controllers: ch.controllers.clone(),
        presence: ch.presence.clone(),
        active_debug: ch.active_debug.clone(),
        shutdown: ShutdownState {
            flag: ch.shutdown.clone(),
            report: Arc::new(Mutex::new(Some(shutdown_tx))),
            complete: ch.shutdown_complete.clone(),
            serve: ch.serve_shutdown.clone(),
        },
        activation: ch.activation.clone(),
        pending: ch.pending.clone(),
        selected: ch.selected_tx.clone(),
        reveal: ch.reveal.clone(),
        inspected: ch.inspected_tx.clone(),
        generation: ch.generation.clone(),
        preview_sequence: ch.preview_sequence.clone(),
        ui: ch.ui.clone(),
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
pub(super) fn start_host(
    config: HostConfig,
    mcp: McpMode,
    ownership: Option<lotus_session::root_lock::HostLock>,
) -> io::Result<StartedHost> {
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
    Ok(StartedHost {
        runtime,
        host,
        local,
    })
}

/// Runtime, root-owning supervisor and shared-host endpoint.
pub(super) struct StartedHost {
    pub runtime: tokio::runtime::Runtime,
    pub host: Arc<Supervisor>,
    pub local: Option<LocalHost>,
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

pub(super) struct BackgroundLoops {
    pub(super) follower: AudioFocusFollower,
    pub(super) scheduler: PreviewScheduler,
    pub(super) poller: InspectorPoller,
    pub(super) executor: CommandExecutor,
}

/// Everything `start_owned` needs from the assembled controller loops.
pub(super) struct Assembled {
    pub(super) thread: std::thread::JoinHandle<()>,
    pub(super) sender: mpsc::SyncSender<Command>,
    pub(super) latest: Arc<Mutex<Update>>,
    pub(super) window_updates: tokio::sync::watch::Receiver<()>,
    pub(super) inspector: Arc<AtomicBool>,
    pub(super) inspection_tx: tokio::sync::watch::Sender<InspectionSelection>,
    pub(super) presence: Arc<Presence>,
    pub(super) ui: Arc<UiMetrics>,
    pub(super) preview_visible: Arc<AtomicBool>,
    pub(super) visible: Arc<Mutex<VisibleSet>>,
    pub(super) shutdown: Arc<AtomicBool>,
    pub(super) shutdown_complete: Arc<AtomicBool>,
    pub(super) handle: tokio::runtime::Handle,
    pub(super) root: PathBuf,
    pub(super) shutdown_rx: tokio::sync::oneshot::Receiver<crate::shutdown::ControllerShutdown>,
    pub(super) routing: Arc<InputRouting>,
    pub(super) gdb: Arc<lotus_gdb::Manager>,
}

/// Build the loop context and background loops, spawn the thread.
pub(super) fn assemble_controller(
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
    active_debug: Arc<Mutex<super::debug::ActiveDebug>>,
    preview_sequence: Arc<AtomicU64>,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<crate::shutdown::ControllerShutdown>>,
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
    let InputStack {
        routing,
        controllers,
        gdb,
    } = start_input_stack(host, runtime, shutdown.clone());
    let (window_updates_tx, window_updates) = tokio::sync::watch::channel(());
    let (selected_tx, selected_rx) = tokio::sync::watch::channel(String::new());
    let (inspected_tx, inspected_rx) = tokio::sync::watch::channel(String::new());
    let slots = super::operation::OperationSlots::default();
    let pending = Arc::new(AtomicUsize::new(0));
    let debug_sequence: Arc<AtomicU64> = Arc::default();
    let result_generation: Arc<AtomicU64> = Arc::default();
    let reveal = Arc::new(AtomicBool::new(false));
    let generation = Arc::new(AtomicU64::new(0));
    let active_debug: Arc<Mutex<super::debug::ActiveDebug>> = Arc::default();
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
        shutdown_tx: Some(shutdown_tx),
        shutdown_rx,
        shutdown_complete,
        serve_shutdown,
        activation,
        handle,
    }
}

/// Build the context and background loops, spawn the supervisor thread.
fn spawn_loops(
    mut ch: StartChannels,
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
    let shutdown_tx = ch
        .shutdown_tx
        .take()
        .expect("the controller builder takes the shutdown sender once");
    let ticker = build_ticker(shared.clone(), &ch, shutdown_tx);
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
    let receiver = ch.receiver;
    let thread = spawn_supervisor_thread(
        runtime,
        ticker,
        receiver,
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
