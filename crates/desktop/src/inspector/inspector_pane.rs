//! The inspector pane: shared state and child panels above, rendering
//! in [`render`].

mod inspector_pane;
mod push;
mod render;
mod render_draws;

pub(crate) use inspector_pane::{InspectorInput, InspectorPane, InspectorPaneIntent};
