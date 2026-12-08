//! Action dispatch. Every surface (toolbar, shortcut, menu, palette, overflow)
//! invokes the same handler for a command; nothing here re-implements an
//! action or rebuilds a target.

use gpui::{px, AppContext, ClickEvent, Context, Focusable as _, IntoElement, Window};
use lotus_protocol::debug::DebugCommand as D;
use silvestris::core::command::CommandId;
use silvestris::core::command::MenuEntry;
use silvestris::core::command::MenuModel;
use silvestris::ActiveTheme;

use super::{GlobalCommand, SessionCommand};
use crate::desktop_controller::{Command, OpenTarget};
use crate::inspection::Panel;
use crate::inspection::SessionTarget;
use crate::lotus_window::LotusWindow;
use crate::session_tree;
use lotus_session::supervisor::SessionKind;
use lotus_session::workspace::{Axis, Operation};
use silvestris::alert::{Alert, AlertButton, AlertRole};
use silvestris::controls::ConfirmationFocus;
use silvestris::core::command::CommandDescriptor;
use silvestris::modal::{ModalResult, ModalScope, ModalSession};

/// A session or debug action deferred behind a confirmation sheet.
#[derive(Clone)]
pub(super) enum ConfirmationAction {
    Session(SessionCommand),
    Debug {
        panel: Panel,
        command: Box<lotus_protocol::debug::DebugCommand>,
        label: &'static str,
        warning: &'static str,
    },
}

impl LotusWindow {
    pub(in crate::lotus_window) fn invoke_global(
        &mut self,
        command: GlobalCommand,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if !command.descriptor(&self.command_inputs(cx)).enabled {
            return;
        }
        self.workspace
            .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
        let action = super::routing::route_global(command);
        apply_global_action(self, &action, window, cx);
        cx.notify();
    }
}

fn apply_global_action(
    view: &mut LotusWindow,
    action: &super::routing::RootAction,
    window: &mut Window,
    cx: &mut Context<'_, LotusWindow>,
) {
    use super::routing::RootAction;
    match action {
        RootAction::None => {}
        RootAction::TogglePane(pane) => super::toggle_pane(view, *pane, window, cx),
        RootAction::OpenSettings => {
            super::open_settings(view, crate::settings_window::Target::Global, cx)
        }
        RootAction::Quit => request_quit(cx),
        RootAction::OpenContent => {
            let target = super::focused_summary(view, cx)
                .filter(|s| s.telemetry.state.is_active())
                .map(|s| OpenTarget::existing(SessionTarget::from_summary(&s)))
                .unwrap_or_default();
            view.open_file(window, target, cx);
        }
        RootAction::OpenTrace => view.open_trace(window, cx),
        RootAction::ShowPanel(panel) => super::show_panel(view, *panel, cx),
        #[cfg(windows)]
        RootAction::WindowsDebug(command) => invoke_windows(view, *command, window, cx),
        RootAction::Minimize => window.minimize_window(),
        RootAction::ZoomWindow => silvestris::native::zoom_window(window),
        RootAction::KeyboardHelp => {
            view.clear_popup_commands(cx);
            let model = MenuModel {
                label: "Keyboard Shortcuts".into(),
                entries: keyboard_entries(&view.shared_commands.registry, cx),
            };
            let y = cx.theme().metrics.titlebar_height + cx.theme().metrics.toolbar_height;
            view.open_popup_at(model, gpui::point(px(10.0), px(y)), window, cx);
        }
        RootAction::ZoomNext => {
            let next = view.workspace.read(cx).zoom().next();
            view.workspace.update(cx, |pane, _| pane.set_zoom(next));
        }
        RootAction::ScreensNext => {
            super::set_focused_screens(view, super::focused_screens(view, cx).other(), cx)
        }
        RootAction::SetZoom(zoom) => view.workspace.update(cx, |pane, _| pane.set_zoom(*zoom)),
        RootAction::SetScreens(layout) => super::set_focused_screens(view, *layout, cx),
        RootAction::Inspector(command) => invoke_inspector(view, *command, cx),
        RootAction::Split(command) => invoke_split(view, *command, cx),
        RootAction::FocusNext => {
            match silvestris::modal::active(window, cx) {
                Some(session) => silvestris::modal::cycle_focus(&session, true, window, cx),
                None => window.focus_next(cx),
            }
            view.workspace
                .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
        }
        RootAction::FocusPrevious => {
            match silvestris::modal::active(window, cx) {
                Some(session) => silvestris::modal::cycle_focus(&session, false, window, cx),
                None => window.focus_prev(cx),
            }
            view.workspace
                .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
        }
        RootAction::FocusConsole => focus_console(view, window, cx),
        RootAction::Controller(_)
        | RootAction::OpenLoadMenu(_)
        | RootAction::ConfirmSession(_, _) => {}
    }
}

