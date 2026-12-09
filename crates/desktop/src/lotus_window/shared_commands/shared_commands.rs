//! The shared command registry and popup menu of the main window: one
//! application registry every surface (toolbar, menus, chords, palette)
//! invokes through, plus the state handlers capture when a popup opens.

use gpui::Entity;
use silvestris::command::CommandRegistry;
use silvestris::core::command::CommandDescriptor;
use silvestris::menu::PopupMenu;

use crate::inspection::SessionTarget;

pub(in crate::lotus_window) struct SharedCommands {
    pub registry: Entity<CommandRegistry>,
    pub menu: Entity<PopupMenu>,
    pub(super) target: Option<SessionTarget>,
    pub(super) session_ids: Vec<silvestris::core::command::CommandId>,
    /// Commands whose handlers capture the model at the time a popup opens.
    pub(super) popup_ids: Vec<silvestris::core::command::CommandId>,
    /// Where the Actions menu last opened; Load reopens the menu there.
    pub(super) anchor: gpui::Point<gpui::Pixels>,
    pub(super) native_menu_state: Vec<CommandDescriptor>,
}

impl SharedCommands {
    /// Assemble the owner from the registry and menu the root created.
    pub(in crate::lotus_window) fn new(
        registry: Entity<CommandRegistry>,
        menu: Entity<PopupMenu>,
    ) -> Self {
        Self {
            registry,
            menu,
            target: None,
            session_ids: Vec::new(),
            popup_ids: Vec::new(),
            anchor: gpui::Point::default(),
            native_menu_state: Vec::new(),
        }
    }
}
