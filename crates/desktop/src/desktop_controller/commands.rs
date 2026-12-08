//! Command execution from the window queue and the selection transitions
//! that drive it.

use std::io;

use std::sync::mpsc;

use super::lock;
use super::update::wake_window;
use super::Actor;
use super::Arc;
use super::Command;
use super::DebugAction;
use super::DebugCancellation;
use super::Inspection;
use super::InspectionSnapshot;
use super::Loops;
use super::OpenTarget;
use super::Ordering;
use super::Panel;
use super::SessionKind;
use super::TryRecvError;
use super::WorkspaceRejection;

impl Loops {
    /// Selects `id` and asks [`Loops::show_selected`] to show it.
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
            let loops = self.clone();
            tokio::spawn(async move {
                let result = loops.execute(command, trace_generation).await;
                let mut update = lock(&loops.published);
                match result {
                    Ok(()) => update.error.clear(),
                    Err(error) => update.error = error.to_string(),
                }
                loops.pending.fetch_sub(1, Ordering::AcqRel);
                wake_window(&loops.window_updates, &loops.preview_visible);
            });
        }
        true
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
                let asset = {
                    let host = self.host.clone();
                    tokio::task::spawn_blocking(move || host.approve_local_asset(&path))
                        .await
                        .map_err(io::Error::other)??
                };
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
}
