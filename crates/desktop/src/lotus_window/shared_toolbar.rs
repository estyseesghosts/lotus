//! The window-wide toolbar model. Command identity, shortcuts and target
//! validation stay in `SharedCommands`; this module only declares presentation
//! and overflow priority for Silvestris's measured `Toolbar`.
use gpui::Entity;
use silvestris::command::CommandRegistry;
use silvestris::core::command::{CommandId, MenuEntry, MenuModel};
use silvestris::icons::TemplateImage;
use silvestris::toolbar::{Toolbar, ToolbarItem};

use super::shared_commands::{GlobalCommand, SessionCommand};
use super::*;

/// Navigation and settings stay directly reachable at the 720 px minimum.
const ESSENTIAL: u8 = 5;
/// Session commands may overflow before navigation at narrow widths.
const SESSION: u8 = 20;
/// Commands that overflow first.
const SECONDARY: u8 = 100;

/// Build the standard toolbar for one main window.
pub(super) fn toolbar(view: &LotusWindow) -> Toolbar {
    let registry: Entity<CommandRegistry> = view.shared_commands.registry.clone();
    let global = |command: GlobalCommand| CommandId::from(command.id());
    let command = |id: &'static str, label: &'static str, target: CommandId| {
        ToolbarItem::command(id, label, target).priority(ESSENTIAL)
    };
    let actions = MenuModel {
        label: "Actions".into(),
        entries: view
            .command_menus()
            .into_iter()
            .map(|menu| MenuEntry::Submenu {
                label: menu.label,
                entries: menu.entries,
            })
            .collect(),
    };
    let items = vec![
        command("shared-sidebar", "Sidebar", global(GlobalCommand::Sidebar))
            .glyph(TemplateImage::Sidebar),
        command(
            "shared-run",
            "Run",
            view.session_command_id(SessionCommand::Run),
        ),
        command(
            "shared-step",
            "Step",
            view.session_command_id(SessionCommand::Step),
        )
        .priority(SESSION),
        command("shared-open", "Open", global(GlobalCommand::Open)),
        ToolbarItem::pop_down("shared-actions", "Actions", actions)
            .priority(ESSENTIAL)
            .glyph(TemplateImage::Action),
        command(
            "shared-inspector",
            "Inspector",
            global(GlobalCommand::Inspector),
        )
        .glyph(TemplateImage::Inspector),
        command(
            "shared-settings",
            "Settings",
            global(GlobalCommand::Settings),
        ),
        command("shared-zoom", "Zoom", global(GlobalCommand::ZoomNext)).priority(SECONDARY),
        command(
            "shared-screens",
            "Screens",
            global(GlobalCommand::ScreensNext),
        )
        .priority(SECONDARY),
    ];
    Toolbar::new("lotus-toolbar", "Lotus toolbar", registry, items).customizable(false)
}
