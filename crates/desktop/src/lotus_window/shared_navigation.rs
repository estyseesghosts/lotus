//! The session row action menu, opened by the window on the
//! navigation pane's `OpenRowMenu` intent. Row construction and
//! actions live in `crate::navigation_pane`; this file keeps only
//! the window popup machinery and the mounted navigation tests.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use gpui::AppContext;
use gpui::Context;
use gpui::Window;

use super::LotusWindow;
use crate::desktop_controller::Command;
use crate::desktop_preferences::DesktopPreferences;
use crate::inspection::InspectionSnapshot;
use crate::inspection::Panel;
use crate::inspection::SessionTarget;
use lotus_session::supervisor::SessionKind;
use lotus_session::supervisor::SessionSummary;
use lotus_session::workspace::Layout;

use super::shared_commands::SessionCommand;
use crate::navigation_pane::RowAction;
use crate::navigation_pane::SourceAction;

/// Open the session row's right-click action menu at `position`.
pub(super) fn open_source_row_menu(
    view: &mut LotusWindow,
    id: &str,
    actions: &[RowAction],
    position: gpui::Point<gpui::Pixels>,
    window: &mut Window,
    cx: &mut Context<'_, LotusWindow>,
) {
    cx.stop_propagation();
    super::shared_commands::clear_popup_commands(view, cx);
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
        entries.push(super::shared_commands::popup_action(
            view,
            descriptor,
            move |view, _window, cx| {
                view.navigation
                    .update(cx, |pane, cx| pane.apply_source_action(&invoke, cx));
            },
            cx,
        ));
    }
    super::shared_commands::open_popup_at(
        view,
        silvestris::core::command::MenuModel {
            label: "Session".into(),
            entries,
        },
        position,
        window,
        cx,
    )
}

