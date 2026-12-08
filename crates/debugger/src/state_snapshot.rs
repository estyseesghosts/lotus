//! Debugger-visible state snapshots.

use serde::{Deserialize, Serialize};

/// CPU core a debug request targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CpuCore {
    /// ARM11 application core.
    Arm11,
    /// ARM9 system core.
    Arm9,
}

/// ARM11 register snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Arm11Registers {
    /// Program counter.
    pub r15: u32,
    /// Stack pointer.
    pub r13: u32,
    /// Link register.
    pub r14: u32,
    /// General purpose registers r0..r12.
    pub r0_12: [u32; 13],
    /// Current program status register.
    pub cpsr: u32,
}

/// A snapshot of debugger visible state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateSnapshot {
    /// Frame the snapshot belongs to.
    pub frame: u64,
    /// Virtual guest tick.
    pub guest_tick: u64,
    /// ARM11 registers.
    pub arm11: Arm11Registers,
}
