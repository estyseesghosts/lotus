//! Versioned worker protocol types.
//!
//! The protocol version is independent of the Azahar revision a worker was
//! built from. Every cross-process integer is fixed width and every struct
//! that crosses the IPC boundary is plain data: no `std::string`, no
//! `std::vector`, no host pointers and no `Core::System` internals.
#![warn(missing_docs)]

pub mod capabilities;
pub(crate) mod debug_types;
pub mod envelope;
pub(crate) mod error;
pub(crate) mod ffi;
mod version;

pub use version::{is_compatible, protocol_id};

/// Major protocol version. A worker that speaks a different major version is
/// refused at handshake instead of being coerced.
pub const PROTOCOL_VERSION_MAJOR: u16 = 1;

/// Minor protocol version. Minor bumps are additive only.
pub const PROTOCOL_VERSION_MINOR: u16 = 0;

/// Lowest minor version this build can talk to.
///
/// Bumping this is a breaking change for old peers and needs a protocol
/// migration note.
pub const MIN_SUPPORTED_MINOR: u16 = 0;

pub mod control;
mod debug_validation;

pub mod debug;
pub mod debug_schema;
