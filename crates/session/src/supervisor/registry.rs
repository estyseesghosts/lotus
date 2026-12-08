use std::collections::BTreeMap;
use std::sync::Arc;

use super::lock;
use super::SessionHandle;
use super::Supervisor;

#[derive(Default)]
pub(super) struct Registry {
    pub(super) sessions: BTreeMap<String, Arc<SessionHandle>>,
    /// Creations in progress, counted against the session limit.
    pub(super) pending: usize,
    /// Card name to mounting session (or pending creation) ID.
    pub(super) mounted: BTreeMap<String, String>,
    /// Cards being copied while no primary holds them; a primary waits for the copy.
    pub(super) cloning: BTreeMap<String, usize>,
}

/// Holds a session slot and card mount during a slow spawn; released on failure.
pub(super) struct Reservation<'a> {
    pub(super) supervisor: &'a Supervisor,
    pub(super) id: String,
    pub(super) card: Option<String>,
    pub(super) committed: bool,
}

impl Reservation<'_> {
    pub(super) fn commit(mut self, handle: Arc<SessionHandle>) {
        let mut registry = lock(&self.supervisor.registry);
        registry.pending -= 1;
        registry.sessions.insert(self.id.clone(), handle);
        self.committed = true;
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let mut registry = lock(&self.supervisor.registry);
        registry.pending -= 1;
        if let Some(card) = &self.card {
            registry.mounted.remove(card);
        }
    }
}
