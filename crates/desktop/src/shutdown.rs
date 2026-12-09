//! The one quit sequence (E2): flush preferences, stop the controller
//! (its thread publishes Quitting, stops accepting clients, closes GDB
//! and the host, clears state, then releases the storage root last),
//! then report. Every step's failure is collected into the report; a
//! failed step never aborts the steps after it.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gpui::{App, Task};

use crate::desktop_controller::ControllerHandle;

/// Quit sequence progress. `ClearingState` and `Released` are reached on
/// the controller thread and reported back in `ControllerShutdown`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownPhase {
    #[default]
    /// The sequence is running.
    Running,
    /// Flushing workers.
    Flushing,
    /// Stopping the host.
    StoppingHost,
    /// Clearing published state.
    ClearingState,
    /// The root lock is released.
    Released,
    /// The sequence finished.
    Done,
}

/// One failed step, named for the report and the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepFailure {
    /// Step that failed.
    pub step: &'static str,
    /// Its error text.
    pub error: String,
}

/// Outcome of the whole sequence. A report with no failures is a clean quit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[must_use]
pub struct ShutdownReport {
    /// Steps that failed; empty is a clean quit.
    pub failures: Vec<StepFailure>,
}

/// Outcome of the controller-thread part, sent when the sequence there ends.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ControllerShutdown {
    /// Steps that failed on the controller thread.
    pub failures: Vec<StepFailure>,
    /// Last phase reached.
    pub phase: ShutdownPhase,
}

/// Receiver for the controller thread's shutdown report.
pub(crate) type ShutdownReceiver = tokio::sync::oneshot::Receiver<ControllerShutdown>;

type FlushStep = Arc<dyn Fn(&mut App) -> Result<(), String> + Send + Sync>;
type StopHost = Arc<dyn Fn() -> ShutdownReceiver + Send + Sync>;

/// Owns the quit sequence. `begin` is idempotent: the first call runs the
/// steps, later calls (in flight or done) resolve with the same report.
pub struct Shutdown {
    phase: Arc<Mutex<ShutdownPhase>>,
    flush_step: FlushStep,
    stop_host: Option<StopHost>,
    available: tokio::sync::watch::Sender<Option<ShutdownReport>>,
    available_rx: tokio::sync::watch::Receiver<Option<ShutdownReport>>,
    in_flight: bool,
}

impl Shutdown {
    pub(crate) fn new() -> Self {
        let (available, available_rx) = tokio::sync::watch::channel(None);
        Self {
            phase: Arc::new(Mutex::new(ShutdownPhase::Running)),
            // Publishes the deferred Settings values, then flushes every
            // queue and reports each write that fails.
            flush_step: Arc::new(crate::desktop_preferences::try_flush_on_quit),
            stop_host: None,
            available,
            available_rx,
            in_flight: false,
        }
    }

    /// Test construction with injected steps (the ordering/failure tests).
    #[cfg(test)]
    fn with_steps(flush_step: FlushStep, stop_host: StopHost) -> Self {
        let mut shutdown = Self::new();
        shutdown.flush_step = flush_step;
        shutdown.stop_host = Some(stop_host);
        shutdown
    }

    /// Wire the live controller: `begin` asks it to run its shutdown
    /// sequence and awaits the report it sends back.
    pub(crate) fn set_controller(&mut self, handle: ControllerHandle) {
        self.stop_host = Some(Arc::new(move || handle.shutdown()));
    }

    #[must_use]
    pub(crate) fn phase(&self) -> ShutdownPhase {
        *self.phase.lock().expect("shutdown phase lock")
    }

    /// Whether the sequence already finished (the on_app_quit guard).
    #[must_use]
    pub(crate) fn is_done(&self) -> bool {
        self.phase() == ShutdownPhase::Done
    }

