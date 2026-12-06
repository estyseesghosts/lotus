use std::sync::Arc;

use gpui::{px, Modifiers, TestAppContext, VisualTestContext};
use lotus_session::supervisor::{SessionInfo, SessionKind, SessionSummary};
use lotus_session::telemetry::Telemetry;
use lotus_session::SessionState;
use silvestris::command::Invocation;
use silvestris::core::command::{CommandId, MenuEntry};

use super::super::{LotusWindow, Panel};
use super::{GlobalCommand, SessionCommand};
use crate::desktop_controller::McpMode;

fn session(id: &str, epoch: u64) -> SessionSummary {
    let mut telemetry = Telemetry::new();
    telemetry.state = SessionState::Paused;
    telemetry.epoch = epoch;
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
fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// Commands target the focused console of a committed workspace.
fn focus_single(view: &mut LotusWindow, id: &str) {
    use lotus_session::workspace::{Operation, Workspace};
    let mut workspace = Workspace::default();
    workspace
        .apply(&Operation::Single { session: id.into() }, None, |_| true)
        .expect("single");
    view.workspace = workspace.snapshot();
}

#[test]
fn actions_menu_shares_toolbar_commands_and_drops_a_replaced_target() {
    for theme in silvestris::ThemeId::ALL {
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(silvestris::ThemePreference::explicit(theme), cx)
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = LotusWindow::test_preview(window, cx);
            view.sessions = Arc::new(vec![session("a", 1)]);
            view.selection.select("a");
            focus_single(&mut view, "a");
            view.control = true;
            view
        });
        cx.simulate_resize(gpui::size(px(1280.), px(880.)));
        draw(cx);
        let (registry, stale) = cx.update(|_, cx| {
            let view = view.read(cx);
            (
                view.shared_commands.registry.clone(),
                view.session_command_id(SessionCommand::Run),
            )
        });
        // The toolbar Run button and the menu row read one descriptor.
        cx.update(|_, cx| {
            let run = registry
                .read(cx)
                .descriptors()
                .get(&stale)
                .cloned()
                .unwrap();
            assert!(run.enabled && run.label == "Run", "{theme:?}");
        });
        let actions = cx.debug_bounds("shared-actions").unwrap();
        cx.simulate_click(actions.center(), Modifiers::default());
        draw(cx);
        assert!(
            cx.debug_bounds("menu-panel-0").is_some(),
            "{theme:?}: Actions pop-down must open"
        );

        // A guest reset (new epoch) replaces the target the menu was opened for.
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.sessions = Arc::new(vec![session("a", 2)]);
                cx.notify();
            })
        });
        draw(cx);
        assert!(
            cx.debug_bounds("menu-panel-0").is_none(),
            "{theme:?}: a replaced target must close the Actions pop-down"
        );
        cx.update(|window, cx| {
            assert_eq!(
                silvestris::command::dispatch(&registry, None, &stale, window, cx),
                Invocation::Missing
            );
            let fresh = view.read(cx).session_command_id(SessionCommand::Run);
            assert_ne!(fresh, stale);
            assert!(registry.read(cx).descriptors().get(&fresh).unwrap().enabled);
        });
    }
}

#[test]
fn destructive_commands_use_a_keyboard_modal_sheet() {
    let mut app = TestAppContext::single();
    app.update(|cx| {
        silvestris::test_support::initialize(silvestris::ThemePreference::default(), cx)
    });
    let (view, cx) = app.add_window_view(|window, cx| {
        let mut view = LotusWindow::test_preview(window, cx);
        view.sessions = Arc::new(vec![session("a", 1)]);
        view.selection.select("a");
        focus_single(&mut view, "a");
        view.control = true;
        view
    });
    draw(cx);
    let before = cx.update(|window, cx| {
        let before = window.focused(cx);
        let state = view.read(cx);
        let reset = state.session_command_id(SessionCommand::Reset);
        let registry = state.shared_commands.registry.clone();
        assert_eq!(
            silvestris::command::dispatch(&registry, None, &reset, window, cx),
            Invocation::Dispatched
        );
        before
    });
    draw(cx);
    assert!(cx.debug_bounds("sheet-cancel").is_some());
    cx.simulate_keystrokes("tab z ctrl-i");
    draw(cx);
    cx.update(|_, cx| {
        let state = view.read(cx);
        assert!(state.modals.confirmation.is_some());
        assert!(state.input.held_keys().is_empty());
        assert!(!state.preferences.read(cx).values().inspector_open);
    });
    cx.simulate_keystrokes("escape");
    draw(cx);
    cx.update(|window, cx| {
        assert!(view.read(cx).modals.confirmation.is_none());
        assert_eq!(window.focused(cx), before);
    });
}

