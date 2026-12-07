//! Modal lifetimes: the Open Content panel.
//!
//! Confirmations are Silvestris modal sheets built in `dispatch.rs`; this
//! owner keeps only the file provider plus directory state the open panel
//! resumes from, written back through the window's preferences entity.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::WeakEntity;

use super::shared_commands::SessionCommand;
use super::{LotusWindow, Panel};

#[derive(Clone)]
pub(super) enum ConfirmationAction {
    Session(SessionCommand),
    Debug {
        panel: Panel,
        command: Box<lotus_protocol::debug::DebugCommand>,
        label: &'static str,
        warning: &'static str,
    },
}

/// Persists the open panel's last directory and view through Lotus's own
/// preference owner instead of a generic framework store.
pub(super) struct OpenPanelStates {
    owner: WeakEntity<LotusWindow>,
    state: Rc<RefCell<silvestris::file_panel::PanelState>>,
}

impl silvestris::file_panel::PanelStateStore for OpenPanelStates {
    fn load(&self, _: &gpui::App) -> silvestris::file_panel::PanelState {
        self.state.borrow().clone()
    }

    fn save(&self, state: silvestris::file_panel::PanelState, cx: &mut gpui::App) {
        *self.state.borrow_mut() = state.clone();
        let _ = self.owner.update(cx, move |view, cx| {
            view.preferences.update(cx, |prefs, cx| {
                let state = state.clone();
                prefs.mutate(cx, |store| {
                    store.values.open_content_panel = state;
                });
            });
            cx.notify();
        });
    }
}

/// Same persistence contract as `OpenPanelStates`, for the trace-open
/// panel's own `trace_panel` preference field (E5).
pub(super) struct TracePanelStates {
    owner: WeakEntity<LotusWindow>,
    state: Rc<RefCell<silvestris::file_panel::PanelState>>,
}

impl silvestris::file_panel::PanelStateStore for TracePanelStates {
    fn load(&self, _: &gpui::App) -> silvestris::file_panel::PanelState {
        self.state.borrow().clone()
    }

    fn save(&self, state: silvestris::file_panel::PanelState, cx: &mut gpui::App) {
        *self.state.borrow_mut() = state.clone();
        drop(self.owner.update(cx, move |view, cx| {
            view.preferences.update(cx, |prefs, cx| {
                let state = state.clone();
                prefs.mutate(cx, |store| {
                    store.values.trace_panel = state;
                });
            });
            cx.notify();
        }));
    }
}

pub(super) struct Modals {
    provider: Rc<silvestris::file_panel::StdFsProvider>,
    open_state: Rc<RefCell<silvestris::file_panel::PanelState>>,
    trace_state: Rc<RefCell<silvestris::file_panel::PanelState>>,
}

impl Modals {
    pub(super) fn new(
        open_content_panel: silvestris::file_panel::PanelState,
        trace_panel: silvestris::file_panel::PanelState,
    ) -> Self {
        Self {
            provider: Rc::new(silvestris::file_panel::StdFsProvider::new()),
            open_state: Rc::new(RefCell::new(open_content_panel)),
            trace_state: Rc::new(RefCell::new(trace_panel)),
        }
    }

    /// The provider and store for one Open Content invocation. The framework
    /// owns the panel after `run_modal`; the store writes changes back here.
    /// The provider and store for one trace-open invocation (E5).
    pub(super) fn trace_panel(
        &self,
        owner: WeakEntity<LotusWindow>,
    ) -> (
        Rc<silvestris::file_panel::StdFsProvider>,
        Rc<TracePanelStates>,
    ) {
        (
            self.provider.clone(),
            Rc::new(TracePanelStates {
                owner,
                state: self.trace_state.clone(),
            }),
        )
    }

    pub(super) fn open_panel(
        &self,
        owner: WeakEntity<LotusWindow>,
    ) -> (
        Rc<silvestris::file_panel::StdFsProvider>,
        Rc<OpenPanelStates>,
    ) {
        (
            self.provider.clone(),
            Rc::new(OpenPanelStates {
                owner,
                state: self.open_state.clone(),
            }),
        )
    }
}

/// The provider's home directory, falling back to its root.
pub(super) fn open_directory(
    provider: &silvestris::file_panel::StdFsProvider,
) -> gpui::SharedString {
    provider.home().unwrap_or_else(|| provider.root())
}
