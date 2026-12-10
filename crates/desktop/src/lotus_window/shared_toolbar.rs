//! The window-wide toolbar model. Command identity, shortcuts and target
//! validation stay in `SharedCommands`; this module only declares presentation
//! and overflow priority for Silvestris's measured `Toolbar`.
use gpui::Entity;
use silvestris::command::CommandRegistry;
use silvestris::core::command::{CommandId, MenuEntry, MenuModel};
use silvestris::icons::{GeistCommandIcon, PictorialImage};
use silvestris::toolbar::{Toolbar, ToolbarItem};

use crate::inspection::SessionTarget;
use crate::toolbar_artwork as art;
use lotus_session::supervisor::SessionSummary;

use super::shared_commands::{GlobalCommand, SessionCommand};
#[cfg(test)]
use super::LotusWindow;

/// The four toolbar groups, in the exact order Lotus requires in both themes.
/// A group is one measured slot: Silvestris overflows it atomically and keeps
/// its children together in the overflow submenu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToolbarGroup {
    Session,
    Display,
    Panels,
    App,
}

impl ToolbarGroup {
    /// The edge groups are the two the user requires always visible: Session
    /// anchors the far left and App the far right. They share the maximum
    /// priority so `fit_toolbar` never moves either to overflow at a supported
    /// width. The two centre groups hold lower priorities and may hide, in
    /// Panels-then-Display order, when the window narrows.
    const fn priority(self) -> u8 {
        match self {
            Self::Session | Self::App => 255,
            Self::Display => 192,
            Self::Panels => 128,
        }
    }

    const fn id(self) -> &'static str {
        match self {
            Self::Session => "shared-group-session",
            Self::Display => "shared-group-display",
            Self::Panels => "shared-group-panels",
            Self::App => "shared-group-app",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Session => "Session",
            Self::Display => "Display",
            Self::Panels => "Panels",
            Self::App => "App",
        }
    }

    const ALL: [Self; 4] = [Self::Session, Self::Display, Self::Panels, Self::App];
}

/// The eleven fixed presentation slots. This is a Lotus-only mapping: command
/// identity and behaviour stay in `SharedCommands`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToolbarSlot {
    Open,
    Run,
    Stop,
    Step,
    Screens,
    Zoom,
    Sidebar,
    Inspector,
    Debugger,
    Actions,
    Settings,
}

impl ToolbarSlot {
    const fn id(self) -> &'static str {
        match self {
            Self::Open => "shared-open",
            Self::Run => "shared-run",
            Self::Stop => "shared-stop",
            Self::Step => "shared-step",
            Self::Screens => "shared-screens",
            Self::Zoom => "shared-zoom",
            Self::Sidebar => "shared-sidebar",
            Self::Inspector => "shared-inspector",
            Self::Debugger => "shared-debugger",
            Self::Actions => "shared-actions",
            Self::Settings => "shared-settings",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Run => "Run",
            Self::Stop => "Stop",
            Self::Step => "Step",
            Self::Screens => "Screens",
            Self::Zoom => "Zoom",
            Self::Sidebar => "Sidebar",
            Self::Inspector => "Inspector",
            Self::Debugger => "Debugger",
            Self::Actions => "Actions",
            Self::Settings => "Settings",
        }
    }

    const fn group(self) -> ToolbarGroup {
        match self {
            Self::Open | Self::Run | Self::Stop | Self::Step => ToolbarGroup::Session,
            Self::Screens | Self::Zoom => ToolbarGroup::Display,
            Self::Sidebar | Self::Inspector => ToolbarGroup::Panels,
            Self::Debugger | Self::Actions | Self::Settings => ToolbarGroup::App,
        }
    }

    const ALL: [Self; 11] = [
        Self::Open,
        Self::Run,
        Self::Stop,
        Self::Step,
        Self::Screens,
        Self::Zoom,
        Self::Sidebar,
        Self::Inspector,
        Self::Debugger,
        Self::Actions,
        Self::Settings,
    ];
}

/// Run and Pause share one command id; the descriptor's label is the source of
/// truth, and the toolbar label must agree with it on the same frame.
fn run_label(playing: bool) -> &'static str {
    if playing {
        "Pause"
    } else {
        "Run"
    }
}

