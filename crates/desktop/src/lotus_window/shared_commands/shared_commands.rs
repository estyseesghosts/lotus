//! The shared command registry and popup menu of the main window: one
//! application registry every surface (toolbar, menus, chords, palette)
//! invokes through, plus the state handlers capture when a popup opens.

use gpui::{AppContext as _, Context, Entity, Window};
use silvestris::command::CommandRegistry;
use silvestris::core::command::{CommandDescriptor, MenuModel};
use silvestris::menu::PopupMenu;

use super::descriptors::{GlobalCommand, SessionCommand};
use super::dispatch::{invoke_global, invoke_session};
use crate::inspection::SessionTarget;
use crate::lotus_window::LotusWindow;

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
    pub(crate) fn new(
        window: &mut Window,
        cx: &mut Context<'_, LotusWindow>,
        shared_host: bool,
    ) -> Self {
        let registry = cx.new(|_| CommandRegistry::default());
        for command in GlobalCommand::ALL {
            let owner = cx.weak_entity();
            registry.update(cx, |registry, cx| {
                let mut descriptor =
                    CommandDescriptor::action(command.id(), command.id()).enabled(false);
                if let Some(shortcut) = command.shortcut() {
                    descriptor = descriptor.shortcut(shortcut);
                }
                registry
                    .register(
                        descriptor,
                        move |_, window, cx| {
                            owner
                                .update(cx, |view, cx| invoke_global(view, command, window, cx))
                                .ok();
                        },
                        cx,
                    )
                    .expect("each global UI command is registered once")
            });
        }
        for command in [SessionCommand::Run, SessionCommand::Step] {
            let owner = cx.weak_entity();
            let label = match command {
                SessionCommand::Run => "Run",
                _ => "Step",
            };
            registry.update(cx, |registry, cx| {
                registry
                    .register(
                        CommandDescriptor::action(command.focused_id().as_str(), label)
                            .enabled(false)
                            .shortcut(match command {
                                SessionCommand::Run => "space",
                                _ => ".",
                            }),
                        move |_, window, cx| {
                            drop(owner.update(cx, |view, cx| {
                                if let Some(target) = view.workspace.read(cx).focused_target() {
                                    invoke_session(view, command, Some(&target), window, cx);
                                }
                            }));
                        },
                        cx,
                    )
                    .expect("unique focused session command")
            });
        }
        // This registry is the application registry: WindowFrame resolves
        // InvokeCommand through it, the mounted CommandScope owns the context,
        // and View edits the same descriptors as the keyboard chords.
        silvestris::command::set_application_registry(registry.clone(), cx);
        silvestris::scale_commands::install(&registry, cx);
        crate::keymap::install(&registry, cx, shared_host)
            .expect("the keymap registry accepts its default bindings");
        let menu = cx.new(|cx| {
            PopupMenu::new(
                MenuModel {
                    label: "Actions".into(),
                    entries: Vec::new(),
                },
                registry.clone(),
                window,
                cx,
            )
        });
        // Menu state invalidation must repaint its mounted deferred overlay.
        cx.observe(&menu, |_, _, cx| cx.notify()).detach();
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
