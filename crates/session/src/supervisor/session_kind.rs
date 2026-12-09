use serde::{Deserialize, Serialize};

/// Whether a session's guest writes persist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionKind {
    /// Mounts `cards/<card>/`: real, persistent SDMC/NAND reads and writes.
    Primary {
        /// Card directory mounted under `cards/`.
        card: String,
    },
    /// Private scratch root, empty or copied from `parent`; discarded on end.
    Secondary {
        /// Scratch source; empty when none.
        parent: Option<String>,
    },
}
