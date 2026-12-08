//! The one Settings window (lotus#53): a separate, resizable, non-modal GPUI window over the
//! settings registry (`lotus-settings`, lotus#50) and the layered stores (lotus#51).
//!
//! - One per process. [`open`] focuses the existing window and switches its target; the
//!   gear, Ctrl+, and the card actions in the sidebar all call it.
//! - Targets are the saved global defaults and one card's saved overrides ([`Target`]). A
//!   card is edited whether or not its primary runs. Live secondary sessions expose
//!   temporary Controls settings.
//! - Rows come from the registry for the target's scope. Worker and input settings are read
//!   and written through `Supervisor::settings` and `Supervisor::set_setting`; desktop
//!   preferences through the `DesktopPreferences` entity. Host settings are shown read-only
//!   (they live in the host JSON).
//! - Editing here never sends input to a guest: the window has its own focus, and the main
//!   window only maps keys while its screens are focused.
//!
//! The window type and its state live in [`settings_window`]; the panes are the child
//! modules below, each the sole mutator of its own state.

mod appearance;
mod assets;
mod bindings;
mod catalog;
mod controllers;
mod editors;
mod scope;
mod settings_window;
mod shared;

pub(crate) use settings_window::{
    flush_pending, open, McpStatusText, RootInputs, RootStatus, SettingsEvent, SettingsWindow,
    Target,
};
pub(crate) use shared::{close, register_close_command, update_open_status};

use gpui::Window;
use gpui::{ClickEvent, Context, SharedString};
use lotus_settings::{Descriptor, Group, Kind, Owner, Registry};
use serde_json::Value;
use settings_window::{choice_text, choices, display, reset_label, stepper, Opened};
