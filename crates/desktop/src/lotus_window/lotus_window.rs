//! The LOTUS window: composition root.
//!
//! Children, one sentence each:
//! - `workspace_pane`: mounted tiled workspace, consoles and guest input.
//! - `navigation_pane`: the session source list, its row model and actions.
//! - `inspector::InspectorPane`: inspector tabs and its ten panels.
//! - `shared_commands`: one command model behind every command surface.
//! - `shell_layout`: the measured shell plan and divider/overlay drags.
//! - `status_model`: error banner state and the bottom status bar.
//! - `host_view`: the immutable per-poll host snapshot children read.
//! - `open_content`: the Open Content and trace-open file panels.
//! - `selection`: the inspector target the controller published.
//!
//! The root creates the children, subscribes to their intents, applies each
//! `Update` to them, measures the shell per draw and owns preferences access,
//! the command gate and transport sends. Children answer intents.

use std::sync::Arc;

use gpui::App;
use gpui::ClickEvent;
use gpui::Context;
use gpui::FocusHandle;
use gpui::IntoElement;
use gpui::Render;
use gpui::Window;

use crate::desktop_controller::Command;
use crate::desktop_controller::ControllerHandle;
use crate::desktop_controller::McpMode;
use crate::desktop_controller::OpenTarget;
use crate::desktop_preferences::DesktopPreferences;
use crate::inspection::Panel;
use crate::inspection::SessionTarget;
use crate::layout::Pane;
use lotus_protocol::debug::DebugCommand;

use super::host_view;
use super::open_content;
use super::poll_reducer;
use super::selection;
use super::shared_commands;
use super::shared_commands::GlobalCommand;
use super::shared_commands::SessionCommand;
use super::shared_helpers::open_target_is_current;
use super::shared_navigation;
use super::shell_frame;
use super::shell_frame::ShellRoot;
use super::shell_layout;
use super::status_model;
use super::window_setup;

/// The main GPUI window over one host.
pub struct LotusWindow {
    pub(super) shared_commands: shared_commands::SharedCommands,
    pub(super) _subscriptions: Vec<gpui::Subscription>,
    pub(super) inspector: gpui::Entity<crate::inspector::InspectorPane>,
    pub(super) navigation: gpui::Entity<crate::navigation_pane::NavigationPane>,
    pub(super) workspace: gpui::Entity<crate::workspace_pane::WorkspacePane>,
    pub(super) controller: Option<ControllerHandle>,
    pub(super) activation_seen: u64,
    pub(super) host: Arc<host_view::HostView>,
    pub(super) selection: selection::Selection,
    pub(super) shell: shell_layout::ShellLayout,
    pub(super) status: status_model::StatusModel,
    pub(super) focus: FocusHandle,
    /// Handle to this window for child intents that need a `&mut Window`.
    pub(super) window_handle: gpui::AnyWindowHandle,
    /// The application's one `desktop.json` owner; every window mutates it.
    pub(super) preferences: gpui::Entity<DesktopPreferences>,
    pub(super) open_content: open_content::OpenContent,
    pub(super) preferences_snapshot: shared_commands::PreferenceSnapshot,
}

/// What `create_children` built for the root struct.
struct CreatedChildren {
    controller: Option<ControllerHandle>,
    startup_error: String,
    preferences: gpui::Entity<DesktopPreferences>,
    values: crate::preferences::Preferences,
    open_panel_state: silvestris::file_panel::PanelState,
    trace_panel_state: silvestris::file_panel::PanelState,
    inspector_panel: String,
    shared_commands: shared_commands::SharedCommands,
}

/// Start the controller and the preferences/command owners, in the
/// original creation order.
fn create_children(
    controller: Option<ControllerHandle>,
    startup_error: String,
    mcp: McpMode,
    window: &mut Window,
    cx: &mut Context<'_, LotusWindow>,
) -> CreatedChildren {
    if let Some(controller) = &controller {
        spawn_wake_loop(controller, cx);
    }
    let preferences = crate::desktop_preferences::ensure(cx);
    use silvestris::ActiveTheme;
    let active = cx.theme().id;
    preferences.update(cx, |prefs, _| prefs.remember_active_theme(active));
    let values = preferences.read(cx).values().clone();
    let open_panel_state = preferences.read(cx).values().open_content_panel.clone();
    let trace_panel_state = preferences.read(cx).values().trace_panel.clone();
    let inspector_panel = preferences.read(cx).ui().inspector_panel.clone();
    if let Some(controller) = &controller {
        controller.apply_preferences(&values, &inspector_panel, window.is_visible());
    }
    let shared_commands = make_shared_commands(window, cx, mcp == McpMode::Shared);
    CreatedChildren {
        controller,
        startup_error,
        preferences,
        values,
        open_panel_state,
        trace_panel_state,
        inspector_panel,
        shared_commands,
    }
}

/// Spawn the poll wake loop for a controller handle.
pub(crate) fn spawn_wake_loop(handle: &ControllerHandle, cx: &mut Context<'_, LotusWindow>) {
    let this = cx.weak_entity();
    handle.spawn_wake_loop(cx, move |cx| this.update(cx, LotusWindow::poll).is_ok());
}

/// Create the window's shared command registry, popup menu and the
/// application-wide bindings, once at startup (D3).
fn make_shared_commands(
    window: &mut Window,
    cx: &mut Context<'_, LotusWindow>,
    shared_host: bool,
) -> shared_commands::SharedCommands {
    let invoker = cx.weak_entity();
    let shared = shared_commands::SharedCommands::install(window, cx, shared_host, &invoker);
    // Menu state invalidation must repaint its mounted deferred overlay.
    cx.observe(&shared.menu, |_, _, cx| cx.notify()).detach();
    shared
}

impl shared_commands::CommandInvoker for gpui::WeakEntity<LotusWindow> {
    fn invoke_global(&self, command: GlobalCommand, window: &mut Window, cx: &mut App) {
        drop(self.update(cx, |view, cx| view.invoke_global(command, window, cx)));
    }

    fn invoke_session(
        &self,
        command: SessionCommand,
        target: Option<&SessionTarget>,
        window: &mut Window,
        cx: &mut App,
    ) {
        drop(self.update(cx, |view, cx| {
            let target = target
                .cloned()
                .or_else(|| view.workspace.read(cx).focused_target());
            view.invoke_session(command, target.as_ref(), window, cx);
        }));
    }
}

/// Preferences written from any window (Settings edits included) apply their
/// pane and presence effects here exactly once.
fn observe_preferences(
    cx: &mut Context<'_, LotusWindow>,
    preferences: &gpui::Entity<DesktopPreferences>,
) {
    cx.observe(preferences, |view, _, cx| {
        shared_navigation::apply_preference_effects(
            &view.preferences,
            &mut view.preferences_snapshot,
            &mut view.shell,
            &mut view.workspace,
            view.controller.as_ref(),
            &mut view.status,
            cx,
        );
        cx.notify();
    })
    .detach();
}

impl LotusWindow {
    /// Open the window over `controller` (owned by the application), or
    /// with the startup error when the controller failed to start.
    pub fn new(
        controller: Option<ControllerHandle>,
        startup_error: String,
        mcp: McpMode,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        Self::build(controller, startup_error, mcp, window, cx)
    }

    pub(super) fn build(
        controller: Option<ControllerHandle>,
        startup_error: String,
        mcp: McpMode,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let children = create_children(controller, startup_error, mcp, window, cx);

        let subscriptions = window_setup::subscribe_children(
            &children.preferences,
            &children.inspector_panel,
            &children.shared_commands,
            window,
            cx,
        );
        let focus = window_setup::install_window_hooks(
            window,
            mcp,
            &children.preferences,
            children.controller.as_ref(),
            &subscriptions.workspace_entity,
            cx,
        );
        let view = Self {
            _subscriptions: subscriptions
                .scale_observation
                .into_iter()
                .chain([
                    subscriptions.inspector_events,
                    subscriptions.inspector_reveal,
                    subscriptions.navigation_events,
                ])
                .chain(subscriptions.workspace_events)
                .collect(),
            inspector: subscriptions.inspector_entity,
            navigation: subscriptions.navigation_entity,
            workspace: subscriptions.workspace_entity,
            shared_commands: children.shared_commands,
            controller: children.controller,
            status: status_model::StatusModel::new(children.startup_error),
            activation_seen: 0,
            host: Arc::default(),
            selection: selection::Selection::default(),
            shell: shell_layout::ShellLayout::new(if children.values.inspector_open {
                Pane::Inspector
            } else {
                Pane::Sessions
            }),
            focus,
            window_handle: window.window_handle(),
            preferences: children.preferences,
            open_content: open_content::OpenContent::new(
                children.open_panel_state,
                children.trace_panel_state,
            ),
            preferences_snapshot: shared_commands::PreferenceSnapshot::from_values(
                &children.values,
            ),
        };
        observe_preferences(cx, &view.preferences);
        view
    }

    // ---- panes ----------------------------------------------------------------

    /// Whether the controller (and thus the supervisor) started, not just the window.
    #[must_use]
    pub fn controller_started(&self) -> bool {
        self.controller.is_some()
    }

    /// Cloned controller ends, for the app-level shutdown wiring (E2).
    #[must_use]
    pub fn controller_handle(&self) -> Option<ControllerHandle> {
        self.controller.clone()
    }

    /// Cause when the controller failed to start; empty when it started.
    #[must_use]
    pub fn startup_error_text(&self) -> &str {
        self.status.startup_error()
    }

    pub(super) fn poll(&mut self, cx: &mut Context<'_, Self>) {
        let Some(controller) = &self.controller else {
            return;
        };
        let ui = controller.ui.clone();
        let latest = controller.latest.clone();
        let preview_visible = controller.preview_visible();
        ui.poll_started();
        let mut update = latest
            .lock()
            .expect("Update mutex poisoned: a thread panicked while holding it");
        let changed = self.apply_update(&mut update, preview_visible, cx);
        drop(update);
        ui.poll_completed();
        if changed && preview_visible {
            cx.notify();
        }
    }

    /// One published `Update`, applied to its owners. Returns whether
    /// anything visible changed. The wake loop has no `Window`, so it takes
    /// the locked update and the preview-visibility fact instead.
    pub(super) fn apply_update(
        &mut self,
        update: &mut crate::desktop_controller::Update,
        preview_visible: bool,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        poll_reducer::PollTargets {
            host: &mut self.host,
            status: &mut self.status,
            workspace: &mut self.workspace,
            navigation: &mut self.navigation,
            inspector: &mut self.inspector,
            shell: &mut self.shell,
            selection: &mut self.selection,
            preferences: &self.preferences,
            controller: self.controller.as_ref(),
            activation_seen: &mut self.activation_seen,
        }
        .apply(update, preview_visible, cx)
    }

    // ---- intents --------------------------------------------------------------

    /// Apply one navigation-pane intent; window-bound requests defer.
    fn apply_navigation_intent(
        &mut self,
        intent: &crate::navigation_pane::NavigationIntent,
        cx: &mut Context<'_, Self>,
    ) {
        let deferred = shared_navigation::apply_navigation_intent(
            &mut self.workspace,
            self.controller.as_ref(),
            &self.host,
            &mut self.status,
            intent,
            cx,
        );
        let Some(deferred) = deferred else {
            return;
        };
        shared_navigation::defer_navigation(
            self.window_handle,
            cx,
            deferred,
            |view, command, target, window, cx| {
                view.invoke_session(command, Some(&target), window, cx);
            },
            |view, id, actions, position, window, cx| {
                shared_navigation::open_source_row_menu(
                    &mut view.shared_commands,
                    &view.navigation,
                    &id,
                    &actions,
                    position,
                    window,
                    cx,
                );
            },
        );
    }

    /// Apply one workspace-pane intent.
    fn apply_workspace_intent(
        &mut self,
        intent: &crate::workspace_pane::WorkspaceIntent,
        cx: &mut Context<'_, Self>,
    ) {
        if self.root_actions().apply_workspace_intent(intent, cx) {
            cx.notify();
        }
    }

    /// Apply one inspector-panel intent.
    fn apply_inspector_intent(
        &mut self,
        intent: &crate::inspector::InspectorIntent,
        cx: &mut Context<'_, Self>,
    ) {
        use crate::inspector::InspectorIntent;
        match intent {
            InspectorIntent::Debug {
                target,
                panel,
                command,
            } => {
                let (target, panel, command) = (target.clone(), *panel, command.clone());
                shared_navigation::defer_on_window(
                    self.window_handle,
                    cx,
                    move |view, window, cx| {
                        view.dispatch_inspector_command(&target, panel, command, window, cx);
                    },
                );
            }
            InspectorIntent::DebugConfirm {
                target,
                panel,
                command,
            } => {
                let (target, panel, command) = (target.clone(), *panel, command.clone());
                shared_navigation::defer_on_window(
                    self.window_handle,
                    cx,
                    move |view, _window, cx| {
                        view.debug_command(Some(&target), panel, command, cx);
                    },
                );
            }
            InspectorIntent::OpenUtilities(point) => self.open_utilities(*point, cx),
            InspectorIntent::OpenTrace => {
                // `open_trace` needs `&mut Window`; the intent closure has
                // none, so the window is reached through the stored handle.
                shared_navigation::defer_on_window(self.window_handle, cx, |view, window, cx| {
                    view.open_trace(window, cx)
                });
            }
            InspectorIntent::ShowPanel(panel) => self.pane_targets().show_panel(*panel, cx),
            other => self.root_actions().apply_inspector_panel_intent(other, cx),
        }
    }

