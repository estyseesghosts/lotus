//! Applying workspace and inspector intents to the window: pane and panel
//! state, the summaries and targets intents act on, and settings and
//! confirmation opening. Session-command IDs live in `descriptors`, with the
//! `SessionCommand` definition they are built from.

use gpui::{
    div, AnyElement, App, AppContext, Context, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled, Window,
};

use super::SessionCommand;
use crate::desktop_controller::Command;
use crate::desktop_controller::ControllerHandle;
use crate::desktop_preferences::DesktopPreferences;
use crate::inspection::Panel;
use crate::inspection::SessionTarget;
use crate::layout::{Pane, PaneState};
use crate::lotus_window::host_view::HostView;
use crate::lotus_window::selection::Selection;
use crate::lotus_window::shell_layout::ShellLayout;
use crate::lotus_window::small_button_helper;
use crate::lotus_window::status_model::StatusModel;
use crate::lotus_window::{ScreenLayout, Tone};
use crate::navigation_pane::NavigationPane;
use crate::workspace_pane::WorkspacePane;
use silvestris::alert::{Alert, AlertButton, AlertRole};
use silvestris::controls::ConfirmationFocus;
use silvestris::modal::{ModalResult, ModalScope, ModalSession};

use crate::session_tree;
use crate::theme;
use std::sync::Arc;

use lotus_protocol::debug::DebugCommand;
use lotus_session::supervisor::SessionKind;
use lotus_session::supervisor::SessionSummary;
use lotus_session::workspace::{self, Layout};

/// A failed `desktop.json` write that the user has not dismissed.
pub(crate) fn preferences_error(preferences: &DesktopPreferences) -> Option<SharedString> {
    let prefs = preferences;
    prefs.error_visible().then(|| {
        SharedString::from(format!(
            "Could not save desktop.json: {}",
            prefs.last_error().unwrap_or_default()
        ))
    })
}

pub(crate) fn render_preferences_error(
    message: SharedString,
    preferences: gpui::Entity<DesktopPreferences>,
    cx: &mut App,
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
                move |_, _, cx: &mut App| {
                    preferences.update(cx, |prefs, cx| prefs.dismiss_error(cx));
                    cx.notify(preferences.entity_id());
                },
            ),
        )
        .into_any_element()
}

/// Last inspector and Discord values the root reacted to, so a preference
/// write from any window applies pane and presence effects exactly once.
#[derive(Clone, PartialEq)]
pub(crate) struct PreferenceSnapshot {
    pub(crate) inspector_open: bool,
    pub(crate) inspector_width: f32,
    pub(crate) discord: DiscordKey,
}

/// The Discord inputs `Presence::configure` reads.
#[derive(Clone, PartialEq)]
pub(crate) struct DiscordKey {
    pub(crate) enabled: bool,
    pub(crate) hide_titles: bool,
    pub(crate) application_id: Option<String>,
}

impl PreferenceSnapshot {
    pub(crate) fn from_values(values: &crate::preferences::Preferences) -> Self {
        Self {
            inspector_open: values.inspector_open,
            inspector_width: values.inspector_width,
            discord: DiscordKey {
                enabled: values.discord_presence,
                hide_titles: values.discord_hide_titles,
                application_id: values.discord_application_id.clone(),
            },
        }
    }
}

pub(crate) fn pane_state(preferences: &DesktopPreferences, pane: Pane) -> PaneState {
    let values = preferences.values();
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

/// Send a controller command; a busy queue becomes a status error.
pub(crate) fn send(
    controller: Option<&ControllerHandle>,
    status: &mut StatusModel,
    command: Command,
) {
    let Some(controller) = controller else {
        return;
    };
    if let Err(error) = controller.commands.try_send(command) {
        status.report_error(format!("Controls busy: {error}"));
    }
}

/// Apply the inspector-panel intents that touch only the inspector and the
/// controller: command forwarding, inspection selection and panel jumps.
pub(crate) fn apply_inspector_intent(
    inspector: &mut crate::inspector::InspectorPane,
    controller: Option<&ControllerHandle>,
    status: &mut StatusModel,
    intent: &crate::inspector::InspectorIntent,
    cx: &mut Context<'_, crate::inspector::InspectorPane>,
) {
    use crate::inspector::InspectorIntent;
    match intent {
        InspectorIntent::Controller(command) => send(controller, status, command.clone()),
        InspectorIntent::SelectInspection(selection) => {
            if let Some(controller) = controller {
                controller.select_inspection(selection.clone());
            }
            cx.notify();
        }
        InspectorIntent::ChangeInspectionPage { .. } => {
            // Handled inside the pane; forwarded intents never reach here.
            cx.notify();
        }
        InspectorIntent::SetWatchpoint { target, address } => {
            let panel = inspector.breakpoints_panel();
            let location = crate::inspector::BreakpointLocation {
                address: *address,
                length: 1,
                kind: lotus_protocol::debug::BreakpointKind::Access,
            };
            panel.update(cx, |panel, cx| panel.jump_to(target, location, cx));
        }
        InspectorIntent::JumpToMemory { target: _, address } => {
            let panel = inspector.memory_panel();
            panel.update(cx, |panel, cx| panel.jump_to(Some(*address), cx));
        }
        _ => {}
    }
}

pub(crate) fn selected_summary<'a>(
    navigation: &NavigationPane,
    sessions: &'a [SessionSummary],
) -> Option<&'a SessionSummary> {
    let selected = navigation.selected();
    sessions.iter().find(|summary| summary.info.id == selected)
}

