//! The status ticker: samples supervisor state each tick, drains the
//! window command queue through the executor each tick, and runs the
//! E2 shutdown sequence when the window side goes away.

use std::sync::mpsc;
use std::time::Duration;
use std::time::Instant;

use super::lifecycle::LoopShared;
use super::operation::lock;
use super::update::tick;

use super::Arc;
use super::AtomicBool;
use super::AtomicU64;
use super::AtomicUsize;
use super::BTreeMap;
use super::Command;
use super::Controllers;
use super::Frontend;
use super::LocalHost;
use super::LotusServer;
use super::McpLink;
use super::McpMode;
use super::Mutex;
use super::Ordering;
use super::PendingOperation;
use super::Presence;
use super::SessionTarget;
use super::UiMetrics;
use rmcp::ServiceExt;

const METRICS_PERIOD: Duration = Duration::from_millis(100);
const CATALOG_PERIOD: Duration = Duration::from_secs(1);
/// An operation pending this long is shown as waiting.
const SLOW: Duration = Duration::from_secs(1);

/// Shutdown flag, report channel and completion signal (E2).
#[derive(Clone)]
pub(super) struct ShutdownState {
    pub(super) flag: Arc<AtomicBool>,
    pub(super) report:
        Arc<Mutex<Option<tokio::sync::oneshot::Sender<crate::shutdown::ControllerShutdown>>>>,
    pub(super) complete: Arc<AtomicBool>,
    /// Ends the serve loop in the shutdown sequence (E2 step 2.2).
    pub(super) serve: crate::shared_host::serve::ShutdownSignal,
}

/// The supervisor thread's main loop: one status tick per interval, with
/// the command queue drained through the executor at the top of each tick.
#[derive(Clone)]
pub(super) struct StatusTicker {
    pub(super) shared: LoopShared,
    pub(super) gdb: Arc<lotus_gdb::Manager>,
    pub(super) controllers: Option<Arc<Controllers>>,
    pub(super) presence: Arc<Presence>,
    pub(super) active_debug: Arc<Mutex<super::debug::ActiveDebug>>,
    pub(super) shutdown: ShutdownState,
    /// Activation requests from the transport, published in `Update`.
    pub(super) activation: Arc<AtomicU64>,
    /// Window commands still executing; counted for `Update::pending`.
    pub(super) pending: Arc<AtomicUsize>,
    /// The selected session, published to the audio/preview tasks.
    pub(super) selected: tokio::sync::watch::Sender<String>,
    /// Set when the selection was chosen; the tick shows it once.
    pub(super) reveal: Arc<AtomicBool>,
    /// The inspected session, published to the inspector task.
    pub(super) inspected: tokio::sync::watch::Sender<String>,
    /// Increments on every inspected-session change.
    pub(super) generation: Arc<AtomicU64>,
    /// Sequence of published previews, for `frontend_metrics`.
    pub(super) preview_sequence: Arc<AtomicU64>,
    pub(super) ui: Arc<UiMetrics>,
}

/// One published tick, as the window needs it.
struct Tick {
    selected: String,
    reveal: bool,
    changed: TickChanged,
}

/// Which published parts changed this tick.
#[derive(Clone, Copy)]
struct TickChanged {
    rows: bool,
    feedback: bool,
}

impl StatusTicker {
    /// Refresh the card/asset catalog when the period has elapsed.
    fn refresh_catalog(&self, catalog_at: &mut Option<Instant>) {
        if catalog_at.is_none_or(|at| at.elapsed() >= CATALOG_PERIOD) {
            let cards = self.shared.host.cards().unwrap_or_default();
            let assets = self.shared.host.asset_service().assets();
            let artifacts = self
                .shared
                .host
                .asset_service()
                .artifact_usage(self.shared.host.session_registry());
            let mut update = lock(
                &self.shared.published,
                "shared.published mutex poisoned: a thread panicked while holding it",
            );
            if *update.cards != cards {
                update.cards = Arc::new(cards);
            }
            if *update.assets != assets {
                update.assets = Arc::new(assets);
            }
            update.artifacts = Some(artifacts);
            *catalog_at = Some(Instant::now());
        }
    }

