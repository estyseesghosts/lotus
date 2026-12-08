//! Debug command routing and the shared preconditions applied before
//! a routed handler runs.
//!
//! Precondition order (unchanged from the former `debug_inner` chain):
//! 1. Scoped target check for presentation/build commands: the scoped
//!    guest epoch must still match, then the request registers itself
//!    as dispatched.
//! 2. Closed/inactive check: a scoped request on a stopping guest is
//!    refused before any feature or state check.
//! 3. Pause precondition: paused/thread preconditions require a paused
//!    guest (thread-register reads excepted).
//! 4. Required feature: the worker must advertise the command's feature.
//! 5. Scan generation: a scan precondition must still be current.
//! 6. Dispatch: the request crosses its cancellation boundary.

use std::io;

use lotus_protocol::debug::DebugCommand;

use super::super::debug_scope::DebugPrecondition;
use super::super::session_handle::SessionHandle;
use super::super::DebugScope;
use super::super::OptionTarget;

/// Which handler leaf owns a debug command. Routing is exhaustive by
/// construction: a new [`DebugCommand`] variant fails to compile here
/// until it is routed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DebugRoute {
    HostPresentation,
    Build,
    Content,
    Lease,
    Fork,
    Symbols,
    Source,
    Execution,
}

/// Route one debug command to its handler leaf.
#[rustfmt::skip]
pub(crate) fn classify(command: &DebugCommand) -> DebugRoute {
    match command {
        DebugCommand::AudioFocus { .. } | DebugCommand::CaptureScaled { .. } |
        DebugCommand::Matrix { .. } => DebugRoute::HostPresentation,
        DebugCommand::Build { .. } | DebugCommand::BuildStatus { .. } |
        DebugCommand::BuildCancel { .. } | DebugCommand::CompareBuilds { .. } |
        DebugCommand::RelaunchBuild { .. } => DebugRoute::Build,
        DebugCommand::StorageBrowse { .. } | DebugCommand::InstallCia { .. } |
        DebugCommand::ContentTransform { .. } | DebugCommand::AssetMount { .. } => DebugRoute::Content,
        DebugCommand::LeaseAcquire { .. } | DebugCommand::LeaseRelease { .. } => DebugRoute::Lease,
        DebugCommand::Fork { .. } => DebugRoute::Fork,
        DebugCommand::Disassemble { .. } | DebugCommand::LoadSymbols { .. } |
        DebugCommand::Symbolize { .. } | DebugCommand::ResolveSymbol { .. } => DebugRoute::Symbols,
        DebugCommand::SourceBreakpointSet { .. } | DebugCommand::SourceBreakpointRemove { .. } |
        DebugCommand::SourceBreakpoints | DebugCommand::SourceStep { .. } |
        DebugCommand::SourceExcerpt { .. } | DebugCommand::InspectVariable { .. } |
        DebugCommand::InspectExpression { .. } => DebugRoute::Source,
        DebugCommand::Status | DebugCommand::Load { .. } | DebugCommand::Reset |
        DebugCommand::Stop | DebugCommand::SettingsList { .. } |
        DebugCommand::SettingsGet { .. } | DebugCommand::SettingsSet { .. } |
        DebugCommand::SettingsDiff | DebugCommand::Registers { .. } |
        DebugCommand::WriteRegister { .. } | DebugCommand::ReadMemory { .. } |
        DebugCommand::WriteMemory { .. } | DebugCommand::Step { .. } |
        DebugCommand::RunTo { .. } | DebugCommand::StepOver { .. } |
        DebugCommand::StepOut { .. } | DebugCommand::Handles |
        DebugCommand::GpuConfigure { .. } | DebugCommand::GpuDraws | DebugCommand::CitraceStart |
        DebugCommand::CitraceStop | DebugCommand::CitraceStatus | DebugCommand::CitraceReplay |
        DebugCommand::GpuDraw { .. } | DebugCommand::ShaderTrace { .. } |
        DebugCommand::Surface { .. } | DebugCommand::Deadlocks |
        DebugCommand::CrashReport { .. } | DebugCommand::Scan { .. } |
        DebugCommand::ScanNarrow { .. } | DebugCommand::ScanResults { .. } |
        DebugCommand::PointerChain { .. } | DebugCommand::BreakpointConfigure { .. } |
        DebugCommand::Threads | DebugCommand::ThreadRegisters { .. } |
        DebugCommand::WriteThreadRegister { .. } | DebugCommand::HioForward { .. } |
        DebugCommand::HioReply { .. } | DebugCommand::Processes | DebugCommand::MemoryMap |
        DebugCommand::Suspend { .. } | DebugCommand::Backtrace { .. } |
        DebugCommand::BreakpointSet { .. } | DebugCommand::BreakpointRemove { .. } |
        DebugCommand::Breakpoints | DebugCommand::SaveState { .. } |
        DebugCommand::LoadState { .. } | DebugCommand::States | DebugCommand::Logs { .. } |
        DebugCommand::Events { .. } | DebugCommand::Perf | DebugCommand::AudioCapture { .. } |
        DebugCommand::InputState { .. } | DebugCommand::NfcRemove | DebugCommand::DspInspect |
        DebugCommand::DspLoadFirmware | DebugCommand::RewindConfigure { .. } |
        DebugCommand::RewindStatus | DebugCommand::ReverseStep { .. } |
        DebugCommand::ReverseContinue | DebugCommand::RunUntil { .. } |
        DebugCommand::MovieRecord { .. } | DebugCommand::MoviePlay { .. } |
        DebugCommand::MovieStop | DebugCommand::MovieStatus | DebugCommand::BootHomeMenu { .. } |
        DebugCommand::Titles { .. } | DebugCommand::SystemRegenerate { .. } |
        DebugCommand::Cheats | DebugCommand::CheatAdd { .. } | DebugCommand::CheatEnable { .. } |
        DebugCommand::CheatRemove { .. } | DebugCommand::Continue | DebugCommand::Pause |
        DebugCommand::Advance { .. } | DebugCommand::Trace { .. } |
        DebugCommand::EventsConfigure { .. } | DebugCommand::StateHash { .. } => DebugRoute::Execution,
    }
}

