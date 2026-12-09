//! Audio focus scheduling: only the inspected target can hold focus.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lotus_session::supervisor::Supervisor;

use super::operation::lock;
use super::operation::{begin, timed};

/// Exclusive audio follows the selection, latest selection wins.
#[derive(Clone)]
pub(super) struct AudioFocusFollower {
    pub(super) host: Arc<Supervisor>,
    pub(super) selected: tokio::sync::watch::Receiver<String>,
    pub(super) slots: super::operation::OperationSlots,
}

impl AudioFocusFollower {
    /// Hand audio focus to `target` in its own task; a failure marks the
    /// target for one retry.
    fn spawn_handoff(
        &self,
        target: String,
        requested: Arc<Mutex<(String, bool)>>,
        wake: Arc<tokio::sync::Notify>,
    ) {
        let follower = self.clone();
        tokio::spawn(async move {
            let result = timed(
                &follower.slots,
                "audio focus",
                &target,
                follower.host.presentation_focus().focus_audio(
                    &target,
                    true,
                    follower.host.session_registry(),
                    follower.host.config(),
                ),
            )
            .await;
            if result.is_err() {
                let mut requested = lock(
                    &requested,
                    "requested mutex poisoned: a thread panicked while holding it",
                );
                if requested.0 == target {
                    requested.1 = true;
                    wake.notify_one();
                }
            }
        });
    }

    /// Each hand-off runs as its own task, so one stalled worker never
    /// delays focus moving to another (#45); `Supervisor::focus_audio`
    /// orders hand-offs per worker. A failed hand-off is retried after
    /// a second unless the selection moves on first. Stopped by abort
    /// from the shutdown sequence, as before.
    pub(super) async fn run(self, _shutdown: Arc<AtomicBool>) {
        if !self.host.config().allows_control() {
            return;
        }
        let mut selection = self.selected.clone();
        // Last target requested and whether it has failed since.
        let requested = Arc::new(Mutex::new((String::new(), false)));
        let failed_wake = Arc::new(tokio::sync::Notify::new());
        loop {
            let target = selection.borrow_and_update().clone();
            let retry = {
                let mut requested = lock(
                    &requested,
                    "requested mutex poisoned: a thread panicked while holding it",
                );
                let start = !target.is_empty() && (requested.0 != target || requested.1);
                if start {
                    *requested = (target.clone(), false);
                }
                start
            };
            if retry && begin(&self.slots, "audio focus", &target) {
                self.spawn_handoff(target, requested.clone(), failed_wake.clone());
            }
            let failed = lock(
                &requested,
                "requested mutex poisoned: a thread panicked while holding it",
            )
            .1;
            tokio::select! {
                changed = selection.changed() => if changed.is_err() { return },
                // A failure: wait a second, unless the selection moves on first.
                () = failed_wake.notified(), if !failed => {
                    tokio::select! {
                        changed = selection.changed() => if changed.is_err() { return },
                        () = tokio::time::sleep(Duration::from_secs(1)) => {}
                    }
                }
                () = tokio::time::sleep(Duration::from_secs(1)), if failed => {}
            }
        }
    }
}
