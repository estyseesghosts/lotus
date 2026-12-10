//! The shared command registry and popup menu of the main window: one
//! application registry every surface (toolbar, menus, chords, palette)
//! invokes through, plus the state handlers capture when a popup opens.

use gpui::App;
use gpui::AppContext;
use gpui::ClickEvent;
use gpui::Entity;
use gpui::Pixels;
use gpui::Point;
use gpui::Window;
use lotus_session::supervisor::SessionKind;
use silvestris::command::CommandRegistry;
use silvestris::core::command::CommandDescriptor;
use silvestris::core::command::CommandId;
use silvestris::core::command::MenuEntry;
use silvestris::core::command::MenuModel;
use silvestris::menu::PopupMenu;

use super::GlobalCommand;
use super::SessionCommand;
use crate::inspection::SessionTarget;
use crate::lotus_window::HostView;

pub(in crate::lotus_window) struct SharedCommands {
    pub registry: Entity<CommandRegistry>,
    pub menu: Entity<PopupMenu>,
    pub(super) target: Option<SessionTarget>,
    pub(super) session_ids: Vec<CommandId>,
    /// Commands whose handlers capture the model at the time a popup opens.
    pub(super) popup_ids: Vec<CommandId>,
    /// Where the Actions menu last opened; Load reopens the menu there.
    pub(in crate::lotus_window) anchor: Point<Pixels>,
    pub(super) native_menu_state: Vec<CommandDescriptor>,
}

/// The owner's command entry points, called from registry handlers.
pub(in crate::lotus_window) trait CommandInvoker: Clone + 'static {
    /// Run one global command on the owner.
    fn invoke_global(&self, command: GlobalCommand, window: &mut Window, cx: &mut App);
    /// Run one session command on the owner, resolving the target if needed.
    fn invoke_session(
        &self,
        command: SessionCommand,
        target: Option<&SessionTarget>,
        window: &mut Window,
        cx: &mut App,
    );
}

