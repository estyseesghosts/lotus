//! Pure command routing: every `GlobalCommand`/`SessionCommand` maps
//! to a `RootAction` before anything mutates. The root applies the
//! action (window, workspace, preferences, controller) in `dispatch`.

use lotus_session::supervisor::SessionSummary;

use super::{GlobalCommand, SessionCommand};
use crate::desktop_controller::Command;
use crate::inspection::{Panel, SessionTarget};
use crate::layout::Pane;
use crate::lotus_window::ScreenLayout;
use crate::workspace_pane::Zoom;

/// What invoking a command should do, decided without touching state.
#[must_use]
pub(super) enum RootAction {
    /// Nothing (unresolvable target); the caller does not even release input.
    None,
    /// Toggle a pane's saved open state.
    TogglePane(Pane),
    /// Open the global Settings window.
    OpenSettings,
    /// Request application quit.
    Quit,
    /// Open content for the focused activity, or a new session.
    OpenContent,
    /// Open the trace picker.
    OpenTrace,
    /// Show an inspector panel.
    ShowPanel(Panel),
    /// Windows-only debug surfaces.
    #[cfg(windows)]
    WindowsDebug(GlobalCommand),
    /// Minimize the window.
    Minimize,
    /// Toggle the native window zoom.
    ZoomWindow,
    /// Show the keyboard shortcuts sheet.
    KeyboardHelp,
    /// Advance the workspace zoom.
    ZoomNext,
    /// Flip the focused viewport's screen arrangement.
    ScreensNext,
    /// Set the workspace zoom.
    SetZoom(Zoom),
    /// Set the focused viewport's screen arrangement.
    SetScreens(ScreenLayout),
    /// Switch/advance the inspector view (the pane resolves at apply time).
    Inspector(GlobalCommand),
    /// Apply a split operation (the workspace resolves at apply time).
    Split(GlobalCommand),
    /// Move focus to the next control.
    FocusNext,
    /// Move focus to the previous control.
    FocusPrevious,
    /// Return focus to the focused console.
    FocusConsole,
    /// Send a controller command (play/pause/step).
    Controller(Command),
    /// Open the load-content menu for this session.
    OpenLoadMenu(SessionTarget),
    /// Confirm a destructive session action behind a sheet.
    ConfirmSession(SessionCommand, SessionTarget),
}

/// Map a global command to its root action. Static: no variant depends
/// on current state (state-dependent commands name the operation and
/// resolve it when the root applies the action).
pub(super) fn route_global(command: GlobalCommand) -> RootAction {
    match command {
        GlobalCommand::Sidebar => RootAction::TogglePane(Pane::Sessions),
        GlobalCommand::Inspector => RootAction::TogglePane(Pane::Inspector),
        GlobalCommand::Settings => RootAction::OpenSettings,
        GlobalCommand::Quit => RootAction::Quit,
        GlobalCommand::Open => RootAction::OpenContent,
        GlobalCommand::OpenTrace => RootAction::OpenTrace,
        GlobalCommand::DebuggerCommands => RootAction::ShowPanel(Panel::Commands),
        GlobalCommand::Gdb => RootAction::ShowPanel(Panel::Gdb),
        #[cfg(windows)]
        GlobalCommand::Investigations
        | GlobalCommand::RegressionHistory
        | GlobalCommand::RecordTest => RootAction::WindowsDebug(command),
        GlobalCommand::Minimize => RootAction::Minimize,
        GlobalCommand::ZoomWindow => RootAction::ZoomWindow,
        GlobalCommand::Keyboard => RootAction::KeyboardHelp,
        GlobalCommand::ZoomNext => RootAction::ZoomNext,
        GlobalCommand::ScreensNext => RootAction::ScreensNext,
        GlobalCommand::Zoom(zoom) => RootAction::SetZoom(zoom),
        GlobalCommand::Screens(layout) => RootAction::SetScreens(layout),
        GlobalCommand::InspectorView(_)
        | GlobalCommand::InspectorPrev
        | GlobalCommand::InspectorNext => RootAction::Inspector(command),
        GlobalCommand::SplitColumns
        | GlobalCommand::SplitRows
        | GlobalCommand::SplitSwap
        | GlobalCommand::SplitUntileUnfocused
        | GlobalCommand::SplitShrink
        | GlobalCommand::SplitGrow
        | GlobalCommand::SplitEqualize => RootAction::Split(command),
        GlobalCommand::FocusNext => RootAction::FocusNext,
        GlobalCommand::FocusPrevious => RootAction::FocusPrevious,
        GlobalCommand::FocusConsole => RootAction::FocusConsole,
    }
}