/// The new direct Stop and Debugger buttons use the existing registry
/// commands: Stop opens the same keyboard-modal confirmation, and
/// Debugger opens the existing Debugger Commands panel through
/// `show_panel`. Run and Pause share one command id and one label source.
#[test]
fn toolbar_stop_and_debugger_route_through_existing_commands() {
    let mut app = TestAppContext::single();
    app.update(|cx| {
        silvestris::test_support::initialize(silvestris::ThemePreference::default(), cx)
    });
    let (view, cx) = app.add_window_view(|window, cx| {
        let mut view = LotusWindow::test_preview(window, cx);
        view.sessions = Arc::new(vec![session("a", 1)]);
        view.selection.select("a");
        view.selection.publish_inspected("a");
        focus_single(&mut view, "a");
        view.control = true;
        view
    });
    cx.simulate_resize(gpui::size(px(1280.), px(880.)));
    draw(cx);

    let (registry, stop, debugger, run) = cx.update(|_, cx| {
        let state = view.read(cx);
        (
            state.shared_commands.registry.clone(),
            state.session_command_id(SessionCommand::Stop),
            GlobalCommand::DebuggerCommands.id().into(),
            state.session_command_id(SessionCommand::Run),
        )
    });
    cx.update(|_, cx| {
        let descriptors = registry.read(cx);
        for id in [&stop, &debugger, &run] {
            assert!(
                descriptors.descriptors().get(id).is_some_and(|d| d.enabled),
                "toolbar command {id} is not enabled"
            );
        }
    });

    let debugger_button = cx.debug_bounds("shared-debugger").expect("Debugger button");
    cx.simulate_click(debugger_button.center(), Modifiers::default());
    draw(cx);
    cx.update(|_, cx| {
        assert_eq!(
            view.read(cx).inspection_panel,
            Panel::Commands,
            "Debugger did not open the existing Commands panel"
        );
    });

    let stop_button = cx.debug_bounds("shared-stop").expect("Stop button");
    cx.simulate_click(stop_button.center(), Modifiers::default());
    draw(cx);
    cx.update(|_, cx| assert!(view.read(cx).has_confirmation()));
    assert!(cx.debug_bounds("sheet-cancel").is_some());
    cx.simulate_keystrokes("escape");
    draw(cx);
    cx.update(|_, cx| assert!(!view.read(cx).has_confirmation()));

    // Pause changes the descriptor label without changing the command id.
    cx.update(|_, cx| {
        let mut playing = session("a", 1);
        playing.telemetry.playing = true;
        view.update(cx, |view, cx| {
            view.sessions = Arc::new(vec![playing]);
            cx.notify();
        });
    });
    draw(cx);
    cx.update(|_, cx| {
        let state = view.read(cx);
        assert_eq!(state.session_command_id(SessionCommand::Run), run);
        assert_eq!(
            registry.read(cx).descriptors().get(&run).unwrap().label,
            "Pause"
        );
    });
}

