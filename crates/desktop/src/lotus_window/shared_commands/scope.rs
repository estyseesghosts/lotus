//! Scope and target resolution. A command ID names the session, card, panel or
//! global scope it applies to; resolving an id back to a live session checks
//! creation time and epoch so a stale projection cannot act on a replacement.

use gpui::{
    div, AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement, Rgba,
    SharedString, Styled, Window,
};
use silvestris::core::command::CommandId;

use super::command_inputs::{CommandFacts, CommandInputs};
use super::{GlobalCommand, SessionCommand};
use crate::inspection::SessionTarget;
use crate::lotus_window::small_button_helper;
use crate::lotus_window::{LotusWindow, Tone};
use crate::theme;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use lotus_protocol::debug::DebugCommand as D;
use lotus_session::supervisor::SessionSummary;
use lotus_session::workspace::{self, Layout};
use serde_json::Value;

use crate::desktop_controller::Command;
use crate::inspection::Panel;
use crate::layout::{Pane, PaneState};
use crate::lotus_window::ScreenLayout;
use lotus_session::supervisor::SessionKind;

impl SessionCommand {
    /// Stable keyboard-bound identity for the focused-session command (R1):
    /// resolves its target at invoke time, unlike the per-target IDs.
    pub(in crate::lotus_window) fn focused_id(self) -> CommandId {
        CommandId::new(format!("session.focused.{}", self.key()))
    }

    /// Descriptor for the focused command: same label/enabled resolution as
    /// the per-target descriptor for the currently focused session.
    pub(in crate::lotus_window) fn focused_descriptor(
        self,
        inputs: &CommandInputs,
        target: Option<&SessionTarget>,
    ) -> silvestris::core::command::CommandDescriptor {
        let mut descriptor = self.descriptor(inputs, target);
        descriptor.id = self.focused_id();
        if matches!(self, Self::Run | Self::Step) {
            descriptor.shortcut = Some(match self {
                Self::Run => "space".into(),
                _ => ".".into(),
            });
        }
        descriptor
    }

    pub(crate) fn id(self, target: Option<&SessionTarget>) -> CommandId {
        CommandId::new(match target {
            Some(t) => format!(
                "session.{}.{}:{}:{}:{}",
                self.key(),
                t.id.len(),
                t.id,
                t.created_unix_ms,
                t.epoch
            ),
            None => format!("session.{}.none", self.key()),
        })
    }
}

impl LotusWindow {
    /// Gather one sync's descriptor facts from the host snapshot, child
    /// panes and preference values.
    pub(in crate::lotus_window) fn command_inputs(&self, cx: &App) -> CommandInputs {
        let values = self.preferences.read(cx).values();
        let mut facts = CommandFacts::default();
        if self.controller.is_some() {
            facts.insert(CommandFacts::STARTED);
        }
        if self.host.control {
            facts.insert(CommandFacts::CONTROL);
        }
        if values.sessions_open {
            facts.insert(CommandFacts::SESSIONS_OPEN);
        }
        if values.inspector_open {
            facts.insert(CommandFacts::INSPECTOR_OPEN);
        }
        if inspection_target(self, cx).is_some() {
            facts.insert(CommandFacts::HAS_INSPECTION_TARGET);
        }
        if split(self, cx) {
            facts.insert(CommandFacts::IN_SPLIT);
        }
        CommandInputs {
            facts,
            zoom: self.workspace.read(cx).zoom(),
            focused_screens: focused_screens(self, cx),
            inspector_tab: self.inspector.read(cx).tab(),
            sessions: self.host.sessions.clone(),
        }
    }

