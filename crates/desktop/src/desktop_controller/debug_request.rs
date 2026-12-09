use lotus_protocol::debug::DebugCommand;

use super::Arc;
use super::DebugAction;
use super::DebugStatus;
use super::Panel;
use super::SessionTarget;

/// One explicit inspector action. The operation and its target survive panel switches.
#[derive(Clone, Debug)]
/// One debugger request and its reply state.
pub struct DebugRequest {
    /// Request ID.
    pub id: u64,
    /// Session it was for.
    pub target: SessionTarget,
    /// Panel it belongs to.
    pub panel: Panel,
    /// What to run.
    pub action: Arc<DebugAction>,
    /// Operation label.
    pub operation: String,
    /// Current status.
    pub status: DebugStatus,
    /// Whether it needs control permission.
    pub requires_control: bool,
}

impl DebugRequest {
    /// The protocol command, for native actions.
    pub fn native_command(&self) -> Option<&DebugCommand> {
        match &*self.action {
            DebugAction::Native(command)
            | DebugAction::PatchMemory(command, _)
            | DebugAction::ScanAt(command, _)
            | DebugAction::KernelAt(command, _, _) => Some(command),
            _ => None,
        }
    }
}
