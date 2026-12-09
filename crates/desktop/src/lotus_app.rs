//! Application delegate and quit-coordinator wiring (E2). `run_window`
//! installs the delegate before opening the main window; the `app.quit`
//! command drives the coordinator installed as a global.
use std::cell::RefCell;
use std::rc::Rc;

use gpui::{App, WindowHandle};
use silvestris::lifecycle::{AppDelegate, QuitCoordinator, Terminate};

use crate::lotus_window::LotusWindow;
use crate::shutdown::Shutdown;

/// The Silvestris application delegate: termination defers to the one
/// quit sequence; reopen restores the main window.
pub struct LotusApp {
    pub(crate) shutdown: Rc<RefCell<Shutdown>>,
    /// The running controller, owned here so the window and the shutdown
    /// sequence share its lifetime (G2). Dropping it joins its thread.
    controller: Option<crate::desktop_controller::DesktopController>,
    window: Option<WindowHandle<LotusWindow>>,
}

impl LotusApp {
    /// Delegate around the shared shutdown sequence.
    pub fn new(shutdown: Rc<RefCell<Shutdown>>) -> Self {
        Self {
            shutdown,
            controller: None,
            window: None,
        }
    }

    /// Remember the main window for reopen.
    pub fn set_window(&mut self, window: WindowHandle<LotusWindow>) {
        self.window = Some(window);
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

impl AppDelegate for LotusApp {
    fn should_terminate(&mut self, cx: &mut App) -> Terminate {
        let task = self.shutdown.borrow_mut().begin(cx);
        Terminate::Later(cx.spawn(async move |_| {
            let report = task.await;
            tracing::debug!(?report, "quit sequence finished");
        }))
    }

    fn reopen(&mut self, cx: &mut App) {
        if let Some(window) = &self.window {
            drop(window.update(cx, |_, window, _| window.activate_window()));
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