    /// Samples supervisor state each tick without awaiting any worker. Preview, inspector polling
    /// and audio focus run as their own tasks; a slow worker delays only its own results.
    /// The layout the workspace currently shows, for the selection fallback.
    fn visible_layout(&self) -> lotus_session::workspace::Layout {
        self.shared
            .host
            .workspace_authority()
            .workspace()
            .snapshot
            .layout
    }

    /// Record the window's selection as the priority focus when it changed.
    fn apply_focus(&self, selected: &str, changed: bool) {
        if changed && !selected.is_empty() {
            self.shared.host.presentation_focus().set_focus(
                selected,
                self.shared.host.session_registry(),
                self.shared.host.config().policy.focus_priority,
            );
        }
    }

    pub(super) async fn run(
        mut self,
        receiver: mpsc::Receiver<Command>,
        mcp: McpMode,
        local: Option<LocalHost>,
        background: super::lifecycle::BackgroundLoops,
    ) {
        // Serve tasks are aborted first in the shutdown sequence (E2
        // stop-accepting step), ahead of the other background loops.
        let serve_tasks = self.serve_tasks(mcp, local);
        let handles = vec![
            tokio::spawn(background.scheduler.run(self.shutdown.flag.clone())),
            tokio::spawn(background.poller.run(self.shutdown.flag.clone())),
            tokio::spawn(background.follower.run(self.shutdown.flag.clone())),
        ];
        let mut catalog_at: Option<Instant> = None;
        let mut ticked_at: Option<Instant> = None;
        let mut metrics_at: Option<Instant> = None;
        let mut ticker = tick();
        // Handle -> (canonical path, file name); resolved once per handle.
        let mut content_names: BTreeMap<String, Option<(String, String)>> = BTreeMap::new();
        while !self.shutdown.flag.load(Ordering::Acquire) {
            if !background.executor.drain_commands(&receiver) {
                break;
            }
            if let Some(id) = self.shared.host.presentation_focus().take_focus_request() {
                background.executor.select(id);
            }
            self.refresh_catalog(&mut catalog_at);
            let sessions = self.shared.host.session_registry().summaries();
            let tick = self.publish_tick(&sessions, &mut content_names);
            let changed = self.publish_selected(&tick.selected);
            self.apply_focus(&tick.selected, changed);
            let layout_changed = background
                .executor
                .show_selected(&tick.selected, tick.reveal);
            let inspector_changed = self.sync_inspected(&tick.selected);
            if tick.changed.rows
                || tick.changed.feedback
                || changed
                || layout_changed
                || inspector_changed
            {
                super::update::wake_window(
                    &self.shared.window_updates,
                    &self.shared.preview_visible,
                );
            }
            self.record_tick(&mut ticked_at, &mut metrics_at, tick.changed.rows);
            ticker.tick().await;
        }
        self.shutdown_sequence(serve_tasks, handles).await;
    }