/// Create the navigation pane and subscribe to its intents.
pub(super) fn make_navigation(
    cx: &mut Context<'_, LotusWindow>,
) -> (
    gpui::Entity<crate::navigation_pane::NavigationPane>,
    gpui::Subscription,
) {
    let entity = cx.new(crate::navigation_pane::NavigationPane::new);
    let events = cx.subscribe(&entity, |view, _, intent, cx| {
        apply_navigation_intent(view, intent, cx);
    });
    (entity, events)
}
/// Run a row command on the window (it needs `&mut Window`).
pub(super) fn defer_row_command(
    view: &mut LotusWindow,
    target: SessionTarget,
    command: SessionCommand,
    cx: &mut Context<'_, LotusWindow>,
) {
    let owner = cx.entity().downgrade();
    let handle = view.window_handle;
    cx.defer(move |cx| {
        handle
            .update(cx, |_, window, cx| {
                owner
                    .update(cx, |view, cx| {
                        super::shared_commands::invoke_session(
                            view,
                            command,
                            Some(&target),
                            window,
                            cx,
                        )
                    })
                    .ok();
            })
            .ok();
    });
}
/// Open the row action menu on the window (it needs `&mut Window`).
pub(super) fn defer_open_row_menu(
    view: &mut LotusWindow,
    id: String,
    actions: Vec<RowAction>,
    position: gpui::Point<gpui::Pixels>,
    cx: &mut Context<'_, LotusWindow>,
) {
    let owner = cx.entity().downgrade();
    let handle = view.window_handle;
    cx.defer(move |cx| {
        handle
            .update(cx, |_, window, cx| {
                owner
                    .update(cx, |view, cx| {
                        open_source_row_menu(view, &id, &actions, position, window, cx)
                    })
                    .ok();
            })
            .ok();
    });
}
/// Apply one navigation-pane intent.
pub(super) fn apply_navigation_intent(
    view: &mut LotusWindow,
    intent: &crate::navigation_pane::NavigationIntent,
    cx: &mut Context<'_, LotusWindow>,
) {
    use crate::navigation_pane::NavigationIntent;
    match intent {
        NavigationIntent::Select(id) => {
            view.workspace
                .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
            view.send(Command::Select(id.clone()));
        }
        NavigationIntent::RowCommand { target, command } => {
            defer_row_command(view, target.clone(), *command, cx);
        }
        NavigationIntent::OpenSettings(target) => {
            super::shared_commands::open_settings(view, target.clone(), cx)
        }
        NavigationIntent::StartCard(card) => {
            if view.host.control {
                send_create(view, SessionKind::Primary { card: card.clone() }, None);
            }
        }
        NavigationIntent::Fork {
            expected,
            card,
            asset,
        } => {
            if view.host.control && expected.resolve(&view.host.sessions).is_some() {
                send_create(
                    view,
                    SessionKind::Secondary {
                        parent: Some(card.clone()),
                    },
                    asset.clone(),
                );
            }
        }
        NavigationIntent::Tile {
            expected,
            revision,
            operation,
        } => {
            if expected.resolve(&view.host.sessions).is_some()
                && view.workspace.read(cx).acknowledged().revision == *revision
            {
                view.send(Command::WorkspaceAt(operation.clone(), *revision));
            }
        }
        NavigationIntent::BeginRowGesture => {
            view.workspace.update(cx, |pane, cx| {
                crate::workspace_pane::begin_console_gesture(
                    pane,
                    crate::workspace_bridge::GestureKind::Row,
                    cx,
                )
            });
        }
        NavigationIntent::FinishRowGesture => {
            view.workspace.update(cx, |pane, cx| {
                crate::workspace_pane::finish_console_gesture(
                    pane,
                    crate::workspace_bridge::GestureKind::Row,
                    cx,
                )
            });
        }
        NavigationIntent::SidebarHover(hover) => {
            view.workspace
                .update(cx, |pane, _| pane.set_tile_over_sidebar(*hover));
        }
        NavigationIntent::ReturnTileToSidebar(drag) => {
            view.workspace.update(cx, |pane, cx| {
                crate::workspace_pane::drop_console_on_sidebar(pane, drag, cx)
            });
        }
        NavigationIntent::OpenRowMenu {
            id,
            actions,
            position,
        } => {
            defer_open_row_menu(view, id.clone(), actions.clone(), *position, cx);
        }
    }
}
/// Push the current host facts into the navigation pane.
pub(super) fn push_navigation_input(view: &mut LotusWindow, cx: &mut Context<'_, LotusWindow>) {
    let ws = view.workspace.clone();
    let (revision, sidebar_hover) = {
        let pane = ws.read(cx);
        (pane.acknowledged().revision, pane.tile_over_sidebar())
    };
    let drag_views = view
        .host
        .sessions
        .iter()
        .filter_map(|s| {
            crate::workspace_pane::view_id(ws.read(cx), &s.info.id)
                .map(|id| (s.info.id.clone(), id))
        })
        .collect();
    let tile_ops = view
        .host
        .sessions
        .iter()
        .filter_map(|s| ws.read(cx).tile_with(s).map(|op| (s.info.id.clone(), op)))
        .collect();
    let input = crate::navigation_pane::NavigationInput {
        sessions: view.host.sessions.clone(),
        cards: view.host.cards.clone(),
        controllers: view.host.controllers.clone(),
        control: view.host.control,
        revision,
        drag_views,
        tile_ops,
        sidebar_hover,
    };
    view.navigation.update(cx, |pane, _| pane.set_input(input));
}
/// Apply the poll's selected session to the navigation pane and
/// resync its rows when the projection or selection moved.
pub(super) fn sync_navigation_selection(
    view: &mut LotusWindow,
    selected: &str,
    navigation_changed: bool,
    cx: &mut Context<'_, LotusWindow>,
) {
    let selected_changed = view.navigation.read(cx).selected() != selected;
    if selected_changed {
        let selected = selected.to_string();
        view.navigation
            .update(cx, |pane, _| pane.set_selected(selected));
    }
    if navigation_changed || selected_changed {
        sync_shared_sources(view, cx);
    }
}
/// Push host facts and rebuild the source rows (poll and tests).
pub(super) fn sync_shared_sources(view: &mut LotusWindow, cx: &mut Context<'_, LotusWindow>) {
    push_navigation_input(view, cx);
    view.navigation.update(cx, |pane, cx| pane.sync(cx));
}

/// Refresh the controller assignment list against the host snapshot;
/// changed?
pub(crate) fn refresh_controllers(
    view: &LotusWindow,
    controllers: &crate::input_routing::Controllers,
    cx: &mut Context<'_, LotusWindow>,
) -> bool {
    if *controllers == view.host.controllers {
        return false;
    }
    view.navigation
        .read(cx)
        .list_entity()
        .update(cx, |_, cx| cx.notify());
    true
}

