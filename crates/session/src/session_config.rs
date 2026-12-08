//! Configuration of a session.

use lotus_protocol::capabilities::ConsoleModel;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

use super::worker::WorkerFlavor;

/// Configuration of a session.
///
/// Every field that affects execution must be recorded in a run manifest so
/// that a result can be reproduced from a known configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionConfig {
    /// Emulated console model.
    pub model: ConsoleModel,
    /// Render backend requested from the worker.
    pub renderer: String,
    /// Azahar branch flavour the worker was built from.
    pub worker_flavor: WorkerFlavor,
    /// Initial virtual tick value for deterministic runs.
    pub deterministic_initial_ticks: Option<u64>,
    /// Where the session keeps its private storage.
    pub storage_root: PathBuf,
    /// Free-form run parameters.
    pub parameters: BTreeMap<String, String>,
}

impl SessionConfig {
    /// Create a configuration with defaults for everything but the storage root.
    pub fn new(storage_root: impl Into<PathBuf>) -> Self {
        Self {
            model: ConsoleModel::Old3ds,
            renderer: "software".to_string(),
            worker_flavor: WorkerFlavor::Integration,
            deterministic_initial_ticks: None,
            storage_root: storage_root.into(),
            parameters: BTreeMap::new(),
        }
    }
}
