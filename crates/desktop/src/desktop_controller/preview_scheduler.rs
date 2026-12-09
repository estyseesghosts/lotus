//! Bounded preview scheduling: at most one in-flight request per visible
//! session, results dropped when their generation, session or epoch moved.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use lotus_session::supervisor::Supervisor;

use super::operation::lock;
use super::operation::{begin, timed, OperationSlots};
use super::update::tick;
use super::update::wake_window;
use super::{Mutex, Preview, Update, VisibleSet};

/// Whether a finished preview still matches the request that asked for it.
/// The visible generation catches a layout change, the session check catches
/// a pane that stopped being drawn and the epoch check catches replacement
/// content. Any mismatch is late and must not reach the window.
pub(super) fn preview_is_current(
    requested_generation: u64,
    session: &str,
    current: &(Vec<String>, u64),
    newer_epoch: bool,
) -> bool {
    !newer_epoch
        && requested_generation == current.1
        && current.0.iter().any(|current| current == session)
}

/// Live-screen preview requests for the drawn sessions.
#[derive(Clone)]
pub(super) struct PreviewScheduler {
    pub(super) host: Arc<Supervisor>,
    pub(super) preview_visible: Arc<AtomicBool>,
    pub(super) published: Arc<Mutex<Update>>,
    pub(super) visible: Arc<Mutex<VisibleSet>>,
    pub(super) preview_sequence: Arc<std::sync::atomic::AtomicU64>,
    pub(super) slots: OperationSlots,
    pub(super) window_updates: tokio::sync::watch::Sender<()>,
}

impl PreviewScheduler {
    /// The measured visible set, or the logical workspace before the first
    /// layout reported one, with the generation of that set.
    fn visible_state(&self) -> (Vec<String>, u64) {
        let measured = lock(
            &self.visible,
            "visible mutex poisoned: a thread panicked while holding it",
        );
        if measured.measured {
            return (measured.sessions.clone(), measured.generation);
        }
        let generation = measured.generation;
        drop(measured);
        let snapshot = self.host.workspace_authority().workspace().snapshot;
        let sessions = snapshot
            .layout
            .visible()
            .into_iter()
            .map(str::to_string)
            .collect();
        (sessions, generation)
    }

    /// Live screens of every session actually drawn (lotus#65, lotus#74). Each
    /// request runs in its own task, at most one per session (#45): a stalled
    /// worker keeps its own exchange, which is never cancelled (dropping it would
    /// leave its reply on the pipe), and never delays another tile's. A result is
    /// published only if its workspace generation, session and epoch still match
    /// the request. No new requests are issued while the window is hidden.
    /// Stopped by abort from the shutdown sequence, as before.
    pub(super) async fn run(self, _shutdown: Arc<AtomicBool>) {
        let mut previewed: Vec<String> = Vec::new();
        let mut ticker = tick();
        loop {
            ticker.tick().await;
            let (visible, generation) = self.visible_state();
            self.sync_previewed(&mut previewed, &visible);
            if !self.preview_visible.load(Ordering::Acquire) {
                continue;
            }
            for session in visible {
                if begin(&self.slots, "preview", &session) {
                    self.request_preview(session, generation);
                }
            }
        }
    }

    /// Drop images and published previews for sessions no longer drawn.
    fn sync_previewed(&self, previewed: &mut Vec<String>, visible: &[String]) {
        for session in visible {
            if !previewed.contains(session) {
                // The window drops a tile's images when it stops being shown.
                self.host.session_registry().forget_preview(session);
            }
        }
        if previewed != visible {
            lock(
                &self.published,
                "published mutex poisoned: a thread panicked while holding it",
            )
            .previews
            .retain(|session, _| visible.contains(session));
            *previewed = visible.to_vec();
        }
    }

    /// Fetch one session's frames in its own task and publish them only if
    /// the workspace generation, session and epoch still match.
    fn request_preview(&self, session: String, generation: u64) {
        let scheduler = self.clone();
        tokio::spawn(async move {
            let Some(frames) = timed(
                &scheduler.slots,
                "preview",
                &session,
                scheduler.host.session_registry().preview(&session),
            )
            .await
            else {
                return;
            };
            let epoch = frames.first().map_or(0, |frame| frame.lease.epoch);
            let newer_epoch = scheduler
                .host
                .session_registry()
                .summary(&session)
                .is_ok_and(|summary| summary.telemetry.epoch > epoch);
            let current = scheduler.visible_state();
            if !preview_is_current(generation, &session, &current, newer_epoch) {
                lock(
                    &scheduler.slots.metrics,
                    "scheduler.slots.metrics mutex poisoned: a thread panicked while holding it",
                )
                .stale_dropped += 1;
                return;
            }
            let sequence = scheduler.preview_sequence.fetch_add(1, Ordering::AcqRel) + 1;
            lock(
                &scheduler.published,
                "scheduler.published mutex poisoned: a thread panicked while holding it",
            )
            .previews
            .insert(
                session.clone(),
                Preview {
                    session,
                    sequence,
                    frames,
                },
            );
            wake_window(&scheduler.window_updates, &scheduler.preview_visible);
        });
    }
}
