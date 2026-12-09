//! Opt-in loopback RSP adapter. All target operations use the shared debug lease.

#![warn(missing_docs)]
mod connection;
mod manager;
mod packet;
mod server;
mod target;

pub use manager::{Manager, State, Status};
pub use server::Server;
pub use target::Target;
