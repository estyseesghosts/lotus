//! The window's cloned ends of the desktop controller.
//!
//! `DesktopController` owns the supervisor thread; the window holds only
//! this handle (channel ends and `Arc`s), so tests can substitute a detached
//! controller without a fake trait (GSG §Generics versus `dyn Trait`).

use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(any(test, feature = "test-support"))]
use std::sync::OnceLock;
use std::sync::{Arc, Mutex};

use lotus_session::supervisor::Supervisor;

use super::{Command, DesktopController, Update};
use crate::input_routing::InputRouting;
use crate::presence::Presence;
use crate::ui_metrics::UiMetrics;

/// Cloned controller ends the window needs. Built by
/// [`DesktopController::handle`]; the controller itself is owned by the app
/// (E2) / `main.rs` startup path.
#[derive(Clone)]
pub struct ControllerHandle {
    pub(crate) commands: std::sync::mpsc::SyncSender<Command>,
    pub(crate) latest: Arc<Mutex<Update>>,
    pub(crate) window_updates: tokio::sync::watch::Receiver<()>,
    pub(crate) inspector: Arc<AtomicBool>,
    inspection_selection: tokio::sync::watch::Sender<crate::inspection::InspectionSelection>,
    pub(crate) presence: Arc<Presence>,
    pub(crate) ui: Arc<UiMetrics>,
    preview_visible: Arc<AtomicBool>,
    pub(crate) visible: Arc<Mutex<super::VisibleSet>>,
    routing: Arc<InputRouting>,
    host: Arc<Supervisor>,
    #[cfg_attr(
        all(not(windows), not(test)),
        expect(dead_code, reason = "read by the Windows record window and by tests")
    )]
    runtime: tokio::runtime::Handle,
    shutdown_flag: Arc<AtomicBool>,
    shutdown_rx: Arc<Mutex<Option<crate::shutdown::ShutdownReceiver>>>,
}

impl ControllerHandle {
    pub(crate) fn from_controller(controller: &DesktopController) -> Self {
        Self {
            commands: controller.commands.clone(),
            latest: controller.latest.clone(),
            window_updates: controller.window_updates.clone(),
            inspector: controller.inspector.clone(),
            inspection_selection: controller.inspection_tx.clone(),
            presence: controller.presence.clone(),
            ui: controller.ui.clone(),
            preview_visible: controller.preview_visible_arc(),
            visible: controller.visible_arc(),
            routing: controller.input().clone(),
            host: controller.host().clone(),
            runtime: controller.runtime().clone(),
            shutdown_flag: controller.shutdown_flag_arc(),
            shutdown_rx: controller.shutdown_rx_arc(),
        }
    }

    /// Replace the inspector loop's selection (F4; full value, atomically).
    pub(crate) fn select_inspection(&self, selection: crate::inspection::InspectionSelection) {
        self.inspection_selection.send_replace(selection);
    }

