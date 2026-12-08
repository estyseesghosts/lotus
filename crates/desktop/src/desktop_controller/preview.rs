//! Bounded preview scheduling: at most one in-flight request per visible
//! session, results dropped when their generation, session or epoch moved.

use super::lock;
use super::operation::begin;
use super::operation::timed;
use super::tick;
use super::update::wake_window;
use super::Loops;
use super::Ordering;
use super::Preview;

impl Loops {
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

    /// The measured visible set, or the logical workspace before the first
    /// layout reported one, with the generation of that set.
    pub(super) fn visible_state(&self) -> (Vec<String>, u64) {
        let measured = lock(&self.visible);
        if measured.measured {
            return (measured.sessions.clone(), measured.generation);
        }
        let generation = measured.generation;
        drop(measured);
        let snapshot = self.host.workspace().snapshot;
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
    pub(super) async fn preview_loop(self) {
        let mut previewed: Vec<String> = Vec::new();
        let mut ticker = tick();
        loop {
            ticker.tick().await;
            let (visible, generation) = self.visible_state();
            for session in &visible {
                if !previewed.contains(session) {
                    // The window drops a tile's images when it stops being shown.
                    self.host.forget_preview(session);
                }
            }
            if previewed != visible {
                lock(&self.published)
                    .previews
                    .retain(|session, _| visible.contains(session));
                previewed.clone_from(&visible);
            }
            if !self.preview_visible.load(Ordering::Acquire) {
                continue;
            }
            for session in visible {
                if !begin(&self.slots, "preview", &session) {
                    continue;
                }
                let loops = self.clone();
                tokio::spawn(async move {
                    let Some(frames) = timed(
                        &loops.slots,
                        "preview",
                        &session,
                        loops.host.preview(&session),
                    )
                    .await
                    else {
                        return;
                    };
                    let epoch = frames.first().map_or(0, |frame| frame.lease.epoch);
                    let newer_epoch = loops
                        .host
                        .summary(&session)
                        .is_ok_and(|summary| summary.telemetry.epoch > epoch);
                    let current = loops.visible_state();
                    if !Loops::preview_is_current(generation, &session, &current, newer_epoch) {
                        lock(&loops.slots.metrics).stale_dropped += 1;
                        return;
                    }
                    let sequence = loops.preview_sequence.fetch_add(1, Ordering::AcqRel) + 1;
                    lock(&loops.published).previews.insert(
                        session.clone(),
                        Preview {
                            session,
                            sequence,
                            frames,
                        },
                    );
                    wake_window(&loops.window_updates, &loops.preview_visible);
                });
            }
        }
    }
}
