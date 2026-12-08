//! One command model for the toolbar, menus, chords, palette and overflow.
//!
//! `descriptors` assembles what each command is (stable id, label, shortcut,
//! disabled reason); `scope` resolves which session, card or panel a command
//! applies to; `dispatch` is the single handler set every surface invokes.
//! Session IDs include creation and epoch, so an old menu cannot retarget its
//! actions at a replaced session.
mod command_inputs;
mod descriptors;
mod dispatch;
mod routing;
mod scope;
#[cfg(test)]
mod tests;

pub(crate) use descriptors::{command_menus, GlobalCommand, SessionCommand};
#[cfg(test)]
pub(crate) use dispatch::command_inputs;
pub(crate) use dispatch::{
    clear_popup_commands, dispatch_inspector_command, invoke_global, invoke_session,
    open_inspector_utilities_at, open_new_session_menu, open_popup_at, popup_action,
    sync_shared_commands,
};
#[cfg(test)]
pub(crate) use scope::toggle_tile_inspector;
pub(crate) use scope::{
    apply_inspector_intent, apply_workspace_intent, assign_controller, card_is_mounted,
    debug_command, focused_screens, focused_summary, input_routing, inspection_target,
    open_settings, pane_state, preference, presence_line, presented_summary, reveal_inspector,
    run_clipboard_command, selected_summary, session_command_id, set_focused_screens, set_pane,
    set_preference, show_panel, split, toggle_pane,
};
pub(super) use scope::{preferences_error, render_preferences_error};

use gpui::{AppContext as _, Context, Entity, Window};
use silvestris::command::CommandRegistry;
use silvestris::core::command::CommandDescriptor;
use silvestris::core::command::MenuModel;
use silvestris::menu::PopupMenu;

use super::SessionTarget;
use crate::lotus_window::LotusWindow;

/// Key context of the main window's command scope. Silvestris adds its own
/// text-editing exclusion to this context (silvestris commands.md).
pub(super) const COMMAND_CONTEXT: &str = crate::keymap::MAIN;

pub(super) struct SharedCommands {
    pub registry: Entity<CommandRegistry>,
    pub menu: Entity<PopupMenu>,
    pub(super) target: Option<SessionTarget>,
    pub(super) session_ids: Vec<silvestris::core::command::CommandId>,
    /// Commands whose handlers capture the model at the time a popup opens.
    pub(super) popup_ids: Vec<silvestris::core::command::CommandId>,
    /// Where the Actions menu last opened; Load reopens the menu there.
    pub(super) anchor: gpui::Point<gpui::Pixels>,
    pub(super) native_menu_state: Vec<CommandDescriptor>,
}

impl SharedCommands {
    pub fn new(window: &mut Window, cx: &mut Context<'_, LotusWindow>, shared_host: bool) -> Self {
        let registry = cx.new(|_| CommandRegistry::default());
        for command in GlobalCommand::ALL {
            let owner = cx.weak_entity();
            registry.update(cx, |registry, cx| {
                let mut descriptor =
                    CommandDescriptor::action(command.id(), command.id()).enabled(false);
                if let Some(shortcut) = command.shortcut() {
                    descriptor = descriptor.shortcut(shortcut);
                }
                registry
                    .register(
                        descriptor,
                        move |_, window, cx| {
                            let _ = owner
                                .update(cx, |view, cx| invoke_global(view, command, window, cx));
                        },
                        cx,
                    )
                    .expect("unique global UI command")
            });
        }
        for command in [SessionCommand::Run, SessionCommand::Step] {
            let owner = cx.weak_entity();
            let label = match command {
                SessionCommand::Run => "Run",
                _ => "Step",
            };
            registry.update(cx, |registry, cx| {
                registry
                    .register(
                        CommandDescriptor::action(command.focused_id().as_str(), label)
                            .enabled(false)
                            .shortcut(match command {
                                SessionCommand::Run => "space",
                                _ => ".",
                            }),
                        move |_, window, cx| {
                            drop(owner.update(cx, |view, cx| {
                                if let Some(target) = view.workspace.read(cx).focused_target() {
                                    invoke_session(view, command, Some(&target), window, cx);
                                }
                            }));
                        },
                        cx,
                    )
                    .expect("unique focused session command")
            });
        }
        // This registry is the application registry: WindowFrame resolves
        // InvokeCommand through it, the mounted CommandScope owns the context,
        // and View edits the same descriptors as the keyboard chords.
        silvestris::command::set_application_registry(registry.clone(), cx);
        silvestris::scale_commands::install(&registry, cx);
        crate::keymap::install(&registry, cx, shared_host).expect("keymap installs");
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
            native_menu_state: Vec::new(),
        }
    }
}
