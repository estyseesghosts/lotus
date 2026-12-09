//! Debugger dispatch: leases, cancellable commands, symbol binding, build
//! relaunch and artifact import. Worker exchange order is unchanged; this is
//! a mechanical owner split.

use sha2::Digest;

use std::fs;
use std::io;

use super::actor_client;
use super::check_debug_target;
use super::command_name;
use super::debug_cancelled;
use super::debug_requires_control;
use super::debug_router::execution::check_lease;
use super::debug_router::execution::release_debug_lease;
use super::lock;
use super::pause_if_running;
use super::supervisor::observe;
use super::Actor;
use super::DebugCancellation;
use super::DebugPhase;
use super::DebugPrecondition;
use super::DebugScope;
use super::NativeSession;
use super::Ordering;
use super::SessionHandle;
use super::Supervisor;
use crate::policy::SnapshotSlot;
use sha2::Sha256;

const INFO_POISONED: &str = "SessionHandle.info mutex poisoned: a thread panicked while holding it";

/// Ask the worker to decorate the reply, except for build commands.
async fn decorate(
    handle: &SessionHandle,
    command: &lotus_protocol::debug::DebugCommand,
    result: &mut serde_json::Value,
) {
    use lotus_protocol::debug::DebugCommand;
    if !matches!(
        command,
        DebugCommand::Build { .. }
            | DebugCommand::BuildStatus { .. }
            | DebugCommand::BuildCancel { .. }
            | DebugCommand::CompareBuilds { .. }
    ) {
        crate::native_session::decorate(&*handle.native.lock().await, result);
    }
}

impl Supervisor {
    /// Typed debugger entry point shared by CLI, MCP, desktop and GDB.
    pub async fn debug(
        &self,
        id: &str,
        command: &lotus_protocol::debug::DebugCommand,
        actor: Actor,
    ) -> io::Result<serde_json::Value> {
        self.debug_as(id, command, actor_client(actor)).await
    }

    /// Dispatch against the guest that supplied a desktop inspector action.
    /// The revision is checked with the same lock that serializes worker
    /// commands, including reset and load. CLI and MCP keep their existing
    /// session-scoped dispatch through `debug_as`.
    pub async fn debug_at(
        &self,
        id: &str,
        created_unix_ms: u64,
        epoch: u64,
        command: &lotus_protocol::debug::DebugCommand,
        actor: Actor,
    ) -> io::Result<serde_json::Value> {
        self.debug_as_checked(
            id,
            command,
            actor_client(actor),
            DebugScope {
                target: Some((created_unix_ms, epoch)),
                cancellation: None,
                precondition: DebugPrecondition::None,
            },
        )
        .await
    }

    /// Cancel queued desktop work, or drain a dispatched operation before
    /// releasing its worker lock. The caller keeps polling this future until it returns.
    pub async fn debug_at_cancellable(
        &self,
        id: &str,
        expected: (u64, u64),
        command: &lotus_protocol::debug::DebugCommand,
        actor: Actor,
        cancellation: &DebugCancellation,
        precondition: DebugPrecondition<'_>,
    ) -> io::Result<serde_json::Value> {
        let scope = DebugScope {
            target: Some(expected),
            cancellation: Some(cancellation),
            precondition,
        };
        let mut phase = cancellation.0.subscribe();
        tokio::select! {
            biased;
            _ = phase.wait_for(|phase| *phase == DebugPhase::Cancelled) => Err(debug_cancelled()),
            result = self.debug_as_checked(id, command, actor_client(actor), scope) => result,
        }
    }

    /// Worker notifications for debug replies.
    pub async fn subscribe(
        &self,
        id: &str,
    ) -> io::Result<tokio::sync::broadcast::Receiver<serde_json::Value>> {
        let handle = self.session_registry.handle(id)?;
        let subscribed = Ok(handle.native.lock().await.subscribe());
        subscribed
    }

