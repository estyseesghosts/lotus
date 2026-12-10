//! Navigation, host-update and workspace-input staging shared by the window
//! and its panes. Every function takes the owner it acts on and the facts it
//! needs, never the composition root. Row construction and actions live in
//! `crate::navigation_pane`; the row action menu is opened here because it
//! registers popup commands on the window's `SharedCommands`.

use std::collections::BTreeMap;
use std::sync::Arc;

use gpui::App;
use gpui::Context;
use gpui::Entity;
use gpui::Window;

use crate::desktop_controller::ControllerHandle;
use crate::desktop_controller::Preview;
use crate::desktop_controller::Update;
use crate::desktop_controller::WorkspaceRejection;
use crate::desktop_preferences::DesktopPreferences;
use crate::input_routing::Controllers;
use crate::lotus_window::host_view::HostView;
use crate::lotus_window::selection::Selection;
use crate::lotus_window::status_model::StatusModel;
use crate::navigation_pane::NavigationInput;
use crate::navigation_pane::NavigationPane;
use crate::navigation_pane::RowAction;
use crate::navigation_pane::SourceAction;
use crate::workspace_pane::WorkspacePane;
use lotus_session::supervisor::SessionSummary;
use lotus_session::workspace::Layout;

use super::shared_commands::SharedCommands;
use super::shared_commands::{open_settings, send, PreferenceSnapshot};
use super::shell_layout::ShellLayout;

/// Push the poll's inspector snapshot into the inspector pane.
#[expect(
    clippy::too_many_arguments,
    reason = "one argument per owner the snapshot reads; bundling them is the banned context struct"
)]
pub(super) fn push_inspector_snapshot(
    inspector: &mut Entity<crate::inspector::InspectorPane>,
    shell: &ShellLayout,
    workspace: &Entity<WorkspacePane>,
    host: &HostView,
    navigation: &Entity<NavigationPane>,
    selection: &Selection,
    controller: Option<&ControllerHandle>,
    update: &Update,
    cx: &mut App,
) -> bool {
    let (target, effective) = {
        let workspace = workspace.read(cx);
        let navigation = navigation.read(cx);
        (
            super::shared_commands::inspection_target(
                shell, workspace, host, navigation, selection,
            ),
            super::shared_shell::shared_inspector_target(shell, workspace, host, navigation),
        )
    };
    let input = crate::inspector::InspectorInput {
        target,
        effective,
        inspected: selection.inspected().to_string(),
        sessions: host.sessions.clone(),
        control: host.control,
        registers: update.registers.clone(),
        history: update.debug_requests.clone(),
        background: update.inspection.clone(),
        assets: host.assets.clone(),
        gdb_status: update.gdb_status.clone(),
        gdb_feedback: update.gdb_feedback.clone(),
        controller: controller.cloned(),
    };
    inspector.update(cx, |pane, cx| pane.set_snapshot(input, cx))
}

/// Push the current host facts into the workspace pane.
#[expect(
    clippy::too_many_arguments,
    reason = "one argument per owner the input gathers; bundling them is the banned context struct"
)]
pub(super) fn push_workspace_input(
    workspace: &mut Entity<WorkspacePane>,
    host: &HostView,
    navigation: &Entity<NavigationPane>,
    selection: &Selection,
    shell: &ShellLayout,
    preferences: &Entity<DesktopPreferences>,
    controller: Option<&ControllerHandle>,
    cx: &mut App,
) {
    let input = crate::workspace_pane::WorkspaceInput {
        controller: controller.cloned(),
        sessions: host.sessions.clone(),
        controllers: host.controllers.clone(),
        selected: navigation.read(cx).selected().to_string(),
        inspected: selection.inspected().to_string(),
        inspecting_tile: shell.inspect_tile().map(str::to_string),
        inspector_open: preferences.read(cx).values().inspector_open,
    };
    workspace.update(cx, |pane, _| pane.set_input(input));
}

/// Open the session row's right-click action menu at `position`.
pub(super) fn open_source_row_menu(
    commands: &mut SharedCommands,
    navigation: &Entity<NavigationPane>,
    id: &str,
    actions: &[RowAction],
    position: gpui::Point<gpui::Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    cx.stop_propagation();
    commands.clear_popup(cx);
    let mut entries = Vec::new();
    for action in actions {
        let invoke = action.action.clone();
        let mut descriptor = silvestris::core::command::CommandDescriptor::action(
            &format!("source.{}.{}", id, action.key),
            action.label,
        );
        if matches!(invoke, SourceAction::Stop(_)) {
            descriptor = descriptor.destructive();
        }
        entries.push(commands.popup_action(
            descriptor,
            {
                let navigation = Entity::clone(navigation);
                move |_, cx| {
                    navigation.update(cx, |pane, cx| pane.apply_source_action(&invoke, cx));
                }
            },
            cx,
        ));
    }
    commands.open_popup_at(
        silvestris::core::command::MenuModel {
            label: "Session".into(),
            entries,
        },
        position,
        window,
        cx,
    );
}

/// The navigation pane's input from the current host facts and workspace.
pub(super) fn navigation_input(host: &HostView, workspace: &WorkspacePane) -> NavigationInput {
    let drag_views = host
        .sessions
        .iter()
        .filter_map(|s| {
            crate::workspace_pane::view_id(workspace, &s.info.id).map(|id| (s.info.id.clone(), id))
        })
        .collect();
    let tile_ops = host
        .sessions
        .iter()
        .filter_map(|s| workspace.tile_with(s).map(|op| (s.info.id.clone(), op)))
        .collect();
    NavigationInput {
        sessions: host.sessions.clone(),
        cards: host.cards.clone(),
        controllers: host.controllers.clone(),
        control: host.control,
        revision: workspace.acknowledged().revision,
        drag_views,
        tile_ops,
        sidebar_hover: workspace.tile_over_sidebar(),
    }
}