/// Map a session command for `target` against the current session list.
/// An unresolvable target routes to `None`, mirroring the old guards.
pub(super) fn route_session(
    command: SessionCommand,
    target: Option<&SessionTarget>,
    sessions: &[SessionSummary],
) -> RootAction {
    let Some(target) = target else {
        return RootAction::None;
    };
    let Some(summary) = target.resolve(sessions) else {
        return RootAction::None;
    };
    let id = summary.info.id.clone();
    match command {
        SessionCommand::Run => RootAction::Controller(if summary.telemetry.playing {
            Command::Pause(id)
        } else {
            Command::Play(id)
        }),
        SessionCommand::Step => RootAction::Controller(Command::Step(id)),
        SessionCommand::Load => RootAction::OpenLoadMenu(target.clone()),
        SessionCommand::Reset | SessionCommand::Stop => {
            RootAction::ConfirmSession(command, target.clone())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lotus_session::supervisor::{SessionInfo, SessionKind};
    use lotus_session::telemetry::Telemetry;

    fn summary(playing: bool) -> SessionSummary {
        let mut telemetry = Telemetry::new();
        telemetry.playing = playing;
        SessionSummary {
            info: SessionInfo {
                id: "session-a".into(),
                kind: SessionKind::Primary { card: "dev".into() },
                asset: Some("demo.3dsx".into()),
                created_unix_ms: 7,
            },
            telemetry,
        }
    }

    fn expected_global(command: GlobalCommand, action: &RootAction) {
        match (command, action) {
            (GlobalCommand::Sidebar, RootAction::TogglePane(Pane::Sessions)) => {}
            (GlobalCommand::Inspector, RootAction::TogglePane(Pane::Inspector)) => {}
            (GlobalCommand::Settings, RootAction::OpenSettings) => {}
            (GlobalCommand::Quit, RootAction::Quit) => {}
            (GlobalCommand::Open, RootAction::OpenContent) => {}
            (GlobalCommand::OpenTrace, RootAction::OpenTrace) => {}
            (GlobalCommand::DebuggerCommands, RootAction::ShowPanel(Panel::Commands)) => {}
            (GlobalCommand::Gdb, RootAction::ShowPanel(Panel::Gdb)) => {}
            #[cfg(windows)]
            (
                GlobalCommand::Investigations
                | GlobalCommand::RegressionHistory
                | GlobalCommand::RecordTest,
                RootAction::WindowsDebug(_),
            ) => {}
            (GlobalCommand::Minimize, RootAction::Minimize) => {}
            (GlobalCommand::ZoomWindow, RootAction::ZoomWindow) => {}
            (GlobalCommand::Keyboard, RootAction::KeyboardHelp) => {}
            (GlobalCommand::ZoomNext, RootAction::ZoomNext) => {}
            (GlobalCommand::ScreensNext, RootAction::ScreensNext) => {}
            (GlobalCommand::Zoom(zoom), RootAction::SetZoom(actual)) if zoom == *actual => {}
            (GlobalCommand::Screens(layout), RootAction::SetScreens(actual))
                if layout == *actual => {}
            (
                GlobalCommand::InspectorView(_)
                | GlobalCommand::InspectorPrev
                | GlobalCommand::InspectorNext,
                RootAction::Inspector(actual),
            ) if actual.id() == command.id() => {}
            (
                GlobalCommand::SplitColumns
                | GlobalCommand::SplitRows
                | GlobalCommand::SplitSwap
                | GlobalCommand::SplitUntileUnfocused
                | GlobalCommand::SplitShrink
                | GlobalCommand::SplitGrow
                | GlobalCommand::SplitEqualize,
                RootAction::Split(actual),
            ) if actual.id() == command.id() => {}
            (GlobalCommand::FocusNext, RootAction::FocusNext) => {}
            (GlobalCommand::FocusPrevious, RootAction::FocusPrevious) => {}
            (GlobalCommand::FocusConsole, RootAction::FocusConsole) => {}
            _ => panic!("unexpected routing for {}", command.id()),
        }
    }

    #[test]
    fn every_global_command_has_its_expected_action() {
        for command in GlobalCommand::ALL {
            expected_global(command, &route_global(command));
        }
    }

    #[test]
    fn session_commands_route_against_the_resolved_summary() {
        let target = SessionTarget::from_summary(&summary(false));
        let paused = [summary(false)];
        let playing = [summary(true)];
        assert!(matches!(
            route_session(SessionCommand::Run, Some(&target), &paused),
            RootAction::Controller(Command::Play(_))
        ));
        assert!(matches!(
            route_session(SessionCommand::Run, Some(&target), &playing),
            RootAction::Controller(Command::Pause(_))
        ));
        assert!(matches!(
            route_session(SessionCommand::Step, Some(&target), &paused),
            RootAction::Controller(Command::Step(_))
        ));
        assert!(matches!(
            route_session(SessionCommand::Load, Some(&target), &paused),
            RootAction::OpenLoadMenu(_)
        ));
        assert!(matches!(
            route_session(SessionCommand::Reset, Some(&target), &paused),
            RootAction::ConfirmSession(SessionCommand::Reset, _)
        ));
        assert!(matches!(
            route_session(SessionCommand::Stop, Some(&target), &paused),
            RootAction::ConfirmSession(SessionCommand::Stop, _)
        ));
        for command in SessionCommand::ALL {
            // An unresolved target never routes to an action.
            assert!(matches!(
                route_session(command, None, &paused),
                RootAction::None
            ));
            assert!(matches!(
                route_session(command, Some(&target), &[]),
                RootAction::None
            ));
        }
    }
}
