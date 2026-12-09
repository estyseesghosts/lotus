//! GDB request outcomes published back to the window.

use std::io;

use super::GdbAction;
use super::SessionTarget;

#[derive(Debug, Clone, PartialEq, Eq)]
/// Last GDB action outcome shown in the window.
pub enum GdbFeedback {
    /// Action running.
    Pending(GdbAction),
    /// Action failed.
    Failed {
        /// I/O error kind.
        kind: io::ErrorKind,
        /// Error text.
        message: String,
    },
}

impl From<&SessionTarget> for lotus_gdb::Target {
    fn from(target: &SessionTarget) -> Self {
        Self {
            session: target.id.clone(),
            created_unix_ms: target.created_unix_ms,
            epoch: target.epoch,
        }
    }
}
