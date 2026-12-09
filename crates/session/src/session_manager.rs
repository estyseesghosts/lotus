//! Registry of sessions owned by this application.

use std::collections::BTreeMap;

use super::session::Session;
use super::session_config::SessionConfig;
use super::session_id::SessionId;
use super::session_state::SessionState;

/// Registry of sessions owned by this application.
#[derive(Debug, Default)]
pub struct SessionManager {
    sessions: BTreeMap<SessionId, Session>,
}

impl SessionManager {
    /// Create an empty manager.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create and register a session.
    pub fn create(&mut self, config: SessionConfig) -> std::io::Result<SessionId> {
        let id = SessionId(next_session_id());
        let session = Session::new(id, config)?;
        self.sessions.insert(id, session);
        Ok(id)
    }

    /// Look up a session.
    pub fn get(&self, id: &SessionId) -> Option<&Session> {
        self.sessions.get(id)
    }

    /// Look up a session for mutation.
    pub fn get_mut(&mut self, id: &SessionId) -> Option<&mut Session> {
        self.sessions.get_mut(id)
    }

    /// Identifiers of all registered sessions.
    pub fn ids(&self) -> Vec<SessionId> {
        self.sessions.keys().copied().collect()
    }

    /// Number of registered sessions.
    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    /// Whether no session is registered.
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    /// Remove a session and stop its worker.
    pub fn shutdown(&mut self, id: &SessionId) -> Option<Session> {
        let mut session = self.sessions.remove(id)?;
        if let Some(mut worker) = session.worker.take() {
            worker.terminate();
        }
        session.state = SessionState::Stopped;
        Some(session)
    }
}

/// Monotonic session counter mixed with the process id.
fn next_session_id() -> u128 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id() as u128;
    (pid << 64) | counter as u128
}

#[cfg(test)]
mod tests {
    use super::super::session_config::SessionConfig;
    use super::*;
    use std::path::PathBuf;

    fn temp_root(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("lotus-session-test-{name}-{}", std::process::id()));
        crate::cleanup::remove_dir_if_present(&dir).expect("remove the test directory");
        dir
    }

    #[test]
    fn sessions_get_isolated_storage() {
        let root = temp_root("isolated");
        let mut manager = SessionManager::new();
        let a = manager.create(SessionConfig::new(root.join("a"))).unwrap();
        let b = manager.create(SessionConfig::new(root.join("b"))).unwrap();

        let storage_a = manager.get(&a).unwrap().storage.root();
        let storage_b = manager.get(&b).unwrap().storage.root();
        assert_ne!(storage_a, storage_b);
        assert!(storage_a.is_dir());
        assert!(storage_b.is_dir());
        crate::cleanup::remove_dir_if_present(&root).expect("remove the test directory");
    }

    #[test]
    fn shutdown_stops_the_session() {
        let root = temp_root("shutdown");
        let mut manager = SessionManager::new();
        let id = manager.create(SessionConfig::new(root.join("s"))).unwrap();
        assert_eq!(manager.len(), 1);
        let session = manager.shutdown(&id).unwrap();
        assert_eq!(session.state, SessionState::Stopped);
        assert!(manager.is_empty());
        crate::cleanup::remove_dir_if_present(&root).expect("remove the test directory");
    }

    #[test]
    fn session_ids_are_unique() {
        let root = temp_root("ids");
        let mut manager = SessionManager::new();
        let a = manager.create(SessionConfig::new(root.join("a"))).unwrap();
        let b = manager.create(SessionConfig::new(root.join("b"))).unwrap();
        assert_ne!(a, b);
        crate::cleanup::remove_dir_if_present(&root).expect("remove the test directory");
    }
}