    /// Run the sequence once. Step 1 (flush) runs synchronously here —
    /// it is the same synchronous flush the old on_app_quit guard did —
    /// then the controller step runs on a spawned task.
    pub(crate) fn begin(&mut self, cx: &mut App) -> Task<ShutdownReport> {
        if let Some(report) = self.available_rx.borrow().clone() {
            self.set_phase(ShutdownPhase::Done);
            return cx.spawn(async move |_| report);
        }
        if self.in_flight {
            let mut rx = self.available_rx.clone();
            return cx.spawn(async move |_| loop {
                if let Some(report) = rx.borrow().clone() {
                    return report;
                }
                if rx.changed().await.is_err() {
                    return ShutdownReport::default();
                }
            });
        }
        self.in_flight = true;
        self.set_phase(ShutdownPhase::Flushing);
        let mut failures = Vec::new();
        if let Err(error) = (self.flush_step)(cx) {
            failures.push(StepFailure {
                step: "flush",
                error,
            });
        }
        self.set_phase(ShutdownPhase::StoppingHost);
        let receiver = match &self.stop_host {
            Some(stop) => stop(),
            None => {
                let (tx, rx) = tokio::sync::oneshot::channel();
                drop(tx.send(ControllerShutdown::default()));
                rx
            }
        };
        let available = self.available.clone();
        let phase = self.phase.clone();
        cx.spawn(async move |_| {
            let mut report = ShutdownReport { failures };
            match receiver.await {
                Ok(controller) => {
                    *phase.lock().expect("shutdown phase lock") = controller.phase;
                    report.failures.extend(controller.failures);
                }
                Err(error) => report.failures.push(StepFailure {
                    step: "stop_host",
                    error: error.to_string(),
                }),
            }
            *phase.lock().expect("shutdown phase lock") = ShutdownPhase::Done;
            available.send_replace(Some(report.clone()));
            report
        })
    }

    fn set_phase(&self, phase: ShutdownPhase) {
        *self.phase.lock().expect("shutdown phase lock") = phase;
    }
}

/// The app-wide `Shutdown`, installed by `run_window` so the on_app_quit
/// guard can tell whether the coordinator path already ran.
pub(crate) struct ShutdownGlobal(pub(crate) Rc<RefCell<Shutdown>>);

