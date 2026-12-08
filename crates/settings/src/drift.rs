//! Drift between the registry and a worker's reported settings.

use serde::Serialize;

/// Keys a worker reports that the registry lacks, and registry keys it lacks.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Drift {
    pub unknown_to_registry: Vec<String>,
    pub missing_from_worker: Vec<String>,
}

impl Drift {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.unknown_to_registry.is_empty() && self.missing_from_worker.is_empty()
    }
}
