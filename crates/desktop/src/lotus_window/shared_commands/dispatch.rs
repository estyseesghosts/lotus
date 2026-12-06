//! Action dispatch. Every surface (toolbar, shortcut, menu, palette, overflow)
//! invokes the same handler for a command; nothing here re-implements an
//! action or rebuilds a target.

use gpui::{px, ClickEvent, Context, Window};
use lotus_protocol::debug::DebugCommand as D;
use silvestris::controls::ConfirmationSheet;
use silvestris::core::command::CommandId;
use silvestris::core::command::MenuEntry;
use silvestris::core::command::MenuModel;
use silvestris::ActiveTheme;

use super::{ConfirmationAction, GlobalCommand, PendingConfirmation, SessionCommand};
use crate::desktop_controller::{Command, OpenTarget};
use crate::inspection::Panel;
use crate::inspection::SessionTarget;
use crate::layout::Pane;
use crate::lotus_window::LotusWindow;
use crate::lotus_window::KEYS;
use crate::session_tree;
use lotus_session::supervisor::SessionKind;
use silvestris::controls::ConfirmationFocus;
use silvestris::core::command::CommandDescriptor;

impl LotusWindow {
    pub(in crate::lotus_window) fn invoke_global(
        &mut self,
        command: GlobalCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A confirmation sheet owns the keyboard until it closes. Silvestris's
        // modal routing is not wired for this Lotus-owned confirmation yet, so
        // keep the consumer-side guard at command dispatch.
        if self.shared_commands.confirmation.is_some() {
            return;
        }
        if !command.descriptor(self, cx).enabled {
            return;
        }
        self.release_input();
        match command {
            GlobalCommand::Sidebar => self.toggle_pane(Pane::Sessions, window, cx),
            GlobalCommand::Inspector => self.toggle_pane(Pane::Inspector, window, cx),
            GlobalCommand::Settings => {
                self.open_settings(crate::settings_window::Target::Global, cx)
            }
            GlobalCommand::Quit => cx.quit(),
            GlobalCommand::Open => {
                let target = self
                    .focused_summary()
                    .filter(|s| s.telemetry.state.is_active())
                    .map(|s| OpenTarget::existing(SessionTarget::from_summary(s)))
                    .unwrap_or_default();
                self.open_file(window, target, cx);
            }
            GlobalCommand::OpenTrace => self.open_trace(cx),
            GlobalCommand::DebuggerCommands => self.show_panel(Panel::Commands, cx),
            GlobalCommand::Gdb => self.show_panel(Panel::Gdb, cx),
            #[cfg(windows)]
            GlobalCommand::Investigations => {
                self.release_input();
                if let Some(controller) = &self.controller {
                    let host = controller.host().clone();
                    let target = self.inspection_target().map(|target| {
                        lotus_session::investigation::SessionReference {
                            session: target.id,
                            created_unix_ms: target.created_unix_ms,
                            epoch: target.epoch,
                        }
                    });
                    cx.defer(move |cx| crate::investigation_window::open(cx, host, target));
                }
            }
            #[cfg(windows)]
            GlobalCommand::RegressionHistory => {
                self.release_input();
                if let Some(controller) = &self.controller {
                    let root = controller
                        .host()
                        .config()
                        .storage_root
                        .join(lotus_runner::history::HISTORY_DIRECTORY);
                    cx.defer(move |cx| crate::regression_window::open(cx, root));
                }
            }
            #[cfg(windows)]
            GlobalCommand::RecordTest => {
                self.release_input();
                // The window keeps this session; later selection changes do not move it.
                if let (Some(controller), Some(target)) =
                    (&self.controller, self.inspection_target())
                {
                    let host = controller.host().clone();
                    let runtime = controller.runtime().clone();
                    cx.defer(move |cx| {
                        crate::record_test_window::open(cx, host, runtime, target.id)
                    });
                }
            }
            GlobalCommand::Minimize => window.minimize_window(),
            GlobalCommand::ZoomWindow => silvestris::native::zoom_window(window),
            GlobalCommand::Keyboard => {
                self.clear_popup_commands(cx);
                let model = MenuModel {
                    label: "Keyboard Shortcuts".into(),
                    entries: KEYS
                        .iter()
                        .map(|(key, action)| MenuEntry::Heading(format!("{key}  {action}")))
                        .collect(),
                };
                let y = cx.theme().metrics.titlebar_height + cx.theme().metrics.toolbar_height;
                self.open_popup_at(model, gpui::point(px(10.0), px(y)), window, cx);
            }
            GlobalCommand::ZoomNext => self.zoom = self.zoom.next(),
            GlobalCommand::ScreensNext => self.set_focused_screens(self.focused_screens().other()),
            GlobalCommand::Zoom(zoom) => self.zoom = zoom,
            GlobalCommand::Screens(layout) => self.set_focused_screens(layout),
        }
        cx.notify();
    }

