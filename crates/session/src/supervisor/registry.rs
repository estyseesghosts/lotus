use std::collections::BTreeMap;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::sync::Mutex;

use super::lock;
use super::SessionHandle;
use super::SessionKind;
use super::SessionSummary;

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
    pub(super) registry: &'a SessionRegistry,
    pub(super) id: String,
    pub(super) card: Option<String>,
    pub(super) committed: bool,
}

impl Reservation<'_> {
    pub(super) fn commit(mut self, handle: Arc<SessionHandle>) {
        let mut registry = lock(&self.registry.registry);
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
        let mut registry = lock(&self.registry.registry);
        registry.pending -= 1;
        if let Some(card) = &self.card {
            registry.mounted.remove(card);
        }
    }
}

/// Live session handles by id, pending creations, and card mounts.
#[derive(Default)]
pub struct SessionRegistry {
    pub(super) registry: Mutex<Registry>,
}

impl SessionRegistry {
    pub fn sessions(&self) -> Vec<String> {
        lock(&self.registry).sessions.keys().cloned().collect()
    }

    /// Every session with its latest gauges; never waits on a worker.
    #[must_use]
    pub fn summaries(&self) -> Vec<SessionSummary> {
        self.handles()
            .iter()
            .map(|handle| SessionSummary {
                info: handle.info(),
                telemetry: handle.telemetry().clone(),
            })
            .collect()
    }

    pub fn summary(&self, id: &str) -> io::Result<SessionSummary> {
        let handle = self.handle(id)?;
        let telemetry = handle.telemetry().clone();
        Ok(SessionSummary {
            info: handle.info(),
            telemetry,
        })
    }

    pub fn mounted_cards(&self) -> BTreeMap<String, String> {
        lock(&self.registry).mounted.clone()
    }

    pub(super) fn handles(&self) -> Vec<Arc<SessionHandle>> {
        lock(&self.registry).sessions.values().cloned().collect()
    }

    pub(super) fn handle(&self, id: &str) -> io::Result<Arc<SessionHandle>> {
        lock(&self.registry)
            .sessions
            .get(id)
            .cloned()
            .ok_or_else(|| {
                crate::error::categorized(
                    io::ErrorKind::PermissionDenied,
                    crate::error::FailureCategory::MissingSession,
                    "unknown session for this host; session handles expire when the server exits. Create a new session; use a primary card to keep guest storage",
                )
            })
    }

    pub(super) fn reserve(
        &self,
        id: &str,
        kind: &SessionKind,
        max_sessions: usize,
        closing: &AtomicBool,
    ) -> io::Result<Reservation<'_>> {
        let mut registry = lock(&self.registry);
        if closing.load(Ordering::Acquire) {
            return Err(io::Error::other("host is shutting down"));
        }
        if registry.sessions.len() + registry.pending >= max_sessions {
            return Err(io::Error::new(
                io::ErrorKind::QuotaExceeded,
                format!("{}-session limit reached", max_sessions),
            ));
        }
        let card = match kind {
            SessionKind::Primary { card } => {
                crate::card_store::validate_name(card)?;
                if registry.mounted.contains_key(card) {
                    return Err(io::Error::new(
                        io::ErrorKind::ResourceBusy,
                        format!("card '{card}' already has a primary session"),
                    ));
                }
                if registry.cloning.contains_key(card) {
                    return Err(io::Error::new(
                        io::ErrorKind::ResourceBusy,
                        format!("card '{card}' is being copied for a secondary; retry"),
                    ));
                }
                registry.mounted.insert(card.clone(), id.to_string());
                Some(card.clone())
            }
            SessionKind::Secondary { parent } => {
                if let Some(parent) = parent {
                    crate::card_store::validate_name(parent)?;
                }
                None
            }
        };
        registry.pending += 1;
        Ok(Reservation {
            registry: self,
            id: id.to_string(),
            card,
            committed: false,
        })
    }
}