/// The focused console's summary, cloned from the root session list.
pub(crate) fn focused_summary(
    workspace: &WorkspacePane,
    sessions: &[SessionSummary],
) -> Option<SessionSummary> {
    let target = workspace.focused_target()?;
    sessions.iter().find(|s| s.info.id == target.id).cloned()
}

pub(crate) fn presented_summary<'a>(
    workspace: &WorkspacePane,
    navigation: &NavigationPane,
    sessions: &'a [SessionSummary],
) -> Option<&'a SessionSummary> {
    workspace
        .focused_target()
        .as_ref()
        .and_then(|target| sessions.iter().find(|s| s.info.id == target.id))
        .or_else(|| selected_summary(navigation, sessions))
}

pub(in crate::lotus_window) fn inspection_target(
    shell: &ShellLayout,
    workspace: &WorkspacePane,
    host: &HostView,
    navigation: &NavigationPane,
    selection: &Selection,
) -> Option<SessionTarget> {
    if super::super::shared_shell::shared_inspector_target(shell, workspace, host, navigation)
        .as_deref()
        != Some(selection.inspected())
    {
        return None;
    }
    host.sessions
        .iter()
        .find(|s| s.info.id == selection.inspected())
        .map(SessionTarget::from_summary)
}

/// The Screens control reflects the focused console's committed layout.
pub(crate) fn focused_screens(workspace: &WorkspacePane) -> ScreenLayout {
    match crate::workspace_pane::focused_screens(workspace) {
        Some(workspace::ScreenLayout::SideBySide) => ScreenLayout::SideBySide,
        _ => ScreenLayout::Stacked,
    }
}

/// Commit a screen arrangement for the focused viewport.
pub(crate) fn set_focused_screens(
    workspace: &mut gpui::Entity<WorkspacePane>,
    screens: ScreenLayout,
    cx: &mut App,
) {
    let screens = match screens {
        ScreenLayout::Stacked => workspace::ScreenLayout::Stacked,
        ScreenLayout::SideBySide => workspace::ScreenLayout::SideBySide,
    };
    workspace.update(cx, |pane, cx| {
        crate::workspace_pane::set_focused_screens(pane, screens, cx)
    });
}

pub(crate) fn split(workspace: &WorkspacePane) -> bool {
    matches!(workspace.acknowledged().layout, Layout::Split { .. })
}

/// Assign, unassign or replace from the controller list; refusals go to the error bar.
pub(crate) fn assign_controller(
    controller: Option<&ControllerHandle>,
    status: &mut StatusModel,
    device: lotus_input::DeviceId,
    session: &Option<String>,
    mode: lotus_input::router::AssignMode,
) {
    let Some(controller) = controller else {
        return;
    };
    if let Err(error) = controller.input().assign(device, session.as_deref(), mode) {
        status.report_error(format!("Controller: {error}"));
    }
}

pub(crate) fn input_routing(
    controller: Option<&ControllerHandle>,
) -> Option<Arc<crate::input_routing::InputRouting>> {
    controller.map(|controller| controller.input().clone())
}

/// Open (or focus) the one Settings window on `target` (lotus#53).
pub(crate) fn open_settings(
    controller: Option<&ControllerHandle>,
    control: bool,
    mcp_line: &'static str,
    target: crate::settings_window::Target,
    cx: &mut App,
) {
    let host = controller.map(|c| c.host().clone());
    let inputs = crate::settings_window::RootInputs::new(
        input_routing(controller),
        crate::settings_window::RootStatus::new(
            crate::settings_window::McpStatusText::new(mcp_line),
            controller.map(|c| c.presence.status()).unwrap_or_default(),
        ),
    );
    cx.defer(move |cx| crate::settings_window::open(cx, host, control, inputs, target));
}

