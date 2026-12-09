use std::collections::BTreeMap;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::sync::Mutex;

use super::lock;
use super::supervisor::observe;
use super::SessionHandle;
use super::SessionKind;
use super::SessionState;
use super::SessionSummary;
use crate::artifacts::{Artifact, NewArtifact};
use crate::native_session::capture_scaled;
use crate::native_session::preview_metrics;
use crate::native_session::preview_with_policy;
use crate::native_session::Frame;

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
        let mut registry = lock(&self.registry.registry, "SessionRegistry.registry");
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
        let mut registry = lock(&self.registry.registry, "SessionRegistry.registry");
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
    /// IDs of every registered session.
    pub fn sessions(&self) -> Vec<String> {
        lock(&self.registry, "SessionRegistry.sessions")
            .sessions
            .keys()
            .cloned()
            .collect()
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

    /// Summary of one session by ID.
    pub fn summary(&self, id: &str) -> io::Result<SessionSummary> {
        let handle = self.handle(id)?;
        let telemetry = handle.telemetry().clone();
        Ok(SessionSummary {
            info: handle.info(),
            telemetry,
        })
    }

    /// Card directory per mounted primary session ID.
    pub fn mounted_cards(&self) -> BTreeMap<String, String> {
        lock(&self.registry, "SessionRegistry.sessions")
            .mounted
            .clone()
    }

    pub(super) fn handles(&self) -> Vec<Arc<SessionHandle>> {
        lock(&self.registry, "SessionRegistry.sessions")
            .sessions
            .values()
            .cloned()
            .collect()
    }

    pub(super) fn handle(&self, id: &str) -> io::Result<Arc<SessionHandle>> {
        lock(&self.registry, "SessionRegistry.sessions")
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
        let mut registry = lock(&self.registry, "SessionRegistry.sessions");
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

impl SessionRegistry {
    /// Query the worker at a safe point and refresh gauges.
    pub async fn status(&self, id: &str) -> io::Result<serde_json::Value> {
        let handle = self.handle(id)?;
        let mut native = handle.native.lock().await;
        let status = native.status().await?;
        observe(&handle, &native, &status);
        Ok(status)
    }

    /// Read the core's registers from a session.
    pub async fn registers(&self, id: &str, core: u32) -> io::Result<serde_json::Value> {
        let handle = self.handle(id)?;
        let mut native = handle.native.lock().await;
        native.registers(core).await
    }

    /// Read `length` bytes at `address` from a session.
    pub async fn memory(
        &self,
        id: &str,
        address: u32,
        length: u16,
    ) -> io::Result<serde_json::Value> {
        let handle = self.handle(id)?;
        let mut native = handle.native.lock().await;
        native.memory(address, length).await
    }

    /// Make the next [`Self::preview`] capture even if the paused session is unchanged
    /// (a frontend that dropped its images, e.g. after switching sessions).
    pub fn forget_preview(&self, id: &str) {
        if let Ok(handle) = self.handle(id) {
            *lock(&handle.previewed, "SessionHandle.previewed") = None;
        }
    }

    /// Latest screens for display, or `None` when the session is busy, blank, or paused
    /// with nothing new since the last preview.
    pub async fn preview(&self, id: &str) -> Option<Vec<Frame>> {
        let handle = self.handle(id).ok()?;
        let mut native = handle.native.try_lock().ok()?;
        let (frames, epoch) = {
            let telemetry = handle.telemetry();
            (telemetry.frames, native.epoch())
        };
        if !matches!(native.state(), SessionState::Running | SessionState::Paused) || frames == 0 {
            return None;
        }
        // Between bounded runs, keep polling for completed readbacks without a GPU wait.
        // A manual stop needs one exact frame until its frame or epoch changes.
        let key = (epoch, frames);
        let playing = handle.is_playing();
        let paused = !playing && native.state() == SessionState::Paused;
        if paused && *lock(&handle.previewed, "SessionHandle.previewed") == Some(key) {
            return None;
        }
        let preview = preview_with_policy(&mut native, playing).await;
        handle.telemetry().preview = preview_metrics(&native).clone();
        let (captured, shown) = preview.ok()?;
        // A tile can be shown again at the same paused frame after forget_preview.
        // The worker's ring may reuse the exact slot even though the tile has no image.
        let deliver = preview_metrics(&native).fresh
            || (paused && shown == Some(frames) && !captured.is_empty());
        *lock(&handle.previewed, "SessionHandle.previewed") = (paused && deliver).then_some(key);
        deliver.then_some(captured)
    }

    /// Capture both screens of a session at scale 1.
    pub async fn capture(
        &self,
        assets: &super::asset_service::AssetService,
        id: &str,
    ) -> io::Result<Vec<Artifact>> {
        self.capture_scaled(assets, id, 1).await
    }

    /// Capture both screens of a session at `scale`.
    pub async fn capture_scaled(
        &self,
        assets: &super::asset_service::AssetService,
        id: &str,
        scale: u32,
    ) -> io::Result<Vec<Artifact>> {
        let frames = self.capture_frames(id, scale).await?;
        let batch = frames
            .into_iter()
            .map(|frame| NewArtifact {
                bytes: frame.bgra,
                screen: frame.lease.screen,
                width: frame.lease.width,
                height: frame.lease.height,
                mime_type: "application/octet-stream".into(),
                extension: "bgra",
            })
            .collect();
        assets.publish(self, id, batch)
    }

    /// Capture owned, exact pixels using the same size and lease checks as artifact capture.
    pub async fn capture_frames(&self, id: &str, scale: u32) -> io::Result<Vec<Frame>> {
        let handle = self.handle(id)?;
        let frames = capture_scaled(&mut *handle.native.lock().await, scale).await?;
        Ok(frames)
    }

    /// Subscribe to a session's worker notifications.
    pub async fn subscribe(
        &self,
        id: &str,
    ) -> io::Result<tokio::sync::broadcast::Receiver<serde_json::Value>> {
        let handle = self.handle(id)?;
        let subscribed = Ok(handle.native.lock().await.subscribe());
        subscribed
    }
}