    pub(in crate::lotus_window) fn sync_shared_commands(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let target = self.workspace.read(cx).focused_target();
        let inputs = self.command_inputs(cx);
        let registry = self.shared_commands.registry.clone();
        if self.shared_commands.target != target || self.shared_commands.session_ids.is_empty() {
            // menus.md: the consumer invalidates an open menu whose target was
            // replaced; its rows would otherwise name removed command IDs.
            let menu = self.shared_commands.menu.clone();
            if menu.read(cx).is_open() {
                menu.update(cx, |menu, cx| menu.dismiss(window, cx, true));
            }
            for id in self
                .shared_commands
                .session_ids
                .drain(..)
                .chain(self.shared_commands.popup_ids.drain(..))
            {
                registry.update(cx, |r, cx| r.remove(&id, cx));
            }
            for command in SessionCommand::ALL {
                let snapshot = target.clone();
                let owner = cx.weak_entity();
                let descriptor = command.descriptor(&inputs, snapshot.as_ref());
                self.shared_commands.session_ids.push(descriptor.id.clone());
                registry.update(cx, |r, cx| {
                    r.register(
                        descriptor,
                        move |_, window, cx| {
                            let _ = owner.update(cx, |view, cx| {
                                view.invoke_session(command, snapshot.as_ref(), window, cx)
                            });
                        },
                        cx,
                    )
                    .expect("unique scoped session command")
                });
            }
            self.shared_commands.target = target.clone();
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
                .filter(|descriptor| !self.shared_commands.popup_ids.contains(&descriptor.id))
                .cloned()
                .collect();
            if self.shared_commands.native_menu_state != state {
                self.shared_commands.native_menu_state = state;
                let mut menus =
                    silvestris::menu::native_menus(&self.command_menus(cx), descriptors);
                menus.insert(2, silvestris::menu::native_edit_menu());
                cx.set_menus(menus);
            }
        }
    }

    pub(in crate::lotus_window) fn session_command_id(
        &self,
        command: SessionCommand,
        cx: &App,
    ) -> CommandId {
        command.id(self.workspace.read(cx).focused_target().as_ref())
    }

    pub(in crate::lotus_window) fn card_is_mounted(&self, name: &str) -> bool {
        self.host.sessions.iter().any(
            |summary| matches!(&summary.info.kind, SessionKind::Primary { card } if card == name),
        )
    }
}

/// A failed `desktop.json` write that the user has not dismissed.
pub(crate) fn preferences_error(view: &LotusWindow, cx: &App) -> Option<SharedString> {
    let prefs = view.preferences.read(cx);
    prefs.error_visible().then(|| {
        SharedString::from(format!(
            "Could not save desktop.json: {}",
            prefs.last_error().unwrap_or_default()
        ))
    })
}

pub(crate) fn render_preferences_error(
    message: SharedString,
    cx: &mut Context<'_, LotusWindow>,
) -> AnyElement {
    let theme = theme::palette(cx);
    div()
        .id("preferences-save-error")
        .debug_selector(|| "preferences-save-error".into())
        .flex_none()
        .flex()
        .items_center()
        .gap(crate::ui_scale::ui_px(8.0, cx))
        .px(crate::ui_scale::ui_px(12.0, cx))
        .py(crate::ui_scale::ui_px(6.0, cx))
        .bg(theme.error)
        .text_color(theme.primary_text)
        .child(
            div()
                .flex_1()
                .text_size(crate::ui_scale::font_px(12.0, cx))
                .child(message),
        )
        .child(
            small_button_helper("preferences-save-dismiss", "Dismiss", Tone::Plain, true).on_click(
                cx.listener(|view, _, _, cx| {
                    view.preferences
                        .update(cx, |prefs, cx| prefs.dismiss_error(cx));
                    cx.notify();
                }),
            ),
        )
        .into_any_element()
}

pub(crate) fn pane_state(view: &LotusWindow, pane: Pane, cx: &App) -> PaneState {
    let values = view.preferences.read(cx).values();
    match pane {
        Pane::Sessions => PaneState {
            open: values.sessions_open,
            width: values.sessions_width,
        },
        Pane::Inspector => PaneState {
            open: values.inspector_open,
            width: values.inspector_width,
        },
    }
}

