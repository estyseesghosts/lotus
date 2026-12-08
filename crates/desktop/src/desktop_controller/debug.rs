//! Debug requests, GDB actions and the bounded capture/trace results the
//! inspector renders.

use std::io;

use super::debug_requires_control;
use super::lock;
use super::update::wake_window;
use super::Actor;
use super::Arc;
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
use super::Loops;
use super::Ordering;
use super::Panel;
use super::SessionTarget;
use super::Value;
use super::DEBUG_HISTORY;
use super::DEBUG_IN_FLIGHT;
use super::DEBUG_PER_SESSION;

impl Loops {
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
                wake_window(&loops.window_updates, &loops.preview_visible);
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
        let loops = self.clone();
        tokio::spawn(async move {
            let status = loops.run_debug(&target, panel, action, cancellation).await;
            let mut update = lock(&loops.published);
            if let Some(request) = Arc::make_mut(&mut update.debug_requests)
                .iter_mut()
                .find(|request| request.id == id && matches!(request.status, DebugStatus::Running))
            {
                request.status = status;
                wake_window(&loops.window_updates, &loops.preview_visible);
            }
            lock(&loops.active_debug).remove(&id);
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

    pub(super) async fn dispatch_debug(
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

    pub(super) fn target_exists(&self, target: &SessionTarget) -> bool {
        self.host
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

    pub(super) fn load_draw_capture(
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
}
