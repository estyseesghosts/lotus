//! One command model for the toolbar, menus, chords, palette and overflow.
//!
//! `descriptors` assembles what each command is (stable id, label, shortcut,
//! disabled reason); `scope` resolves which session, card or panel a command
//! applies to; `dispatch` is the single handler set every surface invokes.
//! Session IDs include creation and epoch, so an old menu cannot retarget its
//! actions at a replaced session.
mod descriptors;
mod dispatch;
mod scope;
#[cfg(test)]
mod tests;

pub(in crate::lotus_window) use descriptors::{GlobalCommand, SessionCommand};

use gpui::{AppContext as _, Context, Entity, Window};
use silvestris::command::CommandRegistry;
use silvestris::controls::ConfirmationFocus;
use silvestris::core::command::CommandDescriptor;
use silvestris::core::command::MenuModel;
use silvestris::menu::PopupMenu;

use super::{Panel, SessionTarget};
use crate::lotus_window::LotusWindow;

/// Key context of the main window's command scope. Silvestris adds its own
/// text-editing exclusion to this context (silvestris commands.md).
pub(super) const COMMAND_CONTEXT: &str = "LotusCommands";

pub(super) struct SharedCommands {
    pub registry: Entity<CommandRegistry>,
    pub menu: Entity<PopupMenu>,
    pub(super) target: Option<SessionTarget>,
    pub(super) session_ids: Vec<silvestris::core::command::CommandId>,
    /// Commands whose handlers capture the model at the time a popup opens.
    pub(super) popup_ids: Vec<silvestris::core::command::CommandId>,
    /// Where the Actions menu last opened; Load reopens the menu there.
    pub(super) anchor: gpui::Point<gpui::Pixels>,
    pub(super) bound: bool,
    pub(super) native_menu_state: Vec<CommandDescriptor>,
    pub(super) confirmation: Option<PendingConfirmation>,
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

pub(super) struct PendingConfirmation {
    pub(super) command: ConfirmationAction,
    pub(super) target: SessionTarget,
    pub(super) focus: ConfirmationFocus,
    pub(super) previous_focus: Option<gpui::FocusHandle>,
}

impl SharedCommands {
    pub fn new(window: &mut Window, cx: &mut Context<LotusWindow>) -> Self {
        let registry = cx.new(|_| CommandRegistry::default());
        for command in GlobalCommand::ALL {
            let owner = cx.weak_entity();
            registry.update(cx, |registry, cx| {
                registry
                    .register(
                        CommandDescriptor::action(command.id(), command.id()).enabled(false),
                        move |_, window, cx| {
                            let _ = owner
                                .update(cx, |view, cx| view.invoke_global(command, window, cx));
                        },
                        cx,
                    )
                    .expect("unique global UI command")
            });
        }
        // This registry is the application registry: WindowFrame resolves
        // InvokeCommand through it, the mounted CommandScope owns the context,
        // and View edits the same descriptors as the keyboard chords.
        silvestris::command::set_application_registry(registry.clone(), cx);
        silvestris::scale_commands::install(&registry, cx);
        if let Err(error) = silvestris::scale_commands::bind_keys(COMMAND_CONTEXT, cx) {
            tracing::warn!("scaling shortcuts not installed: {error}");
        }
        let menu = cx.new(|cx| {
            PopupMenu::new(
                MenuModel {
                    label: "Actions".into(),
                    entries: Vec::new(),
                },
                registry.clone(),
                window,
                cx,
            )
        });
        // Menu state invalidation must repaint its mounted deferred overlay.
        cx.observe(&menu, |_, _, cx| cx.notify()).detach();
        Self {
            registry,
            menu,
            target: None,
            session_ids: Vec::new(),
            popup_ids: Vec::new(),
            anchor: gpui::Point::default(),
            bound: false,
            native_menu_state: Vec::new(),
            confirmation: None,
        }
    }

    pub(in crate::lotus_window) fn has_confirmation(&self) -> bool {
        self.confirmation.is_some()
    }
}
