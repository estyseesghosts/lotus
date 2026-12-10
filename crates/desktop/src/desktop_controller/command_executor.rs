//! Window command execution: the queue drain, the host operations it
//! dispatches, and the debug and GDB requests behind them.

use lotus_session::supervisor::debug_target_current;
use std::io;
use std::path::PathBuf;

use std::sync::mpsc;

use super::debug::debug_precondition;
use super::debug::DEBUG_HISTORY;
use super::debug::DEBUG_IN_FLIGHT;
use super::debug::DEBUG_PER_SESSION;
use super::debug_requires_control;
use super::debug_result;
use super::operation::{lock, ACTIVE_DEBUG_POISONED, PUBLISHED_POISONED};
use super::surface_image;
use super::update::wake_window;
use super::Actor;
use super::Arc;
use super::AtomicBool;
use super::AtomicU64;
use super::AtomicUsize;
use super::Command;
use super::DebugAction;
use super::DebugCancellation;
use super::DebugCommand;
use super::DebugImage;
use super::DebugRequest;
use super::DebugStatus;
use super::DrawArtifact;
use super::GdbAction;
use super::GdbFeedback;
use super::Inspection;
use super::InspectionSelection;
use super::InspectionSnapshot;
use super::Mutex;
use super::OpenTarget;
use super::Ordering;
use super::Panel;
use super::SessionKind;
use super::SessionTarget;
use super::Supervisor;
use super::TryRecvError;
use super::Update;
use super::Value;
use super::WorkspaceRejection;
use crate::inspection::load_trace;

/// Executes window commands and the debug requests they dispatch.
/// Cloned into each spawned operation; every field is a shared handle.
#[derive(Clone)]
pub(super) struct CommandExecutor {
    pub(super) host: Arc<Supervisor>,
    pub(super) gdb: Arc<lotus_gdb::Manager>,
    pub(super) published: Arc<Mutex<Update>>,
    pub(super) window_updates: tokio::sync::watch::Sender<()>,
    pub(super) preview_visible: Arc<AtomicBool>,
    /// Window commands still executing; counted for [`Update::pending`].
    pub(super) pending: Arc<AtomicUsize>,
    pub(super) result_generation: Arc<AtomicU64>,
    pub(super) debug_sequence: Arc<AtomicU64>,
    pub(super) active_debug: Arc<Mutex<super::debug::ActiveDebug>>,
    pub(super) reveal: Arc<AtomicBool>,
    pub(super) inspection_selection: tokio::sync::watch::Receiver<InspectionSelection>,
}

impl CommandExecutor {
    /// Selects `id` and asks [`CommandExecutor::show_selected`] to show it.
    pub(super) fn select(&self, id: String) {
        // Under the same lock the loop reads both with, so it never shows a stale id.
        let mut update = lock(&self.published, PUBLISHED_POISONED);
        update.selected = id;
        self.reveal.store(true, Ordering::Release);
    }

    /// Outside a split, a newly chosen selection is shown; this goes through the shared
    /// workspace operation so MCP sees the same revision. A split is never collapsed by
    /// selection, and an unchanged selection never overrides the committed workspace.
    /// A session that vanished meanwhile is refused and retried next tick.
    pub(super) fn show_selected(&self, selected: &str, reveal: bool) -> bool {
        use lotus_session::workspace::{Layout, Operation};
        let status = self.host.workspace_authority().workspace();
        let shown = match &status.snapshot.layout {
            Layout::Split { .. } => true,
            Layout::Single { session, .. } => session == selected,
            Layout::Empty => selected.is_empty(),
        };
        let mut snapshot = if !reveal || shown {
            status.snapshot
        } else {
            let single = Operation::Single {
                session: selected.to_string(),
            };
            self.commit(&single, None, Actor::Desktop)
                .unwrap_or_else(|_| {
                    self.reveal.store(true, Ordering::Release);
                    status.snapshot
                })
        };
        if reveal {
            snapshot = self.focus_selected_tile(selected, snapshot);
        }
        let mut update = lock(&self.published, PUBLISHED_POISONED);
        let changed = update.workspace != snapshot;
        if changed {
            update.workspace = snapshot;
        }
        changed
    }

