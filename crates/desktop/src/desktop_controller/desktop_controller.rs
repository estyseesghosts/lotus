//! The window-facing controller handle: owns the supervisor thread
//! and the shared published state the window polls. The thread runs
//! the status ticker and background loops in the sibling leaves.
//!
//! Lock order at this owner: `published` may be held while taking
//! `active_debug`, and `slots.metrics` may be held while taking
//! `slots.in_flight`; those are the only nested pairs, and no lock is
//! held across an await or an IPC call. A loop copies the state it
//! needs under the lock, releases it, then awaits. `operation::lock`
//! asserts this order, and no re-entry, per thread in debug builds.
//! Inspection selection is a watch channel (F4), not a lock: the
//! newest value wins by replacement.

use std::io;
use std::path::PathBuf;
use std::sync::mpsc::SyncSender;

use super::lifecycle::assemble_controller;
use super::lifecycle::start_host;
use super::lifecycle::StartedHost;
use super::status_ticker::windowed_mcp;
use super::Arc;
use super::AtomicBool;
use super::Command;
use super::ControllerHandle;
use super::HostConfig;
use super::InputRouting;
use super::InspectionSelection;
use super::JoinHandle;
use super::LotusServer;
use super::McpMode;
use super::Mutex;
use super::Ordering;
use super::Presence;
use super::Supervisor;
use super::UiMetrics;
use super::Update;
use super::VisibleSet;

/// The controller thread's handle: commands in, latest state out.
pub struct DesktopController {
    /// Command queue to the controller thread.
    pub commands: SyncSender<Command>,
    /// Latest published state.
    pub latest: Arc<Mutex<Update>>,
    /// Wakes the window when `latest` changes.
    pub window_updates: tokio::sync::watch::Receiver<()>,
    /// Fetch registers while paused only when the inspector is open.
    pub inspector: Arc<AtomicBool>,
    /// Inspection-selection sender (F4): `select_inspection` replaces
    /// the value for the inspector loop's receiver.
    pub(super) inspection_tx: tokio::sync::watch::Sender<InspectionSelection>,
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

impl DesktopController {
    /// Start the controller thread for a host configuration.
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
        let StartedHost {
            runtime,
            host,
            local,
        } = start_host(config, mcp, ownership)?;
        host.start_asset_refresh();
        // A desktop host has a window; previews follow what its workspace shows. The window
        // replaces these defaults with the saved ones.
        host.workspace_authority()
            .enable_workspace(lotus_session::workspace::SplitDefaults::default());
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
