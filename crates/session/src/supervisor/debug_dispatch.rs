//! Debugger dispatch: leases, cancellable commands, symbol binding, build
//! relaunch and artifact import. Worker exchange order is unchanged; this is
//! a mechanical owner split.

use serde::Deserialize;
use sha2::Digest;

use std::fs;
use std::io;

use super::actor_client;
use super::check_debug_target;
use super::check_lease;
use super::command_name;
use super::debug_cancelled;
use super::debug_requires_control;
use super::lock;
use super::memory_reply_matches;
use super::observe;
use super::pause_if_running;
use super::recording;
use super::release_debug_lease;
use super::Actor;
use super::Arc;
use super::BTreeMap;
use super::DebugCancellation;
use super::DebugPhase;
use super::DebugPrecondition;
use super::DebugScope;
use super::NativeSession;
use super::NewArtifact;
use super::Ordering;
use super::Path;
use super::SessionHandle;
use super::SessionKind;
use super::SessionState;
use super::Sha256;
use super::Supervisor;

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

    pub async fn subscribe(
        &self,
        id: &str,
    ) -> io::Result<tokio::sync::broadcast::Receiver<serde_json::Value>> {
        Ok(self.handle(id)?.native.lock().await.subscribe())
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
        let handle = self.handle(id)?;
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
        let handle = self.handle(id)?;
        // Saved debugger defaults fill fields the request omits (lotus#56), for every frontend.
        let filled = match command {
            DebugCommand::RewindConfigure { enabled: true, .. }
            | DebugCommand::GpuConfigure { enabled: true, .. } => {
                let features = Arc::clone(&handle.telemetry().worker_features);
                self.debug_defaults(id)?.fill(command, &features)
            }
            _ => None,
        };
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
        let mut result = self.debug_inner(id, command, client, scope, permit).await?;
        drop(slot);
        if !matches!(
            command,
            DebugCommand::Build { .. }
                | DebugCommand::BuildStatus { .. }
                | DebugCommand::BuildCancel { .. }
                | DebugCommand::CompareBuilds { .. }
        ) {
            handle.native.lock().await.decorate(&mut result);
        }
        Ok(result)
    }

    pub(super) async fn debug_inner(
        &self,
        id: &str,
        command: &lotus_protocol::debug::DebugCommand,
        client: &str,
        scope: DebugScope<'_>,
        permit: Option<(crate::policy::ToolPermit<'_>, bool)>,
    ) -> io::Result<serde_json::Value> {
        use lotus_protocol::debug::DebugCommand;
        let handle = self.handle(id)?;
        // Host presentation and orchestration operations own their own
        // lock lifetimes. Check their scoped target before routing them.
        if scope.target.is_some()
            && matches!(
                command,
                DebugCommand::AudioFocus { .. }
                    | DebugCommand::CaptureScaled { .. }
                    | DebugCommand::Matrix { .. }
                    | DebugCommand::Build { .. }
                    | DebugCommand::BuildStatus { .. }
                    | DebugCommand::BuildCancel { .. }
                    | DebugCommand::CompareBuilds { .. }
            )
        {
            let native = handle.native.lock().await;
            check_debug_target(scope.target, handle.info().created_unix_ms, native.epoch())?;
            scope.dispatch()?;
        }
        if let DebugCommand::AudioFocus { enabled } = command {
            return self.focus_audio(id, *enabled).await;
        }
        if let DebugCommand::CaptureScaled { scale } = command {
            let artifacts = self.capture_scaled(id, *scale).await?;
            return Ok(serde_json::json!({"artifacts":artifacts,"scale":scale}));
        }
        if let DebugCommand::Matrix {
            profiles,
            frames,
            checkpoints,
            repeats,
        } = command
        {
            return self
                .matrix(id, profiles, *frames, checkpoints, *repeats, client)
                .await;
        }
        // Builds run outside every session; only `relaunch_build` touches this one.
        match command {
            DebugCommand::Build { profile } => {
                self.require_control()?;
                return self.builds.start(profile);
            }
            DebugCommand::BuildStatus { job, log_from } => {
                let mut status = self.builds.status(*job, *log_from)?;
                status["active_asset"] = serde_json::json!(lock(&handle.info).asset);
                return Ok(status);
            }
            DebugCommand::BuildCancel { job } => {
                self.require_control()?;
                return self.builds.cancel(*job);
            }
            DebugCommand::CompareBuilds { a, b } => {
                let (builds, a, b) = (self.builds.clone(), *a, *b);
                return tokio::task::spawn_blocking(move || builds.compare(a, b))
                    .await
                    .map_err(io::Error::other)?;
            }
            DebugCommand::RelaunchBuild { job } => {
                return self.relaunch_build(id, &handle, *job, client, &scope).await;
            }
            _ => {}
        }
        if matches!(command, DebugCommand::Stop) {
            let metadata = {
                let native = handle.native.lock().await;
                check_debug_target(scope.target, handle.info().created_unix_ms, native.epoch())?;
                check_lease(&handle, client)?;
                scope.dispatch()?;
                if !handle.close() {
                    return Err(io::Error::other("session is already stopping"));
                }
                native.metadata()
            };
            self.stop_claimed(id, Actor::Host, handle).await?;
            return Ok(serde_json::json!({"state":"stopped","metadata":metadata}));
        }
        let mut native = handle.native.lock().await;
        check_debug_target(scope.target, handle.info().created_unix_ms, native.epoch())?;
        if scope.target.is_some() && (handle.is_closed() || !native.state().is_active()) {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "debug session is stopping",
            ));
        }
        let needs_pause = matches!(
            scope.precondition,
            DebugPrecondition::Paused | DebugPrecondition::MemoryBytes(_)
        ) || matches!(scope.precondition, DebugPrecondition::Thread { .. })
            && !matches!(command, DebugCommand::ThreadRegisters { .. });
        if needs_pause
            && (handle.playing.load(Ordering::Acquire) || native.state() != SessionState::Paused)
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Pause the guest before using this inspector action",
            ));
        }
        if let Some(feature) = command.required_feature() {
            native.require(feature)?;
        }
        if let DebugPrecondition::ScanGeneration(generation) = scope.precondition {
            native.check_scan_generation(generation)?;
        }
        scope.dispatch()?;
        if let DebugCommand::StorageBrowse {
            area,
            path,
            offset,
            limit,
        } = command
        {
            let mut result = self.browse_storage(&handle.root, *area, path, *offset, *limit)?;
            native.decorate(&mut result);
            return Ok(result);
        }
        if let DebugCommand::InstallCia { asset } | DebugCommand::ContentTransform { asset, .. } =
            command
        {
            check_lease(&handle, client)?;
            handle.set_playing(false);
            pause_if_running(&mut native).await?;
            let kind = if matches!(command, DebugCommand::InstallCia { .. }) {
                lotus_protocol::debug::AssetKind::Cia
            } else {
                lotus_protocol::debug::AssetKind::Rom
            };
            crate::assets::mount(&handle.root, &self.resolve_asset(asset)?, kind)?;
            let mut result = native.debug(command).await?;
            self.import_debug_artifacts(id, &handle.root, &mut result)?;
            return Ok(result);
        }
        if let DebugCommand::LeaseAcquire { owner } = command {
            if owner != client {
                return Err(io::Error::other("lease owner must match this connection"));
            }
            let mut lease = lock(&handle.lease);
            if lease.as_ref().is_some_and(|owner| owner != client) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "debug lease held by another client",
                ));
            }
            *lease = Some(client.to_string());
            handle.telemetry().desktop_debug_lease_blocked = client != actor_client(Actor::Desktop);
            return Ok(serde_json::json!({"lease": client}));
        }
        if let DebugCommand::Fork { count, overrides } = command {
            check_lease(&handle, client)?;
            let asset = handle
                .info()
                .asset
                .ok_or_else(|| io::Error::other("fork requires approved loaded content"))?;
            if self.sessions().len() + usize::from(*count) > self.max_sessions() {
                return Err(io::Error::other("fork exceeds host session limit"));
            }
            handle.set_playing(false);
            pause_if_running(&mut native).await?;
            let checkpoint = "lotus-fork";
            native
                .debug(&DebugCommand::SaveState {
                    name: checkpoint.into(),
                })
                .await?;
            // The savestate is taken with no FS operation pending (debug.h refuses otherwise);
            // flush so the copied card matches it.
            native.flush_storage().await?;
            let manifest: serde_json::Value =
                serde_json::from_slice(&fs::read(handle.root.join("native-manifest.json"))?)
                    .map_err(io::Error::other)?;
            let profile: BTreeMap<String, lotus_protocol::debug::SettingValue> =
                serde_json::from_value(manifest["settings"].clone()).map_err(io::Error::other)?;
            let mut created = Vec::new();
            let result=async {
                for _ in 0..*count {
                    let sibling=self.create_seeded(SessionKind::Secondary { parent:None },Some(&asset),Actor::Host,
                        Some((&handle.root,&profile)),None).await?;
                    created.push(sibling.clone());
                    let sibling_handle=self.handle(&sibling.id)?;
                    let mut target=sibling_handle.native.lock().await;
                    target.debug(&DebugCommand::LoadState { name:checkpoint.into() }).await?;
                    for (name,value) in overrides {
                        target.debug(&DebugCommand::SettingsSet { name:name.clone(),value:value.clone() }).await?;
                    }
                }
                Ok::<_,io::Error>(serde_json::json!({"forks":created,"source_session":id,"checkpoint":checkpoint,
                    "profile_hash":native.profile_hash(),"paused":true,"safe_point":true,"rasterizer_cache_flush":true}))
            }.await;
            if result.is_err() {
                for sibling in created {
                    let _ = self.stop(&sibling.id, Actor::Host).await;
                }
            }
            return result;
        }
        if let DebugCommand::AssetMount { asset, kind } = command {
            check_lease(&handle, client)?;
            if !matches!(
                kind,
                lotus_protocol::debug::AssetKind::MicWav
                    | lotus_protocol::debug::AssetKind::CameraBmp
                    | lotus_protocol::debug::AssetKind::Nfc
            ) && native.state() != SessionState::Idle
            {
                return Err(io::Error::other(
                    "system assets must be mounted before loading content",
                ));
            }
            handle.set_playing(false);
            pause_if_running(&mut native).await?;
            crate::assets::mount(&handle.root, &self.resolve_asset(asset)?, *kind)?;
            return native.debug(command).await;
        }
        if let DebugCommand::LeaseRelease { owner } = command {
            release_debug_lease(&handle, owner, client)?;
            return Ok(serde_json::json!({"released": client}));
        }
        if let DebugCommand::Disassemble {
            address,
            length,
            thumb,
        } = command
        {
            let result = native
                .debug(&DebugCommand::ReadMemory {
                    address: *address,
                    length: *length,
                })
                .await?;
            if let Some(cancellation) = scope.cancellation {
                cancellation.check()?;
            }
            let bytes: Vec<u8> =
                serde_json::from_value(result["bytes"].clone()).map_err(io::Error::other)?;
            let profile = native.profile_hash().to_owned();
            crate::debug_image::validate(&handle.symbols, &mut native).await?;
            let (source, dropped) = {
                let slot = lock(&handle.symbols);
                let source = slot
                    .image
                    .as_ref()
                    .map(|image| {
                        Ok::<_, io::Error>((image.index.locate(*address)?, image.describe()))
                    })
                    .transpose()?;
                (source, slot.dropped().map(str::to_string))
            };
            drop(native);
            let text = crate::disassembly::decode(&handle.root, *address, &bytes, *thumb).await?;
            let mut result = serde_json::json!({"address":address,"bytes":bytes,"thumb":thumb,"assembly":text,
                "paused":result["paused"],"safe_point":true,"rasterizer_cache_flush":true,
                "profile_hash":profile, "epoch":result["epoch"]});
            if let Some((location, image)) = source {
                result["source"] = serde_json::to_value(location).map_err(io::Error::other)?;
                result["elf_sha256"] = image["elf_sha256"].clone();
                result["image"] = image;
            } else if let Some(reason) = dropped {
                result["symbols_unavailable"] = reason.into();
            }
            return Ok(result);
        }
        if let DebugCommand::LoadSymbols { asset } = command {
            check_lease(&handle, client)?;
            let check = || scope.cancellation.map_or(Ok(()), DebugCancellation::check);
            return self.bind_symbols(&handle, &mut native, asset, &check).await;
        }
        if let DebugCommand::Symbolize { addresses } = command {
            crate::debug_image::validate(&handle.symbols, &mut native).await?;
            let slot = lock(&handle.symbols);
            let image = slot.image.as_ref().ok_or_else(|| slot.missing())?;
            let locations: io::Result<Vec<_>> = addresses
                .iter()
                .map(|address| image.index.locate(*address))
                .collect();
            return Ok(
                serde_json::json!({"locations":locations?, "elf_sha256":image.elf_sha256,
                "epoch":native.epoch(), "image":image.describe()}),
            );
        }
        let check = || scope.cancellation.map_or(Ok(()), DebugCancellation::check);
        match command {
            DebugCommand::SourceBreakpointSet { file, line } => {
                check_lease(&handle, client)?;
                handle.set_playing(false);
                pause_if_running(&mut native).await?;
                return crate::source_debug::set(
                    &handle.symbols,
                    &handle.source_breakpoints,
                    &mut native,
                    file,
                    *line,
                )
                .await;
            }
            DebugCommand::SourceBreakpointRemove { id } => {
                check_lease(&handle, client)?;
                handle.set_playing(false);
                pause_if_running(&mut native).await?;
                return crate::source_debug::remove(&handle.source_breakpoints, &mut native, *id)
                    .await;
            }
            DebugCommand::SourceBreakpoints => {
                return crate::source_debug::list(&handle.source_breakpoints, &mut native).await;
            }
            DebugCommand::SourceStep {
                core,
                mode,
                max_instructions,
            } => {
                check_lease(&handle, client)?;
                handle.set_playing(false);
                pause_if_running(&mut native).await?;
                handle.record(Actor::Host, client);
                return crate::source_debug::step(
                    &handle.symbols,
                    &mut native,
                    *core,
                    *mode,
                    *max_instructions,
                    &check,
                )
                .await;
            }
            DebugCommand::InspectVariable {
                core,
                frame,
                name,
                depth,
            } => {
                let query = name.clone().map_or(
                    lotus_debugger::variables::Query::Frame,
                    lotus_debugger::variables::Query::Name,
                );
                return crate::variables::inspect(
                    &handle.symbols,
                    &mut native,
                    *core,
                    *frame,
                    *depth,
                    query,
                )
                .await;
            }
            DebugCommand::InspectExpression {
                core,
                frame,
                expression,
                depth,
            } => {
                let query = lotus_debugger::variables::Query::Expression(expression.clone());
                return crate::variables::inspect(
                    &handle.symbols,
                    &mut native,
                    *core,
                    *frame,
                    *depth,
                    query,
                )
                .await;
            }
            DebugCommand::SourceExcerpt {
                file,
                line,
                context,
            } => {
                return crate::source_debug::excerpt(
                    &handle.symbols,
                    &mut native,
                    &self.config.source_roots,
                    file,
                    *line,
                    *context,
                )
                .await;
            }
            _ => {}
        }
        if let DebugCommand::ResolveSymbol { query } = command {
            crate::debug_image::validate(&handle.symbols, &mut native).await?;
            let slot = lock(&handle.symbols);
            let image = slot.image.as_ref().ok_or_else(|| slot.missing())?;
            return Ok(serde_json::json!({"addresses":image.index.resolve(query)?,
                "elf_sha256":image.elf_sha256, "epoch":native.epoch(), "image":image.describe()}));
        }
        // The native mutex serializes lease transitions with execution mutations.
        let memory_check = match (scope.precondition, command) {
            (
                DebugPrecondition::MemoryBytes(original),
                DebugCommand::WriteMemory { address, bytes },
            ) if original.len() == bytes.len() => Some((
                original,
                bytes,
                DebugCommand::ReadMemory {
                    address: *address,
                    length: bytes.len() as u32,
                },
            )),
            (DebugPrecondition::MemoryBytes(_), _) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Invalid memory edit precondition",
                ))
            }
            _ => None,
        };
        if let DebugPrecondition::Thread { process, thread } = scope.precondition {
            if command.mutates() {
                check_lease(&handle, client)?;
            }
            let matches_thread = match command {
                DebugCommand::ThreadRegisters { thread: id }
                | DebugCommand::WriteThreadRegister { thread: id, .. }
                | DebugCommand::Suspend {
                    thread: Some(id), ..
                } => *id == thread,
                DebugCommand::Backtrace { .. } => true,
                _ => false,
            };
            if !matches_thread {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Invalid thread action",
                ));
            }
            let snapshot = native.debug(&DebugCommand::Threads).await?;
            let current = snapshot["threads"].as_array().is_some_and(|threads| {
                threads
                    .iter()
                    .any(|entry| entry["id"] == thread && entry["process"] == process)
            });
            if !current {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "The selected guest thread no longer exists",
                ));
            }
            if let DebugCommand::Backtrace { core, .. } = command {
                let context = native
                    .debug(&DebugCommand::ThreadRegisters { thread })
                    .await?;
                if context["core"] != *core || context["thread"] != thread {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "The selected thread is no longer active on this core",
                    ));
                }
            }
        }
        if command.mutates() {
            check_lease(&handle, client)?;
            recording::note_intervention(&handle, native.epoch(), command, client);
            if let Some((original, _, read)) = &memory_check {
                let sampled = native.debug(read).await?;
                if !memory_reply_matches(&sampled, original) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Guest bytes changed. Read them again before editing.",
                    ));
                }
            }
            handle.set_playing(false);
            pause_if_running(&mut native).await?;
            handle.record(Actor::Host, client);
            // Load and reset start new content; state loads, replays and input commands set
            // worker input themselves, so later live states still apply but are never deduped.
            if matches!(command, DebugCommand::Load { .. } | DebugCommand::Reset) {
                handle.cancel_input(true);
            } else {
                lock(&handle.mailbox).forget();
            }
        }
        let epoch_before = native.epoch();
        let result = match command {
            DebugCommand::Status => native.status().await,
            DebugCommand::Reset => {
                let result = native.reset().await?;
                observe(&handle, &native, &result);
                self.budgets.clear_recordings(id);
                self.settings_revision.fetch_add(1, Ordering::AcqRel);
                Ok(result)
            }
            DebugCommand::Load { asset } => {
                let result = self
                    .load_with_gpu_admission(&mut native, &self.resolve_asset(asset)?)
                    .await?;
                observe(&handle, &native, &result);
                self.budgets.clear_recordings(id);
                lock(&handle.info).asset = Some(asset.clone());
                self.settings_revision.fetch_add(1, Ordering::AcqRel);
                Ok(result)
            }
            DebugCommand::Continue => {
                let result = native.run().await?;
                handle.set_playing(true);
                Ok(result)
            }
            DebugCommand::Pause => native.pause().await,
            DebugCommand::Advance { frames } => native.advance(*frames).await,
            _ => {
                let mut result = native.debug(command).await?;
                if let Some((_, bytes, read)) = &memory_check {
                    let readback = native.debug(read).await.map_err(|error| {
                        io::Error::new(
                            error.kind(),
                            format!("Write acknowledged, but readback failed: {error}"),
                        )
                    })?;
                    if !memory_reply_matches(&readback, bytes) {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "Write acknowledged, but readback differs from the requested bytes",
                        ));
                    }
                    result["readback_verified"] = true.into();
                }
                {
                    let mut telemetry = handle.telemetry();
                    telemetry.epoch = native.epoch();
                    if matches!(command, DebugCommand::GpuConfigure { .. }) {
                        telemetry.gpu_capture =
                            crate::telemetry::AcceptedGpuCapture::deserialize(&result)
                                .ok()
                                .filter(|accepted| {
                                    accepted.epoch == native.epoch()
                                        && accepted.stop_events.len() <= 8
                                })
                                .map(Arc::new);
                    }
                }
                // Keep the ledger in worker command order even when another
                // request acquires this session's native lock immediately.
                if let Some((permit, active)) = permit {
                    permit.commit(active);
                }
                if matches!(
                    command,
                    DebugCommand::SettingsSet { .. } | DebugCommand::SystemRegenerate { .. }
                ) {
                    self.settings_revision.fetch_add(1, Ordering::AcqRel);
                }
                self.import_debug_artifacts(id, &handle.root, &mut result)?;
                if matches!(command, DebugCommand::CrashReport { .. }) {
                    let build = lock(&handle.info)
                        .asset
                        .as_deref()
                        .and_then(|asset| self.builds.content_record(asset));
                    if let Some(build) = build {
                        result["build"] = serde_json::json!(build);
                    }
                }
                // Backtraces carry `frames`; crash reports nest them under `backtrace`.
                let frames_at = |result: &serde_json::Value| {
                    if result["frames"].is_array() {
                        Some("/frames")
                    } else if result["backtrace"]["frames"].is_array() {
                        Some("/backtrace/frames")
                    } else {
                        None
                    }
                };
                if let Some(pointer) = frames_at(&result) {
                    if crate::debug_image::validate(&handle.symbols, &mut native).await? {
                        let slot = lock(&handle.symbols);
                        let image = slot.image.as_ref().ok_or_else(|| slot.missing())?;
                        for frame in result
                            .pointer_mut(pointer)
                            .and_then(serde_json::Value::as_array_mut)
                            .into_iter()
                            .flatten()
                        {
                            if let Some(pc) = frame["pc"].as_u64() {
                                frame["source"] =
                                    serde_json::to_value(image.index.locate(pc as u32)?)
                                        .map_err(io::Error::other)?;
                            }
                        }
                        result["elf_sha256"] = image.elf_sha256.clone().into();
                        result["image"] = image.describe();
                    } else if let Some(reason) = lock(&handle.symbols).dropped() {
                        result["symbols_unavailable"] = reason.into();
                    }
                }
                Ok(result)
            }
        };
        if native.epoch() == epoch_before {
            return result;
        }
        let rebind = self.rebind_source_breakpoints(&handle, &mut native).await;
        let mut result = result?;
        if let (Some(rebind), Some(object)) = (rebind, result.as_object_mut()) {
            object.insert("source_breakpoints".into(), rebind);
        }
        Ok(result)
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
        lock(&handle.symbols).bind(image);
        if !lock(&handle.source_breakpoints).is_empty() {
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
        lock(&handle.symbols).set_asset(record.elf.as_ref().map(|elf| elf.asset.clone()));
        let breakpoints = self.rebind_source_breakpoints(handle, &mut native).await;
        self.budgets.clear_recordings(id);
        lock(&handle.info).asset = Some(record.output.asset.clone());
        self.settings_revision.fetch_add(1, Ordering::AcqRel);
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
        if lock(&handle.source_breakpoints).is_empty() {
            return None;
        }
        let asset = lock(&handle.symbols).asset()?.to_string();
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

    /// Publish files a debug command wrote below the session root (`gpu/`, `audio/`,
    /// `movies/`, `content/`) as host artifacts, replacing `result.artifacts`.
    pub(super) fn import_debug_artifacts(
        &self,
        id: &str,
        root: &Path,
        result: &mut serde_json::Value,
    ) -> io::Result<()> {
        let Some(files) = result["artifacts"].as_array() else {
            return Ok(());
        };
        if files.len() > crate::artifacts::MAX_BATCH {
            return Err(io::Error::other("artifact batch exceeds budget"));
        }
        let root = root.canonicalize()?;
        let mut batch = Vec::new();
        for file in files {
            let relative = Path::new(
                file["path"]
                    .as_str()
                    .ok_or_else(|| io::Error::other("invalid artifact path"))?,
            );
            if relative
                .components()
                .any(|part| !matches!(part, std::path::Component::Normal(_)))
                || !relative.components().next().is_some_and(|part| {
                    ["gpu", "audio", "movies", "content"]
                        .iter()
                        .any(|allowed| part.as_os_str() == std::ffi::OsStr::new(allowed))
                })
            {
                return Err(io::Error::other("artifact path outside capture folders"));
            }
            let path = root.join(relative).canonicalize()?;
            if !path.starts_with(&root) {
                return Err(io::Error::other("artifact escaped session root"));
            }
            if fs::metadata(&path)?.len() > crate::artifacts::MAX_ARTIFACT_BYTES {
                return Err(io::Error::other("artifact byte quota reached"));
            }
            batch.push(NewArtifact {
                bytes: fs::read(&path)?,
                screen: file["format"].as_str().unwrap_or("capture").to_string(),
                width: file["width"].as_u64().unwrap_or(0) as u32,
                height: file["height"].as_u64().unwrap_or(0) as u32,
                mime_type: match file["format"].as_str() {
                    Some("json") => "application/json",
                    Some("wav") => "audio/wav",
                    Some("citrace") => "application/x-citrace",
                    _ => "application/octet-stream",
                }
                .into(),
                extension: "",
            });
        }
        let published = self.publish(id, batch)?;
        result["artifacts"] = serde_json::to_value(published).map_err(io::Error::other)?;
        Ok(())
    }
}
