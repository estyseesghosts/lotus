//! Inspector panels: one entity per view, all reading one `PanelInput`.
//!
//! Shared state (the per-target pages and the retained reply) stays with
//! `InspectorPane`; a panel here only formats what it is given and asks the
//! outside world through [`InspectorIntent`].
//!
//! The panel modules are extracted first (H1 step 2); `inspector.rs` itself
//! (the pane, H1 step 3) holds the heading, the view rail and the body switch.

mod breakpoints_panel;
mod builds_panel;
mod command_palette;
mod cpu_panel;
mod event_timeline;
mod gdb_panel;
mod gpu_capture;
mod inspector_intent;
mod kernel_panel;
mod memory_panel;
mod memory_search;
mod panel_input;
mod snapshots_panel;

pub(crate) use breakpoints_panel::{BreakpointLocation, BreakpointsPanel, Input};
pub(crate) use builds_panel::BuildsPanel;
pub(crate) use command_palette::{field, CommandPalette};
pub(crate) use cpu_panel::{register_index, CpuForm, CpuPanel};
pub(crate) use event_timeline::EventTimelinePanel;
pub(crate) use gdb_panel::GdbPanel;
pub(crate) use gpu_capture::GpuPanel;
pub(crate) use inspector_intent::InspectorIntent;
pub(crate) use kernel_panel::KernelPanel;
pub(crate) use memory_panel::MemoryPanel;
pub(crate) use panel_input::{ControlState, PanelInput};
pub(crate) use snapshots_panel::SnapshotsPanel;
