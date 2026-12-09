use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crate::native_session::NativeSession;
use crate::telemetry::{Actor, Telemetry};

use super::lock;
use super::SessionInfo;

const INFO_POISONED: &str = "SessionHandle.info mutex poisoned: a thread panicked while holding it";

/// A session's lock domain. Lock order: `native`, then `info`, `mailbox`, `telemetry`.
pub(super) struct SessionHandle {
    pub(super) info: Mutex<SessionInfo>,
    pub(super) budgets: Arc<crate::policy::Budgets>,
    pub(super) root: PathBuf,
    pub(super) native: tokio::sync::Mutex<NativeSession>,
    pub(super) telemetry: Mutex<Telemetry>,
    pub(super) playing: AtomicBool,
    pub(super) lease: Mutex<Option<String>>,
    pub(super) symbols: Mutex<crate::debug_image::SymbolSlot>,
    /// Counts ELF bindings so replies identify which one produced them.
    pub(super) symbol_generation: AtomicU64,
    /// Host-kept `file:line` breakpoints re-armed for each binding.
    pub(super) source_breakpoints: Mutex<crate::source_debug::SourceBreakpoints>,
    /// (epoch, frames) of the last preview served while paused; see [`Supervisor::preview`].
    pub(super) previewed: Mutex<Option<(u64, u64)>>,
    /// Set once when the session starts stopping; ends its tasks.
    pub(super) closed: AtomicBool,
    /// Wakes the supervision task early.
    pub(super) wake: tokio::sync::Notify,
    /// Wakes the input task when the mailbox gains a state.
    pub(super) input_wake: tokio::sync::Notify,
    pub(super) mailbox: Mutex<super::supervision::Mailbox>,
    pub(super) tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    /// Ends the worker process without `native`, for a stop that cannot get the lock.
    pub(super) kill: Arc<Mutex<crate::controlled_worker::KillSwitch>>,
    /// The worker listed `analog_input`, so queued stick states can be delivered.
    pub(super) analog_input: bool,
    /// Settings resolved at creation and, for a secondary, its runtime overrides (lotus#51).
    pub(super) settings: Mutex<SessionSettings>,
    /// Live test recording (lotus#95); see [`crate::test_recording`].
    pub(super) recording: Mutex<Option<crate::test_recording::TestRecording>>,
}

/// A session's settings: what it started with, and what changed since (secondaries only).
#[derive(Debug, Clone, Default)]
pub(super) struct SessionSettings {
    /// Resolution at creation; `None` for a checkpoint-seeded session, whose settings come
    /// from the checkpoint.
    pub(super) snapshot: Option<crate::settings_store::Resolution>,
    /// Secondary runtime overrides; never persisted.
    pub(super) runtime: BTreeMap<String, serde_json::Value>,
}

/// Everything needed to register a freshly spawned session.
pub(super) struct SessionHandleInput {
    pub(super) info: SessionInfo,
    pub(super) budgets: Arc<crate::policy::Budgets>,
    pub(super) root: PathBuf,
    pub(super) native: NativeSession,
    pub(super) telemetry: Telemetry,
    pub(super) kill: Arc<Mutex<crate::controlled_worker::KillSwitch>>,
    pub(super) analog_input: bool,
    pub(super) resolved: Option<crate::settings_store::Resolution>,
}

impl SessionHandle {
    /// Build the handle for a spawned session; nothing starts until `start`.
    pub(super) fn new(input: SessionHandleInput) -> Self {
        Self {
            info: Mutex::new(input.info),
            budgets: input.budgets,
            root: input.root,
            native: tokio::sync::Mutex::new(input.native),
            telemetry: Mutex::new(input.telemetry),
            playing: AtomicBool::new(false),
            lease: Mutex::new(None),
            symbols: Mutex::default(),
            symbol_generation: AtomicU64::new(0),
            source_breakpoints: Mutex::default(),
            previewed: Mutex::new(None),
            closed: AtomicBool::new(false),
            wake: tokio::sync::Notify::new(),
            input_wake: tokio::sync::Notify::new(),
            mailbox: Mutex::default(),
            tasks: Mutex::default(),
            kill: input.kill,
            analog_input: input.analog_input,
            settings: Mutex::new(SessionSettings {
                snapshot: input.resolved,
                runtime: BTreeMap::new(),
            }),
            recording: Mutex::default(),
        }
    }

    pub(super) fn info(&self) -> SessionInfo {
        lock(&self.info, INFO_POISONED).clone()
    }
    pub(super) fn telemetry(&self) -> MutexGuard<'_, Telemetry> {
        lock(&self.telemetry, "SessionHandle.telemetry")
    }
    pub(super) fn release_tool_budgets(&self) {
        self.budgets.release(&lock(&self.info, INFO_POISONED).id);
    }
    pub(super) fn record(&self, actor: Actor, operation: &str) {
        self.telemetry().record(actor, operation);
    }
    pub(super) fn set_playing(&self, playing: bool) {
        self.playing.store(playing, Ordering::Release);
        self.telemetry().playing = playing;
    }
    pub(super) fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Acquire)
    }
    pub(super) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
    /// Start this session's supervision and input tasks. Requires a Tokio runtime.
    pub(super) fn start(self: &Arc<Self>) {
        *lock(&self.tasks, "SessionHandle.tasks") = vec![
            tokio::spawn(super::supervision::supervise(self.clone())),
            tokio::spawn(super::supervision::deliver_input(self.clone())),
        ];
    }
    /// Wait up to one second for each session task; a stuck task is reported
    /// and abandoned because it no longer owns the worker.
    pub(super) async fn drain_tasks(&self) {
        let tasks = std::mem::take(&mut *lock(&self.tasks, "SessionHandle.tasks"));
        for task in tasks {
            if tokio::time::timeout(Duration::from_secs(1), task)
                .await
                .is_err()
            {
                tracing::debug!("a session task did not finish within one second");
            }
        }
    }
    /// Mark the session closing; false if it already was.
    pub(super) fn close(&self) -> bool {
        if self.closed.swap(true, Ordering::AcqRel) {
            return false;
        }
        self.wake.notify_one();
        self.input_wake.notify_one();
        self.cancel_input(true);
        true
    }
    /// Drop pending live input (load, reset, direct input, stop).
    pub(super) fn cancel_input(&self, forget: bool) {
        let mut mailbox = lock(&self.mailbox, "SessionHandle.mailbox");
        let mut telemetry = self.telemetry();
        mailbox.cancel(&mut telemetry.input, forget);
        telemetry.input.pending = 0;
    }
}
