//! The session row action menu, opened by the window on the
//! navigation pane's `OpenRowMenu` intent. Row construction and
//! actions live in `crate::navigation_pane`; this file keeps only
//! the window popup machinery and the mounted navigation tests.

use gpui::{AppContext, Context, Window};

use super::LotusWindow;
use crate::desktop_controller::Command;
use crate::inspection::SessionTarget;
use lotus_session::supervisor::SessionKind;

use super::shared_commands::SessionCommand;
use crate::navigation_pane::{RowAction, SourceAction};

impl LotusWindow {
    /// Open the session row's right-click action menu at `position`.
    pub(super) fn open_source_row_menu(
        &mut self,
        id: &str,
        actions: &[RowAction],
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        cx.stop_propagation();
        self.clear_popup_commands(cx);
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
            entries.push(self.popup_action(
                descriptor,
                move |view, _window, cx| {
                    view.navigation
                        .update(cx, |pane, cx| pane.apply_source_action(&invoke, cx));
                },
                cx,
            ));
        }
        self.open_popup_at(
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
        cx: &mut Context<'_, Self>,
    ) -> (
        gpui::Entity<crate::navigation_pane::NavigationPane>,
        gpui::Subscription,
    ) {
        let entity = cx.new(crate::navigation_pane::NavigationPane::new);
        let events = cx.subscribe(&entity, |view, _, intent, cx| {
            view.apply_navigation_intent(intent, cx);
        });
        (entity, events)
    }
    /// Run a row command on the window (it needs `&mut Window`).
    fn defer_row_command(
        &mut self,
        target: SessionTarget,
        command: SessionCommand,
        cx: &mut Context<'_, Self>,
    ) {
        let owner = cx.entity().downgrade();
        let handle = self.window_handle;
        cx.defer(move |cx| {
            handle
                .update(cx, |_, window, cx| {
                    owner
                        .update(cx, |view, cx| {
                            view.invoke_session(command, Some(&target), window, cx)
                        })
                        .ok();
                })
                .ok();
        });
    }
    /// Open the row action menu on the window (it needs `&mut Window`).
    fn defer_open_row_menu(
        &mut self,
        id: String,
        actions: Vec<RowAction>,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<'_, Self>,
    ) {
        let owner = cx.entity().downgrade();
        let handle = self.window_handle;
        cx.defer(move |cx| {
            handle
                .update(cx, |_, window, cx| {
                    owner
                        .update(cx, |view, cx| {
                            view.open_source_row_menu(&id, &actions, position, window, cx)
                        })
                        .ok();
                })
                .ok();
        });
    }
    /// Apply one navigation-pane intent.
    fn apply_navigation_intent(
        &mut self,
        intent: &crate::navigation_pane::NavigationIntent,
        cx: &mut Context<'_, Self>,
    ) {
        use crate::navigation_pane::NavigationIntent;
        match intent {
            NavigationIntent::Select(id) => {
                self.workspace
                    .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
                self.send(Command::Select(id.clone()));
            }
            NavigationIntent::RowCommand { target, command } => {
                self.defer_row_command(target.clone(), *command, cx);
            }
            NavigationIntent::OpenSettings(target) => self.open_settings(target.clone(), cx),
            NavigationIntent::StartCard(card) => {
                if self.control {
                    self.send(Command::Create {
                        kind: SessionKind::Primary { card: card.clone() },
                        asset: None,
                    });
                }
            }
            NavigationIntent::Fork {
                expected,
                card,
                asset,
            } => {
                if self.control && expected.resolve(&self.sessions).is_some() {
                    self.send(Command::Create {
                        kind: SessionKind::Secondary {
                            parent: Some(card.clone()),
                        },
                        asset: asset.clone(),
                    });
                }
            }
            NavigationIntent::Tile {
                expected,
                revision,
                operation,
            } => {
                if expected.resolve(&self.sessions).is_some()
                    && self.workspace.read(cx).acknowledged().revision == *revision
                {
                    self.send(Command::WorkspaceAt(operation.clone(), *revision));
                }
            }
            NavigationIntent::BeginRowGesture => {
                self.workspace.update(cx, |pane, cx| {
                    crate::workspace_pane::begin_console_gesture(
                        pane,
                        crate::workspace_bridge::GestureKind::Row,
                        cx,
                    )
                });
            }
            NavigationIntent::FinishRowGesture => {
                self.workspace.update(cx, |pane, cx| {
                    crate::workspace_pane::finish_console_gesture(
                        pane,
                        crate::workspace_bridge::GestureKind::Row,
                        cx,
                    )
                });
            }
            NavigationIntent::SidebarHover(hover) => {
                self.workspace
                    .update(cx, |pane, _| pane.set_tile_over_sidebar(*hover));
            }
            NavigationIntent::ReturnTileToSidebar(drag) => {
                self.workspace.update(cx, |pane, cx| {
                    crate::workspace_pane::drop_console_on_sidebar(pane, drag, cx)
                });
            }
            NavigationIntent::OpenRowMenu {
                id,
                actions,
                position,
            } => {
                self.defer_open_row_menu(id.clone(), actions.clone(), *position, cx);
            }
        }
    }
    /// Push the current host facts into the navigation pane.
    pub(super) fn push_navigation_input(&mut self, cx: &mut Context<'_, Self>) {
        self.refresh_host(self.host.cards.clone());
        let ws = self.workspace.clone();
        let (revision, sidebar_hover) = {
            let pane = ws.read(cx);
            (pane.acknowledged().revision, pane.tile_over_sidebar())
        };
        let drag_views = self
            .sessions
            .iter()
            .filter_map(|s| {
                crate::workspace_pane::view_id(ws.read(cx), &s.info.id)
                    .map(|id| (s.info.id.clone(), id))
            })
            .collect();
        let tile_ops = self
            .sessions
            .iter()
            .filter_map(|s| ws.read(cx).tile_with(s).map(|op| (s.info.id.clone(), op)))
            .collect();
        let input = crate::navigation_pane::NavigationInput {
            sessions: self.host.sessions.clone(),
            cards: self.host.cards.clone(),
            controllers: self.host.controllers.clone(),
            control: self.host.control,
            revision,
            drag_views,
            tile_ops,
            sidebar_hover,
        };
        self.navigation.update(cx, |pane, _| pane.set_input(input));
    }
    /// Apply the poll's selected session to the navigation pane and
    /// resync its rows when the projection or selection moved.
    pub(super) fn sync_navigation_selection(
        &mut self,
        selected: &str,
        navigation_changed: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let selected_changed = self.navigation.read(cx).selected() != selected;
        if selected_changed {
            let selected = selected.to_string();
            self.navigation
                .update(cx, |pane, _| pane.set_selected(selected));
        }
        if navigation_changed || selected_changed {
            self.sync_shared_sources(cx);
        }
    }
    /// Push host facts and rebuild the source rows (poll and tests).
    pub(super) fn sync_shared_sources(&mut self, cx: &mut Context<'_, Self>) {
        self.push_navigation_input(cx);
        self.navigation.update(cx, |pane, cx| pane.sync(cx));
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// Replace the host snapshot's card list (test seeding).
    fn set_cards(view: &mut LotusWindow, cards: Arc<[String]>) {
        view.host = Arc::new(host_view::HostView {
            cards,
            ..(*view.host).clone()
        });
    }
    use crate::lotus_window::*;
    use gpui::{point, px, size, Modifiers, TestAppContext, VisualTestContext};
    use lotus_session::workspace::Axis;
    use lotus_session::SessionState;
    use lotus_session::{supervisor::SessionInfo, telemetry::Telemetry};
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
        use crate::navigation_pane::StatusArtwork::{
            PowerOff, PowerOnAmber, PowerOnGreen, PowerOnRed,
        };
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
            view.sessions = Arc::new(vec![summary(
                "a",
                SessionKind::Primary { card: "dev".into() },
            )]);
            view.navigation
                .update(cx, |pane, _| pane.set_selected("a".into()));
            view.control = true;
            view
        });
        draw(cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| view.sync_shared_sources(cx));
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
        use std::time::{Duration, Instant};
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

        let test_host = crate::test_host::TestHost::new();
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
            view.controller = Some(test_host.handle());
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
            view.sessions.len() == 1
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
            view.sessions.len() == 2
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
                view.sessions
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
            .update_workspace(
                &Operation::Single {
                    session: primary.clone(),
                },
                None,
                Actor::Mcp,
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
        let tiled = fx.host.workspace().snapshot;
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
        let tiled = fx.host.workspace().snapshot;
        let vertical = fx
            .host
            .update_workspace(
                &Operation::SetAxis {
                    axis: Axis::Vertical,
                },
                Some(tiled.revision),
                Actor::Mcp,
            )
            .unwrap();
        let vertical_clone = vertical.clone();
        source_wait(&fx.view, cx, &|view: &LotusWindow, cx: &App| {
            view.workspace.read(cx).acknowledged() == &vertical_clone
        });
        assert_eq!(
            fx.host.workspace().snapshot,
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
            view.control = true;
            set_cards(&mut view, Arc::from(vec!["dev".into(), "saved".into()]));
            view.sessions = Arc::new(vec![
                summary("primary", SessionKind::Primary { card: "dev".into() }),
                summary(
                    "copy",
                    SessionKind::Secondary {
                        parent: Some("dev".into()),
                    },
                ),
            ]);
            view.navigation
                .update(cx, |pane, _| pane.set_selected("primary".into()));
            view.sync_shared_sources(cx);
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
                view.sync_shared_sources(cx);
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
        use silvestris::core::scale_preferences::{ScalePercent, ScalePreferences};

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
            view.sessions = Arc::new(vec![
                summary("primary", SessionKind::Primary { card: "dev".into() }),
                summary(
                    "copy",
                    SessionKind::Secondary {
                        parent: Some("dev".into()),
                    },
                ),
            ]);
            view.navigation
                .update(cx, |pane, _| pane.set_selected("copy".into()));
            view.sync_shared_sources(cx);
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
            view.control = true;
            view.sessions = Arc::new(vec![summary(
                "copy",
                SessionKind::Secondary { parent: None },
            )]);
            view.sync_shared_sources(cx);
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
                view.control = false;
                view.push_navigation_input(cx);
                assert!(!view.navigation.read(cx).source_action_current(&expected));
                view.control = true;
                Arc::make_mut(&mut view.sessions)[0].telemetry.epoch += 1;
                view.push_navigation_input(cx);
                assert!(!view.navigation.read(cx).source_action_current(&expected));
                view.sync_shared_sources(cx);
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
        use silvestris::core::scale_preferences::{ScalePercent, ScalePreferences};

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
            view.sessions = Arc::new(vec![running]);
            view.navigation
                .update(cx, |pane, _| pane.set_selected("a".into()));
            view.control = true;
            view
        });
        draw(cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| view.sync_shared_sources(cx));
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
