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
use super::operation::lock;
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
        let mut update = lock(&self.published);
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
        let snapshot = if !reveal || shown {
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
        let mut update = lock(&self.published);
        let changed = update.workspace != snapshot;
        if changed {
            update.workspace = snapshot;
        }
        changed
    }

    /// Returns false once the window side has gone away.
    pub(super) fn drain_commands(&self, receiver: &mpsc::Receiver<Command>) -> bool {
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
            let executor = self.clone();
            tokio::spawn(async move {
                let result = executor.execute(command, trace_generation).await;
                let mut update = lock(&executor.published);
                match result {
                    Ok(()) => update.error.clear(),
                    Err(error) => update.error = error.to_string(),
                }
                executor.pending.fetch_sub(1, Ordering::AcqRel);
                wake_window(&executor.window_updates, &executor.preview_visible);
            });
        }
        true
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
            self.host.allows_control(),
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
                // Approval writes the catalog durably; keep that off the
                // async executor (E5). Errors propagate unchanged.
                let asset = self.approve_asset(path).await?;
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
            Command::ExportTrace { target, uri, path } => {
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
                .map_err(io::Error::other)??;
            }
            Command::OpenTrace { path } => {
                let view = tokio::task::spawn_blocking(move || Inspection::load_trace(&path)).await;
                let mut update = lock(&self.published);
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
                let snapshot = self.commit(&operation, None, actor)?;
                lock(&self.published).workspace = snapshot;
            }
            Command::WorkspaceAt(operation, revision) => {
                let snapshot = match self.commit(&operation, Some(revision), actor) {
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
            Command::WorkspaceResolved(resolved) => self.report_resolved(resolved),
        }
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
            let mut update = lock(&executor.published);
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
            let mut update = lock(&executor.published);
            if let Some(request) = Arc::make_mut(&mut update.debug_requests)
                .iter_mut()
                .find(|request| request.id == id && matches!(request.status, DebugStatus::Running))
            {
                request.status = status;
                wake_window(&executor.window_updates, &executor.preview_visible);
            }
            lock(&executor.active_debug).remove(&id);
        });
    }

    pub(super) fn cancel_debug(&self, id: u64) {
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
        let reply = match &*action {
            DebugAction::Native(command)
            | DebugAction::PatchMemory(command, _)
            | DebugAction::ScanAt(command, _)
            | DebugAction::KernelAt(command, _, _) => {
                let precondition = debug_precondition(&action, panel, command);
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
                let executor = self.clone();
                let target = target.clone();
                tokio::task::spawn_blocking(move || match &*action {
                    DebugAction::Native(command)
                    | DebugAction::PatchMemory(command, _)
                    | DebugAction::ScanAt(command, _)
                    | DebugAction::KernelAt(command, _, _) => {
                        executor.format_debug(&target, command, value, &cancellation)
                    }
                    DebugAction::CompareGpuDraws { a, b } => {
                        if a.target != target || b.target != target || a.draw == b.draw {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidInput,
                                "Choose two different snapshots from this guest",
                            ));
                        }
                        let first =
                            executor
                                .load_draw_capture(a, &cancellation)
                                .map_err(|err| {
                                    io::Error::new(
                                        err.kind(),
                                        format!("Draw A ({}) · {err}", a.draw),
                                    )
                                })?;
                        let second =
                            executor
                                .load_draw_capture(b, &cancellation)
                                .map_err(|err| {
                                    io::Error::new(
                                        err.kind(),
                                        format!("Draw B ({}) · {err}", b.draw),
                                    )
                                })?;
                        let view = Inspection::compare_draws(&first, &second, target.epoch);
                        cancellation.check()?;
                        Ok((view, None))
                    }
                    DebugAction::PreviewGpuTexture { draw, resource } => {
                        let capture = executor.load_draw_capture(draw, &cancellation)?;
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
            image = surface_image(self.host.asset_service(), target, &value, cancellation)?;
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

/// Decode the surface image a `Surface` reply carries, if it has usable bounds.
fn surface_image(
    service: &lotus_session::supervisor::AssetService,
    target: &SessionTarget,
    value: &Value,
    cancellation: &DebugCancellation,
) -> io::Result<Option<DebugImage>> {
    if let (Some(uri), Some(width), Some(height)) = (
        value["artifacts"][0]["uri"].as_str(),
        value["width"].as_u64(),
        value["height"].as_u64(),
    ) {
        if width == 0 || height == 0 || width > 1024 || height > 1024 {
            return Err(io::Error::other("invalid surface image bounds"));
        }
        let size = (width * height * 4) as usize;
        let bytes = service.read_debug_artifact(&target.id, uri, size, cancellation)?;
        let pixels = image::RgbaImage::from_raw(width as u32, height as u32, bytes)
            .filter(|pixels| pixels.as_raw().len() == size)
            .ok_or_else(|| io::Error::other("invalid surface image bounds"))?;
        return Ok(Some(DebugImage::new(target, pixels)));
    }
    Ok(None)
}
