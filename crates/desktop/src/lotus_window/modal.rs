//! Modal lifetimes: the confirmation sheet and the Open Content panel.
//!
//! The framework draws both; this owner keeps the state that must outlive a
//! render: the confirmation the user has not answered yet, and the file
//! provider plus directory state the open panel resumes from. A modal blocks
//! the actions that would retarget or replace the session it named, and a
//! second open request is refused while one is pending.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{Context, WeakEntity};

use super::shared_commands::SessionCommand;
use super::{LotusWindow, Panel};

/// A destructive action waiting for the sheet's answer.
pub(super) struct PendingConfirmation {
    pub(super) command: ConfirmationAction,
    pub(super) target: crate::inspection::SessionTarget,
    pub(super) focus: silvestris::controls::ConfirmationFocus,
    pub(super) previous_focus: Option<gpui::FocusHandle>,
}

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
                prefs.mutate("open_content_panel", cx, |store| {
                    store.values.open_content_panel = state;
                });
            });
            cx.notify();
        });
    }
}

pub(super) struct Modals {
    pub(super) confirmation: Option<PendingConfirmation>,
    provider: Rc<silvestris::file_panel::StdFsProvider>,
    open_state: Rc<RefCell<silvestris::file_panel::PanelState>>,
}

impl Modals {
    pub(super) fn new(open_content_panel: silvestris::file_panel::PanelState) -> Self {
        Self {
            confirmation: None,
            provider: Rc::new(silvestris::file_panel::StdFsProvider::new()),
            open_state: Rc::new(RefCell::new(open_content_panel)),
        }
    }

    pub(super) fn has_confirmation(&self) -> bool {
        self.confirmation.is_some()
    }

    /// The provider and store for one Open Content invocation. The framework
    /// owns the panel after `run_modal`; the store writes changes back here.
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

impl LotusWindow {
    pub(super) fn has_confirmation(&self) -> bool {
        self.modals.has_confirmation()
    }

    /// The confirmation sheet, when one is pending. Escape reaching this
    /// handler cancels without dispatching the action.
    pub(super) fn render_confirmation(
        &self,
        cx: &Context<Self>,
    ) -> Option<silvestris::controls::ConfirmationSheet> {
        use silvestris::controls::ConfirmationSheet;

        let pending = self.modals.confirmation.as_ref()?;
        let summary = pending.target.resolve(&self.sessions);
        let name = summary
            .map(|summary| crate::session_tree::session_label(&summary.info))
            .unwrap_or_else(|| pending.target.id.clone());
        let (title, message, action) = match &pending.command {
            ConfirmationAction::Session(SessionCommand::Reset) => (
                format!("Reset {name}?"),
                "The current guest restarts.",
                "Reset",
            ),
            ConfirmationAction::Session(SessionCommand::Stop)
                if summary.is_some_and(|summary| {
                    matches!(
                        summary.info.kind,
                        lotus_session::supervisor::SessionKind::Primary { .. }
                    )
                }) =>
            {
                (
                    format!("Stop {name}?"),
                    "The session closes and its card is kept.",
                    "Stop",
                )
            }
            ConfirmationAction::Session(SessionCommand::Stop) => (
                format!("Stop {name}?"),
                "The session closes and its temporary card is discarded.",
                "Stop",
            ),
            ConfirmationAction::Debug { label, warning, .. } => {
                (format!("{label} on {name}?"), *warning, *label)
            }
            _ => return None,
        };
        let owner = cx.weak_entity();
        Some(ConfirmationSheet::new(
            title,
            message,
            action,
            pending.focus.clone(),
            move |accepted, window, cx| {
                let _ = owner.update(cx, |view, cx| {
                    let Some(pending) = view.modals.confirmation.take() else {
                        return;
                    };
                    view.shared_sources.update(cx, |_, cx| cx.notify());
                    if let Some(focus) = pending.previous_focus {
                        window.focus(&focus, cx);
                    } else {
                        window.blur(cx);
                    }
                    if accepted && view.control && pending.target.resolve(&view.sessions).is_some()
                    {
                        match pending.command {
                            ConfirmationAction::Session(SessionCommand::Stop) => view
                                .send(crate::desktop_controller::Command::Stop(pending.target.id)),
                            ConfirmationAction::Session(SessionCommand::Reset) => view
                                .send(crate::desktop_controller::Command::Reset(pending.target.id)),
                            ConfirmationAction::Debug { panel, command, .. } => {
                                view.debug_command(&Some(pending.target), panel, *command);
                            }
                            _ => {}
                        }
                    }
                    cx.notify();
                });
            },
        ))
    }
}
