//! Open Content and trace-open panel ownership: the filesystem
//! provider and the per-panel directory state the framework file
//! panels resume from. State writes back through the window's
//! preferences entity; the root supplies a notify callback because a
//! preferences write does not repaint the window on its own. The
//! framework owns each panel after `run_modal` and takes its state
//! store as `Rc<dyn PanelStateStore>`
//! (silvestris-files/src/file_panel/open.rs:135 at cb3fd8a), so the
//! provider and stores stay `Rc` (see the `exceptions.toml` entry).

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{App, WeakEntity, Window};
use silvestris::file_panel::{OpenPanel, PanelState, PanelStateStore, StdFsProvider};

use crate::desktop_preferences::DesktopPreferences;

/// Repaint the owning window after a panel-state write.
pub(super) type NotifyWindow = Arc<dyn Fn(&mut App) + Send + Sync>;

/// Persists the open panel's last directory and view through Lotus's own
/// preference owner instead of a generic framework store.
pub(super) struct OpenPanelStates {
    preferences: WeakEntity<DesktopPreferences>,
    notify: NotifyWindow,
    state: Rc<RefCell<PanelState>>,
}

impl PanelStateStore for OpenPanelStates {
    fn load(&self, _: &App) -> PanelState {
        self.state.borrow().clone()
    }

    fn save(&self, state: PanelState, cx: &mut App) {
        *self.state.borrow_mut() = state.clone();
        drop(self.preferences.update(cx, move |prefs, cx| {
            prefs.mutate(cx, |store| {
                store.values.open_content_panel = state;
            });
        }));
        (self.notify)(cx);
    }
}

/// Same persistence contract as `OpenPanelStates`, for the trace-open
/// panel's own `trace_panel` preference field (E5).
pub(super) struct TracePanelStates {
    preferences: WeakEntity<DesktopPreferences>,
    notify: NotifyWindow,
    state: Rc<RefCell<PanelState>>,
}

impl PanelStateStore for TracePanelStates {
    fn load(&self, _: &App) -> PanelState {
        self.state.borrow().clone()
    }

    fn save(&self, state: PanelState, cx: &mut App) {
        *self.state.borrow_mut() = state.clone();
        drop(self.preferences.update(cx, move |prefs, cx| {
            prefs.mutate(cx, |store| {
                store.values.trace_panel = state;
            });
        }));
        (self.notify)(cx);
    }
}

/// The file provider and both panels' resumed state for one window.
pub(super) struct OpenContent {
    provider: Rc<StdFsProvider>,
    open_state: Rc<RefCell<PanelState>>,
    trace_state: Rc<RefCell<PanelState>>,
}

impl OpenContent {
    pub(super) fn new(open_content_panel: PanelState, trace_panel: PanelState) -> Self {
        Self {
            provider: Rc::new(StdFsProvider::new()),
            open_state: Rc::new(RefCell::new(open_content_panel)),
            trace_state: Rc::new(RefCell::new(trace_panel)),
        }
    }

    /// The provider and store for one Open Content invocation.
    fn open_panel(
        &self,
        preferences: WeakEntity<DesktopPreferences>,
        notify: NotifyWindow,
    ) -> (Rc<StdFsProvider>, Rc<OpenPanelStates>) {
        (
            self.provider.clone(),
            Rc::new(OpenPanelStates {
                preferences,
                notify,
                state: self.open_state.clone(),
            }),
        )
    }

    /// The provider and store for one trace-open invocation (E5).
    fn trace_panel(
        &self,
        preferences: WeakEntity<DesktopPreferences>,
        notify: NotifyWindow,
    ) -> (Rc<StdFsProvider>, Rc<TracePanelStates>) {
        (
            self.provider.clone(),
            Rc::new(TracePanelStates {
                preferences,
                notify,
                state: self.trace_state.clone(),
            }),
        )
    }

    /// Open the content picker; `on_finish` receives the chosen path.
    /// Re-resolving the target and dispatching stays with the root.
    pub(super) fn open_file(
        &self,
        window: &mut Window,
        cx: &mut App,
        preferences: WeakEntity<DesktopPreferences>,
        notify: NotifyWindow,
        on_finish: impl Fn(PathBuf, &mut App) + 'static,
    ) {
        let (provider, state_store) = self.open_panel(preferences, notify);
        let directory = open_directory(&provider);
        OpenPanel::new(provider)
            .directory(directory)
            .title("Lotus: Open Content")
            .can_choose_files(true)
            .can_choose_directories(false)
            .allows_multiple(false)
            .allowed_types(["3dsx"])
            .allows_other_types(false)
            .state_store(state_store)
            .on_finish(move |outcome, cx| {
                if !outcome.accepted() {
                    return;
                }
                let Some(path) = outcome.first_path().cloned() else {
                    return;
                };
                on_finish(path, cx);
            })
            .run_modal(window, cx);
    }

    /// Open the trace picker; `on_finish` receives the chosen path.
    pub(super) fn open_trace(
        &self,
        window: &mut Window,
        cx: &mut App,
        preferences: WeakEntity<DesktopPreferences>,
        notify: NotifyWindow,
        on_finish: impl Fn(PathBuf, &mut App) + 'static,
    ) {
        let (provider, state_store) = self.trace_panel(preferences, notify);
        let directory = open_directory(&provider);
        OpenPanel::new(provider)
            .directory(directory)
            .title("Lotus: Open Event Trace")
            .can_choose_files(true)
            .can_choose_directories(false)
            .allows_multiple(false)
            .allowed_types(["jsonl"])
            .allows_other_types(false)
            .state_store(state_store)
            .on_finish(move |outcome, cx| {
                if !outcome.accepted() {
                    return;
                }
                let Some(path) = outcome.first_path().cloned() else {
                    return;
                };
                on_finish(path, cx);
            })
            .run_modal(window, cx);
    }
}

/// The provider's home directory, falling back to its root.
fn open_directory(provider: &StdFsProvider) -> gpui::SharedString {
    provider.home().unwrap_or_else(|| provider.root())
}
