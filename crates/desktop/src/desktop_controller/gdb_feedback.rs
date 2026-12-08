//! GDB request outcomes published back to the window.

use std::io;

use super::GdbAction;
use super::SessionTarget;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GdbFeedback {
    Pending(GdbAction),
    Failed {
        kind: io::ErrorKind,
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
