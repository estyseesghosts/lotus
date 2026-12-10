//! Application delegate and quit-coordinator wiring (E2). `run_window`
//! installs the delegate before opening the main window; the `app.quit`
//! command drives the coordinator installed as a global.
use std::cell::RefCell;
use std::rc::Rc;

use gpui::App;
use silvestris::lifecycle::{AppDelegate, QuitCoordinator, Terminate};

use crate::shutdown::Shutdown;

/// Restores and activates the main window.
type Reopen = Box<dyn Fn(&mut App)>;

/// The Silvestris application delegate: termination defers to the one
/// quit sequence; reopen restores the main window.
pub struct LotusApp {
    pub(crate) shutdown: Rc<RefCell<Shutdown>>,
    /// The running controller, owned here so the window and the shutdown
    /// sequence share its lifetime (G2). Dropping it joins its thread.
    controller: Option<crate::desktop_controller::DesktopController>,
    /// Restores and activates the main window; the window type stays in
    /// `main.rs`, which installs this closure.
    reopen: Option<Reopen>,
}

impl LotusApp {
    /// Delegate around the shared shutdown sequence.
    pub fn new(shutdown: Rc<RefCell<Shutdown>>) -> Self {
        Self {
            shutdown,
            controller: None,
            reopen: None,
        }
    }

    /// Remember how to restore the main window for reopen.
    pub fn set_reopen(&mut self, reopen: impl Fn(&mut App) + 'static) {
        let reopen: Reopen = Box::new(reopen);
        self.reopen = Some(reopen);
    }

    /// Take ownership of the running controller and wire its handle into
    /// the shutdown sequence.
    pub fn adopt_controller(&mut self, controller: crate::desktop_controller::DesktopController) {
        self.shutdown
            .borrow_mut()
            .set_controller(controller.handle());
        self.controller = Some(controller);
    }

    /// Begin the one quit sequence now (the unpublishable-Ready path).
    pub fn begin_shutdown(&self, cx: &mut App) -> gpui::Task<crate::shutdown::ShutdownReport> {
        self.shutdown.borrow_mut().begin(cx)
    }
}

/// Close the windows owned by the main window and flush its preferences.
/// Returns whether the main window may close.
pub(crate) fn close_main_window(
    window: &mut gpui::Window,
    mcp: crate::desktop_controller::McpMode,
    preferences: &gpui::WeakEntity<crate::desktop_preferences::DesktopPreferences>,
    cx: &mut App,
) -> bool {
    silvestris::modal::cancel_owned(window.window_handle(), cx);
    preferences.update(cx, |prefs, cx| prefs.flush_now(cx)).ok();
    crate::settings_window::close(cx);
    #[cfg(windows)]
    crate::investigation_window::close(cx);
    #[cfg(windows)]
    crate::regression_window::close(cx);
    #[cfg(windows)]
    crate::record_test_window::close(cx);
    if mcp == crate::desktop_controller::McpMode::Shared {
        window.minimize_window();
        return false;
    }
    true
}

impl AppDelegate for LotusApp {
    fn should_terminate(&mut self, cx: &mut App) -> Terminate {
        let task = self.shutdown.borrow_mut().begin(cx);
        Terminate::Later(cx.spawn(async move |_| {
            let report = task.await;
            tracing::debug!(?report, "quit sequence finished");
        }))
    }

    fn reopen(&mut self, cx: &mut App) {
        if let Some(reopen) = &self.reopen {
            reopen(cx);
        }
    }
}

/// The coordinator the `app.quit` command drives, installed as a global
/// by `install` alongside the delegate.
pub struct QuitCoordinatorGlobal(pub Rc<RefCell<QuitCoordinator>>);

impl gpui::Global for QuitCoordinatorGlobal {}

/// Create the Shutdown, install the delegate, and publish the
/// coordinator `app.quit` drives. Returns the delegate so the caller
/// can wire the main window and controller into it after opening.
pub fn install(cx: &mut App) -> Rc<RefCell<LotusApp>> {
    let shutdown = Rc::new(RefCell::new(Shutdown::new()));
    cx.set_global(crate::shutdown::ShutdownGlobal(shutdown.clone()));
    let delegate = Rc::new(RefCell::new(LotusApp::new(shutdown)));
    silvestris::lifecycle::install(delegate.clone(), cx);
    let coordinator = QuitCoordinator::new(Box::new(delegate.clone()));
    cx.set_global(QuitCoordinatorGlobal(Rc::new(RefCell::new(coordinator))));
    delegate
}
