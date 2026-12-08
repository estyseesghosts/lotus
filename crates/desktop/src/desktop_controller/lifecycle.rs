//! Controller startup, the public handle and shutdown.

use std::io;

use std::sync::mpsc;

use super::audio_focus_follower::AudioFocusFollower;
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
        let runtime = tokio::runtime::Runtime::new()?;
        let endpoint = if mcp == McpMode::Shared {
            Some(crate::shared_host::Endpoint::for_config(&config)?)
        } else {
            None
        };
        let host = start_supervisor(config, ownership)?;
        // The endpoint may only clear a stale socket/pipe while the root is ours, which the
        // supervisor has just established.
        let local = listen_endpoint(endpoint, &runtime, &host)?;
        host.start_asset_refresh();
        // A desktop host has a window; previews follow what its workspace shows. The window
        // replaces these defaults with the saved ones.
        host.enable_workspace(lotus_session::workspace::SplitDefaults::default());
        let (sender, receiver) = mpsc::sync_channel::<Command>(32);
        let latest = initial_update(&host);
        let inspector = Arc::new(AtomicBool::new(false));
        let (inspection_tx, inspection_rx) =
            tokio::sync::watch::channel(InspectionSelection::first_page(Panel::Cpu));
        let shutdown = Arc::new(AtomicBool::new(false));
        let presence = Arc::new(Presence::start());
        let ui = Arc::new(UiMetrics::default());
        let preview_visible = Arc::new(AtomicBool::new(true));
        let visible = Arc::new(Mutex::new(VisibleSet::default()));
        let (routing, controllers, gdb) = start_input_stack(&host, &runtime, shutdown.clone());
        let (window_updates_tx, window_updates) = tokio::sync::watch::channel(());
        let window_updates_scheduler = window_updates_tx.clone();
        let (selected_tx, selected_rx) = tokio::sync::watch::channel(String::new());
        let slots = super::operation::OperationSlots::default();
        let preview_sequence: Arc<AtomicU64> = Arc::default();
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
        let shutdown_complete = Arc::new(AtomicBool::new(false));
        let serve_shutdown = crate::shared_host::serve::ShutdownSignal::new();
        let activation = Arc::new(AtomicU64::new(0));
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
            inspection_selection: inspection_rx,
            debug_sequence: Arc::default(),
            active_debug: Arc::default(),
            result_generation: Arc::default(),
            shutdown: shutdown.clone(),
            shutdown_report: Arc::new(Mutex::new(Some(shutdown_tx))),
            shutdown_complete: shutdown_complete.clone(),
            activation: activation.clone(),
            serve_shutdown,
            pending: Arc::new(AtomicUsize::new(0)),
            selected: selected_tx,
            reveal: Arc::new(AtomicBool::new(false)),
            inspected: Arc::new(tokio::sync::watch::channel(String::new()).0),
            generation: Arc::new(AtomicU64::new(0)),
            slots: slots.clone(),
            preview_sequence: preview_sequence.clone(),
            preview_visible: preview_visible.clone(),
        };
        let follower = build_follower(&host, selected_rx, slots.clone());
        let scheduler = build_scheduler(
            &host,
            &latest,
            &visible,
            &preview_visible,
            preview_sequence,
            slots.clone(),
            window_updates_scheduler,
        );
        let root = host.config().storage_root.clone();
        let thread =
            spawn_supervisor_thread(runtime, context, receiver, mcp, local, follower, scheduler)?;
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
    follower: AudioFocusFollower,
    scheduler: PreviewScheduler,
) -> io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("lotus-supervisor".into())
        .spawn(move || {
            runtime.block_on(context.run(receiver, mcp, local, follower, scheduler));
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
fn build_scheduler(
    host: &Arc<Supervisor>,
    published: &Arc<Mutex<Update>>,
    visible: &Arc<Mutex<VisibleSet>>,
    preview_visible: &Arc<AtomicBool>,
    preview_sequence: Arc<AtomicU64>,
    slots: super::operation::OperationSlots,
    window_updates: tokio::sync::watch::Sender<()>,
) -> PreviewScheduler {
    PreviewScheduler {
        host: host.clone(),
        preview_visible: preview_visible.clone(),
        published: published.clone(),
        visible: visible.clone(),
        preview_sequence,
        slots,
        window_updates,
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