    pub(in crate::lotus_window) fn invoke_session(
        &mut self,
        command: SessionCommand,
        target: Option<&SessionTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shared_commands.confirmation.is_some() {
            return;
        }
        if !command.descriptor(self, target).enabled {
            return;
        }
        let Some(target) = target else {
            return;
        };
        let Some(summary) = target.resolve(&self.sessions) else {
            return;
        };
        let id = summary.info.id.clone();
        let playing = summary.telemetry.playing;
        self.release_input();
        match command {
            SessionCommand::Run => self.send(if playing {
                Command::Pause(id)
            } else {
                Command::Play(id)
            }),
            SessionCommand::Step => self.send(Command::Step(id)),
            SessionCommand::Load => self.open_load_menu(target.clone(), window, cx),
            SessionCommand::Reset | SessionCommand::Stop => {
                self.confirm_session_action(command, target.clone(), window, cx)
            }
        }
        cx.notify();
    }

    pub(in crate::lotus_window) fn confirm_session_action(
        &mut self,
        command: SessionCommand,
        target: SessionTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_confirmation(ConfirmationAction::Session(command), target, window, cx);
    }

    pub(in crate::lotus_window) fn dispatch_inspector_command(
        &mut self,
        target: &SessionTarget,
        panel: Panel,
        command: D,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (label, warning) = match &command {
            D::SaveState { .. } if panel == Panel::States => (
                "Save state",
                "A checkpoint with this name will be replaced.",
            ),
            D::LoadState { .. } if panel == Panel::States => (
                "Restore state",
                "The saved checkpoint will replace the guest's current state.",
            ),
            D::CitraceStart => (
                "Record CiTrace",
                "The recording uses the reserved CiTrace checkpoint and replaces the previous trace when finished.",
            ),
            D::CitraceReplay => (
                "Replay CiTrace",
                "Replay restores the paired checkpoint and replaces the current guest state.",
            ),
            D::InstallCia { .. } => (
                "Install CIA",
                "The approved title will be installed into this guest's storage.",
            ),
            D::SystemRegenerate { .. } => (
                "Regenerate system data",
                "This rewrites persistent guest system identifiers.",
            ),
            D::ContentTransform { .. } => (
                "Transform content",
                "This creates an artifact from the approved content and may consume disk space.",
            ),
            D::BootHomeMenu { .. } => (
                "Boot HOME Menu",
                "The current guest will be replaced by the HOME Menu.",
            ),
            D::CheatRemove { .. } => (
                "Remove cheat",
                "The selected cheat will be removed from the guest's cheat list.",
            ),
            _ => {
                self.debug_command(&Some(target.clone()), panel, command);
                return;
            }
        };
        self.open_confirmation(
            ConfirmationAction::Debug {
                panel,
                command: Box::new(command),
                label,
                warning,
            },
            target.clone(),
            window,
            cx,
        );
    }

