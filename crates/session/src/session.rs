//! A live session: its worker process, its state and its storage.

use super::session_config::SessionConfig;
use super::session_id::SessionId;
use super::session_state::SessionState;
use super::storage::StorageLayout;
use super::worker::WorkerProcess;

/// A live session: its worker process, its state and its storage.
#[derive(Debug)]
pub struct Session {
    /// Session identifier.
    pub id: SessionId,
    /// Configuration the session was created with.
    pub config: SessionConfig,
    /// Private storage layout for this session.
    pub storage: StorageLayout,
    /// Worker process, absent before the worker is started.
    pub worker: Option<WorkerProcess>,
    /// Current lifecycle state.
    pub state: SessionState,
}

impl Session {
    /// Create a session with a fresh, isolated storage layout.
    pub fn new(id: SessionId, config: SessionConfig) -> std::io::Result<Self> {
        let storage = StorageLayout::create(&config.storage_root, id)?;
        Ok(Self {
            id,
            config,
            storage,
            worker: None,
            state: SessionState::Created,
        })
    }

    /// Whether the session is still usable.
    pub fn is_active(&self) -> bool {
        self.state.is_active()
    }
}
