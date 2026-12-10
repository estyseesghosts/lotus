//! Root action application: the window, workspace, inspector and session
//! actions a routed command or intent produces. A `RootActions` borrow is
//! built for one operation from the owners that operation touches; it holds
//! no long-lived state and nothing here names the composition root.

use gpui::App;
use gpui::Entity;
use gpui::Window;
use silvestris::ActiveTheme;

use crate::desktop_controller::Command;
use crate::desktop_controller::ControllerHandle;
use crate::desktop_preferences::DesktopPreferences;
use crate::inspection::Panel;
use crate::inspection::SessionTarget;
use crate::inspector::InspectorPane;
use crate::lotus_window::host_view::HostView;
use crate::lotus_window::pane_targets::PaneTargets;
use crate::lotus_window::selection::Selection;
use crate::lotus_window::shared_commands;
use crate::lotus_window::shared_commands::ConfirmationAction;
use crate::lotus_window::shared_commands::GlobalCommand;
use crate::lotus_window::shared_commands::PreferenceSnapshot;
use crate::lotus_window::shared_commands::RootAction;
use crate::lotus_window::shared_commands::SessionCommand;
use crate::lotus_window::shared_commands::SharedCommands;
use crate::lotus_window::shell_layout::ShellLayout;
use crate::lotus_window::status_model::StatusModel;
use crate::navigation_pane::NavigationPane;
use crate::workspace_pane::WorkspacePane;
use std::sync::Arc;

/// The owners one command's action touches, borrowed together.
pub(super) struct RootActions<'a> {
    pub(super) shared_commands: &'a mut SharedCommands,
    pub(super) workspace: &'a mut Entity<WorkspacePane>,
    pub(super) inspector: &'a mut Entity<InspectorPane>,
    pub(super) navigation: &'a Entity<NavigationPane>,
    pub(super) host: &'a Arc<HostView>,
    pub(super) shell: &'a mut ShellLayout,
    pub(super) selection: &'a Selection,
    pub(super) preferences: &'a Entity<DesktopPreferences>,
    pub(super) controller: Option<&'a ControllerHandle>,
    pub(super) status: &'a mut StatusModel,
    pub(super) snapshot: &'a mut PreferenceSnapshot,
}

