//! Native breakpoint scenarios (H1: moved with the panel extraction).
//!
//! These drive the mounted window against a live worker fixture; they are
//! ignored without `LOTUS_NATIVE_WORKER` and `LOTUS_FIXTURE`.

#[cfg(test)]
mod tests {
    use crate::desktop_controller::{Command, DebugStatus, McpMode};
    use crate::inspection;
    use crate::inspection::{Panel, SessionTarget};
    use crate::lotus_window::preview::{
        breakpoint_panel_cleared, breakpoints_of, cpu_address_field_of, cpu_register_form_of,
        debug_request_of, inspection_of, inspection_panel_of,
    };
    use crate::lotus_window::shared_commands;
    use crate::lotus_window::LotusWindow;
    use gpui::{px, App, Entity, Focusable};
    use lotus_protocol::debug::{BreakpointKind, Condition, DebugCommand};
    use lotus_session::supervisor::{HostConfig, SessionKind};
    use std::time::Duration;
    use std::time::Instant;

    fn show_panel(view: &mut LotusWindow, panel: Panel, cx: &mut gpui::Context<'_, LotusWindow>) {
        view.pane_targets().show_panel(panel, cx);
    }

    fn debug_command(
        view: &mut LotusWindow,
        target: &Option<SessionTarget>,
        panel: Panel,
        command: DebugCommand,
        cx: &mut gpui::Context<'_, LotusWindow>,
    ) {
        view.debug_command(target.as_ref(), panel, command, cx);
    }

    fn inspection_target(view: &LotusWindow, cx: &App) -> Option<SessionTarget> {
        shared_commands::inspection_target(
            &view.shell,
            view.workspace.read(cx),
            &view.host,
            view.navigation.read(cx),
            &view.selection,
        )
    }

    /// The native-worker controller for one scenario, kept for the process
    /// lifetime: these ignored tests own no shutdown path, and joining an
    /// unordered controller on drop would trip its debug assertion.
    fn live_controller(config: HostConfig) -> crate::desktop_controller::ControllerHandle {
        let started =
            crate::desktop_controller::DesktopController::start_owned(config, McpMode::Off, None)
                .expect("the breakpoint host starts");
        let handle = started.handle();
        std::mem::forget(started);
        handle
    }

    /// The fixture window: a live controller, the CPU panel and one
    /// secondary session created from the approved `fixture` asset.
    fn breakpoint_window(
        config: HostConfig,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<'_, LotusWindow>,
    ) -> LotusWindow {
        let mut view = LotusWindow::new(
            Some(live_controller(config)),
            String::new(),
            McpMode::Off,
            window,
            cx,
        );
        view.preferences = crate::desktop_preferences::install(None, cx);
        show_panel(&mut view, Panel::Cpu, cx);
        view.send(Command::Create {
            kind: SessionKind::Secondary { parent: None },
            asset: Some("fixture".into()),
        });
        view
    }

    /// Live native-worker fixture for the breakpoint scenarios: a paused
    /// session showing the CPU panel at its first instruction. `address`
    /// is that instruction's address.
    struct BreakpointFixture {
        entity: Entity<LotusWindow>,
        target: SessionTarget,
        address: u32,
    }