impl gpui::Global for ShutdownGlobal {}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use std::rc::Rc;

    use super::{
        ControllerShutdown, FlushStep, Shutdown, ShutdownPhase, ShutdownReport, StepFailure,
        StopHost,
    };

    fn log() -> Arc<Mutex<Vec<&'static str>>> {
        Arc::new(Mutex::new(Vec::new()))
    }

    fn recorded(
        order: &Arc<Mutex<Vec<&'static str>>>,
        flush_error: Option<&'static str>,
        stop_failures: Vec<StepFailure>,
        stop_calls: &Arc<AtomicUsize>,
    ) -> Shutdown {
        let flush_log = order.clone();
        let flush: FlushStep = Arc::new(move |_| {
            flush_log.lock().expect("order log").push("flush");
            match flush_error {
                Some(error) => Err(error.to_string()),
                None => Ok(()),
            }
        });
        let stop_log = order.clone();
        let calls = stop_calls.clone();
        let stop: StopHost = Arc::new(move || {
            calls.fetch_add(1, Ordering::SeqCst);
            // The controller thread's steps, in its contract order (E2.2).
            for label in [
                "Quitting",
                "stop_accepting",
                "gdb.close",
                "host.close",
                "clear_state",
                "release_root",
            ] {
                stop_log.lock().expect("order log").push(label);
            }
            let (tx, rx) = tokio::sync::oneshot::channel();
            drop(tx.send(ControllerShutdown {
                failures: stop_failures.clone(),
                phase: ShutdownPhase::Released,
            }));
            rx
        });
        Shutdown::with_steps(flush, stop)
    }

    /// E2 ordering: exact step order, failures collected without aborting
    /// later steps, and a second begin() resolving with the first report
    /// without re-running anything.
    #[test]
    fn sequence_order_failures_and_idempotence() {
        let app = gpui::TestAppContext::single();
        let order = log();
        let calls = Arc::new(AtomicUsize::new(0));
        let mut shutdown = recorded(
            &order,
            Some("disk full"),
            vec![StepFailure {
                step: "gdb.close",
                error: "boom".to_string(),
            }],
            &calls,
        );
        let first_slot: Rc<std::cell::RefCell<Option<ShutdownReport>>> =
            Rc::new(std::cell::RefCell::new(None));
        let second_slot: Rc<std::cell::RefCell<Option<ShutdownReport>>> =
            Rc::new(std::cell::RefCell::new(None));
        app.update(|cx| {
            let first = shutdown.begin(cx);
            let second = shutdown.begin(cx);
            let first_slot = first_slot.clone();
            cx.spawn(async move |_| {
                *first_slot.borrow_mut() = Some(first.await);
            })
            .detach();
            let second_slot = second_slot.clone();
            cx.spawn(async move |_| {
                *second_slot.borrow_mut() = Some(second.await);
            })
            .detach();
        });
        app.run_until_parked();
        let first_report = first_slot
            .borrow()
            .clone()
            .expect("first sequence completed");
        let second_report = second_slot.borrow().clone().expect("second begin resolved");
        assert_eq!(
            order.lock().expect("order log").as_slice(),
            [
                "flush",
                "Quitting",
                "stop_accepting",
                "gdb.close",
                "host.close",
                "clear_state",
                "release_root",
            ],
            "exact E2 step order"
        );
        assert_eq!(
            first_report,
            ShutdownReport {
                failures: vec![
                    StepFailure {
                        step: "flush",
                        error: "disk full".to_string(),
                    },
                    StepFailure {
                        step: "gdb.close",
                        error: "boom".to_string(),
                    },
                ],
            },
            "both failures recorded, later steps still ran"
        );
        assert_eq!(
            second_report, first_report,
            "second begin sees first report"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "stop_host ran exactly once"
        );
        assert_eq!(shutdown.phase(), ShutdownPhase::Done, "sequence finished");
        assert!(shutdown.is_done(), "done for the on_app_quit guard");
    }

    /// E2 ordering on the real controller: state is cleared and the root
    /// released by the sequence itself (a new host can claim the root while
    /// the old supervisor value is still alive).
    #[test]
    fn real_controller_shutdown_releases_root_after_clearing_state() {
        let (handle, host) = crate::test_host::TestHost::new();
        let root = host.storage_root();
        let policy = crate::shared_host::RequestPolicy::of(
            handle.host().config(),
            crate::shared_host::BackendKind::from_resolved(
                lotus_session::host_resolve::Backend::CitnLo,
                &handle.host().config().worker,
            ),
        );
        crate::shared_host::write_state(&root, &policy, crate::shared_host::HostState::Ready, None)
            .expect("state written");
        assert!(
            crate::shared_host::state_path(&root).exists(),
            "state file present before shutdown"
        );
        let receiver = handle.shutdown();
        let report = handle.runtime().block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(30), receiver)
                .await
                .expect("shutdown within bound")
                .expect("report sent")
        });
        assert_eq!(
            report.phase,
            ShutdownPhase::Released,
            "controller reached Released: {report:?}"
        );
        assert!(
            !crate::shared_host::state_path(&root).exists(),
            "state cleared by the sequence"
        );
        let lock = lotus_session::root_lock::HostLock::acquire(&root)
            .expect("root reacquirable after sequence, supervisor still alive");
        drop(lock);
        drop(report);
    }

    /// E2 root handoff: a successor waiting on the root acquires it after the
    /// quitting host cleared its state, so the successor's own `host-state.json`
    /// survives the old host's exit. A release before the clear would let the
    /// old host delete the successor's file.
    #[test]
    fn a_waiting_successor_publishes_after_the_root_is_released() {
        let (handle, host) = crate::test_host::TestHost::new();
        let root = host.storage_root();
        let policy = crate::shared_host::RequestPolicy::of(
            handle.host().config(),
            crate::shared_host::BackendKind::from_resolved(
                lotus_session::host_resolve::Backend::CitnLo,
                &handle.host().config().worker,
            ),
        );
        crate::shared_host::write_state(&root, &policy, crate::shared_host::HostState::Ready, None)
            .expect("the quitting host published Ready");
        let successor_root = root.clone();
        let successor_policy = policy.clone();
        let successor = std::thread::spawn(move || {
            let lock = loop {
                match lotus_session::root_lock::HostLock::acquire(&successor_root) {
                    Ok(lock) => break lock,
                    Err(_) => std::thread::sleep(std::time::Duration::from_millis(5)),
                }
            };
            crate::shared_host::write_state(
                &successor_root,
                &successor_policy,
                crate::shared_host::HostState::Ready,
                None,
            )
            .expect("the successor publishes its own state");
            lock
        });
        let receiver = handle.shutdown();
        let report = handle.runtime().block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(30), receiver)
                .await
                .expect("shutdown within bound")
                .expect("report sent")
        });
        let successor_lock = successor.join().expect("successor thread");
        let document = crate::shared_host::read_state(&root)
            .expect("the successor's state survives the old host's exit");
        assert_eq!(
            document.state,
            crate::shared_host::HostState::Ready,
            "the successor's Ready state was not cleared by the quitting host"
        );
        drop(successor_lock);
        drop(report);
    }
}