impl RootActions<'_> {
    /// The pane-state owners, borrowed from this action set.
    fn panes(&mut self) -> PaneTargets<'_> {
        PaneTargets {
            preferences: self.preferences,
            workspace: self.workspace,
            inspector: self.inspector,
            shell: self.shell,
            controller: self.controller,
            status: self.status,
            snapshot: self.snapshot,
        }
    }

    /// Send a controller command; a busy queue becomes a status error.
    fn send(&mut self, command: Command) {
        shared_commands::send(self.controller, self.status, command);
    }

    /// Apply one routed global action. Open Content and Open Trace are
    /// finished by the root because they need the window entity.
    pub(super) fn apply_global(&mut self, action: &RootAction, window: &mut Window, cx: &mut App) {
        match action {
            RootAction::None | RootAction::OpenContent | RootAction::OpenTrace => {}
            RootAction::TogglePane(pane) => self.panes().toggle_pane(*pane, cx),
            RootAction::OpenSettings => shared_commands::open_settings(
                self.controller,
                self.host.control,
                self.status.mcp_line(),
                crate::settings_window::Target::Global,
                cx,
            ),
            RootAction::Quit => shared_commands::request_quit(cx),
            RootAction::ShowPanel(panel) => self.panes().show_panel(*panel, cx),
            #[cfg(windows)]
            RootAction::WindowsDebug(command) => self.invoke_windows(*command, cx),
            RootAction::Minimize => window.minimize_window(),
            RootAction::ZoomWindow => silvestris::native::zoom_window(window),
            RootAction::KeyboardHelp => {
                let y = cx.theme().metrics.titlebar_height + cx.theme().metrics.toolbar_height;
                self.shared_commands.open_keyboard_help(
                    gpui::point(gpui::px(10.0), gpui::px(y)),
                    window,
                    cx,
                );
            }
            RootAction::ZoomNext => {
                let next = self.workspace.read(cx).zoom().next();
                self.workspace.update(cx, |pane, _| pane.set_zoom(next));
            }
            RootAction::ScreensNext => {
                let screens = shared_commands::focused_screens(self.workspace.read(cx)).other();
                shared_commands::set_focused_screens(self.workspace, screens, cx);
            }
            RootAction::SetZoom(zoom) => self.workspace.update(cx, |pane, _| pane.set_zoom(*zoom)),
            RootAction::SetScreens(layout) => {
                shared_commands::set_focused_screens(self.workspace, *layout, cx);
            }
            RootAction::Inspector(command) => self.apply_inspector_command(*command, cx),
            RootAction::Split(command) => {
                if let Some((operation, revision)) =
                    shared_commands::split_operation(self.workspace.read(cx), *command)
                {
                    self.send(Command::WorkspaceAt(operation, revision));
                }
            }
            RootAction::FocusNext => self.move_focus(true, window, cx),
            RootAction::FocusPrevious => self.move_focus(false, window, cx),
            RootAction::FocusConsole => self
                .workspace
                .update(cx, |pane, cx| pane.focus_console(window, cx)),
            RootAction::Controller(_)
            | RootAction::OpenLoadMenu(_)
            | RootAction::ConfirmSession(_, _) => {}
        }
    }

    /// Windows-only debug surfaces (D3 table).
    #[cfg(windows)]
    fn invoke_windows(&mut self, command: GlobalCommand, cx: &mut App) {
        match command {
            GlobalCommand::Investigations => {
                self.workspace
                    .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
                if let Some(controller) = self.controller {
                    let host = controller.host().clone();
                    let target = shared_commands::inspection_target(
                        self.shell,
                        self.workspace.read(cx),
                        self.host,
                        self.navigation.read(cx),
                        self.selection,
                    )
                    .map(|target| {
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
                self.workspace
                    .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
                if let Some(controller) = self.controller {
                    let root = controller
                        .host()
                        .config()
                        .storage_root
                        .join(lotus_runner::history::HISTORY_DIRECTORY);
                    cx.defer(move |cx| crate::regression_window::open(cx, root));
                }
            }
            GlobalCommand::RecordTest => {
                self.workspace
                    .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
                // The window keeps this session; later selection changes do not move it.
                if let (Some(controller), Some(target)) = (
                    self.controller,
                    shared_commands::inspection_target(
                        self.shell,
                        self.workspace.read(cx),
                        self.host,
                        self.navigation.read(cx),
                        self.selection,
                    ),
                ) {
                    let host = controller.host().clone();
                    let runtime = controller.runtime().clone();
                    cx.defer(move |cx| {
                        crate::record_test_window::open(cx, host, runtime, target.id)
                    });
                }
            }
            _ => {}
        }
    }

    /// Switch or advance the inspector view.
    fn apply_inspector_command(&mut self, command: GlobalCommand, cx: &mut App) {
        match command {
            GlobalCommand::InspectorView(n) => {
                if let Some(panel) = Panel::RAIL.get(usize::from(n.wrapping_sub(1))) {
                    self.panes().show_panel(*panel, cx);
                }
            }
            GlobalCommand::InspectorPrev => {
                let panel = self.inspector.read(cx).tab().cycle(false);
                self.panes().show_panel(panel, cx);
            }
            GlobalCommand::InspectorNext => {
                let panel = self.inspector.read(cx).tab().cycle(true);
                self.panes().show_panel(panel, cx);
            }
            _ => {}
        }
    }

    /// Move focus to the next or previous control, modal-aware.
    fn move_focus(&mut self, forward: bool, window: &mut Window, cx: &mut App) {
        match silvestris::modal::active(window, cx) {
            Some(session) => silvestris::modal::cycle_focus(&session, forward, window, cx),
            None if forward => window.focus_next(cx),
            None => window.focus_prev(cx),
        }
        self.workspace
            .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
    }

    /// Apply one routed session action. The two callbacks re-enter the
    /// root after a menu or confirmation sheet closes.
    pub(super) fn apply_session(
        &mut self,
        action: RootAction,
        window: &mut Window,
        cx: &mut App,
        on_load: impl Fn(SessionTarget, String, &mut App) + Clone + 'static,
        on_confirmed: impl Fn(&ConfirmationAction, &SessionTarget, bool, &mut App) + 'static,
    ) {
        match action {
            RootAction::Controller(command) => self.send(command),
            RootAction::OpenLoadMenu(target) => {
                let position = self.shared_commands.anchor;
                self.shared_commands
                    .open_load_menu(self.host, &target, on_load, position, window, cx);
            }
            RootAction::ConfirmSession(command, target) => {
                let action = ConfirmationAction::Session(command);
                let dispatched = action.clone();
                let captured = target.clone();
                let on_result = move |cancelled: bool, cx: &mut App| {
                    on_confirmed(&dispatched, &captured, cancelled, cx);
                };
                shared_commands::open_confirmation(
                    &self.host.sessions,
                    self.host.control,
                    self.workspace,
                    &action,
                    &target,
                    window,
                    on_result,
                    cx,
                );
            }
            _ => {}
        }
    }

    /// Apply one workspace-pane intent; returns whether to repaint.
    pub(super) fn apply_workspace_intent(
        &mut self,
        intent: &crate::workspace_pane::WorkspaceIntent,
        cx: &mut App,
    ) -> bool {
        use crate::workspace_pane::WorkspaceIntent;
        match intent {
            WorkspaceIntent::Controller(command) => self.send(command.clone()),
            WorkspaceIntent::VisibleSessions(sessions) => {
                if let Some(controller) = self.controller {
                    controller.set_visible_sessions(sessions.clone());
                }
            }
            WorkspaceIntent::ToggleTileInspector(session) => {
                self.panes().toggle_tile_inspector(session, cx);
            }
            WorkspaceIntent::ReportError(message) => {
                self.status.report_error(message.clone());
                return true;
            }
            WorkspaceIntent::FocusedConsoleChanged(focused) => {
                if self.workspace.read(cx).keyboard_target().as_deref() == focused.as_deref() {
                    return true;
                }
            }
        }
        false
    }

    /// Apply the inspector intents that stay inside the pane.
    pub(super) fn apply_inspector_panel_intent(
        &mut self,
        intent: &crate::inspector::InspectorIntent,
        cx: &mut App,
    ) {
        self.inspector.update(cx, |pane, cx| {
            shared_commands::apply_inspector_intent(pane, self.controller, self.status, intent, cx)
        });
    }

    /// Dispatch a debug command, confirming destructive ones first.
    pub(super) fn dispatch_inspector_command(
        &mut self,
        target: &SessionTarget,
        panel: Panel,
        command: lotus_protocol::debug::DebugCommand,
        window: &mut Window,
        cx: &mut App,
        on_result: impl Fn(ConfirmationAction, SessionTarget, bool, &mut App) + 'static,
    ) {
        let Some((label, warning)) = shared_commands::debug_confirmation_text(&command, panel)
        else {
            self.debug_command(Some(target), panel, command, cx);
            return;
        };
        let action = ConfirmationAction::Debug {
            panel,
            command: Box::new(command),
            label,
            warning,
        };
        let dispatched = action.clone();
        let captured = target.clone();
        let on_result = move |cancelled: bool, cx: &mut App| {
            on_result(dispatched.clone(), captured.clone(), cancelled, cx);
        };
        shared_commands::open_confirmation(
            &self.host.sessions,
            self.host.control,
            self.workspace,
            &action,
            target,
            window,
            on_result,
            cx,
        );
    }

    /// Prepare and send a debug command for `target`.
    pub(super) fn debug_command(
        &mut self,
        target: Option<&SessionTarget>,
        panel: Panel,
        command: lotus_protocol::debug::DebugCommand,
        cx: &mut App,
    ) {
        let inspection_target = shared_commands::inspection_target(
            self.shell,
            self.workspace.read(cx),
            self.host,
            self.navigation.read(cx),
            self.selection,
        );
        let prepared = self.inspector.update(cx, |pane, cx| {
            pane.prepare_debug(
                target,
                panel,
                command,
                &self.host.sessions,
                inspection_target.as_ref(),
                cx,
            )
        });
        if let Some(command) = prepared {
            self.send(command);
        }
    }

    /// Apply an accepted confirmation after re-resolving its target
    /// against current sessions (a replaced epoch refuses the action).
    pub(super) fn dispatch_confirmed(
        &mut self,
        command: &ConfirmationAction,
        target: &SessionTarget,
        cancelled: bool,
        cx: &mut App,
    ) {
        if cancelled || !self.host.control || target.resolve(&self.host.sessions).is_none() {
            return;
        }
        match command {
            ConfirmationAction::Session(SessionCommand::Stop) => {
                self.send(Command::Stop(target.id.clone()));
            }
            ConfirmationAction::Session(SessionCommand::Reset) => {
                self.send(Command::Reset(target.id.clone()));
            }
            ConfirmationAction::Debug { panel, command, .. } => {
                self.debug_command(Some(target), *panel, (**command).clone(), cx);
            }
            _ => {}
        }
    }
}