impl SharedCommands {
    /// Create the window's command registry, popup menu and application
    /// bindings (D3). `invoker` runs the owner's command paths.
    pub(in crate::lotus_window) fn install(
        window: &mut Window,
        cx: &mut App,
        shared_host: bool,
        invoker: &impl CommandInvoker,
    ) -> Self {
        let registry = cx.new(|_| CommandRegistry::default());
        for command in GlobalCommand::ALL {
            let invoker = (*invoker).clone();
            registry.update(cx, |registry, cx| {
                let mut descriptor =
                    CommandDescriptor::action(command.id(), command.id()).enabled(false);
                if let Some(shortcut) = command.shortcut() {
                    descriptor = descriptor.shortcut(shortcut);
                }
                registry
                    .register(
                        descriptor,
                        move |_, window, cx| invoker.invoke_global(command, window, cx),
                        cx,
                    )
                    .expect("each global UI command is registered once")
            });
        }
        for command in [SessionCommand::Run, SessionCommand::Step] {
            let invoker = invoker.clone();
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
                        move |_, window, cx| invoker.invoke_session(command, None, window, cx),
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
        Self::new(registry, menu)
    }

    /// Republish the macOS native menu bar when its descriptors changed.
    /// A no-op on other platforms; the block is still compiled there.
    pub(in crate::lotus_window) fn sync_native_menus(
        &mut self,
        target: Option<&SessionTarget>,
        cx: &mut App,
    ) {
        if !cfg!(target_os = "macos") {
            return;
        }
        let descriptors = self.registry.read(cx).descriptors();
        let state: Vec<_> = descriptors
            .iter()
            .filter(|descriptor| !self.popup_ids.contains(&descriptor.id))
            .cloned()
            .collect();
        if self.native_menu_state == state {
            return;
        }
        self.native_menu_state = state;
        let mut menus = silvestris::menu::native_menus(&super::command_menus(target), descriptors);
        menus.insert(2, silvestris::menu::native_edit_menu());
        cx.set_menus(menus);
    }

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
            anchor: Point::default(),
            native_menu_state: Vec::new(),
        }
    }

    /// Drop the commands registered for the last popup.
    pub(in crate::lotus_window) fn clear_popup(&mut self, cx: &mut App) {
        for id in self.popup_ids.drain(..) {
            self.registry.update(cx, |registry, cx| {
                registry.remove(&id, cx);
            });
        }
    }

    /// Register one popup command and return its menu entry. `invoke`
    /// runs when the entry is chosen, outside the registry borrow.
    pub(in crate::lotus_window) fn popup_action(
        &mut self,
        descriptor: CommandDescriptor,
        invoke: impl Fn(&mut Window, &mut App) + 'static,
        cx: &mut App,
    ) -> MenuEntry {
        let id = descriptor.id.clone();
        self.registry.update(cx, |registry, cx| {
            registry
                .register(
                    descriptor,
                    move |_, window, cx| {
                        invoke(window, cx);
                    },
                    cx,
                )
                .expect("each popup command name is registered once");
        });
        self.popup_ids.push(id.clone());
        MenuEntry::Command(id)
    }

    /// Open the Actions popup with `model` at `position`.
    pub(in crate::lotus_window) fn open_popup_at(
        &mut self,
        model: MenuModel,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.menu.update(cx, |menu, cx| {
            menu.set_model(model, window, cx);
            menu.open(position, window, cx);
        });
    }

    /// Open the generated keyboard-shortcuts popup at `position`.
    pub(in crate::lotus_window) fn open_keyboard_help(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.clear_popup(cx);
        let entries = keyboard_entries(&self.registry, cx);
        self.open_popup_at(
            MenuModel {
                label: "Keyboard Shortcuts".into(),
                entries,
            },
            position,
            window,
            cx,
        );
    }

    /// Open the new-session menu: persistent cards, a fresh card name and
    /// the temporary-session section. `create` starts a session.
    pub(in crate::lotus_window) fn open_new_session_menu(
        &mut self,
        host: &HostView,
        create: impl Fn(SessionKind, Option<String>, &mut App) + Clone + 'static,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.clear_popup(cx);
        let snapshot = host.clone();
        let mut entries = vec![MenuEntry::Heading("Persistent Card".into())];
        for (index, card) in host.cards.iter().cloned().enumerate() {
            if host.card_is_mounted(&card) {
                continue;
            }
            let name = card.clone();
            let create = create.clone();
            let snapshot = snapshot.clone();
            entries.push(self.popup_action(
                CommandDescriptor::action(&format!("new.open.{index}"), &card),
                move |_, cx| {
                    if snapshot.control
                        && snapshot.cards.contains(&name)
                        && !snapshot.card_is_mounted(&name)
                    {
                        create(SessionKind::Primary { card: name.clone() }, None, cx);
                    }
                },
                cx,
            ));
        }
        let fresh = crate::session_tree::next_card_name(&host.cards);
        entries.push(self.new_card_entry(fresh, &snapshot, create.clone(), cx));
        entries.extend(self.temporary_session_entries(&snapshot, create, cx));
        self.open_popup_at(
            MenuModel {
                label: "New Session".into(),
                entries,
            },
            event.position(),
            window,
            cx,
        );
    }

    /// The "New Card" row: create `fresh` only if it still exists and is unmounted.
    fn new_card_entry(
        &mut self,
        fresh: String,
        snapshot: &HostView,
        create: impl Fn(SessionKind, Option<String>, &mut App) + Clone + 'static,
        cx: &mut App,
    ) -> MenuEntry {
        let posted = snapshot.clone();
        self.popup_action(
            CommandDescriptor::action("new.card", &format!("New Card ({fresh})")),
            move |_, cx| {
                if posted.control
                    && !posted.cards.contains(&fresh)
                    && !posted.card_is_mounted(&fresh)
                {
                    create(
                        SessionKind::Primary {
                            card: fresh.clone(),
                        },
                        None,
                        cx,
                    );
                }
            },
            cx,
        )
    }

    /// The "Blank Card" row: a temporary session with no parent.
    fn blank_session_entry(
        &mut self,
        snapshot: &HostView,
        create: impl Fn(SessionKind, Option<String>, &mut App) + Clone + 'static,
        cx: &mut App,
    ) -> MenuEntry {
        let posted = snapshot.clone();
        self.popup_action(
            CommandDescriptor::action("new.empty", "Blank Card"),
            move |_, cx| {
                if posted.control {
                    create(SessionKind::Secondary { parent: None }, None, cx);
                }
            },
            cx,
        )
    }

    /// The "Temporary Session" section of the new-session menu.
    fn temporary_session_entries(
        &mut self,
        snapshot: &HostView,
        create: impl Fn(SessionKind, Option<String>, &mut App) + Clone + 'static,
        cx: &mut App,
    ) -> Vec<MenuEntry> {
        let mut entries = vec![
            MenuEntry::Separator,
            MenuEntry::Heading("Temporary Session".into()),
        ];
        entries.push(self.blank_session_entry(snapshot, create.clone(), cx));
        for (index, card) in snapshot.cards.iter().cloned().enumerate() {
            let snapshot = snapshot.clone();
            let create = create.clone();
            let parent = card.clone();
            entries.push(self.popup_action(
                CommandDescriptor::action(&format!("new.copy.{index}"), &format!("Copy of {card}")),
                move |_, cx| {
                    if snapshot.control && snapshot.cards.contains(&parent) {
                        create(
                            SessionKind::Secondary {
                                parent: Some(parent.clone()),
                            },
                            None,
                            cx,
                        );
                    }
                },
                cx,
            ));
        }
        entries
    }

    /// Open the inspector utilities menu at `point`.
    pub(in crate::lotus_window) fn open_inspector_utilities_at(
        &mut self,
        control: bool,
        target: Option<SessionTarget>,
        run_clipboard: impl Fn(Option<SessionTarget>, &mut Window, &mut App) + 'static,
        point: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.clear_popup(cx);
        let can_debug = control && target.is_some();
        let mut entries = vec![
            MenuEntry::Command(GlobalCommand::DebuggerCommands.id().into()),
            MenuEntry::Command(GlobalCommand::Gdb.id().into()),
            MenuEntry::Command(GlobalCommand::OpenTrace.id().into()),
            self.popup_action(
                CommandDescriptor::action("inspector.clipboard", "Run Clipboard JSON")
                    .enabled(can_debug),
                move |window, cx| run_clipboard(target.clone(), window, cx),
                cx,
            ),
            MenuEntry::Separator,
            MenuEntry::Heading("Keyboard".into()),
        ];
        entries.extend(keyboard_entries(&self.registry, cx));
        self.open_popup_at(
            MenuModel {
                label: "Inspector Utilities".into(),
                entries,
            },
            point,
            window,
            cx,
        );
    }

    /// Open the load-content menu for `target`.
    pub(in crate::lotus_window) fn open_load_menu(
        &mut self,
        host: &HostView,
        target: &SessionTarget,
        load: impl Fn(SessionTarget, String, &mut App) + Clone + 'static,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.clear_popup(cx);
        let entries = self.load_menu_entries(host, target, load, cx);
        self.menu.update(cx, |menu, cx| {
            menu.set_model(
                MenuModel {
                    label: "Load Content".into(),
                    entries,
                },
                window,
                cx,
            );
            menu.open(position, window, cx);
        });
    }

    /// The load menu's entries: approved assets, or a disabled placeholder.
    fn load_menu_entries(
        &mut self,
        host: &HostView,
        target: &SessionTarget,
        load: impl Fn(SessionTarget, String, &mut App) + Clone + 'static,
        cx: &mut App,
    ) -> Vec<MenuEntry> {
        let mut entries = vec![MenuEntry::Heading("Approved Content".into())];
        let scope = format!(
            "{}:{}:{}:{}",
            target.id.len(),
            target.id,
            target.created_unix_ms,
            target.epoch
        );
        if host.assets.is_empty() {
            let id = CommandId::new(format!("session.load-none.{scope}"));
            let registry = self.registry.clone();
            registry.update(cx, |registry, cx| {
                registry
                    .register(
                        CommandDescriptor::action(id.as_str(), "None Configured for This Host")
                            .enabled(false),
                        |_, _, _| {},
                        cx,
                    )
                    .expect("each asset placeholder is registered once")
            });
            self.popup_ids.push(id.clone());
            entries.push(MenuEntry::Command(id));
        }
        for (index, asset) in host.assets.iter().enumerate() {
            let id = CommandId::new(format!("session.load-asset.{index}.{scope}"));
            let label = crate::session_tree::asset_label(asset);
            let registry = self.registry.clone();
            let (target, asset) = (target.clone(), asset.to_string());
            let load = load.clone();
            registry.update(cx, |registry, cx| {
                registry
                    .register(
                        CommandDescriptor::action(id.as_str(), &label)
                            .tooltip(&asset)
                            .enabled(host.control),
                        move |_, _, cx| {
                            load(target.clone(), asset.clone(), cx);
                        },
                        cx,
                    )
                    .expect("each asset command name is registered once")
            });
            self.popup_ids.push(id.clone());
            entries.push(MenuEntry::Command(id));
        }
        entries.push(MenuEntry::Separator);
        entries.push(MenuEntry::Command(GlobalCommand::Open.id().into()));
        entries
    }

    /// Re-register scoped session commands and republish every descriptor.
    pub(in crate::lotus_window) fn sync(
        &mut self,
        inputs: &super::command_inputs::CommandInputs,
        target: Option<&SessionTarget>,
        invoke: impl Fn(SessionCommand, Option<&SessionTarget>, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.sync_session_commands(inputs, target, invoke, window, cx);
        self.publish_command_inputs(inputs, target, cx);
    }

    /// Re-register the scoped session commands when the focused target or
    /// the inputs they close over changed. `invoke` runs the chosen command.
    pub(in crate::lotus_window) fn sync_session_commands(
        &mut self,
        inputs: &super::command_inputs::CommandInputs,
        target: Option<&SessionTarget>,
        invoke: impl Fn(SessionCommand, Option<&SessionTarget>, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.target.as_ref() == target && !self.session_ids.is_empty() {
            return;
        }
        // menus.md: the consumer invalidates an open menu whose target was
        // replaced; its rows would otherwise name removed command IDs.
        let menu = self.menu.clone();
        if menu.read(cx).is_open() {
            menu.update(cx, |menu, cx| menu.dismiss(window, cx, true));
        }
        for id in self.session_ids.drain(..).chain(self.popup_ids.drain(..)) {
            self.registry.update(cx, |registry, cx| {
                registry.remove(&id, cx);
            });
        }
        let invoke = std::rc::Rc::new(invoke);
        for command in SessionCommand::ALL {
            let snapshot = target.cloned();
            let descriptor = command.descriptor(inputs, snapshot.as_ref());
            self.session_ids.push(descriptor.id.clone());
            let invoke = invoke.clone();
            let handler_target = snapshot.clone();
            self.registry.update(cx, |registry, cx| {
                registry
                    .register(
                        descriptor,
                        move |_, window, cx| {
                            invoke(command, handler_target.as_ref(), window, cx);
                        },
                        cx,
                    )
                    .expect("unique scoped session command")
            });
        }
        self.target = target.cloned();
    }

    /// Publish every global and session descriptor from `inputs`.
    pub(in crate::lotus_window) fn publish_command_inputs(
        &mut self,
        inputs: &super::command_inputs::CommandInputs,
        target: Option<&SessionTarget>,
        cx: &mut App,
    ) {
        for command in GlobalCommand::ALL {
            let descriptor = command.descriptor(inputs);
            self.registry.update(cx, |registry, cx| {
                registry
                    .publish(descriptor, cx)
                    .expect("registered global UI command")
            });
        }
        for command in SessionCommand::ALL {
            let descriptor = command.descriptor(inputs, target);
            self.registry.update(cx, |registry, cx| {
                registry
                    .publish(descriptor, cx)
                    .expect("registered session UI command")
            });
        }
        for command in [SessionCommand::Run, SessionCommand::Step] {
            let descriptor = command.focused_descriptor(inputs, target);
            self.registry.update(cx, |registry, cx| {
                registry
                    .publish(descriptor, cx)
                    .expect("registered focused session UI command")
            });
        }
        self.sync_native_menus(target, cx);
    }
}

/// Generated keyboard help as menu rows (D6): one heading per section,
/// then `chord  label` rows. Replaces the hand-kept KEYS table.
fn keyboard_entries(registry: &Entity<CommandRegistry>, cx: &App) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    let mut section = "";
    for row in crate::keymap::help_rows(registry, cx) {
        if row.section != section {
            section = row.section;
            entries.push(MenuEntry::Heading(section.to_string()));
        }
        entries.push(MenuEntry::Heading(format!("{}  {}", row.chord, row.label)));
    }
    entries
}
