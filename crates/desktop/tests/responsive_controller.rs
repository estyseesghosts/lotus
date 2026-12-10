//! The desktop loop stays responsive while one worker stalls (#21), against
//! `lotus-mock-native` child processes, found next to this test's profile directory
//! (`cargo test --workspace` builds it) or at `LOTUS_MOCK_NATIVE`.
#![expect(
    clippy::too_many_lines,
    reason = "acceptance scenarios stay under S03's 120-line test limit"
)]
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use lotus_desktop::desktop_controller::{Command, DebugStatus, DesktopController, McpMode, Update};
use lotus_protocol::envelope::SessionUuid;
use lotus_session::supervisor::{HostConfig, SessionKind};

mod common;
use common::mock_worker;

fn wait(controller: &DesktopController, what: &str, predicate: impl Fn(&Update) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if predicate(&controller.latest.lock().expect("snapshot")) {
            return;
        }
        assert!(Instant::now() < deadline, "deadline waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn ticks(controller: &DesktopController) -> u64 {
    controller.host().frontend_metrics()["ticks"]
        .as_u64()
        .unwrap_or(0)
}

/// Live controller fixture (G3): a started desktop controller over a
/// mock host with `count` playing sessions.
struct ResponsiveFixture {
    base: PathBuf,
    controller: DesktopController,
    ids: Vec<String>,
}

fn open_responsive(count: usize) -> ResponsiveFixture {
    let base = std::env::temp_dir().join(format!("lotus-responsive-{}", SessionUuid::generate()));
    std::fs::create_dir_all(&base).expect("base");
    let content = base.join("demo.3dsx");
    std::fs::write(&content, b"3DSX").expect("content");
    let mut config = HostConfig::new(mock_worker(), base.join("store"));
    config.allow_control = true;
    config.assets = BTreeMap::from([("demo".into(), content)]);
    let controller = DesktopController::start(config, McpMode::Off).expect("controller");
    for _ in 0..count {
        controller
            .commands
            .send(Command::Create {
                kind: SessionKind::Secondary { parent: None },
                asset: Some("demo".into()),
            })
            .expect("create");
    }
    wait(&controller, "playing sessions", |update| {
        update.sessions.len() == count && update.sessions.iter().all(|s| s.telemetry.playing)
    });
    let ids: Vec<String> = {
        let update = controller.latest.lock().expect("snapshot");
        update.sessions.iter().map(|s| s.info.id.clone()).collect()
    };
    ResponsiveFixture {
        base,
        controller,
        ids,
    }
}

fn close_responsive(fx: ResponsiveFixture) {
    drop(fx.controller);
    common::remove_dir_if_present(fx.base);
}

fn send_command(fx: &ResponsiveFixture, command: Command) {
    fx.controller.commands.send(command).expect("command");
}

fn session_target(
    controller: &DesktopController,
    id: &str,
) -> lotus_desktop::inspection::SessionTarget {
    let summary = controller
        .host()
        .session_registry()
        .summary(id)
        .expect("summary");
    lotus_desktop::inspection::SessionTarget {
        id: summary.info.id,
        created_unix_ms: summary.info.created_unix_ms,
        epoch: summary.telemetry.epoch,
    }
}

fn send_debug(
    controller: &DesktopController,
    target: &lotus_desktop::inspection::SessionTarget,
    panel: lotus_desktop::inspection::Panel,
    command: lotus_protocol::debug::DebugCommand,
) {
    controller
        .commands
        .send(Command::DebugAt {
            target: target.clone(),
            panel,
            command,
        })
        .expect("debug command");
}

/// Stall session A (selected, inspector on) until its slow reply is named.
fn stall_selected_a(fx: &ResponsiveFixture) {
    use std::sync::atomic::Ordering;
    send_command(fx, Command::Select(fx.ids[0].clone()));
    fx.controller.inspector.store(true, Ordering::Release);
    let a = fx.ids[0].clone();
    wait(&fx.controller, "a selected", |update| update.selected == a);
    std::fs::write(root(&fx.base, &a).join("mock-stall-ms"), "4000").expect("stall");
    // The stalled reply now holds A; inspector and preview requests for A queue behind it.
    std::thread::sleep(Duration::from_millis(1300));
    wait(&fx.controller, "the slow operation to be named", |update| {
        !update.waiting.is_empty()
    });
}

#[test]
fn next_selection_answers_promptly_during_a_stall() {
    use lotus_desktop::inspection::Panel;
    use lotus_protocol::debug::DebugCommand;
    let fx = open_responsive(2);
    stall_selected_a(&fx);
    let a_target = session_target(&fx.controller, &fx.ids[0]);
    let b_target = session_target(&fx.controller, &fx.ids[1]);
    send_debug(
        &fx.controller,
        &a_target,
        Panel::Settings,
        DebugCommand::SettingsList {
            offset: 0,
            limit: 32,
        },
    );
    let started = Instant::now();
    send_command(&fx, Command::Select(fx.ids[1].clone()));
    send_command(&fx, Command::Pause(fx.ids[1].clone()));
    let b = fx.ids[1].clone();
    wait(&fx.controller, "b selected and paused", |update| {
        update.selected == b
            && update
                .sessions
                .iter()
                .any(|s| s.info.id == b && !s.telemetry.playing)
    });
    send_debug(
        &fx.controller,
        &b_target,
        Panel::Settings,
        DebugCommand::SettingsList {
            offset: 0,
            limit: 32,
        },
    );
    send_debug(
        &fx.controller,
        &b_target,
        Panel::Breakpoints,
        DebugCommand::Breakpoints,
    );
    wait(
        &fx.controller,
        "B's independent panel results during A's stall",
        |update| {
            let running_a = update.debug_requests().any(|request| {
                request.target == a_target && matches!(request.status, DebugStatus::Running)
            });
            let settings_b = update.debug_result(Panel::Settings).is_some_and(|request| {
                request.target == b_target && matches!(request.status, DebugStatus::Finished { .. })
            });
            let breakpoints_b = update
                .debug_result(Panel::Breakpoints)
                .is_some_and(|request| {
                    request.target == b_target
                        && matches!(
                            request.status,
                            DebugStatus::Failed {
                                kind: std::io::ErrorKind::Unsupported,
                                ..
                            }
                        )
                });
            running_a && settings_b && breakpoints_b && update.error.is_empty()
        },
    );
    let responded = started.elapsed();
    assert!(
        responded < Duration::from_millis(500),
        "B answered promptly during A's stall: {responded:?}"
    );
    close_responsive(fx);
}

#[test]
fn window_keeps_publishing_during_a_stall() {
    use lotus_desktop::inspection::Panel;
    use lotus_protocol::debug::DebugCommand;
    let fx = open_responsive(2);
    stall_selected_a(&fx);
    let a_target = session_target(&fx.controller, &fx.ids[0]);
    let b_target = session_target(&fx.controller, &fx.ids[1]);
    send_debug(
        &fx.controller,
        &a_target,
        Panel::Settings,
        DebugCommand::SettingsList {
            offset: 0,
            limit: 32,
        },
    );
    let started = Instant::now();
    let before = ticks(&fx.controller);
    send_command(&fx, Command::Select(fx.ids[1].clone()));
    send_command(&fx, Command::Pause(fx.ids[1].clone()));
    let b = fx.ids[1].clone();
    wait(&fx.controller, "b selected and paused", |update| {
        update.selected == b
            && update
                .sessions
                .iter()
                .any(|s| s.info.id == b && !s.telemetry.playing)
    });
    send_debug(
        &fx.controller,
        &b_target,
        Panel::Settings,
        DebugCommand::SettingsList {
            offset: 0,
            limit: 32,
        },
    );
    send_debug(
        &fx.controller,
        &b_target,
        Panel::Breakpoints,
        DebugCommand::Breakpoints,
    );
    wait(
        &fx.controller,
        "B's independent panel results during A's stall",
        |update| {
            let running_a = update.debug_requests().any(|request| {
                request.target == a_target && matches!(request.status, DebugStatus::Running)
            });
            let settings_b = update.debug_result(Panel::Settings).is_some_and(|request| {
                request.target == b_target && matches!(request.status, DebugStatus::Finished { .. })
            });
            let breakpoints_b = update
                .debug_result(Panel::Breakpoints)
                .is_some_and(|request| {
                    request.target == b_target
                        && matches!(
                            request.status,
                            DebugStatus::Failed {
                                kind: std::io::ErrorKind::Unsupported,
                                ..
                            }
                        )
                });
            running_a && settings_b && breakpoints_b && update.error.is_empty()
        },
    );
    std::thread::sleep(Duration::from_millis(500));
    let published = ticks(&fx.controller) - before;
    let window = started.elapsed();
    eprintln!(
        "{published} publications in {window:?} during the stall; {}",
        fx.controller.host().frontend_metrics()
    );
    // The target is one per 33 ms (fewer on a loaded host, Windows timers round sleeps up);
    // a loop awaiting A would publish none until A answers 2.7 s later.
    assert!(published >= 5, "{published} publications during the stall");
    close_responsive(fx);
}

#[test]
fn late_a_inspection_dropped_not_published_under_b() {
    use lotus_desktop::inspection::Panel;
    use lotus_protocol::debug::DebugCommand;
    let fx = open_responsive(2);
    stall_selected_a(&fx);
    let a_target = session_target(&fx.controller, &fx.ids[0]);
    send_debug(
        &fx.controller,
        &a_target,
        Panel::Settings,
        DebugCommand::SettingsList {
            offset: 0,
            limit: 32,
        },
    );
    send_command(&fx, Command::Select(fx.ids[1].clone()));
    // After A answers, its late inspector result must not appear under B.
    std::thread::sleep(Duration::from_millis(3500));
    let update = fx.controller.latest.lock().expect("snapshot");
    if let Some(snapshot) = &update.inspection {
        assert_eq!(
            snapshot.target.as_ref().map(|target| &target.id),
            Some(&fx.ids[1]),
            "stale inspection from A published under B"
        );
    }
    let metrics = fx.controller.host().frontend_metrics();
    assert!(
        metrics["stale_dropped"].as_u64().unwrap_or(0) >= 1,
        "late A result was dropped as stale: {metrics}"
    );
    drop(update);
    close_responsive(fx);
}
fn root(base: &std::path::Path, id: &str) -> PathBuf {
    base.join("store")
        .canonicalize()
        .expect("store")
        .join("scratch")
        .join(id)
}

#[test]
fn cancelling_a_debug_request_drains_issued_work_and_skips_queued_writes() {
    use lotus_desktop::inspection::{Panel, SessionTarget};
    use lotus_protocol::debug::{DebugCommand, SettingValue};

    let base = std::env::temp_dir().join(format!("lotus-debug-cancel-{}", SessionUuid::generate()));
    std::fs::create_dir_all(&base).unwrap();
    let content = base.join("demo.3dsx");
    std::fs::write(&content, b"3DSX").unwrap();
    let mut config = HostConfig::new(mock_worker(), base.join("store"));
    config.allow_control = true;
    config.assets = BTreeMap::from([("demo".into(), content)]);
    let controller = DesktopController::start(config, McpMode::Off).unwrap();
    controller
        .commands
        .send(Command::Create {
            kind: SessionKind::Secondary { parent: None },
            asset: Some("demo".into()),
        })
        .unwrap();
    wait(&controller, "loaded worker", |update| {
        update.sessions.iter().any(|s| s.telemetry.playing)
    });
    let summary = controller.latest.lock().unwrap().sessions[0].clone();
    let target = SessionTarget {
        id: summary.info.id,
        created_unix_ms: summary.info.created_unix_ms,
        epoch: summary.telemetry.epoch,
    };
    let stall = root(&base, &target.id).join("mock-stall-ms");
    std::fs::write(&stall, "2000 debug").unwrap();
    for (panel, value) in [(Panel::Settings, false), (Panel::Result, true)] {
        controller
            .commands
            .send(Command::DebugAt {
                target: target.clone(),
                panel,
                command: DebugCommand::SettingsSet {
                    name: "use_hw_shader".into(),
                    value: SettingValue::Boolean(value),
                },
            })
            .unwrap();
        if panel == Panel::Settings {
            wait(&controller, "first write issued to worker", |_| {
                !stall.exists()
            });
        }
    }
    wait(&controller, "two requests registered", |update| {
        update
            .debug_requests()
            .filter(|request| matches!(request.status, DebugStatus::Running))
            .count()
            == 2
    });
    let [issued, queued]: [u64; 2] = controller
        .latest
        .lock()
        .unwrap()
        .debug_requests()
        .map(|request| request.id)
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    for id in [queued, issued] {
        controller.commands.send(Command::CancelDebug(id)).unwrap();
    }
    wait(&controller, "both cancellation outcomes", |update| {
        update.debug_requests().all(|request| {
            matches!(
                request.status,
                DebugStatus::Cancelled { dispatched } if dispatched == (request.id == issued)
            )
        })
    });
    // A probe issued after cancellation can run once the first reply drains. The
    // first write still took effect and the queued second write never reached the mock.
    controller
        .commands
        .send(Command::DebugAt {
            target,
            panel: Panel::Settings,
            command: DebugCommand::SettingsList {
                offset: 0,
                limit: 32,
            },
        })
        .unwrap();
    wait(&controller, "settings probe finished", |update| {
        update
            .debug_requests()
            .any(|request| request.id > queued && !matches!(request.status, DebugStatus::Running))
    });
    {
        let update = controller.latest.lock().unwrap();
        let request = update.debug_requests().next_back().unwrap();
        let DebugStatus::Finished { view, .. } = &request.status else {
            panic!("settings probe: {:?}", request.status);
        };
        let setting = view
            .rows
            .iter()
            .find(|row| row.key.ends_with(".name") && row.value == "\"use_hw_shader\"")
            .expect("issued write survived");
        let value_key = format!("{}.value", setting.key.strip_suffix(".name").unwrap());
        assert!(
            view.rows
                .iter()
                .any(|row| row.key == value_key && row.value == "false"),
            "queued write must not change the value: {:?}",
            view.rows
        );
    }
    drop(controller);
    common::remove_dir_if_present(base);
}

/// Reset keeps the session ID but starts a new guest epoch. A cached static
/// panel must disappear before the next request, rather than becoming new-guest data.
#[test]
fn reset_invalidates_cached_inspection_without_waiting_for_a_replacement_panel() {
    use lotus_desktop::inspection::{InspectionSelection, Panel};
    let base = std::env::temp_dir().join(format!(
        "lotus-inspection-epoch-{}",
        SessionUuid::generate()
    ));
    std::fs::create_dir_all(&base).unwrap();
    let content = base.join("demo.3dsx");
    std::fs::write(&content, b"3DSX").unwrap();
    let mut config = HostConfig::new(mock_worker(), base.join("store"));
    config.allow_control = true;
    config.assets = BTreeMap::from([("demo".into(), content)]);
    let controller = DesktopController::start(config, McpMode::Off).unwrap();
    controller
        .commands
        .send(Command::Create {
            kind: SessionKind::Secondary { parent: None },
            asset: Some("demo".into()),
        })
        .unwrap();
    wait(&controller, "created session", |u| !u.selected.is_empty());
    let id = controller.latest.lock().unwrap().selected.clone();
    controller
        .commands
        .send(Command::Pause(id.clone()))
        .unwrap();
    controller.select_inspection(InspectionSelection::first_page(Panel::Memory));
    controller.inspector.store(true, Ordering::Release);
    wait(&controller, "initial memory snapshot", |u| {
        u.inspection.as_ref().is_some_and(|snapshot| {
            snapshot.target.as_ref().is_some_and(|t| t.id == id) && snapshot.panel == Panel::Memory
        })
    });
    let before = controller
        .latest
        .lock()
        .unwrap()
        .inspection
        .as_ref()
        .unwrap()
        .target
        .clone()
        .unwrap();
    // Result has no polling command. No replacement can hide a stale cache.
    controller.select_inspection(InspectionSelection::first_page(Panel::Result));
    controller
        .commands
        .send(Command::Reset(id.clone()))
        .unwrap();
    wait(&controller, "new guest epoch", |u| {
        u.sessions
            .iter()
            .any(|s| s.info.id == id && s.telemetry.epoch != before.epoch)
    });
    {
        let update = controller.latest.lock().unwrap();
        assert!(update.inspection.is_none(), "old epoch remained published");
        assert!(update
            .registers
            .as_ref()
            .is_none_or(|snapshot| snapshot.target.epoch != before.epoch));
    }
    controller
        .commands
        .send(Command::DebugAt {
            target: before.clone(),
            panel: Panel::Result,
            command: lotus_protocol::debug::DebugCommand::Advance { frames: 1 },
        })
        .unwrap();
    wait(&controller, "stale mutation refused", |update| {
        update.debug_requests().any(|request| {
            request.target == before && matches!(request.status, DebugStatus::Expired)
        })
    });
    controller.select_inspection(InspectionSelection::first_page(Panel::Memory));
    wait(&controller, "new memory snapshot", |u| {
        u.inspection.as_ref().is_some_and(|snapshot| {
            snapshot.target.as_ref().is_some_and(|t| {
                t.id == id && t.epoch != before.epoch && t.resolve(&u.sessions).is_some()
            })
        })
    });
    drop(controller);
    assert!(base.is_absolute() && base.starts_with(std::env::temp_dir()));
    std::fs::remove_dir_all(base).unwrap();
}

/// lotus#45: with A's preview and inspector exchanges stalled, B's first preview and
/// inspection arrive without waiting for A, and A's late replies never appear as B's.
/// Stall A's next capture for 5 s (selected, inspector on, live preview
/// of A already published).
fn stall_preview_a(fx: &ResponsiveFixture) {
    use std::sync::atomic::Ordering;
    fx.controller.inspector.store(true, Ordering::Release);
    let a = fx.ids[0].clone();
    send_command(fx, Command::Select(a.clone()));
    wait(&fx.controller, "a live preview of A", |update| {
        update.previews.contains_key(&a)
    });
    // A's next capture stalls 5 s; its preview task holds the exchange.
    std::fs::write(root(&fx.base, &a).join("mock-stall-ms"), "5000 capture").expect("stall");
    let deadline = Instant::now() + Duration::from_secs(3);
    while !fx.controller.host().frontend_metrics()["pending"]
        .as_array()
        .is_some_and(|pending| {
            pending.iter().any(|op| {
                op["kind"] == "preview"
                    && op["session"] == a.as_str()
                    && op["age_ms"].as_f64().unwrap_or(0.0) > 200.0
            })
        })
    {
        assert!(
            Instant::now() < deadline,
            "A's preview never stalled: {}",
            fx.controller.host().frontend_metrics()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn next_selection_preview_and_inspection_answer_during_a_stall() {
    let fx = open_responsive(2);
    stall_preview_a(&fx);
    let b = fx.ids[1].clone();
    let started = Instant::now();
    send_command(&fx, Command::Select(b.clone()));
    wait(&fx.controller, "B's first preview", |update| {
        update.previews.contains_key(&b)
    });
    let preview_latency = started.elapsed();
    wait(&fx.controller, "B's first inspection", |update| {
        update.inspection.as_ref().is_some_and(|snapshot| {
            snapshot
                .target
                .as_ref()
                .is_some_and(|target| target.id == b)
        })
    });
    let inspection_latency = started.elapsed();
    eprintln!(
        "B preview {preview_latency:?}, inspection {inspection_latency:?}; {}",
        fx.controller.host().frontend_metrics()
    );
    // A 5 s stall on A; a loop awaiting A would take ~4.8 s here.
    assert!(
        preview_latency < Duration::from_millis(1000),
        "B preview answered promptly during A's stall: {preview_latency:?}"
    );
    assert!(
        inspection_latency < Duration::from_millis(1000),
        "B inspection answered promptly during A's stall: {inspection_latency:?}"
    );
    close_responsive(fx);
}

#[test]
fn reselection_never_duplicates_a_pending_exchange_kind() {
    let fx = open_responsive(2);
    stall_preview_a(&fx);
    let a = fx.ids[0].clone();
    // A -> B -> A -> B while A is still stalled: never a second exchange of a kind on A.
    for target in [&fx.ids[0], &fx.ids[1], &fx.ids[0], &fx.ids[1]] {
        send_command(&fx, Command::Select(target.clone()));
        std::thread::sleep(Duration::from_millis(60));
        let metrics = fx.controller.host().frontend_metrics();
        for kind in ["preview", "inspection", "registers"] {
            let on_a = metrics["pending"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|op| op["kind"] == kind && op["session"] == a.as_str())
                .count();
            assert!(on_a <= 1, "{kind}: {metrics}");
        }
    }
    close_responsive(fx);
}

#[test]
fn late_a_results_dropped_and_no_operation_leaks() {
    let fx = open_responsive(2);
    stall_preview_a(&fx);
    let (a, b) = (fx.ids[0].clone(), fx.ids[1].clone());
    send_command(&fx, Command::Select(b.clone()));
    // After A answers, its result is dropped: everything shown is B's.
    std::thread::sleep(Duration::from_millis(5500));
    {
        let update = fx.controller.latest.lock().expect("snapshot");
        assert_eq!(update.selected, b, "selection stays on B after A answers");
        assert!(
            !update.previews.contains_key(&a),
            "A's late preview shown after A left the view"
        );
        if let Some(snapshot) = &update.inspection {
            assert_eq!(
                snapshot.target.as_ref().map(|target| &target.id),
                Some(&b),
                "late A inspection published under B"
            );
        }
    }
    let metrics = fx.controller.host().frontend_metrics();
    assert!(
        metrics["stale_dropped"].as_u64().unwrap_or(0) >= 1,
        "late A result dropped as stale: {metrics}"
    );
    assert!(
        metrics["pending"]
            .as_array()
            .unwrap()
            .iter()
            .all(|op| op["age_ms"].as_f64().unwrap_or(0.0) < 2000.0),
        "leaked operation: {metrics}"
    );
    close_responsive(fx);
}

#[test]
fn newest_inspection_selection_wins_after_stall() {
    use lotus_desktop::inspection::{InspectionSelection, Panel};
    let fx = open_responsive(2);
    stall_preview_a(&fx);
    let b = fx.ids[1].clone();
    send_command(&fx, Command::Select(b.clone()));
    wait(&fx.controller, "B's first inspection", |update| {
        update.inspection.as_ref().is_some_and(|snapshot| {
            snapshot
                .target
                .as_ref()
                .is_some_and(|target| target.id == b)
        })
    });
    // F4: back-to-back selections coalesce to the newest through the
    // watch channel; once Cpu publishes, the superseded Memory
    // selection never appears.
    fx.controller
        .select_inspection(InspectionSelection::first_page(Panel::Memory));
    fx.controller
        .select_inspection(InspectionSelection::first_page(Panel::Cpu));
    wait(&fx.controller, "newest selection published", |update| {
        update.inspection.as_ref().is_some_and(|snapshot| {
            snapshot.panel == Panel::Cpu
                && snapshot
                    .target
                    .as_ref()
                    .is_some_and(|target| target.id == b)
        })
    });
    let watch_until = Instant::now() + Duration::from_millis(600);
    while Instant::now() < watch_until {
        let update = fx.controller.latest.lock().expect("snapshot");
        if let Some(snapshot) = &update.inspection {
            assert_ne!(
                snapshot.panel,
                Panel::Memory,
                "superseded Memory selection published after Cpu"
            );
            assert_eq!(
                snapshot.target.as_ref().map(|target| &target.id),
                Some(&b),
                "Cpu snapshot still targets B"
            );
        }
        drop(update);
        std::thread::sleep(Duration::from_millis(20));
    }
    close_responsive(fx);
}
/// lotus#65: both tiles of a split get their own previews. With A's capture stalled 5 s,
/// B's preview keeps advancing; selecting A does not collapse the split; untiling A
/// leaves both workers running and A's late preview is never published.
#[test]
fn tiled_sessions_preview_independently_while_one_stalls() {
    use lotus_session::workspace::{Layout, Operation};
    let base = std::env::temp_dir().join(format!("lotus-tiles-{}", SessionUuid::generate()));
    std::fs::create_dir_all(&base).expect("base");
    let content = base.join("demo.3dsx");
    std::fs::write(&content, b"3DSX").expect("content");
    let mut config = HostConfig::new(mock_worker(), base.join("store"));
    config.allow_control = true;
    config.assets = BTreeMap::from([("demo".into(), content)]);
    let controller = DesktopController::start(config, McpMode::Off).expect("controller");
    for _ in 0..2 {
        controller
            .commands
            .send(Command::Create {
                kind: SessionKind::Secondary { parent: None },
                asset: Some("demo".into()),
            })
            .expect("create");
    }
    wait(&controller, "two playing sessions", |update| {
        update.sessions.len() == 2 && update.sessions.iter().all(|s| s.telemetry.playing)
    });
    let ids: Vec<String> = {
        let update = controller.latest.lock().expect("snapshot");
        update.sessions.iter().map(|s| s.info.id.clone()).collect()
    };
    let (a, b) = (ids[0].clone(), ids[1].clone());
    controller
        .commands
        .send(Command::Workspace(Operation::Tile {
            first: a.clone(),
            second: b.clone(),
            axis: None,
            ratio: None,
            screens: None,
        }))
        .expect("tile");
    wait(&controller, "a split of A and B", |update| {
        update.workspace.layout.visible() == [a.as_str(), b.as_str()]
    });
    wait(&controller, "previews of both tiles", |update| {
        update.previews.contains_key(&a) && update.previews.contains_key(&b)
    });

    std::fs::write(root(&base, &a).join("mock-stall-ms"), "5000 capture").expect("stall");
    let deadline = Instant::now() + Duration::from_secs(3);
    while !controller.host().frontend_metrics()["pending"]
        .as_array()
        .is_some_and(|pending| {
            pending.iter().any(|op| {
                op["kind"] == "preview"
                    && op["session"] == a.as_str()
                    && op["age_ms"].as_f64().unwrap_or(0.0) > 200.0
            })
        })
    {
        assert!(Instant::now() < deadline, "A's preview never stalled");
        std::thread::sleep(Duration::from_millis(20));
    }
    let sequence = |id: &str| controller.latest.lock().expect("snapshot").previews[id].sequence;
    let (a_before, b_before) = (sequence(&a), sequence(&b));
    controller
        .commands
        .send(Command::Select(a.clone()))
        .expect("select a");
    std::thread::sleep(Duration::from_millis(1000));
    let (a_after, b_after) = (sequence(&a), sequence(&b));
    eprintln!(
        "B previews during A's stall: {}; {}",
        b_after - b_before,
        controller.host().frontend_metrics()
    );
    assert_eq!(
        a_after, a_before,
        "A published while its capture was stalled"
    );
    // About 30 per second at the 33 ms tick; one stalled tile would give none if it blocked.
    assert!(
        b_after - b_before >= 5,
        "B advanced {} times",
        b_after - b_before
    );
    {
        let update = controller.latest.lock().expect("snapshot");
        assert_eq!(update.selected, a);
        assert!(
            matches!(update.workspace.layout, Layout::Split { .. }),
            "selection collapsed the split"
        );
    }

    controller
        .commands
        .send(Command::Workspace(Operation::Untile {
            keep: Some(b.clone()),
        }))
        .expect("untile");
    controller
        .commands
        .send(Command::Select(b.clone()))
        .expect("select b");
    wait(&controller, "B alone", |update| {
        update.workspace.layout.visible() == [b.as_str()]
    });
    // A answers its stalled capture after it left the view; that preview is dropped.
    std::thread::sleep(Duration::from_millis(5000));
    {
        let update = controller.latest.lock().expect("snapshot");
        assert!(
            !update.previews.contains_key(&a),
            "A's late preview published"
        );
        assert!(update.previews.contains_key(&b));
        assert_eq!(update.sessions.len(), 2, "untiling stopped a worker");
        assert!(update.sessions.iter().all(|s| s.telemetry.playing));
    }
    drop(controller);
    common::remove_dir_if_present(base);
}

/// lotus#71: a tile's inspector targets that tile's session without selecting it, follows
/// it through a swap, and returns to the selection once the tile leaves the split.
/// Split A|B with the tile inspector showing B (selection still A).
fn tile_inspect_b(fx: &ResponsiveFixture) {
    use lotus_session::workspace::Operation;
    use std::sync::atomic::Ordering;
    let (a, b) = (fx.ids[0].clone(), fx.ids[1].clone());
    send_command(fx, Command::Select(a.clone()));
    // Outside a split a tile request is ignored: the inspector follows the selection.
    // Waiting for that fact also synchronizes the selection before the Tile op.
    send_command(fx, Command::Inspect(Some(b.clone())));
    wait(&fx.controller, "inspector on the selection", |update| {
        update.inspected == a && update.inspect_tile.is_none()
    });
    send_command(
        fx,
        Command::Workspace(Operation::Tile {
            first: a.clone(),
            second: b.clone(),
            axis: None,
            ratio: None,
            screens: None,
        }),
    );
    wait(&fx.controller, "a split of A and B", |update| {
        update.workspace.layout.visible() == [a.as_str(), b.as_str()]
    });
    fx.controller.inspector.store(true, Ordering::Release);
    send_command(fx, Command::Inspect(Some(b.clone())));
    wait(
        &fx.controller,
        "B's inspection while A stays selected",
        |update| {
            update.inspected == b
                && update.inspection.as_ref().is_some_and(|snapshot| {
                    snapshot
                        .target
                        .as_ref()
                        .is_some_and(|target| target.id == b)
                })
        },
    );
}

#[test]
fn tile_inspector_request_outside_split_is_ignored() {
    let fx = open_responsive(2);
    let (a, b) = (fx.ids[0].clone(), fx.ids[1].clone());
    send_command(&fx, Command::Select(a.clone()));
    // Outside a split a tile request is ignored: the inspector follows the selection.
    send_command(&fx, Command::Inspect(Some(b.clone())));
    wait(&fx.controller, "inspector on the selection", |update| {
        update.inspected == a && update.inspect_tile.is_none()
    });
    assert_eq!(
        fx.controller.latest.lock().expect("snapshot").inspected,
        a,
        "inspector stayed on the selection outside a split"
    );
    close_responsive(fx);
}

#[test]
fn tile_inspector_follows_b_while_a_stays_selected() {
    let fx = open_responsive(2);
    tile_inspect_b(&fx);
    assert_eq!(
        fx.controller.latest.lock().expect("snapshot").selected,
        fx.ids[0],
        "selection stayed on A while the tile inspector showed B"
    );
    close_responsive(fx);
}

#[test]
fn inspector_follows_its_session_through_swap() {
    use lotus_session::workspace::Operation;
    let fx = open_responsive(2);
    tile_inspect_b(&fx);
    let (a, b) = (fx.ids[0].clone(), fx.ids[1].clone());
    send_command(&fx, Command::Workspace(Operation::Swap));
    wait(&fx.controller, "the swapped split", |update| {
        update.workspace.layout.visible() == [b.as_str(), a.as_str()]
    });
    std::thread::sleep(Duration::from_millis(300));
    let update = fx.controller.latest.lock().expect("snapshot");
    assert_eq!(
        update.inspected, b,
        "the inspector follows its session, not the tile slot"
    );
    assert_eq!(update.selected, a, "selection unchanged by the swap");
    drop(update);
    close_responsive(fx);
}

#[test]
fn stale_workspace_drop_is_refused_without_moving_anything() {
    use lotus_session::workspace::Operation;
    let fx = open_responsive(2);
    tile_inspect_b(&fx);
    let (a, b) = (fx.ids[0].clone(), fx.ids[1].clone());
    let before_swap = fx
        .controller
        .latest
        .lock()
        .expect("snapshot")
        .workspace
        .revision;
    send_command(&fx, Command::Workspace(Operation::Swap));
    wait(&fx.controller, "the swapped split", |update| {
        update.workspace.layout.visible() == [b.as_str(), a.as_str()]
    });
    let current_revision = fx
        .controller
        .latest
        .lock()
        .expect("snapshot")
        .workspace
        .revision;
    send_command(
        &fx,
        Command::WorkspaceAt(
            Operation::Untile {
                keep: Some(b.clone()),
            },
            before_swap,
        ),
    );
    wait(&fx.controller, "stale desktop drop refused", |update| {
        update.error.contains("workspace changed")
    });
    let update = fx.controller.latest.lock().expect("snapshot");
    assert_eq!(
        update.workspace.revision, current_revision,
        "stale drop left the revision alone"
    );
    assert_eq!(update.selected, a, "selection unchanged by the stale drop");
    assert_eq!(
        update.inspect_tile.as_deref(),
        Some(b.as_str()),
        "tile inspector unchanged by the stale drop"
    );
    drop(update);
    close_responsive(fx);
}

#[test]
fn untile_closes_tile_inspector_and_restores_a_inspection() {
    use lotus_session::workspace::{Layout, Operation};
    let fx = open_responsive(2);
    tile_inspect_b(&fx);
    let (a, b) = (fx.ids[0].clone(), fx.ids[1].clone());
    send_command(&fx, Command::Workspace(Operation::Swap));
    wait(&fx.controller, "the swapped split", |update| {
        update.workspace.layout.visible() == [b.as_str(), a.as_str()]
    });
    send_command(&fx, Command::Select(b.clone()));
    wait(&fx.controller, "B selected in the split", |update| {
        update.selected == b && update.workspace.focused_session() == Some(b.as_str())
    });
    // Selection may move split focus, so read the revision after it settles.
    let current_revision = fx
        .controller
        .latest
        .lock()
        .expect("snapshot")
        .workspace
        .revision;
    send_command(
        &fx,
        Command::WorkspaceAt(
            Operation::Untile {
                keep: Some(a.clone()),
            },
            current_revision,
        ),
    );
    wait(
        &fx.controller,
        "B's inspector closed with its tile",
        |update| {
            matches!(update.workspace.layout, Layout::Single { .. })
                && update.inspect_tile.is_none()
                && update.selected == a
                && update.inspected == a
        },
    );
    wait(&fx.controller, "A's inspection after B left", |update| {
        update.inspection.as_ref().is_some_and(|snapshot| {
            snapshot
                .target
                .as_ref()
                .is_some_and(|target| target.id == a)
        })
    });
    let update = fx.controller.latest.lock().expect("snapshot");
    assert!(
        update.sessions.iter().all(|s| s.telemetry.playing),
        "a worker stopped"
    );
    drop(update);
    close_responsive(fx);
}
/// An MCP `single` survives the desktop's selection sync until the user selects again (#112).
#[test]
fn an_mcp_single_view_is_not_reverted_by_the_selection() {
    use lotus_session::telemetry::Actor;
    use lotus_session::workspace::Operation;
    let base = std::env::temp_dir().join(format!("lotus-msingle-{}", SessionUuid::generate()));
    std::fs::create_dir_all(&base).expect("base");
    let content = base.join("demo.3dsx");
    std::fs::write(&content, b"3DSX").expect("content");
    let mut config = HostConfig::new(mock_worker(), base.join("store"));
    config.allow_control = true;
    config.assets = BTreeMap::from([("demo".into(), content)]);
    let controller = DesktopController::start(config, McpMode::Off).expect("controller");
    for _ in 0..2 {
        controller
            .commands
            .send(Command::Create {
                kind: SessionKind::Secondary { parent: None },
                asset: Some("demo".into()),
            })
            .expect("create");
    }
    // A create selects its session when it finishes; wait for both.
    wait(&controller, "two sessions created", |update| {
        update.sessions.len() == 2 && update.pending == 0
    });
    let ids: Vec<String> = {
        let update = controller.latest.lock().expect("snapshot");
        update.sessions.iter().map(|s| s.info.id.clone()).collect()
    };
    let (a, b) = (ids[0].clone(), ids[1].clone());
    // Show B first: A may already be shown by its create, and then "A shown" could pass
    // before Select(A) is consumed, leaving its reveal to fire after the MCP change.
    controller
        .commands
        .send(Command::Select(b.clone()))
        .expect("select");
    wait(&controller, "B shown", |update| {
        update.selected == b && update.workspace.layout.visible() == [b.as_str()]
    });
    controller
        .commands
        .send(Command::Select(a.clone()))
        .expect("select");
    wait(&controller, "A shown", |update| {
        update.selected == a && update.workspace.layout.visible() == [a.as_str()]
    });
    let host = controller.host();
    let revision = host.workspace_authority().workspace().snapshot.revision;
    let committed = host
        .workspace_authority()
        .update_workspace(
            &Operation::Single { session: b.clone() },
            Some(revision),
            Actor::Mcp,
            host.session_registry(),
            host.config().allows_control(),
        )
        .expect("single(B)");
    let start = ticks(&controller);
    let deadline = Instant::now() + Duration::from_secs(10);
    while ticks(&controller) < start + 10 {
        assert!(Instant::now() < deadline, "the loop stopped ticking");
        std::thread::sleep(Duration::from_millis(10));
    }
    let status = host.workspace_authority().workspace().snapshot;
    assert_eq!(
        status.layout.visible(),
        [b.as_str()],
        "reverted to the selection"
    );
    assert_eq!(
        status.revision, committed.revision,
        "needless revision bump"
    );
    {
        let update = controller.latest.lock().expect("snapshot");
        assert_eq!(
            update.selected, a,
            "the workspace never changes the selection"
        );
        assert_eq!(update.workspace.layout.visible(), [b.as_str()]);
    }
    controller
        .commands
        .send(Command::Select(a.clone()))
        .expect("select");
    wait(&controller, "selecting A again shows it", |update| {
        update.workspace.layout.visible() == [a.as_str()]
    });
    drop(controller);
    common::remove_dir_if_present(&base);
}

/// Selecting the other tile of a split moves presentation focus to it, so the
/// toolbar and keyboard commands describe the selected session.
#[test]
fn selecting_a_split_tile_focuses_it() {
    use lotus_session::workspace::{Layout, Operation, Viewport};
    let fx = open_responsive(2);
    let (a, b) = (fx.ids[0].clone(), fx.ids[1].clone());
    send_command(
        &fx,
        Command::Workspace(Operation::Tile {
            first: a.clone(),
            second: b.clone(),
            axis: None,
            ratio: None,
            screens: None,
        }),
    );
    wait(&fx.controller, "a split of A and B", |update| {
        matches!(update.workspace.layout, Layout::Split { .. })
    });
    let (focused, other) = {
        let update = fx.controller.latest.lock().expect("snapshot");
        match update.workspace.focused_viewport {
            Viewport::First => (a.clone(), b.clone()),
            Viewport::Second => (b.clone(), a.clone()),
        }
    };
    send_command(&fx, Command::Pause(focused.clone()));
    wait(&fx.controller, "the focused tile paused", |update| {
        update
            .sessions
            .iter()
            .any(|s| s.info.id == focused && !s.telemetry.playing)
    });
    send_command(&fx, Command::Select(other.clone()));
    wait(&fx.controller, "the selected tile focused", |update| {
        update.selected == other && update.workspace.focused_session() == Some(other.as_str())
    });
    close_responsive(fx);
}

/// A tile click reaches the controller as a `FocusViewport` proposal; the
/// committed focus also moves the row selection to that session.
#[test]
fn a_focus_viewport_proposal_selects_the_focused_tile() {
    use lotus_session::workspace::{Layout, Operation, Viewport};
    let fx = open_responsive(2);
    let (a, b) = (fx.ids[0].clone(), fx.ids[1].clone());
    send_command(
        &fx,
        Command::Workspace(Operation::Tile {
            first: a.clone(),
            second: b.clone(),
            axis: None,
            ratio: None,
            screens: None,
        }),
    );
    wait(&fx.controller, "a split of A and B", |update| {
        matches!(update.workspace.layout, Layout::Split { .. })
    });
    send_command(&fx, Command::Select(a.clone()));
    wait(&fx.controller, "A selected and focused", |update| {
        update.selected == a && update.workspace.focused_session() == Some(a.as_str())
    });
    let revision = fx
        .controller
        .latest
        .lock()
        .expect("snapshot")
        .workspace
        .revision;
    send_command(
        &fx,
        Command::WorkspaceAt(
            Operation::FocusViewport {
                viewport: Viewport::Second,
            },
            revision,
        ),
    );
    wait(&fx.controller, "B focused and selected", move |update| {
        update.workspace.focused_viewport == Viewport::Second && update.selected == b
    });
    close_responsive(fx);
}