    fn open_confirmation(
        &mut self,
        command: ConfirmationAction,
        target: SessionTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.control
            || target.resolve(&self.sessions).is_none()
            || self.shared_commands.confirmation.is_some()
        {
            return;
        }
        self.release_input();
        let focus = ConfirmationFocus::new(cx);
        let previous_focus = window.focused(cx);
        focus.focus_cancel(window, cx);
        self.shared_commands.confirmation = Some(PendingConfirmation {
            command,
            target,
            focus,
            previous_focus,
        });
        self.shared_sources.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    pub(in crate::lotus_window) fn has_confirmation(&self) -> bool {
        self.shared_commands.confirmation.is_some()
    }

    pub(in crate::lotus_window) fn render_confirmation(
        &self,
        cx: &Context<Self>,
    ) -> Option<ConfirmationSheet> {
        let pending = self.shared_commands.confirmation.as_ref()?;
        let summary = pending.target.resolve(&self.sessions);
        let name = summary
            .map(|summary| session_tree::session_label(&summary.info))
            .unwrap_or_else(|| pending.target.id.clone());
        let (title, message, action) = match &pending.command {
            ConfirmationAction::Session(SessionCommand::Reset) => (
                format!("Reset {name}?"),
                "The current guest restarts.",
                "Reset",
            ),
            ConfirmationAction::Session(SessionCommand::Stop)
                if summary.is_some_and(|summary| {
                    matches!(summary.info.kind, SessionKind::Primary { .. })
                }) =>
            {
                (
                    format!("Stop {name}?"),
                    "The session closes and its card is kept.",
                    "Stop",
                )
            }
            ConfirmationAction::Session(SessionCommand::Stop) => (
                format!("Stop {name}?"),
                "The session closes and its temporary card is discarded.",
                "Stop",
            ),
            ConfirmationAction::Debug { label, warning, .. } => {
                (format!("{label} on {name}?"), *warning, *label)
            }
            _ => return None,
        };
        let owner = cx.weak_entity();
        Some(ConfirmationSheet::new(
            title,
            message,
            action,
            pending.focus.clone(),
            move |accepted, window, cx| {
                let _ = owner.update(cx, |view, cx| {
                    let Some(pending) = view.shared_commands.confirmation.take() else {
                        return;
                    };
                    view.shared_sources.update(cx, |_, cx| cx.notify());
                    if let Some(focus) = pending.previous_focus {
                        window.focus(&focus, cx);
                    } else {
                        window.blur(cx);
                    }
                    if accepted && view.control && pending.target.resolve(&view.sessions).is_some()
                    {
                        match pending.command {
                            ConfirmationAction::Session(SessionCommand::Stop) => {
                                view.send(Command::Stop(pending.target.id))
                            }
                            ConfirmationAction::Session(SessionCommand::Reset) => {
                                view.send(Command::Reset(pending.target.id))
                            }
                            ConfirmationAction::Debug { panel, command, .. } => {
                                view.debug_command(&Some(pending.target), panel, *command);
                            }
                            _ => {}
                        }
                    }
                    cx.notify();
                });
            },
        ))
    }

    pub(in crate::lotus_window) fn clear_popup_commands(&mut self, cx: &mut Context<Self>) {
        let registry = self.shared_commands.registry.clone();
        for id in self.shared_commands.popup_ids.drain(..) {
            registry.update(cx, |r, cx| r.remove(&id, cx));
        }
    }

    pub(in crate::lotus_window) fn popup_action(
        &mut self,
        descriptor: CommandDescriptor,
        invoke: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> MenuEntry {
        let id = descriptor.id.clone();
        let owner = cx.weak_entity();
        self.shared_commands.registry.update(cx, |registry, cx| {
            registry
                .register(
                    descriptor,
                    move |_, window, cx| {
                        let _ = owner.update(cx, |view, cx| {
                            invoke(view, window, cx);
                            cx.notify();
                        });
                    },
                    cx,
                )
                .expect("unique popup command");
        });
        self.shared_commands.popup_ids.push(id.clone());
        MenuEntry::Command(id)
    }

    pub(in crate::lotus_window) fn open_popup_at(
        &mut self,
        model: MenuModel,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.release_input();
        self.shared_commands.menu.update(cx, |menu, cx| {
            menu.set_model(model, window, cx);
            menu.open(position, window, cx);
        });
    }

    pub(in crate::lotus_window) fn open_new_session_menu(
        &mut self,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_popup_commands(cx);
        let cards = self.cards.clone();
        let mut entries = vec![MenuEntry::Heading("Persistent Card".into())];
        for (index, card) in cards.iter().enumerate() {
            if self.card_is_mounted(card) {
                continue;
            }
            let name = card.clone();
            entries.push(self.popup_action(
                CommandDescriptor::action(&format!("new.open.{index}"), card),
                move |view, _, _| {
                    if view.control && view.cards.contains(&name) && !view.card_is_mounted(&name) {
                        view.create(SessionKind::Primary { card: name.clone() }, None);
                    }
                },
                cx,
            ));
        }
        let fresh = session_tree::next_card_name(&cards);
        entries.push(self.popup_action(
            CommandDescriptor::action("new.card", &format!("New Card ({fresh})")),
            move |view, _, _| {
                if view.control && !view.cards.contains(&fresh) && !view.card_is_mounted(&fresh) {
                    view.create(
                        SessionKind::Primary {
                            card: fresh.clone(),
                        },
                        None,
                    );
                }
            },
            cx,
        ));
        entries.push(MenuEntry::Separator);
        entries.push(MenuEntry::Heading("Temporary Session".into()));
        entries.push(self.popup_action(
            CommandDescriptor::action("new.empty", "Blank Card"),
            |view, _, _| {
                if view.control {
                    view.create(SessionKind::Secondary { parent: None }, None);
                }
            },
            cx,
        ));
        for (index, card) in cards.iter().cloned().enumerate() {
            entries.push(self.popup_action(
                CommandDescriptor::action(&format!("new.copy.{index}"), &format!("Copy of {card}")),
                move |view, _, _| {
                    if view.control && view.cards.contains(&card) {
                        view.create(
                            SessionKind::Secondary {
                                parent: Some(card.clone()),
                            },
                            None,
                        );
                    }
                },
                cx,
            ));
        }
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

    pub(in crate::lotus_window) fn open_inspector_utilities(
        &mut self,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_popup_commands(cx);
        let target = self.inspection_target();
        let can_debug = self.control && target.is_some();
        let mut entries = vec![
            MenuEntry::Command(GlobalCommand::DebuggerCommands.id().into()),
            MenuEntry::Command(GlobalCommand::Gdb.id().into()),
            MenuEntry::Command(GlobalCommand::OpenTrace.id().into()),
            self.popup_action(
                CommandDescriptor::action("inspector.clipboard", "Run Clipboard JSON")
                    .enabled(can_debug),
                move |view, window, cx| view.run_clipboard_command(&target, window, cx),
                cx,
            ),
            MenuEntry::Separator,
            MenuEntry::Heading("Keyboard".into()),
        ];
        entries.extend(
            KEYS.iter()
                .map(|(key, action)| MenuEntry::Heading(format!("{key}  {action}"))),
        );
        self.open_popup_at(
            MenuModel {
                label: "Inspector Utilities".into(),
                entries,
            },
            event.position(),
            window,
            cx,
        );
    }

    fn open_load_menu(
        &mut self,
        target: SessionTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_popup_commands(cx);
        let registry = self.shared_commands.registry.clone();
        let mut entries = vec![MenuEntry::Heading("Approved Content".into())];
        let scope = format!(
            "{}:{}:{}:{}",
            target.id.len(),
            target.id,
            target.created_unix_ms,
            target.epoch
        );
        if self.assets.is_empty() {
            let id = CommandId::new(format!("session.load-none.{scope}"));
            registry.update(cx, |r, cx| {
                r.register(
                    CommandDescriptor::action(id.as_str(), "None Configured for This Host")
                        .enabled(false),
                    |_, _, _| {},
                    cx,
                )
                .expect("unique asset placeholder")
            });
            self.shared_commands.popup_ids.push(id.clone());
            entries.push(MenuEntry::Command(id));
        }
        for (index, asset) in self.assets.iter().enumerate() {
            let id = CommandId::new(format!("session.load-asset.{index}.{scope}"));
            let label = session_tree::asset_label(asset);
            let (owner, target, asset) = (cx.weak_entity(), target.clone(), asset.clone());
            registry.update(cx, |r, cx| {
                r.register(
                    CommandDescriptor::action(id.as_str(), &label)
                        .tooltip(&asset)
                        .enabled(self.control),
                    move |_, _, cx| {
                        let _ = owner.update(cx, |view, cx| {
                            // Revalidate: the session must still be this target.
                            if view.control && target.resolve(&view.sessions).is_some() {
                                view.send(Command::Load {
                                    target: target.clone(),
                                    asset: asset.clone(),
                                });
                            }
                            cx.notify();
                        });
                    },
                    cx,
                )
                .expect("unique asset command")
            });
            self.shared_commands.popup_ids.push(id.clone());
            entries.push(MenuEntry::Command(id));
        }
        entries.push(MenuEntry::Separator);
        entries.push(MenuEntry::Command(GlobalCommand::Open.id().into()));
        let model = MenuModel {
            label: "Load Content".into(),
            entries,
        };
        let position = self.shared_commands.anchor;
        self.shared_commands.menu.update(cx, |menu, cx| {
            menu.set_model(model, window, cx);
            menu.open(position, window, cx);
        });
    }
}