pub(crate) fn set_pane(
    view: &mut LotusWindow,
    pane: Pane,
    state: PaneState,
    cx: &mut Context<'_, LotusWindow>,
) {
    if pane == Pane::Inspector {
        if state.open {
            view.workspace
                .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
        }
        if !state.open && view.shell.close_inspect_tile() {
            view.send(Command::Inspect(None));
        }
    }
    let was_open = pane_state(view, pane, cx).open;
    view.preferences.update(cx, |prefs, cx| {
        prefs.mutate(cx, |store| {
            let values = &mut store.values;
            match pane {
                Pane::Sessions => {
                    values.sessions_open = state.open;
                    values.sessions_width = state.width;
                }
                Pane::Inspector => {
                    values.inspector_open = state.open;
                    values.inspector_width = state.width;
                }
            }
        });
    });
    if pane == Pane::Inspector {
        if let Some(controller) = &view.controller {
            controller.inspector.store(state.open, Ordering::Release);
        }
    }
    if state.open && !was_open {
        view.shell.recent = pane;
    }
}

/// Show a pane expanded. A pane drawn as its rail only for lack of space
/// becomes the most recent one, so the other pane yields instead.
pub(crate) fn open_pane(view: &mut LotusWindow, pane: Pane, cx: &mut Context<'_, LotusWindow>) {
    let state = PaneState {
        open: true,
        ..pane_state(view, pane, cx)
    };
    set_pane(view, pane, state, cx);
    view.shell.recent = pane;
}

pub(crate) fn close_pane(view: &mut LotusWindow, pane: Pane, cx: &mut Context<'_, LotusWindow>) {
    let state = PaneState {
        open: false,
        ..pane_state(view, pane, cx)
    };
    set_pane(view, pane, state, cx);
}

/// Toggle the saved preference in Silvestris, including when space hides a pane.
pub(crate) fn toggle_pane(
    view: &mut LotusWindow,
    pane: Pane,
    _window: &Window,
    cx: &mut Context<'_, LotusWindow>,
) {
    let shown = pane_state(view, pane, cx).open;
    if shown {
        close_pane(view, pane, cx);
    } else {
        open_pane(view, pane, cx);
    }
}

pub(crate) fn split(view: &LotusWindow, cx: &App) -> bool {
    matches!(
        view.workspace.read(cx).acknowledged().layout,
        Layout::Split { .. }
    )
}

/// Open (or, if already open for it, close) the floating inspector of a tile's
/// session. Never selects it, so audio focus and the gauges' selection stay put.
pub(crate) fn toggle_tile_inspector(
    view: &mut LotusWindow,
    session: &str,
    cx: &mut Context<'_, LotusWindow>,
) {
    let inspector_open = view.preferences.read(cx).values().inspector_open;
    let next = view.shell.toggle_tile_inspector(session, inspector_open);
    view.send(Command::Inspect(next.clone()));
    set_pane(
        view,
        Pane::Inspector,
        PaneState {
            open: next.is_some(),
            ..pane_state(view, Pane::Inspector, cx)
        },
        cx,
    );
}

/// Open the inspector pane for a view the pane has chosen (H4 moves
/// the split/overlay decision to ShellLayout).
pub(crate) fn reveal_inspector(
    view: &mut LotusWindow,
    _panel: Panel,
    cx: &mut Context<'_, LotusWindow>,
) {
    let focused = view.workspace.read(cx).keyboard_target();
    let inspector_open = view.preferences.read(cx).values().inspector_open;
    // In a split the focused tile's floating inspector; the docked
    // pane state stays as saved.
    let reveal = view
        .shell
        .reveal_inspector(&super::super::shell_layout::RevealInputs {
            in_split: split(view, cx),
            focused_tile: focused.as_deref(),
            inspector_open,
        });
    match reveal {
        super::super::shell_layout::Reveal::FloatingToggle(session) => {
            toggle_tile_inspector(view, &session, cx);
            open_pane(view, Pane::Inspector, cx);
        }
        super::super::shell_layout::Reveal::OpenPane => open_pane(view, Pane::Inspector, cx),
        super::super::shell_layout::Reveal::Nothing => {}
    }
}