/// The changed computation of one poll: `(changed, navigation_changed)`.
pub(crate) fn poll_changed(
    view: &LotusWindow,
    update: &crate::desktop_controller::Update,
    cx: &gpui::App,
) -> (bool, bool) {
    let cards_changed = view.host.cards[..] != update.cards[..];
    let workspace_changed = view.workspace.read(cx).acknowledged() != &update.workspace;
    let sessions_changed = view.host.sessions.len() != update.sessions.len()
        || view
            .host
            .sessions
            .iter()
            .zip(update.sessions.iter())
            .any(|(old, new)| {
                old.info.id != new.info.id || old.telemetry.epoch != new.telemetry.epoch
            });
    let structure_changed = sessions_changed
        && (view.host.sessions.len() != update.sessions.len()
            || view
                .host
                .sessions
                .iter()
                .zip(update.sessions.iter())
                .any(|(old, new)| !crate::gauges::same_session_controls(old, new)));
    let navigation_changed = structure_changed
        || cards_changed
        || workspace_changed
        || view.host.control != update.control
        || view.navigation.read(cx).selected() != update.selected
        || (sessions_changed
            && view
                .host
                .sessions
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
                }));
    let mut changed = navigation_changed
        || view.host.assets[..] != update.assets[..]
        || view.host.max_sessions != update.max_sessions
        || view.status.mcp != update.mcp
        || (view.status.pending > 0) != (update.pending > 0)
        || view.status.waiting != update.waiting
        || view.status.artifacts != update.artifacts
        || view.selection.inspected() != update.inspected
        || view.status.error != update.error
        || !view.inspector.read(cx).history_is(&update.debug_requests);
    if sessions_changed && !structure_changed {
        let shown = view.workspace.read(cx).acknowledged().layout.visible();
        changed |= view
            .host
            .sessions
            .iter()
            .zip(update.sessions.iter())
            .any(|(old, new)| {
                let id = old.info.id.as_str();
                let displayed = shown.contains(&id)
                    || (!super::shared_commands::split(view, cx)
                        && id == view.navigation.read(cx).selected());
                let details =
                    super::shared_commands::split(view, cx) || view.status.gauges_expanded;
                displayed
                    && (!crate::gauges::same_primary_gauges(&old.telemetry, &new.telemetry)
                        || details
                            && !crate::gauges::same_detail_gauges(&old.telemetry, &new.telemetry))
            });
    }
    (changed, navigation_changed)
}

/// Boolean outcomes of `apply_host_facts`, packed into one word.
#[derive(Clone, Copy, Default)]
pub(crate) struct HostFactFlags(u8);

impl HostFactFlags {
    pub(crate) const SAVE_PREFERENCES: Self = Self(1 << 0);
    pub(crate) const ACTIVATE_REQUESTED: Self = Self(1 << 1);
    pub(crate) const TILE_CLEARED: Self = Self(1 << 2);

    pub(crate) fn contains(self, flag: Self) -> bool {
        self.0 & flag.0 != 0
    }

    fn insert(&mut self, flag: Self) {
        self.0 |= flag.0;
    }
}

/// What `apply_host_facts` extracted or decided from one update.
pub(crate) struct HostFacts {
    pub(crate) previews: BTreeMap<String, crate::desktop_controller::Preview>,
    pub(crate) flags: HostFactFlags,
}

