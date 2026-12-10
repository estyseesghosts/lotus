//! Mounted command-palette scenarios (H1: moved with the extraction).

use crate::inspection::{Panel, SessionTarget};
use gpui::Entity;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::debugger_palette as palette;
    use crate::lotus_window::preview::{set_host_control, set_host_sessions, test_preview_ends};
    use crate::lotus_window::shared_commands;
    use crate::lotus_window::LotusWindow;
    use gpui::{px, Focusable, TestAppContext};
    use lotus_protocol::debug::{DebugCommand, GpuCapture};
    use lotus_session::supervisor::SessionInfo;
    use lotus_session::supervisor::{SessionKind, SessionSummary};
    use lotus_session::telemetry::Telemetry;
    use lotus_session::SessionState;
    use std::collections::BTreeSet;
    use std::sync::Arc;

    fn show_panel(view: &mut LotusWindow, panel: Panel, cx: &mut gpui::Context<'_, LotusWindow>) {
        view.pane_targets().show_panel(panel, cx);
    }

    fn invoke_global(
        view: &mut LotusWindow,
        command: shared_commands::GlobalCommand,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<'_, LotusWindow>,
    ) {
        view.invoke_global(command, window, cx);
    }

    fn inspection_target(view: &LotusWindow, cx: &gpui::App) -> Option<SessionTarget> {
        shared_commands::inspection_target(
            &view.shell,
            view.workspace.read(cx),
            &view.host,
            view.navigation.read(cx),
            &view.selection,
        )
    }

    fn palette_prepare(
        entity: &Entity<LotusWindow>,
        cx: &mut gpui::VisualTestContext,
        _target: &SessionTarget,
        operation: &str,
        args: &[(&str, &str)],
    ) {
        let op = palette::catalogue()
            .iter()
            .find(|op| op.name == operation)
            .unwrap();
        cx.update(|window, cx| {
            entity.update(cx, |view, cx| {
                let panel_entity = view.inspector.read(cx).palette_panel();
                panel_entity.update(cx, |panel, cx| {
                    panel.set_input(crate::lotus_window::panel_input_of(view, cx), cx);
                    panel.select_for_test(op, window, cx);
                    let fields = panel.text_fields();
                    for (field, text_entity) in op.fields.iter().zip(fields.iter()) {
                        let Some((_, value)) = args.iter().find(|(name, _)| *name == field.name)
                        else {
                            continue;
                        };
                        text_entity.update(cx, |field, cx| field.set_text((*value).to_owned(), cx));
                    }
                    panel.prepare_for_test(cx);
                    assert!(
                        panel.prepared_command().is_some(),
                        "{operation} did not prepare"
                    );
                });
                cx.notify();
            });
        });
    }

    fn palette_click(cx: &mut gpui::VisualTestContext, id: &'static str) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let bounds = cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("missing {id}"));
        cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    }

    fn palette_result(
        entity: &Entity<LotusWindow>,
        cx: &mut gpui::VisualTestContext,
        target: &SessionTarget,
        operation: &str,
        key: &str,
        expected: &str,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            let done = cx.update(|_, cx| {
                entity.update(cx, |view, cx| {
                    view.poll(cx);
                    let request_owned = crate::lotus_window::debug_request_of(view, cx);
                    let Some(request) = &request_owned else {
                        return false;
                    };
                    if request.operation != operation || request.target != *target {
                        return false;
                    }
                    match &request.status {
                        crate::desktop_controller::DebugStatus::Finished { view, .. } => {
                            assert!(
                                view.rows
                                    .iter()
                                    .any(|row| row.key == key && row.value.contains(expected)),
                                "{operation} missing {key} = {expected}: {:?}",
                                view.rows
                            );
                            true
                        }
                        crate::desktop_controller::DebugStatus::Failed { message, .. } => {
                            panic!("{operation}: {message}")
                        }
                        _ => false,
                    }
                })
            });
            if done {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{operation} timed out"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    pub(crate) fn exercise_guest_tools(
        entity: &Entity<LotusWindow>,
        cx: &mut gpui::VisualTestContext,
        target: &SessionTarget,
    ) {
        cx.update(|_window, cx| {
            entity.update(cx, |view, cx| {
                show_panel(view, Panel::Commands, cx);
                let input = crate::lotus_window::panel_input_of(view, cx);
                let assets = view.host.assets.clone();
                view.inspector
                    .read(cx)
                    .palette_panel()
                    .update(cx, |panel, cx| {
                        panel.set_input_with_assets(input, assets, cx)
                    });
            });
        });
        palette_prepare(
            entity,
            cx,
            target,
            "cheat_add",
            &[
                ("name", "Lotus acceptance"),
                ("code", "00100000 00000000"),
                ("comments", "Owned paused fixture"),
                ("enabled", "false"),
            ],
        );
        palette_click(cx, "palette-run");
        palette_result(
            entity,
            cx,
            target,
            "cheat_add",
            ".cheats[0].name",
            "Lotus acceptance",
        );

        palette_prepare(entity, cx, target, "cheats", &[]);
        palette_click(cx, "palette-run");
        palette_result(entity, cx, target, "cheats", "#0", "Disabled");

        palette_prepare(
            entity,
            cx,
            target,
            "cheat_enable",
            &[("index", "0"), ("enabled", "true")],
        );
        palette_click(cx, "palette-run");
        palette_result(
            entity,
            cx,
            target,
            "cheat_enable",
            ".cheats[0].enabled",
            "true",
        );

        exercise_cheat_remove(entity, cx, target);
    }

    /// Remove-confirmation and storage phases of the guest-tools journey.
    fn exercise_cheat_remove(
        entity: &Entity<LotusWindow>,
        cx: &mut gpui::VisualTestContext,
        target: &SessionTarget,
    ) {
        palette_prepare(entity, cx, target, "cheat_remove", &[("index", "0")]);
        palette_click(cx, "palette-run");
        assert!(
            cx.debug_bounds("silvestris-alert").is_some(),
            "remove confirmation sheet is open"
        );
        cx.update(|_, cx| {
            assert_eq!(
                crate::lotus_window::debug_request_of(entity.read(cx), cx)
                    .unwrap()
                    .operation,
                "cheat_enable",
                "no remove request while the sheet is open"
            );
        });
        cx.simulate_keystrokes("escape");
        assert!(
            cx.debug_bounds("silvestris-alert").is_none(),
            "Escape dismisses the confirmation"
        );
        palette_click(cx, "palette-run");
        palette_click(cx, "confirm");
        palette_result(entity, cx, target, "cheat_remove", ".total", "0");

        palette_prepare(
            entity,
            cx,
            target,
            "storage_browse",
            &[
                ("area", "nand"),
                ("path", "\"\""),
                ("offset", "0"),
                ("limit", "16"),
            ],
        );
        palette_click(cx, "palette-run");
        palette_result(entity, cx, target, "storage_browse", ".area", "nand");
    }

    /// Detached mounted-palette fixture (G3): one paused CITnLO session
    /// at epoch 2 with the debugger command palette invoked.
    fn open_mounted_palette() -> (
        Entity<LotusWindow>,
        &'static mut gpui::VisualTestContext,
        SessionTarget,
    ) {
        use std::sync::Mutex;
        let app: &'static mut TestAppContext = Box::leak(Box::new(TestAppContext::single()));
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let mut telemetry = Telemetry::new();
        telemetry.state = SessionState::Paused;
        telemetry.epoch = 2;
        telemetry.backend_name = "CITnLO".into();
        let summary = SessionSummary {
            info: SessionInfo {
                id: "fixture".into(),
                kind: SessionKind::Secondary { parent: None },
                asset: Some("fixture.3dsx".into()),
                created_unix_ms: 1,
            },
            telemetry,
        };
        let detached_slot: std::rc::Rc<
            Mutex<Option<crate::desktop_controller::DetachedController>>,
        > = std::rc::Rc::new(Mutex::new(None));
        let slot = detached_slot.clone();
        let (view, cx) = app.add_window_view(move |window, cx| {
            let (view, detached) = test_preview_ends(window, cx);
            *slot.lock().expect("detached slot") = Some(detached);
            view
        });
        let detached = detached_slot
            .lock()
            .expect("detached slot")
            .take()
            .expect("detached ends");
        detached.publish(crate::desktop_controller::Update {
            sessions: Arc::new(vec![summary]),
            selected: "fixture".into(),
            inspected: "fixture".into(),
            ..crate::desktop_controller::Update::default()
        });
        cx.simulate_resize(gpui::size(px(1400.), px(900.)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                invoke_global(
                    view,
                    shared_commands::GlobalCommand::DebuggerCommands,
                    window,
                    cx,
                );
            });
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let old_target = cx.update(|_, cx| inspection_target(view.read(cx), cx).unwrap());
        (view, cx, old_target)
    }

    /// Click the filtered read_memory entry, assert the form state, then
    /// type address 0x10000 and length 16 into its fields.
    fn open_read_memory_form(
        view: &Entity<LotusWindow>,
        cx: &mut gpui::VisualTestContext,
        _old_target: &SessionTarget,
    ) {
        let item = cx
            .debug_bounds("palette-op-read_memory")
            .expect("filtered command");
        cx.simulate_click(item.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let fields = cx.update(|_, cx| {
            let state = view.read(cx).inspector.read(cx).palette_panel().read(cx);
            assert_eq!(
                state.selected_name().unwrap(),
                "read_memory",
                "read_memory is the selected operation"
            );
            assert!(state.prepared_is_err(), "blank form is not prepared");
            state.text_fields()
        });
        cx.update(|window, cx| {
            window.focus(&fields[0].read(cx).focus_handle(cx), cx);
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("0 x 1 0 0 0 0");
        cx.update(|window, cx| {
            window.focus(&fields[1].read(cx).focus_handle(cx), cx);
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("1 6");
        cx.run_until_parked();
    }

    /// Switch to raw JSON mode, paste the gpu_configure document, and let
    /// the palette prepare it.
    fn prepare_gpu_configure(
        view: &Entity<LotusWindow>,
        cx: &mut gpui::VisualTestContext,
        _old_target: &SessionTarget,
    ) {
        let raw_mode = cx.debug_bounds("palette-mode").unwrap();
        cx.simulate_click(raw_mode.center(), gpui::Modifiers::default());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let raw = view.read(cx).inspector.read(cx).palette_panel().read(cx).raw_field();
            window.focus(&raw.read(cx).focus_handle(cx), cx);
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                r#"{"operation":"gpu_configure","enabled":true,"stop_events":[],"capture":"draws"}"#.into(),
            ));
        });
        cx.simulate_keystrokes("ctrl-v");
    }

    #[test]
    fn palette_search_filters_op_and_focuses_search_input() {
        let (view, cx, old_target) = open_mounted_palette();
        let search_bounds = cx.debug_bounds("palette-search-input").unwrap();
        assert!(
            search_bounds.size.height > px(0.),
            "search input has a positive height"
        );
        cx.simulate_click(search_bounds.center(), gpui::Modifiers::default());
        cx.update(|window, cx| {
            let search = view
                .read(cx)
                .inspector
                .read(cx)
                .palette_panel()
                .read(cx)
                .search_field();
            assert!(
                search.read(cx).focus_handle(cx).is_focused(window),
                "search click makes it the input target"
            );
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("r e a d");
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert_eq!(
                view.read(cx)
                    .inspector
                    .read(cx)
                    .palette_panel()
                    .read(cx)
                    .search_field()
                    .read(cx)
                    .text(),
                "read",
                "typed query is in the search field"
            );
        });
        assert!(
            cx.debug_bounds("palette-op-write_memory").is_none(),
            "write_memory is filtered out by the read query"
        );
        open_read_memory_form(&view, cx, &old_target);
    }

    #[test]
    fn palette_form_typing_prepares_read_memory_without_guest_input() {
        let (view, cx, old_target) = open_mounted_palette();
        let search_bounds = cx.debug_bounds("palette-search-input").unwrap();
        cx.simulate_click(search_bounds.center(), gpui::Modifiers::default());
        cx.simulate_keystrokes("r e a d");
        cx.run_until_parked();
        open_read_memory_form(&view, cx, &old_target);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            let ready = view
                .inspector
                .read(cx)
                .palette_panel()
                .read(cx)
                .prepared_command()
                .unwrap();
            assert!(
                matches!(
                    ready,
                    DebugCommand::ReadMemory {
                        address: 0x10000,
                        length: 16
                    }
                ),
                "typed form prepares read_memory at 0x10000 for 16 bytes"
            );
            assert!(
                view.inspector
                    .read(cx)
                    .palette_panel()
                    .read(cx)
                    .prepared_blocked()
                    .is_none(),
                "prepared read is not blocked"
            );
            assert!(
                view.workspace.read(cx).held_keys().is_empty(),
                "typing must not reach guest input"
            );
        });
    }

    #[test]
    fn palette_raw_gpu_configure_blocks_on_control_feature_and_lease() {
        let (view, cx, old_target) = open_mounted_palette();
        let search_bounds = cx.debug_bounds("palette-search-input").unwrap();
        cx.simulate_click(search_bounds.center(), gpui::Modifiers::default());
        cx.simulate_keystrokes("r e a d");
        cx.run_until_parked();
        open_read_memory_form(&view, cx, &old_target);
        prepare_gpu_configure(&view, cx, &old_target);
        let ready = cx.update(|_, cx| {
            view.read(cx)
                .inspector
                .read(cx)
                .palette_panel()
                .read(cx)
                .prepared_command()
                .unwrap()
        });
        assert!(
            matches!(
                ready,
                DebugCommand::GpuConfigure {
                    capture: Some(GpuCapture::Draws),
                    ..
                }
            ),
            "raw JSON prepares gpu_configure with draws capture"
        );
        assert_gpu_configure_blocks(&view, cx);
    }

    /// The gpu_configure block reasons as control, feature and lease arrive.
    fn assert_gpu_configure_blocks(view: &Entity<LotusWindow>, cx: &mut gpui::VisualTestContext) {
        assert!(
            cx.update(|_, cx| view
                .read(cx)
                .inspector
                .read(cx)
                .palette_panel()
                .read(cx)
                .prepared_blocked())
                .unwrap()
                .contains("Control is disabled"),
            "blocked while control is disabled"
        );
        cx.update(|_, cx| {
            view.update(cx, |view, _| set_host_control(view, true));
            crate::lotus_window::push_inspector_of(view, cx);
        });
        assert!(
            cx.update(|_, cx| view
                .read(cx)
                .inspector
                .read(cx)
                .palette_panel()
                .read(cx)
                .prepared_blocked())
                .unwrap()
                .contains("gpu_capture_levels"),
            "blocked on the missing worker feature"
        );
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                let mut sessions = view.host.sessions.to_vec();
                sessions[0].telemetry.worker_features =
                    Arc::new(BTreeSet::from(["gpu_capture_levels".into()]));
                set_host_sessions(view, sessions);
            });
            crate::lotus_window::push_inspector_of(view, cx);
        });
        assert!(
            cx.update(|_, cx| view
                .read(cx)
                .inspector
                .read(cx)
                .palette_panel()
                .read(cx)
                .prepared_blocked())
                .is_none(),
            "unblocked once the feature is present"
        );
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                let mut sessions = view.host.sessions.to_vec();
                sessions[0].telemetry.desktop_debug_lease_blocked = true;
                set_host_sessions(view, sessions);
            });
            crate::lotus_window::push_inspector_of(view, cx);
        });
        assert!(
            cx.update(|_, cx| view
                .read(cx)
                .inspector
                .read(cx)
                .palette_panel()
                .read(cx)
                .prepared_blocked())
                .unwrap()
                .contains("lease"),
            "blocked while the debug lease is held elsewhere"
        );
    }

    #[test]
    fn palette_epoch_change_isolates_old_target_form() {
        let (view, cx, old_target) = open_mounted_palette();
        let search_bounds = cx.debug_bounds("palette-search-input").unwrap();
        cx.simulate_click(search_bounds.center(), gpui::Modifiers::default());
        cx.simulate_keystrokes("r e a d");
        cx.run_until_parked();
        open_read_memory_form(&view, cx, &old_target);
        prepare_gpu_configure(&view, cx, &old_target);
        cx.update(|_window, cx| {
            view.update(cx, |view, cx| {
                {
                    let mut sessions = view.host.sessions.to_vec();
                    sessions[0].telemetry.epoch += 1;
                    set_host_sessions(view, sessions);
                }
                let input = crate::lotus_window::panel_input_of(view, cx);
                let assets = view.host.assets.clone();
                view.inspector
                    .read(cx)
                    .palette_panel()
                    .update(cx, |panel, cx| {
                        panel.set_input_with_assets(input, assets, cx)
                    });
                let current = inspection_target(view, cx).unwrap();
                assert!(current != old_target, "the epoch moved");
                assert!(
                    view.inspector
                        .read(cx)
                        .palette_panel()
                        .read(cx)
                        .prepared_blocked()
                        .is_some()
                        || view
                            .inspector
                            .read(cx)
                            .palette_panel()
                            .read(cx)
                            .selected_name()
                            .is_none(),
                    "old epoch form is blocked from acting"
                );
            });
        });
    }
}