/// The changed computation of one poll: `(changed, navigation_changed)`.
pub(super) fn poll_changed(
    host: &HostView,
    workspace: &WorkspacePane,
    navigation: &NavigationPane,
    status: &StatusModel,
    selection: &Selection,
    inspector: &crate::inspector::InspectorPane,
    update: &Update,
) -> (bool, bool) {
    let cards_changed = host.cards[..] != update.cards[..];
    let workspace_changed = workspace.acknowledged() != &update.workspace;
    let sessions_changed = sessions_changed(host, update);
    let structure_changed = sessions_changed
        && (host.sessions.len() != update.sessions.len()
            || host
                .sessions
                .iter()
                .zip(update.sessions.iter())
                .any(|(old, new)| !crate::gauges::same_session_controls(old, new)));
    let split = matches!(workspace.acknowledged().layout, Layout::Split { .. });
    let navigation_changed = structure_changed
        || cards_changed
        || workspace_changed
        || host.control != update.control
        || navigation.selected() != update.selected
        || (sessions_changed && displayed_fps_changed(host, update));
    let mut changed = navigation_changed
        || host.assets[..] != update.assets[..]
        || host.max_sessions != update.max_sessions
        || status.mcp != update.mcp
        || (status.pending > 0) != (update.pending > 0)
        || status.waiting != update.waiting
        || status.artifacts != update.artifacts
        || selection.inspected() != update.inspected
        || status.error != update.error
        || !inspector.history_is(&update.debug_requests);
    if sessions_changed && !structure_changed {
        let shown = workspace.acknowledged().layout.visible();
        changed |= host
            .sessions
            .iter()
            .zip(update.sessions.iter())
            .any(|(old, new)| {
                let id = old.info.id.as_str();
                let displayed = shown.contains(&id) || (!split && id == navigation.selected());
                let details = split || status.gauges_expanded;
                displayed
                    && (!crate::gauges::same_primary_gauges(&old.telemetry, &new.telemetry)
                        || details
                            && !crate::gauges::same_detail_gauges(&old.telemetry, &new.telemetry))
            });
    }
    (changed, navigation_changed)
}

/// Whether the session list's identity or epoch moved.
fn sessions_changed(host: &HostView, update: &Update) -> bool {
    host.sessions.len() != update.sessions.len()
        || host
            .sessions
            .iter()
            .zip(update.sessions.iter())
            .any(|(old, new)| {
                old.info.id != new.info.id || old.telemetry.epoch != new.telemetry.epoch
            })
}

/// Whether a shown FPS figure moved (rounded to the displayed value).
fn displayed_fps_changed(host: &HostView, update: &Update) -> bool {
    host.sessions
        .iter()
        .zip(update.sessions.iter())
        .any(|(old, new)| {
            let displayed_fps = |row: &SessionSummary| {
                (row.telemetry.fps * f64::from(super::state_name(row) == "running"))
                    .round_ties_even()
            };
            displayed_fps(old) != displayed_fps(new)
                || (super::state_name(new) == "running"
                    && (old.telemetry.fps > 0.0) != (new.telemetry.fps > 0.0))
        })
}

/// Whether the controller (and thus the supervisor) started.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HostConnection {
    Connected,
    Disconnected,
}

/// Whether preview images can be shown this poll.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PreviewVisibility {
    Visible,
    Hidden,
}

/// Rebuild the host snapshot, copy the poll's status fields and take the
/// previews that can be shown. Returns the previews for the workspace.
pub(super) fn apply_host_update(
    host: &mut Arc<HostView>,
    status: &mut StatusModel,
    update: &mut Update,
    controllers: Controllers,
    connection: HostConnection,
    previews: PreviewVisibility,
) -> BTreeMap<String, Preview> {
    let connected = connection == HostConnection::Connected;
    *host = Arc::new(HostView::from_update(update, controllers, connected));
    status.apply(update);
    extract_previews(&host.sessions, update, previews)
}

/// Let any in-flight preview finish, but defer image creation until it
/// can be shown. A paused worker may have sent its final frame just
/// before hiding.
fn extract_previews(
    sessions: &[SessionSummary],
    update: &mut Update,
    previews: PreviewVisibility,
) -> BTreeMap<String, Preview> {
    if previews == PreviewVisibility::Hidden {
        return BTreeMap::new();
    }
    update
        .previews
        .extract_if(.., |session, preview| {
            !preview.frames.first().is_some_and(|frame| {
                sessions.iter().any(|summary| {
                    summary.info.id == *session && summary.telemetry.epoch < frame.lease.epoch
                })
            })
        })
        .collect()
}

/// Whether the acknowledged split moved away from the saved axis/ratio.
pub(super) fn split_preference_changed(update: &Update, preferences: &DesktopPreferences) -> bool {
    let Layout::Split { axis, ratio, .. } = update.workspace.layout else {
        return false;
    };
    let current = preferences.values();
    (current.split_axis, current.split_ratio) != (axis, ratio)
}

/// Publish Settings' MCP text and Discord presence from the current status.
pub(super) fn publish_open_status(
    status: &StatusModel,
    controller: Option<&ControllerHandle>,
    cx: &mut App,
) {
    crate::settings_window::update_open_status(
        crate::settings_window::RootStatus::new(
            crate::settings_window::McpStatusText::new(status.mcp_line()),
            controller
                .map(|controller| controller.presence.status())
                .unwrap_or_default(),
        ),
        cx,
    );
}

/// Apply the published workspace snapshot; returns whether the error
/// bar changed.
pub(super) fn apply_workspace_snapshot(
    workspace: &mut Entity<WorkspacePane>,
    status: &mut StatusModel,
    snapshot: &lotus_session::workspace::Snapshot,
    rejection: &Option<WorkspaceRejection>,
    cx: &mut App,
) -> bool {
    let outcome = workspace.update(cx, |pane, cx| {
        pane.apply_snapshot(snapshot, rejection.as_ref(), cx)
    });
    match outcome.error {
        Some(message) => {
            status.report_error(message);
            true
        }
        None => false,
    }
}

/// Persist the acknowledged split axis/ratio after a poll that moved them.
pub(super) fn save_split_preferences(
    layout: &Layout,
    preferences: &Entity<DesktopPreferences>,
    cx: &mut App,
) {
    if let Layout::Split { axis, ratio, .. } = *layout {
        preferences.update(cx, |prefs, cx| {
            prefs.mutate(cx, |store| {
                store.values.split_axis = axis;
                store.values.split_ratio = ratio;
            });
        });
    }
}

