//! The update reducer: one published `Update` applied to the owners that
//! consume it. `PollTargets` borrows those owners for one application; it
//! holds no state of its own and names no composition root.

use std::sync::Arc;

use gpui::App;
use gpui::Entity;

use crate::desktop_controller::ControllerHandle;
use crate::desktop_controller::Update;
use crate::desktop_preferences::DesktopPreferences;
use crate::lotus_window::host_view::HostView;
use crate::lotus_window::selection::Selection;
use crate::lotus_window::shared_navigation::apply_activation;
use crate::lotus_window::shared_navigation::apply_host_update;
use crate::lotus_window::shared_navigation::apply_workspace_snapshot;
use crate::lotus_window::shared_navigation::poll_changed;
use crate::lotus_window::shared_navigation::publish_open_status;
use crate::lotus_window::shared_navigation::push_inspector_snapshot;
use crate::lotus_window::shared_navigation::push_workspace_input;
use crate::lotus_window::shared_navigation::refresh_controllers;
use crate::lotus_window::shared_navigation::save_split_if_changed;
use crate::lotus_window::shared_navigation::settle_workspace;
use crate::lotus_window::shared_navigation::store_inspector_open;
use crate::lotus_window::shared_navigation::sync_inspected;
use crate::lotus_window::shared_navigation::sync_navigation_sources;
use crate::lotus_window::shared_navigation::HostConnection;
use crate::lotus_window::shared_navigation::PreviewVisibility;
use crate::lotus_window::shell_layout::ShellLayout;
use crate::lotus_window::status_model::StatusModel;
use crate::navigation_pane::NavigationPane;
use crate::workspace_pane::WorkspacePane;

/// The owners one published update is applied to, borrowed together.
pub(super) struct PollTargets<'a> {
    pub(super) host: &'a mut Arc<HostView>,
    pub(super) status: &'a mut StatusModel,
    pub(super) workspace: &'a mut Entity<WorkspacePane>,
    pub(super) navigation: &'a mut Entity<NavigationPane>,
    pub(super) inspector: &'a mut Entity<crate::inspector::InspectorPane>,
    pub(super) shell: &'a mut ShellLayout,
    pub(super) selection: &'a mut Selection,
    pub(super) preferences: &'a Entity<DesktopPreferences>,
    pub(super) controller: Option<&'a ControllerHandle>,
    pub(super) activation_seen: &'a mut u64,
}

impl PollTargets<'_> {
    /// One published `Update`, applied: host snapshot rebuilt, status
    /// applied, child inputs pushed, activation and preference saves
    /// handled, in that order. Returns whether anything visible changed.
    pub(super) fn apply(
        &mut self,
        update: &mut Update,
        preview_visible: bool,
        cx: &mut App,
    ) -> bool {
        let (mut changed, controllers) =
            refresh_controllers(self.navigation, self.controller, self.host, cx);
        let (step_changed, navigation_changed) = poll_changed(
            self.host,
            self.workspace.read(cx),
            self.navigation.read(cx),
            self.status,
            self.selection,
            self.inspector.read(cx),
            update,
        );
        changed |= step_changed;
        let previews = apply_host_update(
            self.host,
            self.status,
            update,
            controllers,
            if self.controller.is_some() {
                HostConnection::Connected
            } else {
                HostConnection::Disconnected
            },
            if preview_visible {
                PreviewVisibility::Visible
            } else {
                PreviewVisibility::Hidden
            },
        );
        publish_open_status(self.status, self.controller, cx);
        sync_inspected(self.selection, update);
        changed |= self.shell.clear_hidden_inspect_tile(
            update.inspect_tile.as_deref(),
            &self.workspace.read(cx).acknowledged().layout,
        );
        store_inspector_open(
            self.controller,
            self.preferences.read(cx).values().inspector_open,
        );
        apply_activation(update, self.activation_seen, cx);
        save_split_if_changed(update, self.preferences, self.workspace, cx);
        changed |= sync_navigation_sources(
            self.navigation,
            self.host,
            self.workspace,
            update,
            navigation_changed,
            cx,
        );
        changed |= push_inspector_snapshot(
            self.inspector,
            self.shell,
            self.workspace,
            self.host,
            self.navigation,
            self.selection,
            self.controller,
            update,
            cx,
        );
        push_workspace_input(
            self.workspace,
            self.host,
            self.navigation,
            self.selection,
            self.shell,
            self.preferences,
            self.controller,
            cx,
        );
        changed |= apply_workspace_snapshot(
            self.workspace,
            self.status,
            &update.workspace,
            &update.workspace_rejection,
            cx,
        );
        changed |= settle_workspace(self.workspace, previews, cx);
        changed
    }
}
