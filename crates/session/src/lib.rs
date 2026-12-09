//! Worker process lifecycle and session isolation.
//!
//! One emulator instance is one OS process running the native Azahar worker.
//! The session manager owns those processes, their private storage roots and
//! their state. It never links against `Core::System` and it never lets a
//! worker failure take down the application or a sibling instance.
#![warn(missing_docs)]

pub mod artifacts;
pub(crate) mod asset_catalog;
mod assets;
mod build;
mod build_profile;
mod build_record;
mod build_store;
pub(crate) mod card_store;
mod cleanup;
mod debug_image;
pub mod error;
pub(crate) mod failure;
pub mod host_resolve;
pub mod investigation;
pub mod native_session;
mod platform;
mod poison;
pub(crate) mod policy;
pub(crate) mod preview_ring;
#[cfg(unix)]
mod process_group;
#[cfg(windows)]
mod process_job;
mod process_memory;
pub mod root_lock;
mod session;
mod session_config;
mod session_id;
mod session_manager;
mod session_state;
pub mod settings_store;
mod shader_seed;
mod source_debug;
mod source_excerpt;
pub(crate) mod storage;
pub mod supervisor;
pub mod telemetry;
pub mod test_recording;
mod variables;
pub mod worker;
pub mod workspace;

pub use session::Session;
pub use session_config::SessionConfig;
pub use session_id::SessionId;
pub use session_manager::SessionManager;
pub use session_state::SessionState;
pub use storage::StorageLayout;
pub use worker::{WorkerFlavor, WorkerLaunchError, WorkerProcess, WorkerSpec};

pub mod controlled_worker;

mod disassembly;
