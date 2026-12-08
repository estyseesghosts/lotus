//! The sidebar navigation pane: source list, rows and row actions.
//! Child modules only; the entity lives in `navigation_pane.rs`.

mod navigation_intent;
mod navigation_pane;
mod source_context;

pub(crate) use navigation_intent::NavigationIntent;
#[cfg(test)]
pub(crate) use navigation_pane::StatusArtwork;
pub(crate) use navigation_pane::{NavigationInput, NavigationPane, RowAction, SourceAction};