#[test]
fn load_opens_the_shared_menu_with_target_scoped_assets() {
    let mut app = TestAppContext::single();
    app.update(|cx| {
        silvestris::test_support::initialize(
            silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
            cx,
        )
    });
    let (view, cx) = app.add_window_view(|window, cx| {
        let mut view = LotusWindow::test_preview(window, cx);
        view.sessions = Arc::new(vec![session("a", 1)]);
        view.selection.select("a");
        focus_single(&mut view, "a");
        view.control = true;
        view.assets = Arc::new(vec!["one.3ds".into(), "two.3ds".into()]);
        view
    });
    cx.simulate_resize(gpui::size(px(1280.), px(880.)));
    draw(cx);
    let (registry, menu, load) = cx.update(|_, cx| {
        let view = view.read(cx);
        (
            view.shared_commands.registry.clone(),
            view.shared_commands.menu.clone(),
            view.session_command_id(SessionCommand::Load),
        )
    });
    cx.update(|window, cx| {
        assert_eq!(
            silvestris::command::dispatch(&registry, None, &load, window, cx),
            Invocation::Dispatched
        );
    });
    draw(cx);
    let assets = cx.update(|_, cx| {
        assert!(menu.read(cx).is_open());
        view.read(cx).shared_commands.popup_ids.clone()
    });
    assert_eq!(assets.len(), 2);
    cx.update(|_, cx| {
        let d = registry
            .read(cx)
            .descriptors()
            .get(&assets[0])
            .cloned()
            .unwrap();
        assert!(d.enabled);
    });
    // A reset replaces the target; its asset commands disappear with it.
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.sessions = Arc::new(vec![session("a", 2)]);
            cx.notify();
        })
    });
    draw(cx);
    cx.update(|window, cx| {
        assert!(!menu.read(cx).is_open());
        assert_eq!(
            silvestris::command::dispatch(&registry, None, &assets[0], window, cx),
            Invocation::Missing
        );
    });
}

/// View entries and the suggested chords share the application registry,
/// the chord's framework change is persisted through the completion path,
/// and the boundary directions disable.
#[test]
fn view_menu_and_chords_share_the_application_scale_commands() {
    use silvestris::core::scale_preferences::{ScalePercent, ScalePreferences};

    let mut app = TestAppContext::single();
    app.update(|cx| cx.set_reduce_motion(true));
    app.update(|cx| {
        silvestris::test_support::initialize(
            silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
            cx,
        )
    });
    let (view, cx) = app.add_window_view(LotusWindow::test_preview);
    cx.simulate_resize(gpui::size(px(1280.), px(880.)));
    draw(cx);

    let menus = cx.update(|_, cx| view.read(cx).command_menus());
    let view_menu = menus
        .iter()
        .find(|menu| menu.label == "View")
        .expect("View menu");
    for id in silvestris::scale_commands::ALL {
        assert!(
            view_menu.entries.iter().any(|entry| {
                matches!(entry, MenuEntry::Command(command) if command.as_str() == id)
            }),
            "View is missing {id}"
        );
    }
    let registry = cx
        .update(|_, cx| silvestris::command::application_registry(cx))
        .expect("application registry");
    let increase = CommandId::new(silvestris::scale_commands::UI_INCREASE);
    assert!(cx.update(|_, cx| registry.read(cx).descriptors().get(&increase).is_some()));

    cx.simulate_keystrokes("ctrl-=");
    draw(cx);
    cx.update(|_, cx| {
        assert_eq!(
            silvestris::scaling::preferences(cx).ui_percent(),
            ScalePercent::try_from(110).unwrap()
        );
        assert_eq!(
            view.read(cx).preferences.read(cx).ui().scale.ui_percent(),
            ScalePercent::try_from(110).unwrap(),
            "the registry completion path persists the chord"
        );
    });

    cx.update(|_, cx| {
        silvestris::scaling::set_preferences(
            ScalePreferences::default().with_ui_percent(ScalePercent::MAX),
            cx,
        );
        // Settings refreshes descriptors itself; an external runtime
        // change does the same here.
        silvestris::scale_commands::refresh(&registry, cx);
    });
    draw(cx);
    cx.update(|_, cx| {
        let registry = view.read(cx).shared_commands.registry.read(cx);
        assert!(!registry.descriptors().get(&increase).unwrap().enabled);
        let decrease = CommandId::new(silvestris::scale_commands::UI_DECREASE);
        assert!(registry.descriptors().get(&decrease).unwrap().enabled);
    });

    cx.update(|_, cx| {
        silvestris::scaling::set_preferences(
            ScalePreferences::default().with_ui_percent(ScalePercent::MIN),
            cx,
        );
        silvestris::scale_commands::refresh(&registry, cx);
    });
    draw(cx);
    cx.update(|_, cx| {
        let registry = view.read(cx).shared_commands.registry.read(cx);
        assert!(registry.descriptors().get(&increase).unwrap().enabled);
        let decrease = CommandId::new(silvestris::scale_commands::UI_DECREASE);
        assert!(!registry.descriptors().get(&decrease).unwrap().enabled);
    });

    let font_increase = CommandId::new(silvestris::scale_commands::FONT_INCREASE);
    let font_decrease = CommandId::new(silvestris::scale_commands::FONT_DECREASE);
    cx.update(|_, cx| {
        silvestris::scaling::set_preferences(
            ScalePreferences::default().with_font_percent(ScalePercent::MAX),
            cx,
        );
        silvestris::scale_commands::refresh(&registry, cx);
    });
    draw(cx);
    cx.update(|_, cx| {
        let registry = view.read(cx).shared_commands.registry.read(cx);
        assert!(!registry.descriptors().get(&font_increase).unwrap().enabled);
        assert!(registry.descriptors().get(&font_decrease).unwrap().enabled);
    });
    cx.update(|_, cx| {
        silvestris::scaling::set_preferences(
            ScalePreferences::default().with_font_percent(ScalePercent::MIN),
            cx,
        );
        silvestris::scale_commands::refresh(&registry, cx);
    });
    draw(cx);
    cx.update(|_, cx| {
        let registry = view.read(cx).shared_commands.registry.read(cx);
        assert!(registry.descriptors().get(&font_increase).unwrap().enabled);
        assert!(!registry.descriptors().get(&font_decrease).unwrap().enabled);
    });

    // View's Reset All returns both axes to the baseline and persists the
    // same value through the registry completion path.
    cx.update(|window, cx| {
        let reset = CommandId::new(silvestris::scale_commands::RESET_ALL);
        assert_eq!(
            silvestris::command::dispatch(&registry, None, &reset, window, cx),
            Invocation::Dispatched
        );
    });
    draw(cx);
    cx.update(|_, cx| {
        assert_eq!(
            silvestris::scaling::preferences(cx),
            ScalePreferences::default()
        );
        assert_eq!(
            view.read(cx).preferences.read(cx).ui().scale,
            ScalePreferences::default(),
            "View Reset All persisted the baseline"
        );
    });
}