    /// Focus the split tile showing `selected`; a split is never collapsed
    /// by selection. Retried next tick when the revision moved meanwhile.
    fn focus_selected_tile(
        &self,
        selected: &str,
        snapshot: lotus_session::workspace::Snapshot,
    ) -> lotus_session::workspace::Snapshot {
        use lotus_session::workspace::{Layout, Operation, Viewport};
        if !matches!(snapshot.layout, Layout::Split { .. }) {
            return snapshot;
        }
        let viewport = [Viewport::First, Viewport::Second]
            .into_iter()
            .find(|viewport| snapshot.layout.session_at(*viewport) == Some(selected));
        let Some(viewport) = viewport else {
            return snapshot;
        };
        if viewport == snapshot.focused_viewport {
            return snapshot;
        }
        match self.commit(
            &Operation::FocusViewport { viewport },
            Some(snapshot.revision),
            Actor::Desktop,
        ) {
            Ok(committed) => committed,
            Err(_) => {
                self.reveal.store(true, Ordering::Release);
                snapshot
            }
        }
    }

    /// Returns false once the window side has gone away.
    pub(super) fn drain_commands(&self, receiver: &mpsc::Receiver<Command>) -> bool {
        for _ in 0..32 {
            let command = match receiver.try_recv() {
                Ok(command) => command,
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => return false,
            };
            if let Some(command) = self.dispatch(command) {
                self.spawn_command(command);
            }
        }
        true
    }

    /// Handle commands that never reach the executor; `Some` is passed on.
    fn dispatch(&self, command: Command) -> Option<Command> {
        match command {
            Command::Select(id) => {
                self.select(id);
                None
            }
            Command::Inspect(tile) => {
                lock(&self.published, PUBLISHED_POISONED).inspect_tile = tile; // Validated on next publish.
                None
            }
            Command::DebugAt {
                target,
                panel,
                command,
            } => {
                self.start_debug(target, panel, DebugAction::Native(command));
                None
            }
            Command::PatchMemory {
                target,
                command,
                original,
            } => {
                self.start_debug(
                    target,
                    Panel::Memory,
                    DebugAction::PatchMemory(command, original),
                );
                None
            }
            Command::ScanAt {
                target,
                command,
                generation,
            } => {
                self.start_debug(
                    target,
                    Panel::Memory,
                    DebugAction::ScanAt(command, generation),
                );
                None
            }
            Command::KernelAt {
                target,
                process,
                thread,
                command,
            } => {
                self.start_debug(
                    target,
                    Panel::Threads,
                    DebugAction::KernelAt(command, process, thread),
                );
                None
            }
            Command::CompareGpuDraws { a, b } => {
                self.start_debug(
                    b.target.clone(),
                    Panel::Gpu,
                    DebugAction::CompareGpuDraws { a, b },
                );
                None
            }
            Command::PreviewGpuTexture { draw, resource } => {
                self.start_debug(
                    draw.target.clone(),
                    Panel::Gpu,
                    DebugAction::PreviewGpuTexture { draw, resource },
                );
                None
            }
            Command::CancelDebug(id) => {
                self.cancel_debug(id);
                None
            }
            Command::Gdb { target, action } => {
                self.request_gdb(target, action);
                None
            }
            command => Some(command),
        }
    }

    /// Run one queued command on the executor and publish its result.
    fn spawn_command(&self, command: Command) {
        let trace_generation = matches!(command, Command::OpenTrace { .. })
            .then(|| self.result_generation.fetch_add(1, Ordering::AcqRel) + 1);
        self.pending.fetch_add(1, Ordering::AcqRel);
        let executor = self.clone();
        tokio::spawn(async move {
            let result = executor.execute(command, trace_generation).await;
            let mut update = lock(&executor.published, PUBLISHED_POISONED);
            match result {
                Ok(()) => update.error.clear(),
                Err(error) => update.error = error.to_string(),
            }
            executor.pending.fetch_sub(1, Ordering::AcqRel);
            wake_window(&executor.window_updates, &executor.preview_visible);
        });
    }

