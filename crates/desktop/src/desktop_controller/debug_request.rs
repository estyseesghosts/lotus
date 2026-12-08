use lotus_protocol::debug::DebugCommand;

use super::Arc;
use super::DebugAction;
use super::DebugStatus;
use super::Panel;
use super::SessionTarget;

/// One explicit inspector action. The operation and its target survive panel switches.
#[derive(Clone, Debug)]
pub struct DebugRequest {
    pub id: u64,
    pub target: SessionTarget,
    pub panel: Panel,
    pub action: Arc<DebugAction>,
    pub operation: String,
    pub status: DebugStatus,
    pub requires_control: bool,
}

impl DebugRequest {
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
