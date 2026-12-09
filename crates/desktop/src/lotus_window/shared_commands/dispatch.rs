//! Action dispatch. Every surface (toolbar, shortcut, menu, palette, overflow)
//! invokes the same handler for a command; nothing here re-implements an
//! action or rebuilds a target.

use gpui::{px, App, ClickEvent, Context, Focusable as _, Window};
use lotus_protocol::debug::DebugCommand as D;
use silvestris::core::command::CommandId;
use silvestris::core::command::MenuEntry;
use silvestris::core::command::MenuModel;
use silvestris::ActiveTheme;

use super::command_inputs::{CommandFacts, CommandInputs};
use super::intents::ConfirmationAction;
use super::{GlobalCommand, SessionCommand};
use crate::desktop_controller::{Command, OpenTarget};
use crate::inspection::Panel;
use crate::inspection::SessionTarget;
use crate::lotus_window::LotusWindow;
use crate::session_tree;
use lotus_session::supervisor::SessionKind;
use lotus_session::workspace::{Axis, Operation};
use silvestris::core::command::CommandDescriptor;

pub(crate) fn invoke_global(
    view: &mut LotusWindow,
    command: GlobalCommand,
    window: &mut Window,
    cx: &mut Context<'_, LotusWindow>,
) {
    if !command.descriptor(&command_inputs(view, cx)).enabled {
        return;
    }
    view.workspace
        .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
    let action = super::routing::route_global(command);
    apply_global_action(view, &action, window, cx);
    cx.notify();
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
            clear_popup_commands(view, cx);
            let model = MenuModel {
                label: "Keyboard Shortcuts".into(),
                entries: keyboard_entries(&view.shared_commands.registry, cx),
            };
            let y = cx.theme().metrics.titlebar_height + cx.theme().metrics.toolbar_height;
            open_popup_at(view, model, gpui::point(px(10.0), px(y)), window, cx);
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
    entries.push(popup_action(
        view,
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
        entries.push(popup_action(
            view,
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

pub(crate) fn invoke_session(
    view: &mut LotusWindow,
    command: SessionCommand,
    target: Option<&SessionTarget>,
    window: &mut Window,
    cx: &mut Context<'_, LotusWindow>,
) {
    if !command
        .descriptor(&command_inputs(view, cx), target)
        .enabled
    {
        return;
    }
    let action = super::routing::route_session(command, target, &view.host.sessions);
    if matches!(action, RootAction::None) {
        return;
    }
    view.workspace
        .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
    use super::routing::RootAction;
    match action {
        RootAction::Controller(command) => view.send(command),
        RootAction::OpenLoadMenu(target) => open_load_menu(view, target, window, cx),
        RootAction::ConfirmSession(command, target) => {
            confirm_session_action(view, command, &target, window, cx)
        }
        _ => {}
    }
    cx.notify();
}

pub(crate) fn confirm_session_action(
    view: &mut LotusWindow,
    command: SessionCommand,
    target: &SessionTarget,
    window: &mut Window,
    cx: &mut Context<'_, LotusWindow>,
) {
    super::intents::open_confirmation(
        view,
        &ConfirmationAction::Session(command),
        target,
        window,
        cx,
    );
}

pub(crate) fn dispatch_inspector_command(
    view: &mut LotusWindow,
    target: &SessionTarget,
    panel: Panel,
    command: D,
    window: &mut Window,
    cx: &mut Context<'_, LotusWindow>,
) {
    let Some((label, warning)) = debug_confirmation_text(&command, panel) else {
        super::debug_command(view, &Some(target.clone()), panel, command, cx);
        return;
    };
    super::intents::open_confirmation(
        view,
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

/// Confirmation label/warning for destructive debug commands; `None`
/// dispatches immediately through `debug_command`.
fn debug_confirmation_text(command: &D, panel: Panel) -> Option<(&'static str, &'static str)> {
    Some(match command {
        D::SaveState { .. } if panel == Panel::States => {
            ("Save state", "A checkpoint with this name will be replaced.")
        }
        D::LoadState { .. } if panel == Panel::States => {
            ("Restore state", "The saved checkpoint will replace the guest's current state.")
        }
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
        D::CheatRemove { .. } => ("Remove cheat", "The selected cheat will be removed from the guest's cheat list."),
        _ => return None,
    })
}

pub(crate) fn clear_popup_commands(view: &mut LotusWindow, cx: &mut Context<'_, LotusWindow>) {
    let registry = view.shared_commands.registry.clone();
    for id in view.shared_commands.popup_ids.drain(..) {
        registry.update(cx, |r, cx| r.remove(&id, cx));
    }
}

pub(crate) fn popup_action(
    view: &mut LotusWindow,
    descriptor: CommandDescriptor,
    invoke: impl Fn(&mut LotusWindow, &mut Window, &mut Context<'_, LotusWindow>) + 'static,
    cx: &mut Context<'_, LotusWindow>,
) -> MenuEntry {
    let id = descriptor.id.clone();
    let owner = cx.weak_entity();
    view.shared_commands.registry.update(cx, |registry, cx| {
        registry
            .register(
                descriptor,
                move |_, window, cx| {
                    drop(owner.update(cx, |view, cx| {
                        invoke(view, window, cx);
                        cx.notify();
                    }));
                },
                cx,
            )
            .expect("unique popup command");
    });
    view.shared_commands.popup_ids.push(id.clone());
    MenuEntry::Command(id)
}

pub(crate) fn open_popup_at(
    view: &mut LotusWindow,
    model: MenuModel,
    position: gpui::Point<gpui::Pixels>,
    window: &mut Window,
    cx: &mut Context<'_, LotusWindow>,
) {
    view.workspace
        .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
    view.shared_commands.menu.update(cx, |menu, cx| {
        menu.set_model(model, window, cx);
        menu.open(position, window, cx);
    });
}

pub(crate) fn open_new_session_menu(
    view: &mut LotusWindow,
    event: &ClickEvent,
    window: &mut Window,
    cx: &mut Context<'_, LotusWindow>,
) {
    clear_popup_commands(view, cx);
    let cards = view.host.cards.clone();
    let mut entries = vec![MenuEntry::Heading("Persistent Card".into())];
    for (index, card) in cards.iter().enumerate() {
        if super::card_is_mounted(view, card) {
            continue;
        }
        let name = card.clone();
        entries.push(popup_action(
            view,
            CommandDescriptor::action(&format!("new.open.{index}"), card),
            move |view, _, _| {
                if view.host.control
                    && view.host.cards.contains(&name)
                    && !super::card_is_mounted(view, &name)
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
    entries.push(popup_action(
        view,
        CommandDescriptor::action("new.card", &format!("New Card ({fresh})")),
        move |view, _, _| {
            if view.host.control
                && !view.host.cards.contains(&fresh)
                && !super::card_is_mounted(view, &fresh)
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
    entries.extend(temporary_session_entries(view, &cards, cx));
    open_popup_at(
        view,
        MenuModel {
            label: "New Session".into(),
            entries,
        },
        event.position(),
        window,
        cx,
    );
}

pub(crate) fn open_inspector_utilities_at(
    view: &mut LotusWindow,
    point: gpui::Point<gpui::Pixels>,
    window: &mut Window,
    cx: &mut Context<'_, LotusWindow>,
) {
    clear_popup_commands(view, cx);
    let target = super::inspection_target(view, cx);
    let can_debug = view.host.control && target.is_some();
    let mut entries = vec![
        MenuEntry::Command(GlobalCommand::DebuggerCommands.id().into()),
        MenuEntry::Command(GlobalCommand::Gdb.id().into()),
        MenuEntry::Command(GlobalCommand::OpenTrace.id().into()),
        popup_action(
            view,
            CommandDescriptor::action("inspector.clipboard", "Run Clipboard JSON")
                .enabled(can_debug),
            move |view, window, cx| super::run_clipboard_command(view, &target, window, cx),
            cx,
        ),
        MenuEntry::Separator,
        MenuEntry::Heading("Keyboard".into()),
    ];
    entries.extend(keyboard_entries(&view.shared_commands.registry, cx));
    open_popup_at(
        view,
        MenuModel {
            label: "Inspector Utilities".into(),
            entries,
        },
        point,
        window,
        cx,
    );
}

pub(crate) fn open_load_menu(
    view: &mut LotusWindow,
    target: SessionTarget,
    window: &mut Window,
    cx: &mut Context<'_, LotusWindow>,
) {
    clear_popup_commands(view, cx);
    let entries = load_menu_entries(view, &target, cx);
    let model = MenuModel {
        label: "Load Content".into(),
        entries,
    };
    let position = view.shared_commands.anchor;
    view.shared_commands.menu.update(cx, |menu, cx| {
        menu.set_model(model, window, cx);
        menu.open(position, window, cx);
    });
}

/// Register one asset-load command and return its menu entry id.
fn register_load_asset(
    view: &mut LotusWindow,
    target: &SessionTarget,
    scope: &str,
    index: usize,
    asset: &str,
    cx: &mut Context<'_, LotusWindow>,
) -> CommandId {
    let id = CommandId::new(format!("session.load-asset.{index}.{scope}"));
    let label = session_tree::asset_label(asset);
    let registry = view.shared_commands.registry.clone();
    let (owner, target, asset) = (cx.weak_entity(), target.clone(), asset.to_string());
    registry.update(cx, |r, cx| {
        r.register(
            CommandDescriptor::action(id.as_str(), &label)
                .tooltip(&asset)
                .enabled(view.host.control),
            move |_, _, cx| {
                drop(owner.update(cx, |view, cx| {
                    // Revalidate: the session must still be this target.
                    if view.host.control && target.resolve(&view.host.sessions).is_some() {
                        view.send(Command::Load {
                            target: target.clone(),
                            asset: asset.clone(),
                        });
                    }
                    cx.notify();
                }));
            },
            cx,
        )
        .expect("unique asset command")
    });
    view.shared_commands.popup_ids.push(id.clone());
    id
}

/// The load menu's entries: approved assets, or a disabled placeholder.
fn load_menu_entries(
    view: &mut LotusWindow,
    target: &SessionTarget,
    cx: &mut Context<'_, LotusWindow>,
) -> Vec<MenuEntry> {
    let mut entries = vec![MenuEntry::Heading("Approved Content".into())];
    let scope = format!(
        "{}:{}:{}:{}",
        target.id.len(),
        target.id,
        target.created_unix_ms,
        target.epoch
    );
    if view.host.assets.is_empty() {
        let id = CommandId::new(format!("session.load-none.{scope}"));
        let registry = view.shared_commands.registry.clone();
        registry.update(cx, |r, cx| {
            r.register(
                CommandDescriptor::action(id.as_str(), "None Configured for This Host")
                    .enabled(false),
                |_, _, _| {},
                cx,
            )
            .expect("unique asset placeholder")
        });
        view.shared_commands.popup_ids.push(id.clone());
        entries.push(MenuEntry::Command(id));
    }
    let assets = view.host.assets.clone();
    for (index, asset) in assets.iter().enumerate() {
        let id = register_load_asset(view, target, &scope, index, asset, cx);
        entries.push(MenuEntry::Command(id));
    }
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::Command(GlobalCommand::Open.id().into()));
    entries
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
    cx: &App,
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
            view.workspace
                .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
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
            view.workspace
                .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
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
            view.workspace
                .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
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

/// Split keyboard operations (D3): commit against the invoked revision so
/// a newer layout is never overwritten by a stale key.
fn invoke_split(view: &mut LotusWindow, command: GlobalCommand, cx: &App) {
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

/// Gather one sync's descriptor facts from the host snapshot, child
/// panes and preference values.
pub(crate) fn command_inputs(view: &LotusWindow, cx: &App) -> CommandInputs {
    let values = view.preferences.read(cx).values();
    let mut facts = CommandFacts::default();
    if view.controller.is_some() {
        facts.insert(CommandFacts::STARTED);
    }
    if view.host.control {
        facts.insert(CommandFacts::CONTROL);
    }
    if values.sessions_open {
        facts.insert(CommandFacts::SESSIONS_OPEN);
    }
    if values.inspector_open {
        facts.insert(CommandFacts::INSPECTOR_OPEN);
    }
    if super::inspection_target(view, cx).is_some() {
        facts.insert(CommandFacts::HAS_INSPECTION_TARGET);
    }
    if super::split(view, cx) {
        facts.insert(CommandFacts::IN_SPLIT);
    }
    CommandInputs {
        facts,
        zoom: view.workspace.read(cx).zoom(),
        focused_screens: super::focused_screens(view, cx),
        inspector_tab: view.inspector.read(cx).tab(),
        sessions: view.host.sessions.clone(),
    }
}
pub(crate) fn sync_shared_commands(
    view: &mut LotusWindow,
    window: &mut Window,
    cx: &mut Context<'_, LotusWindow>,
) {
    let target = view.workspace.read(cx).focused_target();
    let inputs = command_inputs(view, cx);
    let registry = view.shared_commands.registry.clone();
    if view.shared_commands.target != target || view.shared_commands.session_ids.is_empty() {
        // menus.md: the consumer invalidates an open menu whose target was
        // replaced; its rows would otherwise name removed command IDs.
        let menu = view.shared_commands.menu.clone();
        if menu.read(cx).is_open() {
            menu.update(cx, |menu, cx| menu.dismiss(window, cx, true));
        }
        for id in view
            .shared_commands
            .session_ids
            .drain(..)
            .chain(view.shared_commands.popup_ids.drain(..))
        {
            registry.update(cx, |r, cx| r.remove(&id, cx));
        }
        for command in SessionCommand::ALL {
            let snapshot = target.clone();
            let owner = cx.weak_entity();
            let descriptor = command.descriptor(&inputs, snapshot.as_ref());
            view.shared_commands.session_ids.push(descriptor.id.clone());
            registry.update(cx, |r, cx| {
                r.register(
                    descriptor,
                    move |_, window, cx| {
                        drop(owner.update(cx, |view, cx| {
                            invoke_session(view, command, snapshot.as_ref(), window, cx)
                        }));
                    },
                    cx,
                )
                .expect("unique scoped session command")
            });
        }
        view.shared_commands.target = target.clone();
    }
    for command in GlobalCommand::ALL {
        let descriptor = command.descriptor(&inputs);
        registry.update(cx, |r, cx| {
            r.publish(descriptor, cx)
                .expect("registered global UI command")
        });
    }
    for command in SessionCommand::ALL {
        let descriptor = command.descriptor(&inputs, target.as_ref());
        registry.update(cx, |r, cx| {
            r.publish(descriptor, cx)
                .expect("registered session UI command")
        });
    }
    for command in [SessionCommand::Run, SessionCommand::Step] {
        let descriptor = command.focused_descriptor(&inputs, target.as_ref());
        registry.update(cx, |r, cx| {
            r.publish(descriptor, cx)
                .expect("registered focused session UI command")
        });
    }
    if cfg!(target_os = "macos") {
        let descriptors = registry.read(cx).descriptors();
        let state: Vec<_> = descriptors
            .iter()
            .filter(|descriptor| !view.shared_commands.popup_ids.contains(&descriptor.id))
            .cloned()
            .collect();
        if view.shared_commands.native_menu_state != state {
            view.shared_commands.native_menu_state = state;
            let mut menus =
                silvestris::menu::native_menus(&super::command_menus(view, cx), descriptors);
            menus.insert(2, silvestris::menu::native_edit_menu());
            cx.set_menus(menus);
        }
    }
}