/// The "Temporary Session" section of the new-session menu.
fn temporary_session_entries(
    view: &mut LotusWindow,
    cards: &[String],
    cx: &mut Context<'_, LotusWindow>,
) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::Heading("Temporary Session".into()));
    entries.push(view.popup_action(
        CommandDescriptor::action("new.empty", "Blank Card"),
        |view, _, _| {
            if view.host.control {
                view.send(Command::Create {
                    kind: SessionKind::Secondary { parent: None },
                    asset: None,
                });
            }
        },
        cx,
    ));
    for (index, card) in cards.iter().cloned().enumerate() {
        entries.push(view.popup_action(
            CommandDescriptor::action(&format!("new.copy.{index}"), &format!("Copy of {card}")),
            move |view, _, _| {
                if view.host.control && view.host.cards.contains(&card) {
                    view.send(Command::Create {
                        kind: SessionKind::Secondary {
                            parent: Some(card.clone()),
                        },
                        asset: None,
                    });
                }
            },
            cx,
        ));
    }
    entries
}

impl LotusWindow {
    pub(in crate::lotus_window) fn invoke_session(
        &mut self,
        command: SessionCommand,
        target: Option<&SessionTarget>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if !command.descriptor(&self.command_inputs(cx), target).enabled {
            return;
        }
        let action = super::routing::route_session(command, target, &self.host.sessions);
        if matches!(action, RootAction::None) {
            return;
        }
        self.workspace
            .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
        use super::routing::RootAction;
        match action {
            RootAction::Controller(command) => self.send(command),
            RootAction::OpenLoadMenu(target) => self.open_load_menu(target, window, cx),
            RootAction::ConfirmSession(command, target) => {
                self.confirm_session_action(command, &target, window, cx)
            }
            _ => {}
        }
        cx.notify();
    }

    pub(in crate::lotus_window) fn confirm_session_action(
        &mut self,
        command: SessionCommand,
        target: &SessionTarget,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.open_confirmation(&ConfirmationAction::Session(command), target, window, cx);
    }

