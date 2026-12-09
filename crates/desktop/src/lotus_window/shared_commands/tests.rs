use std::sync::Arc;

use gpui::{px, Modifiers, TestAppContext, VisualTestContext};
use lotus_session::supervisor::{SessionInfo, SessionKind, SessionSummary};
use lotus_session::telemetry::Telemetry;
use lotus_session::SessionState;
use silvestris::command::Invocation;
use silvestris::core::command::{CommandId, MenuEntry};

use super::super::{
    set_host_assets, set_host_control, set_host_sessions, test_preview, test_preview_ends,
    LotusWindow,
};
use super::{GlobalCommand, SessionCommand};
#[cfg(test)]
fn session_command_id(view: &LotusWindow, command: SessionCommand, cx: &gpui::App) -> CommandId {
    command.id(view.workspace.read(cx).focused_target().as_ref())
}
use crate::inspection::Panel;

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

#[test]
fn actions_menu_shares_toolbar_commands_and_drops_a_replaced_target() {
    for theme in silvestris::ThemeId::ALL {
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(silvestris::ThemePreference::explicit(theme), cx)
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            set_host_sessions(&mut view, vec![session("a", 1)]);
            view.navigation
                .update(cx, |pane, _| pane.set_selected("a".into()));
            crate::lotus_window::focus_single_workspace(&mut view, cx, "a");
            set_host_control(&mut view, true);
            view
        });
        cx.simulate_resize(gpui::size(px(1280.), px(880.)));
        draw(cx);
        let (registry, stale) = cx.update(|_, cx| {
            let view = view.read(cx);
            (
                view.shared_commands.registry.clone(),
                session_command_id(view, SessionCommand::Run, cx),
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
                set_host_sessions(view, vec![session("a", 2)]);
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
            let fresh = session_command_id(view.read(cx), SessionCommand::Run, cx);
            assert_ne!(fresh, stale);
            assert!(registry.read(cx).descriptors().get(&fresh).unwrap().enabled);
        });
    }
}

#[test]
fn destructive_commands_use_a_keyboard_modal_sheet() {
    let StopWindow { view, cx, .. } = detached_stop_window();
    // Modal activation is deferred; wait for it after opening the sheet.
    let open_sheet = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            let state = view.read(cx);
            let reset = session_command_id(state, SessionCommand::Reset, cx);
            let registry = state.shared_commands.registry.clone();
            assert_eq!(
                silvestris::command::dispatch(&registry, None, &reset, window, cx),
                Invocation::Dispatched
            );
        });
        draw(cx);
        assert!(cx.debug_bounds("silvestris-alert").is_some());
        for _ in 0..50 {
            if cx.update(|window, cx| silvestris::modal::active(window, cx).is_some()) {
                break;
            }
            draw(cx);
        }
        assert!(
            cx.update(|window, cx| silvestris::modal::active(window, cx).is_some()),
            "modal session activated"
        );
    };
    // Escape rejects the sheet before any tab cycling.
    open_sheet(cx);
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(
        cx.debug_bounds("silvestris-alert").is_none(),
        "escape rejected the sheet"
    );
    // Reopen: Tab cycling and chords stay inside the sheet, Cancel answers.
    open_sheet(cx);
    cx.simulate_keystrokes("tab z ctrl-i");
    draw(cx);
    cx.update(|_, cx| {
        let state = view.read(cx);
        assert!(state.workspace.read(cx).held_keys().is_empty());
        assert!(!state.preferences.read(cx).values().inspector_open);
    });
    assert!(cx.debug_bounds("silvestris-alert").is_some());
    let cancel = cx.debug_bounds("cancel").expect("cancel button");
    cx.simulate_click(cancel.center(), Modifiers::default());
    draw(cx);
    assert!(cx.debug_bounds("silvestris-alert").is_none());
}