    /// Spawn the stdio and local-socket MCP servers, when enabled.
    fn serve_tasks(
        &self,
        mcp: McpMode,
        local: Option<LocalHost>,
    ) -> Vec<tokio::task::JoinHandle<()>> {
        let mut serve_tasks = Vec::new();
        if mcp == McpMode::Stdio {
            serve_tasks.push(tokio::spawn(self.clone().serve_mcp()));
        }
        if let Some((endpoint, listener)) = local {
            lock(
                &self.shared.published,
                "shared.published mutex poisoned: a thread panicked while holding it",
            )
            .mcp = McpLink::Shared;
            let server = windowed_mcp(self.gdb.clone());
            let published = self.shared.published.clone();
            // The published policy is authoritative for the handshake;
            // recompute only when no Starting document is visible yet.
            let served_policy = super::lifecycle::served_policy(&self.shared.host);
            let activation = self.activation.clone();
            let serve_shutdown = self.shutdown.serve.clone();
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
                    let mut update = lock(
                        &published,
                        "published mutex poisoned: a thread panicked while holding it",
                    );
                    update.error = format!("Local MCP: {error}");
                    update.mcp = McpLink::Closed;
                }
            }));
        }
        serve_tasks
    }

    /// Snapshot sessions, presence, GDB status and pending work into the published update.
    fn publish_tick(
        &self,
        sessions: &[lotus_session::supervisor::SessionSummary],
        content_names: &mut BTreeMap<String, Option<(String, String)>>,
    ) -> Tick {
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
            .publish(crate::presence::live_content(sessions, |handle| {
                content_names
                    .entry(handle.to_string())
                    .or_insert_with(|| {
                        let path = self.shared.host.asset_service().asset_path(handle)?;
                        let name = path.file_name()?.to_string_lossy().into_owned();
                        Some((path.to_string_lossy().into_owned(), name))
                    })
                    .clone()
            }));
        let waiting = self.waiting();
        let mut update = lock(
            &self.shared.published,
            "shared.published mutex poisoned: a thread panicked while holding it",
        );
        if !sessions.iter().any(|s| s.info.id == update.selected) {
            // A stopped tile collapses the split to the other one (lotus#67); keep
            // showing that rather than replacing it with the first session.
            let visible = self.visible_layout();
            update.selected = visible
                .visible()
                .into_iter()
                .find(|id| sessions.iter().any(|s| s.info.id == *id))
                .map(str::to_string)
                .or_else(|| sessions.first().map(|s| s.info.id.clone()))
                .unwrap_or_default();
            self.reveal.store(true, Ordering::Release);
        }
        let feedback_changed = update.gdb_status != gdb_status;
        if feedback_changed {
            update.gdb_status = gdb_status;
        }
        update.activation = self.activation.load(Ordering::Relaxed);
        update
            .gdb_feedback
            .retain(|target, _| target.resolve(sessions).is_some());
        let rows_changed = !crate::gauges::same_session_rows(&update.sessions, sessions);
        if rows_changed {
            update.sessions = Arc::new(sessions.to_vec());
        }
        let pending = self.pending.load(Ordering::Acquire);
        let progress_changed = (pending > 0) != (update.pending > 0) || update.waiting != waiting;
        update.pending = pending;
        if update.waiting != waiting {
            update.waiting = waiting;
        }
        Tick {
            selected: update.selected.clone(),
            reveal: self.reveal.swap(false, Ordering::AcqRel),
            changed: TickChanged {
                rows: rows_changed,
                feedback: feedback_changed || progress_changed,
            },
        }
    }

    /// Publish the selection; true when it changed.
    fn publish_selected(&self, selected: &str) -> bool {
        self.selected.send_if_modified(|current| {
            let changed = current != selected;
            if changed {
                *current = selected.to_string();
            }
            changed
        })
    }

    /// Recompute the inspected tile, drop stale inspections and publish it; true when it
    /// changed.
    fn sync_inspected(&self, selected: &str) -> bool {
        let inspected = {
            let mut update = lock(
                &self.shared.published,
                "shared.published mutex poisoned: a thread panicked while holding it",
            );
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
                .unwrap_or_else(|| selected.to_string());
            update.retain_current_inspection();
            for (target, cancellation) in lock(
                &self.active_debug,
                "active_debug mutex poisoned: a thread panicked while holding it",
            )
            .values()
            {
                if target.resolve(&update.sessions).is_none() {
                    cancellation.cancel();
                }
            }
            update.inspected.clone()
        };
        self.inspected.send_if_modified(|current| {
            let changed = *current != inspected;
            if changed {
                current.clone_from(&inspected);
                self.generation.fetch_add(1, Ordering::AcqRel);
            }
            changed
        })
    }

    /// Shutdown sequence (E2), in contract order. Every failure is
    /// recorded; no failed step aborts the ones after it.
    /// Fold this tick into the frontend metrics, publishing on period.
    fn record_tick(
        &self,
        ticked_at: &mut Option<Instant>,
        metrics_at: &mut Option<Instant>,
        rows_changed: bool,
    ) {
        let now = Instant::now();
        if let Some(previous) = *ticked_at {
            let interval = now.duration_since(previous).as_secs_f64() * 1e3;
            let mut metrics = lock(
                &self.shared.slots.metrics,
                "shared.slots.metrics mutex poisoned: a thread panicked while holding it",
            );
            metrics.ticks += 1;
            metrics.session_publications += u64::from(rows_changed);
            metrics.tick_interval_ms = interval;
            metrics.tick_interval_max_ms = metrics.tick_interval_max_ms.max(interval);
            metrics.pending = self.pending_operations();
            metrics.published_preview_sequence = self.preview_sequence.load(Ordering::Acquire);
            if metrics_at.is_none_or(|previous| now.duration_since(previous) >= METRICS_PERIOD) {
                metrics.metrics_publications += 1;
                let mut value = serde_json::to_value(&*metrics).unwrap_or_default();
                drop(metrics);
                value["ui"] = self.ui.snapshot();
                if let Some(controllers) = &self.controllers {
                    value["controllers"] = controllers.status();
                }
                self.shared.host.set_frontend_metrics(value);
                *metrics_at = Some(now);
            }
        }
        *ticked_at = Some(now);
    }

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
        let config = self.shared.host.config();
        publish_quitting(config, &mut failures);
        // Stop accepting clients: signal the serve loop to end cleanly
        // (E4), then await it briefly (abort is the fallback if stuck,
        // applied by the timeout dropping the handle future).
        self.shutdown.serve.shutdown();
        for task in serve_tasks {
            match tokio::time::timeout(Duration::from_secs(5), task).await {
                Ok(_) | Err(_) => {}
            }
        }
        for (_, cancellation) in lock(
            &self.active_debug,
            "active_debug mutex poisoned: a thread panicked while holding it",
        )
        .values()
        {
            cancellation.cancel();
        }
        for task in background {
            task.abort();
        }
        self.gdb.close().await;
        for (id, result) in self.shared.host.close().await {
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
        match self.shared.host.root_ownership().release_root() {
            Some(root_lock) => drop(root_lock),
            None => failures.push(crate::shutdown::StepFailure {
                step: "release_root",
                error: "root already released".to_string(),
            }),
        }
        self.shutdown.complete.store(true, Ordering::Release);
        let report = self
            .shutdown
            .report
            .lock()
            .expect("shutdown.report mutex poisoned: a thread panicked while holding it")
            .take();
        if let Some(report) = report {
            drop(report.send(crate::shutdown::ControllerShutdown { failures, phase }));
        }
    }

    /// Operations older than [`SLOW`], for the toolbar instead of a frozen window.
    fn waiting(&self) -> Vec<String> {
        lock(
            &self.shared.slots.in_flight,
            "shared.slots.in_flight mutex poisoned: a thread panicked while holding it",
        )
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
        lock(
            &self.shared.slots.in_flight,
            "shared.slots.in_flight mutex poisoned: a thread panicked while holding it",
        )
        .iter()
        .map(|((kind, session), started)| PendingOperation {
            kind,
            session: session.clone(),
            age_ms: started.elapsed().as_secs_f64() * 1e3,
        })
        .collect()
    }

    async fn serve_mcp(self) {
        let server = windowed_mcp(self.gdb.clone());
        let link = match server.serve(rmcp::transport::stdio()).await {
            Ok(service) => {
                lock(
                    &self.shared.published,
                    "shared.published mutex poisoned: a thread panicked while holding it",
                )
                .mcp = McpLink::Attached;
                drop(service.waiting().await);
                McpLink::Closed
            }
            Err(error) => {
                lock(
                    &self.shared.published,
                    "shared.published mutex poisoned: a thread panicked while holding it",
                )
                .error = format!("MCP: {error}");
                McpLink::Closed
            }
        };
        lock(
            &self.shared.published,
            "shared.published mutex poisoned: a thread panicked while holding it",
        )
        .mcp = link;
    }
}

/// Publish the quitting host state (E2 step 1); failure recorded.
fn publish_quitting(config: &super::HostConfig, failures: &mut Vec<crate::shutdown::StepFailure>) {
    // Reuse the published policy (the backend classification is the
    // launcher's to make; only the state transition matters here).
    let policy = crate::shared_host::read_state(&config.storage_root)
        .map(|document| document.policy)
        .unwrap_or_else(|| {
            crate::shared_host::RequestPolicy::of(config, crate::shared_host::BackendKind::Custom)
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
}

pub(super) fn windowed_mcp(gdb: Arc<lotus_gdb::Manager>) -> LotusServer {
    LotusServer::with_gdb(gdb, Frontend::Windowed, BTreeMap::new())
}