/// Build the standard toolbar for one main window from narrow inputs: the
/// command model, the focused target and its summary.
pub(super) fn toolbar(
    commands: &super::shared_commands::SharedCommands,
    target: Option<&SessionTarget>,
    focused: Option<&SessionSummary>,
) -> Toolbar {
    let registry: Entity<CommandRegistry> = commands.registry.clone();
    let actions = MenuModel {
        label: "Actions".into(),
        entries: super::shared_commands::command_menus(target)
            .into_iter()
            .map(|menu| MenuEntry::Submenu {
                label: menu.label,
                entries: menu.entries,
            })
            .collect(),
    };
    let playing = focused.is_some_and(|summary| summary.telemetry.playing);
    let mut groups: Vec<Vec<ToolbarItem>> = ToolbarGroup::ALL.iter().map(|_| Vec::new()).collect();
    for slot in ToolbarSlot::ALL {
        let item = toolbar_item(target, slot, playing, &actions);
        let index = ToolbarGroup::ALL
            .iter()
            .position(|group| *group == slot.group())
            .expect("slot maps to a declared group");
        // The group owns the priority; children keep the default so one group
        // overflows as a unit instead of splitting its commands.
        groups[index].push(item);
    }
    // Four categories are separated by flexible spaces. Each absorbs the same
    // share of leftover width, so the outer groups sit against the toolbar's
    // left/right edges and the centre groups are evenly spaced between them.
    // The spacers are not actionable: they carry no label and never overflow.
    let mut items: Vec<ToolbarItem> = Vec::new();
    for (index, (children, spec)) in groups.into_iter().zip(ToolbarGroup::ALL).enumerate() {
        if index > 0 {
            items.push(ToolbarItem::flexible_space(format!(
                "shared-space-{}",
                spec.id()
            )));
        }
        items.push(ToolbarItem::group(spec.id(), spec.label(), children).priority(spec.priority()));
    }
    Toolbar::new("lotus-toolbar", "Lotus toolbar", registry, items).customizable(false)
}

/// One toolbar slot's item, with the shortcut the registry bound to it.
fn toolbar_item(
    target: Option<&SessionTarget>,
    slot: ToolbarSlot,
    playing: bool,
    actions: &MenuModel,
) -> ToolbarItem {
    let global = |command: GlobalCommand| CommandId::from(command.id());
    match slot {
        ToolbarSlot::Actions => ToolbarItem::pictorial_pop_down(
            slot.id(),
            slot.label(),
            actions.to_owned(),
            art::dual(PictorialImage::Wrench, GeistCommandIcon::Overflow),
        ),
        ToolbarSlot::Run => ToolbarItem::pictorial_command(
            slot.id(),
            run_label(playing),
            SessionCommand::Run.id(target),
            if playing {
                art::dual(PictorialImage::Pause, GeistCommandIcon::Pause)
            } else {
                art::dual(PictorialImage::Play, GeistCommandIcon::Play)
            },
        ),
        ToolbarSlot::Stop => ToolbarItem::pictorial_command(
            slot.id(),
            slot.label(),
            SessionCommand::Stop.id(target),
            art::dual(PictorialImage::Stop, GeistCommandIcon::Stop),
        ),
        ToolbarSlot::Step => ToolbarItem::pictorial_command(
            slot.id(),
            slot.label(),
            SessionCommand::Step.id(target),
            art::dual(PictorialImage::FastForward, GeistCommandIcon::StepForward),
        ),
        ToolbarSlot::Open => ToolbarItem::pictorial_command(
            slot.id(),
            slot.label(),
            global(GlobalCommand::Open),
            art::dual(PictorialImage::Open, GeistCommandIcon::Open),
        ),
        ToolbarSlot::Screens => ToolbarItem::pictorial_command(
            slot.id(),
            slot.label(),
            global(GlobalCommand::ScreensNext),
            art::owned("Screens", &art::SCREENS, GeistCommandIcon::ScreenLayout),
        ),
        ToolbarSlot::Zoom => ToolbarItem::pictorial_command(
            slot.id(),
            slot.label(),
            global(GlobalCommand::ZoomNext),
            art::owned("Zoom", &art::ZOOM, GeistCommandIcon::Zoom),
        ),
        ToolbarSlot::Sidebar => ToolbarItem::pictorial_toggle(
            slot.id(),
            slot.label(),
            global(GlobalCommand::Sidebar),
            art::owned("Sidebar", &art::SIDEBAR, GeistCommandIcon::Sidebar),
        ),
        ToolbarSlot::Inspector => ToolbarItem::pictorial_toggle(
            slot.id(),
            slot.label(),
            global(GlobalCommand::Inspector),
            art::dual(PictorialImage::DocumentInspect, GeistCommandIcon::Inspector),
        ),
        ToolbarSlot::Debugger => ToolbarItem::pictorial_command(
            slot.id(),
            slot.label(),
            global(GlobalCommand::DebuggerCommands),
            art::dual(PictorialImage::Inspector, GeistCommandIcon::Debugger),
        ),
        ToolbarSlot::Settings => ToolbarItem::pictorial_command(
            slot.id(),
            slot.label(),
            global(GlobalCommand::Settings),
            art::dual(PictorialImage::Preferences, GeistCommandIcon::Settings),
        ),
    }
}