/// Scoped-target check for presentation/build commands, which own
/// their lock lifetimes and dispatch before routing.
pub(crate) async fn check_scoped_target(
    handle: &SessionHandle,
    scope: &DebugScope<'_>,
    command: &DebugCommand,
) -> io::Result<()> {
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
    Ok(())
}

/// The shared precondition sequence for session-bound commands, in the
/// order documented at the top of this module. Dispatch itself stays
/// in the caller, after the scan-generation check.
pub(crate) fn check_preconditions(
    handle: &SessionHandle,
    native: &crate::native_session::NativeSession,
    scope: &DebugScope<'_>,
    command: &DebugCommand,
) -> io::Result<()> {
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
        && (handle.playing.load(std::sync::atomic::Ordering::Acquire)
            || native.state() != crate::SessionState::Paused)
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
    Ok(())
}

/// One routed debug call: the host, the session handle and its locked
/// native state, and the command's routing parameters.
pub(crate) struct Dispatch<'a> {
    pub(crate) host: &'a super::super::Supervisor,
    pub(crate) handle: &'a SessionHandle,
    pub(crate) native: &'a mut crate::native_session::NativeSession,
    pub(crate) command: &'a DebugCommand,
    pub(crate) client: &'a str,
    pub(crate) id: &'a str,
}

/// Dispatch a locked, precondition-checked command to its route handler.
pub(crate) async fn dispatch(
    call: Dispatch<'_>,
    scope: &DebugScope<'_>,
    permit: Option<(crate::policy::ToolPermit<'_>, bool)>,
    route: DebugRoute,
) -> io::Result<serde_json::Value> {
    match route {
        DebugRoute::Content => {
            super::content_operations::run(
                call.host,
                call.handle,
                call.native,
                call.command,
                call.client,
                call.id,
            )
            .await
        }
        DebugRoute::Lease => super::lease_operations::run(call.handle, call.command, call.client),
        DebugRoute::Fork => {
            super::fork_operation::run(
                call.host,
                call.handle,
                call.native,
                call.command,
                call.client,
                call.id,
            )
            .await
        }
        DebugRoute::Symbols => {
            super::symbol_operations::run(
                call.host,
                call.handle,
                call.native,
                call.command,
                call.client,
                scope,
            )
            .await
        }
        DebugRoute::Source => {
            super::source_operations::run(
                call.host,
                call.handle,
                call.native,
                call.command,
                call.client,
                scope,
            )
            .await
        }
        DebugRoute::Execution => super::execution::run(call, scope, permit).await,
        DebugRoute::HostPresentation | DebugRoute::Build => unreachable!("routed above"),
    }
}

pub(crate) fn check_debug_target(
    expected: OptionTarget,
    created: u64,
    epoch: u64,
) -> io::Result<()> {
    if expected.is_some_and(|target| target != (created, epoch)) {
        return Err(crate::error::categorized(
            io::ErrorKind::Other,
            crate::error::FailureCategory::StaleEpoch,
            "operation expired because the session or guest changed",
        ));
    }
    Ok(())
}

/// Operation name of a debug command, as in its JSON `operation` tag.
pub(crate) fn command_name(command: &lotus_protocol::debug::DebugCommand) -> &'static str {
    use lotus_protocol::debug::DebugCommand;
    match command {
        DebugCommand::SaveState { .. } => "save_state",
        DebugCommand::LoadState { .. } => "load_state",
        DebugCommand::Fork { .. } => "fork",
        DebugCommand::Matrix { .. } => "matrix",
        _ => "debug command",
    }
}