    /// Wake the window on every publication, throttled to one poll per
    /// display interval, with a heartbeat so device assignments and focus
    /// diagnostics stay live. `poll` returns whether the window still exists.
    pub(crate) fn spawn_wake_loop<T: 'static>(
        &self,
        cx: &mut gpui::Context<'_, T>,
        poll: impl Fn(&mut gpui::AsyncApp) -> bool + 'static,
    ) {
        let mut updates = self.window_updates.clone();
        cx.spawn(async move |_this, cx| {
            let mut last_poll = None::<std::time::Instant>;
            loop {
                tokio::select! {
                    change = updates.changed() => if change.is_err() { break; },
                    () = cx.background_executor().timer(std::time::Duration::from_millis(150)) => {}
                }
                // Multiple tiles and status updates can arrive in the same
                // display interval; one poll consumes the newest of each.
                if let Some(remaining) = last_poll
                    .and_then(|at| std::time::Duration::from_millis(16).checked_sub(at.elapsed()))
                {
                    cx.background_executor().timer(remaining).await;
                }
                updates.borrow_and_update();
                last_poll = Some(std::time::Instant::now());
                if !poll(cx) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Apply the window's preferences to the controller, its presence and
    /// the supervisor's workspace defaults.
    pub(crate) fn apply_preferences(
        &self,
        values: &crate::preferences::Preferences,
        inspector_panel: &str,
        window_visible: bool,
    ) {
        self.set_preview_visible(window_visible);
        let panel = crate::inspection::Panel::from_id(inspector_panel)
            .unwrap_or(crate::inspection::Panel::Cpu);
        self.select_inspection(crate::inspection::InspectionSelection::first_page(panel));
        self.inspector
            .store(values.inspector_open, Ordering::Release);
        self.presence.configure(values);
        self.host().workspace_authority().enable_workspace(
            lotus_session::workspace::SplitDefaults {
                axis: values.split_axis,
                ratio: values.split_ratio,
            },
        );
    }

    /// Ask the controller thread to run its shutdown sequence (E2) and
    /// return the report receiver. Only the first call gets the real
    /// receiver; later calls resolve immediately with an empty report.
    pub(crate) fn shutdown(&self) -> crate::shutdown::ShutdownReceiver {
        self.shutdown_flag.store(true, Ordering::Release);
        let taken = self
            .shutdown_rx
            .lock()
            .expect("shutdown_rx mutex poisoned: a thread panicked while holding it")
            .take();
        match taken {
            Some(receiver) => receiver,
            None => {
                let (tx, rx) = tokio::sync::oneshot::channel();
                drop(tx.send(crate::shutdown::ControllerShutdown::default()));
                rx
            }
        }
    }

    #[must_use]
    pub(crate) fn input(&self) -> &Arc<InputRouting> {
        &self.routing
    }

    #[must_use]
    pub(crate) fn host(&self) -> &Arc<Supervisor> {
        &self.host
    }

    #[cfg_attr(
        all(not(windows), not(test)),
        expect(dead_code, reason = "read by the Windows record window and by tests")
    )]
    #[must_use]
    pub(crate) fn runtime(&self) -> &tokio::runtime::Handle {
        &self.runtime
    }

    pub(crate) fn set_preview_visible(&self, visible: bool) {
        self.preview_visible.store(visible, Ordering::Release);
    }

    #[must_use]
    pub(crate) fn preview_visible(&self) -> bool {
        self.preview_visible.load(Ordering::Acquire)
    }

    pub(crate) fn set_visible_sessions(&self, sessions: Vec<String>) {
        super::operation::lock(
            &self.visible,
            "visible mutex poisoned: a thread panicked while holding it",
        )
        .update(sessions);
    }

    /// Measured visible set (test diagnostic, mirrors the controller).
    #[cfg(test)]
    pub(crate) fn visible_sessions(&self) -> VisibleSessions {
        let measured = super::operation::lock(
            &self.visible,
            "visible mutex poisoned: a thread panicked while holding it",
        );
        if measured.measured {
            return VisibleSessions {
                sessions: measured.sessions.clone(),
            };
        }
        drop(measured);
        let logical = self
            .host
            .workspace_authority()
            .workspace()
            .snapshot
            .layout
            .visible()
            .into_iter()
            .map(str::to_string)
            .collect();
        VisibleSessions { sessions: logical }
    }
}

/// Visible session ids for a controller test.
#[cfg(test)]
pub(crate) struct VisibleSessions {
    pub sessions: Vec<String>,
}

#[cfg(any(test, feature = "test-support"))]
impl ControllerHandle {
    /// A handle wired to a [`DetachedController`] instead of a live thread.
    pub(crate) fn detached() -> (Self, DetachedController) {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Command>(32);
        let (watch_tx, watch_rx) = tokio::sync::watch::channel(());
        let latest = Arc::new(Mutex::new(Update::default()));
        let host = detached_host();
        let handle = Self {
            commands: tx,
            latest: latest.clone(),
            window_updates: watch_rx,
            inspector: Arc::new(AtomicBool::new(false)),
            inspection_selection: tokio::sync::watch::channel(
                crate::inspection::InspectionSelection::first_page(crate::inspection::Panel::Cpu),
            )
            .0,
            presence: Arc::new(Presence::disabled()),
            ui: Arc::new(UiMetrics::default()),
            preview_visible: Arc::new(AtomicBool::new(true)),
            visible: Arc::new(Mutex::new(super::VisibleSet::default())),
            routing: InputRouting::new(host.clone()),
            host,
            runtime: detached_runtime(),
            shutdown_flag: Arc::new(AtomicBool::new(false)),
            shutdown_rx: {
                let (tx, rx) = tokio::sync::oneshot::channel();
                drop(tx.send(crate::shutdown::ControllerShutdown::default()));
                Arc::new(Mutex::new(Some(rx)))
            },
        };
        let detached = DetachedController {
            receiver: Arc::new(Mutex::new(rx)),
            latest: latest.clone(),
            watch: watch_tx,
            routing: handle.routing.clone(),
        };
        (handle, detached)
    }
}

/// One mock-native host per process, shared by every detached handle.
/// `Supervisor::new` claims the storage root and opens every store, so it
/// cannot run per preview window; detached routing only records into it.
#[cfg(any(test, feature = "test-support"))]
fn detached_host() -> Arc<Supervisor> {
    static HOST: OnceLock<Arc<Supervisor>> = OnceLock::new();
    HOST.get_or_init(|| {
        let root = std::env::temp_dir().join(format!("lotus-detached-{}", std::process::id()));
        let config = lotus_session::supervisor::HostConfig::new(crate::mock_native_worker(), root);
        Arc::new(Supervisor::new(config).expect("detached mock host starts"))
    })
    .clone()
}

/// One leaked runtime per process for detached handles. Settings and
/// record-test spawn on the handle's runtime; detached mode runs no tasks
/// on it, so leaking the `Runtime` (keeping its handle valid) is inert.
#[cfg(any(test, feature = "test-support"))]
fn detached_runtime() -> tokio::runtime::Handle {
    static RUNTIME: OnceLock<tokio::runtime::Handle> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            let runtime = tokio::runtime::Runtime::new().expect("detached runtime starts");
            let handle = runtime.handle().clone();
            std::mem::forget(runtime);
            handle
        })
        .clone()
}