    fn bp_wait(
        entity: &Entity<LotusWindow>,
        cx: &mut gpui::VisualTestContext,
        description: &str,
        ready: &dyn Fn(&LotusWindow, &App) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let done = cx.update(|_, cx| {
                entity.update(cx, |view, cx| {
                    view.poll(cx);
                    cx.notify();
                    if let Some((operation, message)) = debug_request_of(view, cx)
                        .as_ref()
                        .and_then(|request| match &request.status {
                            DebugStatus::Failed { message, .. } => {
                                Some((&request.operation, message))
                            }
                            _ => None,
                        })
                    {
                        panic!("{operation} during {description}: {message}");
                    }
                    assert!(
                        Instant::now() < deadline,
                        "deadline waiting for {description}: {} · {:?}",
                        view.status.error,
                        debug_request_of(view, cx)
                    );
                    ready(view, cx)
                })
            });
            if done {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn bp_click(cx: &mut gpui::VisualTestContext, selector: &'static str) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing control {selector}"));
        cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    }

    fn memory_page(view: &LotusWindow, cx: &App) -> Option<(u32, u8)> {
        inspection_of(view, cx)
            .filter(|snap| snap.panel == Panel::Memory)
            .and_then(|snap| snap.view.memory.clone())
            .and_then(|data| data.page.clone())
            .map(|page| (page.address, page.bytes[0]))
    }

    fn open_breakpoint_fixture() -> (BreakpointFixture, &'static mut gpui::VisualTestContext) {
        let worker = std::env::var_os("LOTUS_NATIVE_WORKER").unwrap();
        let fixture = std::env::var_os("LOTUS_FIXTURE").unwrap();
        let root = std::env::temp_dir().join(format!(
            "lotus-breakpoints-{}",
            lotus_protocol::envelope::SessionUuid::generate()
        ));
        let mut config = HostConfig::new(worker, &root);
        config.allow_control = true;
        config.assets.insert("fixture".into(), fixture.into());
        let app: &'static mut gpui::TestAppContext =
            Box::leak(Box::new(gpui::TestAppContext::single()));
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            );
        });
        let (entity, cx) = app.add_window_view(|window, cx| breakpoint_window(config, window, cx));
        cx.simulate_resize(gpui::size(px(1400.), px(1000.)));
        bp_wait(&entity, cx, "session launch", &|view, cx| {
            !view.navigation.read(cx).selected().is_empty()
        });
        cx.update(|_, cx| {
            entity.update(cx, |view, cx| {
                let selected = view.navigation.read(cx).selected().to_string();
                view.send(Command::Pause(selected))
            });
        });
        bp_wait(&entity, cx, "paused disassembly", &|view, cx| {
            inspection_target(view, cx).is_some_and(|target| {
                target.resolve(&view.host.sessions).is_some_and(|summary| {
                    !summary.telemetry.playing
                        && inspection_of(view, cx).as_ref().is_some_and(|snapshot| {
                            snapshot.panel == Panel::Cpu
                                && snapshot.view.instruction_width.is_some()
                                && snapshot
                                    .view
                                    .rows
                                    .iter()
                                    .any(|row| row.key == "instruction")
                        })
                })
            })
        });
        let (target, address) = cx.update(|_, cx| {
            let view = entity.read(cx);
            let address = inspection_of(view, cx)
                .as_ref()
                .unwrap()
                .view
                .rows
                .iter()
                .find_map(|row| {
                    (row.key == "instruction")
                        .then(|| inspection::instruction_address(&row.value))
                        .flatten()
                })
                .unwrap();
            (inspection_target(view, cx).unwrap(), address)
        });
        (
            BreakpointFixture {
                entity,
                target,
                address,
            },
            cx,
        )
    }

    fn navigate_to_address(fx: &BreakpointFixture, cx: &mut gpui::VisualTestContext) {
        let address = fx.address;
        bp_click(cx, "cpu-open-address");
        cx.update(|_, cx| {
            let field = cpu_address_field_of(&fx.entity, cx).expect("address form was not open");
            field.update(cx, |field, cx| {
                field.set_text(format!("0x{address:08x}"), cx)
            });
        });
        bp_click(cx, "cpu-form-submit");
        bp_wait(&fx.entity, cx, "address navigation", &|view, cx| {
            inspection_of(view, cx).as_ref().is_some_and(|snapshot| {
                snapshot
                    .cpu
                    .address
                    .is_some_and(|location| location.address == address)
                    && snapshot.view.rows.iter().any(|row| {
                        row.key == "instruction"
                            && inspection::instruction_address(&row.value) == Some(address)
                    })
            })
        });
    }

    fn open_breakpoint_manager(fx: &BreakpointFixture, cx: &mut gpui::VisualTestContext) {
        cx.update(|_, cx| {
            fx.entity
                .update(cx, |view, cx| show_panel(view, Panel::Cpu, cx))
        });
        bp_wait(&fx.entity, cx, "return to CPU", &|view, cx| {
            inspection_of(view, cx)
                .as_ref()
                .is_some_and(|snap| snap.panel == Panel::Cpu)
        });
        bp_click(
            cx,
            Box::leak(format!("instruction-{:08x}", fx.address).into_boxed_str()),
        );
        let target = &fx.target;
        bp_wait(&fx.entity, cx, "breakpoint manager", &|view, cx| {
            inspection_panel_of(view, cx) == Panel::Breakpoints
                && breakpoints_of(view, cx, target)
                    .is_some_and(|list| list.breakpoints.is_empty() && list.watchpoints.is_some())
        });
    }

    fn create_breakpoint(fx: &BreakpointFixture, cx: &mut gpui::VisualTestContext) {
        bp_click(cx, "breakpoint-add");
        bp_click(cx, "breakpoint-submit");
        let target = &fx.target;
        let address = fx.address;
        bp_wait(&fx.entity, cx, "created breakpoint", &|view, cx| {
            breakpoints_of(view, cx, target)
                .is_some_and(|list| list.breakpoints.iter().any(|bp| bp.address == address))
        });
    }

    fn configure_condition(fx: &BreakpointFixture, cx: &mut gpui::VisualTestContext) {
        bp_click(cx, "breakpoint-configure");
        cx.update(|window, cx| {
            let view = fx.entity.read(cx);
            let panel = view.inspector.read(cx).breakpoints_panel();
            let fields = panel
                .read(cx)
                .edit_fields()
                .expect("expected configuration form");
            window.focus(&fields.hit_after.read(cx).focus_handle(cx), cx);
        });
        cx.simulate_keystrokes("backspace 1");
        bp_click(cx, "breakpoint-condition");
        bp_click(cx, "popup-item-1");
        cx.update(|_, cx| {
            let view = fx.entity.read(cx);
            let panel = view.inspector.read(cx).breakpoints_panel();
            let fields = panel
                .read(cx)
                .edit_fields()
                .expect("expected configuration form");
            assert_eq!(
                fields.condition_kind, 1,
                "condition kind is register-equals"
            );
            let inputs = [&fields.reference, &fields.value, &fields.mask_or_width];
            for (field, text) in inputs.iter().zip(["17", "0", "0x0"]) {
                field.update(cx, |field, cx| field.set_text(text.to_owned(), cx));
            }
        });
        bp_click(cx, "breakpoint-submit"); // Register 17 is invalid, so the form stays open.
        cx.update(|_, cx| {
            let view = fx.entity.read(cx);
            let panel = view.inspector.read(cx).breakpoints_panel();
            let fields = panel
                .read(cx)
                .edit_fields()
                .expect("invalid register unexpectedly accepted");
            fields
                .reference
                .update(cx, |field, cx| field.set_text("0".to_owned(), cx));
        });
        bp_click(cx, "breakpoint-submit");
        let target = &fx.target;
        bp_wait(
            &fx.entity,
            cx,
            "acknowledged condition and threshold",
            &|view, cx| {
                breakpoints_of(view, cx, target).is_some_and(|list| {
                    list.breakpoints[0]
                        .host_configuration
                        .as_ref()
                        .is_some_and(|settings| {
                            settings.hit_after == 1
                                && matches!(
                                    settings.condition,
                                    Some(Condition::RegisterEquals {
                                        register: 0,
                                        value: 0,
                                        mask: 0
                                    })
                                )
                        })
                })
            },
        );
    }

    /// Open a memory draft and a breakpoint draft, then reset the session;
    /// both drafts must expire with the old target. Returns the new target.
    fn reset_expires_forms(
        fx: &BreakpointFixture,
        cx: &mut gpui::VisualTestContext,
    ) -> SessionTarget {
        bp_click(cx, "breakpoint-add");
        let target = fx.target.clone();
        let address = fx.address;
        cx.update(|_, cx| {
            fx.entity.update(cx, |view, cx| {
                let panel = view.inspector.read(cx).memory_panel();
                panel.update(cx, |panel, cx| panel.jump_to(Some(address), cx))
            })
        });
        bp_wait(
            &fx.entity,
            cx,
            "memory draft can be opened before reset",
            &|view, cx| memory_page(view, cx).is_some(),
        );
        bp_click(cx, "memory-edit");
        cx.update(|_, cx| {
            assert!(
                fx.entity
                    .read(cx)
                    .inspector
                    .read(cx)
                    .memory_panel()
                    .read(cx)
                    .edit_is_open(),
                "memory edit draft is open before reset"
            );
            fx.entity
                .update(cx, |view, _| view.send(Command::Reset(target.id.clone())));
        });
        let old_target = fx.target.clone();
        bp_wait(
            &fx.entity,
            cx,
            "reset expires the open form",
            &|view, cx| {
                inspection_target(view, cx).is_some_and(|current| current != old_target)
                    && breakpoint_panel_cleared(view, cx, &old_target)
            },
        );
        cx.update(|_, cx| inspection_target(fx.entity.read(cx), cx).unwrap())
    }

    #[test]
    #[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
    fn address_navigation_opens_the_instruction_at_the_address() {
        let (fx, cx) = open_breakpoint_fixture();
        navigate_to_address(&fx, cx);
    }

    #[test]
    #[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
    fn core_one_register_write_reads_back() {
        let (fx, cx) = open_breakpoint_fixture();
        navigate_to_address(&fx, cx);
        bp_click(cx, "cpu-core");
        bp_click(cx, "popup-item-1");
        bp_wait(&fx.entity, cx, "core 1 registers", &|view, cx| {
            inspection_of(view, cx).as_ref().is_some_and(|snapshot| {
                snapshot.cpu.core == 1 && snapshot.view.rows.iter().any(|row| row.key == "r0")
            })
        });
        bp_click(cx, "cpu-register-0");
        cx.update(|_, cx| {
            let (field, core, register) =
                cpu_register_form_of(&fx.entity, cx).expect("register form was not open");
            assert_eq!(
                (core, register),
                (1, 0),
                "register form targets core 1 register 0"
            );
            field.update(cx, |field, cx| field.set_text("0x12345678".to_owned(), cx));
        });
        bp_click(cx, "cpu-form-submit");
        bp_wait(&fx.entity, cx, "core 1 r0 readback", &|view, cx| {
            inspection_of(view, cx).as_ref().is_some_and(|snapshot| {
                snapshot.cpu.core == 1
                    && snapshot
                        .view
                        .rows
                        .iter()
                        .any(|row| row.key == "r0" && row.value == "12345678")
            })
        });
    }

    #[test]
    #[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
    fn follow_pc_returns_to_core_zero_execution_lane() {
        let (fx, cx) = open_breakpoint_fixture();
        navigate_to_address(&fx, cx);
        bp_click(cx, "cpu-core");
        bp_click(cx, "popup-item-1");
        bp_wait(&fx.entity, cx, "core 1 registers", &|view, cx| {
            inspection_of(view, cx).as_ref().is_some_and(|snapshot| {
                snapshot.cpu.core == 1 && snapshot.view.rows.iter().any(|row| row.key == "r0")
            })
        });
        bp_click(cx, "cpu-core");
        bp_click(cx, "popup-item-0");
        bp_click(cx, "cpu-follow-pc");
        bp_wait(&fx.entity, cx, "core 0 PC", &|view, cx| {
            inspection_of(view, cx).as_ref().is_some_and(|snapshot| {
                snapshot.cpu == inspection::CpuQuery::default()
                    && snapshot
                        .view
                        .rows
                        .iter()
                        .any(|row| row.key == "instruction" && row.lane == "PC")
            })
        });
    }

    #[test]
    #[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
    fn memory_edit_writes_and_restores_the_byte() {
        let (fx, cx) = open_breakpoint_fixture();
        bp_click(cx, "cpu-open-memory");
        bp_wait(&fx.entity, cx, "mapped memory page", &|view, cx| {
            memory_page(view, cx).is_some()
        });
        let (memory_address, original) =
            cx.update(|_, cx| memory_page(fx.entity.read(cx), cx).unwrap());
        for desired in [!original, original] {
            bp_click(cx, "memory-edit");
            cx.update(|_, cx| {
                let input = fx
                    .entity
                    .read(cx)
                    .inspector
                    .read(cx)
                    .memory_panel()
                    .read(cx)
                    .edit_field()
                    .expect("edit form open");
                input.update(cx, |input, cx| input.set_text(format!("{desired:02x}"), cx));
            });
            bp_click(cx, "memory-write");
            bp_wait(&fx.entity, cx, "memory write and reload", &|view, cx| {
                matches!(&debug_request_of(view, cx), Some(request) if request.operation == "write_memory"
                    && matches!(request.status, DebugStatus::Finished { .. }))
                    && memory_page(view, cx) == Some((memory_address, desired))
            });
        }
    }

    #[test]
    #[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
    fn memory_scan_finds_the_byte_and_jumps_to_it() {
        let (fx, cx) = open_breakpoint_fixture();
        bp_click(cx, "cpu-open-memory");
        bp_wait(&fx.entity, cx, "mapped memory page", &|view, cx| {
            memory_page(view, cx).is_some()
        });
        let (memory_address, original) =
            cx.update(|_, cx| memory_page(fx.entity.read(cx), cx).unwrap());
        bp_click(cx, "memory-search-toggle");
        cx.update(|_, cx| {
            let (width_f, length_f, value_f) = fx
                .entity
                .read(cx)
                .inspector
                .read(cx)
                .memory_panel()
                .read(cx)
                .search_fields()
                .expect("search form open");
            let fields = [
                (width_f, "1".to_owned()),
                (length_f, "1".to_owned()),
                (value_f, original.to_string()),
            ];
            for (field, text) in fields {
                field.update(cx, |field, cx| field.set_text(text, cx));
            }
        });
        bp_click(cx, "memory-new-scan");
        bp_wait(&fx.entity, cx, "memory scan result", &|view, cx| {
            debug_request_of(view, cx).as_ref().is_some_and(|request| {
                request.operation == "scan"
                    && crate::inspector::InspectorPane::reply_data(request).is_some_and(|data| {
                        data["total"] == 1 && data["matches"][0]["address"] == memory_address
                    })
            })
        });
        bp_click(cx, "scan-open-0");
        bp_wait(
            &fx.entity,
            cx,
            "jump from scan into the hex viewer",
            &|view, cx| {
                !view.inspector.read(cx).memory_panel().read(cx).searching()
                    && memory_page(view, cx) == Some((memory_address, original))
            },
        );
    }

    #[test]
    #[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
    fn unmapped_address_shows_an_unmapped_error() {
        let (fx, cx) = open_breakpoint_fixture();
        let _target = fx.target.clone();
        cx.update(|_, cx| {
            fx.entity.update(cx, |view, cx| {
                let panel = view.inspector.read(cx).memory_panel();
                panel.update(cx, |panel, cx| panel.jump_to(Some(0), cx))
            })
        });
        bp_wait(&fx.entity, cx, "unmapped address", &|view, cx| {
            inspection_of(view, cx)
                .as_ref()
                .filter(|snap| snap.offset == Some(1))
                .and_then(|snap| snap.view.memory.as_ref())
                .is_some_and(|memory| {
                    memory.page.is_none()
                        && memory
                            .error
                            .as_ref()
                            .is_some_and(|message| message.contains("unmapped"))
                })
        });
    }

    #[test]
    #[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
    fn breakpoint_manager_starts_empty_and_creates_at_the_instruction() {
        let (fx, cx) = open_breakpoint_fixture();
        open_breakpoint_manager(&fx, cx);
        create_breakpoint(&fx, cx);
    }

    #[test]
    #[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
    fn breakpoint_condition_rejects_an_invalid_register_then_acknowledges() {
        let (fx, cx) = open_breakpoint_fixture();
        open_breakpoint_manager(&fx, cx);
        create_breakpoint(&fx, cx);
        configure_condition(&fx, cx);
    }

    #[test]
    #[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
    fn breakpoint_hits_on_advance_and_removes_cleanly() {
        let (fx, cx) = open_breakpoint_fixture();
        open_breakpoint_manager(&fx, cx);
        create_breakpoint(&fx, cx);
        configure_condition(&fx, cx);
        cx.update(|_, cx| {
            fx.entity.update(cx, |view, cx| {
                debug_command(
                    view,
                    &Some(fx.target.clone()),
                    Panel::Breakpoints,
                    DebugCommand::Advance { frames: 1 },
                    cx,
                );
            });
        });
        let target = &fx.target;
        bp_wait(&fx.entity, cx, "breakpoint hit", &|view, cx| {
            breakpoints_of(view, cx, target).is_some_and(|list| list.breakpoints[0].hits == Some(1))
        });
        bp_click(cx, "breakpoint-remove");
        bp_click(cx, "breakpoint-submit");
        bp_wait(&fx.entity, cx, "removed breakpoint", &|view, cx| {
            inspection_panel_of(view, cx) == Panel::Breakpoints
                && breakpoints_of(view, cx, target).is_some_and(|list| list.breakpoints.is_empty())
        });
    }

    #[test]
    #[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
    fn write_watchpoint_creation_and_memory_watch_selection() {
        let (fx, cx) = open_breakpoint_fixture();
        open_breakpoint_manager(&fx, cx);
        bp_click(cx, "breakpoint-add");
        bp_click(cx, "breakpoint-kind");
        bp_click(cx, "popup-item-2");
        bp_click(cx, "breakpoint-submit");
        let target = &fx.target;
        let address = fx.address;
        bp_wait(&fx.entity, cx, "created write watchpoint", &|view, cx| {
            breakpoints_of(view, cx, target).is_some_and(|list| {
                list.breakpoints
                    .iter()
                    .any(|bp| bp.kind == BreakpointKind::Write && bp.address == address)
            })
        });
        cx.update(|_, cx| {
            fx.entity.update(cx, |view, cx| {
                let panel = view.inspector.read(cx).memory_panel();
                panel.update(cx, |panel, cx| panel.jump_to(Some(address), cx))
            })
        });
        bp_wait(&fx.entity, cx, "watchpoint target memory", &|view, cx| {
            memory_page(view, cx).is_some()
        });
        bp_click(cx, "memory-watch");
        bp_wait(&fx.entity, cx, "watchpoint selection", &|view, cx| {
            breakpoints_of(view, cx, target).is_some()
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            cx.debug_bounds("breakpoint-configure").is_some(),
            "watchpoint selection shows the configure control"
        );
    }

    #[test]
    #[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
    fn read_and_access_watchpoints_can_be_created() {
        let (fx, cx) = open_breakpoint_fixture();
        open_breakpoint_manager(&fx, cx);
        let target = &fx.target;
        let address = fx.address;
        for (index, kind) in [
            ("popup-item-1", BreakpointKind::Read),
            ("popup-item-3", BreakpointKind::Access),
        ] {
            bp_click(cx, "breakpoint-add");
            bp_click(cx, "breakpoint-kind");
            bp_click(cx, index);
            bp_click(cx, "breakpoint-submit");
            bp_wait(&fx.entity, cx, "created watchpoint", &|view, cx| {
                breakpoints_of(view, cx, target).is_some_and(|list| {
                    list.breakpoints
                        .iter()
                        .any(|bp| bp.kind == kind && bp.address == address)
                })
            });
        }
    }

    #[test]
    #[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
    fn reset_expires_open_memory_and_breakpoint_forms() {
        let (fx, cx) = open_breakpoint_fixture();
        open_breakpoint_manager(&fx, cx);
        reset_expires_forms(&fx, cx);
    }

    #[test]
    #[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
    fn debugger_panels_load_after_reset() {
        let (fx, cx) = open_breakpoint_fixture();
        open_breakpoint_manager(&fx, cx);
        reset_expires_forms(&fx, cx);
        for (panel, key) in [
            (Panel::States, "movie"),
            (Panel::Timeline, "subscriptions"),
            (Panel::Threads, "processes"),
        ] {
            cx.update(|_, cx| fx.entity.update(cx, |view, cx| show_panel(view, panel, cx)));
            bp_wait(&fx.entity, cx, "desktop debugger panel", &|view, cx| {
                inspection_of(view, cx).as_ref().is_some_and(|snapshot| {
                    snapshot.panel == panel
                        && snapshot
                            .view
                            .data
                            .as_ref()
                            .is_some_and(|data| data.get(key).is_some())
                })
            });
            match panel {
                Panel::States => bp_click(cx, "snapshots-edit"),
                Panel::Timeline => bp_click(cx, "event-filters"),
                _ => {}
            }
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert!(
                cx.debug_bounds(match panel {
                    Panel::States => "rewind-configure",
                    Panel::Timeline => "event-category",
                    _ => "kernel-deadlocks",
                })
                .is_some(),
                "panel {panel:?} renders its signature control"
            );
        }
    }

    #[test]
    #[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
    fn guest_tools_run_and_worker_stops_after_reset() {
        let (fx, cx) = open_breakpoint_fixture();
        open_breakpoint_manager(&fx, cx);
        let replacement = reset_expires_forms(&fx, cx);
        crate::lotus_window::palette_tests::tests::exercise_guest_tools(
            &fx.entity,
            cx,
            &replacement,
        );
        let target = fx.target.clone();
        cx.update(|_, cx| {
            fx.entity
                .update(cx, |view, _| view.send(Command::Stop(target.id.clone())));
        });
        bp_wait(&fx.entity, cx, "worker stop", &|view, _| {
            target.resolve(&view.host.sessions).is_none()
        });
    }
}
