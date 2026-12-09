//! One debug command dispatched to its guest worker.

use std::io;

use super::Actor;
use std::collections::BTreeMap;

use super::DebugAction;
use super::DebugCancellation;
use super::DebugCommand;
use super::Panel;
use super::SessionTarget;
use super::Value;

/// Dispatch one debug command to its guest worker.
pub(super) async fn dispatch_debug(
    host: &lotus_session::supervisor::Supervisor,
    target: &SessionTarget,
    command: &DebugCommand,
) -> io::Result<Value> {
    lotus_session::supervisor::debug_at(
        host,
        &target.id,
        target.created_unix_ms,
        target.epoch,
        command,
        Actor::Desktop,
    )
    .await
}

/// The supervisor precondition an action must satisfy before dispatch.
pub(super) fn debug_precondition<'a>(
    action: &'a DebugAction,
    panel: Panel,
    command: &DebugCommand,
) -> lotus_session::supervisor::DebugPrecondition<'a> {
    use lotus_session::supervisor::DebugPrecondition;
    match action {
        DebugAction::PatchMemory(_, original) => DebugPrecondition::MemoryBytes(original),
        DebugAction::ScanAt(_, generation) => DebugPrecondition::ScanGeneration(*generation),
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
    }
}

pub(super) const DEBUG_IN_FLIGHT: usize = 8;
pub(super) const DEBUG_HISTORY: usize = 24;
pub(super) const DEBUG_PER_SESSION: usize = 2;

/// Active debug requests: id -> (target, cancellation).
pub(super) type ActiveDebug = BTreeMap<u64, (SessionTarget, DebugCancellation)>;
