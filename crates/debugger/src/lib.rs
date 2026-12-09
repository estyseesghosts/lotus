//! Debugging types.
//!
//! These types describe what a debugger asks the worker for. They carry no
//! host pointers and no C++ internals: every structure is plain data that can
//! be validated before it is sent.

#![warn(missing_docs)]
mod breakpoint;
mod elf_image;
mod memory_read_request;
mod state_snapshot;

pub use breakpoint::{Breakpoint, BreakpointKind};
pub use memory_read_request::{AddressSpace, Consistency, DebugError, MemoryReadRequest};
pub use state_snapshot::{Arm11Registers, CpuCore, StateSnapshot};

/// Largest single memory read the worker accepts by default.
pub const DEFAULT_MAX_MEMORY_READ_BYTES: u64 = 1024 * 1024;

pub(crate) mod lines;
pub mod symbols;
pub mod variables;
