//! Scenario definition and validation.

pub mod assertions;
pub mod assessment;
#[cfg(windows)]
pub mod bisect;
pub mod execution;
pub mod history;
pub mod recording;
pub mod repro;
mod run_state;
mod scenario;
pub mod suite;

pub(crate) use lotus_session::worker::WorkerFlavor;
pub use scenario::{
    Assertion, Capture, CaptureWhen, Content, Input, InputEvent, Movie, Outputs, Profile, Scenario,
    ScenarioError, Stop, Storage,
};

/// Maximum frames a scenario may request.
pub const MAX_SCENARIO_FRAMES: u64 = 100_000;
/// Maximum wall clock time a scenario may request, in seconds.
pub const MAX_SCENARIO_WALL_SECONDS: u64 = 3_600;
/// Maximum bytes a single capture may request.
pub const MAX_CAPTURE_BYTES: u64 = 512 * 1024 * 1024;