    pub(in crate::lotus_window) fn dispatch_inspector_command(
        &mut self,
        target: &SessionTarget,
        panel: Panel,
        command: D,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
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
                super::debug_command(self, &Some(target.clone()), panel, command, cx);
                return;
            }
        };
        self.open_confirmation(
            &ConfirmationAction::Debug {
                panel,
                command: Box::new(command),
                label,
                warning,
            },
            target,
            window,
            cx,
        );
    }

    fn open_confirmation(
        &mut self,
        command: &ConfirmationAction,
        target: &SessionTarget,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(summary) = target.resolve(&self.host.sessions) else {
            return;
        };
        if !self.host.control {
            return;
        }
        let name = session_tree::session_label(&summary.info);
        let primary = matches!(summary.info.kind, SessionKind::Primary { .. });
        let Some((title, message, action_label)) = confirmation_text(command, &name, primary)
        else {
            return;
        };
        self.workspace
            .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
        let owner = cx.weak_entity();
        let captured = target.clone();
        let command = command.clone();
        let focus = ConfirmationFocus::new(cx);
        let handles = focus.handles();
        let session = cx.new(|_| {
            ModalSession::new(ModalScope::Document)
                .allow("focus.next")
                .allow("focus.previous")
                .with_focus_stops(handles.to_vec())
        });
        let result_session = session.clone();
        let alert = Alert::new(title.clone())
            .message(message)
            .button(AlertButton::new("cancel", "Cancel").role(AlertRole::Cancel))
            .button(AlertButton::new("confirm", action_label).role(AlertRole::Destructive))
            .focus_pair(handles[1].clone(), handles[0].clone())
            .on_result(move |result, window, cx| {
                let outcome = if result.cancelled {
                    ModalResult::Rejected
                } else {
                    ModalResult::Accepted
                };
                if !silvestris::sheet::dismiss(result_session.clone(), outcome, window, cx) {
                    silvestris::modal::finish(result_session.clone(), outcome, window, cx);
                }
                drop(owner.update(cx, |view, cx| {
                    dispatch_confirmed(view, &command, &captured, result.cancelled, cx);
                }));
            });
        let alert_entity = cx.new(|_| alert);
        let sheet = silvestris::sheet::Sheet::new(
            title,
            420.0,
            session,
            move |_, _| alert_entity.clone().into_any_element(),
            cx,
        );
        let handle = window.window_handle();
        silvestris::sheet::present(handle, sheet, cx);
        cx.defer(move |cx| {
            match handle.update(cx, |_, window, cx| focus.focus_cancel(window, cx)) {
                Ok(()) | Err(_) => {}
            }
        });
    }

    pub(in crate::lotus_window) fn clear_popup_commands(&mut self, cx: &mut Context<'_, Self>) {
        let registry = self.shared_commands.registry.clone();
        for id in self.shared_commands.popup_ids.drain(..) {
            registry.update(cx, |r, cx| r.remove(&id, cx));
        }
    }

    pub(in crate::lotus_window) fn popup_action(
        &mut self,
        descriptor: CommandDescriptor,
        invoke: impl Fn(&mut Self, &mut Window, &mut Context<'_, Self>) + 'static,
        cx: &mut Context<'_, Self>,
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
        cx: &mut Context<'_, Self>,
    ) {
        self.workspace
            .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
        self.shared_commands.menu.update(cx, |menu, cx| {
            menu.set_model(model, window, cx);
            menu.open(position, window, cx);
        });
    }

    pub(in crate::lotus_window) fn open_new_session_menu(
        &mut self,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.clear_popup_commands(cx);
        let cards = self.host.cards.clone();
        let mut entries = vec![MenuEntry::Heading("Persistent Card".into())];
        for (index, card) in cards.iter().enumerate() {
            if self.card_is_mounted(card) {
                continue;
            }
            let name = card.clone();
            entries.push(self.popup_action(
                CommandDescriptor::action(&format!("new.open.{index}"), card),
                move |view, _, _| {
                    if view.host.control
                        && view.host.cards.contains(&name)
                        && !view.card_is_mounted(&name)
                    {
                        view.send(Command::Create {
                            kind: SessionKind::Primary { card: name.clone() },
                            asset: None,
                        });
                    }
                },
                cx,
            ));
        }
        let fresh = session_tree::next_card_name(&cards);
        entries.push(self.popup_action(
            CommandDescriptor::action("new.card", &format!("New Card ({fresh})")),
            move |view, _, _| {
                if view.host.control
                    && !view.host.cards.contains(&fresh)
                    && !view.card_is_mounted(&fresh)
                {
                    view.send(Command::Create {
                        kind: SessionKind::Primary {
                            card: fresh.clone(),
                        },
                        asset: None,
                    });
                }
            },
            cx,
        ));
        entries.extend(temporary_session_entries(self, &cards, cx));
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

    pub(in crate::lotus_window) fn open_inspector_utilities_at(
        &mut self,
        point: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.clear_popup_commands(cx);
        let target = super::inspection_target(self, cx);
        let can_debug = self.host.control && target.is_some();
        let mut entries = vec![
            MenuEntry::Command(GlobalCommand::DebuggerCommands.id().into()),
            MenuEntry::Command(GlobalCommand::Gdb.id().into()),
            MenuEntry::Command(GlobalCommand::OpenTrace.id().into()),
            self.popup_action(
                CommandDescriptor::action("inspector.clipboard", "Run Clipboard JSON")
                    .enabled(can_debug),
                move |view, window, cx| super::run_clipboard_command(view, &target, window, cx),
                cx,
            ),
            MenuEntry::Separator,
            MenuEntry::Heading("Keyboard".into()),
        ];
        entries.extend(keyboard_entries(&self.shared_commands.registry, cx));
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

    fn open_load_menu(
        &mut self,
        target: SessionTarget,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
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
        if self.host.assets.is_empty() {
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
        for (index, asset) in self.host.assets.iter().enumerate() {
            let id = CommandId::new(format!("session.load-asset.{index}.{scope}"));
            let label = session_tree::asset_label(asset);
            let (owner, target, asset) = (cx.weak_entity(), target.clone(), asset.clone());
            registry.update(cx, |r, cx| {
                r.register(
                    CommandDescriptor::action(id.as_str(), &label)
                        .tooltip(&asset)
                        .enabled(self.host.control),
                    move |_, _, cx| {
                        let _ = owner.update(cx, |view, cx| {
                            // Revalidate: the session must still be this target.
                            if view.host.control && target.resolve(&view.host.sessions).is_some() {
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

/// `app.quit` (E2.4): drive the lifecycle coordinator installed by
/// `run_window`. On Deferred, await the shutdown task, then finish the
/// quit; a 45-second timer (the startup wait bound) forces the issue if
/// the sequence is stuck. Without a coordinator (tests, previews) this
/// is a plain quit.
fn request_quit(cx: &mut Context<'_, LotusWindow>) {
    use silvestris::lifecycle::QuitStep;

    use crate::lotus_app::QuitCoordinatorGlobal;

    let Some(coordinator) = cx
        .try_global::<QuitCoordinatorGlobal>()
        .map(|global| global.0.clone())
    else {
        cx.quit();
        return;
    };
    let step = coordinator.borrow_mut().request_quit(cx);
    let deferred = match step {
        QuitStep::Terminate => {
            cx.quit();
            return;
        }
        QuitStep::Deferred => coordinator.borrow_mut().take_deferred(),
        _ => return,
    };
    let timer_coordinator = coordinator.clone();
    cx.spawn(async move |_, cx| {
        cx.background_executor()
            .timer(std::time::Duration::from_secs(45))
            .await;
        cx.update(|cx| {
            if timer_coordinator.borrow_mut().timeout_elapsed() == QuitStep::Terminate {
                cx.quit();
            }
        });
    })
    .detach();
    cx.spawn(async move |_, cx| {
        if let Some(task) = deferred {
            task.await;
        }
        cx.update(|cx| {
            if coordinator.borrow_mut().deferred_finished(cx) == QuitStep::Terminate {
                cx.quit();
            }
        });
    })
    .detach();
}

/// Generated keyboard help as menu rows (D6): one heading per section,
/// then `chord  label` rows. Replaces the hand-kept KEYS table.
fn keyboard_entries(
    registry: &gpui::Entity<silvestris::command::CommandRegistry>,
    cx: &gpui::App,
) -> Vec<MenuEntry> {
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

/// Inspector rail/cycle commands (D3 table).
fn invoke_inspector(
    view: &mut LotusWindow,
    command: GlobalCommand,
    cx: &mut Context<'_, LotusWindow>,
) {
    match command {
        GlobalCommand::InspectorView(n) => {
            if let Some(panel) = Panel::RAIL.get(usize::from(n.wrapping_sub(1))) {
                super::show_panel(view, *panel, cx);
            }
        }
        GlobalCommand::InspectorPrev => {
            super::show_panel(view, view.inspector.read(cx).tab().cycle(false), cx)
        }
        GlobalCommand::InspectorNext => {
            super::show_panel(view, view.inspector.read(cx).tab().cycle(true), cx)
        }
        _ => {}
    }
}

#[cfg(windows)]
fn invoke_windows(
    view: &mut LotusWindow,
    command: GlobalCommand,
    window: &mut Window,
    cx: &mut Context<'_, LotusWindow>,
) {
    match command {
        GlobalCommand::Investigations => {
            view.release_input();
            if let Some(controller) = &view.controller {
                let host = controller.host().clone();
                let target = super::inspection_target(view, cx).map(|target| {
                    lotus_session::investigation::SessionReference {
                        session: target.id,
                        created_unix_ms: target.created_unix_ms,
                        epoch: target.epoch,
                    }
                });
                cx.defer(move |cx| crate::investigation_window::open(cx, host, target));
            }
        }
        GlobalCommand::RegressionHistory => {
            view.release_input();
            if let Some(controller) = &view.controller {
                let root = controller
                    .host()
                    .config()
                    .storage_root
                    .join(lotus_runner::history::HISTORY_DIRECTORY);
                cx.defer(move |cx| crate::regression_window::open(cx, root));
            }
        }
        GlobalCommand::RecordTest => {
            view.release_input();
            // The window keeps this session; later selection changes do not move it.
            if let (Some(controller), Some(target)) =
                (&view.controller, super::inspection_target(view, cx))
            {
                let host = controller.host().clone();
                let runtime = controller.runtime().clone();
                cx.defer(move |cx| crate::record_test_window::open(cx, host, runtime, target.id));
            }
        }
        _ => {}
    }
}

/// Title/message/action label for a confirmation (D5).
fn confirmation_text(
    command: &ConfirmationAction,
    name: &str,
    primary: bool,
) -> Option<(String, &'static str, &'static str)> {
    Some(match command {
        ConfirmationAction::Session(SessionCommand::Reset) => (
            format!("Reset {name}?"),
            "The current guest restarts.",
            "Reset",
        ),
        ConfirmationAction::Session(SessionCommand::Stop) if primary => (
            format!("Stop {name}?"),
            "The session closes and its card is kept.",
            "Stop",
        ),
        ConfirmationAction::Session(SessionCommand::Stop) => (
            format!("Stop {name}?"),
            "The session closes and its temporary card is discarded.",
            "Stop",
        ),
        ConfirmationAction::Debug { label, warning, .. } => {
            (format!("{label} on {name}?"), *warning, *label)
        }
        _ => return None,
    })
}

/// Dispatch an accepted confirmation after re-resolving its target
/// against current sessions (a replaced epoch refuses the action).
fn dispatch_confirmed(
    view: &mut LotusWindow,
    command: &ConfirmationAction,
    target: &SessionTarget,
    cancelled: bool,
    cx: &mut Context<'_, LotusWindow>,
) {
    if cancelled || !view.host.control {
        return;
    }
    if target.resolve(&view.host.sessions).is_none() {
        return;
    }
    match command {
        ConfirmationAction::Session(SessionCommand::Stop) => {
            view.send(Command::Stop(target.id.clone()));
        }
        ConfirmationAction::Session(SessionCommand::Reset) => {
            view.send(Command::Reset(target.id.clone()));
        }
        ConfirmationAction::Debug {
            panel,
            command: debug,
            ..
        } => {
            super::debug_command(view, &Some(target.clone()), *panel, (**debug).clone(), cx);
        }
        _ => {}
    }
    cx.notify();
}

/// Split keyboard operations (D3): commit against the invoked revision so
/// a newer layout is never overwritten by a stale key.
fn invoke_split(view: &mut LotusWindow, command: GlobalCommand, cx: &gpui::App) {
    let ack = view.workspace.read(cx).acknowledged().clone();
    let lotus_session::workspace::Layout::Split {
        first,
        second,
        ratio,
        ..
    } = &ack.layout
    else {
        return;
    };
    let (first, second, ratio) = (first.clone(), second.clone(), *ratio);
    let clamped = |value: f32| {
        value.clamp(
            lotus_session::workspace::RATIO_MIN,
            lotus_session::workspace::RATIO_MAX,
        )
    };
    let operation = match command {
        GlobalCommand::SplitColumns => Operation::SetAxis {
            axis: Axis::Horizontal,
        },
        GlobalCommand::SplitRows => Operation::SetAxis {
            axis: Axis::Vertical,
        },
        GlobalCommand::SplitSwap => Operation::Swap,
        GlobalCommand::SplitUntileUnfocused => Operation::Untile {
            keep: Some(match ack.focused_viewport {
                lotus_session::workspace::Viewport::First => first,
                lotus_session::workspace::Viewport::Second => second,
            }),
        },
        GlobalCommand::SplitShrink => Operation::SetRatio {
            ratio: clamped(ratio - 0.05),
        },
        GlobalCommand::SplitGrow => Operation::SetRatio {
            ratio: clamped(ratio + 0.05),
        },
        GlobalCommand::SplitEqualize => Operation::SetRatio {
            ratio: lotus_session::workspace::RATIO_DEFAULT,
        },
        _ => return,
    };
    view.send(Command::WorkspaceAt(operation, ack.revision));
}

/// Cancel any active drag, then focus the focused console's tile (D3).
/// Bound only in the console context: with a transient menu focused the
/// binding is inactive, so the menu's own Escape handling wins.
fn focus_console(view: &mut LotusWindow, window: &mut Window, cx: &mut Context<'_, LotusWindow>) {
    if cx.stop_active_drag(window) {
        cx.notify();
    }
    let Some(id) = view.workspace.read(cx).focused_id() else {
        return;
    };
    let console = view.workspace.update(cx, |pane, _| {
        let view_id = crate::workspace_pane::allocate_view_id(pane, &id);
        pane.console_entity(view_id)
    });
    if let Some(console) = console {
        let handle = console.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }
}