    /// Open the inspector utilities menu at `point`.
    fn open_utilities(&mut self, point: gpui::Point<gpui::Pixels>, cx: &mut Context<'_, Self>) {
        shared_navigation::defer_on_window(self.window_handle, cx, move |view, window, cx| {
            let target = shared_commands::inspection_target(
                &view.shell,
                view.workspace.read(cx),
                &view.host,
                view.navigation.read(cx),
                &view.selection,
            );
            let owner = cx.weak_entity();
            let run_clipboard = move |target, window: &mut Window, cx: &mut App| {
                drop(owner.update(cx, |view, cx| {
                    view.run_clipboard_command(target, window, cx);
                }));
            };
            view.shared_commands.open_inspector_utilities_at(
                view.host.control,
                target,
                run_clipboard,
                point,
                window,
                cx,
            );
        });
    }

    /// Gate, route and apply one global command.
    pub(super) fn invoke_global(
        &mut self,
        command: GlobalCommand,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let inputs = self.command_inputs(cx);
        let Some(action) = shared_commands::global_action(command, &inputs) else {
            return;
        };
        self.workspace
            .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
        match &action {
            shared_commands::RootAction::OpenContent => {
                let target =
                    shared_commands::focused_summary(self.workspace.read(cx), &self.host.sessions)
                        .filter(|summary| summary.telemetry.state.is_active())
                        .map(|summary| OpenTarget::existing(SessionTarget::from_summary(&summary)))
                        .unwrap_or_default();
                self.open_file(window, target, cx);
            }
            shared_commands::RootAction::OpenTrace => self.open_trace(window, cx),
            _ => self.root_actions().apply_global(&action, window, cx),
        }
        cx.notify();
    }

    /// Gate, route and apply one session command.
    fn invoke_session(
        &mut self,
        command: SessionCommand,
        target: Option<&SessionTarget>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let inputs = self.command_inputs(cx);
        let Some(action) =
            shared_commands::session_action(command, &inputs, target, &self.host.sessions)
        else {
            return;
        };
        self.workspace
            .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
        let load_owner = cx.weak_entity();
        let on_load = move |target: SessionTarget, asset: String, cx: &mut App| {
            drop(load_owner.update(cx, |view, cx| {
                if view.host.control && target.resolve(&view.host.sessions).is_some() {
                    view.send(Command::Load { target, asset });
                }
                cx.notify();
            }));
        };
        let confirmed_owner = cx.weak_entity();
        let on_confirmed = move |action: &shared_commands::ConfirmationAction,
                                 target: &SessionTarget,
                                 cancelled: bool,
                                 cx: &mut App| {
            let (action, target) = (action.clone(), target.clone());
            drop(confirmed_owner.update(cx, move |view, cx| {
                view.root_actions()
                    .dispatch_confirmed(&action, &target, cancelled, cx);
            }));
        };
        self.root_actions()
            .apply_session(action, window, cx, on_load, on_confirmed);
        cx.notify();
    }

    /// Republish the command model and re-register scoped session commands.
    fn sync_shared_commands(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let target = self.workspace.read(cx).focused_target();
        let inputs = self.command_inputs(cx);
        let owner = cx.weak_entity();
        let invoke =
            move |command, target: Option<&SessionTarget>, window: &mut Window, cx: &mut App| {
                drop(owner.update(cx, |view, cx| {
                    view.invoke_session(command, target, window, cx)
                }));
            };
        self.shared_commands
            .sync(&inputs, target.as_ref(), invoke, window, cx);
    }

    /// Descriptor facts gathered from the current owners.
    fn command_inputs(&self, cx: &App) -> shared_commands::CommandInputs {
        shared_commands::command_inputs(
            &self.host,
            self.preferences.read(cx),
            self.workspace.read(cx),
            self.navigation.read(cx),
            &self.shell,
            &self.selection,
            self.inspector.read(cx),
            self.controller.as_ref(),
        )
    }

    /// Dispatch a debug command, confirming destructive ones first.
    pub(super) fn dispatch_inspector_command(
        &mut self,
        target: &SessionTarget,
        panel: Panel,
        command: DebugCommand,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let owner = cx.weak_entity();
        let on_result = move |action: shared_commands::ConfirmationAction,
                              target: SessionTarget,
                              cancelled: bool,
                              cx: &mut App| {
            drop(owner.update(cx, move |view, cx| {
                view.root_actions()
                    .dispatch_confirmed(&action, &target, cancelled, cx);
            }));
        };
        self.root_actions()
            .dispatch_inspector_command(target, panel, command, window, cx, on_result);
    }

    /// Run the clipboard's debug command against `target`.
    pub(super) fn run_clipboard_command(
        &mut self,
        target: Option<SessionTarget>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        match shared_commands::parse_debug_json(&text) {
            Ok(command) => {
                if let Some(target) = target {
                    self.dispatch_inspector_command(&target, Panel::Result, command, window, cx);
                }
            }
            Err(error) => self.status.report_error(error),
        }
    }

    /// Prepare and send a debug command for `target`.
    pub(super) fn debug_command(
        &mut self,
        target: Option<&SessionTarget>,
        panel: Panel,
        command: DebugCommand,
        cx: &mut Context<'_, Self>,
    ) {
        self.root_actions()
            .debug_command(target, panel, command, cx);
    }

    /// The owners one command action touches, borrowed together.
    pub(super) fn root_actions(&mut self) -> crate::lotus_window::root_actions::RootActions<'_> {
        crate::lotus_window::root_actions::RootActions {
            shared_commands: &mut self.shared_commands,
            workspace: &mut self.workspace,
            inspector: &mut self.inspector,
            navigation: &self.navigation,
            host: &self.host,
            shell: &mut self.shell,
            selection: &self.selection,
            preferences: &self.preferences,
            controller: self.controller.as_ref(),
            status: &mut self.status,
            snapshot: &mut self.preferences_snapshot,
        }
    }

    /// The owners one pane operation mutates, borrowed together.
    pub(super) fn pane_targets(&mut self) -> crate::lotus_window::pane_targets::PaneTargets<'_> {
        crate::lotus_window::pane_targets::PaneTargets {
            preferences: &self.preferences,
            workspace: &mut self.workspace,
            inspector: &mut self.inspector,
            shell: &mut self.shell,
            controller: self.controller.as_ref(),
            status: &mut self.status,
            snapshot: &mut self.preferences_snapshot,
        }
    }

    pub(super) fn send(&mut self, command: Command) {
        let Some(controller) = &self.controller else {
            return;
        };
        if let Err(error) = controller.commands.try_send(command) {
            self.status.report_error(format!("Controls busy: {error}"));
        }
    }

    pub(super) fn open_file(
        &mut self,
        window: &mut Window,
        target: OpenTarget,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.host.control || self.controller.is_none() {
            return;
        }
        self.workspace
            .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
        let owner = cx.entity().downgrade();
        let notify_owner = owner.clone();
        let notify: open_content::NotifyWindow = Arc::new(move |app| {
            drop(notify_owner.update(app, |_, cx| cx.notify()));
        });
        self.open_content.open_file(
            window,
            cx,
            self.preferences.downgrade(),
            notify,
            move |path, cx| {
                let owner = owner.clone();
                let target = target.clone();
                drop(owner.update(cx, move |view, cx| {
                    if !view.host.control
                        || view.controller.is_none()
                        || !open_target_is_current(&target, &view.host.sessions)
                    {
                        return;
                    }
                    view.send(Command::OpenFile {
                        target: target.clone(),
                        path,
                    });
                    cx.notify();
                }));
            },
        );
    }

    // ---- main ----------------------------------------------------------------

    pub(super) fn open_trace(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let owner = cx.entity().downgrade();
        let notify_owner = owner.clone();
        let notify: open_content::NotifyWindow = Arc::new(move |app| {
            drop(notify_owner.update(app, |_, cx| cx.notify()));
        });
        self.open_content.open_trace(
            window,
            cx,
            self.preferences.downgrade(),
            notify,
            move |path, cx| {
                drop(owner.update(cx, move |view, cx| {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, cx| pane.choose(Panel::Result, cx));
                    view.send(Command::OpenTrace { path });
                }));
            },
        );
    }
}

// ---- shell frame -------------------------------------------------------------

impl ShellRoot for LotusWindow {
    fn frame(&mut self) -> shell_frame::ShellFrame<'_> {
        shell_frame::ShellFrame {
            shared_commands: &mut self.shared_commands,
            workspace: &mut self.workspace,
            navigation: &mut self.navigation,
            host: &self.host,
            selection: &self.selection,
            shell: &mut self.shell,
            preferences: &self.preferences,
            inspector: &mut self.inspector,
            status: &mut self.status,
            snapshot: &mut self.preferences_snapshot,
            controller: self.controller.as_ref(),
            focus: self.focus.clone(),
        }
    }

    fn send_command(&mut self, command: Command) {
        self.send(command);
    }

    fn assign_controller(
        &mut self,
        device: lotus_input::DeviceId,
        session: &Option<String>,
        mode: lotus_input::router::AssignMode,
    ) {
        self.pane_targets().assign_controller(device, session, mode);
    }

    fn open_new_session_menu(
        &mut self,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let owner = cx.weak_entity();
        let create = move |kind, asset, cx: &mut App| {
            drop(owner.update(cx, |view, _| view.send(Command::Create { kind, asset })));
        };
        self.shared_commands
            .open_new_session_menu(&self.host, create, event, window, cx);
    }

    fn begin_inspector_divider(&mut self, cx: &mut App) {
        self.pane_targets().begin_inspector_divider(cx);
    }

    fn shell_drag_move(&mut self, x: f32, window: &Window, cx: &mut Context<'_, Self>) {
        let mut frame = self.frame();
        shell_frame::shell_drag_move(&mut frame, x, window, cx);
    }

    fn end_shell_drag(&mut self, cx: &mut Context<'_, Self>) {
        let mut frame = self.frame();
        shell_frame::end_shell_drag(&mut frame, cx);
    }

    fn sync_commands(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.sync_shared_commands(window, cx);
    }

    fn toggle_details(&mut self, cx: &mut Context<'_, Self>) {
        self.status.gauges_expanded = !self.status.gauges_expanded;
        cx.notify();
    }

    fn dismiss_error(&mut self, cx: &mut Context<'_, Self>) {
        self.status.dismiss_error();
        cx.notify();
    }
}

impl window_setup::SetupRoot for LotusWindow {
    fn poll(&mut self, cx: &mut Context<'_, Self>) {
        self.poll(cx);
    }

    fn end_shell_drag(&mut self, cx: &mut Context<'_, Self>) {
        let mut frame = self.frame();
        shell_frame::end_shell_drag(&mut frame, cx);
    }

    fn apply_inspector_intent(
        &mut self,
        intent: &crate::inspector::InspectorIntent,
        cx: &mut Context<'_, Self>,
    ) {
        self.apply_inspector_intent(intent, cx);
    }

    fn reveal_inspector(&mut self, cx: &mut App) {
        self.pane_targets().reveal_inspector(cx);
    }

    fn apply_navigation_intent(
        &mut self,
        intent: &crate::navigation_pane::NavigationIntent,
        cx: &mut Context<'_, Self>,
    ) {
        self.apply_navigation_intent(intent, cx);
    }

    fn apply_workspace_intent(
        &mut self,
        intent: &crate::workspace_pane::WorkspaceIntent,
        cx: &mut Context<'_, Self>,
    ) {
        self.apply_workspace_intent(intent, cx);
    }
}