    /// Commit one workspace operation through the layout authority.
    fn commit(
        &self,
        operation: &lotus_session::workspace::Operation,
        expected: Option<u64>,
        actor: Actor,
    ) -> io::Result<lotus_session::workspace::Snapshot> {
        self.host.workspace_authority().update_workspace(
            operation,
            expected,
            actor,
            self.host.session_registry(),
            self.host.config().allows_control(),
        )
    }

    /// Approve a picked file on a blocking thread; approval writes the
    /// catalog durably, so it stays off the async executor (E5).
    async fn approve_asset(&self, path: PathBuf) -> io::Result<String> {
        let host = self.host.clone();
        tokio::task::spawn_blocking(move || host.asset_service().approve_local_asset(&path))
            .await
            .map_err(io::Error::other)?
    }

    pub(super) async fn execute(
        &self,
        command: Command,
        trace_generation: Option<u64>,
    ) -> io::Result<()> {
        let host = &self.host;
        let actor = Actor::Desktop;
        match command {
            Command::Create { kind, asset } => self.create(kind, asset).await?,
            Command::Load { target, asset } => self.load(target, asset).await?,
            Command::OpenFile { target, path } => self.open_file(target, path).await?,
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
            Command::ExportTrace { target, uri, path } => {
                self.export_trace(target, uri, path).await?
            }
            Command::OpenTrace { path } => self.open_trace(path, trace_generation).await?,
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
                let snapshot = self.commit(&operation, None, actor)?;
                lock(&self.published, PUBLISHED_POISONED).workspace = snapshot;
            }
            Command::WorkspaceAt(operation, revision) => self.workspace_at(&operation, revision)?,
            Command::WorkspaceResolved(resolved) => self.report_resolved(resolved),
        }
        Ok(())
    }

    async fn create(&self, kind: SessionKind, asset: Option<String>) -> io::Result<()> {
        let info = self
            .host
            .create(kind, asset.as_deref(), Actor::Desktop)
            .await?;
        self.select(info.id.clone());
        if info.asset.is_some() {
            self.host.run(&info.id, Actor::Desktop).await?;
        }
        Ok(())
    }

    async fn load(&self, target: SessionTarget, asset: String) -> io::Result<()> {
        let (info, epoch) = self
            .host
            .load_at(
                &target.id,
                target.created_unix_ms,
                target.epoch,
                &asset,
                Actor::Desktop,
            )
            .await?;
        self.host
            .run_at(&info.id, info.created_unix_ms, epoch, Actor::Desktop)
            .await
    }

    async fn open_file(&self, target: OpenTarget, path: PathBuf) -> io::Result<()> {
        // Approval writes the catalog durably; keep that off the
        // async executor (E5). Errors propagate unchanged.
        let asset = self.approve_asset(path).await?;
        let session = match target {
            OpenTarget::Existing(target) => {
                let (info, epoch) = self
                    .host
                    .load_at(
                        &target.id,
                        target.created_unix_ms,
                        target.epoch,
                        &asset,
                        Actor::Desktop,
                    )
                    .await?;
                // A reset between load and run must not autoplay unrelated
                // content in this console.
                self.host
                    .run_at(&info.id, info.created_unix_ms, epoch, Actor::Desktop)
                    .await?;
                info.id
            }
            OpenTarget::New => {
                let kind = SessionKind::Secondary { parent: None };
                let info = self.host.create(kind, Some(&asset), Actor::Desktop).await?;
                self.host.run(&info.id, Actor::Desktop).await?;
                info.id
            }
        };
        self.select(session);
        Ok(())
    }

    async fn export_trace(
        &self,
        target: SessionTarget,
        uri: String,
        path: PathBuf,
    ) -> io::Result<()> {
        let host = self.host.clone();
        tokio::task::spawn_blocking(move || {
            let expected = (target.created_unix_ms, target.epoch);
            if !debug_target_current(&host, &target.id, expected) {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "Guest changed before export",
                ));
            }
            let data = host.asset_service().read_debug_artifact(
                &target.id,
                &uri,
                lotus_session::artifacts::MAX_ARTIFACT_BYTES as usize,
                &DebugCancellation::default(),
            )?;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)?;
            io::Write::write_all(&mut file, &data)
        })
        .await
        .map_err(io::Error::other)?
    }

    async fn open_trace(&self, path: PathBuf, trace_generation: Option<u64>) -> io::Result<()> {
        let view = tokio::task::spawn_blocking(move || load_trace(&path)).await;
        let mut update = lock(&self.published, PUBLISHED_POISONED);
        if trace_generation == Some(self.result_generation.load(Ordering::Acquire))
            && self.inspection_selection.borrow().panel == Panel::Result
        {
            update.publish_inspection(InspectionSnapshot {
                target: None,
                panel: Panel::Result,
                offset: None,
                cpu: Default::default(),
                view: Arc::new(view.map_err(io::Error::other)??),
            });
        }
        Ok(())
    }

    fn workspace_at(
        &self,
        operation: &lotus_session::workspace::Operation,
        revision: u64,
    ) -> io::Result<()> {
        let snapshot = match self.commit(operation, Some(revision), Actor::Desktop) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                let mut update = lock(&self.published, PUBLISHED_POISONED);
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
        let mut update = lock(&self.published, PUBLISHED_POISONED);
        match &snapshot.layout {
            // A desktop drop returning to single view also selects the remaining
            // tile, but only after the revision check succeeds.
            lotus_session::workspace::Layout::Single { session, .. } => {
                update.selected.clone_from(session);
                self.reveal.store(false, Ordering::Release);
            }
            // A click or keyboard traversal focused a tile: the row selection
            // follows it so inspector, gauges and toolbar name the same session.
            _ if matches!(
                operation,
                lotus_session::workspace::Operation::FocusViewport { .. }
            ) =>
            {
                if let Some(focused) = snapshot.focused_session() {
                    update.selected = focused.to_string();
                }
            }
            _ => {}
        }
        update.workspace = snapshot;
        Ok(())
    }

    /// Record how the window resolved `Auto` for a revision (lotus#69).
    fn report_resolved(&self, resolved: lotus_session::workspace::Resolved) {
        self.host
            .workspace_authority()
            .report_workspace_resolved(resolved);
    }

    pub(super) fn request_gdb(&self, target: SessionTarget, action: GdbAction) {
        let gdb_target = lotus_gdb::Target::from(&target);
        if !gdb_target.current(&self.host) {
            return;
        }
        let mut update = lock(&self.published, PUBLISHED_POISONED);
        if matches!(
            update.gdb_feedback.get(&target),
            Some(GdbFeedback::Pending(_))
        ) {
            return;
        }
        update
            .gdb_feedback
            .insert(target.clone(), GdbFeedback::Pending(action));
        drop(update);
        wake_window(&self.window_updates, &self.preview_visible);
        let executor = self.clone();
        tokio::spawn(async move {
            let result = match action {
                GdbAction::Start { port } => executor
                    .gdb
                    .start(gdb_target.clone(), port)
                    .await
                    .map(|_| ()),
                GdbAction::Stop => executor.gdb.stop(&gdb_target).await,
                GdbAction::Status => executor.gdb.status(&gdb_target).map(|_| ()),
            };
            let mut update = lock(&executor.published, PUBLISHED_POISONED);
            if gdb_target.current(&executor.host) && target.resolve(&update.sessions).is_some() {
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
                wake_window(&executor.window_updates, &executor.preview_visible);
            }
        });
    }

    pub(super) fn start_debug(&self, target: SessionTarget, panel: Panel, action: DebugAction) {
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
        let mut update = lock(&self.published, PUBLISHED_POISONED);
        let mut active = lock(&self.active_debug, ACTIVE_DEBUG_POISONED);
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
        wake_window(&self.window_updates, &self.preview_visible);
        if !allowed {
            return;
        }
        let cancellation = DebugCancellation::default();
        active.insert(id, (target.clone(), cancellation.clone()));
        drop(active);
        drop(update);
        self.spawn_debug_run(id, target, panel, action, cancellation);
    }

    /// Spawn one debug run and record its status when it finishes.
    fn spawn_debug_run(
        &self,
        id: u64,
        target: SessionTarget,
        panel: Panel,
        action: Arc<DebugAction>,
        cancellation: DebugCancellation,
    ) {
        let executor = self.clone();
        tokio::spawn(async move {
            let status = executor
                .run_debug(&target, panel, action, cancellation)
                .await;
            let mut update = lock(&executor.published, PUBLISHED_POISONED);
            if let Some(request) = Arc::make_mut(&mut update.debug_requests)
                .iter_mut()
                .find(|request| request.id == id && matches!(request.status, DebugStatus::Running))
            {
                request.status = status;
                wake_window(&executor.window_updates, &executor.preview_visible);
            }
            lock(&executor.active_debug, ACTIVE_DEBUG_POISONED).remove(&id);
        });
    }

    pub(super) fn cancel_debug(&self, id: u64) {
        let mut update = lock(&self.published, PUBLISHED_POISONED);
        if let Some(request) = Arc::make_mut(&mut update.debug_requests)
            .iter_mut()
            .find(|request| request.id == id && matches!(request.status, DebugStatus::Running))
        {
            let mut active = lock(&self.active_debug, ACTIVE_DEBUG_POISONED);
            if let Some((_, cancellation)) = active.get(&id) {
                let dispatched = cancellation.cancel();
                if !dispatched {
                    active.remove(&id);
                }
                request.status = DebugStatus::Cancelled { dispatched };
                wake_window(&self.window_updates, &self.preview_visible);
            }
        }
    }

    pub(super) fn target_exists(&self, target: &SessionTarget) -> bool {
        self.host
            .session_registry()
            .summary(&target.id)
            .is_ok_and(|summary| target.resolve(std::slice::from_ref(&summary)).is_some())
    }

    pub(super) async fn run_debug(
        &self,
        target: &SessionTarget,
        panel: Panel,
        action: Arc<DebugAction>,
        cancellation: DebugCancellation,
    ) -> DebugStatus {
        if !self.target_exists(target) {
            return DebugStatus::Expired;
        }
        let reply = self
            .debug_reply(target, panel, &action, &cancellation)
            .await;
        let status = match reply {
            Ok(value)
                if cancellation.check().is_ok()
                    && target.accepts_reply(&value)
                    && self.target_exists(target) =>
            {
                let executor = self.clone();
                let target = target.clone();
                let action = action.clone();
                let cancellation = cancellation.clone();
                tokio::task::spawn_blocking(move || {
                    debug_result::debug_result(&executor, &target, &action, value, &cancellation)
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

    /// Send the debug command and get the worker reply, if the action has one.
    async fn debug_reply(
        &self,
        target: &SessionTarget,
        panel: Panel,
        action: &DebugAction,
        cancellation: &DebugCancellation,
    ) -> io::Result<Value> {
        match action {
            DebugAction::Native(command)
            | DebugAction::PatchMemory(command, _)
            | DebugAction::ScanAt(command, _)
            | DebugAction::KernelAt(command, _, _) => {
                let precondition = debug_precondition(action, panel, command);
                lotus_session::supervisor::debug_at_cancellable(
                    &self.host,
                    &target.id,
                    (target.created_unix_ms, target.epoch),
                    command,
                    Actor::Desktop,
                    cancellation,
                    precondition,
                )
                .await
            }
            DebugAction::CompareGpuDraws { .. } | DebugAction::PreviewGpuTexture { .. } => {
                Ok(Value::Null)
            }
        }
    }

    pub(super) fn load_draw_capture(
        &self,
        artifact: &DrawArtifact,
        cancellation: &DebugCancellation,
    ) -> io::Result<Value> {
        let bytes = self.host.asset_service().read_debug_artifact(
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

    pub(super) fn format_debug(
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
            image = surface_image::surface_image(
                self.host.asset_service(),
                target,
                &value,
                cancellation,
            )?;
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
}
