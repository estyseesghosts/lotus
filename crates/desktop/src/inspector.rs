//! Inspector panels: one entity per view, all reading one `PanelInput`.
//!
//! Shared state (the per-target pages and the retained reply) stays with
//! `InspectorPane`; a panel here only formats what it is given and asks the
//! outside world through [`InspectorIntent`].
//!
//! The panel modules are extracted first (H1 step 2); `inspector.rs` itself
//! (the pane, H1 step 3) holds the heading, the view rail and the body switch.

mod breakpoints_form;
mod breakpoints_panel;
mod builds_panel;
mod command_palette;
mod cpu_panel;
mod event_timeline;
mod gdb_panel;
mod gpu_capture;
mod inspector_intent;
mod inspector_pane;
mod kernel_panel;
mod kernel_view;
mod memory_panel;
mod memory_search;
mod panel_input;
mod snapshots_panel;

pub(crate) use breakpoints_panel::{BreakpointLocation, Input};
pub(crate) use command_palette::field;
pub(crate) use inspector_intent::InspectorIntent;
pub(crate) use inspector_pane::{InspectorInput, InspectorPane, InspectorPaneIntent};
#[cfg(test)]
pub(crate) use panel_input::PanelInput;