/// Test double endpoints for a detached handle. Not a trait fake: the window
/// talks to real channels, exactly as with the live controller.
#[cfg(any(test, feature = "test-support"))]
pub(crate) struct DetachedController {
    receiver: Arc<Mutex<std::sync::mpsc::Receiver<Command>>>,
    latest: Arc<Mutex<Update>>,
    watch: tokio::sync::watch::Sender<()>,
    routing: Arc<InputRouting>,
}

#[cfg(any(test, feature = "test-support"))]
impl DetachedController {
    /// Drain every queued command in send order.
    pub(crate) fn commands(&self) -> Vec<Command> {
        let receiver = self.receiver.lock().expect("detached receiver lock");
        let mut out = Vec::new();
        while let Ok(command) = receiver.try_recv() {
            out.push(command);
        }
        out
    }

    /// Publish an update and wake the window the way `update::wake_window`
    /// does (respecting preview visibility is the caller's concern in tests;
    /// detached wake always fires so `poll` is exercised).
    pub(crate) fn publish(&self, update: Update) {
        *self.latest.lock().expect("detached latest lock") = update;
        self.watch.send_replace(());
    }

    /// The recording routing built over the detached mock host.
    #[must_use]
    pub(crate) fn input_trace(&self) -> &Arc<InputRouting> {
        &self.routing
    }
}