#[cfg(test)]
#[expect(
    clippy::too_many_lines,
    reason = "test scenarios stay under S03's 120-line test limit"
)]
mod tests {
    use super::*;
    use crate::lotus_window::shared_commands;
    use crate::lotus_window::{
        focus_console, seed_one_session, set_host_sessions, test_preview, test_preview_ends,
    };
    use gpui::{px, size, Context, VisualTestContext, Window};
    use lotus_session::supervisor::SessionSummary;
    use lotus_session::workspace::Operation;
    use std::sync::Arc;

    const ALL: [&str; 11] = [
        "shared-open",
        "shared-run",
        "shared-stop",
        "shared-step",
        "shared-screens",
        "shared-zoom",
        "shared-sidebar",
        "shared-inspector",
        "shared-debugger",
        "shared-actions",
        "shared-settings",
    ];

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
    }

    /// The eleven slots are declared once, have unique stable ids, and keep the
    /// exact within-group and between-group order the user specified.
    #[test]
    fn toolbar_slots_are_unique_and_exactly_ordered() {
        let ids: Vec<&str> = ToolbarSlot::ALL.iter().map(|slot| slot.id()).collect();
        let unique: std::collections::BTreeSet<&str> = ids.iter().copied().collect();
        assert_eq!(unique.len(), ids.len(), "toolbar item ids must be unique");
        assert_eq!(ids, ALL, "exact toolbar order changed");

        let groups: Vec<ToolbarGroup> = ToolbarSlot::ALL.iter().map(|slot| slot.group()).collect();
        assert_eq!(
            groups,
            [
                ToolbarGroup::Session,
                ToolbarGroup::Session,
                ToolbarGroup::Session,
                ToolbarGroup::Session,
                ToolbarGroup::Display,
                ToolbarGroup::Display,
                ToolbarGroup::Panels,
                ToolbarGroup::Panels,
                ToolbarGroup::App,
                ToolbarGroup::App,
                ToolbarGroup::App,
            ]
        );
        assert_eq!(ToolbarGroup::ALL.len(), 4);
        // The two edge groups are the ones that must survive every width.
        assert_eq!(
            ToolbarGroup::Session.priority(),
            ToolbarGroup::App.priority()
        );
        assert!(ToolbarGroup::Display.priority() < ToolbarGroup::Session.priority());
        assert!(ToolbarGroup::Panels.priority() < ToolbarGroup::App.priority());
    }

    /// Icon/theme matrix for the actual Lotus toolbar. The framework owns the
    /// 19 px template glyph and the explicit label of each command item; this
    /// test proves the items mount in all four themes, that a disabled command
    /// stays inert, and that the toggle's checked state is live.
    #[test]
    fn toolbar_artwork_matrix_covers_all_themes_and_states() {
        for theme in silvestris::ThemeId::ALL {
            let mut app = gpui::TestAppContext::single();
            app.update(|cx| cx.set_reduce_motion(true));
            app.update(|cx| {
                silvestris::test_support::initialize(
                    silvestris::ThemePreference::explicit(theme),
                    cx,
                )
            });
            let (view, cx) = app.add_window_view(|window, cx| {
                use lotus_session::supervisor::{SessionInfo, SessionKind};
                use lotus_session::telemetry::Telemetry;
                use lotus_session::workspace::{Operation, Workspace};
                let mut view = test_preview(window, cx);
                let mut telemetry = Telemetry::new();
                telemetry.epoch = 3;
                let summary = SessionSummary {
                    info: SessionInfo {
                        id: "fixture".into(),
                        kind: SessionKind::Secondary { parent: None },
                        asset: Some("fixture.3dsx".into()),
                        created_unix_ms: 1,
                    },
                    telemetry,
                };
                view.navigation
                    .update(cx, |pane, _| pane.set_selected(summary.info.id.clone()));
                view.selection.publish_inspected(&summary.info.id);
                set_host_sessions(&mut view, vec![summary]);
                let mut workspace = Workspace::default();
                workspace
                    .apply(
                        &Operation::Single {
                            session: "fixture".into(),
                        },
                        None,
                        |_| true,
                    )
                    .expect("single");
                let seeded = workspace.snapshot();
                view.workspace
                    .update(cx, |pane, _| pane.seed_snapshot(seeded));
                view
            });
            cx.simulate_resize(size(px(1280.), px(880.)));
            draw(cx);

            // Normal state: every command item, with its framework-owned glyph
            // and external label, is mounted in each theme family.
            for control in ALL {
                assert!(
                    cx.debug_bounds(control).is_some(),
                    "{theme:?}: missing toolbar item {control}"
                );
            }

            let (registry, open, sidebar) = cx.update(|_, cx| {
                let view = view.read(cx);
                (
                    view.shared_commands.registry.clone(),
                    GlobalCommand::Open.id().into(),
                    GlobalCommand::Sidebar.id().into(),
                )
            });
            cx.update(|_, cx| {
                let descriptors = registry.read(cx);
                // No controller in this fixture: Open is disabled, Sidebar is
                // a checked toggle. These drive the framework's state ink.
                assert!(!descriptors.descriptors().get(&open).unwrap().enabled);
                assert!(descriptors.descriptors().get(&sidebar).unwrap().checked);
            });
            let open_button = cx.debug_bounds("shared-open").expect("Open button");
            cx.simulate_click(open_button.center(), gpui::Modifiers::default());
            draw(cx);
            cx.update(|_, cx| {
                assert!(
                    !view.read(cx).shared_commands.menu.read(cx).is_open(),
                    "{theme:?}: disabled Open changed application state"
                );
            });

            let sidebar_button = cx.debug_bounds("shared-sidebar").expect("Sidebar toggle");
            cx.simulate_click(sidebar_button.center(), gpui::Modifiers::default());
            draw(cx);
            cx.update(|_, cx| {
                assert!(
                    !registry
                        .read(cx)
                        .descriptors()
                        .get(&sidebar)
                        .unwrap()
                        .checked,
                    "{theme:?}: toggle did not change checked state"
                );
            });
        }
    }

    /// Groups hidden by the measured overflow, in declaration order.
    fn hidden_groups(cx: &mut VisualTestContext) -> Vec<ToolbarGroup> {
        ToolbarGroup::ALL
            .iter()
            .copied()
            .filter(|group| {
                ToolbarSlot::ALL
                    .iter()
                    .any(|slot| slot.group() == *group && cx.debug_bounds(slot.id()).is_none())
            })
            .collect()
    }

    /// At every baseline width the edge groups stay direct, a hidden group
    /// moves whole, and the direct slots remain the declared order minus the
    /// hidden groups.
    fn assert_width_contract(theme: silvestris::ThemeId, cx: &mut VisualTestContext, width: f32) {
        let hidden = hidden_groups(cx);
        for group in ToolbarGroup::ALL {
            let mounted: Vec<bool> = ToolbarSlot::ALL
                .iter()
                .filter(|slot| slot.group() == group)
                .map(|slot| cx.debug_bounds(slot.id()).is_some())
                .collect();
            assert!(
                mounted.iter().all(|v| *v) || mounted.iter().all(|v| !*v),
                "{theme:?} at {width}px: group {group:?} overflowed partially: {mounted:?}"
            );
        }
        for group in [ToolbarGroup::Session, ToolbarGroup::App] {
            for slot in ToolbarSlot::ALL.iter().filter(|slot| slot.group() == group) {
                assert!(
                    cx.debug_bounds(slot.id()).is_some(),
                    "{theme:?} at {width}px: edge group {group:?} hid action {}",
                    slot.label()
                );
            }
        }
        let direct: Vec<&str> = ALL
            .iter()
            .copied()
            .filter(|id| cx.debug_bounds(id).is_some())
            .collect();
        let expected: Vec<&str> = ToolbarSlot::ALL
            .iter()
            .filter(|slot| !hidden.contains(&slot.group()))
            .map(|slot| slot.id())
            .collect();
        assert_eq!(
            direct, expected,
            "{theme:?} at {width}px: direct actions changed or left their group order"
        );
    }

    type DetachedSlot =
        Arc<std::sync::Mutex<Option<crate::desktop_controller::DetachedController>>>;

    /// One fixture session in a single workspace, on a detached controller
    /// whose ends escape into `slot` for ack publishes.
    fn overflow_fixture(
        window: &mut Window,
        cx: &mut Context<'_, LotusWindow>,
        slot: &DetachedSlot,
    ) -> LotusWindow {
        use lotus_session::supervisor::{SessionInfo, SessionKind};
        use lotus_session::telemetry::Telemetry;
        let (mut view, detached) = test_preview_ends(window, cx);
        *slot.lock().expect("detached slot") = Some(detached);
        let summary = SessionSummary {
            info: SessionInfo {
                id: "fixture".into(),
                kind: SessionKind::Secondary { parent: None },
                asset: Some("fixture.3dsx".into()),
                created_unix_ms: 1,
            },
            telemetry: Telemetry::new(),
        };
        view.navigation
            .update(cx, |pane, _| pane.set_selected(summary.info.id.clone()));
        view.selection.publish_inspected(&summary.info.id);
        set_host_sessions(&mut view, vec![summary]);
        let mut workspace = lotus_session::workspace::Workspace::default();
        workspace
            .apply(
                &Operation::Single {
                    session: "fixture".into(),
                },
                None,
                |_| true,
            )
            .expect("single");
        let seeded = workspace.snapshot();
        view.workspace
            .update(cx, |pane, _| pane.seed_snapshot(seeded));
        view
    }

    /// Detached dispatch only sends the workspace op; ack it back through
    /// the same watch publish the real controller uses.
    fn ack_screens(view: &Entity<LotusWindow>, slot: &DetachedSlot, cx: &mut VisualTestContext) {
        use crate::desktop_controller::Update;
        use lotus_session::workspace::{Layout, ScreenLayout};
        let (sessions, workspace) = cx.update(|_, cx| {
            let view = view.read(cx);
            let mut workspace = view.workspace.read(cx).acknowledged().clone();
            let flipped = |current: &mut ScreenLayout| {
                *current = match current {
                    ScreenLayout::Stacked | ScreenLayout::Auto => ScreenLayout::SideBySide,
                    ScreenLayout::SideBySide => ScreenLayout::Stacked,
                };
            };
            match &mut workspace.layout {
                Layout::Empty => {}
                Layout::Single {
                    screens: current, ..
                } => flipped(current),
                Layout::Split { screens: tiles, .. } => flipped(&mut tiles[0]),
            }
            workspace.revision += 1;
            (Arc::new(view.host.sessions.to_vec()), workspace)
        });
        slot.lock()
            .expect("detached slot")
            .as_ref()
            .expect("detached ends")
            .publish(Update {
                sessions,
                workspace,
                control: true,
                ..Update::default()
            });
        cx.run_until_parked();
    }

    /// Click the overflow control, assert its menu opened, and return the
    /// control centre for callers that need it.
    fn open_overflow_at(cx: &mut VisualTestContext, context: &str) -> gpui::Point<gpui::Pixels> {
        let overflow = cx
            .debug_bounds("toolbar-overflow")
            .unwrap_or_else(|| panic!("{context}: overflow control missing"))
            .center();
        cx.simulate_click(overflow, gpui::Modifiers::default());
        draw(cx);
        assert!(
            cx.debug_bounds("menu-panel-0").is_some(),
            "{context}: overflow menu did not open"
        );
        overflow
    }

    fn overflow_submenu_center(
        cx: &mut VisualTestContext,
        index: usize,
        what: &str,
    ) -> gpui::Point<gpui::Pixels> {
        cx.debug_bounds(Box::leak(format!("menu-item-0-{index}").into_boxed_str()))
            .unwrap_or_else(|| panic!("{what}"))
            .center()
    }

    /// Shrink from 720 px until the direct Screens slot overflows.
    fn shrink_until_screens_hidden(theme: silvestris::ThemeId, cx: &mut VisualTestContext) -> f32 {
        let mut width = 720.;
        loop {
            if cx.debug_bounds("shared-screens").is_none() {
                break;
            }
            width -= 40.;
            assert!(
                width >= 400.,
                "{theme:?}: no Screens overflow at a usable width"
            );
            cx.simulate_resize(size(px(width), px(880.)));
            draw(cx);
        }
        width
    }

    /// Overflow moves whole groups and keeps the required order at all
    /// three baseline widths, in every theme.
    #[test]
    fn overflow_preserves_group_order_at_all_baseline_widths() {
        for theme in silvestris::ThemeId::ALL {
            let mut app = gpui::TestAppContext::single();
            app.update(|cx| cx.set_reduce_motion(true));
            app.update(|cx| {
                silvestris::test_support::initialize(
                    silvestris::ThemePreference::explicit(theme),
                    cx,
                )
            });
            let detached_slot = DetachedSlot::default();
            let (_view, cx) =
                app.add_window_view(|window, cx| overflow_fixture(window, cx, &detached_slot));

            for (width, height) in [(1280, 880), (1000, 880), (720, 560)] {
                cx.simulate_resize(size(px(width as f32), px(height as f32)));
                draw(cx);
                assert_width_contract(theme, cx, width as f32);
                let hidden = hidden_groups(cx);
                if width == 1280 {
                    assert!(
                        hidden.is_empty(),
                        "{theme:?} at 1280px: unexpected overflow of {hidden:?}"
                    );
                }
                if width == 720 {
                    assert!(
                        cx.debug_bounds("toolbar-overflow").is_some(),
                        "{theme:?} at 720px: overflow control missing"
                    );
                }
            }
        }
    }

    /// At 720 px the first hidden group's first entry is reachable through
    /// the overflow menu and reaches the same registry handler as its
    /// direct button.
    #[test]
    fn first_hidden_group_overflow_entry_dispatches_through_registry() {
        for theme in silvestris::ThemeId::ALL {
            let mut app = gpui::TestAppContext::single();
            app.update(|cx| cx.set_reduce_motion(true));
            app.update(|cx| {
                silvestris::test_support::initialize(
                    silvestris::ThemePreference::explicit(theme),
                    cx,
                )
            });
            let detached_slot = DetachedSlot::default();
            let (view, cx) =
                app.add_window_view(|window, cx| overflow_fixture(window, cx, &detached_slot));

            cx.simulate_resize(size(px(720.), px(560.)));
            draw(cx);
            let hidden = hidden_groups(cx);
            assert!(
                !hidden.is_empty(),
                "{theme:?} at 720px: overflow control without a hidden group"
            );
            let group = hidden[0];
            let slot = ToolbarSlot::ALL
                .iter()
                .find(|slot| slot.group() == group)
                .expect("hidden group has a declared first action");
            let checked_before = if group == ToolbarGroup::Panels {
                Some(toggle_checked(&view, cx, GlobalCommand::Sidebar))
            } else {
                None
            };
            let layout_before = cx
                .update(|_, cx| shared_commands::focused_screens(view.read(cx).workspace.read(cx)));

            open_overflow_at(cx, &format!("{theme:?} at 720px"));
            let submenu_index = hidden
                .iter()
                .position(|candidate| *candidate == group)
                .expect("hidden group in overflow");
            let submenu = overflow_submenu_center(
                cx,
                submenu_index,
                &format!("{theme:?} at 720px: {group:?} overflow submenu"),
            );
            cx.simulate_click(submenu, gpui::Modifiers::default());
            draw(cx);
            let entry = cx
                .debug_bounds("menu-item-1-0")
                .unwrap_or_else(|| panic!("{theme:?} at 720px: {} overflow entry", slot.label()));
            cx.simulate_click(entry.center(), gpui::Modifiers::default());
            draw(cx);
            match checked_before {
                Some(before) => assert_ne!(
                    toggle_checked(&view, cx, GlobalCommand::Sidebar),
                    before,
                    "{theme:?} at 720px: Sidebar overflow entry did not dispatch"
                ),
                None => {
                    ack_screens(&view, &detached_slot, cx);
                    let after = cx.update(|_, cx| {
                        shared_commands::focused_screens(view.read(cx).workspace.read(cx))
                    });
                    assert_eq!(
                        after,
                        layout_before.other(),
                        "{theme:?} at 720px: {} overflow entry did not dispatch",
                        slot.label()
                    );
                }
            }
        }
    }

    /// Keep shrinking until the Display group is hidden as well; the edge
    /// groups stay direct and the Screens descriptor stays enabled.
    #[test]
    fn shrinking_overflows_display_group_while_edge_groups_stay_direct() {
        for theme in silvestris::ThemeId::ALL {
            let mut app = gpui::TestAppContext::single();
            app.update(|cx| cx.set_reduce_motion(true));
            app.update(|cx| {
                silvestris::test_support::initialize(
                    silvestris::ThemePreference::explicit(theme),
                    cx,
                )
            });
            let detached_slot = DetachedSlot::default();
            let (view, cx) =
                app.add_window_view(|window, cx| overflow_fixture(window, cx, &detached_slot));

            cx.simulate_resize(size(px(720.), px(560.)));
            draw(cx);
            let width = shrink_until_screens_hidden(theme, cx);
            assert_width_contract(theme, cx, width);
            assert!(
                hidden_groups(cx).contains(&ToolbarGroup::Display),
                "{theme:?} at {width}px: Display group did not overflow"
            );

            let screens: CommandId = GlobalCommand::ScreensNext.id().into();
            cx.update(|_, cx| {
                let registry = view.read(cx).shared_commands.registry.clone();
                let descriptor = registry.read(cx).descriptors().get(&screens).cloned();
                assert!(
                    descriptor.is_some_and(|d| d.enabled),
                    "{theme:?} at {width}px: Screens descriptor missing or disabled"
                );
            });
        }
    }

    /// The Screens entry in the Display overflow submenu reaches the
    /// registry at the narrow width.
    #[test]
    fn screens_overflow_entry_dispatches_through_registry() {
        for theme in silvestris::ThemeId::ALL {
            let mut app = gpui::TestAppContext::single();
            app.update(|cx| cx.set_reduce_motion(true));
            app.update(|cx| {
                silvestris::test_support::initialize(
                    silvestris::ThemePreference::explicit(theme),
                    cx,
                )
            });
            let detached_slot = DetachedSlot::default();
            let (view, cx) =
                app.add_window_view(|window, cx| overflow_fixture(window, cx, &detached_slot));

            cx.simulate_resize(size(px(720.), px(560.)));
            draw(cx);
            let width = shrink_until_screens_hidden(theme, cx);
            let before = cx
                .update(|_, cx| shared_commands::focused_screens(view.read(cx).workspace.read(cx)));
            open_overflow_at(cx, &format!("{theme:?} at {width}px"));
            let hidden = hidden_groups(cx);
            let submenu_index = hidden
                .iter()
                .position(|group| *group == ToolbarGroup::Display)
                .expect("Display in overflow");
            let submenu = overflow_submenu_center(
                cx,
                submenu_index,
                &format!("{theme:?} at {width}px: Display overflow submenu"),
            );
            cx.simulate_click(submenu, gpui::Modifiers::default());
            draw(cx);
            let entry = cx
                .debug_bounds("menu-item-1-0")
                .unwrap_or_else(|| panic!("{theme:?} at {width}px: Screens overflow entry"));
            cx.simulate_click(entry.center(), gpui::Modifiers::default());
            draw(cx);
            ack_screens(&view, &detached_slot, cx);
            let after = cx
                .update(|_, cx| shared_commands::focused_screens(view.read(cx).workspace.read(cx)));
            assert_eq!(
                after,
                before.other(),
                "{theme:?} at {width}px: Screens overflow activation did not reach the registry"
            );
        }
    }
    /// The checked state of a toggle through the same registry the toolbar
    /// and its overflow menu dispatch.
    fn toggle_checked(
        view: &Entity<LotusWindow>,
        cx: &mut VisualTestContext,
        command: GlobalCommand,
    ) -> bool {
        let id: CommandId = command.id().into();
        cx.update(|_, cx| {
            view.read(cx)
                .shared_commands
                .registry
                .read(cx)
                .descriptors()
                .get(&id)
                .unwrap_or_else(|| panic!("missing {id} descriptor"))
                .checked
        })
    }

    /// At the minimum width no direct item may sit under the overflow control.
    #[test]
    fn toolbar_direct_items_do_not_overlap_overflow() {
        for theme in silvestris::ThemeId::ALL {
            let mut app = gpui::TestAppContext::single();
            app.update(|cx| cx.set_reduce_motion(true));
            app.update(|cx| {
                silvestris::test_support::initialize(
                    silvestris::ThemePreference::explicit(theme),
                    cx,
                )
            });
            let (_, cx) = app.add_window_view(test_preview);
            cx.simulate_resize(size(px(720.), px(560.)));
            draw(cx);
            let overflow = cx
                .debug_bounds("toolbar-overflow")
                .unwrap_or_else(|| panic!("{theme:?} at 720px: overflow control missing"));
            for control in ALL {
                if let Some(bounds) = cx.debug_bounds(control) {
                    assert!(
                        bounds.right() <= overflow.left(),
                        "{theme:?} at 720px: {control} {bounds:?} overlaps overflow {overflow:?}"
                    );
                }
            }
        }
    }

    /// A focused toolbar control owns the keyboard: reserved guest keys must
    /// not be delivered to the emulator input while it holds focus.
    #[test]
    fn focused_toolbar_control_does_not_deliver_guest_keys() {
        let mut app = gpui::TestAppContext::single();
        app.update(|cx| cx.set_reduce_motion(true));
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(test_preview);
        cx.simulate_resize(size(px(1280.), px(880.)));
        cx.update(|_, cx| seed_one_session(&view, cx));
        draw(cx);
        cx.update(|window, cx| focus_console(&view, window, cx, "a"));
        let press = |cx: &mut VisualTestContext| {
            cx.simulate_event(gpui::KeyDownEvent {
                keystroke: gpui::Keystroke::parse("z").expect("z keystroke"),
                is_held: false,
                prefer_character_input: false,
            });
            draw(cx);
        };

        // With a console focused, a game key reaches guest input (D4).
        press(cx);
        cx.update(|_, cx| assert!(view.read(cx).workspace.read(cx).input_is_held("z")));
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("z").expect("z keystroke"),
        });
        draw(cx);

        // Tab moves focus onto a toolbar control; the same key is then owned by
        // that control and must not become a guest key.
        cx.simulate_keystrokes("tab");
        draw(cx);
        press(cx);
        cx.update(|_, cx| {
            assert!(
                view.read(cx).workspace.read(cx).held_keys().is_empty(),
                "focused toolbar control delivered a reserved guest key"
            );
        });
    }

    /// The consumer-painted child, not the framework's outer slot, must follow
    /// the runtime UI scale. Covers both the Silvestris pictogram path and the
    /// Lotus-owned SVG path; a hardcoded 32 px child stays 32 at 150%.
    #[test]
    fn toolbar_artwork_child_follows_the_resolved_slot() {
        use silvestris::core::scale_preferences::{ScalePercent, ScalePreferences};

        for theme in [
            silvestris::ThemeId::AQUA_LIGHT,
            silvestris::ThemeId::AQUA_DARK,
        ] {
            let mut app = gpui::TestAppContext::single();
            app.update(|cx| cx.set_reduce_motion(true));
            app.update(|cx| {
                silvestris::test_support::initialize(
                    silvestris::ThemePreference::explicit(theme),
                    cx,
                )
            });
            let (_view, cx) = app.add_window_view(test_preview);
            cx.simulate_resize(size(px(1600.), px(880.)));
            draw(cx);
            for (selector, role) in [
                ("toolbar-art-child-play", "Silvestris Play"),
                ("toolbar-art-child-Screens", "Lotus Screens"),
            ] {
                let bounds = cx
                    .debug_bounds(selector)
                    .unwrap_or_else(|| panic!("{theme:?}: missing {role} child"));
                assert_eq!(bounds.size.width.as_f32(), 32.0, "{theme:?} {role}");
            }

            cx.update(|_, cx| {
                silvestris::scaling::set_preferences(
                    ScalePreferences::default()
                        .with_ui_percent(ScalePercent::try_from(150).expect("150%")),
                    cx,
                );
            });
            cx.simulate_resize(size(px(2400.), px(880.)));
            draw(cx);
            for (selector, role) in [
                ("toolbar-art-child-play", "Silvestris Play"),
                ("toolbar-art-child-Screens", "Lotus Screens"),
            ] {
                let bounds = cx
                    .debug_bounds(selector)
                    .unwrap_or_else(|| panic!("{theme:?}: missing scaled {role} child"));
                assert_eq!(bounds.size.width.as_f32(), 48.0, "{theme:?} {role}");
            }
        }
    }

    /// The physical Actions control opens exactly one menu from an inset
    /// click and from Enter/Space after keyboard focus; resizing while it is
    /// open re-anchors that one menu, and no toolbar keystroke reaches the
    /// guest input state.
    #[test]
    fn actions_menu_opens_once_from_clicks_and_keys_and_reanchors() {
        use gpui::Modifiers;

        let mut app = gpui::TestAppContext::single();
        app.update(|cx| cx.set_reduce_motion(true));
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(test_preview);
        cx.simulate_resize(size(px(1280.), px(880.)));
        draw(cx);

        let sidebar = cx.debug_bounds("shared-sidebar").expect("Sidebar toggle");
        let sidebar_id: CommandId = GlobalCommand::Sidebar.id().into();
        let before = cx.update(|_, cx| {
            view.read(cx)
                .shared_commands
                .registry
                .read(cx)
                .descriptors()
                .get(&sidebar_id)
                .unwrap()
                .checked
        });
        cx.simulate_click(
            gpui::point(sidebar.left() + px(1.5), sidebar.center().y),
            Modifiers::default(),
        );
        draw(cx);
        let after = cx.update(|_, cx| {
            view.read(cx)
                .shared_commands
                .registry
                .read(cx)
                .descriptors()
                .get(&sidebar_id)
                .unwrap()
                .checked
        });
        assert_ne!(before, after, "an inset click left the control hit box");

        // Walk the tab order until Enter opens a pop-down; Actions is the only
        // pictorial pop-down on the toolbar.
        let mut opened_by_keys = false;
        for _ in 0..ALL.len() {
            cx.simulate_keystrokes("tab");
            draw(cx);
            cx.simulate_keystrokes("enter");
            draw(cx);
            if cx.debug_bounds("menu-panel-0").is_some() {
                opened_by_keys = true;
                break;
            }
        }
        assert!(opened_by_keys, "Enter did not open the Actions menu");
        assert!(
            cx.debug_bounds("menu-panel-1").is_none(),
            "Enter opened a second menu"
        );
        cx.update(|_, cx| assert!(view.read(cx).workspace.read(cx).held_keys().is_empty()));

        let first = cx.debug_bounds("menu-panel-0").expect("first menu bounds");
        let actions = cx.debug_bounds("shared-actions").expect("Actions control");
        assert!(first.top() >= actions.bottom() - px(0.5));

        cx.simulate_resize(size(px(720.), px(560.)));
        draw(cx);
        assert!(
            cx.debug_bounds("shared-actions").is_some(),
            "the edge App group must stay direct at 720"
        );
        let moved = cx.debug_bounds("menu-panel-0").expect("reanchored menu");
        assert!(
            cx.debug_bounds("menu-panel-1").is_none(),
            "resize duplicated the open menu"
        );
        let actions = cx
            .debug_bounds("shared-actions")
            .expect("narrow Actions control");
        assert!(moved.top() >= actions.bottom() - px(0.5));
        assert!(
            (moved.origin.x - first.origin.x).abs() > px(0.5),
            "the open menu did not follow its control"
        );

        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(
            cx.debug_bounds("menu-panel-0").is_none(),
            "Escape left the menu open"
        );
        cx.simulate_keystrokes("space");
        draw(cx);
        assert!(
            cx.debug_bounds("menu-panel-0").is_some(),
            "Space did not reopen the Actions menu"
        );
        assert!(
            cx.debug_bounds("menu-panel-1").is_none(),
            "Space opened a second menu"
        );
        cx.update(|_, cx| assert!(view.read(cx).workspace.read(cx).held_keys().is_empty()));
        cx.simulate_keystrokes("escape");
    }
}