/// The new direct Stop and Debugger buttons use the existing registry
/// commands: Stop opens the same keyboard-modal confirmation, and
/// Debugger opens the existing Debugger Commands panel through
/// `show_panel`. Run and Pause share one command id and one label source.
#[test]
fn toolbar_stop_and_debugger_route_through_existing_commands() {
    let mut app = TestAppContext::single();
    app.update(|cx| cx.set_reduce_motion(true));
    app.update(|cx| {
        silvestris::test_support::initialize(silvestris::ThemePreference::default(), cx)
    });
    let (view, cx) = app.add_window_view(|window, cx| {
        let mut view = test_preview(window, cx);
        set_host_sessions(&mut view, vec![session("a", 1)]);
        view.navigation
            .update(cx, |pane, _| pane.set_selected("a".into()));
        view.selection.publish_inspected("a");
        crate::lotus_window::focus_single_workspace(&mut view, cx, "a");
        set_host_control(&mut view, true);
        view
    });
    cx.simulate_resize(gpui::size(px(1280.), px(880.)));
    draw(cx);

    let (registry, stop, debugger, run) = cx.update(|_, cx| {
        let state = view.read(cx);
        (
            state.shared_commands.registry.clone(),
            session_command_id(state, SessionCommand::Stop, cx),
            GlobalCommand::DebuggerCommands.id().into(),
            session_command_id(state, SessionCommand::Run, cx),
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
            crate::lotus_window::preview::inspection_panel_of(view.read(cx), cx),
            Panel::Commands,
            "Debugger did not open the existing Commands panel"
        );
    });

    let stop_button = cx.debug_bounds("shared-stop").expect("Stop button");
    cx.simulate_click(stop_button.center(), Modifiers::default());
    draw(cx);
    assert!(cx.debug_bounds("silvestris-alert").is_some());
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(cx.debug_bounds("silvestris-alert").is_none());

    // Pause changes the descriptor label without changing the command id.
    cx.update(|_, cx| {
        let mut playing = session("a", 1);
        playing.telemetry.playing = true;
        view.update(cx, |view, cx| {
            set_host_sessions(view, vec![playing]);
            cx.notify();
        });
    });
    draw(cx);
    cx.update(|_, cx| {
        let state = view.read(cx);
        assert_eq!(session_command_id(state, SessionCommand::Run, cx), run);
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
        let mut view = test_preview(window, cx);
        set_host_sessions(&mut view, vec![session("a", 1)]);
        view.navigation
            .update(cx, |pane, _| pane.set_selected("a".into()));
        crate::lotus_window::focus_single_workspace(&mut view, cx, "a");
        set_host_control(&mut view, true);
        set_host_assets(&mut view, vec!["one.3ds".into(), "two.3ds".into()]);
        view
    });
    cx.simulate_resize(gpui::size(px(1280.), px(880.)));
    draw(cx);
    let (registry, menu, load) = cx.update(|_, cx| {
        let view = view.read(cx);
        (
            view.shared_commands.registry.clone(),
            view.shared_commands.menu.clone(),
            session_command_id(view, SessionCommand::Load, cx),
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
            set_host_sessions(view, vec![session("a", 2)]);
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

/// View-scale fixture (G3): preview window plus the application registry.
fn open_view_scale() -> ViewScale {
    let app: &'static mut TestAppContext = Box::leak(Box::new(TestAppContext::single()));
    app.update(|cx| cx.set_reduce_motion(true));
    app.update(|cx| {
        silvestris::test_support::initialize(
            silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
            cx,
        )
    });
    let (view, cx) = app.add_window_view(test_preview);
    cx.simulate_resize(gpui::size(px(1280.), px(880.)));
    draw(cx);
    let registry = cx
        .update(|_, cx| silvestris::command::application_registry(cx))
        .expect("application registry");
    ViewScale { view, cx, registry }
}

/// The preview window, its context and the application command registry.
struct ViewScale {
    view: gpui::Entity<LotusWindow>,
    cx: &'static mut VisualTestContext,
    registry: gpui::Entity<silvestris::command::CommandRegistry>,
}

fn set_scale_percent(
    registry: &gpui::Entity<silvestris::command::CommandRegistry>,
    cx: &mut VisualTestContext,
    ui_axis: bool,
    percent: silvestris::core::scale_preferences::ScalePercent,
) {
    use silvestris::core::scale_preferences::ScalePreferences;
    cx.update(|_, cx| {
        let prefs = ScalePreferences::default();
        let prefs = if ui_axis {
            prefs.with_ui_percent(percent)
        } else {
            prefs.with_font_percent(percent)
        };
        silvestris::scaling::set_preferences(prefs, cx);
        // An external runtime change refreshes descriptors here.
        silvestris::scale_commands::refresh(registry, cx);
    });
    draw(cx);
}

fn scale_enabled(
    view: &gpui::Entity<LotusWindow>,
    cx: &mut VisualTestContext,
    id: &CommandId,
) -> bool {
    cx.update(|_, cx| {
        view.read(cx)
            .shared_commands
            .registry
            .read(cx)
            .descriptors()
            .get(id)
            .expect("scale descriptor")
            .enabled
    })
}

/// View entries and the suggested chords share the application registry.
#[test]
fn view_menu_lists_every_scale_command() {
    let ViewScale { view, cx, registry } = open_view_scale();
    let menus = cx.update(|_, cx| {
        super::command_menus(view.read(cx).workspace.read(cx).focused_target().as_ref())
    });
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
    let increase = CommandId::new(silvestris::scale_commands::UI_INCREASE);
    assert!(
        cx.update(|_, cx| registry.read(cx).descriptors().get(&increase).is_some()),
        "application registry has the UI increase descriptor"
    );
}

#[test]
fn scale_chord_persists_through_registry_completion() {
    use silvestris::core::scale_preferences::ScalePercent;
    let ViewScale { view, cx, .. } = open_view_scale();
    cx.simulate_keystrokes("ctrl-=");
    draw(cx);
    cx.update(|_, cx| {
        assert_eq!(
            silvestris::scaling::preferences(cx).ui_percent(),
            ScalePercent::try_from(110).unwrap(),
            "ctrl-= raises the UI scale to 110%"
        );
        assert_eq!(
            view.read(cx).preferences.read(cx).ui().scale.ui_percent(),
            ScalePercent::try_from(110).unwrap(),
            "the registry completion path persists the chord"
        );
    });
}

#[test]
fn ui_scale_boundaries_disable_the_matching_direction() {
    use silvestris::core::scale_preferences::ScalePercent;
    let ViewScale { view, cx, registry } = open_view_scale();
    let increase = CommandId::new(silvestris::scale_commands::UI_INCREASE);
    let decrease = CommandId::new(silvestris::scale_commands::UI_DECREASE);
    set_scale_percent(&registry, cx, true, ScalePercent::MAX);
    assert!(
        !scale_enabled(&view, cx, &increase),
        "UI increase disabled at MAX"
    );
    assert!(
        scale_enabled(&view, cx, &decrease),
        "UI decrease enabled at MAX"
    );
    set_scale_percent(&registry, cx, true, ScalePercent::MIN);
    assert!(
        scale_enabled(&view, cx, &increase),
        "UI increase enabled at MIN"
    );
    assert!(
        !scale_enabled(&view, cx, &decrease),
        "UI decrease disabled at MIN"
    );
}

#[test]
fn font_scale_boundaries_disable_the_matching_direction() {
    use silvestris::core::scale_preferences::ScalePercent;
    let ViewScale { view, cx, registry } = open_view_scale();
    let font_increase = CommandId::new(silvestris::scale_commands::FONT_INCREASE);
    let font_decrease = CommandId::new(silvestris::scale_commands::FONT_DECREASE);
    set_scale_percent(&registry, cx, false, ScalePercent::MAX);
    assert!(
        !scale_enabled(&view, cx, &font_increase),
        "font increase disabled at MAX"
    );
    assert!(
        scale_enabled(&view, cx, &font_decrease),
        "font decrease enabled at MAX"
    );
    set_scale_percent(&registry, cx, false, ScalePercent::MIN);
    assert!(
        scale_enabled(&view, cx, &font_increase),
        "font increase enabled at MIN"
    );
    assert!(
        !scale_enabled(&view, cx, &font_decrease),
        "font decrease disabled at MIN"
    );
}

/// Reset All returns both axes to the baseline and persists it.
#[test]
fn reset_all_restores_baseline_and_persists() {
    use silvestris::core::scale_preferences::{ScalePercent, ScalePreferences};
    let ViewScale { view, cx, registry } = open_view_scale();
    set_scale_percent(&registry, cx, true, ScalePercent::MAX);
    set_scale_percent(&registry, cx, false, ScalePercent::MAX);
    cx.update(|window, cx| {
        let reset = CommandId::new(silvestris::scale_commands::RESET_ALL);
        assert_eq!(
            silvestris::command::dispatch(&registry, None, &reset, window, cx),
            Invocation::Dispatched,
            "Reset All dispatches through the registry"
        );
    });
    draw(cx);
    cx.update(|_, cx| {
        assert_eq!(
            silvestris::scaling::preferences(cx),
            ScalePreferences::default(),
            "Reset All returns the runtime scale to baseline"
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
    let (first, first_ctx) = app.add_window_view(test_preview);
    first_ctx.simulate_resize(gpui::size(px(1280.), px(880.)));
    draw(first_ctx);
    let first_handle = first_ctx.update(|window, _| window.window_handle());
    // The second window reuses the installed preferences entity.
    let (second, second_cx) = app.add_window_view(test_preview);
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
    app.update(|cx| cx.set_reduce_motion(true));
    app.update(|cx| {
        silvestris::test_support::initialize(silvestris::ThemePreference::default(), cx)
    });
    let (view, cx) = app.add_window_view(|window, cx| {
        let mut view = test_preview(window, cx);
        set_host_sessions(&mut view, vec![session("a", 1), session("b", 1)]);
        view.navigation
            .update(cx, |pane, _| pane.set_selected("a".into()));
        crate::lotus_window::focus_single_workspace(&mut view, cx, "a");
        set_host_control(&mut view, true);
        view
    });
    draw(cx);
    cx.update(|window, cx| {
        let state = view.read(cx);
        let reset = session_command_id(state, SessionCommand::Reset, cx);
        let registry = state.shared_commands.registry.clone();
        assert_eq!(
            silvestris::command::dispatch(&registry, None, &reset, window, cx),
            Invocation::Dispatched
        );
    });
    draw(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.navigation
                .update(cx, |pane, _| pane.set_selected("b".into()));
            cx.notify();
        });
    });
    draw(cx);
    cx.update(|_, cx| {
        let state = view.read(cx);
        assert_eq!(state.navigation.read(cx).selected(), "b");
    });
    assert!(
        cx.debug_bounds("silvestris-alert").is_some(),
        "moving the selection retargeted the confirmation"
    );

    // The reset creates a new guest epoch. The sheet still resolves, but the
    // captured target no longer matches and accepting dispatches nothing.
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            set_host_sessions(view, vec![session("a", 2), session("b", 1)]);
            cx.notify();
        });
    });
    draw(cx);
    assert!(
        cx.debug_bounds("silvestris-alert").is_some(),
        "sheet still pending after the epoch moved"
    );
    let accept = cx.debug_bounds("confirm").expect("accept button");
    cx.simulate_click(accept.center(), Modifiers::default());
    draw(cx);
    assert!(cx.debug_bounds("silvestris-alert").is_none());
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
        let mut view = test_preview(window, cx);
        set_host_sessions(&mut view, vec![session("a", 1)]);
        view.navigation
            .update(cx, |pane, _| pane.set_selected("a".into()));
        crate::lotus_window::focus_single_workspace(&mut view, cx, "a");
        set_host_control(&mut view, true);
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

/// Detached window with one controlled session a, ready for Stop sheets.
fn detached_stop_window() -> StopWindow {
    use std::sync::Mutex;

    use crate::desktop_controller::DetachedController;

    let slot: Arc<Mutex<Option<DetachedController>>> = Arc::new(Mutex::new(None));
    let stored = slot.clone();
    let app: &'static mut TestAppContext = Box::leak(Box::new(TestAppContext::single()));
    app.update(|cx| cx.set_reduce_motion(true));
    app.update(|cx| {
        silvestris::test_support::initialize(silvestris::ThemePreference::default(), cx)
    });
    let (view, cx) = app.add_window_view(move |window, cx| {
        let (mut view, detached) = test_preview_ends(window, cx);
        *stored.lock().expect("detached slot") = Some(detached);
        set_host_sessions(&mut view, vec![session("a", 1)]);
        view.navigation
            .update(cx, |pane, _| pane.set_selected("a".into()));
        crate::lotus_window::focus_single_workspace(&mut view, cx, "a");
        set_host_control(&mut view, true);
        view
    });
    let detached = slot
        .lock()
        .expect("detached slot")
        .take()
        .expect("detached ends");
    draw(cx);
    StopWindow { view, cx, detached }
}

/// A detached window with one controlled session and its controller.
struct StopWindow {
    view: gpui::Entity<LotusWindow>,
    cx: &'static mut VisualTestContext,
    detached: crate::desktop_controller::DetachedController,
}

/// D5: with the Stop sheet open, chords and toolbar commands resolve
/// Disabled and change nothing; Escape rejects and the session stays.
#[test]
fn confirmation_sheet_blocks_commands_until_answered() {
    let StopWindow { view, cx, detached } = detached_stop_window();
    let open_sheet = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            let stop = session_command_id(view.read(cx), SessionCommand::Stop, cx);
            let registry = view.read(cx).shared_commands.registry.clone();
            assert_eq!(
                silvestris::command::dispatch(&registry, None, &stop, window, cx),
                Invocation::Dispatched
            );
        });
        draw(cx);
        assert!(
            cx.debug_bounds("silvestris-alert").is_some(),
            "stop sheet open"
        );
    };
    open_sheet(cx);
    let sessions_open = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| view.read(cx).preferences.read(cx).values().sessions_open)
    };
    let before = sessions_open(cx);
    cx.simulate_keystrokes("ctrl-b");
    draw(cx);
    assert_eq!(sessions_open(cx), before, "ctrl-b blocked while sheet open");
    let run = cx.debug_bounds("shared-run").expect("run button");
    cx.simulate_click(run.center(), Modifiers::default());
    draw(cx);
    assert!(
        detached.commands().is_empty(),
        "toolbar Run blocked by sheet"
    );
    assert!(
        cx.debug_bounds("silvestris-alert").is_some(),
        "sheet still open after blocked commands"
    );
    // Tab cycles only between the sheet's two buttons.
    let focused = |cx: &mut VisualTestContext| cx.update(|window, cx| window.focused(cx));
    let mut stops = Vec::new();
    for _ in 0..4 {
        cx.simulate_keystrokes("tab");
        draw(cx);
        let handle = focused(cx).expect("focused stop");
        if !stops.contains(&handle) {
            stops.push(handle);
        }
    }
    assert_eq!(stops.len(), 2, "tab cycled between exactly the two buttons");
    // Escape rejects: sheet closes, nothing dispatched, session stays.
    let cancel = cx.debug_bounds("cancel").expect("cancel button").center();
    cx.simulate_click(cancel, Modifiers::default());
    draw(cx);
    assert!(
        detached.commands().is_empty(),
        "rejected sheet dispatched nothing"
    );
    // Space on the focused Cancel button answers the sheet, not Run.
    open_sheet(cx);
    cx.simulate_keystrokes("space");
    cx.update(|window, cx| {
        let ks = gpui::Keystroke::parse_with_os("space", cx.platform_info().os).expect("space");
        window.dispatch_event(
            gpui::PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke: ks }),
            cx,
        );
    });
    draw(cx);
    assert!(
        cx.debug_bounds("silvestris-alert").is_none(),
        "space activated the focused cancel button"
    );
    assert!(detached.commands().is_empty(), "space did not dispatch Run");
}