/// Refresh the navigation pane's controller list; returns whether it
/// changed and the controller set the host snapshot should carry.
pub(super) fn refresh_controllers(
    navigation: &mut Entity<NavigationPane>,
    controller: Option<&ControllerHandle>,
    host: &HostView,
    cx: &mut App,
) -> (bool, Controllers) {
    let controllers = controller.map(|controller| controller.input().controllers());
    let changed = match &controllers {
        Some(controllers) => {
            navigation.update(cx, |pane, cx| pane.refresh_controllers(controllers, cx))
        }
        None => false,
    };
    (
        changed,
        controllers.unwrap_or_else(|| host.controllers.clone()),
    )
}

/// Publish the inspected target the controller reported.
pub(super) fn sync_inspected(selection: &mut Selection, update: &Update) {
    if update.inspected != selection.inspected() {
        selection.publish_inspected(&update.inspected);
    }
}

/// Record the inspector pane's open state for the controller.
pub(super) fn store_inspector_open(controller: Option<&ControllerHandle>, open: bool) {
    if let Some(controller) = controller {
        controller
            .inspector
            .store(open, std::sync::atomic::Ordering::Release);
    }
}

/// Consume an activation bump from the poll.
pub(super) fn apply_activation(update: &Update, seen: &mut u64, cx: &mut App) {
    if update.activation > *seen {
        *seen = update.activation;
        silvestris::lifecycle::reopen(cx);
    }
}

/// Persist the acknowledged split after a poll that moved it.
pub(super) fn save_split_if_changed(
    update: &Update,
    preferences: &Entity<DesktopPreferences>,
    workspace: &Entity<WorkspacePane>,
    cx: &mut App,
) {
    if split_preference_changed(update, preferences.read(cx)) {
        let layout = workspace.read(cx).acknowledged().layout.clone();
        save_split_preferences(&layout, preferences, cx);
    }
}

/// Rebuild the source rows when the selection or structure changed.
pub(super) fn sync_navigation_sources(
    navigation: &mut Entity<NavigationPane>,
    host: &HostView,
    workspace: &Entity<WorkspacePane>,
    update: &Update,
    navigation_changed: bool,
    cx: &mut App,
) -> bool {
    let selected_changed = navigation.update(cx, |pane, _| pane.sync_selection(&update.selected));
    if navigation_changed || selected_changed {
        let host = host.clone();
        let workspace = workspace.clone();
        navigation.update(cx, |pane, cx| {
            let input = navigation_input(&host, workspace.read(cx));
            pane.sync_sources(input, cx);
        });
    }
    selected_changed
}

/// Apply previews and repaint workspace observations for one poll.
pub(super) fn settle_workspace(
    workspace: &mut Entity<WorkspacePane>,
    previews: BTreeMap<String, Preview>,
    cx: &mut App,
) -> bool {
    let changed = workspace.update(cx, |pane, cx| pane.apply_previews(previews, cx));
    if !workspace.read(cx).is_stale() {
        workspace.update(cx, |pane, cx| pane.refresh_auto_axis(cx));
    }
    workspace.update(cx, |pane, cx| {
        crate::workspace_pane::publish_render_observations(pane, cx)
    });
    changed
}

/// A navigation intent the root must finish with a `&mut Window`.
pub(super) enum DeferredNavigation {
    RowCommand {
        target: crate::inspection::SessionTarget,
        command: super::shared_commands::SessionCommand,
    },
    OpenRowMenu {
        id: String,
        actions: Vec<RowAction>,
        position: gpui::Point<gpui::Pixels>,
    },
}

/// Apply one navigation-pane intent; the window-bound ones are returned.
pub(super) fn apply_navigation_intent(
    workspace: &mut Entity<WorkspacePane>,
    controller: Option<&ControllerHandle>,
    host: &HostView,
    status: &mut StatusModel,
    intent: &crate::navigation_pane::NavigationIntent,
    cx: &mut App,
) -> Option<DeferredNavigation> {
    match deferred_navigation(intent) {
        Some(deferred) => return Some(deferred),
        None => apply_pane_intent(workspace, controller, host, status, intent, cx),
    }
    None
}

/// The intents the root must finish with a `&mut Window`.
fn deferred_navigation(
    intent: &crate::navigation_pane::NavigationIntent,
) -> Option<DeferredNavigation> {
    use crate::navigation_pane::NavigationIntent;
    match intent {
        NavigationIntent::RowCommand { target, command } => Some(DeferredNavigation::RowCommand {
            target: target.clone(),
            command: *command,
        }),
        NavigationIntent::OpenRowMenu {
            id,
            actions,
            position,
        } => Some(DeferredNavigation::OpenRowMenu {
            id: id.clone(),
            actions: actions.clone(),
            position: *position,
        }),
        _ => None,
    }
}

/// The intents applied in place against the pane, controller and status.
fn apply_pane_intent(
    workspace: &mut Entity<WorkspacePane>,
    controller: Option<&ControllerHandle>,
    host: &HostView,
    status: &mut StatusModel,
    intent: &crate::navigation_pane::NavigationIntent,
    cx: &mut App,
) {
    use crate::navigation_pane::NavigationIntent;
    match intent {
        NavigationIntent::BeginRowGesture
        | NavigationIntent::FinishRowGesture
        | NavigationIntent::SidebarHover(_)
        | NavigationIntent::ReturnTileToSidebar(_) => {
            apply_workspace_gesture(workspace, intent, cx);
        }
        _ => apply_session_intent(workspace, controller, host, status, intent, cx),
    }
}

/// Apply the intents that send a session or card command.
fn apply_session_intent(
    workspace: &mut Entity<WorkspacePane>,
    controller: Option<&ControllerHandle>,
    host: &HostView,
    status: &mut StatusModel,
    intent: &crate::navigation_pane::NavigationIntent,
    cx: &mut App,
) {
    use crate::desktop_controller::Command;
    use crate::navigation_pane::NavigationIntent;
    match intent {
        NavigationIntent::Select(id) => {
            workspace.update(cx, |pane, _| crate::workspace_pane::release_input(pane));
            send(controller, status, Command::Select(id.clone()));
        }
        NavigationIntent::OpenSettings(target) => open_settings(
            controller,
            host.control,
            status.mcp_line(),
            target.clone(),
            cx,
        ),
        NavigationIntent::StartCard(card) => {
            if host.control {
                send(
                    controller,
                    status,
                    Command::Create {
                        kind: lotus_session::supervisor::SessionKind::Primary {
                            card: card.clone(),
                        },
                        asset: None,
                    },
                );
            }
        }
        NavigationIntent::Fork {
            expected,
            card,
            asset,
        } => {
            if host.control && expected.resolve(&host.sessions).is_some() {
                send(
                    controller,
                    status,
                    Command::Create {
                        kind: lotus_session::supervisor::SessionKind::Secondary {
                            parent: Some(card.clone()),
                        },
                        asset: asset.clone(),
                    },
                );
            }
        }
        NavigationIntent::Tile {
            expected,
            revision,
            operation,
        } if expected.resolve(&host.sessions).is_some()
            && workspace.read(cx).acknowledged().revision == *revision =>
        {
            send(
                controller,
                status,
                Command::WorkspaceAt(operation.clone(), *revision),
            );
        }
        _ => {}
    }
}