/// Select an inspector view and make sure the panel shows it.
pub(crate) fn show_panel(view: &mut LotusWindow, panel: Panel, cx: &mut Context<'_, LotusWindow>) {
    let pane = view.inspector.clone();
    pane.update(cx, |pane, cx| pane.choose_and_persist(panel, cx));
    reveal_inspector(view, panel, cx);
}

/// Apply one workspace-pane intent.
pub(crate) fn apply_workspace_intent(
    view: &mut LotusWindow,
    intent: &crate::workspace_pane::WorkspaceIntent,
    cx: &mut Context<'_, LotusWindow>,
) {
    use crate::workspace_pane::WorkspaceIntent;
    match intent {
        WorkspaceIntent::Controller(command) => view.send(command.clone()),
        WorkspaceIntent::VisibleSessions(sessions) => {
            if let Some(controller) = &view.controller {
                controller.set_visible_sessions(sessions.clone());
            }
        }
        WorkspaceIntent::ToggleTileInspector(session) => toggle_tile_inspector(view, session, cx),
        WorkspaceIntent::ReportError(message) => {
            view.status.report_error(message.clone());
            cx.notify();
        }
        WorkspaceIntent::FocusedConsoleChanged(focused) => {
            if view.workspace.read(cx).keyboard_target().as_deref() == focused.as_deref() {
                cx.notify();
            }
        }
    }
}

/// Apply one inspector-panel intent. Each variant maps onto the window
/// behaviour the panel used to call directly.
pub(crate) fn apply_inspector_intent(
    view: &mut LotusWindow,
    intent: &crate::inspector::InspectorIntent,
    cx: &mut Context<'_, LotusWindow>,
) {
    use crate::inspector::InspectorIntent;
    match intent {
        InspectorIntent::Debug {
            target,
            panel,
            command,
        }
        | InspectorIntent::DebugConfirm {
            target,
            panel,
            command,
        } => {
            // The old dispatch path: destructive commands confirm first.
            let (target, panel, command) = (target.clone(), *panel, command.clone());
            super::super::shared_navigation::defer_on_window(view, cx, move |view, window, cx| {
                view.dispatch_inspector_command(&target, panel, command, window, cx)
            });
        }
        InspectorIntent::Controller(command) => view.send(command.clone()),
        InspectorIntent::SelectInspection(selection) => {
            if let Some(controller) = &view.controller {
                controller.select_inspection(selection.clone());
            }
            cx.notify();
        }
        InspectorIntent::ChangeInspectionPage { .. } => {
            // Handled inside the pane; forwarded intents never reach here.
            cx.notify();
        }
        InspectorIntent::ShowPanel(panel) => show_panel(view, *panel, cx),
        InspectorIntent::OpenUtilities(point) => {
            let point = *point;
            super::super::shared_navigation::defer_on_window(view, cx, move |view, window, cx| {
                view.open_inspector_utilities_at(point, window, cx)
            });
        }
        InspectorIntent::OpenTrace => {
            // `open_trace` needs `&mut Window`; the intent closure has
            // none, so the window is reached through the stored handle.
            super::super::shared_navigation::defer_on_window(view, cx, |view, window, cx| {
                view.open_trace(window, cx)
            });
        }
        InspectorIntent::SetWatchpoint { target, address } => {
            let panel = view.inspector.read(cx).breakpoints_panel();
            let location = crate::inspector::BreakpointLocation {
                address: *address,
                length: 1,
                kind: lotus_protocol::debug::BreakpointKind::Access,
            };
            panel.update(cx, |panel, cx| panel.jump_to(target, location, cx));
        }
        InspectorIntent::JumpToMemory { target: _, address } => {
            let panel = view.inspector.read(cx).memory_panel();
            panel.update(cx, |panel, cx| panel.jump_to(Some(*address), cx));
        }
    }
}