/// Copy one update's host facts in: activation counter, root lists and
/// host snapshot, status, inspector target, floating-tile clearing,
/// inspector-open flag, split preference save flag, preview extraction.
pub(crate) fn apply_host_facts(
    view: &mut LotusWindow,
    update: &mut crate::desktop_controller::Update,
    controllers: Option<crate::input_routing::Controllers>,
    preview_visible: bool,
    cx: &mut Context<'_, LotusWindow>,
) -> HostFacts {
    // Activation arrives as a transport counter (E3); reopen through
    // the lifecycle delegate once it advances.
    let activate_requested = update.activation > view.activation_seen;
    if activate_requested {
        view.activation_seen = update.activation;
    }
    let controllers = controllers.unwrap_or_else(|| view.host.controllers.clone());
    view.host = Arc::new(super::host_view::HostView {
        sessions: Arc::from(update.sessions.as_slice()),
        cards: Arc::from(update.cards.as_slice()),
        assets: Arc::from(update.assets.as_slice()),
        max_sessions: update.max_sessions,
        connected: view.controller.is_some(),
        control: update.control,
        controllers,
    });
    view.status.apply(update);
    crate::settings_window::update_open_status(
        crate::settings_window::RootStatus::new(
            crate::settings_window::McpStatusText::new(view.mcp_line()),
            view.controller
                .as_ref()
                .map(|c| c.presence.status())
                .unwrap_or_default(),
        ),
        cx,
    );
    if update.inspected != view.selection.inspected() {
        view.selection.publish_inspected(&update.inspected);
    }
    // The controller clears the tile once it leaves the split or stops; a request
    // still in the queue keeps the local value until it is applied.
    let mut tile_cleared = false;
    if update.inspect_tile.is_none() && view.shell.inspect_tile().is_some() {
        let requested = view.shell.inspect_tile().map(str::to_string);
        let shown = view.workspace.read(cx).acknowledged().layout.visible();
        if !matches!(
            view.workspace.read(cx).acknowledged().layout,
            Layout::Split { .. }
        ) || !requested.is_some_and(|tile| shown.contains(&tile.as_str()))
        {
            view.shell.close_inspect_tile();
            tile_cleared = true;
        }
    }
    if let Some(controller) = &view.controller {
        let open = view.preferences.read(cx).values().inspector_open;
        controller.inspector.store(open, Ordering::Release);
    }
    let save_preferences = if let Layout::Split { axis, ratio, .. } = update.workspace.layout {
        let current = view.preferences.read(cx).values();
        (current.split_axis, current.split_ratio) != (axis, ratio)
    } else {
        false
    };
    let previews = extract_previews(view, update, preview_visible);
    let mut flags = HostFactFlags::default();
    if save_preferences {
        flags.insert(HostFactFlags::SAVE_PREFERENCES);
    }
    if activate_requested {
        flags.insert(HostFactFlags::ACTIVATE_REQUESTED);
    }
    if tile_cleared {
        flags.insert(HostFactFlags::TILE_CLEARED);
    }
    HostFacts { previews, flags }
}

/// Let any in-flight preview finish, but defer image creation until it
/// can be shown. A paused worker may have sent its final frame just
/// before hiding.
fn extract_previews(
    view: &LotusWindow,
    update: &mut crate::desktop_controller::Update,
    preview_visible: bool,
) -> BTreeMap<String, crate::desktop_controller::Preview> {
    if !preview_visible {
        return BTreeMap::new();
    }
    update
        .previews
        .extract_if(.., |session, preview| {
            !preview.frames.first().is_some_and(|frame| {
                view.host.sessions.iter().any(|summary| {
                    summary.info.id == *session && summary.telemetry.epoch < frame.lease.epoch
                })
            })
        })
        .collect()
}

/// Queue a session creation on the controller.
fn send_create(view: &mut LotusWindow, kind: SessionKind, asset: Option<String>) {
    view.send(Command::Create { kind, asset });
}

/// Apply the published workspace snapshot; returns whether the
/// error bar changed.
pub(crate) fn apply_workspace_snapshot(
    view: &mut LotusWindow,
    snapshot: &lotus_session::workspace::Snapshot,
    rejection: &Option<crate::desktop_controller::WorkspaceRejection>,
    cx: &mut Context<'_, LotusWindow>,
) -> bool {
    let outcome = view.workspace.update(cx, |pane, cx| {
        pane.apply_snapshot(snapshot, rejection.as_ref(), cx)
    });
    match outcome.error {
        Some(message) => {
            view.status.report_error(message);
            true
        }
        None => false,
    }
}

/// Push the current host facts into the workspace pane. Poll calls
/// this per update; render staging calls it too so detached previews
/// (which seed root fields directly) stage consoles identically.
pub(crate) fn push_workspace_input(view: &mut LotusWindow, cx: &mut Context<'_, LotusWindow>) {
    let input = crate::workspace_pane::WorkspaceInput {
        controller: view.controller.clone(),
        sessions: view.host.sessions.clone(),
        controllers: view.host.controllers.clone(),
        selected: view.navigation.read(cx).selected().to_string(),
        inspected: view.selection.inspected().to_string(),
        inspecting_tile: view.shell.inspect_tile().map(str::to_string),
        inspector_open: view.preferences.read(cx).values().inspector_open,
    };
    view.workspace.update(cx, |pane, _| pane.set_input(input));
}