    /// Connection-specific identity is supplied by a trusted adapter, never by a tool argument.
    pub async fn debug_as(
        &self,
        id: &str,
        command: &lotus_protocol::debug::DebugCommand,
        client: &str,
    ) -> io::Result<serde_json::Value> {
        self.debug_as_checked(id, command, client, DebugScope::default())
            .await
    }

    /// A connection-specific actor whose debugger is bound to one guest epoch.
    pub async fn debug_as_at(
        &self,
        id: &str,
        expected: (u64, u64),
        command: &lotus_protocol::debug::DebugCommand,
        client: &str,
    ) -> io::Result<serde_json::Value> {
        self.debug_as_checked(
            id,
            command,
            client,
            DebugScope {
                target: Some(expected),
                cancellation: None,
                precondition: DebugPrecondition::None,
            },
        )
        .await
    }

    /// Release only this connection's lease on the original session. This must
    /// work during teardown even when the original guest epoch has expired.
    pub async fn release_debug_lease_at(
        &self,
        id: &str,
        created_unix_ms: u64,
        client: &str,
    ) -> io::Result<()> {
        let handle = self.session_registry.handle(id)?;
        let _native = handle.native.lock().await;
        if handle.info().created_unix_ms != created_unix_ms {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "debug session changed",
            ));
        }
        release_debug_lease(&handle, client, client)
    }

    pub(super) async fn debug_as_checked(
        &self,
        id: &str,
        command: &lotus_protocol::debug::DebugCommand,
        client: &str,
        scope: DebugScope<'_>,
    ) -> io::Result<serde_json::Value> {
        use crate::policy::Tool;
        use lotus_protocol::debug::{DebugCommand, GpuCapture};
        command.validate().map_err(io::Error::other)?;
        if debug_requires_control(command) {
            self.require_control()?;
        }
        let handle = self.session_registry.handle(id)?;
        // Saved debugger defaults fill fields the request omits (lotus#56), for every frontend.
        let filled =
            self.settings_service
                .fill_for_command(&self.session_registry, &handle, id, command)?;
        let command = match &filled {
            Some(filled) => {
                filled.validate().map_err(io::Error::other)?;
                filled
            }
            None => command,
        };
        // Host-wide budgets (crate::policy). Session-long tools take a permit before any
        // await and record it after the worker accepted; one-shot full-state work holds a slot.
        let admission = match command {
            DebugCommand::RewindConfigure {
                enabled,
                budget_mib,
                compression_queue,
                ..
            } => Some((
                self.budgets
                    .reserve_rewind(id, *enabled, *budget_mib, *compression_queue),
                *enabled,
            )),
            DebugCommand::GpuConfigure {
                enabled, capture, ..
            } => {
                let active = *enabled && *capture != Some(GpuCapture::Counters);
                Some((self.budgets.reserve(Tool::GpuCapture, id, active), active))
            }
            _ => None,
        };
        let permit = match admission {
            Some((reservation, enable)) => match reservation {
                Ok(permit) => Some((permit, enable)),
                Err(error) => {
                    handle.telemetry().policy_note = error.to_string();
                    return Err(error);
                }
            },
            None => None,
        };
        let slot = self.snapshot_slot(&handle, command).await?;
        let mut result = self.debug_inner(id, command, client, scope, permit).await?;
        drop(slot);
        decorate(&handle, command, &mut result).await;
        Ok(result)
    }

    /// Wait for a host-wide snapshot slot when the command needs one, recording the wait.
    async fn snapshot_slot(
        &self,
        handle: &SessionHandle,
        command: &lotus_protocol::debug::DebugCommand,
    ) -> io::Result<Option<SnapshotSlot<'_>>> {
        use lotus_protocol::debug::DebugCommand;
        let slot = match command {
            DebugCommand::SaveState { .. }
            | DebugCommand::LoadState { .. }
            | DebugCommand::CitraceStart
            | DebugCommand::CitraceReplay
            | DebugCommand::Fork { .. }
            | DebugCommand::Matrix { .. } => {
                let slot = self.budgets.snapshot(command_name(command)).await;
                handle.telemetry().policy_note = match &slot {
                    Ok(slot) if !slot.waited.is_zero() => format!(
                        "{} waited {} ms for a snapshot slot",
                        command_name(command),
                        slot.waited.as_millis()
                    ),
                    Ok(_) => String::new(),
                    Err(error) => error.to_string(),
                };
                Some(slot?)
            }
            _ => None,
        };
        Ok(slot)
    }

    pub(super) async fn debug_inner(
        &self,
        id: &str,
        command: &lotus_protocol::debug::DebugCommand,
        client: &str,
        scope: DebugScope<'_>,
        permit: Option<(crate::policy::ToolPermit<'_>, bool)>,
    ) -> io::Result<serde_json::Value> {
        use super::debug_router::DebugRoute;
        let handle = self.session_registry.handle(id)?;
        let route = super::debug_router::classify(command);
        match route {
            DebugRoute::HostPresentation => {
                super::debug_router::check_scoped_target(&handle, &scope, command).await?;
                return super::debug_router::host_presentation::run(
                    self, &handle, id, command, client,
                )
                .await;
            }
            DebugRoute::Build => {
                super::debug_router::debug_route::check_scoped_target(&handle, &scope, command)
                    .await?;
                return super::debug_router::build_operations::run(
                    self, &handle, id, command, client, &scope,
                )
                .await;
            }
            _ => {}
        }
        if matches!(command, lotus_protocol::debug::DebugCommand::Stop) {
            return super::debug_router::execution::run_stop(
                self, &handle, command, &scope, client, id,
            )
            .await;
        }
        let mut native = handle.native.lock().await;
        super::debug_router::check_preconditions(&handle, &native, &scope, command)?;
        scope.dispatch()?;
        super::debug_router::dispatch(
            super::debug_router::Dispatch {
                host: self,
                handle: &handle,
                native: &mut native,
                command,
                client,
                id,
            },
            &scope,
            permit,
            route,
        )
        .await
    }

    /// Bind ELF `asset` after verifying it against guest memory (lotus#76), then re-arm
    /// source breakpoints at its addresses (lotus#77). The file is read again on every
    /// call, so a rebuilt ELF is picked up. A failed verification keeps the old binding.
    pub(super) async fn bind_symbols(
        &self,
        handle: &SessionHandle,
        native: &mut NativeSession,
        asset: &str,
        check: &(dyn Fn() -> io::Result<()> + Sync),
    ) -> io::Result<serde_json::Value> {
        let path = self.resolve_asset(asset)?;
        if fs::metadata(&path)?.len() > 128 << 20 {
            return Err(io::Error::other("ELF exceeds budget"));
        }
        let bytes = fs::read(path)?;
        let symbols = lotus_debugger::symbols::Symbols::parse(&bytes)?;
        let count = symbols.count();
        let sha256 = format!("{:x}", Sha256::digest(bytes));
        let generation = handle.symbol_generation.fetch_add(1, Ordering::AcqRel) + 1;
        let image =
            crate::debug_image::DebugImage::bind(native, asset, symbols, sha256, generation, check)
                .await?;
        let mut result = image.describe();
        result["symbols"] = count.into();
        result["sections"] =
            serde_json::to_value(image.index.sections()).map_err(io::Error::other)?;
        lock(&handle.symbols, "SessionHandle.symbols").bind(image);
        if !lock(
            &handle.source_breakpoints,
            "SessionHandle.source_breakpoints",
        )
        .is_empty()
        {
            // The worker sets breakpoints only while paused (`debug.h`, "mutation requires
            // paused execution"), like other mutations.
            handle.set_playing(false);
            pause_if_running(native).await?;
            result["source_breakpoints"] =
                crate::source_debug::rearm(&handle.symbols, &handle.source_breakpoints, native)
                    .await;
        }
        Ok(result)
    }

    /// Load a successful build's 3DSX into this session like `load`, which replaces the
    /// content and keeps the session's storage, then bind the build's ELF. Source
    /// breakpoints re-bind to the new ELF (lotus#77); a CIA must be installed before boot
    /// (`install_cia`), which a running session cannot do, so CIA builds are refused.
    pub(super) async fn relaunch_build(
        &self,
        id: &str,
        handle: &SessionHandle,
        job: u64,
        client: &str,
        scope: &DebugScope<'_>,
    ) -> io::Result<serde_json::Value> {
        self.require_control()?;
        let record = self.builds.record(job)?;
        if record.kind != "3dsx" {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "build job {job} produced a .{} ({}); relaunch_build loads 3DSX content. \
                     Install a CIA with install_cia in a new session before it boots",
                    record.kind, record.output.asset
                ),
            ));
        }
        let content = self.resolve_asset(&record.output.asset)?;
        let mut native = handle.native.lock().await;
        check_debug_target(scope.target, handle.info().created_unix_ms, native.epoch())?;
        check_lease(handle, client)?;
        scope.dispatch()?;
        handle.set_playing(false);
        pause_if_running(&mut native).await?;
        handle.cancel_input(true);
        let status = self.load_with_gpu_admission(&mut native, &content).await?;
        observe(handle, &native, &status);
        lock(&handle.symbols, "SessionHandle.symbols")
            .set_asset(record.elf.as_ref().map(|elf| elf.asset.clone()));
        let breakpoints = self.rebind_source_breakpoints(handle, &mut native).await;
        self.budgets.clear_recordings(id);
        lock(&handle.info, INFO_POISONED).asset = Some(record.output.asset.clone());
        self.settings_service.bump_revision();
        handle.record(Actor::Host, "relaunch_build");
        let epoch = native.epoch();
        let symbols = match (&record.elf, &breakpoints) {
            (None, _) => serde_json::Value::Null,
            (_, Some(rebound)) if rebound["image"].is_object() => {
                serde_json::json!({"image": rebound["image"]})
            }
            (_, Some(rebound)) => serde_json::json!({"bind_failed": rebound["rebind_failed"]}),
            (Some(elf), None) => match self
                .bind_symbols(handle, &mut native, &elf.asset, &|| Ok(()))
                .await
            {
                Ok(image) => serde_json::json!({"image": image}),
                Err(error) => serde_json::json!({"bind_failed": error.to_string()}),
            },
        };
        Ok(serde_json::json!({
            "relaunched": job,
            "epoch": epoch,
            "build": record,
            "symbols": symbols,
            "source_breakpoints": breakpoints,
        }))
    }

    /// After a guest epoch change (load, reset, state load, replay, reverse execution):
    /// remove the old build's source-breakpoint addresses, then re-bind the last ELF asset
    /// and re-arm them, so they survive restarts and rebuilds without a stale address.
    /// Returns what happened, or `None` when there are no source breakpoints.
    pub(super) async fn rebind_source_breakpoints(
        &self,
        handle: &SessionHandle,
        native: &mut NativeSession,
    ) -> Option<serde_json::Value> {
        crate::source_debug::retire(&handle.source_breakpoints, native).await;
        if lock(
            &handle.source_breakpoints,
            "SessionHandle.source_breakpoints",
        )
        .is_empty()
        {
            return None;
        }
        let asset = lock(&handle.symbols, "SessionHandle.symbols")
            .asset()?
            .to_string();
        Some(
            match self.bind_symbols(handle, native, &asset, &|| Ok(())).await {
                Ok(bound) => serde_json::json!({"rebound": asset, "image": bound}),
                Err(error) => {
                    let reason =
                        format!("re-binding {asset} after the epoch change failed: {error}");
                    crate::source_debug::defer(&handle.source_breakpoints, &reason);
                    serde_json::json!({"rebind_failed": reason})
                }
            },
        )
    }
}
