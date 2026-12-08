//! Breakpoint requests.

use serde::{Deserialize, Serialize};

use super::state_snapshot::CpuCore;

/// What a breakpoint reacts to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BreakpointKind {
    /// Break when the PC reaches the address.
    Execution,
    /// Break on a read of the address.
    Read,
    /// Break on a write of the address.
    Write,
}

/// A breakpoint request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Breakpoint {
    /// Guest address.
    pub address: u64,
    /// Core the breakpoint is installed on.
    pub core: CpuCore,
    /// What the breakpoint reacts to.
    pub kind: BreakpointKind,
    /// Whether the breakpoint is active.
    pub enabled: bool,
}

impl Breakpoint {
    /// A disabled execution breakpoint.
    pub fn execution(address: u64, core: CpuCore) -> Self {
        Self {
            address,
            core,
            kind: BreakpointKind::Execution,
            enabled: true,
        }
    }
}