pub(crate) fn push_inspector_snapshot(
    view: &mut LotusWindow,
    registers: Option<crate::desktop_controller::RegisterSnapshot>,
    history: Arc<std::collections::VecDeque<crate::desktop_controller::DebugRequest>>,
    background: Option<InspectionSnapshot>,
    gdb_status: BTreeMap<SessionTarget, lotus_gdb::Status>,
    gdb_feedback: BTreeMap<SessionTarget, crate::desktop_controller::GdbFeedback>,
    cx: &mut Context<'_, LotusWindow>,
) -> bool {
    let input = crate::inspector::InspectorInput {
        target: super::shared_commands::inspection_target(view, cx),
        effective: super::shared_shell::shared_inspector_target(view, cx),
        inspected: view.selection.inspected().to_owned(),
        sessions: view.host.sessions.clone(),
        control: view.host.control,
        registers,
        history,
        background,
        assets: view.host.assets.clone(),
        gdb_status,
        gdb_feedback,
        controller: view.controller.clone(),
    };
    view.inspector
        .update(cx, |pane, cx| pane.set_snapshot(input, cx))
}

pub(crate) fn make_inspector(
    preferences: &gpui::Entity<DesktopPreferences>,
    inspector_panel: &str,
    window: &mut Window,
    cx: &mut Context<'_, LotusWindow>,
) -> InspectorWiring {
    let entity = cx.new(|cx| {
        crate::inspector::InspectorPane::new(
            Panel::from_id(inspector_panel).unwrap_or(Panel::Cpu),
            preferences.clone(),
            window,
            cx,
        )
    });
    let events = cx.subscribe(&entity, |view, _, intent, cx| {
        super::shared_commands::apply_inspector_intent(view, intent, cx);
    });
    let reveal = cx.subscribe(&entity, |view, _, intent, cx| {
        let crate::inspector::InspectorPaneIntent::Reveal(panel) = intent;
        super::shared_commands::reveal_inspector(view, *panel, cx);
    });
    InspectorWiring {
        entity,
        events,
        reveal,
    }
}

/// The inspector entity and the two subscriptions the window keeps.
pub(crate) struct InspectorWiring {
    pub(crate) entity: gpui::Entity<crate::inspector::InspectorPane>,
    pub(crate) events: gpui::Subscription,
    pub(crate) reveal: gpui::Subscription,
}

/// Run `action` on this window outside the current update: intent
/// handlers hold no `&mut Window`, so window-bound work defers through
/// the stored handle and re-enters this entity.
pub(crate) fn defer_on_window(
    view: &LotusWindow,
    cx: &mut Context<'_, LotusWindow>,
    action: impl FnOnce(&mut LotusWindow, &mut Window, &mut Context<'_, LotusWindow>) + 'static,
) {
    let owner = cx.entity().downgrade();
    let handle = view.window_handle;
    cx.defer(move |cx| {
        handle
            .update(cx, |_, window, cx| {
                owner.update(cx, |view, cx| action(view, window, cx)).ok();
            })
            .ok();
    });
}

/// Persist the acknowledged split axis/ratio after a poll that moved them.
pub(crate) fn save_split_preferences(view: &mut LotusWindow, cx: &mut Context<'_, LotusWindow>) {
    if let Layout::Split { axis, ratio, .. } = view.workspace.read(cx).acknowledged().layout {
        view.preferences.update(cx, |prefs, cx| {
            prefs.mutate(cx, |store| {
                store.values.split_axis = axis;
                store.values.split_ratio = ratio;
            });
        });
    }
}

#[cfg(test)]
#[expect(
    clippy::too_many_lines,
    reason = "test scenarios stay under S03's 120-line test limit"
)]
mod tests {
    use super::*;
    use crate::lotus_window::host_view;
    use crate::lotus_window::{set_host_control, set_host_sessions, test_preview};
    use gpui::App;
    use gpui::MouseButton;
    use lotus_session::workspace::Operation;

    /// Replace the host snapshot's card list (test seeding).
    fn set_cards(view: &mut LotusWindow, cards: Arc<[String]>) {
        view.host = Arc::new(host_view::HostView {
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
        view: gpui::Entity<LotusWindow>,
        primary: String,
        copy: String,
        single_revision: u64,
        _test_host: crate::test_host::TestHost,
    }

    fn source_wait(
        view: &gpui::Entity<LotusWindow>,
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
    fn open_source_list() -> (gpui::Entity<LotusWindow>, &'static mut VisualTestContext) {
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
