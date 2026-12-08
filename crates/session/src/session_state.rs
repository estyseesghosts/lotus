//! Lifecycle state of a session.

use serde::{Deserialize, Serialize};

/// Lifecycle state of a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    /// Created, worker not started yet.
    Created,
    /// Worker running, content not loaded.
    Idle,
    /// Content loaded, emulation running.
    Running,
    /// Content loaded, emulation paused at a safe point.
    Paused,
    /// Worker exited normally.
    Stopped,
    /// Worker exited unexpectedly.
    Crashed,
}

impl SessionState {
    /// Whether the session can still issue emulation commands.
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            SessionState::Idle | SessionState::Running | SessionState::Paused
        )
    }
}
