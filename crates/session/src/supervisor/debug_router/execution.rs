//! Execution-route debug commands: the stop handshake and the
//! native execution match, with memory/thread preconditions and
//! mutating-command lease handling.

use std::io;
use std::sync::Arc;

use lotus_protocol::debug::DebugCommand;
use serde::Deserialize;

use super::super::check_debug_target;
use super::super::debug_dispatch::rebind_source_breakpoints;
use super::super::debug_scope::DebugPrecondition;
use super::super::lock;
use super::super::pause_if_running;
use super::super::session_handle::SessionHandle;
use super::super::supervisor::observe;
use super::super::Actor;
use super::super::AssetService;
use super::super::DebugScope;
use super::super::SessionRegistry;
use super::super::SettingsService;
use super::debug_route::DebugLifecycle;
use crate::build::Builds;
use crate::policy::Budgets;

const INFO_POISONED: &str = "SessionHandle.info mutex poisoned: a thread panicked while holding it";

/// The owner services execution commands read through.
pub(crate) struct ExecutionDeps<'a> {
    pub(crate) sessions: &'a SessionRegistry,
    pub(crate) assets: &'a AssetService,
    pub(crate) builds: &'a Builds,
    pub(crate) settings: &'a SettingsService,
    pub(crate) budgets: &'a Budgets,
    pub(crate) lifecycle: &'a dyn DebugLifecycle,
}

/// One execution-route call: its services, the locked session, and the
/// command's routing parameters.
pub(crate) struct Execution<'a> {
    pub(crate) deps: ExecutionDeps<'a>,
    pub(crate) handle: &'a SessionHandle,
    pub(crate) native: &'a mut crate::native_session::NativeSession,
    pub(crate) command: &'a DebugCommand,
    pub(crate) client: &'a str,
    pub(crate) id: &'a str,
}

/// Stop handshake up to the point the worker must be stopped: returns the
/// worker metadata the reply carries. The facade performs the stop.
pub(crate) async fn stop(
    handle: &Arc<SessionHandle>,
    command: &DebugCommand,
    scope: &DebugScope<'_>,
    client: &str,
) -> io::Result<serde_json::Value> {
    if matches!(command, DebugCommand::Stop) {
        let native = handle.native.lock().await;
        check_debug_target(scope.target, handle.info().created_unix_ms, native.epoch())?;
        check_lease(handle, client)?;
        scope.dispatch()?;
        if !handle.close() {
            return Err(io::Error::other("session is already stopping"));
        }
        return Ok(crate::native_session::metadata(&native));
    }
    Err(io::Error::other("unrouded stop command"))
}