/// Apply the intents that gesture or hover on the workspace.
fn apply_workspace_gesture(
    workspace: &mut Entity<WorkspacePane>,
    intent: &crate::navigation_pane::NavigationIntent,
    cx: &mut App,
) {
    use crate::navigation_pane::NavigationIntent;
    match intent {
        NavigationIntent::BeginRowGesture => workspace.update(cx, |pane, cx| {
            crate::workspace_pane::begin_console_gesture(
                pane,
                crate::workspace_bridge::GestureKind::Row,
                cx,
            );
        }),
        NavigationIntent::FinishRowGesture => workspace.update(cx, |pane, cx| {
            crate::workspace_pane::finish_console_gesture(
                pane,
                crate::workspace_bridge::GestureKind::Row,
                cx,
            );
        }),
        NavigationIntent::SidebarHover(hover) => {
            workspace.update(cx, |pane, _| pane.set_tile_over_sidebar(*hover));
        }
        NavigationIntent::ReturnTileToSidebar(drag) => {
            workspace.update(cx, |pane, cx| {
                crate::workspace_pane::drop_console_on_sidebar(pane, drag, cx)
            });
        }
        _ => {}
    }
}

/// Apply a preference write to the inspector pane, shell, controller
/// and presence, and remember the snapshot.
pub(super) fn apply_preference_effects(
    preferences: &Entity<DesktopPreferences>,
    snapshot: &mut PreferenceSnapshot,
    shell: &mut ShellLayout,
    workspace: &mut Entity<WorkspacePane>,
    controller: Option<&ControllerHandle>,
    status: &mut StatusModel,
    cx: &mut App,
) {
    let current = PreferenceSnapshot::from_values(preferences.read(cx).values());
    let previous = snapshot.clone();
    if current.inspector_open != previous.inspector_open
        || current.inspector_width != previous.inspector_width
    {
        let state = crate::layout::PaneState {
            open: current.inspector_open,
            width: current.inspector_width,
        };
        if state.open {
            workspace.update(cx, |pane, _| crate::workspace_pane::release_input(pane));
        }
        if !state.open && shell.close_inspect_tile() {
            send(
                controller,
                status,
                crate::desktop_controller::Command::Inspect(None),
            );
        }
        if let Some(controller) = controller {
            controller
                .inspector
                .store(state.open, std::sync::atomic::Ordering::Release);
        }
        if state.open && !previous.inspector_open {
            shell.recent = crate::layout::Pane::Inspector;
        }
    }
    if current.discord != previous.discord {
        if let Some(controller) = controller {
            let values = preferences.read(cx).values().clone();
            controller.presence.configure(&values);
        }
    }
    *snapshot = current;
}

/// Finish a navigation intent's window-bound follow-up outside the
/// update through the stored window handle.
pub(super) fn defer_navigation<T: 'static>(
    handle: gpui::AnyWindowHandle,
    cx: &mut Context<'_, T>,
    deferred: DeferredNavigation,
    row: impl Fn(
            &mut T,
            super::shared_commands::SessionCommand,
            crate::inspection::SessionTarget,
            &mut Window,
            &mut Context<'_, T>,
        ) + 'static,
    menu: impl Fn(
            &mut T,
            String,
            Vec<RowAction>,
            gpui::Point<gpui::Pixels>,
            &mut Window,
            &mut Context<'_, T>,
        ) + 'static,
) {
    match deferred {
        DeferredNavigation::RowCommand { target, command } => {
            defer_on_window(handle, cx, move |view, window, cx| {
                row(view, command, target.clone(), window, cx);
            });
        }
        DeferredNavigation::OpenRowMenu {
            id,
            actions,
            position,
        } => {
            defer_on_window(handle, cx, move |view, window, cx| {
                menu(view, id.clone(), actions.clone(), position, window, cx);
            });
        }
    }
}

/// Run `action` on `T` outside the current update: intent handlers hold
/// no `&mut Window`, so window-bound work defers through the stored
/// handle and re-enters the entity.
pub(super) fn defer_on_window<T: 'static>(
    handle: gpui::AnyWindowHandle,
    cx: &mut Context<'_, T>,
    action: impl FnOnce(&mut T, &mut Window, &mut Context<'_, T>) + 'static,
) {
    let owner = cx.entity().downgrade();
    cx.defer(move |cx| {
        handle
            .update(cx, |_, window, cx| {
                owner.update(cx, |view, cx| action(view, window, cx)).ok();
            })
            .ok();
    });
}

#[cfg(test)]
#[expect(
    clippy::too_many_lines,
    reason = "test scenarios stay under S03's 120-line test limit"
)]
mod tests {
    use super::*;
    use crate::desktop_controller::Command;
    use crate::lotus_window::LotusWindow;
    use crate::lotus_window::{set_host_control, set_host_sessions, test_preview};
    use gpui::App;
    use gpui::MouseButton;
    use lotus_session::supervisor::SessionKind;
    use lotus_session::workspace::Operation;

    /// Push host facts and rebuild the rows (the production entry point).
    fn sync_shared_sources(view: &mut LotusWindow, cx: &mut Context<'_, LotusWindow>) {
        let input = navigation_input(&view.host, view.workspace.read(cx));
        view.navigation
            .update(cx, |pane, cx| pane.sync_sources(input, cx));
    }

    /// Push host facts without rebuilding (the epoch test reads the push).
    fn push_navigation_input(view: &mut LotusWindow, cx: &mut Context<'_, LotusWindow>) {
        let input = navigation_input(&view.host, view.workspace.read(cx));
        view.navigation.update(cx, |pane, _| pane.set_input(input));
    }