pub(crate) fn debug_command(
    view: &mut LotusWindow,
    target: &Option<SessionTarget>,
    panel: Panel,
    command: D,
    cx: &mut Context<'_, LotusWindow>,
) {
    let Some(target) = target.as_ref().filter(|target| {
        target.resolve(&view.host.sessions).is_some()
            && inspection_target(view, cx).as_ref() == Some(*target)
    }) else {
        return;
    };
    if let (Panel::Gpu, D::GpuDraw { draw }) = (panel, &command) {
        let target = target.clone();
        let draw = *draw;
        view.inspector.update(cx, |pane, _| {
            pane.inspector_state_mut()
                .panel_mut(&target, panel)
                .selected_draw = Some(draw);
        });
    }
    let target = target.clone();
    if panel == Panel::Result {
        let pane = view.inspector.clone();
        pane.update(cx, |pane, cx| pane.choose(Panel::Result, cx));
    }
    view.send(Command::DebugAt {
        target,
        panel,
        command,
    });
}

pub(crate) fn run_clipboard_command(
    view: &mut LotusWindow,
    target: &Option<SessionTarget>,
    window: &mut Window,
    cx: &mut Context<'_, LotusWindow>,
) {
    let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
        return;
    };
    if text.len() > 65536 {
        view.status.report_error("Command exceeds 64 KiB".into());
        return;
    }
    match serde_json::from_str::<D>(&text) {
        Ok(command) => match command.validate() {
            Ok(()) => {
                if let Some(target) = target {
                    view.dispatch_inspector_command(target, Panel::Result, command, window, cx);
                }
            }

            Err(error) => view.status.report_error(error.into()),
        },
        Err(error) => view.status.report_error(error.to_string()),
    }
}

pub(crate) fn selected_summary<'a>(view: &'a LotusWindow, cx: &App) -> Option<&'a SessionSummary> {
    let selected = view.navigation.read(cx).selected().to_string();
    view.host
        .sessions
        .iter()
        .find(|summary| summary.info.id == selected)
}

/// What the single renderer shows: the focused tile, or the selection before the
/// first committed workspace arrives.
/// The focused console's summary, cloned from the root session list.
pub(crate) fn focused_summary(view: &LotusWindow, cx: &App) -> Option<SessionSummary> {
    let target = view.workspace.read(cx).focused_target()?;
    view.host
        .sessions
        .iter()
        .find(|s| s.info.id == target.id)
        .cloned()
}

pub(crate) fn presented_summary<'a>(view: &'a LotusWindow, cx: &App) -> Option<&'a SessionSummary> {
    view.workspace
        .read(cx)
        .focused_target()
        .as_ref()
        .and_then(|target| view.host.sessions.iter().find(|s| s.info.id == target.id))
        .or_else(|| selected_summary(view, cx))
}

pub(crate) fn inspection_target(view: &LotusWindow, cx: &App) -> Option<SessionTarget> {
    if super::super::shared_shell::shared_inspector_target(view, cx).as_deref()
        != Some(view.selection.inspected())
    {
        return None;
    }
    view.host
        .sessions
        .iter()
        .find(|s| s.info.id == view.selection.inspected())
        .map(SessionTarget::from_summary)
}

/// The Screens control reflects the focused console's committed layout.
pub(crate) fn focused_screens(view: &LotusWindow, cx: &App) -> ScreenLayout {
    match crate::workspace_pane::focused_screens(view.workspace.read(cx)) {
        Some(workspace::ScreenLayout::SideBySide) => ScreenLayout::SideBySide,
        _ => ScreenLayout::Stacked,
    }
}

/// Commit a screen arrangement for the focused viewport.
pub(crate) fn set_focused_screens(
    view: &mut LotusWindow,
    screens: ScreenLayout,
    cx: &mut Context<'_, LotusWindow>,
) {
    let screens = match screens {
        ScreenLayout::Stacked => workspace::ScreenLayout::Stacked,
        ScreenLayout::SideBySide => workspace::ScreenLayout::SideBySide,
    };
    view.workspace.update(cx, |pane, cx| {
        crate::workspace_pane::set_focused_screens(pane, screens, cx)
    });
}