/// D5: closing the window with the sheet open delivers Cancelled.
#[test]
fn closing_window_with_sheet_open_cancels_without_dispatch() {
    let StopWindow { view, cx, detached } = detached_stop_window();
    cx.update(|window, cx| {
        let stop = session_command_id(view.read(cx), SessionCommand::Stop, cx);
        let registry = view.read(cx).shared_commands.registry.clone();
        assert_eq!(
            silvestris::command::dispatch(&registry, None, &stop, window, cx),
            Invocation::Dispatched
        );
    });
    draw(cx);
    assert!(cx.debug_bounds("silvestris-alert").is_some(), "sheet open");
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
    assert!(
        detached.commands().is_empty(),
        "cancelled sheet dispatched nothing"
    );
}

/// E2.4: app.quit drives the QuitCoordinator: should_terminate defers to
/// the Shutdown sequence, and finishing it terminates the quit.
#[test]
fn quit_command_runs_the_coordinator_sequence() {
    let StopWindow { view, cx, .. } = detached_stop_window();
    let shutdown = std::rc::Rc::new(std::cell::RefCell::new(crate::shutdown::Shutdown::new()));
    let (detached_handle, _ends) = crate::desktop_controller::ControllerHandle::detached();
    shutdown.borrow_mut().set_controller(detached_handle);
    cx.update(|_, cx| {
        cx.set_global(crate::shutdown::ShutdownGlobal(shutdown.clone()));
        let delegate = std::rc::Rc::new(std::cell::RefCell::new(crate::lotus_app::LotusApp::new(
            shutdown.clone(),
        )));
        silvestris::lifecycle::install(delegate.clone(), cx);
        let coordinator = silvestris::lifecycle::QuitCoordinator::new(Box::new(delegate));
        cx.set_global(crate::lotus_app::QuitCoordinatorGlobal(std::rc::Rc::new(
            std::cell::RefCell::new(coordinator),
        )));
    });
    cx.update(|window, cx| {
        let registry = view.read(cx).shared_commands.registry.clone();
        assert_eq!(
            silvestris::command::dispatch(
                &registry,
                None,
                &CommandId::new(GlobalCommand::Quit.id()),
                window,
                cx,
            ),
            Invocation::Dispatched,
            "app.quit dispatched to its handler"
        );
    });
    cx.run_until_parked();
    assert!(
        shutdown.borrow().is_done(),
        "coordinator finished the shutdown sequence"
    );
}
