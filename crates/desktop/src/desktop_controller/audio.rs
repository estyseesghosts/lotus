//! Audio focus scheduling: only the inspected target can hold focus.

use super::lock;
use super::Arc;
use super::Duration;
use super::Loops;
use super::Mutex;

impl Loops {
    /// Exclusive audio follows the selection, latest selection wins. Each hand-off runs as
    /// its own task, so one stalled worker never delays focus moving to another (#45);
    /// [`Supervisor::focus_audio`] orders hand-offs per worker. A failed hand-off is retried
    /// after a second unless the selection moves on first.
    pub(super) async fn audio_focus_loop(self) {
        if !self.host.allows_control() {
            return;
        }
        let mut selection = self.selected.subscribe();
        // Last target requested and whether it has failed since.
        let requested = Arc::new(Mutex::new((String::new(), false)));
        let failed_wake = Arc::new(tokio::sync::Notify::new());
        loop {
            let target = selection.borrow_and_update().clone();
            let retry = {
                let mut requested = lock(&requested);
                let start = !target.is_empty() && (requested.0 != target || requested.1);
                if start {
                    *requested = (target.clone(), false);
                }
                start
            };
            if retry && self.begin("audio focus", &target) {
                let (loops, requested, wake) =
                    (self.clone(), requested.clone(), failed_wake.clone());
                tokio::spawn(async move {
                    let result = loops
                        .timed(
                            "audio focus",
                            &target,
                            loops.host.focus_audio(&target, true),
                        )
                        .await;
                    if result.is_err() {
                        let mut requested = lock(&requested);
                        if requested.0 == target {
                            requested.1 = true;
                            wake.notify_one();
                        }
                    }
                });
            }
            let failed = lock(&requested).1;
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