/// A `lotus.desktop.*` value from `desktop.json` (default when unset or unknown).
pub(crate) fn preference(view: &LotusWindow, key: &str, cx: &App) -> Value {
    let field = key.strip_prefix("lotus.desktop.").unwrap_or(key);
    serde_json::to_value(view.preferences.read(cx).values())
        .ok()
        .and_then(|values| values.get(field).cloned())
        .unwrap_or_default()
}

/// Change one `lotus.desktop.*` value after checking it against the registry, save
/// `desktop.json` and apply it. Rich Presence stays off while the application ID is
/// unusable, as the popover it replaces did.
pub(crate) fn set_preference(
    view: &mut LotusWindow,
    key: &str,
    value: Value,
    cx: &mut Context<'_, LotusWindow>,
) {
    let Some(descriptor) = lotus_settings::Registry::builtin().get(key) else {
        return;
    };
    if descriptor.validate(&value).is_err() {
        return;
    }
    if key == "lotus.desktop.discord_presence"
        && value == Value::Bool(true)
        && crate::presence::application_id(view.preferences.read(cx).values()).is_none()
    {
        return;
    }
    let field = key.strip_prefix("lotus.desktop.").unwrap_or(key);
    let Ok(Value::Object(mut values)) = serde_json::to_value(view.preferences.read(cx).values())
    else {
        return;
    };
    values.insert(field.to_string(), value);
    let Ok(updated) = serde_json::from_value(Value::Object(values)) else {
        return;
    };
    view.preferences.update(cx, |prefs, cx| {
        prefs.mutate(cx, |store| {
            store.values = updated;
        });
    });
    if key.starts_with("lotus.desktop.inspector_") {
        set_pane(
            view,
            Pane::Inspector,
            pane_state(view, Pane::Inspector, cx),
            cx,
        );
    }
    publish_presence(view, cx);
    cx.notify();
}

/// Rich Presence connection state for the Settings window: colour and text.
pub(crate) fn presence_line(
    view: &LotusWindow,
    theme: theme::Palette,
    cx: &App,
) -> Option<(Rgba, String)> {
    if !view.preferences.read(cx).values().discord_presence {
        return None;
    }
    let status = view
        .controller
        .as_ref()
        .map(|controller| controller.presence.status())
        .unwrap_or_default();
    Some(match status {
        crate::presence::Status::Off => (theme.text_muted, "Starting…".to_string()),
        crate::presence::Status::Waiting(_) => {
            (theme.warning, "Discord not reachable; retrying".to_string())
        }
        crate::presence::Status::Shown(None) => {
            (theme.success, "Connected · nothing loaded".to_string())
        }
        crate::presence::Status::Shown(Some(activity)) => {
            (theme.success, format!("Connected · {}", activity.details))
        }
    })
}

pub(crate) fn publish_presence(view: &LotusWindow, cx: &App) {
    if let Some(controller) = &view.controller {
        controller
            .presence
            .configure(view.preferences.read(cx).values());
    }
}

/// Assign, unassign or replace from the controller list; refusals go to the error bar.
pub(crate) fn assign_controller(
    view: &mut LotusWindow,
    device: lotus_input::DeviceId,
    session: &Option<String>,
    replace: bool,
) {
    let Some(controller) = &view.controller else {
        return;
    };
    if let Err(error) = controller
        .input()
        .assign(device, session.as_deref(), replace)
    {
        view.status.report_error(format!("Controller: {error}"));
    }
}

pub(crate) fn input_routing(view: &LotusWindow) -> Option<Arc<crate::input_routing::InputRouting>> {
    view.controller
        .as_ref()
        .map(|controller| controller.input().clone())
}

/// Open (or focus) the one Settings window on `target` (lotus#53).
pub(crate) fn open_settings(
    view: &mut LotusWindow,
    target: crate::settings_window::Target,
    cx: &mut Context<'_, LotusWindow>,
) {
    let host = view.controller.as_ref().map(|c| c.host().clone());
    let lotus = cx.weak_entity();
    let control = view.host.control;
    cx.defer(move |cx| crate::settings_window::open(cx, lotus, host, control, target));
}