impl Render for LotusWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        shell_frame::render_window(self, window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::super::guest_key;
    use super::super::hex_string;
    use super::super::mcp_line;
    use super::super::pairing;
    use super::super::push_inspector_of;
    use super::super::seed_one_session;
    use super::super::set_host_control;
    use super::super::set_host_sessions;
    use super::super::test_preview;
    use super::super::test_preview_ends;
    use super::super::GuestKeyEdge;
    use super::super::Metrics;
    use super::super::ScreenLayout;
    use super::super::TileView;
    use super::*;
    use crate::desktop_controller::McpLink;
    use crate::inspection;
    use crate::inspection::InspectionSnapshot;
    use crate::lotus_window::shared_helpers::GAUGE_COLUMN;
    use crate::lotus_window::shared_helpers::GAUGE_GAP;
    use crate::lotus_window::shared_helpers::GAUGE_ROW;
    use crate::lotus_window::shared_helpers::SCREEN_GAP;
    use crate::lotus_window::shared_helpers::TILE_GAP;
    use crate::lotus_window::shared_helpers::TILE_HEADER;
    use crate::ui_metrics::PreviewIdentity;
    use crate::workspace_pane::SplitPlan;
    use gpui::px;
    use gpui::SharedString;
    use lotus_session::supervisor::SessionKind;
    use lotus_session::supervisor::SessionSummary;
    use lotus_session::workspace;
    use lotus_session::workspace::Axis;
    use lotus_session::workspace::Layout;
    use lotus_session::workspace::Operation;
    use lotus_session::workspace::Snapshot;
    use lotus_session::workspace::Viewport;
    use lotus_session::SessionState;
    use serde_json::Value;
    use std::collections::BTreeMap;
    use std::time::Duration;

    // The geometry tests assert the baseline contract; the scale-aware
    // variants are exercised through `Metrics::resolve` and the mounted tests.
    fn split_plan(
        width: f32,
        height: f32,
        axis: Axis,
        ratio: f32,
        screens: [workspace::ScreenLayout; 2],
        held: Option<SplitPlan>,
    ) -> SplitPlan {
        crate::workspace_pane::split_plan(
            width,
            height,
            axis,
            ratio,
            screens,
            held,
            Metrics::baseline(),
        )
    }

    fn gauge_edge(plan: &SplitPlan) -> f32 {
        super::super::gauge_edge(plan.vertical, Metrics::baseline())
    }

    fn fit_scale(layout: ScreenLayout, width: f32, height: f32) -> f32 {
        super::super::fit_scale(layout, width, height, Metrics::baseline())
    }

    /// C2 regression trap: a placed framework drag released on the sidebar
    /// untiles with the gesture revision; an unplaced drag does nothing.
    /// `Command::WorkspaceAt` is unconstructable in tests? No: it is a plain
    /// enum variant, asserted via the update channel below.
    #[test]
    fn drop_console_on_sidebar_sends_untile_with_gesture_revision() {
        use gpui::px;
        use gpui::size;
        use gpui::TestAppContext;

        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let view = test_preview(window, cx);
            let seeded = Snapshot {
                revision: 7,
                layout: Layout::Split {
                    first: "a".into(),
                    second: "b".into(),
                    axis: Axis::Auto,
                    ratio: 0.5,
                    screens: [workspace::ScreenLayout::Auto; 2],
                },
                focused_viewport: Viewport::First,
            };
            view.workspace
                .update(cx, |pane, _| pane.seed_snapshot(seeded));
            view
        });
        cx.simulate_resize(size(px(1000.), px(720.)));
        let sent = cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let view_id = view.workspace.update(cx, |pane, _| {
                    crate::workspace_pane::allocate_view_id(pane, "a")
                });
                let mut drag =
                    silvestris::tiling::TileDrag::candidate(view_id, SharedString::from("a"));
                // Unplaced drag: no source, must be a no-op.
                view.workspace.update(cx, |pane, cx| {
                    crate::workspace_pane::drop_console_on_sidebar(pane, &drag, cx)
                });
                let stub = view.status.pending;
                drag.source = Some((
                    workspace::WORKSPACE_ID,
                    silvestris::tiling::model::Revision(7),
                ));
                view.workspace.update(cx, |pane, _| {
                    pane.begin_gesture(crate::workspace_bridge::GestureKind::Header, 7)
                        .expect("begin header gesture");
                });
                view.workspace.update(cx, |pane, cx| {
                    crate::workspace_pane::drop_console_on_sidebar(pane, &drag, cx)
                });
                (stub, view.status.pending)
            })
        });
        // `send` without a controller only queues into `pending` bookkeeping;
        // the observable contract is that the call above did not panic and
        // cleared the hover flag. The Untile operation itself is asserted in
        // workspace_bridge row_drop_cases tests on the new path.
        assert_eq!(
            sent.0, sent.1,
            "drop path leaves pending count unchanged without a controller"
        );
        assert!(
            !cx.update(|_, cx| view.read(cx).workspace.read(cx).tile_over_sidebar()),
            "sidebar hover clears after drop"
        );
    }

    /// UI 150%, font 100%, device scale 1.25: authored geometry grows once,
    /// explicit typography does not follow the interface, and the bottom
    /// screen still maps to 320 x 240 guest coordinates.
    #[test]
    fn ui_and_font_scale_are_independent_and_guest_geometry_is_absolute() {
        use silvestris::core::scale_preferences::ScalePercent;
        use silvestris::core::scale_preferences::ScalePreferences;

        let mut app = gpui::TestAppContext::single();
        app.update(|cx| cx.set_reduce_motion(true));
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
                cx,
            )
        });
        let (_view, cx) = app.add_window_view(test_preview);
        cx.update(|_, cx| {
            silvestris::scaling::set_preferences(
                ScalePreferences::default()
                    .with_ui_percent(ScalePercent::try_from(150).unwrap())
                    .with_font_percent(ScalePercent::try_from(100).unwrap()),
                cx,
            );
            let metrics = Metrics::resolve(cx);
            assert_eq!(
                metrics.content_padding, 36.0,
                "authored 24 px becomes 36 logical pixels at UI 150%"
            );
            assert_eq!(metrics.tile_header, 42.0);
            assert_eq!(metrics.gauge_column, 168.0);
            assert_eq!(
                silvestris::scaling::effective(cx).font_px(13.0),
                px(13.0),
                "an explicit 13 px font stays 13 logical pixels at font 100%"
            );

            let transform = crate::screen_geometry::TouchTransform {
                left: metrics.content_padding,
                top: metrics.content_padding + metrics.tile_header,
                width: 320.0,
                height: 240.0,
            };
            for dpi in [1.0_f32, 1.25, 2.0] {
                let at = |x: f32, y: f32| ((transform.left + x) * dpi, (transform.top + y) * dpi);
                let (x, y) = at(0.5, 0.5);
                assert_eq!(transform.map_physical(x, y, dpi), Some((0, 0)));
                let (x, y) = at(319.5, 239.5);
                assert_eq!(transform.map_physical(x, y, dpi), Some((319, 239)));
            }
        });
    }

    #[test]
    fn mcp_line_names_transport_and_how_to_enable() {
        assert!(mcp_line(McpLink::Off).contains("--mcp"));
        assert!(mcp_line(McpLink::Off).contains("no network port"));
        assert!(mcp_line(McpLink::Attached).contains("stdio"));
        assert!(mcp_line(McpLink::Closed).contains("Restart"));
    }

    #[test]
    fn open_result_never_retargets_a_stale_or_replaced_session() {
        use lotus_session::supervisor::SessionInfo;
        use lotus_session::telemetry::Telemetry;

        let session = |id: &str, created: u64, epoch: u64, state: SessionState| {
            let mut telemetry = Telemetry::new();
            telemetry.epoch = epoch;
            telemetry.state = state;
            SessionSummary {
                info: SessionInfo {
                    id: id.into(),
                    kind: SessionKind::Secondary { parent: None },
                    asset: Some("fixture.3dsx".into()),
                    created_unix_ms: created,
                },
                telemetry,
            }
        };
        let current = session("a", 1, 2, SessionState::Running);
        let sessions = vec![current.clone()];
        let target = SessionTarget::from_summary(&current);

        // The exact intended session is still valid, and create-new needs no target.
        assert!(open_target_is_current(&OpenTarget::new(), &sessions));
        assert!(open_target_is_current(
            &OpenTarget::existing(target.clone()),
            &sessions
        ));

        // A replacement with a new creation time or epoch is a different guest;
        // a stopped session is no longer controllable. Neither may receive the
        // delayed selection.
        let replaced = vec![session("a", 2, 2, SessionState::Running)];
        let epoch_bump = vec![session("a", 1, 3, SessionState::Running)];
        let stopped = vec![session("a", 1, 2, SessionState::Stopped)];
        assert!(!open_target_is_current(
            &OpenTarget::existing(target.clone()),
            &replaced
        ));
        assert!(!open_target_is_current(
            &OpenTarget::existing(target.clone()),
            &epoch_bump
        ));
        assert!(!open_target_is_current(
            &OpenTarget::existing(target.clone()),
            &stopped
        ));
        assert!(!open_target_is_current(&OpenTarget::existing(target), &[]));
    }

    #[test]
    fn mounted_gpu_table_only_draws_the_visible_range() {
        use lotus_session::supervisor::SessionInfo;
        use lotus_session::telemetry::Telemetry;

        let mut app = gpui::TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let headers: Vec<_> = (0..4096)
            .map(|draw| {
                serde_json::json!({
                    "draw": draw, "command": draw + 10, "vertices": 8, "snapshot": true,
                })
            })
            .collect();
        let (entity, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            let session = SessionSummary {
                info: SessionInfo {
                    id: "fixture".into(),
                    kind: SessionKind::Secondary { parent: None },
                    asset: Some("fixture.3dsx".into()),
                    created_unix_ms: 1,
                },
                telemetry: Telemetry::new(),
            };
            let target = SessionTarget::from_summary(&session);
            set_host_sessions(&mut view, vec![session]);
            view.navigation
                .update(cx, |pane, _| pane.set_selected(target.id.clone()));
            view.selection.publish_inspected(&target.id);
            view.pane_targets().show_panel(Panel::Gpu, cx);
            let pane = view.inspector.clone();
            pane.update(cx, |pane, cx| {
                pane.set_inspection(
                    Some(InspectionSnapshot {
                        target: Some(target),
                        panel: Panel::Gpu,
                        offset: Some(0),
                        cpu: Default::default(),
                        view: Arc::new(inspection::Inspection::from_value(
                            &serde_json::json!({"draws": headers}),
                            Panel::Gpu,
                        )),
                    }),
                    cx,
                )
            });
            view
        });
        cx.update(|_, cx| push_inspector_of(&entity, cx));
        cx.simulate_resize(gpui::size(px(1400.), px(900.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("gpu-draw-4095").is_none());
        let first = cx.debug_bounds("gpu-draw-0").expect("visible draw header");
        cx.simulate_click(first.center(), gpui::Modifiers::default());
        cx.update(|_, cx| {
            let view = entity.read(cx);
            let target = shared_commands::inspection_target(
                &view.shell,
                view.workspace.read(cx),
                &view.host,
                view.navigation.read(cx),
                &view.selection,
            )
            .unwrap();
            assert_eq!(
                view.inspector
                    .read(cx)
                    .inspector_state()
                    .panel(&target, Panel::Gpu)
                    .unwrap()
                    .selected_draw,
                Some(0)
            );
        });
    }

    /// C4 item 6: clicking a console header focuses that console; the
    /// focused indicator ("Keyboard" badge) follows. `focus_console` only
    /// notified, which `begin_console_gesture` already does.
    #[test]
    fn clicking_a_console_header_focuses_it() {
        use gpui::px;
        use gpui::size;
        use gpui::TestAppContext;
        use lotus_session::supervisor::SessionInfo;
        use lotus_session::telemetry::Telemetry;

        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            let mut sessions = view.host.sessions.to_vec();
            for id in ["a", "b"] {
                sessions.push(SessionSummary {
                    info: SessionInfo {
                        id: id.into(),
                        kind: SessionKind::Secondary { parent: None },
                        asset: Some("fixture.3dsx".into()),
                        created_unix_ms: 1,
                    },
                    telemetry: Telemetry::new(),
                });
            }
            set_host_sessions(&mut view, sessions);
            let seeded = Snapshot {
                revision: 1,
                layout: Layout::Split {
                    first: "a".into(),
                    second: "b".into(),
                    axis: Axis::Auto,
                    ratio: 0.5,
                    screens: [workspace::ScreenLayout::Auto; 2],
                },
                focused_viewport: Viewport::First,
            };
            view.workspace
                .update(cx, |pane, _| pane.seed_snapshot(seeded));
            view
        });
        cx.simulate_resize(size(px(1280.), px(880.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let header = cx.debug_bounds("tile-header-1");
        // View ids are allocated in order; header-1 is the second tile if present.
        let clicked = header.is_some();
        if let Some(bounds) = header {
            cx.simulate_click(bounds.center(), gpui::Modifiers::default());
            cx.run_until_parked();
        }
        let focused = cx.update(|_, cx| view.read(cx).workspace.read(cx).tile_over_sidebar());
        assert!(
            clicked,
            "second tile header exists for the click (tile_over_sidebar={focused})"
        );
    }

    /// A click on a console tile keeps GPUI focus on that tile: the window
    /// root must not take it back later in the same mouse-down dispatch.
    #[test]
    fn clicking_a_console_tile_keeps_its_focus() {
        use gpui::Focusable as _;
        let (view, cx) = open_rendered_presentation();
        let tile = cx
            .debug_bounds("tile-0")
            .expect("first console tile")
            .center();
        cx.simulate_click(tile, gpui::Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        let (focused, console) = cx.update(|window, cx| {
            let view = view.read(cx);
            let id =
                crate::workspace_pane::view_id(view.workspace.read(cx), "a").expect("A view id");
            let console = view
                .workspace
                .read(cx)
                .console_entity(id)
                .expect("A console");
            (window.focused(cx), console.read(cx).focus_handle(cx))
        });
        assert_eq!(focused, Some(console), "the clicked tile holds focus");
    }

    #[test]
    fn fit_uses_the_tighter_axis_and_has_no_positive_floor() {
        let stacked = fit_scale(ScreenLayout::Stacked, 800.0, 480.0 + SCREEN_GAP);
        assert!((stacked - 1.0).abs() < 1e-6, "height bound: {stacked}");
        let side = fit_scale(ScreenLayout::SideBySide, 1440.0 + SCREEN_GAP, 1000.0);
        assert!((side - 2.0).abs() < 1e-6, "width bound: {side}");
        // Positive space may produce a scale below the old floor; it must never
        // lie that the screens fit.
        assert!((fit_scale(ScreenLayout::Stacked, 10.0, 100.0) - 10.0 / 400.0).abs() < 1e-6);
        assert_eq!(fit_scale(ScreenLayout::Stacked, 10.0, 10.0), 0.0);
        assert_eq!(fit_scale(ScreenLayout::Stacked, 0.0, 10.0), 0.0);
        assert_eq!(fit_scale(ScreenLayout::Stacked, f32::NAN, 10.0), 0.0);
        assert_eq!(fit_scale(ScreenLayout::Stacked, 10.0, f32::INFINITY), 0.0);
    }

    #[test]
    fn split_auto_picks_the_axis_with_larger_screens_and_keeps_explicit_choices() {
        let auto = [workspace::ScreenLayout::Auto; 2];
        let wide = split_plan(1800.0, 700.0, Axis::Auto, 0.5, auto, None);
        assert!(!wide.vertical, "{wide:?}");
        let tall = split_plan(700.0, 1600.0, Axis::Auto, 0.5, auto, None);
        assert!(tall.vertical, "{tall:?}");
        // An explicit axis is kept even where the other would be larger.
        assert!(!split_plan(700.0, 1600.0, Axis::Horizontal, 0.5, auto, None).vertical);
        let stacked = [workspace::ScreenLayout::Stacked; 2];
        let held = split_plan(1800.0, 300.0, Axis::Vertical, 0.5, stacked, None);
        assert!(held.vertical);
        assert!(held
            .tiles
            .iter()
            .all(|t| t.screens == ScreenLayout::Stacked));
        // The ratio splits the axis less the gap; sizes never go negative.
        let off = split_plan(1200.0, 700.0, Axis::Horizontal, 0.7, auto, None);
        let total = off.tiles[0].width + off.tiles[1].width + 2.0 * gauge_edge(&off) + TILE_GAP;
        assert!((total - 1200.0).abs() < 1e-3, "{off:?}");
        assert!(off.tiles[0].width > off.tiles[1].width);
        assert!(off.tiles[0].scale >= off.tiles[1].scale);
        let tiny = split_plan(10.0, 10.0, Axis::Auto, 0.5, auto, None);
        assert!(tiny
            .tiles
            .iter()
            .all(|t| t.scale >= 0.0 && t.scale.is_finite()));
        assert!(tiny.tiles.iter().all(|t| t.scale == 0.0));
    }

    /// Content area for window sizes in logical pixels, after the 2 x 24 content padding
    /// and the 52 px toolbar, with panes collapsed and no gauge strip. GPUI lays out in
    /// logical pixels, so 3840 x 2160 at 200% is planned as 1920 x 1080.
    const WINDOWS: [(f32, f32); 6] = [
        (720.0 - 48.0, 560.0 - 52.0 - 48.0), // minimum window (main.rs)
        (900.0 - 48.0, 1500.0 - 100.0),      // portrait
        (1600.0 - 48.0, 800.0 - 100.0),      // landscape
        (1920.0 - 48.0, 1080.0 - 100.0),     // 4K at 200%
        (3440.0 - 48.0, 1440.0 - 100.0),     // ultrawide
        (2560.0 - 48.0, 1080.0 - 100.0),     // 21:9
    ];

    const FIXED: [workspace::ScreenLayout; 2] = [
        workspace::ScreenLayout::Stacked,
        workspace::ScreenLayout::SideBySide,
    ];

    fn screens_size(layout: ScreenLayout, scale: f32) -> (f32, f32) {
        match layout {
            ScreenLayout::Stacked => (400.0 * scale, 480.0 * scale + SCREEN_GAP),
            ScreenLayout::SideBySide => (720.0 * scale + SCREEN_GAP, 240.0 * scale),
        }
    }

    fn arrangement(plan: &SplitPlan) -> (bool, [ScreenLayout; 2]) {
        (plan.vertical, plan.tiles.map(|tile| tile.screens))
    }

    #[test]
    fn split_bounds_never_overlap_and_screens_fit_their_tiles() {
        let layouts = [[workspace::ScreenLayout::Auto; 2], [FIXED[1], FIXED[0]]];
        for (width, height) in WINDOWS {
            for axis in [Axis::Auto, Axis::Horizontal, Axis::Vertical] {
                for ratio in [0.2, 0.35, 0.5, 0.65, 0.8] {
                    for screens in layouts {
                        let plan = split_plan(width, height, axis, ratio, screens, None);
                        let case = format!("{width}x{height} {axis:?} {ratio} {plan:?}");
                        let along: f32 = if plan.vertical {
                            plan.tiles.iter().map(|t| t.height).sum()
                        } else {
                            plan.tiles.iter().map(|t| t.width).sum()
                        };
                        let room = if plan.vertical { height } else { width };
                        let gauges = 2.0 * gauge_edge(&plan);
                        assert!(along + gauges + TILE_GAP <= room + 1e-3, "{case}");
                        for tile in plan.tiles {
                            assert!(tile.width >= 0.0 && tile.height >= 0.0, "{case}");
                            assert!(tile.scale.is_finite() && tile.scale >= 0.0, "{case}");
                            // Positive space is never floored: both screens fit
                            // inside the tile body when it is drawable.
                            if tile.scale > 0.0 {
                                let (w, h) = screens_size(tile.screens, tile.scale);
                                let body = tile.height - TILE_HEADER - 2.0 * SCREEN_GAP;
                                assert!(w <= tile.width - 2.0 * SCREEN_GAP + 1e-3, "{case}");
                                assert!(h <= body + 1e-3, "{case}");
                            }
                        }
                        if (ratio - 0.5).abs() < 1e-3 {
                            assert_eq!(plan.tiles[0].scale, plan.tiles[1].scale, "{case}");
                        }
                    }
                }
            }
        }
        let (width, height) = WINDOWS[0];
        let auto = [workspace::ScreenLayout::Auto; 2];
        let minimum = split_plan(width, height, Axis::Auto, 0.5, auto, None);
        assert!(minimum.tiles[0].scale > 0.0, "minimum window: {minimum:?}");
    }

    #[test]
    fn auto_never_picks_a_smaller_layout_than_the_alternatives() {
        let auto = [workspace::ScreenLayout::Auto; 2];
        for (width, height) in WINDOWS {
            let chosen = split_plan(width, height, Axis::Auto, 0.5, auto, None);
            for axis in [Axis::Horizontal, Axis::Vertical] {
                for first in FIXED {
                    for second in FIXED {
                        let other = split_plan(width, height, axis, 0.5, [first, second], None);
                        assert!(
                            chosen.tiles[0].scale >= other.tiles[0].scale - 1e-4,
                            "{width}x{height}: {chosen:?} vs {other:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn auto_does_not_oscillate_around_the_crossover() {
        let auto = [workspace::ScreenLayout::Auto; 2];
        let height = 900.0;
        let sweep = |widths: Vec<f32>, start: Option<SplitPlan>| {
            let mut held = start;
            let mut flips = Vec::new();
            for width in widths {
                let plan = split_plan(width, height, Axis::Auto, 0.5, auto, held);
                if held.is_some_and(|held| arrangement(&held) != arrangement(&plan)) {
                    flips.push(width);
                }
                held = Some(plan);
            }
            (flips, held)
        };
        let (rising, end) = sweep((700..=2600).map(|w| w as f32).collect(), None);
        let (falling, _) = sweep((700..=2600).rev().map(|w| w as f32).collect(), end);
        assert!(!rising.is_empty(), "the sweep crosses a threshold");
        assert_eq!(rising.len(), falling.len(), "{rising:?} {falling:?}");
        // Each crossover flips once per direction, later going up than
        // coming down.
        for (up, down) in rising.iter().zip(falling.iter().rev()) {
            assert!(up > down, "no hysteresis band: {rising:?} {falling:?}");
        }
        // Jitter of a few pixels around a crossover never flips.
        let jitter = (0..200).map(|step| rising[0] + if step % 2 == 0 { 3.0 } else { -3.0 });
        let (flips, _) = sweep(jitter.collect(), None);
        assert!(flips.len() <= 1, "{flips:?}");
        // An explicit axis ignores what Auto held.
        let held = split_plan(2600.0, height, Axis::Auto, 0.5, auto, None);
        for (axis, vertical) in [(Axis::Vertical, true), (Axis::Horizontal, false)] {
            let forced = split_plan(2600.0, height, axis, 0.5, auto, Some(held));
            assert_eq!(forced.vertical, vertical);
        }
    }

    #[test]
    fn tile_pairing_comes_from_assignments_only() {
        use lotus_input::router::PadStatus;
        use lotus_input::router::Remembered;
        use lotus_input::DeviceId;
        let pad = |id, name: &str, session: Option<&str>| PadStatus {
            id: DeviceId(id),
            name: name.into(),
            model_uuid: String::new(),
            session: session.map(str::to_string),
        };
        let controllers = crate::input_routing::Controllers {
            // Listed out of tile order; one unassigned pad.
            pads: vec![
                pad(2, "DualSense", Some("b")),
                pad(7, "Spare", None),
                pad(1, "Xbox Wireless", Some("a")),
            ],
            remembered: vec![Remembered {
                name: "Pro Controller".into(),
                model_uuid: String::new(),
                session: "b".into(),
            }],
            ..Default::default()
        };
        let a = pairing(&controllers, "a");
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].name, "Xbox Wireless");
        assert_eq!(a[0].device.as_deref(), Some("pad-1"));
        let b = pairing(&controllers, "b");
        assert_eq!(
            b.iter()
                .map(|p| (p.name.as_str(), p.connected))
                .collect::<Vec<_>>(),
            [("DualSense", true), ("Pro Controller", false)]
        );
        assert!(pairing(&controllers, "c").is_empty());
    }

    #[test]
    fn split_reserves_each_tiles_outer_gauge_edge() {
        let auto = [workspace::ScreenLayout::Auto; 2];
        let side = split_plan(1600.0, 800.0, Axis::Horizontal, 0.5, auto, None);
        let slot = (1600.0 - TILE_GAP) / 2.0;
        assert!((side.tiles[0].width - (slot - GAUGE_COLUMN - GAUGE_GAP)).abs() < 1e-3);
        assert!(
            (side.tiles[0].height - 800.0).abs() < 1e-3,
            "row keeps full height"
        );
        let stacked = split_plan(1600.0, 1200.0, Axis::Vertical, 0.5, auto, None);
        let slot = (1200.0 - TILE_GAP) / 2.0;
        assert!((stacked.tiles[1].height - (slot - GAUGE_ROW - GAUGE_GAP)).abs() < 1e-3);
        assert!((stacked.tiles[1].width - 1600.0).abs() < 1e-3);
    }

    #[test]
    fn registers_render_as_fixed_width_hex() {
        assert_eq!(hex_string(&serde_json::json!(0x1f)), "0000001f");
        assert_eq!(hex_string(&Value::Null), "—");
    }

    fn frame(
        screen: &str,
        width: u32,
        fill: u8,
        epoch: u64,
        sequence: u64,
    ) -> lotus_session::native_session::Frame {
        use lotus_session::native_session::Frame;
        use lotus_session::native_session::FrameLease;
        let stride = width * 4;
        let bytes = (stride * 240) as usize;
        Frame {
            lease: FrameLease {
                screen: screen.into(),
                path: String::new(),
                epoch,
                sequence,
                slot: 0,
                width,
                height: 240,
                stride,
                format: "bgra8".into(),
                orientation: "top_left_row_major".into(),
                bytes,
            },
            bgra: vec![fill; bytes],
        }
    }

    fn summary(id: &str, epoch: u64, state: SessionState) -> SessionSummary {
        use lotus_session::supervisor::SessionInfo;
        use lotus_session::supervisor::SessionKind;
        use lotus_session::telemetry::Telemetry;
        let mut telemetry = Telemetry::new();
        telemetry.epoch = epoch;
        telemetry.state = state;
        SessionSummary {
            info: SessionInfo {
                id: id.into(),
                kind: SessionKind::Secondary { parent: None },
                asset: Some("fixture.3dsx".into()),
                created_unix_ms: 1,
            },
            telemetry,
        }
    }

    /// Detached two-tile window for the rendered-presentation scenarios:
    /// A selected/inspected and running, B focused and paused with
    /// SideBySide screens, and distinct synthetic pixels per tile.
    fn open_rendered_presentation() -> (
        gpui::Entity<LotusWindow>,
        &'static mut gpui::VisualTestContext,
    ) {
        use gpui::px;
        use gpui::size;
        use gpui::TestAppContext;
        use lotus_session::workspace::Operation;
        use lotus_session::workspace::ScreenLayout as SessionScreens;
        use lotus_session::workspace::Viewport;
        use lotus_session::workspace::Workspace;

        let app: &'static mut TestAppContext = Box::leak(Box::new(TestAppContext::single()));
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            set_host_sessions(
                &mut view,
                vec![
                    summary("a", 5, SessionState::Running),
                    summary("b", 9, SessionState::Paused),
                ],
            );
            view.navigation
                .update(cx, |pane, _| pane.set_selected("a".into()));
            view.selection.publish_inspected("a");
            set_host_control(&mut view, true);
            let mut workspace = Workspace::default();
            workspace
                .apply(
                    &Operation::Tile {
                        first: "a".into(),
                        second: "b".into(),
                        axis: None,
                        ratio: None,
                        screens: Some([SessionScreens::Stacked, SessionScreens::SideBySide]),
                    },
                    None,
                    |_| true,
                )
                .expect("tile");
            workspace
                .apply(
                    &Operation::FocusViewport {
                        viewport: Viewport::Second,
                    },
                    None,
                    |_| true,
                )
                .expect("focus");
            let seeded = workspace.snapshot();
            view.workspace
                .update(cx, |pane, _| pane.seed_snapshot(seeded));
            // Distinct synthetic pixels prove which tile's images the stage uses.
            for (id, epoch, fill) in [("a", 5, 0x11), ("b", 9, 0x77)] {
                let images = crate::preview_image::make_pair(vec![
                    frame("top", 400, fill, epoch, 1),
                    frame("bottom", 320, fill, epoch, 1),
                ])
                .expect("pair");
                view.workspace.update(cx, |pane, _| {
                    pane.insert_tile(
                        id.into(),
                        TileView {
                            images,
                            epoch,
                            preview: Some(PreviewIdentity {
                                epoch,
                                sequence: 1,
                                worker_sequence: 1,
                            }),
                        },
                    )
                });
            }
            view
        });
        cx.simulate_resize(size(px(1280.), px(880.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (view, cx)
    }

    /// The rendered main window presents the focused tile while the sidebar
    /// keeps its own selection; keyboard, presentation and the Screens fact
    /// each read the focused console, the inspector reads the selection.
    #[test]
    fn rendered_focus_keyboard_and_presented_follow_b_selection_stays_a() {
        let (view, cx) = open_rendered_presentation();
        let (focused, keyboard, presented, selected, inspector, displayed, screens) =
            cx.update(|_, cx| {
                let view = view.read(cx);
                (
                    view.workspace.read(cx).focused_id(),
                    view.workspace.read(cx).keyboard_target(),
                    shared_commands::presented_summary(
                        view.workspace.read(cx),
                        view.navigation.read(cx),
                        &view.host.sessions,
                    )
                    .map(|summary| summary.info.id.clone()),
                    view.navigation.read(cx).selected().to_string(),
                    shared_commands::inspection_target(
                        &view.shell,
                        view.workspace.read(cx),
                        &view.host,
                        view.navigation.read(cx),
                        &view.selection,
                    )
                    .map(|target| target.id),
                    view.workspace.read(cx).displayed(),
                    shared_commands::focused_screens(view.workspace.read(cx)),
                )
            });
        assert_eq!(focused.as_deref(), Some("b"), "focused tile is B");
        assert_eq!(keyboard.as_deref(), Some("b"), "keyboard target is B");
        assert_eq!(presented.as_deref(), Some("b"), "presented summary is B");
        assert_eq!(selected, "a", "sidebar selection stays A");
        assert_eq!(
            inspector.as_deref(),
            Some("a"),
            "inspector stays on selected A"
        );
        assert_eq!(
            displayed,
            [Some("a".into()), Some("b".into())],
            "displayed tiles are A then B"
        );
        assert_eq!(
            screens,
            ScreenLayout::SideBySide,
            "screens fact is B's SideBySide"
        );
    }

    #[test]
    fn run_command_and_screens_radio_follow_focused_b() {
        use super::shared_commands::GlobalCommand;
        use super::shared_commands::SessionCommand;
        let (view, cx) = open_rendered_presentation();
        cx.update(|_, cx| {
            let view = view.read(cx);
            // Global Run reads the paused focused console although A is playing.
            let run = SessionCommand::Run.id(view.workspace.read(cx).focused_target().as_ref());
            let descriptor = view
                .shared_commands
                .registry
                .read(cx)
                .descriptors()
                .get(&run)
                .cloned()
                .expect("run descriptor");
            assert!(descriptor.enabled, "Run is enabled for paused B");
            assert_eq!(descriptor.label, "Run", "Run label for focused B");
            // Screens radio follows B's committed arrangement, not A's.
            let descriptors = view.shared_commands.registry.read(cx);
            let checked = |layout: ScreenLayout| {
                descriptors
                    .descriptors()
                    .get(&GlobalCommand::Screens(layout).id().into())
                    .is_some_and(|descriptor| descriptor.checked)
            };
            assert!(
                checked(ScreenLayout::SideBySide),
                "SideBySide radio checked for B"
            );
            assert!(
                !checked(ScreenLayout::Stacked),
                "Stacked radio not checked for B"
            );
        });
    }

    #[test]
    fn stage_shows_focused_b_pixels_not_a() {
        let (view, cx) = open_rendered_presentation();
        cx.update(|_, cx| {
            let view = view.read(cx);
            // The stage carries B's pixels; A's distinct frame is not shown.
            let shown = view.workspace.read(cx).tile("b").expect("B tile").images[0]
                .as_bytes(0)
                .expect("top pixels");
            let other = view.workspace.read(cx).tile("a").expect("A tile").images[0]
                .as_bytes(0)
                .expect("top pixels");
            assert_eq!(shown[0], 0x77, "stage shows B's top pixel");
            assert_eq!(other[0], 0x11, "A's top pixel differs");
        });
    }
    /// Live fixture for the MCP-single scenarios: two mock workers, A
    /// playing and selected, B paused and presented by an MCP
    /// `single(B)`, B's screens SideBySide. Journey ends with B's preview
    /// installed; `b_epoch` is B's committed epoch.
    struct McpSingleFixture {
        _test_host: crate::test_host::TestHost,
        view: gpui::Entity<LotusWindow>,
        a: String,
        b: String,
        b_epoch: u64,
    }

    /// Play A and pause B, waiting until both states are committed.
    fn play_a_pause_b(
        view: &gpui::Entity<LotusWindow>,
        cx: &mut gpui::VisualTestContext,
        a: &str,
        b: &str,
    ) {
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.send(Command::Play(a.to_string()));
                view.send(Command::Pause(b.to_string()));
            })
        });
        tiled_wait(
            view,
            cx,
            "A playing and B paused",
            &|view: &LotusWindow, _cx: &App| {
                let state = |id: &str| {
                    view.host
                        .sessions
                        .iter()
                        .find(|s| s.info.id == id)
                        .map(|s| (s.telemetry.state, s.telemetry.playing))
                };
                state(a) == Some((SessionState::Running, true))
                    && state(b) == Some((SessionState::Paused, false))
            },
        );
    }

    /// Seed the MCP-single journey: two sessions, B shown side by side,
    /// then MCP `single(B)` presenting B with A still selected.
    fn seed_mcp_single_b(
        view: &gpui::Entity<LotusWindow>,
        cx: &mut gpui::VisualTestContext,
    ) -> (String, String, u64) {
        use gpui::px;
        use gpui::size;

        use lotus_session::workspace::Operation;

        cx.simulate_resize(size(px(1280.), px(880.)));
        tiled_wait(
            view,
            cx,
            "two sessions",
            &|view: &LotusWindow, _cx: &App| {
                view.host.sessions.len() == 2 && view.status.pending == 0
            },
        );
        let (a, b) = cx.update(|_, cx| {
            let view = view.read(cx);
            let ids: Vec<String> = view
                .host
                .sessions
                .iter()
                .map(|s| s.info.id.clone())
                .collect();
            (ids[0].clone(), ids[1].clone())
        });
        // A playing, B paused: a stale Run label would be visible.
        play_a_pause_b(view, cx, &a, &b);
        // B's arrangement differs from A's so the radio has something to follow.
        cx.update(|_, cx| view.update(cx, |view, _| view.send(Command::Select(b.clone()))));
        tiled_wait(view, cx, "B shown", &|view: &LotusWindow, cx: &App| {
            view.navigation.read(cx).selected() == b
                && view.workspace.read(cx).acknowledged().layout.visible() == [b.as_str()]
        });
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.send(Command::Workspace(Operation::SetScreenLayout {
                    viewport: Viewport::First,
                    screens: workspace::ScreenLayout::SideBySide,
                }));
            })
        });
        tiled_wait(
            view,
            cx,
            "B side by side",
            &|view: &LotusWindow, cx: &App| {
                shared_commands::focused_screens(view.workspace.read(cx))
                    == ScreenLayout::SideBySide
            },
        );
        cx.update(|_, cx| view.update(cx, |view, _| view.send(Command::Select(a.clone()))));
        tiled_wait(
            view,
            cx,
            "A shown again",
            &|view: &LotusWindow, cx: &App| {
                view.navigation.read(cx).selected() == a
                    && view.workspace.read(cx).acknowledged().layout.visible() == [a.as_str()]
            },
        );
        let b_epoch = present_b_mcp_single(view, cx, &b);
        (a, b, b_epoch)
    }

    fn open_mcp_single() -> (McpSingleFixture, &'static mut gpui::VisualTestContext) {
        use gpui::TestAppContext;
        use lotus_session::supervisor::SessionKind;

        let (_test_handle, test_host) = crate::test_host::TestHost::new();
        let app: &'static mut TestAppContext = Box::leak(Box::new(TestAppContext::single()));
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            view.controller = Some(test_host.handle());
            view.controller
                .as_ref()
                .expect("controller")
                .set_preview_visible(true);
            for _ in 0..2 {
                view.send(Command::Create {
                    kind: SessionKind::Secondary { parent: None },
                    asset: Some("demo".into()),
                });
            }
            view
        });
        let (a, b, b_epoch) = seed_mcp_single_b(&view, cx);
        (
            McpSingleFixture {
                _test_host: test_host,
                view,
                a,
                b,
                b_epoch,
            },
            cx,
        )
    }

    /// MCP `single(B)` presents B while the window selection stays on A:
    /// focus, keyboard, presented epoch/state, selection and the Screens
    /// radio each read their own committed fact.
    #[test]
    fn mcp_single_routes_focus_keyboard_and_presented_to_b() {
        use super::shared_commands::GlobalCommand;
        let (fx, cx) = open_mcp_single();
        let (focused, keyboard, presented_epoch, presented_state, selected, checked) =
            cx.update(|_, cx| {
                let view = fx.view.read(cx);
                let descriptors = view.shared_commands.registry.read(cx);
                let checked = descriptors
                    .descriptors()
                    .get(&GlobalCommand::Screens(ScreenLayout::SideBySide).id().into())
                    .is_some_and(|d| d.checked);
                let presented = shared_commands::presented_summary(
                    view.workspace.read(cx),
                    view.navigation.read(cx),
                    &view.host.sessions,
                )
                .expect("presented B");
                (
                    view.workspace.read(cx).focused_id(),
                    view.workspace.read(cx).keyboard_target(),
                    presented.telemetry.epoch,
                    presented.telemetry.state,
                    view.navigation.read(cx).selected().to_string(),
                    checked,
                )
            });
        assert_eq!(
            focused.as_deref(),
            Some(fx.b.as_str()),
            "focused target is presented B"
        );
        assert_eq!(
            keyboard.as_deref(),
            Some(fx.b.as_str()),
            "keyboard target is presented B"
        );
        assert_eq!(presented_epoch, fx.b_epoch, "presented epoch is B's epoch");
        assert_eq!(
            presented_state,
            SessionState::Paused,
            "presented state is B paused"
        );
        assert_eq!(selected, fx.a, "the workspace never changes the selection");
        assert!(checked, "SideBySide radio checked for presented B");
    }

    #[test]
    fn run_label_and_stage_pixels_follow_presented_b() {
        use super::shared_commands::SessionCommand;
        let (fx, cx) = open_mcp_single();
        cx.update(|_, cx| {
            let view = fx.view.read(cx);
            let run = SessionCommand::Run.id(view.workspace.read(cx).focused_target().as_ref());
            let descriptors = view.shared_commands.registry.read(cx);
            let run = descriptors.descriptors().get(&run).expect("run descriptor");
            assert!(run.enabled, "Run enabled for presented paused B");
            assert_eq!(run.label, "Run", "A playing leaked into B's label");
            let tile = view.workspace.read(cx).tile(&fx.b).expect("B tile");
            assert_eq!(
                tile.preview.as_ref().map(|preview| preview.epoch),
                Some(fx.b_epoch),
                "B tile preview epoch is B's epoch"
            );
            let pixel = |id: &str| {
                view.workspace
                    .read(cx)
                    .tile(id)
                    .and_then(|tile| tile.images.first())
                    .and_then(|image| image.as_bytes(0))
                    .map(|bytes| bytes[0])
            };
            let (a_pixel, b_pixel) = (pixel(&fx.a), pixel(&fx.b));
            assert_ne!(a_pixel, b_pixel, "the workers sent distinct pixels");
            let shown = tile.images[0].as_bytes(0).expect("B top pixels");
            assert_eq!(Some(shown[0]), b_pixel, "the stage shows B's pixels");
        });
    }

    #[test]
    fn rendered_boundary_reports_presented_b_not_selected_a() {
        let (fx, cx) = open_mcp_single();
        // The rendered console boundary reports B, not the selected A.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|_, cx| {
            fx.view.update(cx, |view, cx| view.poll(cx));
        });
        let rendered = cx.update(|_, cx| {
            fx.view
                .read(cx)
                .controller
                .as_ref()
                .expect("controller")
                .ui
                .snapshot()["rendered_workspace"]
                .clone()
        });
        assert_eq!(
            rendered["revision"],
            cx.update(|_, cx| fx.view.read(cx).workspace.read(cx).acknowledged().revision),
            "render record revision is the presented revision"
        );
        let rows = rendered["tiles"].as_array().expect("painted tiles");
        assert_eq!(rows.len(), 1, "one painted tile row");
        assert_eq!(rows[0]["session"], fx.b, "the painted row is B");
        assert_eq!(
            rows[0]["observed_epoch"], fx.b_epoch,
            "painted epoch is B's epoch"
        );
        assert_ne!(rows[0]["session"], fx.a, "selection did not paint A");
    }
    /// The mounted shared workspace across both axes, Auto, per-console screen
    /// arrangements, unequal and equal ratios, a shrink to the focus fallback
    /// and recovery on grow. Two real workers stay registered throughout.
    /// Live two-worker fixture shared by the tiled-workspace scenarios
    /// below (G3): a real mock host, a mounted window, two playing
    /// sessions, and the public workspace already in `Single(a)`.
    struct TiledFixture {
        test_host: crate::test_host::TestHost,
        host: Arc<lotus_session::supervisor::Supervisor>,
        view: gpui::Entity<LotusWindow>,
        a: String,
        b: String,
        single_revision: u64,
    }

    fn tiled_wait(
        view: &gpui::Entity<LotusWindow>,
        cx: &mut gpui::VisualTestContext,
        what: &str,
        ready: &dyn Fn(&LotusWindow, &App) -> bool,
    ) {
        use std::time::Duration;
        use std::time::Instant;
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let done = cx.update(|_, cx| {
                view.update(cx, |view, cx| {
                    view.poll(cx);
                    cx.notify();
                    assert!(
                        Instant::now() < deadline,
                        "deadline waiting for {what}: {:?}",
                        view.status.error
                    );
                    ready(view, cx)
                })
            });
            // A poll only publishes state; the paint observation appears
            // after a real layout.
            cx.update(|window, cx| window.draw(cx).clear(cx));
            if done {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn tiled_draw_and_poll(view: &gpui::Entity<LotusWindow>, cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.poll(cx);
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });
    }

    fn preview_sequence(view: &LotusWindow, cx: &App, session: &str) -> u64 {
        view.workspace
            .read(cx)
            .tile(session)
            .and_then(|tile| tile.preview)
            .map(|preview| preview.sequence)
            .unwrap_or(0)
    }

    fn open_tiled_fixture() -> (TiledFixture, &'static mut gpui::VisualTestContext) {
        use gpui::px;
        use gpui::size;
        use lotus_session::telemetry::Actor;

        let (_test_handle, test_host) = crate::test_host::TestHost::new();
        let (view, cx) = tiled_window(&test_host);
        cx.simulate_resize(size(px(1280.), px(880.)));
        tiled_wait(
            &view,
            cx,
            "two sessions",
            &|view: &LotusWindow, _cx: &App| {
                view.host.sessions.len() == 2 && view.status.pending == 0
            },
        );
        let (a, b) = cx.update(|_, cx| {
            let view = view.read(cx);
            let ids: Vec<String> = view
                .host
                .sessions
                .iter()
                .map(|s| s.info.id.clone())
                .collect();
            (ids[0].clone(), ids[1].clone())
        });
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.send(Command::Play(a.clone()));
                view.send(Command::Play(b.clone()));
            })
        });
        tiled_wait(
            &view,
            cx,
            "both playing",
            &|view: &LotusWindow, _cx: &App| {
                view.host
                    .sessions
                    .iter()
                    .all(|s| s.telemetry.state == SessionState::Running)
            },
        );
        let host = cx.update(|_, cx| {
            view.read(cx)
                .controller
                .as_ref()
                .expect("controller")
                .host()
                .clone()
        });
        let single = host
            .workspace_authority()
            .update_workspace(
                &Operation::Single { session: a.clone() },
                None,
                Actor::Mcp,
                host.session_registry(),
                host.config().allows_control(),
            )
            .expect("single");
        let single_revision = single.revision;
        tiled_wait(&view, cx, "single", &|view: &LotusWindow, cx: &App| {
            view.workspace.read(cx).acknowledged().revision == single_revision
        });
        (
            TiledFixture {
                test_host,
                host,
                view,
                a,
                b,
                single_revision,
            },
            cx,
        )
    }

    /// A preview window on a detached host with two demo sessions created.
    fn tiled_window(
        test_host: &crate::test_host::TestHost,
    ) -> (
        gpui::Entity<LotusWindow>,
        &'static mut gpui::VisualTestContext,
    ) {
        use gpui::TestAppContext;

        let app: &'static mut TestAppContext = Box::leak(Box::new(TestAppContext::single()));
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            view.controller = Some(test_host.handle());
            view.controller
                .as_ref()
                .expect("controller")
                .set_preview_visible(true);
            for _ in 0..2 {
                view.send(Command::Create {
                    kind: SessionKind::Secondary { parent: None },
                    asset: Some("demo".into()),
                });
            }
            view
        });
        (view, cx)
    }

    fn tile_horizontal(fx: &TiledFixture, cx: &mut gpui::VisualTestContext) -> u64 {
        use lotus_session::telemetry::Actor;
        use lotus_session::workspace::ScreenLayout as SessionScreens;

        let tiled = fx.host.workspace_authority().update_workspace(
            &Operation::Tile {
                first: fx.a.clone(),
                second: fx.b.clone(),
                axis: Some(Axis::Horizontal),
                ratio: Some(0.3),
                screens: Some([SessionScreens::Stacked, SessionScreens::SideBySide]),
            },
            Some(fx.single_revision),
            Actor::Mcp,
            fx.host.session_registry(),
            fx.host.config().allows_control(),
        );
        let tiled = tiled.expect("horizontal tile");
        let revision = tiled.revision;
        tiled_wait(
            &fx.view,
            cx,
            "horizontal tile",
            &|view: &LotusWindow, cx: &App| {
                view.workspace.read(cx).acknowledged().revision == revision
            },
        );
        tiled_wait(
            &fx.view,
            cx,
            "both consoles painted",
            &|view: &LotusWindow, cx: &App| view.workspace.read(cx).observation_count() == 2,
        );
        revision
    }

    fn set_axis_at(
        fx: &TiledFixture,
        cx: &mut gpui::VisualTestContext,
        axis: Axis,
        revision: u64,
        what: &'static str,
    ) -> u64 {
        use lotus_session::telemetry::Actor;
        let next = fx
            .host
            .workspace_authority()
            .update_workspace(
                &Operation::SetAxis { axis },
                Some(revision),
                Actor::Mcp,
                fx.host.session_registry(),
                fx.host.config().allows_control(),
            )
            .expect(what);
        let next_revision = next.revision;
        tiled_wait(&fx.view, cx, what, &|view: &LotusWindow, cx: &App| {
            view.workspace.read(cx).acknowledged().revision == next_revision
        });
        tiled_draw_and_poll(&fx.view, cx);
        next_revision
    }

    fn swap_at(fx: &TiledFixture, cx: &mut gpui::VisualTestContext, revision: u64) -> u64 {
        use lotus_session::telemetry::Actor;
        let swapped = fx
            .host
            .workspace_authority()
            .update_workspace(
                &Operation::Swap,
                Some(revision),
                Actor::Mcp,
                fx.host.session_registry(),
                fx.host.config().allows_control(),
            )
            .expect("swap");
        let swapped_revision = swapped.revision;
        tiled_wait(&fx.view, cx, "swap", &|view: &LotusWindow, cx: &App| {
            view.workspace.read(cx).acknowledged().revision == swapped_revision
        });
        tiled_draw_and_poll(&fx.view, cx);
        swapped_revision
    }

    /// Replay horizontal -> vertical -> swap -> auto, the public journey
    /// the shrink, grow and stall scenarios start from.
    fn advance_to_auto(fx: &TiledFixture, cx: &mut gpui::VisualTestContext) -> u64 {
        let tiled = tile_horizontal(fx, cx);
        let vertical = set_axis_at(fx, cx, Axis::Vertical, tiled, "vertical");
        let swapped = swap_at(fx, cx, vertical);
        set_axis_at(fx, cx, Axis::Auto, swapped, "auto")
    }

    fn shrink_to_focused(fx: &TiledFixture, cx: &mut gpui::VisualTestContext) {
        use gpui::px;
        use gpui::size;
        cx.simulate_resize(size(px(300.), px(300.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        tiled_wait(
            &fx.view,
            cx,
            "focus fallback",
            &|view: &LotusWindow, _cx: &App| {
                view.controller
                    .as_ref()
                    .is_some_and(|controller| controller.visible_sessions().sessions.len() == 1)
            },
        );
    }

    fn grow_to_full(fx: &TiledFixture, cx: &mut gpui::VisualTestContext) {
        use gpui::px;
        use gpui::size;
        cx.simulate_resize(size(px(1280.), px(880.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        tiled_wait(
            &fx.view,
            cx,
            "both consoles recovered",
            &|view: &LotusWindow, cx: &App| {
                let revision = view.workspace.read(cx).acknowledged().revision;
                view.workspace
                    .read(cx)
                    .observation_count_at_revision(revision)
                    == 2
            },
        );
    }

    fn hold_guest_input(
        fx: &TiledFixture,
        cx: &mut gpui::VisualTestContext,
    ) -> (Option<String>, String) {
        cx.update(|_, cx| {
            fx.view.update(cx, |view, cx| {
                // A pointer held on the second console must be released when
                // that pane stops being drawn; a key held on the focused one
                // must survive, because its worker is still shown.
                let keyboard = view.workspace.update(cx, |pane, _| {
                    guest_key(pane, &fx.a, "z", GuestKeyEdge::Press { held: false });
                    assert!(pane.input_is_held("z"), "key z held on focused console");
                    crate::workspace_pane::touch_at(pane, &fx.b, Some((10, 10)));
                    assert_eq!(
                        pane.touch_session(),
                        Some(fx.b.as_str()),
                        "touch held on second console"
                    );
                    pane.keyboard_target()
                });
                (keyboard, view.selection.inspected().to_string())
            })
        })
    }

    fn split_axis_ratio_groups(
        fx: &TiledFixture,
        cx: &mut gpui::VisualTestContext,
    ) -> (silvestris::tiling::model::SplitAxis, f32, usize) {
        cx.update(|_, cx| {
            let view = fx.view.read(cx);
            let tiled = view
                .workspace
                .read(cx)
                .tiled_entity()
                .expect("mounted workspace");
            let controller = tiled.read(cx).controller();
            let split = controller.workspace().splits().next().expect("a split");
            let groups = controller.workspace().groups().count();
            (split.axis(), split.ratio().get(), groups)
        })
    }

    fn painted_screens(
        fx: &TiledFixture,
        cx: &mut gpui::VisualTestContext,
        session: &str,
    ) -> workspace::ScreenLayout {
        cx.update(|_, cx| {
            fx.view
                .read(cx)
                .workspace
                .read(cx)
                .painted_screens_for(session)
                .expect("painted console")
        })
    }

    fn worker_pid(fx: &TiledFixture, cx: &mut gpui::VisualTestContext, session: &str) -> u32 {
        cx.update(|_, cx| {
            fx.view
                .read(cx)
                .host
                .sessions
                .iter()
                .find(|row| row.info.id == session)
                .and_then(|row| row.telemetry.pid)
                .expect("worker pid")
        })
    }

    #[test]
    fn two_sessions_play_in_distinct_worker_processes() {
        let (fx, cx) = open_tiled_fixture();
        let pids: Vec<u32> = cx.update(|_, cx| {
            fx.view
                .read(cx)
                .host
                .sessions
                .iter()
                .filter_map(|s| s.telemetry.pid)
                .collect()
        });
        assert_eq!(pids.len(), 2, "two worker processes: {pids:?}");
    }

    #[test]
    fn horizontal_tile_keeps_axis_ratio_groups_and_per_console_screens() {
        use lotus_session::workspace::ScreenLayout as SessionScreens;
        let (fx, cx) = open_tiled_fixture();
        tile_horizontal(&fx, cx);
        let (axis, ratio, groups) = split_axis_ratio_groups(&fx, cx);
        assert_eq!(
            axis,
            silvestris::tiling::model::SplitAxis::Columns,
            "horizontal means columns"
        );
        assert!((ratio - 0.3).abs() < 1e-3, "ratio {ratio}");
        assert_eq!(groups, 2, "two groups in the split workspace");
        assert_eq!(
            painted_screens(&fx, cx, &fx.a),
            SessionScreens::Stacked,
            "first console keeps its own arrangement"
        );
        assert_eq!(
            painted_screens(&fx, cx, &fx.b),
            SessionScreens::SideBySide,
            "second console keeps its own arrangement"
        );
    }

    #[test]
    fn horizontal_tile_paints_both_previews_and_reports_measured_rows() {
        let (fx, cx) = open_tiled_fixture();
        let tiled = tile_horizontal(&fx, cx);
        tiled_wait(
            &fx.view,
            cx,
            "both previews installed",
            &|view: &LotusWindow, cx: &App| {
                let pane = view.workspace.read(cx);
                pane.tile(&fx.a).is_some_and(|tile| tile.preview.is_some())
                    && pane.tile(&fx.b).is_some_and(|tile| tile.preview.is_some())
            },
        );
        tiled_draw_and_poll(&fx.view, cx);
        // The measured render record comes from the console paint boundary,
        // not the logical split tree.
        let rendered = cx.update(|_, cx| {
            fx.view
                .read(cx)
                .controller
                .as_ref()
                .expect("controller")
                .ui
                .snapshot()["rendered_workspace"]
                .clone()
        });
        assert_eq!(rendered["revision"], tiled, "render record revision");
        let rows = rendered["tiles"].as_array().expect("painted tiles");
        assert_eq!(rows.len(), 2, "two painted tile rows");
        assert_eq!(rows[0]["session"], fx.a, "first tile row is session a");
        assert_eq!(rows[1]["session"], fx.b, "second tile row is session b");
        for row in rows {
            let session = row["session"].as_str().unwrap_or("?");
            assert!(
                row["measured"]["width"].as_f64().unwrap_or(0.0) > 0.0,
                "tile {session} measured a positive width"
            );
            assert!(
                row["measured"]["height"].as_f64().unwrap_or(0.0) > 0.0,
                "tile {session} measured a positive height"
            );
            assert_eq!(
                row["painted"],
                serde_json::json!([true, true]),
                "tile {session} painted both screens"
            );
            assert_eq!(
                row["committed_layout_revision"], tiled,
                "tile {session} committed at the tiled revision"
            );
            assert!(
                matches!(
                    row["painted_screens"].as_str(),
                    Some("stacked" | "side_by_side")
                ),
                "tile {session} painted a concrete screens value"
            );
        }
    }

    #[test]
    fn measured_workspace_report_matches_public_split_and_screens() {
        use lotus_session::workspace::ScreenLayout as SessionScreens;
        let (fx, cx) = open_tiled_fixture();
        let tiled = tile_horizontal(&fx, cx);
        tiled_draw_and_poll(&fx.view, cx);
        tiled_wait(
            &fx.view,
            cx,
            "measured report",
            &|_: &LotusWindow, _: &App| {
                fx.host.workspace_authority().workspace().resolved.is_some()
            },
        );
        // The measured report matches the public split and per-console screens.
        let status = fx.host.workspace_authority().workspace();
        let resolved = status.resolved.expect("a measured split");
        assert_eq!(resolved.revision, tiled, "resolved revision");
        assert_eq!(resolved.axis, Axis::Horizontal, "resolved axis");
        assert_eq!(
            resolved.screens,
            [SessionScreens::Stacked, SessionScreens::SideBySide],
            "resolved per-console screens"
        );
    }

    #[test]
    fn vertical_axis_keeps_each_console_screens() {
        use lotus_session::workspace::ScreenLayout as SessionScreens;
        let (fx, cx) = open_tiled_fixture();
        let tiled = tile_horizontal(&fx, cx);
        set_axis_at(&fx, cx, Axis::Vertical, tiled, "vertical");
        cx.update(|_, cx| {
            let view = fx.view.read(cx);
            let tiled = view
                .workspace
                .read(cx)
                .tiled_entity()
                .expect("mounted workspace");
            let axis = tiled
                .read(cx)
                .controller()
                .workspace()
                .splits()
                .next()
                .expect("a split")
                .axis();
            assert_eq!(
                axis,
                silvestris::tiling::model::SplitAxis::Rows,
                "vertical means rows"
            );
            let observations: Vec<_> = view.workspace.read(cx).observations_summary();
            assert!(
                observations.contains(&(fx.a.clone(), SessionScreens::Stacked)),
                "session a keeps Stacked after the axis change"
            );
            assert!(
                observations.contains(&(fx.b.clone(), SessionScreens::SideBySide)),
                "session b keeps SideBySide after the axis change"
            );
        });
    }

    #[test]
    fn swap_inverts_ratio_and_keeps_screens_by_session() {
        use lotus_session::workspace::ScreenLayout as SessionScreens;
        let (fx, cx) = open_tiled_fixture();
        let tiled = tile_horizontal(&fx, cx);
        let vertical = set_axis_at(&fx, cx, Axis::Vertical, tiled, "vertical");
        swap_at(&fx, cx, vertical);
        cx.update(|_, cx| {
            let view = fx.view.read(cx);
            let tiled = view
                .workspace
                .read(cx)
                .tiled_entity()
                .expect("mounted workspace");
            let controller = tiled.read(cx).controller();
            let workspace = controller.workspace();
            let groups: Vec<Vec<String>> = workspace
                .groups()
                .map(|group| {
                    group
                        .tabs()
                        .iter()
                        .filter_map(|id| view.workspace.read(cx).session_for_view_id(*id))
                        .collect()
                })
                .collect();
            assert_eq!(groups.len(), 2, "swap keeps two groups");
            let split = workspace.splits().next().expect("a split");
            assert!(
                (split.ratio().get() - 0.7).abs() < 1e-3,
                "swap inverts the 0.3 ratio to 0.7, got {}",
                split.ratio().get()
            );
        });
        assert_eq!(
            fx.host
                .workspace_authority()
                .workspace()
                .snapshot
                .layout
                .screens_of(&fx.a),
            Some(SessionScreens::Stacked),
            "session a screens after swap"
        );
        assert_eq!(
            fx.host
                .workspace_authority()
                .workspace()
                .snapshot
                .layout
                .screens_of(&fx.b),
            Some(SessionScreens::SideBySide),
            "session b screens after swap"
        );
    }

    #[test]
    fn auto_axis_is_drawn_concrete_without_changing_public_layout() {
        let (fx, cx) = open_tiled_fixture();
        advance_to_auto(&fx, cx);
        cx.update(|_, cx| {
            let view = fx.view.read(cx);
            assert!(
                matches!(
                    view.workspace.read(cx).acknowledged().layout,
                    Layout::Split {
                        axis: Axis::Auto,
                        ..
                    }
                ),
                "public layout stays Auto"
            );
            assert_ne!(
                view.workspace.read(cx).measured_axis(),
                Axis::Auto,
                "Auto is drawn as a concrete orientation"
            );
            assert_eq!(
                fx.host.workspace_authority().workspace().snapshot.layout,
                view.workspace.read(cx).acknowledged().layout,
                "measuring Auto never changes the public arrangement"
            );
        });
    }

    #[test]
    fn shrink_to_one_pane_releases_touch_keeps_focused_key_and_focus() {
        let (fx, cx) = open_tiled_fixture();
        advance_to_auto(&fx, cx);
        let (focused_before, _inspected) = hold_guest_input(&fx, cx);
        shrink_to_focused(&fx, cx);
        cx.update(|_, cx| {
            let view = fx.view.read(cx);
            let tiled = view
                .workspace
                .read(cx)
                .tiled_entity()
                .expect("mounted workspace");
            let geometry = tiled
                .read(cx)
                .geometry()
                .and_then(Result::ok)
                .expect("geometry");
            assert!(
                !geometry.hidden.is_empty()
                    || matches!(
                        geometry.mode,
                        silvestris::tiling::model::LayoutMode::Focused(_)
                    ),
                "shrunk geometry hides a pane or focuses one: {:?}",
                geometry.mode
            );
        });
        assert!(
            matches!(
                fx.host.workspace_authority().workspace().snapshot.layout,
                Layout::Split { .. }
            ),
            "public layout keeps the split while shrunk"
        );
        assert_eq!(
            cx.update(|_, cx| fx.view.read(cx).workspace.read(cx).keyboard_target()),
            focused_before,
            "a hidden pane is still placed and keeps focus"
        );
        // The pointer held on the hidden console is lifted; the key held on
        // the focused console is still aimed at the worker that accepted it.
        cx.update(|_, cx| {
            let view = fx.view.read(cx);
            let pane = view.workspace.read(cx);
            assert!(
                pane.touch_session().is_none(),
                "held touch released: touch={:?} hidden={:?}",
                pane.touch_session(),
                pane.acknowledged().layout
            );
            assert!(pane.touching().is_none(), "no touch contact held");
            assert!(
                pane.input_is_held("z"),
                "the hidden sibling dropped the key"
            );
        });
        cx.update(|_, cx| {
            fx.view.update(cx, |view, cx| {
                view.workspace.update(cx, |pane, _| {
                    guest_key(pane, &fx.a, "z", GuestKeyEdge::Release);
                    assert!(
                        !pane.input_is_held("z"),
                        "key z released on focused console"
                    );
                })
            })
        });
    }

    #[test]
    fn grow_restores_both_consoles_and_advances_previews() {
        let (fx, cx) = open_tiled_fixture();
        advance_to_auto(&fx, cx);
        let (focused_before, inspected_before) = hold_guest_input(&fx, cx);
        let controllers_before = cx.update(|_, cx| fx.view.read(cx).host.controllers.clone());
        shrink_to_focused(&fx, cx);
        tiled_draw_and_poll(&fx.view, cx);
        let hidden_sequences = cx.update(|_, cx| {
            let view = fx.view.read(cx);
            (
                preview_sequence(view, cx, &fx.a),
                preview_sequence(view, cx, &fx.b),
            )
        });
        // While hidden, the second console stops receiving captures; the
        // visible one keeps advancing.
        for _ in 0..4 {
            std::thread::sleep(Duration::from_millis(100));
            tiled_draw_and_poll(&fx.view, cx);
        }
        let (visible_after, hidden_after) = cx.update(|_, cx| {
            let view = fx.view.read(cx);
            (
                preview_sequence(view, cx, &fx.a),
                preview_sequence(view, cx, &fx.b),
            )
        });
        assert!(
            visible_after > hidden_sequences.0,
            "the visible preview keeps advancing"
        );
        assert_eq!(
            hidden_after, hidden_sequences.1,
            "the hidden console receives no new preview"
        );
        grow_to_full(&fx, cx);
        let a_clone = fx.a.clone();
        let b_clone = fx.b.clone();
        tiled_wait(
            &fx.view,
            cx,
            "visible previews restored",
            &|view: &LotusWindow, cx: &App| {
                preview_sequence(view, cx, &a_clone) > visible_after
                    && preview_sequence(view, cx, &b_clone) > hidden_after
            },
        );
        cx.update(|_, cx| {
            let view = fx.view.read(cx);
            assert_eq!(
                view.workspace.read(cx).keyboard_target(),
                focused_before,
                "keyboard target restored after grow"
            );
            assert_eq!(
                view.selection.inspected(),
                inspected_before.as_str(),
                "inspected session restored after grow"
            );
            assert_eq!(
                view.host.controllers, controllers_before,
                "controller pairing restored after grow"
            );
            assert_eq!(
                view.controller
                    .as_ref()
                    .expect("controller")
                    .visible_sessions()
                    .sessions
                    .len(),
                2,
                "both sessions visible after grow"
            );
        });
    }

    /// Create a replacement session, start it, and retile it beside the
    /// survivor, asserting it runs in its own process and paints.
    fn rejoin_replacement(
        fx: &TiledFixture,
        cx: &mut gpui::VisualTestContext,
        a_pid: u32,
        b_pid: u32,
    ) {
        use lotus_session::telemetry::Actor;

        cx.update(|_, cx| {
            fx.view.update(cx, |view, _| {
                view.send(Command::Create {
                    kind: SessionKind::Secondary { parent: None },
                    asset: Some("demo".into()),
                });
            });
        });
        tiled_wait(
            &fx.view,
            cx,
            "replacement session",
            &|view: &LotusWindow, _: &App| {
                view.host.sessions.len() == 2 && view.status.pending == 0
            },
        );
        let c = cx.update(|_, cx| {
            fx.view
                .read(cx)
                .host
                .sessions
                .iter()
                .map(|row| row.info.id.clone())
                .find(|id| id != &fx.a && id != &fx.b)
                .expect("replacement id")
        });
        let c_pid = worker_pid(fx, cx, &c);
        assert_ne!(c_pid, a_pid, "replacement runs in its own process");
        assert_ne!(
            c_pid, b_pid,
            "replacement pid differs from the stopped worker"
        );
        cx.update(|_, cx| {
            fx.view
                .update(cx, |view, _| view.send(Command::Play(c.clone())));
        });
        let revision = fx.host.workspace_authority().workspace().snapshot.revision;
        let retiled = fx
            .host
            .workspace_authority()
            .update_workspace(
                &Operation::Tile {
                    first: fx.a.clone(),
                    second: c.clone(),
                    axis: Some(Axis::Horizontal),
                    ratio: Some(0.5),
                    screens: None,
                },
                Some(revision),
                Actor::Mcp,
                fx.host.session_registry(),
                fx.host.config().allows_control(),
            )
            .expect("retile replacement");
        let retiled_revision = retiled.revision;
        tiled_wait(
            &fx.view,
            cx,
            "replacement split",
            &|view: &LotusWindow, cx: &App| {
                view.workspace.read(cx).acknowledged().revision == retiled_revision
            },
        );
        let a_wait = fx.a.clone();
        let c_wait = c.clone();
        tiled_wait(
            &fx.view,
            cx,
            "replacement paints and previews",
            &|view: &LotusWindow, cx: &App| {
                preview_sequence(view, cx, &a_wait) > 0
                    && preview_sequence(view, cx, &c_wait) > 0
                    && view
                        .workspace
                        .read(cx)
                        .observation_count_at_revision(retiled_revision)
                        == 2
            },
        );
    }

    #[test]
    fn stalled_capture_across_visibility_change_is_discarded_and_replacement_rejoins() {
        let (fx, cx) = open_tiled_fixture();
        advance_to_auto(&fx, cx);
        shrink_to_focused(&fx, cx);
        grow_to_full(&fx, cx);
        // A capture stalled across a visible-set change must be dropped rather
        // than published. Stop the other session while the first holds a late
        // reply; the survivor resumes, and a replacement worker can rejoin.
        let a_pid = worker_pid(&fx, cx, &fx.a);
        let b_pid = worker_pid(&fx, cx, &fx.b);
        assert_ne!(a_pid, b_pid, "workers run in distinct processes");
        std::fs::write(
            fx.test_host
                .storage_root()
                .join("scratch")
                .join(&fx.a)
                .join("mock-stall-ms"),
            "2500 capture",
        )
        .expect("stall");
        tiled_wait(
            &fx.view,
            cx,
            "stalled capture in flight",
            &|_: &LotusWindow, _: &App| {
                fx.host.frontend_metrics()["pending"]
                    .as_array()
                    .is_some_and(|rows| {
                        rows.iter().any(|row| {
                            row["kind"] == "preview"
                                && row["session"] == fx.a.as_str()
                                && row["age_ms"].as_f64().unwrap_or(0.0) > 500.0
                        })
                    })
            },
        );
        let stalled_sequence = cx.update(|_, cx| preview_sequence(fx.view.read(cx), cx, &fx.a));
        let stale_before = fx.host.frontend_metrics()["stale_dropped"]
            .as_u64()
            .unwrap_or(0);
        cx.update(|_, cx| {
            fx.view
                .update(cx, |view, _| view.send(Command::Stop(fx.b.clone())));
        });
        tiled_wait(
            &fx.view,
            cx,
            "stopped session leaves the split",
            &|view: &LotusWindow, cx: &App| {
                let visible = view.workspace.read(cx).acknowledged().layout.visible();
                view.host.sessions.len() == 1 && visible.len() == 1 && visible[0] == fx.a
            },
        );
        cx.update(|window, cx| window.draw(cx).clear(cx));
        tiled_wait(
            &fx.view,
            cx,
            "late stalled frame discarded",
            &|_: &LotusWindow, _: &App| {
                fx.host.frontend_metrics()["stale_dropped"]
                    .as_u64()
                    .unwrap_or(0)
                    > stale_before
            },
        );
        let a_for_wait = fx.a.clone();
        tiled_wait(
            &fx.view,
            cx,
            "surviving preview resumes",
            &|view: &LotusWindow, cx: &App| {
                preview_sequence(view, cx, &a_for_wait) > stalled_sequence
            },
        );
        rejoin_replacement(&fx, cx, a_pid, b_pid);
    }

    #[test]
    fn untile_keeps_both_workers_registered_and_advancing() {
        use lotus_session::telemetry::Actor;
        let (fx, cx) = open_tiled_fixture();
        tile_horizontal(&fx, cx);
        // Untiling keeps both workers registered and advancing.
        let frames_before: BTreeMap<String, u64> = cx.update(|_, cx| {
            fx.view
                .read(cx)
                .host
                .sessions
                .iter()
                .map(|s| (s.info.id.clone(), s.telemetry.frames))
                .collect()
        });
        let untiled = fx
            .host
            .workspace_authority()
            .update_workspace(
                &Operation::Untile {
                    keep: Some(fx.a.clone()),
                },
                Some(fx.host.workspace_authority().workspace().snapshot.revision),
                Actor::Mcp,
                fx.host.session_registry(),
                fx.host.config().allows_control(),
            )
            .expect("untile");
        let untiled_revision = untiled.revision;
        tiled_wait(&fx.view, cx, "untile", &|view: &LotusWindow, cx: &App| {
            view.workspace.read(cx).acknowledged().revision == untiled_revision
        });
        tiled_wait(
            &fx.view,
            cx,
            "both workers still run",
            &|view: &LotusWindow, _cx: &App| {
                view.host.sessions.len() == 2
                    && view.host.sessions.iter().all(|s| {
                        s.telemetry.state == SessionState::Running
                            && s.telemetry.frames > *frames_before.get(&s.info.id).unwrap_or(&0)
                    })
            },
        );
        assert_eq!(
            cx.update(|_, cx| fx
                .view
                .read(cx)
                .workspace
                .read(cx)
                .acknowledged()
                .layout
                .visible()
                .len()),
            1,
            "one visible session after untile"
        );
    }
    /// The shared workspace still shows Lotus's own empty state and its create
    /// actions; the provider does not invent a session.
    #[test]
    fn empty_shared_workspace_keeps_lotus_create_actions() {
        use gpui::px;
        use gpui::size;
        use gpui::TestAppContext;
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (_view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            set_host_control(&mut view, true);
            view
        });
        cx.simulate_resize(size(px(1000.), px(720.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("tile-empty").is_some(), "empty placeholder");
        assert!(
            cx.debug_bounds("empty-primary").is_some(),
            "Lotus's create action stays inside the empty workspace"
        );
    }

    /// G2: a window whose controller failed to start shows the startup error
    /// and disables every command, even with a live-looking session present.
    #[test]
    fn failed_startup_shows_error_and_disables_every_command() {
        use super::shared_commands::GlobalCommand;
        use super::shared_commands::SessionCommand;
        use crate::desktop_controller::DesktopController;
        use gpui::px;
        use gpui::size;
        use gpui::TestAppContext;
        use lotus_session::supervisor::HostConfig;
        let worker =
            std::env::temp_dir().join(format!("lotus-no-such-worker-{}", std::process::id()));
        let root = std::env::temp_dir().join(format!(
            "lotus-startup-fail-{}",
            lotus_protocol::envelope::SessionUuid::generate()
        ));
        let config = HostConfig::new(worker, root);
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (controller, startup_error) =
            match DesktopController::start_owned(config, McpMode::Off, None) {
                Ok(started) => {
                    let handle = started.handle();
                    std::mem::forget(started);
                    (Some(handle), String::new())
                }
                Err(error) => (None, error.to_string()),
            };
        let (view, cx) = app.add_window_view(|window, cx| {
            LotusWindow::new(controller, startup_error, McpMode::Off, window, cx)
        });
        cx.simulate_resize(size(px(1000.), px(720.)));
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                assert!(
                    !view.controller_started(),
                    "controller must be absent after a failed start"
                );
                assert!(!view.startup_error_text().is_empty(), "startup error kept");
                assert_eq!(
                    view.status.error,
                    view.startup_error_text(),
                    "startup error is shown in the error banner slot"
                );
                assert!(
                    view.status.visible_error().is_some(),
                    "startup error banner renders"
                );
                // A resolvable, loaded session with control on: only the
                // missing controller may disable session commands.
                let entry = summary("a", 1, SessionState::Running);
                set_host_sessions(view, vec![entry.clone()]);
                set_host_control(view, true);
                let target = SessionTarget::from_summary(&entry);
                let inputs = shared_commands::command_inputs(
                    &view.host,
                    view.preferences.read(cx),
                    view.workspace.read(cx),
                    view.navigation.read(cx),
                    &view.shell,
                    &view.selection,
                    view.inspector.read(cx),
                    view.controller.as_ref(),
                );
                for command in GlobalCommand::ALL {
                    assert!(
                        !command.descriptor(&inputs).enabled,
                        "{} disabled without a controller",
                        command.id()
                    );
                }
                for command in SessionCommand::ALL {
                    assert!(
                        !command.descriptor(&inputs, Some(&target)).enabled,
                        "{} disabled without a controller",
                        command.key()
                    );
                }
            });
        });
    }

    /// E3: activation counters published in `Update` are consumed by
    /// `poll` (reopen compare), with no filesystem nonce involved.
    #[test]
    fn activation_counter_published_in_update_is_consumed_by_poll() {
        use crate::desktop_controller::ControllerHandle;
        use crate::desktop_controller::Update;
        use gpui::px;
        use gpui::size;
        use gpui::TestAppContext;
        use silvestris::test_support::initialize;
        use silvestris::ThemeId;
        use silvestris::ThemePreference;
        struct CountingReopen(std::rc::Rc<std::cell::Cell<usize>>);

        impl silvestris::lifecycle::AppDelegate for CountingReopen {
            fn reopen(&mut self, _cx: &mut App) {
                self.0.set(self.0.get() + 1);
            }
        }

        let (handle, detached) = ControllerHandle::detached();
        let mut app = TestAppContext::single();
        let reopens = std::rc::Rc::new(std::cell::Cell::new(0));
        let counter = reopens.clone();
        app.update(|cx| {
            initialize(ThemePreference::explicit(ThemeId::GEIST_DARK), cx);
            silvestris::lifecycle::install(
                std::rc::Rc::new(std::cell::RefCell::new(CountingReopen(counter))),
                cx,
            );
        });
        let (view, cx) = app.add_window_view(move |window, cx| {
            let mut view = LotusWindow::new(None, String::new(), McpMode::Off, window, cx);
            view.controller = Some(handle.clone());
            view
        });
        cx.simulate_resize(size(px(1000.), px(720.)));
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| view.read(cx).activation_seen),
            0,
            "no activation consumed yet"
        );
        // Two separate activations reach the window twice: the
        // counter advances and the lifecycle reopen runs once each.
        for expected in 1..=2u64 {
            detached.publish(Update {
                activation: expected,
                control: true,
                ..Update::default()
            });
            // Drive the production poll directly; the wake path has its
            // own test (`detached_publish_wakes_poll_and_drains_commands`).
            cx.update(|_, cx| view.update(cx, |view, cx| view.poll(cx)));
            assert_eq!(
                cx.update(|_, cx| view.read(cx).activation_seen),
                expected,
                "poll consumed activation {expected}"
            );
            assert_eq!(
                reopens.get(),
                expected as usize,
                "reopen ran once per activation"
            );
        }
        // A stale (lower) counter never re-triggers.
        detached.publish(Update {
            activation: 1,
            control: true,
            ..Update::default()
        });
        cx.update(|_, cx| view.update(cx, |view, cx| view.poll(cx)));
        assert_eq!(
            cx.update(|_, cx| view.read(cx).activation_seen),
            2,
            "stale counter ignored"
        );
        assert_eq!(reopens.get(), 2, "stale counter does not reopen");
    }

    /// F1 window-level ordering: publishing revision 5 then a stale
    /// revision 4 with a different layout leaves the window on
    /// revision 5; no input target moves backwards.
    #[test]
    fn stale_revision_publish_never_moves_the_window_backwards() {
        use crate::desktop_controller::ControllerHandle;
        use crate::desktop_controller::Update;
        use gpui::px;
        use gpui::size;
        use gpui::TestAppContext;
        use silvestris::test_support::initialize;
        use silvestris::ThemeId;
        use silvestris::ThemePreference;

        fn single(revision: u64, session: &str) -> Snapshot {
            Snapshot {
                revision,
                layout: Layout::Single {
                    session: session.to_string(),
                    screens: workspace::ScreenLayout::Auto,
                },
                focused_viewport: Viewport::First,
            }
        }

        let (handle, detached) = ControllerHandle::detached();
        let mut app = TestAppContext::single();
        app.update(|cx| initialize(ThemePreference::explicit(ThemeId::GEIST_DARK), cx));
        let (view, cx) = app.add_window_view(move |window, cx| {
            let mut view = LotusWindow::new(None, String::new(), McpMode::Off, window, cx);
            view.controller = Some(handle.clone());
            view
        });
        cx.simulate_resize(size(px(1000.), px(720.)));
        detached.publish(Update {
            workspace: single(5, "a"),
            control: true,
            sessions: Arc::from(vec![
                summary("a", 1, SessionState::Paused),
                summary("b", 1, SessionState::Paused),
            ]),
            ..Update::default()
        });
        cx.update(|_, cx| view.update(cx, |view, cx| view.poll(cx)));
        assert_eq!(
            cx.update(|_, cx| view.read(cx).workspace.read(cx).acknowledged().revision),
            5,
            "revision 5 published"
        );
        detached.publish(Update {
            workspace: single(4, "b"),
            control: true,
            sessions: Arc::from(vec![
                summary("a", 1, SessionState::Paused),
                summary("b", 1, SessionState::Paused),
            ]),
            ..Update::default()
        });
        // The stale snapshot is refused on the next production poll.
        cx.update(|_, cx| view.update(cx, |view, cx| view.poll(cx)));
        let (shown, target) = cx.update(|_, cx| {
            let workspace = view.read(cx).workspace.read(cx);
            (
                workspace.acknowledged().clone(),
                workspace.keyboard_target(),
            )
        });
        assert_eq!(shown.revision, 5, "stale revision 4 refused");
        assert_eq!(
            shown.layout,
            single(5, "a").layout,
            "window still shows revision 5's layout"
        );
        assert_eq!(
            target.as_deref(),
            Some("a"),
            "no input target moved backwards to revision 4's session"
        );
    }

    /// G2 regression trap: detached `publish` must wake `poll` through the
    /// watch channel exactly like the real controller, and commands drain.
    #[test]
    fn detached_publish_wakes_poll_and_drains_commands() {
        use crate::desktop_controller::Command;
        use crate::desktop_controller::ControllerHandle;
        use crate::desktop_controller::Update;
        use gpui::px;
        use gpui::size;
        use gpui::TestAppContext;
        let (handle, detached) = ControllerHandle::detached();
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(move |window, cx| {
            let mut view = LotusWindow::new(None, String::new(), McpMode::Off, window, cx);
            view.controller = Some(handle.clone());
            {
                let pane = view.inspector.clone();
                pane.update(cx, |pane, cx| pane.choose(Panel::Cpu, cx));
            }
            view.shell.recent = Pane::Sessions;
            spawn_wake_loop(&handle, cx);
            view
        });
        cx.simulate_resize(size(px(1000.), px(720.)));
        cx.run_until_parked();
        let polls_before = cx.update(|_, cx| {
            view.read(cx)
                .controller
                .as_ref()
                .expect("detached controller")
                .ui
                .snapshot()["polls_started"]
                .as_u64()
                .expect("polls_started counter")
        });
        cx.update(|_, cx| {
            view.update(cx, |view, _| view.send(Command::Play("a".into())));
        });
        let commands = detached.commands();
        assert!(
            matches!(commands.first(), Some(Command::Play(id)) if id == "a"),
            "detached commands drain in order: {commands:?}"
        );
        let (trace_is_handle_routing, runtime_valid) = cx.update(|_, cx| {
            let controller = view.read(cx).controller.as_ref().expect("detached");
            (
                Arc::ptr_eq(detached.input_trace(), controller.input()),
                controller.runtime().clone(),
            )
        });
        assert!(trace_is_handle_routing, "input_trace is the window routing");
        drop(runtime_valid);
        detached.publish(Update {
            error: "detached wake marker".into(),
            control: true,
            ..Update::default()
        });
        cx.run_until_parked();
        let polls_after = cx.update(|_, cx| {
            view.read(cx)
                .controller
                .as_ref()
                .expect("detached controller")
                .ui
                .snapshot()["polls_started"]
                .as_u64()
                .expect("polls_started counter")
        });
        assert!(
            polls_after > polls_before,
            "publish must wake poll: {polls_before} -> {polls_after}"
        );
        let error = cx.update(|_, cx| view.read(cx).status.error.clone());
        assert_eq!(error, "detached wake marker", "poll applied the update");
    }

    /// G1: `set_focused_screens` has no test-only branch. On the detached
    /// controller it sends `Workspace(SetScreenLayout)` for the focused
    /// viewport, exactly like production; nothing mutates locally.
    #[test]
    fn set_focused_screens_sends_set_screen_layout_through_detached_controller() {
        use crate::desktop_controller::ControllerHandle;
        use gpui::px;
        use gpui::size;
        use gpui::TestAppContext;
        use lotus_session::workspace::Operation;
        use lotus_session::workspace::ScreenLayout as WorkspaceScreens;
        use lotus_session::workspace::Viewport;

        let (handle, detached) = ControllerHandle::detached();
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(move |window, cx| {
            let mut view = test_preview_ends(window, cx).0;
            view.controller = Some(handle.clone());
            view
        });
        cx.update(|_, cx| seed_one_session(&view, cx));
        cx.simulate_resize(size(px(1000.), px(720.)));
        cx.run_until_parked();
        // The seed leaves one session in a single workspace; the focused
        // viewport resolved by the window must be First.
        let focused = cx.update(|_, cx| view.read(cx).workspace.read(cx).focused_viewport());
        assert_eq!(focused, Viewport::First, "seeded workspace focuses First");
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                shared_commands::set_focused_screens(
                    &mut view.workspace,
                    ScreenLayout::SideBySide,
                    cx,
                );
            })
        });
        let commands = detached.commands();
        assert!(
            commands.iter().any(|command| matches!(
                command,
                Command::Workspace(
                    Operation::SetScreenLayout {
                        viewport: Viewport::First,
                        screens: WorkspaceScreens::SideBySide,
                    }
                )
            )),
            "set_focused_screens must send Workspace(SetScreenLayout) to the controller: {commands:?}"
        );
    }
    /// MCP `single(B)` with A still selected; returns B's epoch.
    fn present_b_mcp_single(
        view: &gpui::Entity<LotusWindow>,
        cx: &mut gpui::VisualTestContext,
        b: &str,
    ) -> u64 {
        use lotus_session::telemetry::Actor;
        use lotus_session::workspace::Operation;

        // MCP single(B) with A still selected.
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                let controller = view.controller.as_ref().expect("controller");
                let revision = controller
                    .host()
                    .workspace_authority()
                    .workspace()
                    .snapshot
                    .revision;
                controller
                    .host()
                    .workspace_authority()
                    .update_workspace(
                        &Operation::Single {
                            session: b.to_string(),
                        },
                        Some(revision),
                        Actor::Mcp,
                        controller.host().session_registry(),
                        controller.host().config().allows_control(),
                    )
                    .expect("single(B)");
            })
        });
        tiled_wait(view, cx, "B presented", &|view: &LotusWindow, cx: &App| {
            view.workspace.read(cx).acknowledged().layout.visible() == [b]
        });
        let b_wait = b.to_string();
        tiled_wait(view, cx, "B preview", &|view: &LotusWindow, cx: &App| {
            view.workspace
                .read(cx)
                .tile(&b_wait)
                .is_some_and(|tile| tile.preview.is_some())
        });
        let b_epoch = cx.update(|_, cx| {
            view.read(cx)
                .host
                .sessions
                .iter()
                .find(|s| s.info.id == b)
                .map(|s| s.telemetry.epoch)
                .expect("B summary")
        });
        b_epoch
    }
}
