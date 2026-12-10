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

pub(in crate::lotus_window) use command_inputs::gather as command_inputs;
pub(in crate::lotus_window) use command_inputs::CommandInputs;
pub(crate) use descriptors::{command_menus, GlobalCommand, SessionCommand};
pub(crate) use dispatch::{global_action, request_quit, session_action, split_operation};
pub(in crate::lotus_window) use intents::inspection_target;
pub(crate) use intents::{
    apply_inspector_intent, assign_controller, debug_confirmation_text, focused_screens,
    focused_summary, open_confirmation, open_settings, pane_state, parse_debug_json,
    presented_summary, selected_summary, send, set_focused_screens, split, ConfirmationAction,
    PreferenceSnapshot,
};
pub(super) use intents::{preferences_error, render_preferences_error};
pub(crate) use routing::RootAction;
pub(in crate::lotus_window) use shared_commands::CommandInvoker;
pub(super) use shared_commands::SharedCommands;

/// Key context of the main window's command scope. Silvestris adds its own
/// text-editing exclusion to this context (silvestris commands.md).
pub(super) const COMMAND_CONTEXT: &str = crate::keymap::MAIN;
