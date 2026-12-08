//! One command model for the toolbar, menus, chords, palette and overflow.
//!
//! `descriptors` assembles what each command is (stable id, label, shortcut,
//! disabled reason); `intents` applies workspace and inspector intents and
//! resolves the session, card or panel they act on; `dispatch` is the single
//! handler set every surface invokes. Session IDs include creation and
//! epoch, so an old menu cannot retarget its actions at a replaced session.
mod command_inputs;
mod descriptors;
mod dispatch;
mod intents;
mod routing;
mod shared_commands;
#[cfg(test)]
mod tests;

pub(crate) use descriptors::{command_menus, session_command_id, GlobalCommand, SessionCommand};
#[cfg(test)]
pub(crate) use dispatch::command_inputs;
#[cfg(test)]
pub(crate) use dispatch::invoke_global;
pub(crate) use dispatch::{
    clear_popup_commands, dispatch_inspector_command, invoke_session, open_inspector_utilities_at,
    open_new_session_menu, open_popup_at, popup_action, sync_shared_commands,
};
#[cfg(test)]
pub(crate) use intents::toggle_tile_inspector;
pub(crate) use intents::{
    apply_inspector_intent, apply_workspace_intent, assign_controller, card_is_mounted,
    debug_command, focused_screens, focused_summary, inspection_target, open_settings, pane_state,
    presented_summary, reveal_inspector, run_clipboard_command, selected_summary,
    set_focused_screens, set_pane, show_panel, split, toggle_pane, PreferenceSnapshot,
};
pub(super) use intents::{preferences_error, render_preferences_error};
pub(super) use shared_commands::SharedCommands;

/// Key context of the main window's command scope. Silvestris adds its own
/// text-editing exclusion to this context (silvestris commands.md).
pub(super) const COMMAND_CONTEXT: &str = crate::keymap::MAIN;