pub(crate) async fn run(
    call: Execution<'_>,
    scope: &DebugScope<'_>,
    permit: Option<(crate::policy::ToolPermit<'_>, bool)>,
) -> io::Result<serde_json::Value> {
    let Execution {
        deps,
        handle,
        native,
        command,
        client,
        id,
    } = call;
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
    check_thread_precondition(handle, native, command, scope, client).await?;
    if command.mutates() {
        check_lease(handle, client)?;
        super::super::recording::note_intervention(handle, native.epoch(), command, client);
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
        pause_if_running(native).await?;
        handle.record(Actor::Host, client);
        // Load and reset start new content; state loads, replays and input commands set
        // worker input themselves, so later live states still apply but are never deduped.
        if matches!(command, DebugCommand::Load { .. } | DebugCommand::Reset) {
            handle.cancel_input(true);
        } else {
            lock(&handle.mailbox, "SessionHandle.mailbox").forget();
        }
    }
    let epoch_before = native.epoch();
    let result = execute_final(&deps, handle, native, command, id, permit, &memory_check).await;
    if native.epoch() == epoch_before {
        return result;
    }
    let rebind = rebind_source_breakpoints(deps.assets, handle, native).await;
    let mut result = result?;
    if let (Some(rebind), Some(object)) = (rebind, result.as_object_mut()) {
        object.insert("source_breakpoints".into(), rebind);
    }
    Ok(result)
}

async fn check_thread_precondition(
    handle: &SessionHandle,
    native: &mut crate::native_session::NativeSession,
    command: &DebugCommand,
    scope: &DebugScope<'_>,
    client: &str,
) -> io::Result<()> {
    if let DebugPrecondition::Thread { process, thread } = scope.precondition {
        if command.mutates() {
            check_lease(handle, client)?;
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
    Ok(())
}

async fn execute_final(
    deps: &ExecutionDeps<'_>,
    handle: &SessionHandle,
    native: &mut crate::native_session::NativeSession,
    command: &DebugCommand,
    id: &str,
    permit: Option<(crate::policy::ToolPermit<'_>, bool)>,
    memory_check: &Option<(&[u8], &Vec<u8>, DebugCommand)>,
) -> io::Result<serde_json::Value> {
    match command {
        DebugCommand::Status => native.status().await,
        DebugCommand::Reset => {
            let result = native.reset().await?;
            observe(handle, native, &result);
            deps.budgets.clear_recordings(id);
            deps.settings.bump_revision();
            Ok(result)
        }
        DebugCommand::Load { asset } => {
            let content = deps.assets.resolve_asset(asset)?;
            let result = deps.lifecycle.load_content(native, &content).await?;
            observe(handle, native, &result);
            deps.budgets.clear_recordings(id);
            lock(&handle.info, INFO_POISONED).asset = Some(asset.clone());
            deps.settings.bump_revision();
            Ok(result)
        }
        DebugCommand::Continue => {
            let result = native.run().await?;
            handle.set_playing(true);
            Ok(result)
        }
        DebugCommand::Pause => native.pause().await,
        DebugCommand::Advance { frames } => native.advance(*frames).await,
        _ => execute_native(deps, handle, native, command, id, permit, memory_check).await,
    }
}

async fn decorate_frames(
    handle: &SessionHandle,
    native: &mut crate::native_session::NativeSession,
    result: &mut serde_json::Value,
) -> io::Result<()> {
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
    if let Some(pointer) = frames_at(result) {
        if crate::debug_image::validate(&handle.symbols, native).await? {
            let slot = lock(&handle.symbols, "SessionHandle.symbols");
            let image = slot.image.as_ref().ok_or_else(|| slot.missing())?;
            for frame in result
                .pointer_mut(pointer)
                .and_then(serde_json::Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                if let Some(pc) = frame["pc"].as_u64() {
                    frame["source"] = serde_json::to_value(image.index.locate(pc as u32)?)
                        .map_err(io::Error::other)?;
                }
            }
            result["elf_sha256"] = image.elf_sha256.clone().into();
            result["image"] = image.describe();
        } else if let Some(reason) = lock(&handle.symbols, "SessionHandle.symbols").dropped() {
            result["symbols_unavailable"] = reason.into();
        }
    }
    Ok(())
}

fn memory_reply_matches(value: &serde_json::Value, expected: &[u8]) -> bool {
    value["bytes"].as_array().is_some_and(|bytes| {
        bytes.len() == expected.len()
            && bytes
                .iter()
                .zip(expected)
                .all(|(actual, expected)| actual.as_u64() == Some(u64::from(*expected)))
    })
}

pub(crate) fn release_debug_lease(
    handle: &SessionHandle,
    owner: &str,
    client: &str,
) -> io::Result<()> {
    let mut lease = lock(&handle.lease, "SessionHandle.lease");
    if owner != client || lease.as_deref() != Some(client) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "debug lease is not owned by this client",
        ));
    }
    *lease = None;
    handle.telemetry().desktop_debug_lease_blocked = false;
    Ok(())
}

pub(crate) fn check_lease(handle: &SessionHandle, client: &str) -> io::Result<()> {
    if lock(&handle.lease, "SessionHandle.lease")
        .as_ref()
        .is_some_and(|owner| owner != client)
    {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "debug lease held by another client",
        ))
    } else {
        Ok(())
    }
}

/// Execute a command on the native session, with memory readback
/// verification, telemetry/permit bookkeeping, artifact import, and
/// backtrace source decoration.
async fn execute_native(
    deps: &ExecutionDeps<'_>,
    handle: &SessionHandle,
    native: &mut crate::native_session::NativeSession,
    command: &DebugCommand,
    id: &str,
    permit: Option<(crate::policy::ToolPermit<'_>, bool)>,
    memory_check: &Option<(&[u8], &Vec<u8>, DebugCommand)>,
) -> io::Result<serde_json::Value> {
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
    let _telemetry_done: bool = {
        let mut telemetry = handle.telemetry();
        telemetry.epoch = native.epoch();
        if matches!(command, DebugCommand::GpuConfigure { .. }) {
            telemetry.gpu_capture = crate::telemetry::AcceptedGpuCapture::deserialize(&result)
                .ok()
                .filter(|a| a.epoch == native.epoch() && a.stop_events.len() <= 8)
                .map(Arc::new);
        }
        true
    };
    // Keep the ledger in worker command order even when another
    // request acquires this session's native lock immediately.
    if let Some((permit, active)) = permit {
        permit.commit(active);
    }
    if matches!(
        command,
        DebugCommand::SettingsSet { .. } | DebugCommand::SystemRegenerate { .. }
    ) {
        deps.settings.bump_revision();
    }
    deps.assets
        .import_debug_artifacts(deps.sessions, id, &handle.root, &mut result)?;
    if matches!(command, DebugCommand::CrashReport { .. }) {
        let build = lock(&handle.info, INFO_POISONED)
            .asset
            .as_deref()
            .and_then(|asset| deps.builds.content_record(asset));
        if let Some(build) = build {
            result["build"] = serde_json::json!(build);
        }
    }
    decorate_frames(handle, native, &mut result).await?;
    Ok(result)
}