/// A scale edit in the focused window re-renders an already-open inactive
/// window at the new size; the inactive window does not write its own copy.
#[test]
fn an_open_inactive_window_follows_a_scale_change_without_writing() {
    use silvestris::core::scale_preferences::ScalePercent;

    let mut app = TestAppContext::single();
    app.update(|cx| cx.set_reduce_motion(true));
    app.update(|cx| {
        silvestris::test_support::initialize(
            silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
            cx,
        )
    });
    let (first, first_ctx) = app.add_window_view(LotusWindow::test_preview);
    first_ctx.simulate_resize(gpui::size(px(1280.), px(880.)));
    draw(first_ctx);
    let first_handle = first_ctx.update(|window, _| window.window_handle());
    // The second window reuses the installed preferences entity.
    let (second, second_cx) =
        app.add_window_view(|window, cx| LotusWindow::new(None, McpMode::Off, window, cx));
    second_cx.simulate_resize(gpui::size(px(1280.), px(880.)));
    draw(second_cx);
    let before = second_cx
        .debug_bounds("silvestris-toolbar-band")
        .expect("inactive toolbar band")
        .size
        .height;

    let mut first_cx = VisualTestContext::from_window(first_handle, &second_cx.cx);
    first_cx.simulate_keystrokes("ctrl-=");
    draw(&mut first_cx);
    draw(second_cx);
    let after = second_cx
        .debug_bounds("silvestris-toolbar-band")
        .expect("reprised inactive toolbar band")
        .size
        .height;
    assert!(
        after >= before,
        "the inactive window did not adopt the enlarged scale"
    );
    first_cx.update(|_, cx| {
        assert_eq!(
            silvestris::scaling::preferences(cx).ui_percent(),
            ScalePercent::try_from(110).unwrap()
        );
        assert_eq!(
            first.read(cx).preferences.read(cx).ui().scale.ui_percent(),
            ScalePercent::try_from(110).unwrap()
        );
        assert_eq!(
            first.read(cx).preferences,
            second.read(cx).preferences,
            "both windows own the same preferences entity"
        );
    });
}