/// Parse and validate a clipboard debug command, mapping every failure
/// to the text the error bar shows.
pub(crate) fn parse_debug_json(text: &str) -> Result<DebugCommand, String> {
    if text.len() > 65536 {
        return Err("Command exceeds 64 KiB".into());
    }
    let command = serde_json::from_str::<DebugCommand>(text).map_err(|error| error.to_string())?;
    command.validate().map_err(|error| error.to_string())?;
    Ok(command)
}

/// A session or debug action deferred behind a confirmation sheet.
#[derive(Clone)]
pub(crate) enum ConfirmationAction {
    Session(SessionCommand),
    Debug {
        panel: Panel,
        command: Box<DebugCommand>,
        label: &'static str,
        warning: &'static str,
    },
}

/// Confirmation label/warning for destructive debug commands; `None`
/// dispatches immediately through `debug_command`.
pub(crate) fn debug_confirmation_text(
    command: &DebugCommand,
    panel: Panel,
) -> Option<(&'static str, &'static str)> {
    Some(match command {
        DebugCommand::SaveState { .. } if panel == Panel::States => {
            ("Save state", "A checkpoint with this name will be replaced.")
        }
        DebugCommand::LoadState { .. } if panel == Panel::States => {
            ("Restore state", "The saved checkpoint will replace the guest's current state.")
        }
        DebugCommand::CitraceStart => (
            "Record CiTrace",
            "The recording uses the reserved CiTrace checkpoint and replaces the previous trace when finished.",
        ),
        DebugCommand::CitraceReplay => (
            "Replay CiTrace",
            "Replay restores the paired checkpoint and replaces the current guest state.",
        ),
        DebugCommand::InstallCia { .. } => (
            "Install CIA",
            "The approved title will be installed into this guest's storage.",
        ),
        DebugCommand::SystemRegenerate { .. } => (
            "Regenerate system data",
            "This rewrites persistent guest system identifiers.",
        ),
        DebugCommand::ContentTransform { .. } => (
            "Transform content",
            "This creates an artifact from the approved content and may consume disk space.",
        ),
        DebugCommand::BootHomeMenu { .. } => (
            "Boot HOME Menu",
            "The current guest will be replaced by the HOME Menu.",
        ),
        DebugCommand::CheatRemove { .. } => ("Remove cheat", "The selected cheat will be removed from the guest's cheat list."),
        _ => return None,
    })
}

/// Present a confirmation sheet for a session or debug action. `on_result`
/// runs with the cancelled flag once the sheet closes.
#[expect(
    clippy::too_many_arguments,
    reason = "one argument per owner the sheet reads; bundling them is the banned context struct"
)]
pub(crate) fn open_confirmation(
    sessions: &[SessionSummary],
    control: bool,
    workspace: &mut gpui::Entity<WorkspacePane>,
    command: &ConfirmationAction,
    target: &SessionTarget,
    window: &mut Window,
    on_result: impl Fn(bool, &mut App) + 'static,
    cx: &mut App,
) {
    let Some(summary) = target.resolve(sessions) else {
        return;
    };
    if !control {
        return;
    }
    let name = session_tree::session_label(&summary.info);
    let primary = matches!(summary.info.kind, SessionKind::Primary { .. });
    let Some(Confirmation {
        title,
        message,
        action: action_label,
    }) = confirmation_text(command, &name, primary)
    else {
        return;
    };
    workspace.update(cx, |pane, _| crate::workspace_pane::release_input(pane));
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
            on_result(result.cancelled, cx);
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
    cx.defer(
        move |cx| match handle.update(cx, |_, window, cx| focus.focus_cancel(window, cx)) {
            Ok(()) | Err(_) => {}
        },
    );
}

/// Title, message and action label for a confirmation (D5).
struct Confirmation {
    title: String,
    message: &'static str,
    action: &'static str,
}

/// Title/message/action label for a confirmation (D5).
fn confirmation_text(
    command: &ConfirmationAction,
    name: &str,
    primary: bool,
) -> Option<Confirmation> {
    let (title, message, action) = match command {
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
    };
    Some(Confirmation {
        title,
        message,
        action,
    })
}
