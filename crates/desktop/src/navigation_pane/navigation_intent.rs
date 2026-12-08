//! What the navigation pane asks of its window. Selection changes and
//! row actions keep their captured targets; the window executes them.

use gpui::Pixels;
use gpui::Point;
use lotus_session::workspace::Operation;
use silvestris::tiling::TileDrag;

use super::navigation_pane::RowAction;
use crate::inspection::SessionTarget;
use crate::lotus_window::shared_commands::SessionCommand;

/// One request from the navigation pane to its window.
#[derive(Clone)]
pub(crate) enum NavigationIntent {
    /// The sidebar selection moved to this session id.
    Select(String),
    /// Run a session command against the row's captured target.
    RowCommand {
        target: SessionTarget,
        command: SessionCommand,
    },
    /// Open Settings on this target.
    OpenSettings(crate::settings_window::Target),
    /// Start a primary session on this card.
    StartCard(String),
    /// Fork a secondary from the row's captured primary.
    Fork {
        expected: SessionTarget,
        card: String,
        asset: Option<String>,
    },
    /// Tile the row's captured session beside the current view.
    Tile {
        expected: SessionTarget,
        revision: u64,
        operation: Operation,
    },
    /// A sidebar row drag began.
    BeginRowGesture,
    /// A sidebar row drag ended without a drop commit.
    FinishRowGesture,
    /// Sidebar drop-target hover changed.
    SidebarHover(bool),
    /// A placed tile was dropped back on the sidebar.
    ReturnTileToSidebar(TileDrag),
    /// Open the row action menu at this window point.
    OpenRowMenu {
        id: String,
        actions: Vec<RowAction>,
        position: Point<Pixels>,
    },
}