/// A modal names one session at the time it opens. Moving the sidebar
/// selection never retargets it, and a guest reset replaces the session
/// identity it captured, so accepting afterwards cannot act on the new guest.
#[test]
fn a_confirmation_keeps_its_target_when_selection_moves_and_drops_a_replaced_epoch() {
    let mut app = TestAppContext::single();
    app.update(|cx| {
        silvestris::test_support::initialize(silvestris::ThemePreference::default(), cx)
    });
    let (view, cx) = app.add_window_view(|window, cx| {
        let mut view = LotusWindow::test_preview(window, cx);
        view.sessions = Arc::new(vec![session("a", 1), session("b", 1)]);
        view.selection.select("a");
        focus_single(&mut view, "a");
        view.control = true;
        view
    });
    draw(cx);
    cx.update(|window, cx| {
        let state = view.read(cx);
        let reset = state.session_command_id(SessionCommand::Reset);
        let registry = state.shared_commands.registry.clone();
        assert_eq!(
            silvestris::command::dispatch(&registry, None, &reset, window, cx),
            Invocation::Dispatched
        );
    });
    draw(cx);
    cx.update(|_, cx| {
        let state = view.read(cx);
        let pending = state.modals.confirmation.as_ref().expect("pending");
        assert_eq!(pending.target.id, "a");
        assert_eq!(pending.target.epoch, 1);
        view.update(cx, |view, cx| {
            view.selection.select("b");
            cx.notify();
        });
    });
    draw(cx);
    cx.update(|_, cx| {
        let state = view.read(cx);
        assert_eq!(state.selection.selected(), "b");
        assert_eq!(
            state.modals.confirmation.as_ref().unwrap().target.id,
            "a",
            "moving the selection retargeted the confirmation"
        );
    });

    // The reset creates a new guest epoch. The sheet still resolves, but the
    // captured target no longer matches and accepting dispatches nothing.
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.sessions = Arc::new(vec![session("a", 2), session("b", 1)]);
            cx.notify();
        });
    });
    draw(cx);
    cx.update(|_, cx| {
        let state = view.read(cx);
        let pending = state.modals.confirmation.as_ref().expect("still pending");
        assert!(pending.target.resolve(&state.sessions).is_none());
    });
    let accept = cx.debug_bounds("sheet-accept").expect("accept button");
    cx.simulate_click(accept.center(), Modifiers::default());
    draw(cx);
    cx.update(|_, cx| assert!(!view.read(cx).has_confirmation()));
}

/// The inspector opens from the toolbar button and from the Ctrl-I chord; both
/// surfaces toggle the same persisted pane state exactly once.
#[test]
fn the_inspector_opens_from_the_toolbar_and_the_keyboard() {
    let mut app = TestAppContext::single();
    app.update(|cx| {
        silvestris::test_support::initialize(silvestris::ThemePreference::default(), cx)
    });
    let (view, cx) = app.add_window_view(|window, cx| {
        let mut view = LotusWindow::test_preview(window, cx);
        view.sessions = Arc::new(vec![session("a", 1)]);
        view.selection.select("a");
        focus_single(&mut view, "a");
        view.control = true;
        view
    });
    cx.simulate_resize(gpui::size(px(1280.), px(880.)));
    draw(cx);
    let open = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| view.read(cx).preferences.read(cx).values().inspector_open)
    };
    let before = open(cx);

    let button = cx
        .debug_bounds("shared-inspector")
        .expect("Inspector button");
    cx.simulate_click(button.center(), Modifiers::default());
    draw(cx);
    assert_ne!(open(cx), before, "the toolbar did not toggle the inspector");

    cx.simulate_keystrokes("ctrl-i");
    draw(cx);
    assert_eq!(open(cx), before, "the chord did not toggle it back");
}
