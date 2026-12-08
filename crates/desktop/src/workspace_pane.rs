//! The workspace pane: mounted tiled workspace, consoles and guest
//! input. Child modules only; the entity lives in `workspace_pane.rs`.

mod console;
mod console_policy;
mod console_view;
mod gestures;
mod guest_input;
mod publish;
mod routing;
mod sync;
mod targeting;
mod workspace_intent;
mod workspace_pane;

#[cfg(test)]
pub(crate) use console_policy::split_plan;
#[cfg(test)]
pub(crate) use console_policy::SplitPlan;
#[cfg(test)]
pub(crate) use gestures::view_id;
pub(crate) use gestures::{
    allocate_view_id, begin_console_gesture, console_drag, drop_console_on_sidebar,
    finish_console_gesture,
};
#[cfg(test)]
pub(crate) use guest_input::{guest_key, GuestKeyEdge};
pub(crate) use publish::{publish_render_observations, publish_visible_sessions};
#[cfg(test)]
pub(crate) use routing::touch_at;
pub(crate) use routing::{focused_screens, release_input, set_focused_screens};
#[cfg(test)]
pub(crate) use sync::pairing;
pub(crate) use sync::{prepare_console_views, sync_consoles};
pub(crate) use workspace_intent::WorkspaceIntent;
#[cfg(test)]
pub(crate) use workspace_pane::TileView;
pub(crate) use workspace_pane::{WorkspaceInput, WorkspacePane, Zoom};
