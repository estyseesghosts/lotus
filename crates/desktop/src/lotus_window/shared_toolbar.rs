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

/// Silvestris keeps the *higher* priority visible longest. Navigation and
/// settings stay directly reachable at the 720 px minimum.
const ESSENTIAL: u8 = 255;
/// Session commands may overflow before navigation at narrow widths.
const SESSION: u8 = 128;
/// Commands that overflow first.
const SECONDARY: u8 = 64;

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

#[cfg(all(test, feature = "silvestris-ui"))]
mod tests {
    use super::*;
    use gpui::{size, VisualTestContext};

    const DIRECT: [&str; 7] = [
        "shared-sidebar",
        "shared-run",
        "shared-step",
        "shared-open",
        "shared-actions",
        "shared-inspector",
        "shared-settings",
    ];
    const ALL: [&str; 9] = [
        "shared-sidebar",
        "shared-run",
        "shared-step",
        "shared-open",
        "shared-actions",
        "shared-inspector",
        "shared-settings",
        "shared-zoom",
        "shared-screens",
    ];

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
    }

    /// Icon/theme matrix for the actual Lotus toolbar. The framework owns the
    /// 19 px template glyph and the explicit label of each command item; this
    /// test proves the items mount in all four themes, that a disabled command
    /// stays inert, and that the toggle's checked state is live.
    #[test]
    fn toolbar_artwork_matrix_covers_all_themes_and_states() {
        for theme in silvestris::ThemeId::ALL {
            let mut app = gpui::TestAppContext::single();
            app.update(|cx| cx.set_reduce_motion(true));
            app.update(|cx| {
                silvestris::test_support::initialize(
                    silvestris::ThemePreference::explicit(theme),
                    cx,
                )
            });
            let (view, cx) = app.add_window_view(LotusWindow::test_preview);
            cx.simulate_resize(size(px(1280.), px(880.)));
            draw(cx);

            // Normal state: every command item, with its framework-owned glyph
            // and external label, is mounted in each theme family.
            for control in ALL {
                assert!(
                    cx.debug_bounds(control).is_some(),
                    "{theme:?}: missing toolbar item {control}"
                );
            }

            let (registry, open, sidebar) = cx.update(|_, cx| {
                let view = view.read(cx);
                (
                    view.shared_commands.registry.clone(),
                    GlobalCommand::Open.id().into(),
                    GlobalCommand::Sidebar.id().into(),
                )
            });
            cx.update(|_, cx| {
                let descriptors = registry.read(cx);
                // No controller in this fixture: Open is disabled, Sidebar is
                // a checked toggle. These drive the framework's state ink.
                assert!(!descriptors.descriptors().get(&open).unwrap().enabled);
                assert!(descriptors.descriptors().get(&sidebar).unwrap().checked);
            });
            let open_button = cx.debug_bounds("shared-open").expect("Open button");
            cx.simulate_click(open_button.center(), gpui::Modifiers::default());
            draw(cx);
            cx.update(|_, cx| {
                assert_eq!(
                    view.read(cx).menu,
                    Menu::Closed,
                    "{theme:?}: disabled Open changed application state"
                );
            });

            let sidebar_button = cx.debug_bounds("shared-sidebar").expect("Sidebar toggle");
            cx.simulate_click(sidebar_button.center(), gpui::Modifiers::default());
            draw(cx);
            cx.update(|_, cx| {
                assert!(
                    !registry
                        .read(cx)
                        .descriptors()
                        .get(&sidebar)
                        .unwrap()
                        .checked,
                    "{theme:?}: toggle did not change checked state"
                );
            });
        }
    }

    /// The essential commands stay direct down to the supported minimum; the
    /// low-priority Screens command is the first to use measured overflow. An
    /// overflow activation must reach the same registry handler as the button.
    #[test]
    fn toolbar_keeps_direct_commands_and_activates_overflow_through_registry() {
        for theme in silvestris::ThemeId::ALL {
            let mut app = gpui::TestAppContext::single();
            app.update(|cx| cx.set_reduce_motion(true));
            app.update(|cx| {
                silvestris::test_support::initialize(
                    silvestris::ThemePreference::explicit(theme),
                    cx,
                )
            });
            let (view, cx) = app.add_window_view(LotusWindow::test_preview);

            // Every command is directly mounted on the wide layout.
            cx.simulate_resize(size(px(1280.), px(880.)));
            draw(cx);
            for control in ALL {
                assert!(
                    cx.debug_bounds(control).is_some(),
                    "{theme:?}: {control} missing at 1280"
                );
            }
            assert!(cx.debug_bounds("toolbar-overflow").is_none());

            // Shrink until the framework measures an overflow. Aqua spills at
            // 720 px, Geist (wider labels) at 640 px; both stay usable.
            let mut width = 720.;
            loop {
                cx.simulate_resize(size(px(width), px(880.)));
                draw(cx);
                if cx.debug_bounds("toolbar-overflow").is_some() {
                    break;
                }
                width -= 40.;
                assert!(width >= 480., "{theme:?}: no overflow at a usable width");
            }
            for control in DIRECT {
                assert!(
                    cx.debug_bounds(control).is_some(),
                    "{theme:?}: essential {control} overflowed at {width}"
                );
            }
            assert!(
                cx.debug_bounds("shared-screens").is_none(),
                "{theme:?}: Screens must be the item that overflowed"
            );

            // The overflow menu carries a registry Command entry. Activate it
            // and prove it reached ScreensNext (layout -> other()) rather than
            // a toolbar-local callback.
            let screens: CommandId = GlobalCommand::ScreensNext.id().into();
            cx.update(|_, cx| {
                let registry = view.read(cx).shared_commands.registry.clone();
                let descriptor = registry.read(cx).descriptors().get(&screens).cloned();
                assert!(
                    descriptor.is_some_and(|d| d.enabled),
                    "{theme:?}: Screens descriptor missing or disabled"
                );
            });
            let before = cx.update(|_, cx| view.read(cx).layout);
            let overflow = cx
                .debug_bounds("toolbar-overflow")
                .expect("overflow control")
                .center();
            cx.simulate_click(overflow, gpui::Modifiers::default());
            draw(cx);
            assert!(
                cx.debug_bounds("menu-panel-0").is_some(),
                "{theme:?}: overflow menu did not open"
            );
            let entry = cx
                .debug_bounds("menu-item-0-0")
                .expect("Screens overflow entry");
            cx.simulate_click(entry.center(), gpui::Modifiers::default());
            draw(cx);
            let after = cx.update(|_, cx| view.read(cx).layout);
            assert_eq!(
                after,
                before.other(),
                "{theme:?}: overflow activation did not reach the registry handler"
            );
        }
    }

    /// A focused toolbar control owns the keyboard: reserved guest keys must
    /// not be delivered to the emulator input while it holds focus.
    #[test]
    fn focused_toolbar_control_does_not_deliver_guest_keys() {
        let mut app = gpui::TestAppContext::single();
        app.update(|cx| cx.set_reduce_motion(true));
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(LotusWindow::test_preview);
        cx.simulate_resize(size(px(1280.), px(880.)));
        draw(cx);
        let press = |cx: &mut VisualTestContext| {
            cx.simulate_event(gpui::KeyDownEvent {
                keystroke: gpui::Keystroke::parse("z").expect("z keystroke"),
                is_held: false,
                prefer_character_input: false,
            });
            draw(cx);
        };

        // With the window's own focus handle, a game key reaches guest input.
        press(cx);
        cx.update(|_, cx| assert!(view.read(cx).keys.contains("z")));
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("z").expect("z keystroke"),
        });
        draw(cx);

        // Tab moves focus onto a toolbar control; the same key is then owned by
        // that control and must not become a guest key.
        cx.simulate_keystrokes("tab");
        draw(cx);
        press(cx);
        cx.update(|_, cx| {
            assert!(
                view.read(cx).keys.is_empty(),
                "focused toolbar control delivered a reserved guest key"
            );
        });
    }
}
