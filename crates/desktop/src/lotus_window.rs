//! The LOTUS window.
//!
//! Layout, left to right: the session sidebar (or its chip rail), the centre
//! column (toolbar, screens, gauges), inspector and rail. The Silvestris shell
//! adds overlay/pin presentation and a width-dependent rail in single/split
//! views. Panes resize from dividers and snap to their rail; widths and open
//! state persist in [`crate::preferences`]. Pane widths, toolbar density and
//! gauge mode come from [`crate::layout`] for the space actually available.
//! The window only renders snapshots and sends commands; see
//! [`crate::desktop_controller`].

#[cfg(test)]
use std::time::Duration;

use gpui::{div, px, AnyElement, Context, SharedString, Window};
#[cfg(test)]
use lotus_session::supervisor::SessionKind;
use lotus_session::supervisor::SessionSummary;
#[cfg(test)]
use lotus_session::workspace::Operation;
#[cfg(test)]
use serde_json::Value;

use crate::gauges;
use crate::icons::Icon;
#[cfg(test)]
use crate::inspection::InspectionSnapshot;
use crate::inspection::SessionTarget;
use crate::layout::{Pane, PaneState, Plan};
use crate::session_tree;
use crate::theme;
#[cfg(test)]
use crate::workspace_pane::pairing;
#[cfg(test)]
use crate::workspace_pane::{guest_key, GuestKeyEdge, TileView};
#[cfg(test)]
use lotus_protocol::debug::DebugCommand as D;

#[cfg(test)]
mod breakpoint_tests;
#[cfg(test)]
mod file_panel_acceptance;
mod host_view;
mod lotus_window;
mod open_content;
#[cfg(test)]
mod palette_tests;
pub(crate) mod preview;
mod selection;
mod shared_helpers;
mod shell_layout;
mod status_model;
#[cfg(test)]
pub(crate) use preview::{
    control_of, debug_request_of, error_text, focus_console, focus_single_workspace,
    gpu_form_first_handle, gpu_form_first_text, gpu_form_last_handle, gpu_form_last_text,
    held_keys_of, panel_input_of, preferences_of, push_inspector_of, registry_of, seed_live_two,
    seed_one_session, seed_two_sessions_view, sessions_of, set_control, set_controller,
    set_host_assets, set_host_control, set_host_sessions, show_panel_of, test_preview,
    test_preview_detached, touch_at, workspace_of,
};
pub(crate) mod shared_commands;
mod shared_navigation;
mod shared_shell;
mod shared_toolbar;

pub use lotus_window::LotusWindow;

pub(crate) use shared_helpers::{
    fit_scale, gauge_edge, hex_string, icon_button, mcp_line, screen_frame, screens_name,
    state_colour, state_dot, state_name, Metrics, ScreenLayout, Tone,
};
pub(super) use shared_helpers::{section_label, tile_message};
pub(crate) use shared_shell::small_button_helper;
pub(crate) use shared_shell::{
    set_ui_theme, set_window_control_side, ui_theme, window_control_side,
};
pub(crate) use status_model::status_value;

/// Small text tooltip; GPUI tooltips are views.
pub(crate) use silvestris::controls::tooltip::attach as with_tooltip;