    /// Replace the host snapshot's card list (test seeding).
    fn set_cards(view: &mut LotusWindow, cards: Arc<[String]>) {
        view.host = Arc::new(HostView {
            cards,
            ..(*view.host).clone()
        });
    }
    use gpui::point;
    use gpui::px;
    use gpui::size;
    use gpui::Modifiers;
    use gpui::TestAppContext;
    use gpui::VisualTestContext;
    use lotus_session::supervisor::SessionInfo;
    use lotus_session::telemetry::Telemetry;
    use lotus_session::workspace::Axis;
    use lotus_session::SessionState;
    use silvestris::core::source_list::SourceRow;
    fn summary(id: &str, kind: SessionKind) -> SessionSummary {
        let mut telemetry = Telemetry::new();
        telemetry.state = SessionState::Paused;
        telemetry.epoch = 1;
        SessionSummary {
            info: SessionInfo {
                id: id.into(),
                kind,
                asset: Some("demo.3dsx".into()),
                created_unix_ms: 1,
            },
            telemetry,
        }
    }
    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
    }

    /// Every backend state, plus an offline card, maps to a documented Aqua
    /// artwork variant. Paused-with-playing still reads as running because the
    /// guest is actively producing frames; text badges remain authoritative.
    #[test]
    fn status_artwork_covers_every_session_state_and_offline_cards() {
        use crate::navigation_pane::StatusArtwork;
        use crate::navigation_pane::StatusArtwork::PowerOff;
        use crate::navigation_pane::StatusArtwork::PowerOnAmber;
        use crate::navigation_pane::StatusArtwork::PowerOnGreen;
        use crate::navigation_pane::StatusArtwork::PowerOnRed;
        assert_eq!(StatusArtwork::for_summary(None), PowerOff);
        for (state, expected) in [
            (SessionState::Created, PowerOnAmber),
            (SessionState::Idle, PowerOnAmber),
            (SessionState::Running, PowerOnGreen),
            (SessionState::Paused, PowerOnAmber),
            (SessionState::Stopped, PowerOff),
            (SessionState::Crashed, PowerOnRed),
        ] {
            let mut summary = summary("a", SessionKind::Primary { card: "dev".into() });
            summary.telemetry.state = state;
            assert_eq!(
                StatusArtwork::for_summary(Some(&summary)),
                expected,
                "{state:?}"
            );
        }
        let mut paused = summary("a", SessionKind::Primary { card: "dev".into() });
        paused.telemetry.state = SessionState::Paused;
        paused.telemetry.playing = true;
        assert_eq!(StatusArtwork::for_summary(Some(&paused)), PowerOnGreen);
    }

    /// Every row action keeps its semantic key and registry-backed menu id;
    /// presentation changes never rename or duplicate an action.
    #[test]
    fn source_actions_keep_one_semantic_mapping() {
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(silvestris::ThemePreference::default(), cx)
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            set_cards(&mut view, Arc::from(vec!["dev".into()]));
            set_host_sessions(
                &mut view,
                vec![summary("a", SessionKind::Primary { card: "dev".into() })],
            );
            view.navigation
                .update(cx, |pane, _| pane.set_selected("a".into()));
            set_host_control(&mut view, true);
            view
        });
        draw(cx);
        cx.update(|_, cx| {
            view.update(cx, sync_shared_sources);
        });
        let card_actions = cx.update(|_, cx| {
            view.read(cx)
                .navigation
                .read(cx)
                .source_actions(
                    &SourceRow {
                        id: "card:dev".into(),
                        label: "dev".into(),
                        depth: 0,
                        parent: None,
                        disabled: false,
                        selectable: true,
                        branch: true,
                        expanded: true,
                        section: false,
                        icon: Some("card".into()),
                        badge: None,
                    },
                    cx,
                )
                .iter()
                .map(|action| (action.key, action.label))
                .collect::<Vec<_>>()
        });
        assert!(
            card_actions.contains(&("settings", "Card Settings")),
            "{card_actions:?}"
        );
        assert!(
            card_actions.contains(&("fork", "Create Secondary from Card")),
            "{card_actions:?}"
        );
        assert!(
            card_actions.contains(&("stop", "Stop (Card Data Is Kept)")),
            "{card_actions:?}"
        );
    }

    /// Live fixture for the source-drag scenarios (G3): a primary and a
    /// copy on a real mock host, committed to `Single(primary)`.
    struct SourceDragFixture {
        host: Arc<lotus_session::supervisor::Supervisor>,
        view: Entity<LotusWindow>,
        primary: String,
        copy: String,
        single_revision: u64,
        _test_host: crate::test_host::TestHost,
    }

    fn source_wait(
        view: &Entity<LotusWindow>,
        cx: &mut VisualTestContext,
        predicate: &dyn Fn(&LotusWindow, &App) -> bool,
    ) {
        use std::time::Duration;
        use std::time::Instant;
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let ready = cx.update(|_, cx| {
                view.update(cx, |view, cx| {
                    view.poll(cx);
                    cx.notify();
                    predicate(view, cx)
                })
            });
            if ready {
                draw(cx);
                return;
            }
            assert!(
                Instant::now() < deadline,
                "workspace did not reach expected state"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn open_source_drag() -> (SourceDragFixture, &'static mut VisualTestContext) {
        use lotus_session::telemetry::Actor;

        let (test_handle, test_host) = crate::test_host::TestHost::new();
        let app: &'static mut TestAppContext = Box::leak(Box::new(TestAppContext::single()));
        app.update(|cx| cx.set_reduce_motion(true));
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            view.controller = Some(test_handle.clone());
            view.preferences.update(cx, |prefs, cx| {
                prefs.mutate(cx, |store| {
                    store.values.sessions_open = true;
                    store.values.sessions_width = 264.;
                });
            });
            view
        });
        let host = cx.update(|_, cx| {
            let controller = view.read(cx).controller.as_ref().unwrap();
            controller
                .commands
                .send(Command::Create {
                    kind: SessionKind::Primary { card: "dev".into() },
                    asset: Some("demo".into()),
                })
                .unwrap();
            controller.host().clone()
        });
        cx.simulate_resize(size(px(1280.), px(880.)));
        source_wait(&view, cx, &|view: &LotusWindow, _cx: &App| {
            view.host.sessions.len() == 1
        });
        cx.update(|_, cx| {
            view.read(cx)
                .controller
                .as_ref()
                .unwrap()
                .commands
                .send(Command::Create {
                    kind: SessionKind::Secondary {
                        parent: Some("dev".into()),
                    },
                    asset: Some("demo".into()),
                })
                .unwrap();
        });
        source_wait(&view, cx, &|view: &LotusWindow, cx: &App| {
            view.host.sessions.len() == 2
                && !view
                    .workspace
                    .read(cx)
                    .acknowledged()
                    .layout
                    .visible()
                    .is_empty()
        });
        let (primary, copy) = cx.update(|_, cx| {
            let view = view.read(cx);
            let id = |primary| {
                view.host
                    .sessions
                    .iter()
                    .find(|row| matches!(row.info.kind, SessionKind::Primary { .. }) == primary)
                    .unwrap()
                    .info
                    .id
                    .clone()
            };
            (id(true), id(false))
        });
        let single = host
            .workspace_authority()
            .update_workspace(
                &Operation::Single {
                    session: primary.clone(),
                },
                None,
                Actor::Mcp,
                host.session_registry(),
                host.config().allows_control(),
            )
            .unwrap();
        let single_revision = single.revision;
        source_wait(&view, cx, &|view: &LotusWindow, cx: &App| {
            view.workspace.read(cx).acknowledged().revision == single_revision
        });
        (
            SourceDragFixture {
                host,
                view,
                primary,
                copy,
                single_revision,
                _test_host: test_host,
            },
            cx,
        )
    }

    /// Drag the copy's sidebar row to the workspace's right edge and
    /// return the release point. The preview is live on return.
    fn drag_copy_to_right_edge(
        fx: &SourceDragFixture,
        cx: &mut VisualTestContext,
    ) -> (gpui::Point<gpui::Pixels>, Modifiers) {
        // GPUI accepts a static selector even for dynamically named rows.
        let selector = format!("source-row-session:{}", fx.copy).leak();
        let source = cx.debug_bounds(selector).unwrap();
        let start = point(source.left() + px(70.), source.center().y);
        let stage = cx.debug_bounds("tiled-workspace-1").unwrap();
        let right = point(stage.right() - px(15.), stage.center().y);
        let mods = Modifiers::default();
        cx.simulate_mouse_down(start, MouseButton::Left, mods);
        cx.simulate_mouse_move(point(start.x + px(20.), start.y), MouseButton::Left, mods);
        draw(cx);
        cx.simulate_mouse_move(right, MouseButton::Left, mods);
        draw(cx);
        (right, mods)
    }

    #[test]
    #[cfg(debug_assertions)]
    fn source_drag_preview_shows_accepted_right_edge() {
        let (fx, cx) = open_source_drag();
        drag_copy_to_right_edge(&fx, cx);
        cx.update(|_, cx| {
            let tiled = fx
                .view
                .read(cx)
                .workspace
                .read(cx)
                .tiled_entity()
                .expect("mounted workspace");
            let tiled = tiled.read(cx);
            let preview = tiled.drop_preview().expect("the edge shows a preview");
            match preview.zone {
                silvestris::tiling::model::DropZone::Edge(
                    _,
                    silvestris::tiling::model::Edge::Right,
                ) => {}
                zone => panic!("expected the right edge, got {zone:?}"),
            }
            assert!(
                matches!(
                    preview.outcome,
                    silvestris::tiling::DropOutcome::Accepted(_)
                ),
                "right-edge preview is accepted"
            );
        });
    }

    #[test]
    #[cfg(debug_assertions)]
    fn source_drag_drop_commits_split_at_next_revision() {
        let (fx, cx) = open_source_drag();
        let (right, mods) = drag_copy_to_right_edge(&fx, cx);
        cx.simulate_mouse_up(right, MouseButton::Left, mods);
        let primary = fx.primary.clone();
        let copy = fx.copy.clone();
        source_wait(&fx.view, cx, &|view: &LotusWindow, cx: &App| {
            view.workspace.read(cx).acknowledged().layout.visible()
                == [primary.as_str(), copy.as_str()]
        });
        let tiled = fx.host.workspace_authority().workspace().snapshot;
        assert_eq!(
            tiled.revision,
            fx.single_revision + 1,
            "drag commit advances the revision by one"
        );
        assert!(
            matches!(
                tiled.layout,
                Layout::Split {
                    axis: Axis::Horizontal,
                    ..
                }
            ),
            "drop on the right edge splits horizontally"
        );
    }

    #[test]
    #[cfg(debug_assertions)]
    fn axis_change_after_drag_shares_committed_revision() {
        use lotus_session::telemetry::Actor;
        let (fx, cx) = open_source_drag();
        let (right, mods) = drag_copy_to_right_edge(&fx, cx);
        cx.simulate_mouse_up(right, MouseButton::Left, mods);
        let primary = fx.primary.clone();
        let copy = fx.copy.clone();
        source_wait(&fx.view, cx, &|view: &LotusWindow, cx: &App| {
            view.workspace.read(cx).acknowledged().layout.visible()
                == [primary.as_str(), copy.as_str()]
        });
        let tiled = fx.host.workspace_authority().workspace().snapshot;
        let vertical = fx
            .host
            .workspace_authority()
            .update_workspace(
                &Operation::SetAxis {
                    axis: Axis::Vertical,
                },
                Some(tiled.revision),
                Actor::Mcp,
                fx.host.session_registry(),
                fx.host.config().allows_control(),
            )
            .unwrap();
        let vertical_clone = vertical.clone();
        source_wait(&fx.view, cx, &|view: &LotusWindow, cx: &App| {
            view.workspace.read(cx).acknowledged() == &vertical_clone
        });
        assert_eq!(
            fx.host.workspace_authority().workspace().snapshot,
            vertical,
            "host snapshot is the vertical layout at the shared revision"
        );
    }

    /// Detached source-list fixture (G3): primary + copy sessions, cards
    /// dev/saved, sidebar open at 264 px, primary selected.
    fn open_source_list() -> (Entity<LotusWindow>, &'static mut VisualTestContext) {
        let app: &'static mut TestAppContext = Box::leak(Box::new(TestAppContext::single()));
        app.update(|cx| cx.set_reduce_motion(true));
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            view.preferences = crate::desktop_preferences::install(None, cx);
            view.preferences.update(cx, |prefs, cx| {
                prefs.mutate(cx, |store| {
                    store.values.sessions_open = true;
                    store.values.sessions_width = 264.;
                });
            });
            set_host_control(&mut view, true);
            set_cards(&mut view, Arc::from(vec!["dev".into(), "saved".into()]));
            set_host_sessions(
                &mut view,
                vec![
                    summary("primary", SessionKind::Primary { card: "dev".into() }),
                    summary(
                        "copy",
                        SessionKind::Secondary {
                            parent: Some("dev".into()),
                        },
                    ),
                ],
            );
            view.navigation
                .update(cx, |pane, _| pane.set_selected("primary".into()));
            sync_shared_sources(&mut view, cx);
            view
        });
        cx.simulate_resize(size(px(1280.), px(880.)));
        draw(cx);
        (view, cx)
    }

    fn copy_row_bounds(cx: &mut VisualTestContext) -> gpui::Bounds<gpui::Pixels> {
        cx.debug_bounds("source-row-session:copy")
            .expect("shared copy row is mounted")
    }

    fn click_copy_row(cx: &mut VisualTestContext) {
        let copy = copy_row_bounds(cx);
        cx.simulate_click(
            point(copy.left() + px(70.), copy.center().y),
            Modifiers::default(),
        );
        draw(cx);
    }

    #[test]
    fn source_row_click_selects_copy() {
        let (view, cx) = open_source_list();
        click_copy_row(cx);
        cx.update(|_, cx| {
            assert_eq!(
                view.read(cx).navigation.read(cx).selected(),
                "copy",
                "row click selects the copy"
            )
        });
    }

    #[test]
    fn source_accessory_click_keeps_guest_focus_and_keys() {
        let (view, cx) = open_source_list();
        click_copy_row(cx);
        let action = cx.debug_bounds("source-actions-session:copy").unwrap();
        cx.simulate_click(action.center(), Modifiers::default());
        draw(cx);
        cx.update(|window, cx| {
            assert!(
                !view.read(cx).focus.is_focused(window),
                "source accessory must not return focus to guest input"
            )
        });
        cx.simulate_keystrokes("z");
        draw(cx);
        cx.update(|_, cx| {
            assert!(
                view.read(cx).workspace.read(cx).held_keys().is_empty(),
                "navigation focus cannot press guest buttons"
            )
        });
        if cx.debug_bounds("silvestris-alert").is_some() {
            let cancel = cx.debug_bounds("cancel").expect("cancel button");
            cx.simulate_click(cancel.center(), Modifiers::default());
            draw(cx);
            assert!(
                cx.debug_bounds("silvestris-alert").is_none(),
                "cancel dismisses the confirmation sheet"
            );
        }
    }

    #[test]
    fn source_row_right_click_opens_menu_without_changing_selection() {
        let (view, cx) = open_source_list();
        click_copy_row(cx);
        let copy = copy_row_bounds(cx);
        cx.simulate_mouse_down(copy.center(), MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(copy.center(), MouseButton::Right, Modifiers::default());
        draw(cx);
        cx.update(|_, cx| {
            assert!(
                view.read(cx).shared_commands.menu.read(cx).is_open(),
                "row popup menu is open"
            );
            assert_eq!(
                view.read(cx).navigation.read(cx).selected(),
                "copy",
                "right click keeps the selection"
            );
        });
        cx.simulate_keystrokes("escape");
        draw(cx);
    }

    #[test]
    fn loaded_source_row_retains_drag_support() {
        let (_view, cx) = open_source_list();
        click_copy_row(cx);
        let copy = copy_row_bounds(cx);
        let start = point(copy.left() + px(70.), copy.center().y);
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(
            point(start.x + px(20.), start.y),
            MouseButton::Left,
            Modifiers::default(),
        );
        draw(cx);
        cx.simulate_mouse_move(
            point(start.x + px(50.), start.y),
            MouseButton::Left,
            Modifiers::default(),
        );
        draw(cx);
        cx.update(|window, cx| {
            assert!(
                cx.has_active_drag(),
                "loaded source rows retain drag support"
            );
            cx.stop_active_drag(window);
        });
        cx.simulate_mouse_up(
            point(start.x + px(50.), start.y),
            MouseButton::Left,
            Modifiers::default(),
        );
        draw(cx);
    }

    #[test]
    fn card_disclosure_collapses_without_changing_selection() {
        let (view, cx) = open_source_list();
        click_copy_row(cx);
        let card = cx.debug_bounds("source-row-card:dev").unwrap();
        cx.simulate_click(
            point(card.left() + px(10.), card.center().y),
            Modifiers::default(),
        );
        draw(cx);
        cx.update(|_, cx| {
            assert_eq!(
                view.read(cx).navigation.read(cx).selected(),
                "copy",
                "disclosure is independent of workspace selection"
            );
            assert!(
                !view
                    .read(cx)
                    .navigation
                    .read(cx)
                    .list_entity()
                    .read(cx)
                    .state()
                    .rows()
                    .iter()
                    .any(|r| r.id == "session:copy"),
                "collapsed card hides its session rows"
            );
        });
    }

    #[test]
    fn model_sync_does_not_press_sentinel_or_change_selection() {
        let (view, cx) = open_source_list();
        click_copy_row(cx);
        let card = cx.debug_bounds("source-row-card:dev").unwrap();
        cx.simulate_click(
            point(card.left() + px(10.), card.center().y),
            Modifiers::default(),
        );
        draw(cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.navigation
                    .update(cx, |pane, _| pane.set_selected("primary".into())); // controller/MCP-owned snapshot change
                view.workspace
                    .update(cx, |pane, _| pane.press_guest_key("sentinel"));
                sync_shared_sources(view, cx);
                assert!(
                    view.workspace.read(cx).input_is_held("sentinel"),
                    "model sync must not call the selection action"
                );
            })
        });
        draw(cx);
        cx.update(|_, cx| {
            assert_eq!(
                view.read(cx)
                    .navigation
                    .read(cx)
                    .list_entity()
                    .read(cx)
                    .state()
                    .selected(),
                Some("card:dev"),
                "source list selection follows the collapsed card"
            )
        });
    }
    /// A scale change re-renders the source list but keeps selection by row
    /// identity; the same row remains mounted and selected.
    #[test]
    fn a_scale_change_keeps_the_selected_source_row() {
        use silvestris::core::scale_preferences::ScalePercent;
        use silvestris::core::scale_preferences::ScalePreferences;

        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            view.preferences = crate::desktop_preferences::install(None, cx);
            view.preferences.update(cx, |prefs, cx| {
                prefs.mutate(cx, |store| {
                    store.values.sessions_open = true;
                    store.values.sessions_width = 264.;
                });
            });
            set_cards(&mut view, Arc::from(vec!["dev".into()]));
            set_host_sessions(
                &mut view,
                vec![
                    summary("primary", SessionKind::Primary { card: "dev".into() }),
                    summary(
                        "copy",
                        SessionKind::Secondary {
                            parent: Some("dev".into()),
                        },
                    ),
                ],
            );
            view.navigation
                .update(cx, |pane, _| pane.set_selected("copy".into()));
            sync_shared_sources(&mut view, cx);
            view
        });
        cx.simulate_resize(size(px(1280.), px(880.)));
        draw(cx);
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(view.navigation.read(cx).selected(), "copy");
            assert_eq!(
                view.navigation
                    .read(cx)
                    .list_entity()
                    .read(cx)
                    .state()
                    .selected(),
                Some("session:copy")
            );
        });

        cx.update(|_, cx| {
            silvestris::scaling::set_preferences(
                ScalePreferences::default().with_ui_percent(ScalePercent::try_from(150).unwrap()),
                cx,
            );
        });
        draw(cx);
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(
                view.navigation.read(cx).selected(),
                "copy",
                "selection survives the rescale"
            );
            assert_eq!(
                view.navigation
                    .read(cx)
                    .list_entity()
                    .read(cx)
                    .state()
                    .selected(),
                Some("session:copy"),
                "the source list keeps the stable row id"
            );
        });
        assert!(
            cx.debug_bounds("source-row-session:copy").is_some(),
            "the selected row is still mounted at the new scale"
        );
    }

    #[test]
    fn epoch_and_permission_changes_invalidate_source_actions() {
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            view.preferences = crate::desktop_preferences::install(None, cx);
            set_host_control(&mut view, true);
            set_host_sessions(
                &mut view,
                vec![summary("copy", SessionKind::Secondary { parent: None })],
            );
            sync_shared_sources(&mut view, cx);
            view
        });
        draw(cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let expected = view
                    .navigation
                    .read(cx)
                    .source_session("session:copy")
                    .unwrap()
                    .clone();
                assert!(view.navigation.read(cx).source_action_current(&expected));
                set_host_control(view, false);
                push_navigation_input(view, cx);
                assert!(!view.navigation.read(cx).source_action_current(&expected));
                set_host_control(view, true);
                {
                    let mut sessions = view.host.sessions.to_vec();
                    sessions[0].telemetry.epoch += 1;
                    set_host_sessions(view, sessions);
                }
                push_navigation_input(view, cx);
                assert!(!view.navigation.read(cx).source_action_current(&expected));
                sync_shared_sources(view, cx);
                let refreshed = view
                    .navigation
                    .read(cx)
                    .source_session("session:copy")
                    .unwrap()
                    .clone();
                assert!(view.navigation.read(cx).source_action_current(&refreshed));
            })
        });
        draw(cx);
    }

    /// The painted sidebar child, not the row or its 22 px hit target, must
    /// follow the runtime UI scale. A static 18 px child inside a scaled slot
    /// would fail the 150% assertion.
    #[test]
    fn sidebar_artwork_child_follows_the_resolved_slot() {
        use silvestris::core::scale_preferences::ScalePercent;
        use silvestris::core::scale_preferences::ScalePreferences;

        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut running = summary("a", SessionKind::Primary { card: "dev".into() });
            running.telemetry.state = SessionState::Running;
            let mut view = test_preview(window, cx);
            set_cards(&mut view, Arc::from(vec!["dev".into()]));
            set_host_sessions(&mut view, vec![running]);
            view.navigation
                .update(cx, |pane, _| pane.set_selected("a".into()));
            set_host_control(&mut view, true);
            view
        });
        draw(cx);
        cx.update(|_, cx| {
            view.update(cx, sync_shared_sources);
        });
        draw(cx);

        // G1: the wrapper div is unconditional production code, so its bounds
        // are the artwork's bounds; a wrapper that grew or padded would make
        // the measured size differ from the resolved slot.
        let status = cx.debug_bounds("source-status-art").expect("state artwork");
        assert_eq!(
            (status.size.width.as_f32(), status.size.height.as_f32()),
            (18.0, 18.0),
            "status artwork wrapper equals the 18 px slot at 100%"
        );
        let action = cx.debug_bounds("aqua-row-art").expect("row action artwork");
        assert_eq!(
            (action.size.width.as_f32(), action.size.height.as_f32()),
            (18.0, 18.0),
            "row-action artwork wrapper equals the 18 px slot at 100%"
        );
        // The interactive bounds are the row action's own 22 px target, not the
        // artwork's size, at every UI scale.
        let hit = cx
            .debug_bounds("source-settings-card:dev")
            .expect("row action target");
        assert_eq!(
            (hit.size.width.as_f32(), hit.size.height.as_f32()),
            (22.0, 22.0)
        );

        cx.update(|_, cx| {
            silvestris::scaling::set_preferences(
                ScalePreferences::default()
                    .with_ui_percent(ScalePercent::try_from(150).expect("150%")),
                cx,
            );
        });
        draw(cx);
        let status = cx
            .debug_bounds("source-status-art")
            .expect("scaled state artwork");
        assert_eq!(
            (status.size.width.as_f32(), status.size.height.as_f32()),
            (27.0, 27.0),
            "status artwork wrapper equals the 27 px slot at 150%"
        );
        let action = cx.debug_bounds("aqua-row-art").expect("scaled row action");
        assert_eq!(
            (action.size.width.as_f32(), action.size.height.as_f32()),
            (27.0, 27.0),
            "row-action artwork wrapper equals the 27 px slot at 150%"
        );
        let hit = cx
            .debug_bounds("source-settings-card:dev")
            .expect("scaled row action target");
        assert_eq!(
            (hit.size.width.as_f32(), hit.size.height.as_f32()),
            (22.0, 22.0),
            "the 22 px target must not compound with the UI scale"
        );
    }
}
