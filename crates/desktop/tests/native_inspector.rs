//! Inspector/controller acceptance; no GUI input or screenshot access required.
#![expect(
    clippy::too_many_lines,
    reason = "acceptance scenarios stay under S03's 120-line test limit"
)]
#![expect(clippy::unwrap_used, reason = "acceptance tests assert by panicking")]
#![expect(
    clippy::needless_pass_by_value,
    reason = "test helpers consume one tool response"
)]
use lotus_desktop::desktop_controller::Command;
use lotus_desktop::desktop_controller::DebugStatus;
use lotus_desktop::desktop_controller::DesktopController;
use lotus_desktop::desktop_controller::GdbAction;
use lotus_desktop::desktop_controller::GdbFeedback;
use lotus_desktop::desktop_controller::McpMode;
use lotus_desktop::desktop_controller::Update;
use lotus_desktop::inspection::DrawArtifact;
use lotus_desktop::inspection::Inspection;
use lotus_desktop::inspection::InspectionSelection;
use lotus_desktop::inspection::Panel;
use lotus_desktop::inspection::SessionTarget;
use lotus_mcp::tool_arguments::DebugArgs;
use lotus_mcp::tool_arguments::GdbArgs;
use lotus_mcp::tool_arguments::GdbOperation;
use lotus_mcp::tool_arguments::ReleaseArtifactsArgs;
use lotus_protocol::debug::DebugCommand;
use lotus_protocol::debug::GpuCapture;
use lotus_protocol::debug::SourceStepMode;
use lotus_protocol::envelope::SessionUuid;
use lotus_session::supervisor::HostConfig;
use lotus_session::supervisor::SessionKind;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use serde_json::Value;
use std::collections::BTreeMap;
use std::future::Future;
use std::io::ErrorKind;
use std::io::Read;
use std::io::Write;
use std::net::Ipv4Addr;
use std::net::SocketAddr;
use std::net::TcpListener;
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

fn wait(controller: &DesktopController, mut predicate: impl FnMut(&Update) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        {
            let value = controller.latest.lock().unwrap();
            if predicate(&value) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "inspector deadline: {} · GDB status {:?} · requests {:?}",
                value.error,
                value.gdb_status,
                value.gdb_feedback
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn desktop_command(
    controller: &DesktopController,
    target: &SessionTarget,
    panel: Panel,
    command: DebugCommand,
) -> DebugStatus {
    desktop_request(
        controller,
        target,
        panel,
        Command::DebugAt {
            target: target.clone(),
            panel,
            command,
        },
    )
}

fn desktop_request(
    controller: &DesktopController,
    target: &SessionTarget,
    panel: Panel,
    request: Command,
) -> DebugStatus {
    let previous = controller
        .latest
        .lock()
        .unwrap()
        .debug_requests()
        .last()
        .map(|r| r.id);
    controller.commands.send(request).unwrap();
    let status = |update: &Update| {
        update
            .debug_requests()
            .rev()
            .find(|request| {
                &request.target == target
                    && request.panel == panel
                    && previous.is_none_or(|id| request.id > id)
                    && !matches!(request.status, DebugStatus::Running)
            })
            .map(|request| request.status.clone())
    };
    wait(controller, |update| status(update).is_some());
    status(&controller.latest.lock().unwrap()).unwrap()
}

fn completed(status: DebugStatus) -> std::sync::Arc<Inspection> {
    match status {
        DebugStatus::Finished { view, .. } => view,
        status => panic!("Expected a successful native command: {status:?}"),
    }
}

fn selected_target(controller: &DesktopController) -> SessionTarget {
    let update = controller.latest.lock().unwrap();
    let summary = update
        .sessions
        .iter()
        .find(|s| s.info.id == update.selected)
        .unwrap();
    SessionTarget {
        id: summary.info.id.clone(),
        created_unix_ms: summary.info.created_unix_ms,
        epoch: summary.telemetry.epoch,
    }
}

/// Kernel fixture (G3): one paused session with the Threads inspector open.
struct KernelFixture {
    root: PathBuf,
    controller: DesktopController,
    target: SessionTarget,
    thread: u32,
    process: u32,
}

fn open_kernel() -> KernelFixture {
    let worker = PathBuf::from(std::env::var_os("LOTUS_NATIVE_WORKER").expect("native worker"));
    let fixture = PathBuf::from(std::env::var_os("LOTUS_DEBUG_FIXTURE").expect("debug fixture"));
    let root = std::env::temp_dir().join(format!("lotus-kernel-{}", SessionUuid::generate()));
    let mut config = HostConfig::new(worker, &root);
    config.allow_control = true;
    config.assets = BTreeMap::from([
        ("fixture".into(), fixture.clone()),
        ("elf".into(), fixture.with_extension("elf")),
    ]);
    let controller = DesktopController::start(config, McpMode::Off).expect("controller");
    controller
        .commands
        .send(Command::Create {
            kind: SessionKind::Secondary { parent: None },
            asset: Some("fixture".into()),
        })
        .expect("create");
    wait(&controller, |update| {
        update
            .sessions
            .iter()
            .any(|summary| summary.info.id == update.selected)
    });
    let target = selected_target(&controller);
    controller
        .commands
        .send(Command::Pause(target.id.clone()))
        .expect("pause");
    wait(&controller, |update| {
        target.resolve(&update.sessions).is_some_and(|summary| {
            !summary.telemetry.playing
                && summary.telemetry.state == lotus_session::SessionState::Paused
        })
    });
    completed(desktop_command(
        &controller,
        &target,
        Panel::Threads,
        DebugCommand::Advance { frames: 1 },
    ));
    controller.select_inspection(InspectionSelection::first_page(Panel::Threads));
    controller.inspector.store(true, Ordering::Release);
    KernelFixture {
        root,
        controller,
        target,
        thread: 0,
        process: 0,
    }
}

fn close_kernel(fx: KernelFixture) {
    drop(fx.controller);
    assert!(
        fx.root.is_absolute() && fx.root.starts_with(std::env::temp_dir()),
        "root is a temp dir"
    );
    std::fs::remove_dir_all(&fx.root).expect("remove kernel root");
}

fn threads_command(fx: &KernelFixture, command: DebugCommand) -> DebugStatus {
    desktop_command(&fx.controller, &fx.target, Panel::Threads, command)
}

fn scoped_threads(fx: &KernelFixture, process: u32, command: DebugCommand) -> DebugStatus {
    desktop_request(
        &fx.controller,
        &fx.target,
        Panel::Threads,
        Command::KernelAt {
            target: fx.target.clone(),
            process,
            thread: fx.thread,
            command,
        },
    )
}

/// Resolve the running thread id and its owning process via MCP.
fn resolve_thread_ids(
    fx: &mut KernelFixture,
    runtime: &tokio::runtime::Runtime,
    mcp: &lotus_mcp::LotusServer,
) {
    let native = mcp_debug(
        runtime,
        mcp,
        &fx.target,
        DebugCommand::Registers { core: 0 },
    );
    fx.thread = native["thread"].as_u64().expect("thread id") as u32;
    let expected = mcp_debug(runtime, mcp, &fx.target, DebugCommand::Processes);
    fx.process = expected["threads"]
        .as_array()
        .expect("threads array")
        .iter()
        .find(|entry| entry["id"] == fx.thread)
        .expect("thread entry")["process"]
        .as_u64()
        .expect("process id") as u32;
}

fn wait_thread_suspended(fx: &KernelFixture, expected: bool) {
    let thread = fx.thread;
    let target = fx.target.clone();
    wait(&fx.controller, |update| {
        update.inspection.as_ref().is_some_and(|snapshot| {
            snapshot.target.as_ref() == Some(&target)
                && snapshot.view.data.as_ref().is_some_and(|data| {
                    data["threads"].as_array().is_some_and(|threads| {
                        threads
                            .iter()
                            .any(|entry| entry["id"] == thread && entry["suspended"] == expected)
                    })
                })
        })
    });
}

/// Remove a test directory, tolerating one another cleanup already removed.
fn remove_dir_if_present(path: impl AsRef<std::path::Path>) {
    match std::fs::remove_dir_all(path.as_ref()) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => panic!("remove {}: {error}", path.as_ref().display()),
    }
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn thread_identity_matches_desktop_inspection() {
    let mut fx = open_kernel();
    let runtime = thread_runtime();
    let mcp = fx.controller.mcp_server();
    resolve_thread_ids(&mut fx, &runtime, &mcp);
    assert_ne!(fx.thread, 0, "running thread id is nonzero");
    let expected = mcp_debug(&runtime, &mcp, &fx.target, DebugCommand::Processes);
    let target = fx.target.clone();
    wait(&fx.controller, |update| {
        update.inspection.as_ref().is_some_and(|snapshot| {
            snapshot.target.as_ref() == Some(&target)
                && snapshot.view.data.as_ref().is_some_and(|data| {
                    data["processes"] == expected["processes"]
                        && data["threads"] == expected["threads"]
                })
        })
    });
    drop(mcp);
    close_kernel(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn scoped_thread_registers_and_backtrace_match_mcp() {
    let mut fx = open_kernel();
    let runtime = thread_runtime();
    let mcp = fx.controller.mcp_server();
    resolve_thread_ids(&mut fx, &runtime, &mcp);
    let registers = DebugCommand::ThreadRegisters { thread: fx.thread };
    let data = completed(scoped_threads(&fx, fx.process, registers.clone()));
    assert_eq!(
        data.data.as_ref().expect("thread registers reply")["registers"],
        mcp_debug(&runtime, &mcp, &fx.target, registers)["registers"],
        "scoped registers match MCP"
    );
    let backtrace = completed(scoped_threads(
        &fx,
        fx.process,
        DebugCommand::Backtrace { core: 0, limit: 8 },
    ));
    assert_eq!(
        backtrace.data.as_ref().expect("backtrace reply")["frames"],
        mcp_debug(
            &runtime,
            &mcp,
            &fx.target,
            DebugCommand::Backtrace { core: 0, limit: 8 }
        )["frames"],
        "scoped backtrace matches MCP"
    );
    drop(mcp);
    close_kernel(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn scoped_register_write_wrong_process_refused_and_restores() {
    let mut fx = open_kernel();
    let runtime = thread_runtime();
    let mcp = fx.controller.mcp_server();
    resolve_thread_ids(&mut fx, &runtime, &mcp);
    let native = mcp_debug(
        &runtime,
        &mcp,
        &fx.target,
        DebugCommand::Registers { core: 0 },
    );
    let old_r0 = native["registers"][0].as_u64().expect("r0 value") as u32;
    let write = |value| DebugCommand::WriteThreadRegister {
        thread: fx.thread,
        register: 0,
        value,
    };
    assert!(
        matches!(
            scoped_threads(&fx, fx.process.wrapping_add(1), write(!old_r0)),
            DebugStatus::Failed {
                kind: ErrorKind::NotFound,
                ..
            }
        ),
        "write under the wrong process is NotFound"
    );
    completed(scoped_threads(&fx, fx.process, write(!old_r0)));
    let readback = mcp_debug(
        &runtime,
        &mcp,
        &fx.target,
        DebugCommand::ThreadRegisters { thread: fx.thread },
    );
    assert_eq!(
        readback["registers"][0], !old_r0,
        "scoped write landed in the thread registers"
    );
    completed(scoped_threads(&fx, fx.process, write(old_r0)));
    drop(mcp);
    close_kernel(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn suspend_resumes_thread_in_inspection() {
    let mut fx = open_kernel();
    let runtime = thread_runtime();
    let mcp = fx.controller.mcp_server();
    resolve_thread_ids(&mut fx, &runtime, &mcp);
    let suspended = |suspended| DebugCommand::Suspend {
        thread: Some(fx.thread),
        suspended,
    };
    completed(scoped_threads(&fx, fx.process, suspended(true)));
    wait_thread_suspended(&fx, true);
    completed(scoped_threads(&fx, fx.process, suspended(false)));
    wait_thread_suspended(&fx, false);
    drop(mcp);
    close_kernel(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn deadlocks_and_handles_match_mcp_after_mode_write() {
    let mut fx = open_kernel();
    let runtime = thread_runtime();
    let mcp = fx.controller.mcp_server();
    resolve_thread_ids(&mut fx, &runtime, &mcp);
    mcp_debug(
        &runtime,
        &mcp,
        &fx.target,
        DebugCommand::LoadSymbols {
            asset: "elf".into(),
        },
    );
    let mode = mcp_debug(
        &runtime,
        &mcp,
        &fx.target,
        DebugCommand::ResolveSymbol {
            query: "mode".into(),
        },
    )["addresses"][0]
        .as_u64()
        .expect("mode address") as u32;
    mcp_debug(
        &runtime,
        &mcp,
        &fx.target,
        DebugCommand::WriteMemory {
            address: mode,
            bytes: 6_u32.to_le_bytes().to_vec(),
        },
    );
    completed(threads_command(&fx, DebugCommand::Advance { frames: 1 }));
    let deadlocks = completed(threads_command(&fx, DebugCommand::Deadlocks));
    let deadlocks = deadlocks.data.as_ref().expect("deadlocks reply");
    assert!(
        deadlocks["mutex_cycles"]
            .as_array()
            .expect("mutex cycles")
            .iter()
            .any(|cycle| cycle.as_array().expect("cycle").len() == 2),
        "a two-thread mutex cycle exists: {deadlocks}"
    );
    assert_eq!(
        deadlocks["wait_edges"],
        mcp_debug(&runtime, &mcp, &fx.target, DebugCommand::Deadlocks)["wait_edges"],
        "wait edges match MCP"
    );
    let handles = completed(threads_command(&fx, DebugCommand::Handles));
    let handles = handles.data.as_ref().expect("handles reply");
    assert!(
        handles["handles"]
            .as_array()
            .expect("handles array")
            .iter()
            .any(|entry| entry["process"] == fx.process && entry["type"] == "Mutex"),
        "a mutex handle for the process exists"
    );
    assert_eq!(
        handles["handles"],
        mcp_debug(&runtime, &mcp, &fx.target, DebugCommand::Handles)["handles"],
        "handles match MCP"
    );
    drop(mcp);
    close_kernel(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn reset_expires_scoped_thread_writes() {
    let mut fx = open_kernel();
    let runtime = thread_runtime();
    let mcp = fx.controller.mcp_server();
    resolve_thread_ids(&mut fx, &runtime, &mcp);
    let native = mcp_debug(
        &runtime,
        &mcp,
        &fx.target,
        DebugCommand::Registers { core: 0 },
    );
    let old_r0 = native["registers"][0].as_u64().expect("r0 value") as u32;
    fx.controller
        .commands
        .send(Command::Reset(fx.target.id.clone()))
        .expect("reset");
    let target = fx.target.clone();
    wait(&fx.controller, |update| {
        target.resolve(&update.sessions).is_none()
    });
    assert!(
        matches!(
            scoped_threads(
                &fx,
                fx.process,
                DebugCommand::WriteThreadRegister {
                    thread: fx.thread,
                    register: 0,
                    value: !old_r0,
                }
            ),
            DebugStatus::Expired
        ),
        "scoped write after reset is Expired"
    );
    drop(mcp);
    close_kernel(fx);
}
/// Timeline fixture (G3): controller with a paused sibling session and a
/// paused target session (created second).
struct TimelineFixture {
    root: PathBuf,
    controller: DesktopController,
    sibling: SessionTarget,
    target: SessionTarget,
}

fn create_paused_target(controller: &DesktopController, count: usize) -> SessionTarget {
    controller
        .commands
        .send(Command::Create {
            kind: SessionKind::Secondary { parent: None },
            asset: Some("fixture".into()),
        })
        .expect("create");
    wait(controller, |update| {
        update.sessions.len() == count
            && update
                .sessions
                .iter()
                .any(|summary| summary.info.id == update.selected)
    });
    let target = selected_target(controller);
    controller
        .commands
        .send(Command::Pause(target.id.clone()))
        .expect("pause");
    wait(controller, |update| {
        target.resolve(&update.sessions).is_some_and(|summary| {
            !summary.telemetry.playing
                && summary.telemetry.state == lotus_session::SessionState::Paused
        })
    });
    target
}

fn open_timeline() -> TimelineFixture {
    let worker = PathBuf::from(std::env::var_os("LOTUS_NATIVE_WORKER").expect("native worker"));
    let fixture = PathBuf::from(std::env::var_os("LOTUS_DEBUG_FIXTURE").expect("debug fixture"));
    let root = std::env::temp_dir().join(format!("lotus-timeline-{}", SessionUuid::generate()));
    let mut config = HostConfig::new(worker, &root);
    config.allow_control = true;
    config.assets = BTreeMap::from([
        ("fixture".into(), fixture.clone()),
        ("elf".into(), fixture.with_extension("elf")),
    ]);
    let controller = DesktopController::start(config, McpMode::Off).expect("controller");
    let sibling = create_paused_target(&controller, 1);
    let target = create_paused_target(&controller, 2);
    assert_ne!(target, sibling, "target and sibling are distinct sessions");
    TimelineFixture {
        root,
        controller,
        sibling,
        target,
    }
}

fn close_timeline(fx: TimelineFixture) {
    drop(fx.controller);
    assert!(
        fx.root.is_absolute() && fx.root.starts_with(std::env::temp_dir()),
        "root is a temp dir"
    );
    std::fs::remove_dir_all(&fx.root).expect("remove timeline root");
}

fn timeline_command(fx: &TimelineFixture, command: DebugCommand) -> DebugStatus {
    desktop_command(&fx.controller, &fx.target, Panel::Timeline, command)
}

fn events_configure() -> DebugCommand {
    use lotus_protocol::debug::EventCategory;
    DebugCommand::EventsConfigure {
        notify: Some(vec![EventCategory::Stopped]),
        history: Some(vec![
            EventCategory::Log,
            EventCategory::Svc,
            EventCategory::Ipc,
        ]),
    }
}

fn mcp_debug(
    runtime: &tokio::runtime::Runtime,
    mcp: &lotus_mcp::LotusServer,
    target: &SessionTarget,
    command: DebugCommand,
) -> Value {
    tool_json(runtime.block_on(mcp.lotus_debug(Parameters(DebugArgs {
        session: target.id.clone(),
        command,
    }))))
}

fn thread_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

/// Configure events/history, enable tracing, load symbols, set mode=8 and
/// advance two frames so the timeline has gap, guest_log and svc events.
fn drive_trace_events(
    fx: &TimelineFixture,
    runtime: &tokio::runtime::Runtime,
    mcp: &lotus_mcp::LotusServer,
) -> u32 {
    completed(timeline_command(fx, events_configure()));
    completed(timeline_command(fx, DebugCommand::Trace { enabled: true }));
    mcp_debug(
        runtime,
        mcp,
        &fx.target,
        DebugCommand::LoadSymbols {
            asset: "elf".into(),
        },
    );
    let mode = mcp_debug(
        runtime,
        mcp,
        &fx.target,
        DebugCommand::ResolveSymbol {
            query: "mode".into(),
        },
    )["addresses"][0]
        .as_u64()
        .expect("mode address") as u32;
    mcp_debug(
        runtime,
        mcp,
        &fx.target,
        DebugCommand::WriteMemory {
            address: mode,
            bytes: 8_u32.to_le_bytes().to_vec(),
        },
    );
    completed(timeline_command(fx, DebugCommand::Advance { frames: 2 }));
    fx.controller
        .select_inspection(InspectionSelection::first_page(Panel::Timeline));
    fx.controller.inspector.store(true, Ordering::Release);
    mode
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn citrace_stop_without_recording_is_refused() {
    let fx = open_timeline();
    assert!(
        matches!(timeline_command(&fx, DebugCommand::CitraceStop), DebugStatus::Failed { message, .. }
        if message.contains("no active CiTrace recording")),
        "CitraceStop without a recording is refused"
    );
    close_timeline(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn events_configure_desktop_and_mcp_agree() {
    let fx = open_timeline();
    let runtime = thread_runtime();
    let mcp = fx.controller.mcp_server();
    let configure = events_configure();
    let ack = mcp_debug(&runtime, &mcp, &fx.target, configure.clone());
    let reply = completed(timeline_command(&fx, configure));
    for field in ["notify", "history"] {
        assert_eq!(
            reply.data.as_ref().expect("configure reply")[field],
            ack[field],
            "desktop and MCP agree on {field}"
        );
    }
    drop(mcp);
    close_timeline(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn trace_events_preserve_gap_and_provenance() {
    let fx = open_timeline();
    let runtime = thread_runtime();
    let mcp = fx.controller.mcp_server();
    drive_trace_events(&fx, &runtime, &mcp);
    wait(&fx.controller, |update| {
        update.inspection.as_ref().is_some_and(|snapshot| {
            snapshot.target.as_ref() == Some(&fx.target)
                && snapshot.view.data.as_ref().is_some_and(|data| {
                    data["history_gap"] == true
                        && data["lost_total"].as_u64().is_some_and(|lost| lost > 0)
                        && data["events"].as_array().is_some_and(|events| {
                            events.iter().any(|event| event["kind"] == "guest_log")
                                && events.iter().any(|event| {
                                    event["kind"] == "svc_enter" && event["guest_ticks"].is_number()
                                })
                        })
                })
        })
    });
    let update = fx.controller.latest.lock().expect("snapshot");
    let data = update
        .inspection
        .as_ref()
        .expect("timeline inspection")
        .view
        .data
        .as_ref()
        .expect("timeline data");
    assert_eq!(data["history_gap"], true, "history gap is reported");
    assert!(
        data["lost_total"].as_u64().is_some_and(|lost| lost > 0),
        "lost_total is positive"
    );
    drop(update);
    drop(mcp);
    close_timeline(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn citrace_recording_exports_and_replays() {
    let fx = open_timeline();
    let runtime = thread_runtime();
    let mcp = fx.controller.mcp_server();
    let mode = drive_trace_events(&fx, &runtime, &mcp);
    completed(timeline_command(
        &fx,
        DebugCommand::Trace { enabled: false },
    ));
    mcp_debug(
        &runtime,
        &mcp,
        &fx.target,
        DebugCommand::WriteMemory {
            address: mode,
            bytes: 0_u32.to_le_bytes().to_vec(),
        },
    );
    let recording = completed(timeline_command(&fx, DebugCommand::CitraceStart));
    assert_eq!(
        recording.data.as_ref().expect("citrace start reply")["recording"],
        true,
        "citrace recording started"
    );
    completed(desktop_command(
        &fx.controller,
        &fx.sibling,
        Panel::Cpu,
        DebugCommand::Registers { core: 0 },
    ));
    completed(timeline_command(&fx, DebugCommand::Advance { frames: 2 }));
    let trace_status = completed(timeline_command(&fx, DebugCommand::CitraceStop));
    let trace = trace_status.data.as_ref().expect("citrace stop reply");
    assert_eq!(trace["recording"], false, "citrace recording stopped");
    assert_eq!(
        trace["artifacts"][0]["mime_type"], "application/x-citrace",
        "artifact mime type"
    );
    assert!(
        trace["identity"]["source"]
            .as_str()
            .is_some_and(|pin| pin.len() == 40),
        "identity source is a 40-char pin"
    );
    let uri = trace["artifacts"][0]["uri"].as_str().expect("artifact uri");
    let destination = fx.root.join("exported.ctf");
    fx.controller
        .commands
        .send(Command::ExportTrace {
            target: fx.target.clone(),
            uri: uri.into(),
            path: destination.clone(),
        })
        .expect("export trace");
    wait(&fx.controller, |update| {
        update.pending == 0 && destination.is_file()
    });
    assert_eq!(
        std::fs::metadata(&destination)
            .expect("exported file")
            .len(),
        trace["artifacts"][0]["bytes"]
            .as_u64()
            .expect("artifact bytes"),
        "exported size matches the artifact"
    );
    let replayed = timeline_command(&fx, DebugCommand::CitraceReplay);
    assert!(
        matches!(
            replayed,
            DebugStatus::Expired | DebugStatus::Finished { .. }
        ),
        "replay status is terminal: {replayed:?}"
    );
    wait(&fx.controller, |update| {
        fx.target.resolve(&update.sessions).is_none()
    });
    let replay = selected_target(&fx.controller);
    let status = completed(desktop_command(
        &fx.controller,
        &replay,
        Panel::Timeline,
        DebugCommand::CitraceStatus,
    ));
    assert_eq!(
        status.data.as_ref().expect("citrace status")["gpu_replay_view"],
        true,
        "replay session opened the gpu replay view"
    );
    drop(mcp);
    close_timeline(fx);
}
/// Snapshots/movies fixture (G3): controller with the States panel
/// selected and the inspector open.
struct SnapshotsFixture {
    root: PathBuf,
    controller: DesktopController,
}

fn open_snapshots() -> SnapshotsFixture {
    let worker = PathBuf::from(std::env::var_os("LOTUS_NATIVE_WORKER").expect("native worker"));
    let fixture = PathBuf::from(std::env::var_os("LOTUS_DEBUG_FIXTURE").expect("debug fixture"));
    let root = std::env::temp_dir().join(format!("lotus-history-{}", SessionUuid::generate()));
    let mut config = HostConfig::new(worker, &root);
    config.allow_control = true;
    config.policy.rewind_sessions = Some(1);
    config.assets.insert("fixture".into(), fixture);
    // The movie profile includes the renderer. Keep recording and replay on the same one.
    config.profile.insert(
        "graphics_api".into(),
        lotus_protocol::debug::SettingValue::Integer(0),
    );
    config.profile.insert(
        "deterministic_async_operations".into(),
        lotus_protocol::debug::SettingValue::Boolean(true),
    );
    let controller = DesktopController::start(config, McpMode::Off).expect("controller");
    controller.select_inspection(InspectionSelection::first_page(Panel::States));
    controller.inspector.store(true, Ordering::Release);
    SnapshotsFixture { root, controller }
}

fn close_snapshots(fx: SnapshotsFixture) {
    drop(fx.controller);
    assert!(
        fx.root.is_absolute() && fx.root.starts_with(std::env::temp_dir()),
        "root is a temp dir"
    );
    std::fs::remove_dir_all(&fx.root).expect("remove snapshots root");
}

fn send(fx: &SnapshotsFixture, command: Command) {
    fx.controller.commands.send(command).expect("command");
}

fn create_primary_card(fx: &SnapshotsFixture, name: &str) -> SessionTarget {
    send(
        fx,
        Command::Create {
            kind: SessionKind::Primary { card: name.into() },
            asset: None,
        },
    );
    wait(&fx.controller, |update| {
        update.sessions.iter().any(|s| {
            s.info.id == update.selected
                && matches!(&s.info.kind, SessionKind::Primary { card } if card == name)
        })
    });
    selected_target(&fx.controller)
}

fn load_and_pause(fx: &SnapshotsFixture, previous: &SessionTarget) -> SessionTarget {
    send(
        fx,
        Command::Load {
            target: previous.clone(),
            asset: "fixture".into(),
        },
    );
    wait(&fx.controller, |update| {
        update.sessions.iter().any(|session| {
            session.info.id == previous.id && session.telemetry.epoch > previous.epoch
        })
    });
    send(fx, Command::Pause(previous.id.clone()));
    wait(&fx.controller, |update| {
        update.sessions.iter().any(|session| {
            session.info.id == previous.id
                && session.telemetry.state == lotus_session::SessionState::Paused
                && !session.telemetry.playing
        })
    });
    selected_target(&fx.controller)
}

fn states_command(
    fx: &SnapshotsFixture,
    target: &SessionTarget,
    command: DebugCommand,
) -> DebugStatus {
    desktop_command(&fx.controller, target, Panel::States, command)
}

fn rewind_configure() -> DebugCommand {
    DebugCommand::RewindConfigure {
        enabled: true,
        capacity: 4,
        budget_mib: 32,
        interval_frames: Some(2),
        compression_level: Some(-2),
        compression_queue: Some(1),
    }
}

/// Record the owned movie on a fresh history primary and stop it;
/// returns the loaded (paused) owner target.
fn record_owned_movie(fx: &SnapshotsFixture) -> SessionTarget {
    let owner = create_primary_card(fx, "history");
    completed(states_command(
        fx,
        &owner,
        DebugCommand::MovieRecord {
            name: "owned".into(),
        },
    ));
    let owner = load_and_pause(fx, &owner);
    completed(states_command(
        fx,
        &owner,
        DebugCommand::Advance { frames: 3 },
    ));
    completed(states_command(fx, &owner, DebugCommand::MovieStop));
    owner
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn movie_record_prepares_and_stops_with_screen_artifact() {
    let fx = open_snapshots();
    let owner = create_primary_card(&fx, "history");
    let prepared = completed(states_command(
        &fx,
        &owner,
        DebugCommand::MovieRecord {
            name: "owned".into(),
        },
    ));
    assert_eq!(
        prepared.data.as_ref().expect("movie record reply")["prepared"],
        "record",
        "movie record prepared"
    );
    let owner = load_and_pause(&fx, &owner);
    completed(states_command(
        &fx,
        &owner,
        DebugCommand::Advance { frames: 3 },
    ));
    let movie = completed(states_command(&fx, &owner, DebugCommand::MovieStop));
    assert_eq!(
        movie.data.as_ref().expect("movie stop reply")["artifacts"][0]["screen"],
        "ctm",
        "movie artifact is the ctm screen"
    );
    close_snapshots(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn rewind_configure_applies_values_and_saves_checkpoint() {
    let fx = open_snapshots();
    let owner = create_primary_card(&fx, "history");
    let accepted = completed(states_command(&fx, &owner, rewind_configure()));
    let values = accepted.data.as_ref().expect("rewind configure reply");
    for (key, expected) in [
        ("capacity", 4),
        ("budget_bytes", 32 << 20),
        ("interval_frames", 2),
        ("compression_level", -2),
        ("compression_queue", 1),
    ] {
        assert_eq!(values[key], expected, "{key}");
    }
    let checkpoint = "desktop-history".to_owned();
    completed(states_command(
        &fx,
        &owner,
        DebugCommand::SaveState {
            name: checkpoint.clone(),
        },
    ));
    wait(&fx.controller, |update| {
        update.inspection.as_ref().is_some_and(|snapshot| {
            snapshot.target.as_ref() == Some(&owner)
                && snapshot.view.data.as_ref().is_some_and(|data| {
                    data["checkpoints"]["states"]
                        .as_array()
                        .is_some_and(|states| states.iter().any(|name| name == &checkpoint))
                        && data["rewind_policy"]["memory_reserved_mib"][&owner.id] == 352
                })
        })
    });
    close_snapshots(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn second_rewind_configure_is_busy_while_owner_holds_budget() {
    let fx = open_snapshots();
    let owner = create_primary_card(&fx, "history");
    completed(states_command(&fx, &owner, rewind_configure()));
    let sibling = load_and_pause(&fx, &create_primary_card(&fx, "sibling"));
    assert!(
        matches!(
            states_command(&fx, &sibling, rewind_configure()),
            DebugStatus::Failed {
                kind: ErrorKind::ResourceBusy,
                ..
            }
        ),
        "second rewind configure is refused as busy"
    );
    close_snapshots(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn load_state_expires_old_session_and_stop_removes_it() {
    let fx = open_snapshots();
    let owner = create_primary_card(&fx, "history");
    completed(states_command(&fx, &owner, rewind_configure()));
    let checkpoint = "desktop-history".to_owned();
    completed(states_command(
        &fx,
        &owner,
        DebugCommand::SaveState {
            name: checkpoint.clone(),
        },
    ));
    let result = states_command(
        &fx,
        &owner,
        DebugCommand::LoadState {
            name: checkpoint.clone(),
        },
    );
    assert!(
        matches!(result, DebugStatus::Expired | DebugStatus::Finished { .. }),
        "load state replaces the session: {result:?}"
    );
    wait(&fx.controller, |update| {
        owner.resolve(&update.sessions).is_none()
    });
    send(&fx, Command::Stop(owner.id.clone()));
    wait(&fx.controller, |update| {
        update.sessions.iter().all(|s| s.info.id != owner.id)
    });
    close_snapshots(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn movie_play_prepares_and_reports_playback_mode() {
    let fx = open_snapshots();
    let owner = record_owned_movie(&fx);
    send(&fx, Command::Stop(owner.id.clone()));
    wait(&fx.controller, |update| {
        update.sessions.iter().all(|s| s.info.id != owner.id)
    });
    let replay = create_primary_card(&fx, "history");
    let plan = completed(states_command(
        &fx,
        &replay,
        DebugCommand::MoviePlay {
            name: "owned".into(),
            read_only: true,
        },
    ));
    assert_eq!(
        plan.data.as_ref().expect("movie play reply")["prepared"],
        "play",
        "movie play prepared"
    );
    let replay = load_and_pause(&fx, &replay);
    let playback = completed(states_command(&fx, &replay, DebugCommand::MovieStatus));
    assert!(
        matches!(
            playback.data.as_ref().expect("movie status reply")["mode"].as_u64(),
            Some(2 | 3)
        ),
        "playback mode is 2 or 3"
    );
    completed(states_command(&fx, &replay, DebugCommand::MovieStop));
    send(&fx, Command::Stop(replay.id.clone()));
    wait(&fx.controller, |update| {
        update.sessions.iter().all(|s| s.info.id != replay.id)
    });
    close_snapshots(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn checkpoint_from_other_settings_is_refused_on_mismatch() {
    let fx = open_snapshots();
    let mismatch = create_primary_card(&fx, "history");
    let checkpoint = "desktop-history".to_owned();
    completed(states_command(
        &fx,
        &mismatch,
        DebugCommand::SaveState {
            name: checkpoint.clone(),
        },
    ));
    let incompatible = states_command(
        &fx,
        &mismatch,
        DebugCommand::SettingsSet {
            name: "deterministic_async_operations".into(),
            value: lotus_protocol::debug::SettingValue::Boolean(false),
        },
    );
    completed(incompatible);
    let mismatch = load_and_pause(&fx, &mismatch);
    assert!(
        matches!(states_command(&fx, &mismatch, DebugCommand::LoadState { name: checkpoint }),
            DebugStatus::Failed { message, .. } if message.contains("checkpoint pin or settings mismatch")),
        "checkpoint load refused on settings mismatch"
    );
    close_snapshots(fx);
}
#[tokio::test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
async fn prepared_movie_survives_renderer_fallback() {
    use lotus_protocol::debug::SettingValue;
    use lotus_session::native_session::NativeSession;

    let worker = PathBuf::from(std::env::var_os("LOTUS_NATIVE_WORKER").unwrap());
    let fixture = PathBuf::from(std::env::var_os("LOTUS_DEBUG_FIXTURE").unwrap());
    let root =
        std::env::temp_dir().join(format!("lotus-movie-fallback-{}", SessionUuid::generate()));
    std::fs::create_dir(&root).unwrap();
    let mut session = NativeSession::spawn(&worker, &root).await.unwrap();
    lotus_session::native_session::apply_profile(
        &mut session,
        &BTreeMap::from([("physical_device".into(), SettingValue::Integer(99))]),
    )
    .await
    .unwrap();
    lotus_session::native_session::prefer_vulkan(&mut session)
        .await
        .unwrap();
    let original_pid = session.pid().unwrap();
    session
        .debug(&DebugCommand::MovieRecord {
            name: "owned".into(),
        })
        .await
        .unwrap();
    session.load(&fixture).await.unwrap();
    assert_ne!(session.pid().unwrap(), original_pid);
    session.advance(3).await.unwrap();
    let movie = session.debug(&DebugCommand::MovieStop).await.unwrap();
    assert_eq!(movie["artifacts"][0]["format"], "ctm", "{movie}");
    assert!(root.join("movies/owned.ctm").is_file());
    session.stop().await.unwrap();
    drop(session);
    std::fs::remove_dir_all(root).unwrap();
}

fn check_gpu_comparison(controller: &DesktopController, target: &SessionTarget) {
    let send = |command| {
        controller
            .commands
            .send(Command::DebugAt {
                target: target.clone(),
                panel: Panel::Gpu,
                command,
            })
            .unwrap()
    };
    send(DebugCommand::GpuConfigure {
        enabled: true,
        stop_events: vec![],
        capture: Some(GpuCapture::Draws),
        draw_range: None,
        max_draws: Some(4096),
        resources: Some(false),
    });
    wait(controller, |update| {
        target
            .resolve(&update.sessions)
            .and_then(|summary| summary.telemetry.gpu_capture.as_ref())
            .is_some_and(|ack| ack.max_draws == 4096)
    });
    send(DebugCommand::Advance { frames: 2 });
    let snapshot_ids = |update: &Update| -> Vec<u64> {
        update
            .inspection
            .as_ref()
            .and_then(|snapshot| snapshot.view.draws.as_deref())
            .into_iter()
            .flatten()
            .filter(|header| header.snapshot == Some(true))
            .map(|header| header.draw)
            .take(2)
            .collect()
    };
    wait(controller, |update| snapshot_ids(update).len() == 2);
    let ids = snapshot_ids(&controller.latest.lock().unwrap());
    let load = |draw| -> DrawArtifact {
        send(DebugCommand::GpuDraw { draw });
        let pick = |update: &Update| {
            let request = update.debug_result(Panel::Gpu)?;
            if !matches!(request.native_command(), Some(DebugCommand::GpuDraw { draw: id }) if *id == draw)
            {
                return None;
            }
            match &request.status {
                DebugStatus::Finished { view, .. } => view.draw_artifact.clone(),
                DebugStatus::Failed { message, .. } => {
                    panic!("Draw {draw} capture failed: {message}")
                }
                _ => None,
            }
        };
        wait(controller, |update| pick(update).is_some());
        pick(&controller.latest.lock().unwrap()).unwrap()
    };
    let (a, b) = (load(ids[0]), load(ids[1]));
    controller
        .commands
        .send(Command::CompareGpuDraws { a, b })
        .unwrap();
    let pair = format!("A {} → B {}", ids[0], ids[1]);
    wait(controller, |update| {
        update.debug_result(Panel::Gpu).is_some_and(|request| {
            request.operation == "compare_draws"
                && matches!(&request.status, DebugStatus::Finished { view, .. }
                    if view.rows[0].key == pair
                        && view.rows.iter().any(|row| row.key == "resources"
                            && row.value == "Unavailable for A and B"))
        })
    });
}

fn check_gpu_capture_budget(controller: &DesktopController, owner: &SessionTarget) {
    controller
        .commands
        .send(Command::Create {
            kind: SessionKind::Secondary { parent: None },
            asset: Some("fixture".into()),
        })
        .unwrap();
    wait(controller, |update| {
        update.sessions.iter().any(|s| s.info.id != owner.id)
    });
    let sibling = {
        let update = controller.latest.lock().unwrap();
        let summary = update
            .sessions
            .iter()
            .find(|s| s.info.id != owner.id)
            .unwrap();
        SessionTarget {
            id: summary.info.id.clone(),
            created_unix_ms: summary.info.created_unix_ms,
            epoch: summary.telemetry.epoch,
        }
    };
    controller
        .commands
        .send(Command::DebugAt {
            target: sibling.clone(),
            panel: Panel::Gpu,
            command: DebugCommand::GpuConfigure {
                enabled: true,
                stop_events: vec![],
                capture: Some(GpuCapture::Full),
                draw_range: None,
                max_draws: None,
                resources: None,
            },
        })
        .unwrap();
    wait(controller, |update| {
        update.debug_requests().any(|request| {
            request.target == sibling
                && request.operation == "gpu_configure"
                && matches!(
                    &request.status,
                    DebugStatus::Failed {
                        kind: ErrorKind::ResourceBusy,
                        message
                    } if message.contains(&owner.id)
                )
        })
    });
    controller
        .commands
        .send(Command::Pause(sibling.id.clone()))
        .unwrap();
    wait(controller, |update| {
        sibling.resolve(&update.sessions).is_some_and(|s| {
            !s.telemetry.playing && s.telemetry.state == lotus_session::SessionState::Paused
        })
    });
    controller
        .commands
        .send(Command::DebugAt {
            target: sibling.clone(),
            panel: Panel::Cpu,
            command: DebugCommand::Registers { core: 0 },
        })
        .unwrap();
    wait(controller, |update| {
        update.debug_requests().any(|request| {
            request.target == sibling
                && request.operation == "registers"
                && matches!(&request.status, DebugStatus::Finished { view, .. }
                if view.rows.iter().any(|row| row.key == ".registers[15]"))
        })
    });
    wait(controller, |update| {
        owner
            .resolve(&update.sessions)
            .and_then(|s| s.telemetry.gpu_capture.as_ref())
            .is_some_and(|config| config.enabled)
    });
    controller
        .commands
        .send(Command::Stop(sibling.id.clone()))
        .unwrap();
    controller
        .commands
        .send(Command::Select(owner.id.clone()))
        .unwrap();
    wait(controller, |update| {
        sibling.resolve(&update.sessions).is_none() && update.inspected == owner.id
    });
}

fn gpu_finish<'a>(
    controller: &'a DesktopController,
    operation: &'static str,
) -> impl FnMut(Command) -> DebugStatus + 'a {
    let prior = controller
        .latest
        .lock()
        .expect("snapshot")
        .debug_result(Panel::Gpu)
        .map(|item| item.id);
    move |command: Command| {
        controller.commands.send(command).expect("gpu command");
        wait(controller, |update| {
            update.debug_result(Panel::Gpu).is_some_and(|request| {
                if request.operation != operation || Some(request.id) == prior {
                    return false;
                }
                match &request.status {
                    DebugStatus::Failed { message, .. } => {
                        panic!("{operation} failed: {message}")
                    }
                    DebugStatus::Finished { .. } => true,
                    _ => false,
                }
            })
        });
        controller
            .latest
            .lock()
            .expect("snapshot")
            .debug_result(Panel::Gpu)
            .expect("gpu result")
            .status
            .clone()
    }
}

fn gpu_run(
    controller: &DesktopController,
    target: &SessionTarget,
    operation: &'static str,
    command: DebugCommand,
) -> DebugStatus {
    gpu_finish(controller, operation)(Command::DebugAt {
        target: target.clone(),
        panel: Panel::Gpu,
        command,
    })
}

fn texture_field(view: &Inspection, resource: usize, key: &str) -> u32 {
    let path = format!(".capture.resources[{resource}].{key}");
    view.rows
        .iter()
        .find(|row| row.key == path)
        .expect("capture field")
        .value
        .parse()
        .expect("capture field value")
}

fn capture_texture_resource(view: &Inspection) -> usize {
    view.rows
        .iter()
        .find_map(|row| {
            if row.value != "\"texture\"" {
                return None;
            }
            row.key
                .strip_prefix(".capture.resources[")?
                .strip_suffix("].kind")?
                .parse::<usize>()
                .ok()
        })
        .expect("fixture draw contains a frozen texture")
}

fn saved_texture_pixels(
    controller: &DesktopController,
    artifact: DrawArtifact,
    resource: usize,
) -> Vec<u8> {
    let DebugStatus::Finished {
        image: Some(image), ..
    } = gpu_finish(controller, "preview_saved_texture")(Command::PreviewGpuTexture {
        draw: artifact,
        resource,
    })
    else {
        panic!("missing frozen image")
    };
    image.pixels.as_bytes(0).expect("image bytes").to_vec()
}

fn live_surface_pixels(
    controller: &DesktopController,
    target: &SessionTarget,
    address: u32,
    width: u32,
    height: u32,
    format: u32,
) -> Vec<u8> {
    let DebugStatus::Finished {
        image: Some(image), ..
    } = gpu_run(
        controller,
        target,
        "surface",
        DebugCommand::Surface {
            address,
            width,
            height,
            format,
        },
    )
    else {
        panic!("missing reference image")
    };
    image.pixels.as_bytes(0).expect("image bytes").to_vec()
}

struct SavedTexture {
    artifact: DrawArtifact,
    resource: usize,
    address: u32,
    width: u32,
    height: u32,
    format: u32,
    view: std::sync::Arc<Inspection>,
}

fn capture_saved_texture(controller: &DesktopController, target: &SessionTarget) -> SavedTexture {
    gpu_run(
        controller,
        target,
        "gpu_configure",
        DebugCommand::GpuConfigure {
            enabled: true,
            stop_events: vec![2],
            capture: Some(GpuCapture::Full),
            draw_range: None,
            max_draws: None,
            resources: None,
        },
    );
    let DebugStatus::Finished { view: stopped, .. } = gpu_run(
        controller,
        target,
        "advance",
        DebugCommand::Advance { frames: 1 },
    ) else {
        unreachable!()
    };
    let draw = stopped
        .rows
        .iter()
        .find(|row| row.key == ".stop.draw")
        .expect("PICA draw stop")
        .value
        .parse::<u64>()
        .expect("draw number");
    let DebugStatus::Finished { view, .. } = gpu_run(
        controller,
        target,
        "gpu_draw",
        DebugCommand::GpuDraw { draw },
    ) else {
        unreachable!()
    };
    let artifact = view.draw_artifact.clone().expect("draw artifact");
    let resource = capture_texture_resource(&view);
    SavedTexture {
        address: texture_field(&view, resource, "address"),
        width: texture_field(&view, resource, "width"),
        height: texture_field(&view, resource, "height"),
        format: texture_field(&view, resource, "format"),
        artifact,
        resource,
        view,
    }
}

fn verify_saved_texture_frozen(
    controller: &DesktopController,
    target: &SessionTarget,
    tex: &SavedTexture,
) {
    let saved = saved_texture_pixels(controller, tex.artifact.clone(), tex.resource);
    assert_eq!(
        saved.len(),
        (tex.width * tex.height * 4) as usize,
        "saved texture has w*h*4 bytes"
    );
    assert_eq!(
        saved,
        live_surface_pixels(
            controller,
            target,
            tex.address,
            tex.width,
            tex.height,
            tex.format
        ),
        "saved texture matches the live surface"
    );
    let virtual_alias = texture_field(&tex.view, tex.resource, "virtual_aliases[0]");
    let DebugStatus::Finished { view: memory, .. } = gpu_run(
        controller,
        target,
        "read_memory",
        DebugCommand::ReadMemory {
            address: virtual_alias,
            length: 4,
        },
    ) else {
        unreachable!()
    };
    let original: Vec<u8> = (0..4)
        .map(|index| {
            memory
                .rows
                .iter()
                .find(|row| row.key == format!(".bytes[{index}]"))
                .expect("memory byte row")
                .value
                .parse()
                .expect("memory byte value")
        })
        .collect();
    let changed = original.iter().map(|byte| !byte).collect();
    gpu_run(
        controller,
        target,
        "write_memory",
        DebugCommand::WriteMemory {
            address: virtual_alias,
            bytes: changed,
        },
    );
    assert_ne!(
        saved,
        live_surface_pixels(
            controller,
            target,
            tex.address,
            tex.width,
            tex.height,
            tex.format
        ),
        "live surface changed after the memory write"
    );
    assert_eq!(
        saved,
        saved_texture_pixels(controller, tex.artifact.clone(), tex.resource),
        "saved texture is frozen against guest writes"
    );
    gpu_run(
        controller,
        target,
        "write_memory",
        DebugCommand::WriteMemory {
            address: virtual_alias,
            bytes: original,
        },
    );
}

fn verify_shader_trace_and_release(
    controller: &DesktopController,
    target: &SessionTarget,
    tex: &SavedTexture,
) {
    let trace = tex
        .view
        .rows
        .iter()
        .find_map(|row| match row.action {
            Some(DebugCommand::ShaderTrace { draw, vertex: 1 }) => {
                Some(DebugCommand::ShaderTrace { draw, vertex: 1 })
            }
            _ => None,
        })
        .expect("second captured vertex");
    let DebugStatus::Finished { view: trace, .. } =
        gpu_run(controller, target, "shader_trace", trace)
    else {
        unreachable!()
    };
    assert!(
        trace
            .rows
            .iter()
            .any(|row| row.key == ".capture.vertex" && row.value == "1"),
        "shader trace captured vertex 1"
    );
    let uri = serde_json::from_str(
        &tex.view
            .rows
            .iter()
            .find(|row| row.key == ".artifacts[0].uri")
            .expect("artifact uri row")
            .value,
    )
    .expect("artifact uri");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let released = tool_json(
        runtime.block_on(
            controller
                .mcp_server()
                .lotus_release_artifacts(Parameters(ReleaseArtifactsArgs { uris: vec![uri] })),
        ),
    );
    assert_eq!(released["released"], 1, "one artifact released");
    controller
        .commands
        .send(Command::PreviewGpuTexture {
            draw: tex.artifact.clone(),
            resource: tex.resource,
        })
        .expect("preview after release");
    wait(controller, |update| {
        update.debug_result(Panel::Gpu).is_some_and(|request| {
            request.operation == "preview_saved_texture"
                && matches!(&request.status, DebugStatus::Failed { message, .. } if message.contains("expired"))
        })
    });
}

fn check_gpu_saved_texture(controller: &DesktopController, target: &SessionTarget) {
    let tex = capture_saved_texture(controller, target);
    verify_saved_texture_frozen(controller, target, &tex);
    verify_shader_trace_and_release(controller, target, &tex);
}
fn gdb_packet(socket: &mut TcpStream, request: &str) -> Vec<u8> {
    let checksum = request.bytes().fold(0, u8::wrapping_add);
    write!(socket, "${request}#{checksum:02x}").unwrap();
    let mut prefix = [0; 2];
    socket.read_exact(&mut prefix).unwrap();
    assert_eq!(&prefix, b"+$");
    let mut reply = Vec::new();
    loop {
        let mut byte = [0];
        socket.read_exact(&mut byte).unwrap();
        if byte[0] == b'#' {
            break;
        }
        assert!(reply.len() < 512, "unexpected RSP reply size");
        reply.push(byte[0]);
    }
    let mut checksum = [0; 2];
    socket.read_exact(&mut checksum).unwrap();
    let sum = reply.iter().copied().fold(0, u8::wrapping_add);
    assert_eq!(&checksum, format!("{sum:02x}").as_bytes());
    socket.write_all(b"+").unwrap();
    reply
}

fn tool_json(result: CallToolResult) -> Value {
    assert_ne!(result.is_error, Some(true), "{:?}", result.content);
    serde_json::from_str(&result.content[0].as_text().unwrap().text).unwrap()
}

fn gdb_action(controller: &DesktopController, target: &SessionTarget, action: GdbAction) {
    controller
        .commands
        .send(Command::Gdb {
            target: target.clone(),
            action,
        })
        .unwrap();
}

fn listener(controller: &DesktopController, target: &SessionTarget) -> SocketAddr {
    wait(controller, |update| {
        update
            .gdb_status
            .get(target)
            .is_some_and(|status| status.address.is_some())
    });
    controller.latest.lock().unwrap().gdb_status[target]
        .address
        .unwrap()
}

fn attach(address: SocketAddr) -> TcpStream {
    let mut socket = TcpStream::connect(address).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    assert!(gdb_packet(&mut socket, "qSupported").starts_with(b"PacketSize="));
    socket
}

fn port_closed(address: SocketAddr) -> bool {
    TcpStream::connect_timeout(&address, Duration::from_millis(50)).is_err()
}

fn wait_port_closed(address: SocketAddr) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !port_closed(address) {
        assert!(
            Instant::now() < deadline,
            "GDB port remained open: {address}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct GdbSession {
    address: SocketAddr,
    runtime: tokio::runtime::Runtime,
    server: lotus_mcp::LotusServer,
}

fn gdb_mcp(
    session: &GdbSession,
    target: &SessionTarget,
    operation: GdbOperation,
) -> CallToolResult {
    session
        .runtime
        .block_on(session.server.lotus_gdb(Parameters(GdbArgs {
            session: target.id.clone(),
            operation,
            port: 0,
        })))
}

fn gdb_occupied_port_refused(controller: &DesktopController, target: &SessionTarget) {
    let occupied = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("occupied listener");
    gdb_action(
        controller,
        target,
        GdbAction::Start {
            port: occupied.local_addr().expect("occupied port").port(),
        },
    );
    wait(controller, |update| {
        matches!(
            update.gdb_feedback.get(target),
            Some(GdbFeedback::Failed {
                kind: ErrorKind::AddrInUse,
                ..
            })
        )
    });
    drop(occupied);
}

fn gdb_start_and_status(controller: &DesktopController, target: &SessionTarget) -> GdbSession {
    gdb_action(controller, target, GdbAction::Start { port: 0 });
    let address = listener(controller, target);
    assert!(
        address.ip().is_loopback() && address.port() != 0,
        "gdb listener is loopback on a real port"
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let server = controller.mcp_server();
    let session = GdbSession {
        address,
        runtime,
        server,
    };
    let status = tool_json(gdb_mcp(&session, target, GdbOperation::Status));
    assert_eq!(
        status["address"],
        address.to_string(),
        "status reports the listener address"
    );
    assert_eq!(status["backend_supported"], true, "backend supports gdb");
    assert_eq!(status["leased"], false, "no lease before a client attaches");
    let conflict = gdb_mcp(&session, target, GdbOperation::Start);
    assert_eq!(conflict.is_error, Some(true), "second MCP start is refused");
    assert!(
        conflict.content[0]
            .as_text()
            .expect("conflict text")
            .text
            .contains(&address.to_string()),
        "conflict names the running address"
    );
    session
}

fn gdb_attach_blocks_mutations(
    controller: &DesktopController,
    gdb: &GdbSession,
    target: &SessionTarget,
    pc: u32,
) {
    let mut socket = attach(gdb.address);
    wait(controller, |update| {
        target
            .resolve(&update.sessions)
            .is_some_and(|summary| summary.telemetry.desktop_debug_lease_blocked)
    });
    let status = tool_json(gdb_mcp(gdb, target, GdbOperation::Status));
    assert_eq!(
        status["connected"], true,
        "status reports the attached client"
    );
    assert_eq!(status["leased"], true, "status reports the lease held");
    let mutation = gdb
        .runtime
        .block_on(gdb.server.lotus_debug(Parameters(DebugArgs {
            session: target.id.clone(),
            command: DebugCommand::Advance { frames: 1 },
        })));
    assert_eq!(
        mutation.is_error,
        Some(true),
        "MCP mutation refused under the gdb lease"
    );
    assert!(
        mutation.content[0]
            .as_text()
            .expect("mutation text")
            .text
            .contains("debug lease held by another client"),
        "mutation refusal names the debug lease"
    );

    controller.select_inspection(InspectionSelection::first_page(Panel::Breakpoints));
    controller
        .commands
        .send(Command::DebugAt {
            target: target.clone(),
            panel: Panel::Breakpoints,
            command: DebugCommand::Advance { frames: 1 },
        })
        .expect("send breakpoints advance");
    wait(controller, |update| {
        update.debug_result(Panel::Breakpoints).is_some_and(|request| {
            matches!(&request.status, DebugStatus::Failed { kind: ErrorKind::PermissionDenied, message }
                if message.contains("debug lease held by another client"))
        })
    });
    controller
        .commands
        .send(Command::DebugAt {
            target: target.clone(),
            panel: Panel::Memory,
            command: DebugCommand::ReadMemory {
                address: pc,
                length: 16,
            },
        })
        .expect("send memory read");
    wait(controller, |update| {
        update.debug_result(Panel::Memory).is_some_and(|request| {
            matches!(&request.status, DebugStatus::Finished { view, .. }
                if view.rows.iter().any(|row| row.key == ".bytes[15]"))
        })
    });
    controller
        .commands
        .send(Command::PatchMemory {
            target: target.clone(),
            command: DebugCommand::WriteMemory {
                address: pc,
                bytes: vec![0],
            },
            original: vec![0],
        })
        .expect("send patch memory");
    wait(controller, |update| {
        update.debug_result(Panel::Memory).is_some_and(|request| {
            request.operation == "write_memory"
                && matches!(
                    &request.status,
                    DebugStatus::Failed {
                        kind: ErrorKind::PermissionDenied,
                        ..
                    }
                )
        })
    });
    assert_eq!(
        gdb_packet(&mut socket, "DebugCommand"),
        b"OK",
        "gdb detach packet answered"
    );
    wait(controller, |update| {
        target
            .resolve(&update.sessions)
            .is_some_and(|summary| !summary.telemetry.desktop_debug_lease_blocked)
    });
    drop(socket);
}

fn gdb_disconnect_releases_lease(gdb: &GdbSession, target: &SessionTarget) {
    let socket = attach(gdb.address);
    assert_eq!(
        tool_json(gdb_mcp(gdb, target, GdbOperation::Status))["leased"],
        true,
        "reattached client holds the lease"
    );
    drop(socket); // Disconnect without a protocol detach.
    let deadline = Instant::now() + Duration::from_secs(5);
    while tool_json(gdb_mcp(gdb, target, GdbOperation::Status))["leased"] == true {
        assert!(
            Instant::now() < deadline,
            "GDB did not release the lease after disconnect"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let stopped = tool_json(gdb_mcp(gdb, target, GdbOperation::Stop));
    assert_eq!(stopped["stopped"], true, "gdb stopped over MCP");
    assert!(port_closed(gdb.address), "gdb port closed after stop");
}

fn gdb_mcp_restart(
    controller: &DesktopController,
    gdb: &GdbSession,
    target: &SessionTarget,
) -> SocketAddr {
    let started = tool_json(gdb_mcp(gdb, target, GdbOperation::Start));
    let started_address: SocketAddr = started["address"]
        .as_str()
        .expect("started address")
        .parse()
        .expect("started address parses");
    assert_eq!(
        listener(controller, target),
        started_address,
        "desktop listener is the MCP-started address"
    );
    started_address
}

fn check_gdb_ownership(controller: &DesktopController, target: &SessionTarget, pc: u32) {
    gdb_occupied_port_refused(controller, target);
    let gdb = gdb_start_and_status(controller, target);
    gdb_attach_blocks_mutations(controller, &gdb, target, pc);
    gdb_disconnect_releases_lease(&gdb, target);
    let started_address = gdb_mcp_restart(controller, &gdb, target);
    drop(gdb.server);
    drop(gdb.runtime); // The desktop still owns the listener.
    let _socket = attach(started_address);
    gdb_action(controller, target, GdbAction::Stop);
    let mut retry = Instant::now();
    wait(controller, |update| {
        if matches!(
            update.gdb_feedback.get(target),
            Some(GdbFeedback::Failed {
                kind: ErrorKind::WouldBlock,
                ..
            })
        ) && retry.elapsed() >= Duration::from_millis(100)
        {
            // The manager's non-blocking lifecycle call can contend with a status poll.
            gdb_action(controller, target, GdbAction::Stop);
            retry = Instant::now();
        }
        update
            .gdb_status
            .get(target)
            .is_some_and(|status| status.state == lotus_gdb::State::Stopped)
            && target
                .resolve(&update.sessions)
                .is_some_and(|summary| !summary.telemetry.desktop_debug_lease_blocked)
    });
    assert!(
        port_closed(started_address),
        "gdb port closed after desktop stop"
    );
    controller
        .commands
        .send(Command::DebugAt {
            target: target.clone(),
            panel: Panel::Breakpoints,
            command: DebugCommand::Advance { frames: 1 },
        })
        .expect("send advance after stop");
    wait(controller, |update| {
        update
            .debug_result(Panel::Breakpoints)
            .is_some_and(|request| matches!(&request.status, DebugStatus::Finished { .. }))
    });
}
/// Shared-debugger fixture (G3): one paused primary session, CPU panel
/// showing registers/PC, Settings first page captured (target, next
/// offset, first row key).
struct SharedInspectorFixture {
    root: PathBuf,
    controller: DesktopController,
    id: String,
    target: SessionTarget,
    pc: u32,
    next: u64,
    first_setting: String,
}

fn open_inspector(new: bool) -> SharedInspectorFixture {
    let worker = PathBuf::from(std::env::var_os("LOTUS_NATIVE_WORKER").expect("native worker"));
    let fixture = PathBuf::from(std::env::var_os("LOTUS_FIXTURE").expect("fixture"));
    let root = std::env::temp_dir().join(format!("lotus-inspect-{}", SessionUuid::generate()));
    let mut config = HostConfig::new(&worker, &root);
    config.allow_control = true;
    config.policy.gpu_capture_sessions = Some(1);
    config.assets = BTreeMap::from([("fixture".into(), fixture)]);
    config.profile.insert(
        "is_new_3ds".into(),
        lotus_protocol::debug::SettingValue::Boolean(new),
    );
    config.profile.insert(
        "use_hw_shader".into(),
        lotus_protocol::debug::SettingValue::Boolean(false),
    );
    let controller = DesktopController::start(config, McpMode::Off).expect("controller");
    controller
        .commands
        .send(Command::Create {
            kind: SessionKind::Primary {
                card: "inspect".into(),
            },
            asset: Some("fixture".into()),
        })
        .expect("create primary");
    wait(&controller, |update| !update.selected.is_empty());
    let id = controller.latest.lock().expect("snapshot").selected.clone();
    controller
        .commands
        .send(Command::Pause(id.clone()))
        .expect("pause");
    controller.inspector.store(true, Ordering::Release);
    wait(&controller, |update| {
        update.inspection.as_ref().is_some_and(|snapshot| {
            snapshot
                .target
                .as_ref()
                .is_some_and(|target| target.is_current(&update.inspected, &update.sessions))
                && snapshot.panel == Panel::Cpu
                && snapshot.view.rows.iter().any(|r| r.key == "r15")
                && snapshot.view.rows.iter().any(|r| r.key == "CPSR")
                && snapshot
                    .view
                    .rows
                    .iter()
                    .any(|r| r.key == "instruction" && r.lane == "PC")
        })
    });
    let pc = {
        let update = controller.latest.lock().expect("snapshot");
        let view = &update.inspection.as_ref().expect("cpu inspection").view;
        u32::from_str_radix(
            &view
                .rows
                .iter()
                .find(|r| r.key == "r15")
                .expect("r15 row")
                .value,
            16,
        )
        .expect("r15 value parses")
    };
    controller.select_inspection(InspectionSelection::first_page(Panel::Threads));
    wait(&controller, |update| {
        update.inspection.as_ref().is_some_and(|snapshot| {
            snapshot.panel == Panel::Threads
                && snapshot
                    .view
                    .rows
                    .iter()
                    .any(|r| r.key.starts_with(".threads["))
        })
    });
    controller.select_inspection(InspectionSelection::first_page(Panel::Settings));
    wait(&controller, |update| {
        update.inspection.as_ref().is_some_and(|snapshot| {
            snapshot.panel == Panel::Settings
                && snapshot.offset == Some(0)
                && snapshot.view.next.is_some()
        })
    });
    let (target, next, first_setting) = {
        let update = controller.latest.lock().expect("snapshot");
        let snapshot = update.inspection.as_ref().expect("settings inspection");
        (
            snapshot.target.clone().expect("settings target"),
            snapshot.view.next.expect("settings next page"),
            snapshot.view.rows[0].key.clone(),
        )
    };
    SharedInspectorFixture {
        root,
        controller,
        id,
        target,
        pc,
        next,
        first_setting,
    }
}

fn close_shared(fx: SharedInspectorFixture) {
    drop(fx.controller);
    assert!(
        fx.root.is_absolute() && fx.root.starts_with(std::env::temp_dir()),
        "root is a temp dir"
    );
    std::fs::remove_dir_all(&fx.root).expect("remove inspector root");
}

fn select_settings_offset(fx: &SharedInspectorFixture) {
    fx.controller
        .select_inspection(InspectionSelection::with_offset(
            Panel::Settings,
            &fx.target,
            fx.next,
        ));
    wait(&fx.controller, |update| {
        update.inspection.as_ref().is_some_and(|snapshot| {
            snapshot.panel == Panel::Settings
                && snapshot.target.as_ref() == Some(&fx.target)
                && snapshot.offset == Some(fx.next)
                && snapshot
                    .view
                    .rows
                    .iter()
                    .all(|row| row.key != fx.first_setting)
                && !snapshot.view.rows.is_empty()
        })
    });
}

fn gpu_configure_draws() -> DebugCommand {
    DebugCommand::GpuConfigure {
        enabled: true,
        stop_events: vec![],
        capture: Some(GpuCapture::Draws),
        draw_range: Some([0, u64::MAX]),
        max_draws: Some(8),
        resources: Some(false),
    }
}

fn gpu_configure_send_wait(fx: &SharedInspectorFixture, configure: &DebugCommand) {
    fx.controller
        .commands
        .send(Command::DebugAt {
            target: fx.target.clone(),
            panel: Panel::Gpu,
            command: configure.clone(),
        })
        .expect("send gpu configure");
    let target = fx.target.clone();
    wait(&fx.controller, |update| {
        update
            .debug_result(Panel::Gpu)
            .is_some_and(|request| matches!(&request.status, DebugStatus::Finished { .. }))
            && target
                .resolve(&update.sessions)
                .and_then(|summary| summary.telemetry.gpu_capture.as_ref())
                .is_some_and(|ack| {
                    ack.epoch == target.epoch
                        && ack.enabled
                        && ack.capture == GpuCapture::Draws
                        && ack.draw_range == Some([0, u64::MAX])
                        && ack.max_draws == 8
                        && !ack.resources
                })
    });
}

fn gpu_initial_view(fx: &SharedInspectorFixture) {
    fx.controller
        .select_inspection(InspectionSelection::first_page(Panel::Gpu));
    let target = fx.target.clone();
    wait(&fx.controller, |update| {
        update
            .inspection
            .as_ref()
            .and_then(|snapshot| snapshot.view.gpu.as_ref())
            .is_some_and(|gpu| gpu.command_path == "batched" && gpu.snapshots_taken == Some(0))
            && target
                .resolve(&update.sessions)
                .is_some_and(|summary| summary.telemetry.gpu_capture.is_none())
    });
}

fn gpu_mcp_ack_matches(fx: &SharedInspectorFixture, configure: &DebugCommand) {
    let runtime = thread_runtime();
    let server = fx.controller.mcp_server();
    let accepted = fx
        .target
        .resolve(&fx.controller.latest.lock().expect("snapshot").sessions)
        .expect("target summary")
        .telemetry
        .gpu_capture
        .clone()
        .expect("gpu capture ack");
    let mcp_ack = tool_json(runtime.block_on(server.lotus_debug(Parameters(DebugArgs {
        session: fx.id.clone(),
        command: configure.clone(),
    }))));
    assert_eq!(
        mcp_ack["enabled"], accepted.enabled,
        "mcp ack enabled matches"
    );
    assert_eq!(
        mcp_ack["capture"],
        serde_json::to_value(accepted.capture).expect("capture value"),
        "mcp ack capture matches"
    );
    assert_eq!(
        mcp_ack["stop_events"],
        serde_json::json!(accepted.stop_events),
        "mcp ack stop_events matches"
    );
    assert_eq!(
        mcp_ack["draw_range"],
        serde_json::json!(accepted.draw_range),
        "mcp ack draw_range matches"
    );
    assert_eq!(
        mcp_ack["max_draws"], accepted.max_draws,
        "mcp ack max_draws matches"
    );
    assert_eq!(
        mcp_ack["resources"], accepted.resources,
        "mcp ack resources matches"
    );
    assert_eq!(mcp_ack["epoch"], accepted.epoch, "mcp ack epoch matches");
    drop(server);
    drop(runtime);
}

fn gpu_advance_captures(fx: &SharedInspectorFixture) {
    fx.controller
        .commands
        .send(Command::DebugAt {
            target: fx.target.clone(),
            panel: Panel::Gpu,
            command: DebugCommand::Advance { frames: 30 },
        })
        .expect("send advance");
    wait(&fx.controller, |update| {
        update.inspection.as_ref().is_some_and(|snapshot| {
            snapshot.panel == Panel::Gpu
                && snapshot.view.draws.as_ref().is_some_and(|draws| {
                    !draws.is_empty()
                        && draws.iter().all(|draw| {
                            draw.command.is_some()
                                && draw.vertices.is_some()
                                && draw.snapshot.is_some()
                        })
                })
                && snapshot.view.gpu.as_ref().is_some_and(|gpu| {
                    gpu.command_path == "per_command"
                        && gpu.snapshots_taken == Some(8)
                        && gpu.snapshots_skipped_budget.is_some_and(|count| count > 0)
                })
        })
    });
}

fn gpu_draw_loads_first(fx: &SharedInspectorFixture) {
    let command = {
        let update = fx.controller.latest.lock().expect("snapshot");
        update
            .inspection
            .as_ref()
            .expect("gpu inspection")
            .view
            .draws
            .as_ref()
            .expect("draws list")
            .iter()
            .map(|header| DebugCommand::GpuDraw { draw: header.draw })
            .next()
            .expect("first draw header")
    };
    assert!(
        matches!(command, DebugCommand::GpuDraw { .. }),
        "first capture is a gpu draw command"
    );
    fx.controller
        .commands
        .send(Command::DebugAt {
            target: fx.target.clone(),
            panel: Panel::Gpu,
            command,
        })
        .expect("send gpu draw");
    wait(&fx.controller, |update| {
        update.debug_result(Panel::Gpu).is_some_and(|request| {
            matches!(request.native_command(), Some(DebugCommand::GpuDraw { .. }))
                && matches!(&request.status, DebugStatus::Finished { view, .. }
                    if view.rows.iter().any(|row| row.key.starts_with(".capture.")))
        })
    });
    assert_eq!(
        fx.controller.inspection_selection().panel,
        Panel::Gpu,
        "selection stays on the GPU panel"
    );
}

fn timeline_event_kinds(fx: &SharedInspectorFixture) {
    use lotus_protocol::debug::EventCategory;
    let timeline = |command| {
        completed(desktop_command(
            &fx.controller,
            &fx.target,
            Panel::Timeline,
            command,
        ))
    };
    let config = timeline(DebugCommand::EventsConfigure {
        notify: None,
        history: Some(vec![EventCategory::Pica, EventCategory::Ipc]),
    });
    let mut after = config.data.as_ref().expect("events configure reply")["latest"]
        .as_u64()
        .expect("latest event sequence");
    timeline(DebugCommand::Trace { enabled: true });
    timeline(DebugCommand::Advance { frames: 2 });
    let mut kinds = std::collections::BTreeSet::new();
    for _ in 0..8 {
        let page = timeline(DebugCommand::Events { after, limit: 128 });
        let data = page.data.as_ref().expect("events page reply");
        for event in data["events"].as_array().expect("events array") {
            if let Some(kind) = event["kind"].as_str() {
                kinds.insert(kind.to_owned());
            }
        }
        after = data["next"].as_u64().expect("next event sequence");
        if data["latest"] == after {
            break;
        }
    }
    timeline(DebugCommand::Trace { enabled: false });
    assert!(
        kinds.contains("pica") && kinds.contains("ipc"),
        "timeline kinds include pica and ipc: {kinds:?}"
    );
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
fn cpu_panel_shows_registers_and_pc_instruction() {
    for new in [false, true] {
        let fx = open_inspector(new);
        let update = fx.controller.latest.lock().expect("snapshot");
        let rows = &update
            .inspection
            .as_ref()
            .expect("cpu inspection")
            .view
            .rows;
        assert!(
            rows.iter().any(|r| r.key == "r15"),
            "cpu rows include r15 (new_3ds={new})"
        );
        assert!(
            rows.iter().any(|r| r.key == "CPSR"),
            "cpu rows include CPSR (new_3ds={new})"
        );
        assert!(
            rows.iter()
                .any(|r| r.key == "instruction" && r.lane == "PC"),
            "cpu rows include the PC instruction (new_3ds={new})"
        );
        drop(update);
        close_shared(fx);
    }
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
fn settings_panels_page_by_offset() {
    for new in [false, true] {
        let fx = open_inspector(new);
        select_settings_offset(&fx);
        let update = fx.controller.latest.lock().expect("snapshot");
        let snapshot = update.inspection.as_ref().expect("settings inspection");
        assert_eq!(
            snapshot.offset,
            Some(fx.next),
            "second settings page offset (new_3ds={new})"
        );
        assert!(
            snapshot
                .view
                .rows
                .iter()
                .all(|row| row.key != fx.first_setting),
            "second page excludes the first row (new_3ds={new})"
        );
        drop(update);
        close_shared(fx);
    }
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
fn result_and_commands_panels_read_memory() {
    for new in [false, true] {
        let fx = open_inspector(new);
        fx.controller
            .select_inspection(InspectionSelection::first_page(Panel::Result));
        fx.controller
            .commands
            .send(Command::DebugAt {
                target: fx.target.clone(),
                panel: Panel::Result,
                command: DebugCommand::ReadMemory {
                    address: fx.pc,
                    length: 16,
                },
            })
            .expect("send result read_memory");
        wait(&fx.controller, |update| {
            update.debug_result(Panel::Result).is_some_and(|request| {
                matches!(&request.status, DebugStatus::Finished { view, .. }
                    if view.rows.iter().any(|r| r.key == ".bytes[15]"))
            })
        });
        fx.controller
            .select_inspection(InspectionSelection::first_page(Panel::Commands));
        fx.controller
            .commands
            .send(Command::DebugAt {
                target: fx.target.clone(),
                panel: Panel::Commands,
                command: DebugCommand::ReadMemory {
                    address: fx.pc,
                    length: 8,
                },
            })
            .expect("send commands read_memory");
        let target = fx.target.clone();
        wait(&fx.controller, |update| {
            update.debug_result(Panel::Commands).is_some_and(|request| {
                request.target == target
                    && request.operation == "read_memory"
                    && matches!(&request.status, DebugStatus::Finished { view, .. }
                        if view.rows.iter().any(|row| row.key == ".bytes[7]"))
            })
        });
        let update = fx.controller.latest.lock().expect("snapshot");
        let request = update
            .debug_result(Panel::Commands)
            .expect("commands read result");
        assert_eq!(
            request.operation, "read_memory",
            "commands panel read_memory operation (new_3ds={new})"
        );
        drop(update);
        close_shared(fx);
    }
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
fn gpu_panel_starts_batched_without_capture() {
    for new in [false, true] {
        let fx = open_inspector(new);
        gpu_initial_view(&fx);
        let update = fx.controller.latest.lock().expect("snapshot");
        assert!(
            fx.target
                .resolve(&update.sessions)
                .is_some_and(|summary| summary.telemetry.gpu_capture.is_none()),
            "no gpu capture before configure (new_3ds={new})"
        );
        drop(update);
        close_shared(fx);
    }
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
fn gpu_configure_ack_matches_over_desktop_and_mcp() {
    for new in [false, true] {
        let fx = open_inspector(new);
        gpu_initial_view(&fx);
        let configure = gpu_configure_draws();
        gpu_configure_send_wait(&fx, &configure);
        gpu_mcp_ack_matches(&fx, &configure);
        close_shared(fx);
    }
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
fn gpu_advance_captures_draws_and_loads_first_draw() {
    for new in [false, true] {
        let fx = open_inspector(new);
        gpu_initial_view(&fx);
        gpu_configure_send_wait(&fx, &gpu_configure_draws());
        gpu_advance_captures(&fx);
        gpu_draw_loads_first(&fx);
        check_gpu_capture_budget(&fx.controller, &fx.target);
        check_gpu_comparison(&fx.controller, &fx.target);
        check_gpu_saved_texture(&fx.controller, &fx.target);
        close_shared(fx);
    }
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
fn timeline_events_collect_pica_and_ipc_kinds() {
    for new in [false, true] {
        let fx = open_inspector(new);
        timeline_event_kinds(&fx);
        close_shared(fx);
    }
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
fn gpu_reconfigure_over_mcp_then_disable_returns_batched() {
    for new in [false, true] {
        let fx = open_inspector(new);
        gpu_initial_view(&fx);
        gpu_configure_send_wait(&fx, &gpu_configure_draws());
        let runtime = thread_runtime();
        let server = fx.controller.mcp_server();
        let reply = tool_json(runtime.block_on(server.lotus_debug(Parameters(DebugArgs {
            session: fx.id.clone(),
            command: DebugCommand::GpuConfigure {
                enabled: true,
                stop_events: vec![2, 7],
                capture: Some(GpuCapture::Draws),
                draw_range: Some([10, 20]),
                max_draws: Some(4096),
                resources: Some(true),
            },
        }))));
        let target = fx.target.clone();
        wait(&fx.controller, |update| {
            target
                .resolve(&update.sessions)
                .and_then(|summary| summary.telemetry.gpu_capture.as_ref())
                .is_some_and(|ack| {
                    ack.enabled
                        && ack.capture == GpuCapture::Draws
                        && ack.stop_events == [2, 7]
                        && ack.draw_range == Some([10, 20])
                        && ack.max_draws == 4096
                        && ack.resources
                        && ack.epoch == target.epoch
                })
        });
        assert_eq!(
            reply["stop_events"],
            serde_json::json!([2, 7]),
            "MCP reconfigure stop_events (new_3ds={new})"
        );
        drop(server);
        drop(runtime);
        fx.controller
            .commands
            .send(Command::DebugAt {
                target: fx.target.clone(),
                panel: Panel::Gpu,
                command: DebugCommand::GpuConfigure {
                    enabled: false,
                    stop_events: vec![],
                    capture: Some(GpuCapture::Counters),
                    draw_range: None,
                    max_draws: None,
                    resources: None,
                },
            })
            .expect("send gpu disable");
        let target = fx.target.clone();
        wait(&fx.controller, |update| {
            target
                .resolve(&update.sessions)
                .and_then(|summary| summary.telemetry.gpu_capture.as_ref())
                .is_some_and(|ack| !ack.enabled && ack.stop_events.is_empty())
                && update
                    .inspection
                    .as_ref()
                    .and_then(|snapshot| snapshot.view.gpu.as_ref())
                    .is_some_and(|gpu| gpu.command_path == "batched")
        });
        close_shared(fx);
    }
}

/// GDB ownership, then reset: the replacement session (new epoch) starts
/// stopped, accepts a listener, and a register write to 0 leaves it
/// paused at an unmapped PC. Returns the replacement listener address.
fn gdb_reset_replacement(fx: &SharedInspectorFixture) -> SocketAddr {
    check_gdb_ownership(&fx.controller, &fx.target, fx.pc);
    gdb_action(&fx.controller, &fx.target, GdbAction::Start { port: 0 });
    let before_reset = listener(&fx.controller, &fx.target);
    fx.controller
        .commands
        .send(Command::Reset(fx.id.clone()))
        .expect("send reset");
    let target = fx.target.clone();
    wait(&fx.controller, |update| {
        target.resolve(&update.sessions).is_none()
    });
    wait_port_closed(before_reset);
    gdb_action(&fx.controller, &fx.target, GdbAction::Start { port: 0 });
    let replacement = {
        let update = fx.controller.latest.lock().expect("snapshot");
        update
            .gdb_status
            .keys()
            .find(|current| current.id == fx.id)
            .expect("replacement gdb status")
            .clone()
    };
    assert_ne!(
        replacement.epoch, fx.target.epoch,
        "replacement session has a new epoch"
    );
    wait(&fx.controller, |update| {
        update
            .gdb_status
            .get(&replacement)
            .is_some_and(|status| status.state == lotus_gdb::State::Stopped)
    });
    gdb_action(&fx.controller, &replacement, GdbAction::Start { port: 0 });
    let until_stop = listener(&fx.controller, &replacement);
    fx.controller
        .select_inspection(InspectionSelection::first_page(Panel::Cpu));
    fx.controller
        .commands
        .send(Command::Pause(fx.id.clone()))
        .expect("send pause");
    wait(&fx.controller, |update| {
        replacement
            .resolve(&update.sessions)
            .is_some_and(|session| {
                session.telemetry.state == lotus_session::SessionState::Paused
                    && !session.telemetry.playing
            })
    });
    fx.controller
        .commands
        .send(Command::DebugAt {
            target: replacement.clone(),
            panel: Panel::Cpu,
            command: DebugCommand::WriteRegister {
                core: 0,
                register: 15,
                value: 0,
            },
        })
        .expect("send pc write");
    wait(&fx.controller, |update| {
        update.inspection.as_ref().is_some_and(|snapshot| {
            snapshot.target.as_ref() == Some(&replacement)
                && snapshot.panel == Panel::Cpu
                && snapshot.view.rows.iter().any(|row| {
                    row.key == "Disassembly unavailable" && row.value.contains("unmapped")
                })
                && snapshot
                    .view
                    .rows
                    .iter()
                    .any(|row| row.key == "r15" && row.value == "00000000")
                && !snapshot
                    .view
                    .rows
                    .iter()
                    .any(|row| row.key == "instruction")
        })
    });
    until_stop
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
fn gdb_reset_replacement_reports_unmapped_pc() {
    for new in [false, true] {
        let fx = open_inspector(new);
        gdb_reset_replacement(&fx);
        close_shared(fx);
    }
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_FIXTURE"]
fn large_trace_parses_in_background_and_manifest_closes() {
    for new in [false, true] {
        let fx = open_inspector(new);
        let until_stop = gdb_reset_replacement(&fx);
        fx.controller.inspector.store(false, Ordering::Release);
        fx.controller
            .select_inspection(InspectionSelection::first_page(Panel::Result));
        std::fs::create_dir_all(&fx.root).expect("root dir");
        let path = fx.root.join("large.jsonl");
        std::fs::write(
            &path,
            "{\"kind\":\"ipc\",\"sequence\":1,\"guest_ticks\":100}\n".repeat(100000),
        )
        .expect("large trace file");
        fx.controller
            .commands
            .send(Command::OpenTrace { path })
            .expect("open trace");
        wait(&fx.controller, |update| {
            update.inspection.as_ref().is_some_and(|snapshot| {
                snapshot.target.is_none()
                    && snapshot.view.rows.len() == 100000
                    && snapshot.view.lost == 0
            })
        });
        fx.controller
            .commands
            .send(Command::Stop(fx.id.clone()))
            .expect("stop session");
        wait(&fx.controller, |update| {
            update.sessions.is_empty() && update.pending == 0
        });
        wait_port_closed(until_stop);
        assert!(
            fx.controller
                .latest
                .lock()
                .expect("snapshot")
                .error
                .is_empty(),
            "no controller error after stop (new_3ds={new})"
        );
        let root = fx.root.clone();
        drop(fx.controller);
        let metadata: Value = serde_json::from_slice(
            &std::fs::read(root.join("cards/inspect/native-manifest.json")).expect("manifest"),
        )
        .expect("manifest json");
        assert_eq!(
            metadata["lifecycle"], "closed",
            "manifest lifecycle is closed"
        );
        assert!(
            metadata["pid"].is_null(),
            "manifest pid is null after close"
        );
        assert!(
            root.is_absolute() && root.starts_with(std::env::temp_dir()),
            "root is a temp dir"
        );
        std::fs::remove_dir_all(&root).expect("remove inspector root");
    }
}
/// AZAHAR gdb fixture (G3): one session on the Azahar worker with its
/// gdb status published.
struct AzaharGdbFixture {
    root: PathBuf,
    controller: DesktopController,
    target: SessionTarget,
}

fn open_azahar_gdb() -> AzaharGdbFixture {
    let worker = PathBuf::from(std::env::var_os("LOTUS_AZAHAR_WORKER").expect("azahar worker"));
    let fixture = PathBuf::from(std::env::var_os("LOTUS_FIXTURE").expect("fixture"));
    let root = std::env::temp_dir().join(format!("lotus-gdb-azahar-{}", SessionUuid::generate()));
    let mut config = HostConfig::new(worker, &root);
    config.allow_control = true;
    config.assets.insert("fixture".into(), fixture);
    let controller = DesktopController::start(config, McpMode::Off).expect("controller");
    controller
        .commands
        .send(Command::Create {
            kind: SessionKind::Secondary { parent: None },
            asset: Some("fixture".into()),
        })
        .expect("create session");
    wait(&controller, |update| !update.gdb_status.is_empty());
    let target = controller
        .latest
        .lock()
        .expect("snapshot")
        .gdb_status
        .keys()
        .next()
        .expect("gdb target")
        .clone();
    AzaharGdbFixture {
        root,
        controller,
        target,
    }
}

fn close_azahar_gdb(fx: AzaharGdbFixture) {
    drop(fx.controller);
    assert!(
        fx.root.is_absolute() && fx.root.starts_with(std::env::temp_dir()),
        "root is a temp dir"
    );
    std::fs::remove_dir_all(&fx.root).expect("remove azahar root");
}

fn azahar_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

#[test]
#[ignore = "requires LOTUS_AZAHAR_WORKER and LOTUS_FIXTURE"]
fn azahar_gdb_status_reports_no_backend_support() {
    let fx = open_azahar_gdb();
    let update = fx.controller.latest.lock().expect("snapshot");
    assert_eq!(
        update.gdb_status[&fx.target].backend, "AZAHAR",
        "gdb backend is AZAHAR"
    );
    assert_eq!(
        update.gdb_status[&fx.target].backend_support(),
        Some(false),
        "AZAHAR reports no gdb support"
    );
    drop(update);
    close_azahar_gdb(fx);
}

#[test]
#[ignore = "requires LOTUS_AZAHAR_WORKER and LOTUS_FIXTURE"]
fn azahar_gdb_start_is_refused_as_unsupported() {
    let fx = open_azahar_gdb();
    gdb_action(&fx.controller, &fx.target, GdbAction::Start { port: 0 });
    wait(&fx.controller, |update| {
        matches!(
            update.gdb_feedback.get(&fx.target),
            Some(GdbFeedback::Failed { kind: ErrorKind::Unsupported, message })
            if message.contains("requires the CITnLO backend")
        )
    });
    assert_eq!(
        fx.controller.latest.lock().expect("snapshot").gdb_status[&fx.target].address,
        None,
        "no gdb listener address after refusal"
    );
    close_azahar_gdb(fx);
}

#[test]
#[ignore = "requires LOTUS_AZAHAR_WORKER and LOTUS_FIXTURE"]
fn azahar_gdb_start_refused_over_mcp_too() {
    let fx = open_azahar_gdb();
    let runtime = azahar_runtime();
    let mcp = fx.controller.mcp_server();
    let gdb = runtime.block_on(mcp.lotus_gdb(Parameters(GdbArgs {
        session: fx.target.id.clone(),
        operation: GdbOperation::Start,
        port: 0,
    })));
    assert_eq!(gdb.is_error, Some(true), "MCP gdb start refused on AZAHAR");
    assert!(
        gdb.content[0]
            .as_text()
            .unwrap()
            .text
            .contains("requires the CITnLO backend"),
        "MCP refusal names the CITnLO backend"
    );
    close_azahar_gdb(fx);
}

#[test]
#[ignore = "requires LOTUS_AZAHAR_WORKER and LOTUS_FIXTURE"]
fn azahar_gpu_capture_refused_over_desktop_and_mcp() {
    let fx = open_azahar_gdb();
    let runtime = azahar_runtime();
    let mcp = fx.controller.mcp_server();
    let configure = DebugCommand::GpuConfigure {
        enabled: true,
        stop_events: vec![],
        capture: Some(GpuCapture::Events),
        draw_range: None,
        max_draws: None,
        resources: None,
    };
    fx.controller
        .commands
        .send(Command::DebugAt {
            target: fx.target.clone(),
            panel: Panel::Gpu,
            command: configure.clone(),
        })
        .expect("send gpu configure");
    let refused = runtime.block_on(mcp.lotus_debug(Parameters(DebugArgs {
        session: fx.target.id.clone(),
        command: configure,
    })));
    assert_eq!(
        refused.is_error,
        Some(true),
        "MCP gpu capture refused on AZAHAR"
    );
    assert!(
        refused.content[0]
            .as_text()
            .unwrap()
            .text
            .contains("gpu_capture_levels"),
        "MCP refusal names gpu_capture_levels"
    );
    wait(&fx.controller, |update| {
        update.debug_result(Panel::Gpu).is_some_and(|request| {
            matches!(
                &request.status, DebugStatus::Failed { kind: ErrorKind::Unsupported, message }
                if message.contains("gpu_capture_levels")
            )
        })
    });
    assert!(
        fx.target
            .resolve(&fx.controller.latest.lock().expect("snapshot").sessions)
            .is_some_and(|summary| summary.telemetry.gpu_capture.is_none()),
        "no gpu capture active after refusal"
    );
    close_azahar_gdb(fx);
}

#[test]
#[ignore = "requires LOTUS_AZAHAR_WORKER and LOTUS_FIXTURE"]
fn azahar_debug_commands_are_all_unsupported() {
    let fx = open_azahar_gdb();
    let runtime = azahar_runtime();
    let mcp = fx.controller.mcp_server();
    for (panel, command) in [
        (
            Panel::Memory,
            DebugCommand::Scan {
                address: 0x100000,
                length: 4,
                width: 4,
                value: 0,
            },
        ),
        (Panel::States, DebugCommand::RewindStatus),
        (
            Panel::Memory,
            DebugCommand::ScanResults {
                offset: 0,
                limit: 1,
            },
        ),
        (
            Panel::Memory,
            DebugCommand::ScanNarrow {
                mode: lotus_protocol::debug::ScanMode::Changed,
                value: None,
                upper: None,
            },
        ),
        (Panel::Timeline, DebugCommand::CitraceStatus),
        (Panel::Threads, DebugCommand::ThreadRegisters { thread: 1 }),
    ] {
        let reply = desktop_command(&fx.controller, &fx.target, panel, command.clone());
        let DebugStatus::Failed {
            kind: ErrorKind::Unsupported,
            message,
        } = reply
        else {
            panic!("AZAHAR {command:?} should be unsupported: {reply:?}");
        };
        assert!(
            message.contains("CITnLO"),
            "desktop refusal for {command:?} names CITnLO"
        );
        let refused = runtime.block_on(mcp.lotus_debug(Parameters(DebugArgs {
            session: fx.target.id.clone(),
            command,
        })));
        assert_eq!(
            refused.is_error,
            Some(true),
            "MCP refusal for the same command"
        );
        assert!(
            refused.content[0]
                .as_text()
                .unwrap()
                .text
                .contains("CITnLO"),
            "MCP refusal names CITnLO"
        );
    }
    close_azahar_gdb(fx);
}
/// CPU-steps fixture (G3): one paused session on the ARM/Thumb fixture,
/// with the arm_call/thumb_call/thumb addresses read from llvm-objdump.
struct CpuFixture {
    root: PathBuf,
    controller: DesktopController,
    runtime: tokio::runtime::Runtime,
    mcp: lotus_mcp::LotusServer,
    target: SessionTarget,
    arm_call: u32,
    thumb_call: u32,
    thumb: u32,
}

fn disassemble_fixture(elf: &std::path::Path) -> (u32, u32, u32) {
    let output = std::process::Command::new("llvm-objdump")
        .arg("-d")
        .arg(elf)
        .output()
        .expect("llvm-objdump runs");
    assert!(output.status.success(), "llvm-objdump succeeded");
    let assembly = String::from_utf8(output.stdout).expect("objdump output");
    let line_address = |line: &str| {
        u32::from_str_radix(line.trim().split_once(':').expect("line address").0, 16)
            .expect("address parses")
    };
    let arm_call = line_address(
        assembly
            .lines()
            .find(|line| line.contains("<tick>") && line.contains("\tbl\t"))
            .expect("arm call line"),
    );
    let thumb_call = line_address(
        assembly
            .lines()
            .find(|line| line.contains("<thumb_tick>") && line.contains("\tblx\t"))
            .expect("thumb call line"),
    );
    let thumb = u32::from_str_radix(
        assembly
            .lines()
            .find_map(|line| line.strip_suffix(" <thumb_tick>:"))
            .expect("thumb_tick label"),
        16,
    )
    .expect("thumb address parses");
    (arm_call, thumb_call, thumb)
}

fn open_cpu() -> CpuFixture {
    let worker = PathBuf::from(std::env::var_os("LOTUS_NATIVE_WORKER").expect("native worker"));
    let fixture = PathBuf::from(std::env::var_os("LOTUS_DEBUG_FIXTURE").expect("debug fixture"));
    let elf = fixture.with_extension("elf");
    let (arm_call, thumb_call, thumb) = disassemble_fixture(&elf);
    let root =
        std::env::temp_dir().join(format!("lotus-cpu-arm-thumb-{}", SessionUuid::generate()));
    let mut config = HostConfig::new(worker, &root);
    config.allow_control = true;
    config.assets = BTreeMap::from([("fixture".into(), fixture), ("elf".into(), elf)]);
    let controller = DesktopController::start(config, McpMode::Off).expect("controller");
    controller
        .commands
        .send(Command::Create {
            kind: SessionKind::Secondary { parent: None },
            asset: Some("fixture".into()),
        })
        .expect("create session");
    wait(&controller, |update| {
        update
            .sessions
            .iter()
            .any(|session| session.info.id == update.selected)
    });
    let target = selected_target(&controller);
    controller
        .commands
        .send(Command::Pause(target.id.clone()))
        .expect("pause session");
    wait(&controller, |update| {
        target.resolve(&update.sessions).is_some_and(|summary| {
            summary.telemetry.state == lotus_session::SessionState::Paused
                && !summary.telemetry.playing
        })
    });
    controller.inspector.store(true, Ordering::Release);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let mcp = controller.mcp_server();
    CpuFixture {
        root,
        controller,
        runtime,
        mcp,
        target,
        arm_call,
        thumb_call,
        thumb,
    }
}

fn close_cpu(fx: CpuFixture) {
    drop(fx.controller);
    assert!(
        fx.root.is_absolute() && fx.root.starts_with(std::env::temp_dir()),
        "root is a temp dir"
    );
    std::fs::remove_dir_all(&fx.root).expect("remove cpu root");
}

fn cpu_run(
    fx: &CpuFixture,
    panel: Panel,
    command: DebugCommand,
    check: &dyn Fn(&Inspection) -> bool,
) {
    let previous = fx
        .controller
        .latest
        .lock()
        .expect("snapshot")
        .debug_result(panel)
        .map(|request| request.id);
    fx.controller
        .commands
        .send(Command::DebugAt {
            target: fx.target.clone(),
            panel,
            command,
        })
        .expect("send debug command");
    let target = fx.target.clone();
    wait(&fx.controller, |update| {
        update.debug_result(panel).is_some_and(|request| {
            if request.target != target || Some(request.id) == previous {
                return false;
            }
            match &request.status {
                DebugStatus::Finished { view, .. } => {
                    assert!(check(view), "{}: {:?}", request.operation, view.rows);
                    true
                }
                DebugStatus::Failed { message, .. } => {
                    panic!("{}: {message}", request.operation)
                }
                _ => false,
            }
        })
    });
}

fn wait_pc(fx: &CpuFixture, address: u32, mode: &str) {
    let target = fx.target.clone();
    wait(&fx.controller, |update| {
        update.inspection.as_ref().is_some_and(|snapshot| {
            snapshot.panel == Panel::Cpu
                && snapshot
                    .view
                    .rows
                    .iter()
                    .any(|row| row.key == "r15" && row.value == format!("{address:08x}"))
                && snapshot
                    .view
                    .rows
                    .iter()
                    .any(|row| row.key == "CPSR" && row.value.ends_with(mode))
        }) && target
            .resolve(&update.sessions)
            .is_some_and(|summary| summary.telemetry.state == lotus_session::SessionState::Paused)
    });
}

fn requested(address: u32, view: &Inspection) -> bool {
    view.rows
        .iter()
        .any(|row| row.key == ".address" && row.value == address.to_string())
}

fn cpu_mcp_debug(fx: &CpuFixture, command: DebugCommand) -> Value {
    tool_json(
        fx.runtime
            .block_on(fx.mcp.lotus_debug(Parameters(DebugArgs {
                session: fx.target.id.clone(),
                command,
            }))),
    )
}

fn load_fixture_symbols(fx: &CpuFixture) {
    cpu_run(
        fx,
        Panel::Result,
        DebugCommand::LoadSymbols {
            asset: "elf".into(),
        },
        &|view| view.rows.iter().any(|row| row.key == ".elf_sha256"),
    );
}

fn reach_thumb_tick(fx: &CpuFixture) {
    load_fixture_symbols(fx);
    cpu_run(
        fx,
        Panel::Cpu,
        DebugCommand::RunTo {
            core: 0,
            address: fx.thumb_call,
        },
        &|view| requested(fx.thumb_call, view),
    );
    wait_pc(fx, fx.thumb_call, "ARM");
    let thumb = fx.thumb;
    cpu_run(
        fx,
        Panel::Cpu,
        DebugCommand::Step { core: 0, count: 1 },
        &|view| {
            view.rows
                .iter()
                .any(|row| row.key == ".registers[15]" && row.value == format!("{thumb:08x}"))
        },
    );
    wait_pc(fx, thumb, "Thumb");
}

fn read_watched_u32(fx: &CpuFixture, watched: u32) -> u32 {
    let data = cpu_mcp_debug(
        fx,
        DebugCommand::ReadMemory {
            address: watched,
            length: 4,
        },
    );
    u32::from_le_bytes(std::array::from_fn(|i| {
        data["bytes"][i].as_u64().expect("watched byte") as u8
    }))
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE with the adjacent owned ELF"]
fn arm_run_to_and_step_over_moves_pc_by_one_instruction() {
    let fx = open_cpu();
    load_fixture_symbols(&fx);
    cpu_run(
        &fx,
        Panel::Cpu,
        DebugCommand::RunTo {
            core: 0,
            address: fx.arm_call,
        },
        &|view| requested(fx.arm_call, view),
    );
    wait_pc(&fx, fx.arm_call, "ARM");
    cpu_run(
        &fx,
        Panel::Cpu,
        DebugCommand::StepOver { core: 0 },
        &|view| requested(fx.arm_call + 4, view),
    );
    wait_pc(&fx, fx.arm_call + 4, "ARM");
    close_cpu(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE with the adjacent owned ELF"]
fn thumb_step_lands_in_thumb_mode_at_thumb_tick() {
    let fx = open_cpu();
    reach_thumb_tick(&fx);
    let update = fx.controller.latest.lock().expect("snapshot");
    let rows = &update
        .inspection
        .as_ref()
        .expect("cpu inspection")
        .view
        .rows;
    assert!(
        rows.iter()
            .any(|row| row.key == "ELF symbol" && row.value.contains("thumb_tick")),
        "PC row names thumb_tick"
    );
    assert!(
        rows.iter()
            .any(|row| row.lane == "PC" && row.value.contains("push")),
        "PC disassembly is the thumb_tick prologue"
    );
    drop(update);
    close_cpu(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE with the adjacent owned ELF"]
fn backtrace_and_step_out_return_to_arm_caller() {
    let fx = open_cpu();
    reach_thumb_tick(&fx);
    // Execute the Thumb frame-pointer prologue first so the backtrace uses this frame.
    cpu_run(
        &fx,
        Panel::Cpu,
        DebugCommand::Step { core: 0, count: 2 },
        &|_| true,
    );
    cpu_run(
        &fx,
        Panel::Cpu,
        DebugCommand::Backtrace { core: 0, limit: 5 },
        &|view| view.rows.iter().any(|row| row.key == ".elf_sha256"),
    );
    cpu_run(
        &fx,
        Panel::Cpu,
        DebugCommand::StepOut { core: 0 },
        &|view| requested(fx.thumb_call + 4, view),
    );
    wait_pc(&fx, fx.thumb_call + 4, "ARM");
    close_cpu(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE with the adjacent owned ELF"]
fn memory_reads_match_mcp_and_patch_requires_current_bytes() {
    let fx = open_cpu();
    let watched = cpu_mcp_debug(
        &fx,
        DebugCommand::ResolveSymbol {
            query: "watched".into(),
        },
    )["addresses"][0]
        .as_u64()
        .expect("watched address") as u32;
    for address in [fx.arm_call, watched] {
        let read = DebugCommand::ReadMemory { address, length: 4 };
        let bytes = cpu_mcp_debug(&fx, read.clone())["bytes"]
            .as_array()
            .expect("read bytes")
            .clone();
        cpu_run(&fx, Panel::Memory, read, &|view| {
            bytes.iter().enumerate().all(|(index, expected)| {
                view.rows.iter().any(|row| {
                    row.key == format!(".bytes[{index}]")
                        && row.value.parse::<u8>().ok().map(u64::from) == expected.as_u64()
                })
            })
        });
    }
    let read = DebugCommand::ReadMemory {
        address: watched,
        length: 1,
    };
    let actual = cpu_mcp_debug(&fx, read.clone())["bytes"][0]
        .as_u64()
        .expect("watched byte") as u8;
    fx.controller
        .commands
        .send(Command::PatchMemory {
            target: fx.target.clone(),
            command: DebugCommand::WriteMemory {
                address: watched,
                bytes: vec![!actual],
            },
            original: vec![!actual],
        })
        .expect("send patch memory");
    wait(&fx.controller, |update| {
        update.debug_result(Panel::Memory).is_some_and(|request|
        request.operation == "write_memory" &&
        matches!(&request.status, DebugStatus::Failed { kind: ErrorKind::InvalidData, message }
            if message.contains("Guest bytes changed")))
    });
    assert_eq!(
        cpu_mcp_debug(&fx, read)["bytes"][0],
        actual,
        "refused patch left the byte unchanged"
    );
    close_cpu(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE with the adjacent owned ELF"]
fn scan_narrow_and_results_track_guest_changes() {
    let fx = open_cpu();
    let watched = cpu_mcp_debug(
        &fx,
        DebugCommand::ResolveSymbol {
            query: "watched".into(),
        },
    )["addresses"][0]
        .as_u64()
        .expect("watched address") as u32;
    let initial = read_watched_u32(&fx, watched);
    let scan = DebugCommand::Scan {
        address: watched,
        length: 4,
        width: 4,
        value: u64::from(initial),
    };
    let expected = cpu_mcp_debug(&fx, scan.clone())["matches"].clone();
    assert_eq!(
        expected[0]["address"], watched,
        "MCP scan finds the watched word first"
    );
    let generation = std::cell::Cell::new(0);
    cpu_run(&fx, Panel::Memory, scan.clone(), &|view| {
        let data = view.data.as_ref().expect("scan data");
        generation.set(data["scan_generation"].as_u64().expect("scan generation"));
        data["matches"] == expected && data["total"] == 1
    });
    let page = DebugCommand::ScanResults {
        offset: 0,
        limit: 1,
    };
    assert_eq!(
        cpu_mcp_debug(&fx, page.clone())["matches"],
        expected,
        "MCP scan results match the scan"
    );
    assert_eq!(
        cpu_mcp_debug(&fx, page.clone())["matches"],
        expected,
        "MCP scan results are stable"
    );
    cpu_run(&fx, Panel::Memory, page.clone(), &|view| {
        view.data.as_ref().expect("scan data")["matches"] == expected
    });
    cpu_run(
        &fx,
        Panel::Memory,
        DebugCommand::Advance { frames: 1 },
        &|_| true,
    );
    let changed = read_watched_u32(&fx, watched);
    assert_ne!(changed, initial, "guest changed the watched word");
    let narrow = DebugCommand::ScanNarrow {
        mode: lotus_protocol::debug::ScanMode::Changed,
        value: None,
        upper: None,
    };
    fx.controller
        .commands
        .send(Command::ScanAt {
            target: fx.target.clone(),
            command: narrow,
            generation: generation.get(),
        })
        .expect("send scan narrow");
    wait(&fx.controller, |update| {
        update.debug_result(Panel::Memory).is_some_and(|request|
        request.operation == "scan_narrow" && matches!(&request.status,
            DebugStatus::Finished { view, .. } if view.data.as_ref().unwrap()["matches"][0]["value"] == changed)
    )
    });
    let current_generation = fx
        .controller
        .latest
        .lock()
        .expect("snapshot")
        .debug_result(Panel::Memory)
        .and_then(|request| match &request.status {
            DebugStatus::Finished { view, .. } => {
                view.data.as_ref().expect("scan data")["scan_generation"].as_u64()
            }
            _ => None,
        })
        .expect("current scan generation");
    assert_eq!(
        cpu_mcp_debug(&fx, scan)["total"],
        0,
        "old value no longer scans"
    );
    fx.controller
        .commands
        .send(Command::ScanAt {
            target: fx.target.clone(),
            command: page,
            generation: current_generation,
        })
        .expect("send stale scan results");
    wait(&fx.controller, |update| {
        update.debug_result(Panel::Memory).is_some_and(|request|
        request.operation == "scan_results" && matches!(&request.status,
            DebugStatus::Failed { kind: ErrorKind::InvalidInput, message } if message.contains("replaced"))
    )
    });
    close_cpu(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE with the adjacent owned ELF"]
fn pointer_chain_follows_and_unmapped_base_is_refused() {
    let fx = open_cpu();
    let watched = cpu_mcp_debug(
        &fx,
        DebugCommand::ResolveSymbol {
            query: "watched".into(),
        },
    )["addresses"][0]
        .as_u64()
        .expect("watched address") as u32;
    let canary = cpu_mcp_debug(
        &fx,
        DebugCommand::ResolveSymbol {
            query: "canary".into(),
        },
    )["addresses"][0]
        .as_u64()
        .expect("canary address") as u32;
    cpu_mcp_debug(
        &fx,
        DebugCommand::WriteMemory {
            address: canary,
            bytes: (watched + 4).to_le_bytes().to_vec(),
        },
    );
    let pointer = DebugCommand::PointerChain {
        base: canary,
        offsets: vec![-4],
    };
    let expected = cpu_mcp_debug(&fx, pointer.clone());
    assert_eq!(
        expected["address"], watched,
        "pointer chain resolves to the watched word"
    );
    cpu_run(&fx, Panel::Memory, pointer, &|view| {
        view.data.as_ref().expect("pointer data")["hops"] == expected["hops"]
    });
    fx.controller
        .commands
        .send(Command::DebugAt {
            target: fx.target.clone(),
            panel: Panel::Memory,
            command: DebugCommand::PointerChain {
                base: 0,
                offsets: vec![0],
            },
        })
        .expect("send unmapped pointer chain");
    wait(&fx.controller, |update| {
        update.debug_result(Panel::Memory).is_some_and(|request|
        matches!(&request.status, DebugStatus::Failed { message, .. } if message.contains("unmapped"))
    )
    });
    close_cpu(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE with the adjacent owned ELF"]
fn reset_replaces_session_and_expires_scan_state() {
    let fx = open_cpu();
    fx.controller
        .commands
        .send(Command::Reset(fx.target.id.clone()))
        .expect("send reset");
    let target = fx.target.clone();
    wait(&fx.controller, |update| {
        target.resolve(&update.sessions).is_none()
            && update.inspection.as_ref().is_some_and(|snapshot| {
                snapshot
                    .target
                    .as_ref()
                    .is_some_and(|replacement| replacement.epoch != target.epoch)
                    && snapshot.view.rows.iter().all(|row| row.key != "ELF symbol")
            })
    });
    let reset = selected_target(&fx.controller);
    assert!(
        matches!(desktop_command(&fx.controller, &reset, Panel::Memory, DebugCommand::ScanResults { offset: 0, limit: 1 }),
            DebugStatus::Failed { kind: ErrorKind::InvalidInput, message } if message.contains("Start a new scan")),
        "scan results refused after reset"
    );
    fx.controller
        .commands
        .send(Command::Stop(fx.target.id.clone()))
        .expect("stop session");
    wait(&fx.controller, |update| update.sessions.is_empty());
    close_cpu(fx);
}
fn tool_error(result: CallToolResult) -> String {
    assert_eq!(result.is_error, Some(true), "{:?}", result.content);
    result.content[0].as_text().unwrap().text.clone()
}

/// `llvm-nm` address of a defined symbol, as an independent reference.
fn nm_address(elf: &std::path::Path, name: &str) -> u32 {
    let output = std::process::Command::new("llvm-nm")
        .arg(elf)
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    let line = text
        .lines()
        .find(|line| line.ends_with(&format!(" {name}")))
        .unwrap_or_else(|| panic!("{name} missing from {}", elf.display()));
    u32::from_str_radix(&line[..8], 16).unwrap()
}

/// `llvm-addr2line` file and line for an address, as an independent reference.
fn addr2line(elf: &std::path::Path, address: u32) -> (String, u32) {
    let output = std::process::Command::new("llvm-addr2line")
        .arg("-e")
        .arg(elf)
        .arg(format!("{address:#x}"))
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    let (file, line) = text.trim().rsplit_once(':').unwrap();
    let line = line.split_whitespace().next().unwrap().parse().unwrap();
    (file.replace('\\', "/"), line)
}

/// `llvm-addr2line -i` lines for an address, innermost frame first; each outer entry is
/// the call site of the frame before it.
fn inline_frames(elf: &std::path::Path, address: u32) -> Vec<u32> {
    let output = std::process::Command::new("llvm-addr2line")
        .arg("-i")
        .arg("-e")
        .arg(elf)
        .arg(format!("{address:#x}"))
        .output()
        .unwrap();
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| {
            let line = line.rsplit_once(':').unwrap().1;
            line.split_whitespace().next().unwrap().parse().unwrap()
        })
        .collect()
}

/// Result-panel rows under `prefix`, decoded from their JSON text.
fn result_rows(view: &Inspection, prefix: &str) -> BTreeMap<String, Value> {
    view.rows
        .iter()
        .filter(|row| row.key.starts_with(prefix))
        .map(|row| (row.key.clone(), serde_json::from_str(&row.value).unwrap()))
        .collect()
}

/// The same flattening the Result panel applies to a reply.
fn flatten(value: &Value, key: String, out: &mut BTreeMap<String, Value>) {
    match value {
        Value::Object(map) => map
            .iter()
            .for_each(|(name, value)| flatten(value, format!("{key}.{name}"), out)),
        Value::Array(values) => values
            .iter()
            .enumerate()
            .for_each(|(i, value)| flatten(value, format!("{key}[{i}]"), out)),
        _ => {
            out.insert(key, value.clone());
        }
    }
}

fn flattened(value: &Value, key: &str) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    flatten(value, key.into(), &mut out);
    out
}

fn sha256_file(path: &std::path::Path) -> String {
    use sha2::Digest;
    use sha2::Sha256;
    format!("{:x}", Sha256::digest(std::fs::read(path).unwrap()))
}

/// Source-identity fixture (G3): sessions A (rebuild/clang content) and
/// B (gcc content), both paused, on one controller with an MCP server.
struct SourceIdFixture {
    root: PathBuf,
    rebuild: PathBuf,
    clang: PathBuf,
    gcc: PathBuf,
    shifted: PathBuf,
    clang_elf: PathBuf,
    gcc_elf: PathBuf,
    shifted_elf: PathBuf,
    controller: DesktopController,
    runtime: tokio::runtime::Runtime,
    mcp: lotus_mcp::LotusServer,
    a: SessionTarget,
    b: SessionTarget,
}

fn create_paused(controller: &DesktopController, asset: &str, known: &[String]) -> SessionTarget {
    controller
        .commands
        .send(Command::Create {
            kind: SessionKind::Secondary { parent: None },
            asset: Some(asset.into()),
        })
        .expect("create session");
    wait(controller, |update| {
        !known.contains(&update.selected)
            && update
                .sessions
                .iter()
                .any(|summary| summary.info.id == update.selected)
    });
    let target = selected_target(controller);
    controller
        .commands
        .send(Command::Pause(target.id.clone()))
        .expect("pause session");
    wait(controller, |update| {
        target.resolve(&update.sessions).is_some_and(|summary| {
            !summary.telemetry.playing
                && summary.telemetry.state == lotus_session::SessionState::Paused
        })
    });
    target
}

fn open_source_identity() -> SourceIdFixture {
    let worker = PathBuf::from(std::env::var_os("LOTUS_NATIVE_WORKER").expect("native worker"));
    let clang = PathBuf::from(std::env::var_os("LOTUS_DEBUG_FIXTURE").expect("clang fixture"));
    let gcc = PathBuf::from(std::env::var_os("LOTUS_DEBUG_FIXTURE_GCC").expect("gcc fixture"));
    let shifted =
        PathBuf::from(std::env::var_os("LOTUS_DEBUG_FIXTURE_SHIFTED").expect("shifted fixture"));
    let (clang_elf, gcc_elf, shifted_elf) = (
        clang.with_extension("elf"),
        gcc.with_extension("elf"),
        shifted.with_extension("elf"),
    );
    let root = std::env::temp_dir().join(format!("lotus-source-id-{}", SessionUuid::generate()));
    std::fs::create_dir_all(&root).expect("root dir");
    // The worker re-reads this file on reset, so overwriting it is a rebuild.
    let rebuild = root.join("rebuild.3dsx");
    std::fs::copy(&clang, &rebuild).expect("copy clang fixture");
    let mut config = HostConfig::new(worker, root.join("host"));
    config.allow_control = true;
    config.assets = BTreeMap::from([
        ("rebuild".into(), rebuild.clone()),
        ("gcc".into(), gcc.clone()),
        ("clang_elf".into(), clang_elf.clone()),
        ("gcc_elf".into(), gcc_elf.clone()),
        ("shifted_elf".into(), shifted_elf.clone()),
    ]);
    let controller = DesktopController::start(config, McpMode::Off).expect("controller");
    let a = create_paused(&controller, "rebuild", &[]);
    let known = vec![a.id.clone()];
    let b = create_paused(&controller, "gcc", &known);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let mcp = controller.mcp_server();
    SourceIdFixture {
        root,
        rebuild,
        clang,
        gcc,
        shifted,
        clang_elf,
        gcc_elf,
        shifted_elf,
        controller,
        runtime,
        mcp,
        a,
        b,
    }
}

fn close_source_identity(fx: SourceIdFixture) {
    drop(fx.controller);
    assert!(
        fx.root.is_absolute() && fx.root.starts_with(std::env::temp_dir()),
        "root is a temp dir"
    );
    std::fs::remove_dir_all(&fx.root).expect("remove source-id root");
}

fn source_call(
    fx: &SourceIdFixture,
    target: &SessionTarget,
    command: DebugCommand,
) -> CallToolResult {
    fx.runtime
        .block_on(fx.mcp.lotus_debug(Parameters(DebugArgs {
            session: target.id.clone(),
            command,
        })))
}

fn load_symbols(asset: &str) -> DebugCommand {
    DebugCommand::LoadSymbols {
        asset: asset.into(),
    }
}

/// MCP load must fail with `message`, and the desktop load must fail
/// identically (InvalidData, same message). Returns the MCP message.
fn refused_binding(fx: &SourceIdFixture, target: &SessionTarget, asset: &str) -> String {
    let message = tool_error(source_call(fx, target, load_symbols(asset)));
    match desktop_command(&fx.controller, target, Panel::Result, load_symbols(asset)) {
        DebugStatus::Failed {
            kind,
            message: desktop,
        } => {
            assert_eq!(
                kind,
                ErrorKind::InvalidData,
                "desktop refusal kind for {asset}"
            );
            assert_eq!(desktop, message, "desktop and MCP refusal messages agree");
        }
        status => panic!("{asset} bound to the wrong build: {status:?}"),
    }
    message
}

/// Flatten a successful desktop load reply into the bound summary shape.
fn bound_summary(bound: &Inspection) -> Value {
    let row = |key: &str| {
        result_rows(bound, key)
            .remove(key)
            .expect("bound summary row")
    };
    serde_json::json!({
        "mapping": row(".mapping"), "elf_sha256": row(".elf_sha256"),
        "content": {"sha256": row(".content.sha256")}, "process": row(".process"),
        "generation": row(".generation"),
        "sections": (0..)
            .map(|i| result_rows(bound, &format!(".sections[{i}].")))
            .take_while(|fields| !fields.is_empty())
            .map(|fields| fields
                .into_iter()
                .map(|(key, value)| (key.rsplit('.').next().expect("section field").to_string(), value))
                .collect::<serde_json::Map<_, _>>())
            .collect::<Vec<_>>(),
    })
}

fn resolve_thumb_tick(fx: &SourceIdFixture, target: &SessionTarget) -> Value {
    tool_json(source_call(
        fx,
        target,
        DebugCommand::ResolveSymbol {
            query: "thumb_tick".into(),
        },
    ))["addresses"][0]
        .clone()
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE(_GCC, _SHIFTED) builds with adjacent ELFs"]
fn wrong_build_load_is_refused_on_both_clients() {
    let fx = open_source_identity();
    // A different compiler and a changed layout both fail the byte comparison.
    assert!(
        refused_binding(&fx, &fx.a, "gcc_elf").contains("differs from guest memory"),
        "gcc ELF refused for the clang session"
    );
    assert!(
        refused_binding(&fx, &fx.a, "shifted_elf").contains("differs from guest memory"),
        "shifted ELF refused for the clang session"
    );
    assert!(
        refused_binding(&fx, &fx.b, "clang_elf").contains("differs from guest memory"),
        "clang ELF refused for the gcc session"
    );
    let probe = DebugCommand::Symbolize {
        addresses: vec![0x0010_0000],
    };
    assert!(
        tool_error(source_call(&fx, &fx.a, probe)).contains("load an approved ELF"),
        "symbolize before binding is refused"
    );
    close_source_identity(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE(_GCC, _SHIFTED) builds with adjacent ELFs"]
fn correct_build_binds_with_verified_sections() {
    let fx = open_source_identity();
    let bound_reply = completed(desktop_command(
        &fx.controller,
        &fx.a,
        Panel::Result,
        load_symbols("clang_elf"),
    ));
    let bound = bound_summary(&bound_reply);
    assert_eq!(
        bound["mapping"], "verified_bytes",
        "binding verified by bytes"
    );
    assert_eq!(
        bound["elf_sha256"],
        sha256_file(&fx.clang_elf),
        "elf sha256 matches the clang ELF file"
    );
    assert_eq!(
        bound["content"]["sha256"],
        sha256_file(&fx.clang),
        "content sha256 matches the clang fixture"
    );
    assert!(
        bound["process"].as_u64().expect("process id") > 0,
        "bound process id is positive"
    );
    let sections = bound["sections"].as_array().expect("sections array");
    let section = |name: &str| {
        sections
            .iter()
            .find(|s| s["name"] == name)
            .expect("named section")
    };
    assert_eq!(section(".text")["verified"], true, ".text verified");
    assert_eq!(section(".rodata")["verified"], true, ".rodata verified");
    assert_eq!(section(".data")["verified"], false, ".data not verified");
    let bound_b = tool_json(source_call(&fx, &fx.b, load_symbols("gcc_elf")));
    assert_eq!(
        bound_b["elf_sha256"],
        sha256_file(&fx.gcc_elf),
        "gcc elf sha256 matches"
    );
    assert_eq!(
        bound_b["content"]["sha256"],
        sha256_file(&fx.gcc),
        "gcc content sha256 matches"
    );
    close_source_identity(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE(_GCC, _SHIFTED) builds with adjacent ELFs"]
fn each_session_resolves_symbols_against_its_own_build() {
    let fx = open_source_identity();
    let bound = bound_summary(&completed(desktop_command(
        &fx.controller,
        &fx.a,
        Panel::Result,
        load_symbols("clang_elf"),
    )));
    let bound_b = tool_json(source_call(&fx, &fx.b, load_symbols("gcc_elf")));
    // A/B builds share symbol names; each session resolves against its own build.
    for (target, elf, image) in [
        (&fx.a, &fx.clang_elf, &bound),
        (&fx.b, &fx.gcc_elf, &bound_b),
    ] {
        let resolve = DebugCommand::ResolveSymbol {
            query: "thumb_tick".into(),
        };
        let via_mcp = tool_json(source_call(&fx, target, resolve.clone()));
        assert_eq!(
            via_mcp["addresses"][0],
            nm_address(elf, "thumb_tick"),
            "thumb_tick resolves in the bound build"
        );
        let via_desktop = completed(desktop_command(
            &fx.controller,
            target,
            Panel::Result,
            resolve,
        ));
        assert_eq!(
            result_rows(&via_desktop, ".addresses"),
            flattened(&via_mcp["addresses"], ".addresses"),
            "desktop and MCP resolve identically"
        );

        let functions = ["tick", "thumb_tick", "main", "lotus_tick_body"];
        let mut addresses: Vec<u32> = functions.iter().map(|f| nm_address(elf, f)).collect();
        addresses.extend([nm_address(elf, "watched"), 0x0800_0000]);
        let command = DebugCommand::Symbolize {
            addresses: addresses.clone(),
        };
        let via_mcp = tool_json(source_call(&fx, target, command.clone()));
        let via_desktop = completed(desktop_command(
            &fx.controller,
            target,
            Panel::Result,
            command,
        ));
        assert_eq!(
            result_rows(&via_desktop, ".locations"),
            flattened(&via_mcp["locations"], ".locations"),
            "desktop and MCP symbolize identically"
        );
        assert_eq!(
            via_mcp["image"]["process"], image["process"],
            "symbolize image is the bound process"
        );
        let locations = via_mcp["locations"].as_array().expect("locations array");
        for (index, function) in functions.iter().enumerate() {
            let (file, line) = addr2line(elf, addresses[index]);
            let location = &locations[index];
            assert_eq!(location["section"], ".text", "{function}");
            assert_eq!(location["line"], line, "{function} in {}", elf.display());
            let reported = location["file"]
                .as_str()
                .expect("location file")
                .replace('\\', "/");
            assert!(
                file.ends_with("fixture.c") && reported.ends_with("fixture.c"),
                "{function} resolves to fixture.c"
            );
        }
        let data = &locations[functions.len()];
        assert_eq!(data["section"], ".data", "watched is in .data");
        assert_eq!(data["symbol"], "watched", "data symbol name");
        assert_eq!(data["line"], Value::Null, "data symbol has no line");
        let outside = &locations[functions.len() + 1];
        assert_eq!(
            outside["section"],
            Value::Null,
            "outside address has no section"
        );
        assert_eq!(
            outside["symbol"],
            Value::Null,
            "outside address has no symbol"
        );
    }
    close_source_identity(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE(_GCC, _SHIFTED) builds with adjacent ELFs"]
fn rebuild_reset_drops_binding_and_rebinds_shifted() {
    let fx = open_source_identity();
    let bound = bound_summary(&completed(desktop_command(
        &fx.controller,
        &fx.a,
        Panel::Result,
        load_symbols("clang_elf"),
    )));
    tool_json(source_call(&fx, &fx.b, load_symbols("gcc_elf")));
    // A rebuild with a changed layout: reset re-reads the file and drops the binding.
    std::fs::copy(&fx.shifted, &fx.rebuild).expect("copy shifted fixture");
    tool_json(source_call(&fx, &fx.a, DebugCommand::Reset));
    let probe = DebugCommand::Symbolize {
        addresses: vec![0x0010_0000],
    };
    let stale = tool_error(source_call(&fx, &fx.a, probe.clone()));
    assert!(
        stale.contains("ELF binding dropped: guest epoch"),
        "binding dropped on reset: {stale}"
    );
    let old = tool_error(source_call(&fx, &fx.a, load_symbols("clang_elf")));
    assert!(
        old.contains("differs from guest memory"),
        "old ELF refused after rebuild: {old}"
    );
    let rebound = tool_json(source_call(&fx, &fx.a, load_symbols("shifted_elf")));
    assert_eq!(
        rebound["content"]["sha256"],
        sha256_file(&fx.shifted),
        "rebound content is the shifted fixture"
    );
    assert!(
        rebound["generation"].as_u64().expect("generation")
            > bound["generation"].as_u64().expect("bound generation"),
        "rebound generation advanced"
    );
    assert_eq!(
        resolve_thumb_tick(&fx, &fx.a),
        nm_address(&fx.shifted_elf, "thumb_tick"),
        "A resolves against the shifted build"
    );
    // The sibling's binding is unaffected by A's reset.
    assert_eq!(
        resolve_thumb_tick(&fx, &fx.b),
        nm_address(&fx.gcc_elf, "thumb_tick"),
        "B still resolves against the gcc build"
    );
    close_source_identity(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE(_GCC, _SHIFTED) builds with adjacent ELFs"]
fn svc_exit_removes_process_and_unmaps_bound_sections() {
    let fx = open_source_identity();
    let bound_b = tool_json(source_call(&fx, &fx.b, load_symbols("gcc_elf")));
    // svcExitProcess removes B's process and its mappings within the same epoch.
    let mode = nm_address(&fx.gcc_elf, "mode");
    tool_json(source_call(
        &fx,
        &fx.b,
        DebugCommand::WriteMemory {
            address: mode,
            bytes: vec![9, 0, 0, 0],
        },
    ));
    tool_json(source_call(&fx, &fx.b, DebugCommand::Advance { frames: 2 }));
    let processes = tool_json(source_call(&fx, &fx.b, DebugCommand::Processes));
    assert!(
        processes["processes"]
            .as_array()
            .expect("processes array")
            .iter()
            .all(|p| p["id"] != bound_b["process"]),
        "bound process gone after exit: {processes}"
    );
    let probe = DebugCommand::Symbolize {
        addresses: vec![0x0010_0000],
    };
    let exited = tool_error(source_call(&fx, &fx.b, probe));
    assert!(
        exited.contains("no longer maps the bound ELF sections"),
        "symbolize after exit refused: {exited}"
    );
    for target in [&fx.a, &fx.b] {
        fx.controller
            .commands
            .send(Command::Stop(target.id.clone()))
            .expect("stop session");
    }
    wait(&fx.controller, |update| update.sessions.is_empty());
    close_source_identity(fx);
}
/// Line of the `// @name` marker in the owned C++ source fixture.
fn marker(name: &str) -> u32 {
    let source =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/source/fixture.cpp");
    let text = std::fs::read_to_string(source).unwrap();
    let tag = format!("// @{name}");
    text.lines()
        .position(|line| line.trim_end().ends_with(&tag))
        .unwrap_or_else(|| panic!("marker {name} missing")) as u32
        + 1
}

/// Source-steps fixture (G3): three paused sessions (app/clang, gcc, C
/// fixture) on one controller with an MCP server.
struct SourceStepsFixture {
    root: PathBuf,
    app: PathBuf,
    app_elf: PathBuf,
    shifted: PathBuf,
    shifted_elf: PathBuf,
    clang_elf: PathBuf,
    gcc_elf: PathBuf,
    c_elf: PathBuf,
    controller: DesktopController,
    runtime: tokio::runtime::Runtime,
    mcp: lotus_mcp::LotusServer,
    a: SessionTarget,
    b: SessionTarget,
    c: SessionTarget,
}

fn dwarf_first_file(elf: &std::path::Path) -> String {
    let (start, _) = sites_of(elf, marker("frame_first"));
    addr2line(elf, start).0
}

fn create_paused_source(
    controller: &DesktopController,
    asset: &str,
    known: &[String],
) -> SessionTarget {
    controller
        .commands
        .send(Command::Create {
            kind: SessionKind::Secondary { parent: None },
            asset: Some(asset.into()),
        })
        .expect("create session");
    wait(controller, |update| {
        !known.contains(&update.selected)
            && update
                .sessions
                .iter()
                .any(|summary| summary.info.id == update.selected)
    });
    let target = selected_target(controller);
    controller
        .commands
        .send(Command::Pause(target.id.clone()))
        .expect("pause session");
    wait(controller, |update| {
        target.resolve(&update.sessions).is_some_and(|summary| {
            !summary.telemetry.playing
                && summary.telemetry.state == lotus_session::SessionState::Paused
        })
    });
    target
}

fn stripped_elf(
    root: &std::path::Path,
    clang_elf: &std::path::Path,
    gcc_elf: &std::path::Path,
) -> (PathBuf, String) {
    let stripped = root.join("stripped.elf");
    let status = std::process::Command::new("llvm-objcopy")
        .arg("--strip-debug")
        .arg(clang_elf)
        .arg(&stripped)
        .status()
        .expect("llvm-objcopy runs");
    assert!(status.success(), "llvm-objcopy strip-debug succeeded");
    // Both compilers record the same DWARF directory for the fixture.
    let dwarf_file = dwarf_first_file(clang_elf);
    assert_eq!(
        dwarf_file,
        dwarf_first_file(gcc_elf),
        "same DWARF directory for both builds"
    );
    let dwarf_dir = dwarf_file
        .rsplit_once('/')
        .expect("dwarf file path")
        .0
        .to_string();
    (stripped, dwarf_dir)
}

fn open_source_steps() -> SourceStepsFixture {
    let worker = PathBuf::from(std::env::var_os("LOTUS_NATIVE_WORKER").expect("native worker"));
    let clang = PathBuf::from(std::env::var_os("LOTUS_SOURCE_FIXTURE").expect("clang fixture"));
    let gcc = PathBuf::from(std::env::var_os("LOTUS_SOURCE_FIXTURE_GCC").expect("gcc fixture"));
    let shifted =
        PathBuf::from(std::env::var_os("LOTUS_SOURCE_FIXTURE_SHIFTED").expect("shifted fixture"));
    let c_fixture = PathBuf::from(std::env::var_os("LOTUS_DEBUG_FIXTURE").expect("c fixture"));
    let (clang_elf, gcc_elf, shifted_elf, c_elf) = (
        clang.with_extension("elf"),
        gcc.with_extension("elf"),
        shifted.with_extension("elf"),
        c_fixture.with_extension("elf"),
    );
    let root = std::env::temp_dir().join(format!("lotus-source-step-{}", SessionUuid::generate()));
    std::fs::create_dir_all(root.join("src")).expect("src dir");
    // The worker re-reads content on reset and the host re-reads the ELF asset when it
    // re-binds, so overwriting both files is a rebuild.
    let (app, app_elf) = (root.join("app.3dsx"), root.join("app.elf"));
    std::fs::copy(&clang, &app).expect("copy clang fixture");
    std::fs::copy(&clang_elf, &app_elf).expect("copy clang elf");
    let (stripped, dwarf_dir) = stripped_elf(&root, &clang_elf, &gcc_elf);

    let mut config = HostConfig::new(worker, root.join("host"));
    config.allow_control = true;
    config.assets = BTreeMap::from([
        ("app".into(), app.clone()),
        ("gcc".into(), gcc.clone()),
        ("c".into(), c_fixture.clone()),
        ("app_elf".into(), app_elf.clone()),
        ("gcc_elf".into(), gcc_elf.clone()),
        ("c_elf".into(), c_elf.clone()),
        ("stripped_elf".into(), stripped),
    ]);
    config.source_roots = BTreeMap::from([(
        "fixture".into(),
        lotus_session::supervisor::SourceRoot {
            path: root.join("src"),
            from: Some(dwarf_dir),
        },
    )]);
    let controller = DesktopController::start(config, McpMode::Off).expect("controller");
    let a = create_paused_source(&controller, "app", &[]);
    let known = vec![a.id.clone()];
    let b = create_paused_source(&controller, "gcc", &known);
    let known = vec![a.id.clone(), b.id.clone()];
    let c = create_paused_source(&controller, "c", &known);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let mcp = controller.mcp_server();
    SourceStepsFixture {
        root,
        app,
        app_elf,
        shifted,
        shifted_elf,
        clang_elf,
        gcc_elf,
        c_elf,
        controller,
        runtime,
        mcp,
        a,
        b,
        c,
    }
}

fn close_source_steps(fx: SourceStepsFixture) {
    drop(fx.controller);
    assert!(
        fx.root.is_absolute() && fx.root.starts_with(std::env::temp_dir()),
        "root is a temp dir"
    );
    std::fs::remove_dir_all(&fx.root).expect("remove source-steps root");
}

fn steps_call(
    fx: &SourceStepsFixture,
    target: &SessionTarget,
    command: DebugCommand,
) -> CallToolResult {
    fx.runtime
        .block_on(fx.mcp.lotus_debug(Parameters(DebugArgs {
            session: target.id.clone(),
            command,
        })))
}

fn source_ok(fx: &SourceStepsFixture, target: &SessionTarget, command: DebugCommand) -> Value {
    tool_json(steps_call(fx, target, command))
}

fn load_symbols_cmd(asset: &str) -> DebugCommand {
    DebugCommand::LoadSymbols {
        asset: asset.into(),
    }
}

fn set_source_breakpoint(
    fx: &SourceStepsFixture,
    target: &SessionTarget,
    file: &str,
    line: u32,
) -> Value {
    source_ok(
        fx,
        target,
        DebugCommand::SourceBreakpointSet {
            file: file.into(),
            line,
        },
    )
}

fn source_step(fx: &SourceStepsFixture, target: &SessionTarget, mode: SourceStepMode) -> Value {
    source_ok(
        fx,
        target,
        DebugCommand::SourceStep {
            core: 0,
            mode,
            max_instructions: 10_000,
        },
    )
}

fn site_ids_of(breakpoint: &Value) -> Vec<Value> {
    breakpoint["sites"]
        .as_array()
        .expect("breakpoint sites")
        .iter()
        .map(|site| site["breakpoint"].clone())
        .collect()
}

/// Resume and wait for one of `ids` to stop the guest; returns the PC.
fn run_to_hit(fx: &SourceStepsFixture, target: &SessionTarget, ids: &[Value]) -> u32 {
    source_ok(fx, target, DebugCommand::Continue);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let status = source_ok(fx, target, DebugCommand::Status);
        if status["paused"] == true
            && status["stop"]["reason"] == "breakpoint"
            && ids.contains(&status["stop"]["breakpoint"])
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no source breakpoint hit: {status}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    source_ok(fx, target, DebugCommand::Registers { core: 0 })["registers"][15]
        .as_u64()
        .expect("pc register") as u32
}

/// Assert a step result stopped at `marker_name`'s statement with the
/// expected certainty, inline depth bookkeeping and register PC.
fn expect_step(
    fx: &SourceStepsFixture,
    target: &SessionTarget,
    elf: &std::path::Path,
    result: &Value,
    marker_name: &str,
    label: &str,
) {
    let location = &result["location"];
    let pc = location["pc"].as_u64().expect("location pc") as u32;
    // Entering an inlined frame from its call site executes nothing.
    match result["reason"].as_str().expect("step reason") {
        "statement" => {}
        "entered_inline" => assert_eq!(result["instructions"], 0, "{label}: {result}"),
        other => panic!("{label}: {other}: {result}"),
    }
    assert_eq!(location["line"], marker(marker_name), "{label}: {result}");
    // At an inlined subroutine's entry the stop shows its call site in the caller.
    let hidden = location["hidden_inline_frames"]
        .as_u64()
        .expect("hidden inline frames") as usize;
    let certainty = if hidden > 0 {
        "inline_call_site"
    } else {
        "statement_start"
    };
    assert_eq!(location["certainty"], certainty, "{label}: {result}");
    assert_eq!(
        inline_frames(elf, pc)[hidden],
        marker(marker_name),
        "{label}"
    );
    assert_eq!(
        source_ok(fx, target, DebugCommand::Registers { core: 0 })["registers"][15],
        pc,
        "{label}"
    );
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER, LOTUS_SOURCE_FIXTURE(_GCC, _SHIFTED) and LOTUS_DEBUG_FIXTURE builds with adjacent ELFs"]
fn source_breakpoint_without_binding_or_dwarf_is_refused() {
    let fx = open_source_steps();
    let cpp = "fixture.cpp";
    // Without a binding, and with a binding that has no DWARF, source requests refuse.
    let unbound = tool_error(steps_call(
        &fx,
        &fx.a,
        DebugCommand::SourceBreakpointSet {
            file: cpp.into(),
            line: marker("frame_first"),
        },
    ));
    assert!(unbound.contains("load an approved ELF"), "{unbound}");
    source_ok(&fx, &fx.a, load_symbols_cmd("stripped_elf"));
    let no_lines = tool_error(steps_call(
        &fx,
        &fx.a,
        DebugCommand::SourceBreakpointSet {
            file: cpp.into(),
            line: marker("frame_first"),
        },
    ));
    assert!(no_lines.contains("no DWARF line table"), "{no_lines}");
    let no_step = tool_error(steps_call(
        &fx,
        &fx.a,
        DebugCommand::SourceStep {
            core: 0,
            mode: SourceStepMode::Over,
            max_instructions: 100,
        },
    ));
    assert!(no_step.contains("no DWARF line information"), "{no_step}");
    close_source_steps(fx);
}

fn assert_desktop_step_line(fx: &SourceStepsFixture, target: &SessionTarget, label: &str) {
    // Through the desktop request path the reply is the same typed result.
    let desktop = completed(desktop_command(
        &fx.controller,
        target,
        Panel::Result,
        DebugCommand::SourceStep {
            core: 0,
            mode: SourceStepMode::Over,
            max_instructions: 10_000,
        },
    ));
    let line = result_rows(&desktop, ".location.line")
        .remove(".location.line")
        .expect("desktop step line");
    assert_eq!(line, marker("frame_store"), "{label} desktop step line");
}

fn hit_first_breakpoint(
    fx: &SourceStepsFixture,
    target: &SessionTarget,
    elf: &std::path::Path,
    label: &str,
) {
    let first = set_source_breakpoint(fx, target, "fixture.cpp", marker("frame_first"));
    assert_eq!(first["state"], "armed", "{label} first breakpoint armed");
    let (address, _) = sites_of(elf, marker("frame_first"));
    assert_eq!(first["sites"][0]["address"], address, "{label}");
    assert_eq!(
        first["sites"].as_array().expect("first sites").len(),
        1,
        "{label} first breakpoint site count"
    );
    let listed = source_ok(fx, target, DebugCommand::SourceBreakpoints);
    let desktop = completed(desktop_command(
        &fx.controller,
        target,
        Panel::Result,
        DebugCommand::SourceBreakpoints,
    ));
    assert_eq!(
        result_rows(&desktop, ".source_breakpoints"),
        flattened(&listed["source_breakpoints"], ".source_breakpoints"),
        "{label} listed breakpoints match"
    );
    assert_eq!(
        run_to_hit(fx, target, &site_ids_of(&first)),
        address,
        "{label}"
    );
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER, LOTUS_SOURCE_FIXTURE(_GCC, _SHIFTED) and LOTUS_DEBUG_FIXTURE builds with adjacent ELFs"]
fn source_steps_over_into_and_out_match_both_builds() {
    let fx = open_source_steps();
    source_ok(&fx, &fx.a, load_symbols_cmd("app_elf"));
    source_ok(&fx, &fx.b, load_symbols_cmd("gcc_elf"));
    // A line can be ambiguous across files; `fixture.cpp` names exactly one here.
    for (target, elf) in [(&fx.a, &fx.clang_elf), (&fx.b, &fx.gcc_elf)] {
        let label = elf.display().to_string();
        hit_first_breakpoint(&fx, target, elf, &label);

        let over = source_step(&fx, target, SourceStepMode::Over);
        expect_step(&fx, target, elf, &over, "frame_call_thumb", &label);
        assert_eq!(
            over["epoch"],
            source_ok(&fx, target, DebugCommand::Status)["epoch"],
            "{label} epoch"
        );
        assert!(
            over["thread"].as_u64().expect("step thread") > 0,
            "{label} step thread id"
        );
        // ARM calling Thumb: clang emits BLX, GCC's linker routes through a veneer.
        let over = source_step(&fx, target, SourceStepMode::Over);
        expect_step(&fx, target, elf, &over, "frame_call_method", &label);
        assert_eq!(over["calls_stepped_over"], 1, "{label}: {over}");
        let into = source_step(&fx, target, SourceStepMode::Into);
        expect_step(&fx, target, elf, &into, "method_body", &label);
        assert!(
            into["location"]["function"]
                .as_str()
                .expect("method function")
                .contains("Accumulator3add"),
            "{label}: {into}"
        );
        let out = source_step(&fx, target, SourceStepMode::Out);
        assert_eq!(out["reason"], "returned", "{label}: {out}");
        assert_eq!(
            out["location"]["line"],
            marker("frame_call_method"),
            "{label} out line"
        );
        expect_step(
            &fx,
            target,
            elf,
            &source_step(&fx, target, SourceStepMode::Over),
            "frame_inline",
            &label,
        );
        let inlined = source_step(&fx, target, SourceStepMode::Into);
        expect_step(&fx, target, elf, &inlined, "inline_body", &label);
        assert_eq!(inlined["location"]["inline_depth"], 1, "{label}: {inlined}");
        let inner = source_step(&fx, target, SourceStepMode::Over);
        assert_eq!(
            inner["location"]["line"],
            marker("inline_body") + 1,
            "{label} inner line"
        );
        assert_eq!(inner["location"]["inline_depth"], 1, "{label} inner depth");
        let back = source_step(&fx, target, SourceStepMode::Over);
        expect_step(&fx, target, elf, &back, "frame_inline", &label);
        assert_eq!(back["location"]["inline_depth"], 0, "{label} back depth");
        assert_desktop_step_line(&fx, target, &label);
    }
    close_source_steps(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER, LOTUS_SOURCE_FIXTURE(_GCC, _SHIFTED) and LOTUS_DEBUG_FIXTURE builds with adjacent ELFs"]
fn inline_call_site_breakpoint_over_skips_and_into_enters() {
    let fx = open_source_steps();
    source_ok(&fx, &fx.a, load_symbols_cmd("app_elf"));
    source_ok(&fx, &fx.b, load_symbols_cmd("gcc_elf"));
    for (target, elf) in [(&fx.a, &fx.clang_elf), (&fx.b, &fx.gcc_elf)] {
        let label = elf.display().to_string();
        let first = set_source_breakpoint(&fx, target, "fixture.cpp", marker("frame_first"));
        run_to_hit(&fx, target, &site_ids_of(&first));
        // Over from the inlined call skips the inlined body.
        source_ok(
            &fx,
            target,
            DebugCommand::SourceBreakpointRemove {
                id: first["id"].as_u64().expect("first breakpoint id"),
            },
        );
        // GCC emits no row for this line before the inlined body; the site is the inline
        // entry, shown at its call site.
        let inline_line = set_source_breakpoint(&fx, target, "fixture.cpp", marker("frame_inline"));
        assert_eq!(
            inline_line["sites"].as_array().expect("inline sites").len(),
            1,
            "{label}: {inline_line}"
        );
        let ids = site_ids_of(&inline_line);
        run_to_hit(&fx, target, &ids);
        let skipped = source_step(&fx, target, SourceStepMode::Over);
        expect_step(&fx, target, elf, &skipped, "frame_store", &label);
        assert_eq!(
            skipped["location"]["inline_depth"], 0,
            "{label} skipped depth"
        );
        // Into the inlined body, then out of it to the rest of its call line.
        run_to_hit(&fx, target, &ids);
        let entered = source_step(&fx, target, SourceStepMode::Into);
        assert_eq!(
            entered["location"]["line"],
            marker("inline_body"),
            "{label}: {entered}"
        );
        assert_eq!(
            entered["location"]["inline_depth"], 1,
            "{label} entered depth"
        );
        let left = source_step(&fx, target, SourceStepMode::Out);
        assert_eq!(left["reason"], "returned", "{label}: {left}");
        assert_eq!(left["location"]["inline_depth"], 0, "{label} left depth");
        assert_eq!(
            left["location"]["line"],
            marker("frame_inline"),
            "{label}: {left}"
        );
        expect_step(
            &fx,
            target,
            elf,
            &source_step(&fx, target, SourceStepMode::Over),
            "frame_store",
            &label,
        );
        source_ok(
            &fx,
            target,
            DebugCommand::SourceBreakpointRemove {
                id: inline_line["id"].as_u64().expect("inline breakpoint id"),
            },
        );
    }
    close_source_steps(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER, LOTUS_SOURCE_FIXTURE(_GCC, _SHIFTED) and LOTUS_DEBUG_FIXTURE builds with adjacent ELFs"]
fn thumb_callee_step_lands_thumb_and_out_uses_debug_frame() {
    let fx = open_source_steps();
    source_ok(&fx, &fx.a, load_symbols_cmd("app_elf"));
    source_ok(&fx, &fx.b, load_symbols_cmd("gcc_elf"));
    for (target, elf) in [(&fx.a, &fx.clang_elf), (&fx.b, &fx.gcc_elf)] {
        let label = elf.display().to_string();
        // Into the Thumb callee stops after its prologue, in Thumb state.
        let call_line =
            set_source_breakpoint(&fx, target, "fixture.cpp", marker("frame_call_thumb"));
        run_to_hit(&fx, target, &site_ids_of(&call_line));
        let thumb = source_step(&fx, target, SourceStepMode::Into);
        expect_step(&fx, target, elf, &thumb, "thumb_body", &label);
        assert_eq!(thumb["location"]["thumb"], true, "{label} thumb location");
        let cpsr = source_ok(&fx, target, DebugCommand::Registers { core: 0 })["cpsr"]
            .as_u64()
            .expect("cpsr value");
        assert_ne!(cpsr & 0x20, 0, "{label}: CPSR T bit");
        let out = source_step(&fx, target, SourceStepMode::Out);
        assert_eq!(out["reason"], "returned", "{label}: {out}");
        assert_eq!(
            out["location"]["line"],
            marker("frame_call_thumb"),
            "{label} out line"
        );
        // The return address comes from `.debug_frame`, not a frame-pointer walk.
        assert_eq!(out["unwind"], "debug_frame", "{label}: {out}");
        assert_eq!(
            out["location"]["certainty"], "inside_statement",
            "{label} out certainty"
        );
    }
    close_source_steps(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER, LOTUS_SOURCE_FIXTURE(_GCC, _SHIFTED) and LOTUS_DEBUG_FIXTURE builds with adjacent ELFs"]
fn exhausted_budget_reports_inside_statement() {
    let fx = open_source_steps();
    source_ok(&fx, &fx.a, load_symbols_cmd("app_elf"));
    source_ok(&fx, &fx.b, load_symbols_cmd("gcc_elf"));
    for (target, elf) in [(&fx.a, &fx.clang_elf), (&fx.b, &fx.gcc_elf)] {
        let label = elf.display().to_string();
        // An exhausted budget reports where it stopped, not a guessed line. `frame_first`
        // spans several instructions in both builds.
        let first = set_source_breakpoint(&fx, target, "fixture.cpp", marker("frame_first"));
        run_to_hit(&fx, target, &site_ids_of(&first));
        let budget = source_ok(
            &fx,
            target,
            DebugCommand::SourceStep {
                core: 0,
                mode: SourceStepMode::Over,
                max_instructions: 1,
            },
        );
        assert_eq!(budget["reason"], "budget", "{label}: {budget}");
        assert_eq!(budget["instructions"], 1, "{label} budget instructions");
        assert_eq!(
            budget["location"]["certainty"], "inside_statement",
            "{label} budget certainty"
        );
        assert_eq!(
            budget["location"]["line"],
            marker("frame_first"),
            "{label} budget line"
        );
        source_ok(
            &fx,
            target,
            DebugCommand::SourceBreakpointRemove {
                id: first["id"].as_u64().expect("first breakpoint id"),
            },
        );
    }
    close_source_steps(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER, LOTUS_SOURCE_FIXTURE(_GCC, _SHIFTED) and LOTUS_DEBUG_FIXTURE builds with adjacent ELFs"]
fn excerpt_denied_outside_root_then_md5_verified_inside_root() {
    let fx = open_source_steps();
    source_ok(&fx, &fx.a, load_symbols_cmd("app_elf"));
    // Excerpts only from a configured root, checked against the DWARF 5 MD5 when present.
    let excerpt = DebugCommand::SourceExcerpt {
        file: "fixture.cpp".into(),
        line: marker("frame_inline"),
        context: 2,
    };
    let denied = tool_error(steps_call(&fx, &fx.a, excerpt.clone()));
    assert!(
        denied.contains("not below a configured source root"),
        "excerpt outside the root refused: {denied}"
    );
    let local = fx.root.join("src/fixture.cpp");
    std::fs::copy(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/source/fixture.cpp"),
        &local,
    )
    .expect("copy fixture source");
    let text = source_ok(&fx, &fx.a, excerpt.clone());
    assert_eq!(
        text["checksum"], "md5_verified",
        "excerpt checksum verified"
    );
    assert_eq!(
        text["lines"].as_array().expect("excerpt lines").len(),
        5,
        "excerpt line count"
    );
    assert!(
        text["lines"][2]["text"]
            .as_str()
            .expect("excerpt line text")
            .contains("// @frame_inline"),
        "excerpt center line is the marked line"
    );
    let desktop = completed(desktop_command(
        &fx.controller,
        &fx.a,
        Panel::Result,
        excerpt.clone(),
    ));
    assert_eq!(
        result_rows(&desktop, ".lines"),
        flattened(&text["lines"], ".lines"),
        "desktop excerpt matches MCP"
    );
    close_source_steps(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER, LOTUS_SOURCE_FIXTURE(_GCC, _SHIFTED) and LOTUS_DEBUG_FIXTURE builds with adjacent ELFs"]
fn cpu_line_row_toggles_breakpoint() {
    let fx = open_source_steps();
    source_ok(&fx, &fx.a, load_symbols_cmd("app_elf"));
    // The CPU inspector shows the source of the PC's line; its row toggles a breakpoint.
    fx.controller
        .commands
        .send(Command::Select(fx.a.id.clone()))
        .expect("select target");
    fx.controller
        .select_inspection(InspectionSelection::first_page(Panel::Cpu));
    fx.controller.inspector.store(true, Ordering::Release);
    let pc_now = source_ok(&fx, &fx.a, DebugCommand::Registers { core: 0 })["registers"][15]
        .as_u64()
        .expect("pc register") as u32;
    let pc_line = addr2line(&fx.clang_elf, pc_now).1;
    let line_row = |marked: Option<bool>| -> (String, Option<DebugCommand>) {
        let mut found: Option<(String, Option<DebugCommand>)> = None;
        let a = fx.a.clone();
        wait(&fx.controller, |update| {
            found = update
                .inspection
                .as_ref()
                .filter(|snapshot| {
                    snapshot.panel == Panel::Cpu && snapshot.target.as_ref() == Some(&a)
                })
                .and_then(|snapshot| snapshot.view.rows.iter().find(|row| row.lane == "Line"))
                .filter(|row| marked.is_none_or(|marked| row.key.starts_with("● ") == marked))
                .map(|row| (row.key.clone(), row.action.clone()));
            found.is_some()
        });
        let (key, action) = found.expect("line row");
        assert_eq!(
            key.trim_start_matches("● "),
            pc_line.to_string(),
            "line row names the PC line: {key:?}"
        );
        (key, action)
    };
    let (before, _) = line_row(None);
    let marked = before.starts_with("● ");
    for expected in [!marked, marked] {
        let (_key, action) = line_row(Some(!expected));
        let action = action.expect("line row action");
        assert!(
            matches!(
                (&action, expected),
                (DebugCommand::SourceBreakpointSet { .. }, true)
                    | (DebugCommand::SourceBreakpointRemove { .. }, false)
            ),
            "line row action toggles toward marked={expected}: {action:?}"
        );
        completed(desktop_command(&fx.controller, &fx.a, Panel::Cpu, action));
        line_row(Some(expected));
    }
    fx.controller.inspector.store(false, Ordering::Release);
    close_source_steps(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER, LOTUS_SOURCE_FIXTURE(_GCC, _SHIFTED) and LOTUS_DEBUG_FIXTURE builds with adjacent ELFs"]
fn gcc_excerpt_has_no_checksum_and_edited_source_md5_differs() {
    let fx = open_source_steps();
    source_ok(&fx, &fx.a, load_symbols_cmd("app_elf"));
    let excerpt = DebugCommand::SourceExcerpt {
        file: "fixture.cpp".into(),
        line: marker("frame_inline"),
        context: 2,
    };
    let local = fx.root.join("src/fixture.cpp");
    std::fs::copy(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/source/fixture.cpp"),
        &local,
    )
    .expect("copy fixture source");
    // GCC's line table records no checksum; the excerpt says so instead of claiming one.
    assert_eq!(
        source_ok(&fx, &fx.b, excerpt.clone())["checksum"],
        "not_recorded",
        "gcc excerpt checksum not recorded"
    );
    let mut edited = std::fs::read(&local).expect("read fixture source");
    edited.extend_from_slice(b"// edited after the build\n");
    std::fs::write(&local, edited).expect("edit fixture source");
    let changed = tool_error(steps_call(&fx, &fx.a, excerpt));
    assert!(
        changed.contains("MD5 differs"),
        "edited source excerpt refused: {changed}"
    );
    close_source_steps(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER, LOTUS_SOURCE_FIXTURE(_GCC, _SHIFTED) and LOTUS_DEBUG_FIXTURE builds with adjacent ELFs"]
fn reset_rebinds_breakpoint_at_same_address() {
    let fx = open_source_steps();
    source_ok(&fx, &fx.a, load_symbols_cmd("app_elf"));
    // Restart: reset re-binds the same ELF and re-arms at the same address.
    let armed = set_source_breakpoint(&fx, &fx.a, "fixture.cpp", marker("frame_inline"));
    let (clang_address, _) = sites_of(&fx.clang_elf, marker("frame_inline"));
    assert_eq!(
        armed["sites"][0]["address"], clang_address,
        "armed at the clang frame_inline address"
    );
    // Clang resumes this line after the inlined call with a second statement row in the
    // same scope; it is one breakpoint location, not two.
    assert_eq!(
        armed["sites"].as_array().expect("armed sites").len(),
        1,
        "one breakpoint location: {armed}"
    );
    let reset = source_ok(&fx, &fx.a, DebugCommand::Reset);
    let rebound = &reset["source_breakpoints"];
    assert_eq!(
        rebound["rebound"], "app_elf",
        "reset rebinds app_elf: {reset}"
    );
    let entry = &rebound["image"]["source_breakpoints"][0];
    assert_eq!(entry["state"], "armed", "rebound breakpoint armed: {reset}");
    assert_eq!(
        entry["sites"][0]["address"], clang_address,
        "rebound address"
    );
    assert_ne!(
        entry["sites"][0]["breakpoint"], armed["sites"][0]["breakpoint"],
        "rebound breakpoint gets a fresh id"
    );
    assert_eq!(
        run_to_hit(&fx, &fx.a, &site_ids_of(entry)),
        clang_address,
        "rebound breakpoint hits at the same address"
    );
    close_source_steps(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER, LOTUS_SOURCE_FIXTURE(_GCC, _SHIFTED) and LOTUS_DEBUG_FIXTURE builds with adjacent ELFs"]
fn rebuild_moves_breakpoint_and_drops_old_address() {
    let fx = open_source_steps();
    source_ok(&fx, &fx.a, load_symbols_cmd("app_elf"));
    set_source_breakpoint(&fx, &fx.a, "fixture.cpp", marker("frame_inline"));
    let (clang_address, _) = sites_of(&fx.clang_elf, marker("frame_inline"));
    // Rebuild with a changed layout: the old address is not kept armed anywhere.
    std::fs::copy(&fx.shifted, &fx.app).expect("copy shifted fixture");
    std::fs::copy(&fx.shifted_elf, &fx.app_elf).expect("copy shifted elf");
    let reset = source_ok(&fx, &fx.a, DebugCommand::Reset);
    let entry = reset["source_breakpoints"]["image"]["source_breakpoints"][0].clone();
    let (shifted_address, _) = sites_of(&fx.shifted_elf, marker("frame_inline"));
    assert_ne!(
        shifted_address, clang_address,
        "shifted layout moved the address"
    );
    assert_eq!(
        entry["sites"][0]["address"], shifted_address,
        "rebound to the shifted address: {reset}"
    );
    let worker = source_ok(&fx, &fx.a, DebugCommand::Breakpoints);
    let addresses: Vec<&Value> = worker["breakpoints"]
        .as_array()
        .expect("worker breakpoints")
        .iter()
        .map(|bp| &bp["address"])
        .collect();
    assert!(
        !addresses.contains(&&Value::from(clang_address)),
        "old clang address no longer armed: {worker}"
    );
    assert_eq!(
        run_to_hit(&fx, &fx.a, &site_ids_of(&entry)),
        shifted_address,
        "shifted breakpoint hits"
    );
    assert_eq!(
        addr2line(&fx.shifted_elf, shifted_address).1,
        marker("frame_inline"),
        "shifted address is on the marker line"
    );
    close_source_steps(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER, LOTUS_SOURCE_FIXTURE(_GCC, _SHIFTED) and LOTUS_DEBUG_FIXTURE builds with adjacent ELFs"]
fn mismatched_elf_leaves_breakpoint_pending() {
    let fx = open_source_steps();
    source_ok(&fx, &fx.a, load_symbols_cmd("app_elf"));
    set_source_breakpoint(&fx, &fx.a, "fixture.cpp", marker("frame_inline"));
    // An ELF that no longer matches leaves the breakpoint pending with the reason.
    std::fs::copy(&fx.gcc_elf, &fx.app_elf).expect("copy gcc elf over app elf");
    let reset = source_ok(&fx, &fx.a, DebugCommand::Reset);
    let failed = reset["source_breakpoints"]["rebind_failed"]
        .as_str()
        .expect("rebind failure reason");
    assert!(
        failed.contains("differs from guest memory"),
        "rebind failure reason: {reset}"
    );
    let listed = source_ok(&fx, &fx.a, DebugCommand::SourceBreakpoints);
    assert_eq!(
        listed["source_breakpoints"][0]["state"], "pending",
        "breakpoint pending after mismatch"
    );
    assert!(
        source_ok(&fx, &fx.a, DebugCommand::Breakpoints)["breakpoints"]
            .as_array()
            .expect("worker breakpoints")
            .is_empty(),
        "no worker breakpoint armed after mismatch"
    );
    close_source_steps(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER, LOTUS_SOURCE_FIXTURE(_GCC, _SHIFTED) and LOTUS_DEBUG_FIXTURE builds with adjacent ELFs"]
fn c_fixture_thumb_breakpoint_and_step_match_line_table() {
    let fx = open_source_steps();
    // The same commands on the -O1 C fixture: the ARM call into Thumb code.
    source_ok(&fx, &fx.c, load_symbols_cmd("c_elf"));
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/debugger/fixture.c"),
    )
    .expect("read c fixture source");
    let thumb_line = source
        .lines()
        .position(|line| line.contains("thumb_counter = thumb_counter * 3 + 1;"))
        .expect("thumb line in fixture.c") as u32
        + 1;
    let c_bp = set_source_breakpoint(&fx, &fx.c, "fixture.c", thumb_line);
    let pc = run_to_hit(&fx, &fx.c, &site_ids_of(&c_bp));
    assert_eq!(
        c_bp["sites"][0]["thumb"], true,
        "c breakpoint is a thumb site"
    );
    assert_eq!(
        addr2line(&fx.c_elf, pc).1,
        thumb_line,
        "hit PC is on the thumb line"
    );
    let c_step = source_step(&fx, &fx.c, SourceStepMode::Over);
    let c_pc = c_step["location"]["pc"].as_u64().expect("c step pc") as u32;
    assert_eq!(c_step["reason"], "statement", "{c_step}");
    assert_eq!(
        addr2line(&fx.c_elf, c_pc).1,
        c_step["location"]["line"],
        "stepped PC line matches the report"
    );
    for target in [&fx.a, &fx.b, &fx.c] {
        fx.controller
            .commands
            .send(Command::Stop(target.id.clone()))
            .expect("stop session");
    }
    wait(&fx.controller, |update| update.sessions.is_empty());
    close_source_steps(fx);
}
/// Statement-start addresses of `line` in `elf` from `llvm-objdump --line-numbers`
/// (independent of Lotus's line table): the first address after each `fixture.cpp:line`
/// annotation. Returns the first one and how many there are.
fn sites_of(elf: &std::path::Path, line: u32) -> (u32, usize) {
    let output = std::process::Command::new("llvm-objdump")
        .arg("-d")
        .arg("--line-numbers")
        .arg(elf)
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    let suffix = format!(":{line}");
    let mut sites = Vec::new();
    let mut lines = text.lines().peekable();
    while let Some(current) = lines.next() {
        let annotation = current.trim().trim_start_matches("; ");
        if annotation.ends_with(&suffix) && annotation.contains("fixture.c") {
            if let Some(address) = lines
                .peek()
                .and_then(|next| next.trim().split_once(':'))
                .and_then(|(address, _)| u32::from_str_radix(address, 16).ok())
            {
                sites.push(address);
            }
        }
    }
    (sites[0], sites.len())
}

fn variables_marker(name: &str) -> u32 {
    let source =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/variables/fixture.c");
    let text = std::fs::read_to_string(source).unwrap();
    let tag = format!("// @{name}");
    text.lines()
        .position(|line| line.trim_end().ends_with(&tag))
        .unwrap_or_else(|| panic!("marker {name} missing")) as u32
        + 1
}

/// Variables fixture (G3): controller + MCP server over a mock host with
/// the clang and gcc fixture builds registered.
struct VariablesFixture {
    root: PathBuf,
    builds: Vec<(String, PathBuf)>,
    controller: DesktopController,
    runtime: tokio::runtime::Runtime,
    mcp: lotus_mcp::LotusServer,
}

fn open_variables() -> VariablesFixture {
    let worker = PathBuf::from(std::env::var_os("LOTUS_NATIVE_WORKER").expect("native worker"));
    let builds = [
        (
            "clang",
            PathBuf::from(std::env::var_os("LOTUS_VARIABLES_FIXTURE").expect("clang fixture")),
        ),
        (
            "gcc",
            PathBuf::from(std::env::var_os("LOTUS_VARIABLES_FIXTURE_GCC").expect("gcc fixture")),
        ),
    ];
    let root = std::env::temp_dir().join(format!("lotus-variables-{}", SessionUuid::generate()));
    let mut config = HostConfig::new(worker, root.join("host"));
    config.allow_control = true;
    for (name, fixture) in &builds {
        config.assets.insert((*name).into(), fixture.clone());
        config
            .assets
            .insert(format!("{name}_elf"), fixture.with_extension("elf"));
    }
    let controller = DesktopController::start(config, McpMode::Off).expect("controller");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let mcp = controller.mcp_server();
    VariablesFixture {
        root,
        builds: builds
            .iter()
            .map(|(n, p)| ((*n).to_string(), p.clone()))
            .collect(),
        controller,
        runtime,
        mcp,
    }
}

fn close_variables(fx: VariablesFixture) {
    drop(fx.controller);
    remove_dir_if_present(&fx.root);
}

fn create_variables_session(fx: &VariablesFixture, build: &str, known: &[String]) -> SessionTarget {
    fx.controller
        .commands
        .send(Command::Create {
            kind: SessionKind::Secondary { parent: None },
            asset: Some(build.into()),
        })
        .expect("create session");
    wait(&fx.controller, |update| {
        !known.contains(&update.selected)
            && update
                .sessions
                .iter()
                .any(|summary| summary.info.id == update.selected)
    });
    let target = selected_target(&fx.controller);
    fx.controller
        .commands
        .send(Command::Pause(target.id.clone()))
        .expect("pause session");
    wait(&fx.controller, |update| {
        target
            .resolve(&update.sessions)
            .is_some_and(|summary| summary.telemetry.state == lotus_session::SessionState::Paused)
    });
    ok_debug(
        fx,
        &target,
        DebugCommand::LoadSymbols {
            asset: format!("{build}_elf"),
        },
    );
    target
}

fn call_debug(
    fx: &VariablesFixture,
    target: &SessionTarget,
    command: DebugCommand,
) -> CallToolResult {
    fx.runtime
        .block_on(fx.mcp.lotus_debug(Parameters(DebugArgs {
            session: target.id.clone(),
            command,
        })))
}

fn ok_debug(fx: &VariablesFixture, target: &SessionTarget, command: DebugCommand) -> Value {
    tool_json(call_debug(fx, target, command))
}

fn stop_at_marker(
    fx: &VariablesFixture,
    target: &SessionTarget,
    build: &str,
    marker: &str,
) -> Value {
    let set = ok_debug(
        fx,
        target,
        DebugCommand::SourceBreakpointSet {
            file: "fixture.c".into(),
            line: variables_marker(marker),
        },
    );
    let ids: Vec<Value> = set["sites"]
        .as_array()
        .expect("breakpoint sites")
        .iter()
        .map(|site| site["breakpoint"].clone())
        .collect();
    ok_debug(fx, target, DebugCommand::Continue);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let status = ok_debug(fx, target, DebugCommand::Status);
        if status["paused"] == true
            && status["stop"]["reason"] == "breakpoint"
            && ids.contains(&status["stop"]["breakpoint"])
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "{build}: no stop at {marker}: {status}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    ok_debug(
        fx,
        target,
        DebugCommand::SourceBreakpointRemove {
            id: set["id"].as_u64().expect("breakpoint id"),
        },
    );
    set
}

fn inspect_frame(fx: &VariablesFixture, target: &SessionTarget, frame: u32, depth: u32) -> Value {
    ok_debug(
        fx,
        target,
        DebugCommand::InspectVariable {
            core: 0,
            frame,
            name: None,
            depth,
        },
    )
}

fn eval_expression(
    fx: &VariablesFixture,
    target: &SessionTarget,
    text: &str,
    depth: u32,
) -> CallToolResult {
    call_debug(
        fx,
        target,
        DebugCommand::InspectExpression {
            core: 0,
            frame: 0,
            expression: text.into(),
            depth,
        },
    )
}

fn eval_value(fx: &VariablesFixture, target: &SessionTarget, text: &str, depth: u32) -> Value {
    tool_json(eval_expression(fx, target, text, depth))["value"].clone()
}

fn find_var(reply: &Value, name: &str, build: &str) -> Value {
    reply["variables"]
        .as_array()
        .expect("variables array")
        .iter()
        .find(|v| v["name"] == name)
        .unwrap_or_else(|| panic!("{build}: no {name} in {reply}"))
        .clone()
}

fn field_of(node: &Value, path: &[&str], build: &str) -> Value {
    let mut node = node.clone();
    for name in path {
        node = node["children"]
            .as_array()
            .and_then(|children| children.iter().find(|c| c["name"] == *name))
            .unwrap_or_else(|| panic!("{build}: no {name} in {node}"))
            .clone();
    }
    node
}

fn frame_functions(reply: &Value) -> Vec<String> {
    reply["frames"]
        .as_array()
        .expect("frames array")
        .iter()
        .map(|f| f["function"].as_str().expect("function name").to_string())
        .collect()
}

fn wrapped(kept: u32) -> u64 {
    u64::from((-3i32 as u32).wrapping_mul(kept).wrapping_add(4))
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_VARIABLES_FIXTURE(_GCC) builds with adjacent ELFs"]
fn values_are_read_only_from_a_paused_guest() {
    let fx = open_variables();
    let mut known: Vec<String> = Vec::new();
    for (build, _fixture) in &fx.builds {
        let target = create_variables_session(&fx, build, &known);
        known.push(target.id.clone());
        // Values are read only from a paused guest.
        ok_debug(&fx, &target, DebugCommand::Continue);
        let running = tool_error(call_debug(
            &fx,
            &target,
            DebugCommand::InspectVariable {
                core: 0,
                frame: 0,
                name: Some("record".into()),
                depth: 1,
            },
        ));
        assert!(running.contains("paused"), "{build}: {running}");
        ok_debug(&fx, &target, DebugCommand::Pause);
    }
    close_variables(fx);
}

/// Caller-frame depth/below restoration and the missing-frame refusal,
/// checked at the probe_after stop.
fn assert_caller_frames(fx: &VariablesFixture, target: &SessionTarget, build: &str) {
    for (index, depth) in [(2, 1), (3, 2)] {
        let caller = inspect_frame(fx, target, index, 0);
        let restored = find_var(&caller, "depth", build);
        assert_eq!(
            restored["value"], depth,
            "{build} frame {index}: {restored}"
        );
        assert_eq!(
            restored["location"]["register"], "r4",
            "{build} frame {index} depth register"
        );
        assert_eq!(
            find_var(&caller, "below", build)["state"],
            "optimized_out",
            "{build} frame {index} below"
        );
    }
    let innermost = find_var(&inspect_frame(fx, target, 1, 0), "depth", build);
    assert_eq!(innermost["state"], "unavailable", "{build}: {innermost}");
    assert!(
        innermost["reason"]
            .as_str()
            .expect("depth reason")
            .contains("AAPCS"),
        "{innermost}"
    );
    let missing_frame = tool_error(call_debug(
        fx,
        target,
        DebugCommand::InspectVariable {
            core: 0,
            frame: 63,
            name: None,
            depth: 0,
        },
    ));
    assert!(
        missing_frame.contains("no frame 63"),
        "missing frame refused: {missing_frame}"
    );
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_VARIABLES_FIXTURE(_GCC) builds with adjacent ELFs"]
fn probe_frame_restores_registers_and_callee_saved() {
    let fx = open_variables();
    let mut known: Vec<String> = Vec::new();
    for (build, _fixture) in &fx.builds {
        let target = create_variables_session(&fx, build, &known);
        known.push(target.id.clone());
        // Registers, location lists and callee-saved registers restored by unwinding.
        stop_at_marker(&fx, &target, build, "probe_after");
        let probe = inspect_frame(&fx, &target, 0, 1);
        assert_eq!(
            frame_functions(&probe),
            ["probe", "descend", "descend", "descend", "main", "_start"],
            "{build}"
        );
        assert_eq!(
            probe["frame"]["line"],
            variables_marker("probe_after"),
            "{build} probe line"
        );
        assert_eq!(probe["consistency"]["paused"], true, "{build} paused");
        assert_eq!(
            probe["address_space"]["kind"], "guest_virtual",
            "{build} address space"
        );
        assert_eq!(
            probe["image"]["elf_asset"],
            format!("{build}_elf"),
            "{build} image elf asset"
        );
        let counter = eval_value(&fx, &target, "counter", 0)["value"]
            .as_u64()
            .expect("counter value") as u32;
        let kept_value = counter.wrapping_add(40);
        let kept = find_var(&probe, "kept", build);
        assert_eq!(kept["value"], u64::from(kept_value), "{build}: {kept}");
        assert_eq!(
            kept["location"]["kind"], "register",
            "{build} kept location"
        );
        assert_eq!(
            find_var(&probe, "mixed", build)["value"],
            wrapped(kept_value),
            "{build}"
        );
        assert_eq!(find_var(&probe, "summed", build)["value"], 9, "{build}");
        if build == "clang" {
            // clang's location list ends once the volatile load's value is dead; GCC
            // describes `lost` as r3 for the whole function and is reported as such.
            assert_eq!(
                find_var(&probe, "lost", build)["state"],
                "optimized_out",
                "{build} lost"
            );
        }
        // The pointer argument survives only as an entry value the call site never records.
        let r = find_var(&probe, "r", build);
        assert_eq!(r["state"], "unavailable", "{build}: {r}");
        assert!(
            r["reason"]
                .as_str()
                .expect("r reason")
                .contains("call site"),
            "{r}"
        );
        assert_caller_frames(&fx, &target, build);
    }
    close_variables(fx);
}

/// Scalar record fields: flags bit-fields, mode enum, word union,
/// ring/hook symbols and the 64-bit integer.
fn assert_record_scalar_fields(whole: &Value, build: &str) {
    for (name, expected) in [("ready", 1), ("level", 5), ("delta", -6), ("tail", 100)] {
        assert_eq!(
            field_of(whole, &["flags", name], build)["value"],
            expected,
            "{build} {name}"
        );
    }
    assert_eq!(
        field_of(whole, &["mode"], build)["value"],
        "MODE_RUN",
        "{build} mode"
    );
    assert_eq!(
        field_of(whole, &["mode"], build)["raw"],
        2,
        "{build} mode raw"
    );
    assert_eq!(
        field_of(whole, &["word", "raw"], build)["value"],
        0x1122_3344,
        "{build} word raw"
    );
    assert_eq!(
        field_of(whole, &["word", "bytes", "[0]"], build)["value"],
        0x44,
        "{build} word byte"
    );
    assert_eq!(
        field_of(whole, &["ring"], build)["symbol"],
        "ring_a",
        "{build} ring symbol"
    );
    assert_eq!(
        field_of(whole, &["ring", "*", "id"], build)["value"],
        1,
        "{build} ring id"
    );
    assert_eq!(
        field_of(whole, &["missing", "*"], build)["state"],
        "invalid_pointer",
        "{build} missing pointer"
    );
    assert_eq!(
        field_of(whole, &["hook"], build)["symbol"],
        "hook",
        "{build} hook symbol"
    );
    assert_eq!(
        field_of(whole, &["big"], build)["value"],
        -1_234_567_890_123i64,
        "{build} big value"
    );
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_VARIABLES_FIXTURE(_GCC) builds with adjacent ELFs"]
fn record_tree_fields_resolve() {
    let fx = open_variables();
    let mut known: Vec<String> = Vec::new();
    for (build, fixture) in &fx.builds {
        let elf = fixture.with_extension("elf");
        let target = create_variables_session(&fx, build, &known);
        known.push(target.id.clone());
        stop_at_marker(&fx, &target, build, "probe_after");
        let record = nm_address(&elf, "record");
        // A global with nested structs, an array, bit-fields, an enum, a union, a cyclic
        // list, a pointer into unmapped memory, a function pointer and a 64-bit integer.
        let whole = eval_value(&fx, &target, "record", 3);
        assert_eq!(whole["address"], record, "{build} record address");
        assert_eq!(
            whole["location"]["kind"], "memory",
            "{build} record location"
        );
        assert_eq!(
            field_of(&whole, &["label"], build)["string"],
            "probe",
            "{build} label"
        );
        assert_eq!(
            field_of(&whole, &["origin", "x"], build)["value"],
            -3,
            "{build} origin.x"
        );
        assert_eq!(
            field_of(&whole, &["origin", "y"], build)["value"],
            4,
            "{build} origin.y"
        );
        assert_eq!(
            field_of(&whole, &["path", "[2]", "y"], build)["value"],
            6,
            "{build} path[2].y"
        );
        assert_record_scalar_fields(&whole, build);
    }
    close_variables(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_VARIABLES_FIXTURE(_GCC) builds with adjacent ELFs"]
fn expression_evaluation_resolves_pointers_and_refuses_bad_paths() {
    let fx = open_variables();
    let mut known: Vec<String> = Vec::new();
    for (build, _fixture) in &fx.builds {
        let target = create_variables_session(&fx, build, &known);
        known.push(target.id.clone());
        stop_at_marker(&fx, &target, build, "probe_after");
        let record = nm_address(&_fixture_elf(&fx, build), "record");
        assert!(
            eval_value(&fx, &target, "record.ring", 8)
                .to_string()
                .contains("\"cycle\""),
            "{build} ring cycle reported"
        );
        assert_eq!(
            eval_value(&fx, &target, "record.path[2].y", 0)["value"],
            6,
            "{build} path expr"
        );
        assert_eq!(
            eval_value(&fx, &target, "record.label[0]", 0)["value"],
            112,
            "{build} label expr"
        );
        assert_eq!(
            eval_value(&fx, &target, "&record.origin", 0)["points_to"],
            record + 4,
            "{build} origin address"
        );
        assert_eq!(
            eval_value(&fx, &target, "(*record.ring).next->id", 0)["value"],
            2,
            "{build} ring next id"
        );
        assert_eq!(
            eval_value(&fx, &target, "*record.missing", 0)["state"],
            "invalid_pointer",
            "{build} deref missing"
        );
        for (text, expected) in [
            ("record.path[3]", "outside"),
            ("record + 1", "unexpected"),
            ("record.nope", "no member"),
            ("nowhere", "no variable"),
        ] {
            let error = tool_error(eval_expression(&fx, &target, text, 0));
            assert!(error.contains(expected), "{text}: {error}");
        }
        let too_deep = tool_error(eval_expression(&fx, &target, "record", 9));
        assert!(
            too_deep.contains("depth"),
            "depth limit reported: {too_deep}"
        );
        // The desktop request path returns the same value tree.
        let origin = DebugCommand::InspectExpression {
            core: 0,
            frame: 0,
            expression: "record.origin".into(),
            depth: 1,
        };
        let desktop = completed(desktop_command(
            &fx.controller,
            &target,
            Panel::Result,
            origin.clone(),
        ));
        assert_eq!(
            result_rows(&desktop, ".value"),
            flattened(&ok_debug(&fx, &target, origin)["value"], ".value"),
            "{build} desktop and MCP value trees match"
        );
    }
    close_variables(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_VARIABLES_FIXTURE(_GCC) builds with adjacent ELFs"]
fn inlined_frame_shows_before_caller_at_same_pc() {
    let fx = open_variables();
    let mut known: Vec<String> = Vec::new();
    for (build, _fixture) in &fx.builds {
        let target = create_variables_session(&fx, build, &known);
        known.push(target.id.clone());
        // An inlined frame, shown in front of its caller at the same PC.
        stop_at_marker(&fx, &target, build, "inline_body");
        let inline = inspect_frame(&fx, &target, 0, 1);
        assert_eq!(frame_functions(&inline)[..2], ["mix", "probe"], "{build}");
        assert_eq!(inline["frames"][0]["inline"], true, "{build} mix inlined");
        assert_eq!(
            inline["frames"][1]["inline"], false,
            "{build} probe not inlined"
        );
        assert_eq!(
            inline["frames"][0]["pc"], inline["frames"][1]["pc"],
            "{build} inline frame shares the PC"
        );
        let kept = find_var(&inspect_frame(&fx, &target, 1, 0), "kept", build)["value"]
            .as_u64()
            .expect("kept value") as u32;
        assert_eq!(
            find_var(&inline, "p", build)["points_to"],
            nm_address(&_fixture_elf(&fx, build), "record") + 4,
            "{build} p points at record.origin"
        );
        assert_eq!(
            find_var(&inline, "p", build)["symbol"],
            "record+0x4",
            "{build} p symbol"
        );
        assert_eq!(
            find_var(&inline, "local", build)["value"],
            wrapped(kept),
            "{build} local"
        );
        let k = find_var(&inline, "k", build);
        if build == "gcc" {
            assert_eq!(k["value"], u64::from(kept), "{k}");
        } else {
            // clang's inlined copy has no DIE for `k`; it comes from the abstract instance.
            assert_eq!(k["state"], "optimized_out", "{k}");
            assert!(
                k["reason"]
                    .as_str()
                    .expect("k reason")
                    .contains("inlined copy"),
                "{k}"
            );
        }
    }
    close_variables(fx);
}

fn _fixture_elf(fx: &VariablesFixture, build: &str) -> PathBuf {
    fx.builds
        .iter()
        .find(|(name, _)| name == build)
        .map(|(_, fixture)| fixture.with_extension("elf"))
        .expect("build fixture")
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_VARIABLES_FIXTURE(_GCC) builds with adjacent ELFs"]
fn stack_args_read_from_memory_and_entry_values() {
    let fx = open_variables();
    let mut known: Vec<String> = Vec::new();
    for (build, _fixture) in &fx.builds {
        let target = create_variables_session(&fx, build, &known);
        known.push(target.id.clone());
        // Arguments past the fourth word are on the stack (AAPCS 6.5).
        stop_at_marker(&fx, &target, build, "stack_args");
        let six = inspect_frame(&fx, &target, 0, 0);
        assert_eq!(frame_functions(&six)[..2], ["six", "probe"], "{build}");
        let kept = find_var(&inspect_frame(&fx, &target, 1, 0), "kept", build)["value"].clone();
        assert_eq!(find_var(&six, "a", build)["value"], kept, "{build}");
        for (name, expected) in [("d", 4), ("e", 5), ("f", 6)] {
            assert_eq!(
                find_var(&six, name, build)["value"],
                expected,
                "{build} {name}"
            );
        }
        assert_eq!(
            find_var(&six, "e", build)["location"]["kind"],
            "memory",
            "{build} e location"
        );
        assert_eq!(
            find_var(&six, "f", build)["location"]["kind"],
            "memory",
            "{build} f location"
        );
        if build == "gcc" {
            // Entry values resolved through the caller's DW_TAG_call_site parameters.
            assert_eq!(find_var(&six, "b", build)["value"], 2, "{build} b");
            assert_eq!(find_var(&six, "c", build)["value"], 3, "{build} c");
        } else {
            // clang's call site records only r0.
            assert_eq!(
                find_var(&six, "c", build)["state"],
                "unavailable",
                "{build} c"
            );
        }
    }
    close_variables(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_VARIABLES_FIXTURE(_GCC) builds with adjacent ELFs"]
fn thumb_frame_unwinds_to_arm_caller_and_cpu_lists_vars() {
    let fx = open_variables();
    let mut known: Vec<String> = Vec::new();
    for (build, _fixture) in &fx.builds {
        let target = create_variables_session(&fx, build, &known);
        known.push(target.id.clone());
        // A Thumb frame, and its ARM caller unwound from it.
        stop_at_marker(&fx, &target, build, "thumb_loop");
        let sum = inspect_frame(&fx, &target, 0, 0);
        assert_eq!(
            frame_functions(&sum)[..2],
            ["thumb_sum", "probe"],
            "{build}"
        );
        assert_eq!(sum["frames"][0]["thumb"], true, "{build} thumb frame");
        assert_eq!(sum["frames"][1]["thumb"], false, "{build} arm caller");
        assert_eq!(find_var(&sum, "total", build)["value"], 0, "{build} total");
        if build == "gcc" {
            assert_eq!(find_var(&sum, "count", build)["value"], 3, "{build} count");
        }
        assert_eq!(
            find_var(&inspect_frame(&fx, &target, 1, 0), "kept", build)["state"],
            "ok",
            "{build} caller kept"
        );
        // The CPU inspector lists the stopped frame's variables.
        fx.controller
            .commands
            .send(Command::Select(target.id.clone()))
            .expect("select target");
        fx.controller
            .select_inspection(InspectionSelection::first_page(Panel::Cpu));
        fx.controller.inspector.store(true, Ordering::Release);
        let target_clone = target.clone();
        wait(&fx.controller, |update| {
            update.inspection.as_ref().is_some_and(|snapshot| {
                snapshot.panel == Panel::Cpu
                    && snapshot.target.as_ref() == Some(&target_clone)
                    && snapshot.view.rows.iter().any(|row| {
                        row.lane == "Vars" && row.key == "total" && row.value == "u32 = 0"
                    })
                    && snapshot
                        .view
                        .rows
                        .iter()
                        .any(|row| row.lane == "Vars" && row.value.starts_with("thumb_sum"))
            })
        });
        fx.controller.inspector.store(false, Ordering::Release);
        fx.controller
            .commands
            .send(Command::Stop(target.id.clone()))
            .expect("stop session");
    }
    close_variables(fx);
}

/// DevkitPro-build fixture (G3, Windows-only): controller with two
/// secondary sessions A and B and the four build profiles registered.
#[cfg(windows)]
struct BuildFixture {
    root: PathBuf,
    controller: DesktopController,
    runtime: tokio::runtime::Runtime,
    mcp: lotus_mcp::LotusServer,
    a: SessionTarget,
    b: SessionTarget,
}

#[cfg(windows)]
fn create_build_session(controller: &DesktopController, known: &[String]) -> SessionTarget {
    controller
        .commands
        .send(Command::Create {
            kind: SessionKind::Secondary { parent: None },
            asset: None,
        })
        .expect("create session");
    wait(controller, |update| {
        !known.contains(&update.selected)
            && update.sessions.iter().any(|s| s.info.id == update.selected)
    });
    selected_target(controller)
}

#[cfg(windows)]
fn open_build_host() -> BuildFixture {
    use lotus_session::supervisor::{BuildProfile, BuildTool};

    let worker = PathBuf::from(std::env::var_os("LOTUS_NATIVE_WORKER").expect("native worker"));
    let root = std::env::temp_dir().join(format!("lotus-build-{}", SessionUuid::generate()));
    let make = PathBuf::from("C:/devkitPro/msys2/usr/bin/make.exe");
    let mut config = HostConfig::new(worker, root.join("host"));
    config.allow_control = true;
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/build");
    for (name, directory, target, step) in [
        ("a", "a", "all", 1),
        ("b", "b", "all", 3),
        ("broken", "a", "fail", 1),
        ("slow", "a", "slow", 1),
    ] {
        let project = root.join(directory);
        std::fs::create_dir_all(project.join("source")).expect("project source dir");
        std::fs::copy(fixture.join("Makefile"), project.join("Makefile")).expect("copy Makefile");
        std::fs::copy(fixture.join("source/main.c"), project.join("source/main.c"))
            .expect("copy main.c");
        std::fs::copy(fixture.join("source/step.h"), project.join("source/step.h"))
            .expect("copy step.h");
        if step != 1 {
            std::fs::write(
                project.join("source/step.h"),
                format!("#define STEP_VALUE {step}\n"),
            )
            .expect("write step.h");
        }
        config.build_profiles.insert(
            name.into(),
            BuildProfile {
                root: project,
                tool: BuildTool::Make {
                    program: make.clone(),
                    targets: vec![target.into()],
                    jobs: None,
                },
                output: "fixture.3dsx".into(),
                elf: Some("fixture.elf".into()),
                map: Some("fixture.map".into()),
                sources: Some("source".into()),
                env: BTreeMap::from([
                    ("DEVKITPRO".into(), "/c/devkitPro".into()),
                    (
                        "PATH".into(),
                        "/usr/bin:/c/devkitPro/devkitARM/bin:/c/devkitPro/tools/bin".into(),
                    ),
                ]),
                timeout_secs: 40,
            },
        );
    }
    let controller = DesktopController::start(config, McpMode::Off).expect("controller");
    let a = create_build_session(&controller, &[]);
    let known = vec![a.id.clone()];
    let b = create_build_session(&controller, &known);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let mcp = controller.mcp_server();
    BuildFixture {
        root,
        controller,
        runtime,
        mcp,
        a,
        b,
    }
}

#[cfg(windows)]
fn close_build_host(fx: BuildFixture) {
    drop(fx.controller);
    std::fs::remove_dir_all(&fx.root).expect("remove build root");
}

#[cfg(windows)]
fn build_debug(fx: &BuildFixture, session: &SessionTarget, command: DebugCommand) -> Value {
    tool_json(
        fx.runtime
            .block_on(fx.mcp.lotus_debug(Parameters(DebugArgs {
                session: session.id.clone(),
                command,
            }))),
    )
}

#[cfg(windows)]
fn start_build(fx: &BuildFixture, session: &SessionTarget, profile: &str) -> u64 {
    build_debug(
        fx,
        session,
        DebugCommand::Build {
            profile: profile.into(),
        },
    )["job"]
        .as_u64()
        .expect("build job id")
}

#[cfg(windows)]
fn build_status(fx: &BuildFixture, job: u64) -> Value {
    build_debug(
        fx,
        &fx.a,
        DebugCommand::BuildStatus {
            job: Some(job),
            log_from: 0,
        },
    )
}

#[cfg(windows)]
fn wait_build_done(fx: &BuildFixture, job: u64, expected: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let value = build_status(fx, job);
        if value["state"] != "running" {
            assert_eq!(value["state"], expected, "{value:#}");
            break value;
        }
        assert!(Instant::now() < deadline, "{value:#}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(windows)]
fn build_both(fx: &BuildFixture) -> (u64, u64, Value, Value) {
    let first = start_build(fx, &fx.a, "a");
    let second = start_build(fx, &fx.b, "b");
    let first_build = wait_build_done(fx, first, "succeeded");
    let second_build = wait_build_done(fx, second, "succeeded");
    (first, second, first_build, second_build)
}

#[cfg(windows)]
fn relaunch_build(fx: &BuildFixture, session: &SessionTarget, job: u64) -> Value {
    build_debug(fx, session, DebugCommand::RelaunchBuild { job })
}

#[cfg(windows)]
fn symbolize_image(fx: &BuildFixture, session: &SessionTarget) -> Value {
    build_debug(
        fx,
        session,
        DebugCommand::Symbolize {
            addresses: vec![0x100000],
        },
    )
}

#[cfg(windows)]
fn main_address(root: &std::path::Path) -> u32 {
    let nm = std::process::Command::new("C:/devkitPro/devkitARM/bin/arm-none-eabi-nm.exe")
        .arg(root.join("a/fixture.elf"))
        .output()
        .expect("arm nm runs");
    assert!(nm.status.success(), "arm nm succeeded");
    let symbols = String::from_utf8(nm.stdout).expect("nm output");
    let (address, _) = symbols
        .lines()
        .find_map(|line| line.split_once(" T main"))
        .expect("main symbol");
    u32::from_str_radix(address, 16).expect("main address parses")
}

#[cfg(windows)]
fn set_main_breakpoint(fx: &BuildFixture) -> Value {
    let address = main_address(&fx.root);
    let location = build_debug(
        fx,
        &fx.a,
        DebugCommand::Symbolize {
            addresses: vec![address],
        },
    );
    let file = location["locations"][0]["file"]
        .as_str()
        .expect("location file")
        .to_owned();
    build_debug(
        fx,
        &fx.a,
        DebugCommand::SourceBreakpointSet { file, line: 8 },
    )
}

#[test]
#[cfg(windows)]
#[ignore = "requires LOTUS_NATIVE_WORKER and a devkitPro installation at C:/devkitPro"]
fn parallel_builds_succeed_and_desktop_status_matches_mcp() {
    let fx = open_build_host();
    let (first, _second, first_build, _second_build) = build_both(&fx);
    let desktop_status = completed(desktop_command(
        &fx.controller,
        &fx.a,
        Panel::Builds,
        DebugCommand::BuildStatus {
            job: Some(first),
            log_from: 0,
        },
    ));
    assert_eq!(
        desktop_status.data.as_deref(),
        Some(&first_build),
        "desktop build status matches MCP"
    );
    close_build_host(fx);
}

#[test]
#[cfg(windows)]
#[ignore = "requires LOTUS_NATIVE_WORKER and a devkitPro installation at C:/devkitPro"]
fn relaunch_binds_symbols_per_build_with_distinct_outputs() {
    let fx = open_build_host();
    let (first, second, first_build, second_build) = build_both(&fx);
    let first_launch = relaunch_build(&fx, &fx.a, first);
    let second_launch = relaunch_build(&fx, &fx.b, second);
    assert!(
        first_launch["symbols"]["image"].is_object(),
        "first relaunch binds symbols: {first_launch:#}"
    );
    assert!(
        second_launch["symbols"]["image"].is_object(),
        "second relaunch binds symbols: {second_launch:#}"
    );
    assert_eq!(
        first_launch["build"], first_build["build"],
        "first launch build"
    );
    assert_ne!(
        first_build["build"]["output"]["sha256"], second_build["build"]["output"]["sha256"],
        "the two builds produced different outputs"
    );
    assert!(
        !first_build["build"]["producers"]
            .as_array()
            .expect("producers array")
            .is_empty(),
        "first build recorded producers"
    );
    close_build_host(fx);
}

#[test]
#[cfg(windows)]
#[ignore = "requires LOTUS_NATIVE_WORKER and a devkitPro installation at C:/devkitPro"]
fn source_breakpoint_sets_in_launched_build() {
    let fx = open_build_host();
    let (first, _second, _fb, _sb) = build_both(&fx);
    relaunch_build(&fx, &fx.a, first);
    let bp = set_main_breakpoint(&fx);
    assert!(
        bp["sites"]
            .as_array()
            .is_some_and(|sites| !sites.is_empty()),
        "source breakpoint has sites: {bp:#}"
    );
    close_build_host(fx);
}

#[test]
#[cfg(windows)]
#[ignore = "requires LOTUS_NATIVE_WORKER and a devkitPro installation at C:/devkitPro"]
fn broken_build_fails_and_slow_build_cancels_without_touching_image() {
    let fx = open_build_host();
    let (first, _second, _fb, _sb) = build_both(&fx);
    relaunch_build(&fx, &fx.a, first);
    let before = symbolize_image(&fx, &fx.a);
    let broken = wait_build_done(&fx, start_build(&fx, &fx.a, "broken"), "failed");
    assert!(
        broken["log"]["lines"]
            .to_string()
            .contains("intentional build failure"),
        "broken build log shows the intentional failure"
    );
    let slow = start_build(&fx, &fx.a, "slow");
    assert_eq!(
        build_debug(&fx, &fx.a, DebugCommand::BuildCancel { job: slow })["state"],
        "cancelling",
        "slow build enters cancelling"
    );
    wait_build_done(&fx, slow, "cancelled");
    assert_eq!(
        before["image"],
        symbolize_image(&fx, &fx.a)["image"],
        "image unchanged by failed/cancelled builds"
    );
    assert_eq!(
        before["epoch"],
        symbolize_image(&fx, &fx.a)["epoch"],
        "epoch unchanged by failed/cancelled builds"
    );
    close_build_host(fx);
}

#[test]
#[cfg(windows)]
#[ignore = "requires LOTUS_NATIVE_WORKER and a devkitPro installation at C:/devkitPro"]
fn rebuilt_build_relaunches_and_rebinds_source_breakpoint() {
    let fx = open_build_host();
    let (first, second, first_build, _second_build) = build_both(&fx);
    let first_launch = relaunch_build(&fx, &fx.a, first);
    let second_launch = relaunch_build(&fx, &fx.b, second);
    let bp = set_main_breakpoint(&fx);
    std::fs::write(fx.root.join("a/source/step.h"), "#define STEP_VALUE 5\n")
        .expect("write new step.h");
    let rebuilt = start_build(&fx, &fx.a, "a");
    wait_build_done(&fx, rebuilt, "succeeded");
    let compare = build_debug(
        &fx,
        &fx.a,
        DebugCommand::CompareBuilds {
            a: first,
            b: rebuilt,
        },
    );
    assert_eq!(compare["same_output"], false, "rebuilt output differs");
    let replacement = relaunch_build(&fx, &fx.a, rebuilt);
    assert!(
        replacement["symbols"]["image"].is_object(),
        "replacement binds symbols: {replacement:#}"
    );
    assert_ne!(
        replacement["epoch"], first_launch["epoch"],
        "replacement runs at a new epoch"
    );
    assert_eq!(
        replacement["source_breakpoints"]["rebound"],
        format!("build:a:{rebuilt}:elf"),
        "breakpoints rebound to the rebuilt build"
    );
    let restored = build_debug(&fx, &fx.a, DebugCommand::SourceBreakpoints);
    let armed = &restored["source_breakpoints"][0];
    assert_eq!(armed["id"], bp["id"], "restored breakpoint keeps its id");
    assert_eq!(
        armed["epoch"], replacement["epoch"],
        "restored breakpoint is armed at the replacement epoch"
    );
    let sites = armed["sites"].as_array().expect("armed sites");
    build_debug(&fx, &fx.a, DebugCommand::Continue);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let state = build_debug(&fx, &fx.a, DebugCommand::Status);
        if state["paused"] == true && state["stop"]["reason"] == "breakpoint" {
            assert!(
                sites
                    .iter()
                    .any(|site| site["breakpoint"] == state["stop"]["breakpoint"]),
                "stopped at an armed site: {state:#}"
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "rebuilt fixture did not reach the breakpoint: {state:#}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        symbolize_image(&fx, &fx.b)["epoch"],
        second_launch["epoch"],
        "B still runs its launched epoch"
    );
    assert_eq!(
        build_status(&fx, first)["build"],
        first_build["build"],
        "first build record unchanged"
    );
    close_build_host(fx);
}
/// Keys that differ between two reads without a guest change: transport and GPU memory
/// counters, artifact URIs and the newest event sequence.
const READ_VOLATILE: &[&str] = &[".transport.", ".gpu_memory.", ".uri", ".events.latest"];
/// As [`READ_VOLATILE`], plus session identity, for equal operations on two sessions.
///
/// Each card's new NAND config gets a random console unique ID (Azahar `cfg.cpp`
/// `GenerateConsoleUniqueId`, CFG blocks 0x00090000-0x00090002), so those settings and the
/// settings hash (`NativeSession::refresh_profile`) differ between cards. Stop and event
/// sequences count each session's own event history (`ctr_worker/debug.h`
/// `++event_sequence`), which differs with the operations each client ran before.
const SESSION_VOLATILE: &[&str] = &[
    ".stop.sequence",
    ".matched_event",
    ".profile_hash",
    "cfg.0009000",
    ".transport.",
    ".gpu_memory.",
    ".uri",
    ".events.latest",
    ".epoch",
    ".id",
    ".session",
    "source_session",
    "created_unix_ms",
];

/// One outcome through the desktop Result rows and through MCP: both refuse with the same
/// message, or every non-volatile reply leaf appears as the same row (clipped rows as a
/// prefix of the reply's JSON).
fn same_outcome(
    desktop: DebugStatus,
    mcp: Result<Value, String>,
    volatile: &[&str],
) -> Option<Value> {
    let keep = |key: &str| !volatile.iter().any(|part| key.contains(part));
    match (desktop, mcp) {
        (DebugStatus::Failed { message, .. }, Err(text)) => {
            assert_eq!(message, text);
            None
        }
        (DebugStatus::Finished { view, .. }, Ok(value)) => {
            let rows = view
                .rows
                .iter()
                .filter(|row| row.lane == "state" && keep(&row.key))
                .map(|row| (row.key.as_str(), row.value.as_str()))
                .collect::<BTreeMap<_, _>>();
            let expected = flattened(&value, "");
            let expected = expected
                .iter()
                .filter(|(key, _)| keep(key))
                .collect::<BTreeMap<_, _>>();
            assert_eq!(
                rows.keys().copied().collect::<Vec<_>>(),
                expected.keys().map(|key| key.as_str()).collect::<Vec<_>>()
            );
            for (key, value) in expected {
                let row = rows[key.as_str()];
                // Match the renderer's eight-digit hex for register rows.
                if key.contains("registers[") || key.ends_with(".cpsr") {
                    let displayed = value.as_u64().map(|value| format!("{value:08x}"));
                    assert_eq!(row, displayed.as_deref().unwrap_or("—"), "{key}");
                    continue;
                }
                let text = value.to_string();
                match row.strip_suffix('…') {
                    Some(prefix) => {
                        assert!(text.len() > 1024 && text.starts_with(prefix), "{key}")
                    }
                    None => assert_eq!(row, text, "{key}"),
                }
            }
            Some(value)
        }
        (desktop, mcp) => panic!("desktop {desktop:?} · MCP {mcp:?}"),
    }
}

/// Session-controls fixture (G3): desktop card `desk` session A and MCP
/// card `agent` session B created but not yet loaded.
struct SessionControlsFixture {
    root: PathBuf,
    controller: DesktopController,
    runtime: tokio::runtime::Runtime,
    mcp: lotus_mcp::LotusServer,
    a: String,
    b: String,
}

fn open_session_controls() -> SessionControlsFixture {
    use lotus_mcp::tool_arguments::CreateArgs;
    use lotus_mcp::tool_arguments::KindArg;
    use lotus_protocol::debug::SettingValue;
    let worker = PathBuf::from(std::env::var_os("LOTUS_NATIVE_WORKER").expect("native worker"));
    let fixture = PathBuf::from(std::env::var_os("LOTUS_DEBUG_FIXTURE").expect("debug fixture"));
    let root = std::env::temp_dir().join(format!("lotus-session-{}", SessionUuid::generate()));
    let mut config = HostConfig::new(worker, &root);
    config.allow_control = true;
    config.prefer_vulkan = false;
    config.assets.insert("fixture".into(), fixture);
    config.profile.insert(
        "deterministic_async_operations".into(),
        SettingValue::Boolean(true),
    );
    let controller = DesktopController::start(config, McpMode::Off).expect("controller");
    // Sessions created through MCP spawn their supervision on this runtime; worker threads
    // keep those tasks running between calls, as the window's MCP runtime does.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let mcp = controller.mcp_server();
    // Create: the desktop's card and an MCP card, then the listings both clients read.
    controller
        .commands
        .send(Command::Create {
            kind: SessionKind::Primary {
                card: "desk".into(),
            },
            asset: None,
        })
        .expect("create desk primary");
    wait(&controller, |update| update.sessions.len() == 1);
    let a = controller.latest.lock().expect("snapshot").sessions[0]
        .info
        .id
        .clone();
    let b = call_result(
        &runtime.block_on(mcp.lotus_create_session(Parameters(CreateArgs {
            kind: KindArg::Primary,
            card: Some("agent".into()),
            asset: None,
        }))),
    )
    .expect("create agent session")["session"]
        .as_str()
        .expect("agent session id")
        .to_owned();
    wait(&controller, |update| {
        update.sessions.iter().any(|s| s.info.id == b) && update.cards.len() == 2
    });
    SessionControlsFixture {
        root,
        controller,
        runtime,
        mcp,
        a,
        b,
    }
}

fn close_session_controls(fx: SessionControlsFixture) {
    drop(fx.controller);
    assert!(
        fx.root.is_absolute() && fx.root.starts_with(std::env::temp_dir()),
        "root is a temp dir"
    );
    std::fs::remove_dir_all(&fx.root).expect("remove session-controls root");
}

fn session_debug(
    fx: &SessionControlsFixture,
    session: &str,
    command: DebugCommand,
) -> Result<Value, String> {
    call_result(
        &fx.runtime
            .block_on(fx.mcp.lotus_debug(Parameters(DebugArgs {
                session: session.into(),
                command,
            }))),
    )
}

fn session_control(
    fx: &SessionControlsFixture,
    session: &str,
    operation: lotus_mcp::tool_arguments::ControlOperation,
) -> Value {
    call_result(&fx.runtime.block_on(fx.mcp.lotus_control(Parameters(
        lotus_mcp::tool_arguments::ControlArgs {
            session: session.into(),
            operation,
        },
    ))))
    .expect("mcp control")
}

fn target_of(fx: &SessionControlsFixture, id: &str) -> SessionTarget {
    let update = fx.controller.latest.lock().expect("snapshot");
    let summary = update
        .sessions
        .iter()
        .find(|s| s.info.id == id)
        .expect("session summary");
    SessionTarget {
        id: summary.info.id.clone(),
        created_unix_ms: summary.info.created_unix_ms,
        epoch: summary.telemetry.epoch,
    }
}

fn desktop_result(
    fx: &SessionControlsFixture,
    id: &str,
    panel: Panel,
    command: DebugCommand,
) -> DebugStatus {
    desktop_command(&fx.controller, &target_of(fx, id), panel, command)
}

fn wait_telemetry(
    fx: &SessionControlsFixture,
    id: &str,
    check: &dyn Fn(lotus_session::SessionState, bool, u64) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        {
            let update = fx.controller.latest.lock().expect("snapshot");
            let s = update.sessions.iter().find(|s| s.info.id == id);
            let seen = s.map(|s| {
                let t = &s.telemetry;
                (t.state, t.playing, t.frames, t.epoch)
            });
            if seen.is_some_and(|(state, playing, frames, _)| check(state, playing, frames)) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{id}: {seen:?} · {}",
                update.error
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn wait_paused_at(fx: &SessionControlsFixture, id: &str, frames: u64) {
    wait_telemetry(fx, id, &|state, playing, at| {
        state == lotus_session::SessionState::Paused && !playing && at == frames
    })
}

fn send_command(fx: &SessionControlsFixture, command: Command) {
    fx.controller.commands.send(command).expect("command");
}

/// Load the fixture into both sessions and reset each to the boot state,
/// paused at frame 0 (desktop Load/Reset for A, MCP load/reset for B).
fn load_both_paused(fx: &SessionControlsFixture) {
    use lotus_mcp::tool_arguments::LoadArgs;
    send_command(
        fx,
        Command::Load {
            target: target_of(fx, &fx.a.clone()),
            asset: "fixture".into(),
        },
    );
    wait_telemetry(fx, &fx.a.clone(), &|_, playing, _| playing);
    let loaded = target_of(fx, &fx.a.clone()).epoch;
    send_command(fx, Command::Reset(fx.a.clone()));
    wait(&fx.controller, |update| {
        update
            .sessions
            .iter()
            .any(|s| s.info.id == fx.a && s.telemetry.epoch > loaded)
    });
    wait_paused_at(fx, &fx.a.clone(), 0);
    let info = call_result(&fx.runtime.block_on(fx.mcp.lotus_load(Parameters(LoadArgs {
        session: fx.b.clone(),
        asset: "fixture".into(),
    }))))
    .expect("load agent fixture");
    assert_eq!(
        info["asset"], "fixture",
        "MCP load reports the fixture asset"
    );
    assert_eq!(
        session_debug(fx, &fx.b.clone(), DebugCommand::Reset).expect("reset via mcp")["frames"],
        0,
        "MCP reset returns to frame 0"
    );
    wait_paused_at(fx, &fx.b.clone(), 0);
}

/// Advance A three steps and B run_until(2)+Advance(1), paused at frame 3.
fn advance_both_to_three(fx: &SessionControlsFixture) {
    for _ in 0..3 {
        send_command(fx, Command::Step(fx.a.clone()));
    }
    wait_paused_at(fx, &fx.a.clone(), 3);
    let advanced = call_result(&fx.runtime.block_on(fx.mcp.lotus_run_until(Parameters(
        lotus_mcp::tool_arguments::AdvanceArgs {
            session: fx.b.clone(),
            frames: 2,
        },
    ))))
    .expect("run_until agent");
    assert_eq!(advanced["frames"], 2, "run_until advanced two frames");
    assert_eq!(
        session_debug(fx, &fx.b.clone(), DebugCommand::Advance { frames: 1 })
            .expect("advance agent")["frames"],
        3,
        "advance reached frame 3"
    );
    wait_paused_at(fx, &fx.b.clone(), 3);
}

fn state_hash() -> DebugCommand {
    DebugCommand::StateHash {
        chunk_kib: 256,
        sections: false,
        dump: None,
    }
}

/// Session controls and Result-panel commands against `lotus_debug` and the MCP session
/// tools (#154). The desktop drives card `desk` and MCP drives card `agent`. Both boot the
/// owned fixture with deterministic async operations, so equal operations give equal
/// guest state; a worker without `state_hash` must refuse it the same way in both clients.
#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn listings_match_across_clients_after_create() {
    let fx = open_session_controls();
    {
        // Read MCP first: windowed lotus_status locks the same published state.
        let cards =
            call_result(&fx.runtime.block_on(fx.mcp.lotus_list_cards())).expect("list cards");
        let sessions =
            call_result(&fx.runtime.block_on(fx.mcp.lotus_list_sessions())).expect("list sessions");
        let status: Value =
            serde_json::from_str(&fx.runtime.block_on(fx.mcp.lotus_status())).expect("status json");
        let update = fx.controller.latest.lock().expect("snapshot");
        let ids = update
            .sessions
            .iter()
            .map(|s| s.info.id.clone())
            .collect::<std::collections::BTreeSet<_>>();
        let listed = |value: &Value| {
            value
                .as_array()
                .expect("listed array")
                .iter()
                .map(|s| s["id"].as_str().expect("listed id").to_owned())
                .collect::<std::collections::BTreeSet<_>>()
        };
        let mut desktop_cards = update.cards.to_vec();
        desktop_cards.sort();
        assert_eq!(
            cards["cards"],
            serde_json::json!(desktop_cards),
            "cards match"
        );
        assert_eq!(
            cards["mounted"]["desk"],
            fx.a.as_str(),
            "desk mounted session"
        );
        assert_eq!(
            cards["mounted"]["agent"],
            fx.b.as_str(),
            "agent mounted session"
        );
        assert_eq!(listed(&sessions), ids, "listed sessions match");
        assert_eq!(status["control"], update.control, "control flag matches");
        assert_eq!(
            status["max_sessions"], update.max_sessions,
            "max sessions matches"
        );
        assert_eq!(listed(&status["sessions"]), ids, "status sessions match");
    }
    close_session_controls(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn load_and_reset_leave_both_paused_at_zero() {
    let fx = open_session_controls();
    load_both_paused(&fx);
    close_session_controls(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn advance_three_frames_each_way_and_state_hash_matches() {
    use lotus_mcp::tool_arguments::SessionArgs;
    let fx = open_session_controls();
    load_both_paused(&fx);
    // Advance three frames each way; equal operations give equal state.
    advance_both_to_three(&fx);
    let hash = state_hash();
    let hashed = same_outcome(
        desktop_result(&fx, &fx.a.clone(), Panel::Result, hash.clone()),
        session_debug(&fx, &fx.b.clone(), hash.clone()),
        SESSION_VOLATILE,
    );
    let session_status = call_result(&fx.runtime.block_on(fx.mcp.lotus_session_status(
        Parameters(SessionArgs {
            session: fx.b.clone(),
        }),
    )))
    .expect("agent session status");
    assert_eq!(session_status["status"]["frames"], 3, "status frames at 3");
    assert_eq!(
        session_status["session"]["telemetry"]["frames"], 3,
        "session telemetry frames at 3"
    );
    let deterministic = session_status["status"]["features"]
        .as_array()
        .expect("features array")
        .iter()
        .any(|feature| feature == "state_hash");
    assert_eq!(
        hashed.is_some(),
        deterministic,
        "state_hash available iff the worker features it"
    );
    close_session_controls(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn reads_of_paused_session_match_across_clients() {
    let fx = open_session_controls();
    load_both_paused(&fx);
    // Reads of one paused session through both clients.
    for command in [
        DebugCommand::Status,
        DebugCommand::Perf,
        DebugCommand::SettingsGet {
            name: "is_new_3ds".into(),
        },
        DebugCommand::SettingsList {
            offset: 0,
            limit: 3,
        },
        DebugCommand::SettingsDiff,
        DebugCommand::Titles {
            media: 0,
            offset: 0,
            limit: 5,
        },
        DebugCommand::CrashReport { core: 0 },
        DebugCommand::Logs {
            after: 0,
            limit: 20,
        },
        DebugCommand::CaptureScaled { scale: 1 },
        state_hash(),
    ] {
        same_outcome(
            desktop_result(&fx, &fx.a.clone(), Panel::Result, command.clone()),
            session_debug(&fx, &fx.a.clone(), command),
            READ_VOLATILE,
        );
    }
    close_session_controls(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn run_until_and_fork_match_across_clients() {
    use lotus_protocol::debug::Predicate;
    let fx = open_session_controls();
    load_both_paused(&fx);
    advance_both_to_three(&fx);
    // run_until to frame 5 on both, then fork each and compare the forks.
    let until = DebugCommand::RunUntil {
        predicate: Predicate::Frame { frame: 5 },
        frames: 10,
        timeout_ms: 20_000,
    };
    let ran = same_outcome(
        desktop_result(&fx, &fx.a.clone(), Panel::Result, until.clone()),
        session_debug(&fx, &fx.b.clone(), until),
        SESSION_VOLATILE,
    );
    // A worker that refuses run_until refuses it identically in both clients (checked
    // above) and both sessions stay at frame 3.
    let frames = if ran.is_some() { 5 } else { 3 };
    wait_paused_at(&fx, &fx.a.clone(), frames);
    wait_paused_at(&fx, &fx.b.clone(), frames);
    let fork = DebugCommand::Fork {
        count: 1,
        overrides: Default::default(),
    };
    let forked = same_outcome(
        desktop_result(&fx, &fx.a.clone(), Panel::Result, fork.clone()),
        session_debug(&fx, &fx.b.clone(), fork),
        SESSION_VOLATILE,
    );
    if let Some(agent) = forked {
        let agent_fork = agent["forks"][0]["id"]
            .as_str()
            .expect("agent fork id")
            .to_owned();
        wait(&fx.controller, |update| update.sessions.len() == 4);
        let desk_fork = fx
            .controller
            .latest
            .lock()
            .expect("snapshot")
            .sessions
            .iter()
            .find(|s| s.info.id != fx.a && s.info.id != fx.b && s.info.id != agent_fork)
            .expect("desk fork session")
            .info
            .id
            .clone();
        same_outcome(
            desktop_result(&fx, &desk_fork, Panel::Result, state_hash()),
            session_debug(&fx, &agent_fork, state_hash()),
            SESSION_VOLATILE,
        );
        send_command(&fx, Command::Stop(desk_fork.clone()));
        assert_eq!(
            session_debug(&fx, &agent_fork, DebugCommand::Stop).expect("stop agent fork")["state"],
            "stopped",
            "agent fork stop state"
        );
        wait(&fx.controller, |update| update.sessions.len() == 2);
    }
    close_session_controls(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn settings_set_and_readback_match_across_clients() {
    use lotus_protocol::debug::SettingValue;
    let fx = open_session_controls();
    load_both_paused(&fx);
    advance_both_to_three(&fx);
    // A refused and an accepted live setting, then the value each client reads back.
    for value in [9999, 150] {
        let set = DebugCommand::SettingsSet {
            name: "cpu_clock_percentage".into(),
            value: SettingValue::Integer(value),
        };
        same_outcome(
            desktop_result(&fx, &fx.a.clone(), Panel::Settings, set.clone()),
            session_debug(&fx, &fx.b.clone(), set),
            SESSION_VOLATILE,
        );
    }
    let clock = DebugCommand::SettingsGet {
        name: "cpu_clock_percentage".into(),
    };
    let read = same_outcome(
        desktop_result(&fx, &fx.a.clone(), Panel::Result, clock.clone()),
        session_debug(&fx, &fx.b.clone(), clock),
        SESSION_VOLATILE,
    );
    if let Some(read) = read {
        assert_eq!(read["value"], 150, "accepted clock value reads back");
    }
    close_session_controls(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn rewind_step_and_reverse_execution_match() {
    let fx = open_session_controls();
    load_both_paused(&fx);
    advance_both_to_three(&fx);
    // Rewind, instruction steps and reverse execution from the Snapshots route.
    let rewind = DebugCommand::RewindConfigure {
        enabled: true,
        capacity: 8,
        budget_mib: 64,
        interval_frames: Some(1),
        compression_level: None,
        compression_queue: None,
    };
    for command in [rewind, DebugCommand::Step { core: 0, count: 4 }] {
        same_outcome(
            desktop_result(&fx, &fx.a.clone(), Panel::States, command.clone()),
            session_debug(&fx, &fx.b.clone(), command),
            SESSION_VOLATILE,
        );
    }
    // The worker starts a new epoch for each reverse operation (`ctr_worker/control.h`), so
    // the desktop withholds the reply as stale (`SessionTarget::accepts_reply`) while MCP
    // returns it; the effects are compared on the new epoch instead.
    for command in [
        DebugCommand::ReverseStep { core: 0 },
        DebugCommand::ReverseContinue,
    ] {
        let before = target_of(&fx, &fx.a.clone()).epoch;
        match (
            desktop_result(&fx, &fx.a.clone(), Panel::States, command.clone()),
            session_debug(&fx, &fx.b.clone(), command),
        ) {
            (DebugStatus::Failed { message, .. }, Err(text)) => assert_eq!(message, text),
            (DebugStatus::Expired, Ok(reply)) => {
                assert_eq!(reply["reverse"], true, "reverse reply flag");
                let a_id = fx.a.clone();
                wait(&fx.controller, |update| {
                    update
                        .sessions
                        .iter()
                        .any(|s| s.info.id == a_id && s.telemetry.epoch > before)
                });
                same_outcome(
                    desktop_result(&fx, &fx.a.clone(), Panel::Result, state_hash()),
                    session_debug(&fx, &fx.b.clone(), state_hash()),
                    SESSION_VOLATILE,
                );
                // Status also reports audio focus, which one session holds at a time
                // (supervisor `audio_focus`); its guest fields are compared across sessions.
                let shown = same_outcome(
                    desktop_result(&fx, &fx.a.clone(), Panel::Result, DebugCommand::Status),
                    session_debug(&fx, &fx.a.clone(), DebugCommand::Status),
                    READ_VOLATILE,
                )
                .expect("status matches");
                let agent =
                    session_debug(&fx, &fx.b.clone(), DebugCommand::Status).expect("agent status");
                for key in ["paused", "stop", "worker_frame", "guest_ticks"] {
                    let strip = |value: &Value| {
                        let mut value = value[key].clone();
                        if let Some(stop) = value.as_object_mut() {
                            stop.remove("sequence");
                        }
                        value
                    };
                    assert_eq!(strip(&shown), strip(&agent), "{key}");
                }
            }
            (desktop, mcp) => panic!("desktop {desktop:?} · MCP {mcp:?}"),
        }
    }
    close_session_controls(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn play_pause_and_reload_match_across_clients() {
    use lotus_mcp::tool_arguments::ControlOperation;
    let fx = open_session_controls();
    load_both_paused(&fx);
    advance_both_to_three(&fx);
    // Continue and pause: the desktop's Play/Pause and MCP's debug/control operations.
    send_command(&fx, Command::Play(fx.a.clone()));
    session_debug(&fx, &fx.b.clone(), DebugCommand::Continue).expect("continue agent");
    for id in [&fx.a, &fx.b] {
        wait_telemetry(&fx, id, &|state, playing, _| {
            playing && state == lotus_session::SessionState::Running
        });
    }
    send_command(&fx, Command::Pause(fx.a.clone()));
    session_control(&fx, &fx.b.clone(), ControlOperation::Pause);
    for id in [&fx.a, &fx.b] {
        wait_telemetry(&fx, id, &|state, playing, _| {
            !playing && state == lotus_session::SessionState::Paused
        });
    }

    // Reload: a new epoch with the content still loaded.
    let (before_a, before_b) = (
        target_of(&fx, &fx.a.clone()).epoch,
        target_of(&fx, &fx.b.clone()).epoch,
    );
    send_command(
        &fx,
        Command::Load {
            target: target_of(&fx, &fx.a.clone()),
            asset: "fixture".into(),
        },
    );
    assert_eq!(
        session_debug(
            &fx,
            &fx.b.clone(),
            DebugCommand::Load {
                asset: "fixture".into()
            }
        )
        .expect("load agent")["frames"],
        0,
        "MCP reload returns to frame 0"
    );
    for (id, before) in [(&fx.a, before_a), (&fx.b, before_b)] {
        wait(&fx.controller, |update| {
            update.sessions.iter().any(|s| {
                &s.info.id == id
                    && s.telemetry.epoch > before
                    && s.info.asset.as_deref() == Some("fixture")
            })
        });
    }
    close_session_controls(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn stop_removes_sessions_from_both_clients() {
    use lotus_mcp::tool_arguments::ControlOperation;
    let fx = open_session_controls();
    // Stop: the desktop's Stop and MCP's control operation; neither session is listed.
    send_command(&fx, Command::Stop(fx.a.clone()));
    assert_eq!(
        session_control(&fx, &fx.b.clone(), ControlOperation::Stop)["state"],
        "stopped",
        "MCP stop state"
    );
    wait(&fx.controller, |update| update.sessions.is_empty());
    assert_eq!(
        call_result(&fx.runtime.block_on(fx.mcp.lotus_list_sessions())).expect("list sessions"),
        serde_json::json!([]),
        "no sessions listed over MCP after stop"
    );
    close_session_controls(fx);
}
/// Saved-defaults fixture (G3): desktop-created card `desk` session A and
/// MCP-created card `agent` session B, both loaded with the fixture and paused.
struct SavedDefaultsFixture {
    root: PathBuf,
    runtime: tokio::runtime::Runtime,
    controller: DesktopController,
    mcp: lotus_mcp::LotusServer,
    host: std::sync::Arc<lotus_session::supervisor::Supervisor>,
    a: String,
    b: String,
}

fn call_result(result: &CallToolResult) -> Result<Value, String> {
    let text = result.content[0].as_text().expect("tool text").text.clone();
    if result.is_error == Some(true) {
        Err(text)
    } else {
        Ok(serde_json::from_str::<Value>(&text).expect("tool json"))
    }
}

fn open_saved_defaults() -> SavedDefaultsFixture {
    use lotus_mcp::tool_arguments::CreateArgs;
    use lotus_mcp::tool_arguments::KindArg;
    use lotus_mcp::tool_arguments::LoadArgs;
    let worker = PathBuf::from(std::env::var_os("LOTUS_NATIVE_WORKER").expect("native worker"));
    let fixture = PathBuf::from(std::env::var_os("LOTUS_DEBUG_FIXTURE").expect("debug fixture"));
    let root = std::env::temp_dir().join(format!("lotus-defaults-{}", SessionUuid::generate()));
    let mut config = HostConfig::new(worker, &root);
    config.allow_control = true;
    config.prefer_vulkan = false;
    config.assets.insert("fixture".into(), fixture);
    config.profile.insert(
        "deterministic_async_operations".into(),
        lotus_protocol::debug::SettingValue::Boolean(true),
    );
    // The controller stops sessions during Drop. Keep the runtime that owns
    // the MCP-created session tasks alive through that shutdown.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let controller = DesktopController::start(config, McpMode::Off).expect("controller");
    let mcp = controller.mcp_server();
    let host = controller.host().clone();
    controller
        .commands
        .send(Command::Create {
            kind: SessionKind::Primary {
                card: "desk".into(),
            },
            asset: None,
        })
        .expect("create desk primary");
    wait(&controller, |update| update.sessions.len() == 1);
    let a = controller.latest.lock().expect("snapshot").sessions[0]
        .info
        .id
        .clone();
    let b = call_result(&native_tool_call(
        &runtime,
        "lotus_create_session",
        mcp.lotus_create_session(Parameters(CreateArgs {
            kind: KindArg::Primary,
            card: Some("agent".into()),
            asset: None,
        })),
    ))
    .expect("create agent session")["session"]
        .as_str()
        .expect("agent session id")
        .to_owned();
    wait(&controller, |update| {
        update.sessions.iter().any(|s| s.info.id == b)
    });
    let fx = SavedDefaultsFixture {
        root,
        runtime,
        controller,
        mcp,
        host,
        a,
        b,
    };
    for id in [&fx.a.clone(), &fx.b.clone()] {
        call_result(&native_tool_call(
            &fx.runtime,
            "lotus_load",
            fx.mcp.lotus_load(Parameters(LoadArgs {
                session: id.clone(),
                asset: "fixture".into(),
            })),
        ))
        .expect("load fixture");
        mcp_debug_result(&fx, id, DebugCommand::Pause).expect("pause via mcp");
    }
    fx
}

fn close_saved_defaults(fx: SavedDefaultsFixture) {
    drop(fx.mcp);
    drop(fx.host);
    drop(fx.controller);
    std::fs::remove_dir_all(&fx.root).expect("remove defaults root");
}

fn session_target_of(fx: &SavedDefaultsFixture, id: &str) -> SessionTarget {
    let update = fx.controller.latest.lock().expect("snapshot");
    let summary = update
        .sessions
        .iter()
        .find(|s| s.info.id == id)
        .expect("session summary");
    SessionTarget {
        id: summary.info.id.clone(),
        created_unix_ms: summary.info.created_unix_ms,
        epoch: summary.telemetry.epoch,
    }
}

fn mcp_debug_result(
    fx: &SavedDefaultsFixture,
    session: &str,
    command: DebugCommand,
) -> Result<Value, String> {
    let operation = format!("{session} {command:?}");
    call_result(&native_tool_call(
        &fx.runtime,
        &operation,
        fx.mcp.lotus_debug(Parameters(DebugArgs {
            session: session.into(),
            command,
        })),
    ))
}

fn desktop_debug(
    fx: &SavedDefaultsFixture,
    id: &str,
    panel: Panel,
    command: DebugCommand,
) -> DebugStatus {
    desktop_command(&fx.controller, &session_target_of(fx, id), panel, command)
}

fn desktop_set(
    fx: &SavedDefaultsFixture,
    target: &lotus_session::supervisor::SettingsTarget,
    key: &str,
    value: Option<Value>,
) {
    fx.runtime
        .block_on(fx.host.settings_service().set_setting(
            target,
            key,
            value,
            lotus_session::telemetry::Actor::Desktop,
            fx.host.session_registry(),
        ))
        .expect("desktop set");
}

fn mcp_set(fx: &SavedDefaultsFixture, card: &str, key: &str, value: Value) {
    use lotus_mcp::tool_arguments::SettingsChangeArgs;
    use lotus_mcp::tool_arguments::SettingsOperation;
    use lotus_mcp::tool_arguments::SettingsTargetArg;
    call_result(&native_tool_call(
        &fx.runtime,
        "lotus_settings_change",
        fx.mcp.lotus_settings_change(Parameters(SettingsChangeArgs {
            target: SettingsTargetArg::Card { card: card.into() },
            operation: SettingsOperation::Set,
            key: Some(key.into()),
            value: Some(value),
        })),
    ))
    .expect("mcp set");
}

const REWIND_INTERVAL: &str = "lotus.debug.rewind.interval_frames";
const REWIND_LEVEL: &str = "lotus.debug.rewind.compression_level";
const GPU_CAPTURE: &str = "lotus.debug.gpu.capture";

fn desk_card() -> lotus_session::supervisor::SettingsTarget {
    lotus_session::supervisor::SettingsTarget::Card {
        card: "desk".into(),
    }
}

/// Save the same interval/level on both cards (desktop resp. MCP) and the
/// global interval/capture defaults.
fn save_card_defaults(fx: &SavedDefaultsFixture) {
    desktop_set(
        fx,
        &lotus_session::supervisor::SettingsTarget::Global,
        REWIND_INTERVAL,
        Some(10.into()),
    );
    desktop_set(
        fx,
        &lotus_session::supervisor::SettingsTarget::Global,
        GPU_CAPTURE,
        Some("events".into()),
    );
    desktop_set(fx, &desk_card(), REWIND_INTERVAL, Some(7.into()));
    desktop_set(fx, &desk_card(), REWIND_LEVEL, Some((-3).into()));
    mcp_set(fx, "agent", REWIND_INTERVAL, 7.into());
    mcp_set(fx, "agent", REWIND_LEVEL, (-3).into());
}

fn saved_card_settings(fx: &SavedDefaultsFixture, card: &str) -> Value {
    use lotus_mcp::tool_arguments::SettingsArgs;
    use lotus_mcp::tool_arguments::SettingsTargetArg;
    call_result(&native_tool_call(
        &fx.runtime,
        "lotus_settings",
        fx.mcp.lotus_settings(Parameters(SettingsArgs {
            target: SettingsTargetArg::Card { card: card.into() },
        })),
    ))
    .expect("card settings")
}

fn backend_of(fx: &SavedDefaultsFixture, target: &SessionTarget) -> String {
    fx.controller.latest.lock().expect("snapshot").gdb_status[target]
        .backend
        .clone()
}

/// Run one omitted-fields command on desktop (A) and MCP (B) and compare:
/// AZAHAR must refuse Unsupported on desktop; on CITnLO the outcomes match.
fn check_configuration(
    fx: &SavedDefaultsFixture,
    backend: &str,
    panel: Panel,
    command: DebugCommand,
) -> Option<Value> {
    let reply = desktop_debug(fx, &fx.a.clone(), panel, command.clone());
    if backend == "AZAHAR" {
        assert!(
            matches!(
                reply,
                DebugStatus::Failed {
                    kind: ErrorKind::Unsupported,
                    ..
                }
            ),
            "{command:?}: {reply:?} (backend {backend})"
        );
    }
    let result = same_outcome(
        reply,
        mcp_debug_result(fx, &fx.b.clone(), command),
        SESSION_VOLATILE,
    );
    assert_eq!(
        result.is_some(),
        backend == "CITnLO",
        "{backend}: outcomes match only on CITnLO: {result:?}"
    );
    result
}

fn rewind_saved_defaults() -> DebugCommand {
    DebugCommand::RewindConfigure {
        enabled: true,
        capacity: 8,
        budget_mib: 64,
        interval_frames: None,
        compression_level: None,
        compression_queue: None,
    }
}

/// Saved debugger defaults on a native worker (#56): card `desk` is configured the way
/// the Settings window writes (`Supervisor::set_setting` as the desktop) and card `agent`
/// through `lotus_settings_change`. Rewind and GPU requests that omit the fields then
/// carry the card and global values on both clients; the worker echoes them
/// (`ctr_worker/debug.h` `HistoryStatus`, `debug_gpu.h` `gpu_configure`). A worker
/// without rewind must refuse it the same way in both clients.
#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn saved_card_settings_report_card_and_global_sources() {
    let fx = open_saved_defaults();
    save_card_defaults(&fx);
    for card in ["desk", "agent"] {
        let saved = saved_card_settings(&fx, card);
        assert_eq!(
            saved["settings"][REWIND_INTERVAL]["source"], "card",
            "{card} interval source"
        );
        assert_eq!(
            saved["settings"][GPU_CAPTURE]["source"], "global",
            "{card} capture source"
        );
    }
    close_saved_defaults(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn rewind_configure_inherits_saved_defaults() {
    let fx = open_saved_defaults();
    save_card_defaults(&fx);
    let target = session_target_of(&fx, &fx.a.clone());
    let backend = backend_of(&fx, &target);
    let rewind = rewind_saved_defaults();
    let configured = check_configuration(&fx, &backend, Panel::States, rewind.clone());
    if let Some(configured) = configured {
        assert_eq!(configured["interval_frames"], 7, "{configured}");
        assert_eq!(configured["compression_level"], -3, "{configured}");

        // The next request inherits the global value without restarting.
        desktop_set(&fx, &desk_card(), REWIND_INTERVAL, None);
        let inherited = completed(desktop_debug(
            &fx,
            &fx.a.clone(),
            Panel::States,
            rewind.clone(),
        ));
        let rows = result_rows(&inherited, ".interval_frames");
        assert_eq!(
            rows.get(".interval_frames"),
            Some(&Value::from(10)),
            "desktop inherits the global interval: {rows:?}"
        );
        assert_eq!(
            mcp_debug_result(&fx, &fx.b.clone(), rewind).expect("mcp rewind configure")
                ["interval_frames"],
            7,
            "MCP keeps the card interval"
        );
    }
    close_saved_defaults(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE"]
fn gpu_configure_inherits_saved_capture_default() {
    let fx = open_saved_defaults();
    save_card_defaults(&fx);
    let target = session_target_of(&fx, &fx.a.clone());
    let backend = backend_of(&fx, &target);
    let gpu = DebugCommand::GpuConfigure {
        enabled: true,
        stop_events: Vec::new(),
        capture: None,
        draw_range: None,
        max_draws: None,
        resources: None,
    };
    if let Some(captured) = check_configuration(&fx, &backend, Panel::Gpu, gpu) {
        assert_eq!(captured["capture"], "events", "{captured}");
    }
    close_saved_defaults(fx);
}
fn native_tool_call(
    runtime: &tokio::runtime::Runtime,
    operation: &str,
    future: impl Future<Output = CallToolResult>,
) -> CallToolResult {
    eprintln!("MCP {operation}");
    let started = Instant::now();
    let result = runtime
        .block_on(async { tokio::time::timeout(Duration::from_secs(45), future).await })
        .unwrap_or_else(|_| panic!("MCP {operation} exceeded its deadline"));
    eprintln!("MCP {operation} completed in {:?}", started.elapsed());
    result
}

/// An owned 8×8 24-bit BMP and a 16-bit stereo PCM WAV of silence; neither comes from a
/// console or a game.
fn owned_media(directory: &std::path::Path) -> (PathBuf, PathBuf, PathBuf) {
    let bmp = directory.join("camera.bmp");
    let mut image = Vec::new();
    let pixels = 8 * 8 * 3u32;
    image.extend_from_slice(b"BM");
    image.extend_from_slice(&(54 + pixels).to_le_bytes());
    image.extend_from_slice(&[0; 4]);
    image.extend_from_slice(&54u32.to_le_bytes());
    image.extend_from_slice(&40u32.to_le_bytes());
    image.extend_from_slice(&8i32.to_le_bytes());
    image.extend_from_slice(&8i32.to_le_bytes());
    image.extend_from_slice(&1u16.to_le_bytes());
    image.extend_from_slice(&24u16.to_le_bytes());
    image.extend_from_slice(&[0; 24]);
    image.extend((0..pixels).map(|i| (i * 7) as u8));
    std::fs::write(&bmp, image).unwrap();
    let wav = directory.join("mic.wav");
    let samples = 1024u32 * 4;
    let mut sound = Vec::new();
    sound.extend_from_slice(b"RIFF");
    sound.extend_from_slice(&(36 + samples).to_le_bytes());
    sound.extend_from_slice(b"WAVEfmt ");
    sound.extend_from_slice(&16u32.to_le_bytes());
    sound.extend_from_slice(&1u16.to_le_bytes());
    sound.extend_from_slice(&2u16.to_le_bytes());
    sound.extend_from_slice(&32728u32.to_le_bytes());
    sound.extend_from_slice(&(32728u32 * 4).to_le_bytes());
    sound.extend_from_slice(&4u16.to_le_bytes());
    sound.extend_from_slice(&16u16.to_le_bytes());
    sound.extend_from_slice(b"data");
    sound.extend_from_slice(&samples.to_le_bytes());
    sound.extend(std::iter::repeat_n(0u8, samples as usize));
    std::fs::write(&wav, sound).unwrap();
    // Not an amiibo dump: the worker must refuse it identically in both clients.
    let nfc = directory.join("nfc.bin");
    std::fs::write(&nfc, [0u8; 540]).unwrap();
    (bmp, wav, nfc)
}

/// Peripheral fixture (G3): desktop card `desk` session A and MCP card
/// `agent` session B on one controller, neither loaded yet.
struct PeripheralFixture {
    root: PathBuf,
    controller: DesktopController,
    runtime: tokio::runtime::Runtime,
    mcp: lotus_mcp::LotusServer,
    a: String,
    b: String,
    experimental: bool,
}

fn session_target_for(controller: &DesktopController, id: &str) -> SessionTarget {
    let update = controller.latest.lock().expect("snapshot");
    let summary = update
        .sessions
        .iter()
        .find(|s| s.info.id == id)
        .expect("session summary");
    SessionTarget {
        id: summary.info.id.clone(),
        created_unix_ms: summary.info.created_unix_ms,
        epoch: summary.telemetry.epoch,
    }
}

fn open_peripheral() -> PeripheralFixture {
    use lotus_mcp::tool_arguments::CreateArgs;
    use lotus_mcp::tool_arguments::KindArg;
    use lotus_protocol::debug::SettingValue;
    let worker = PathBuf::from(std::env::var_os("LOTUS_NATIVE_WORKER").expect("native worker"));
    let fixture = PathBuf::from(std::env::var_os("LOTUS_DEBUG_FIXTURE").expect("debug fixture"));
    let elf = fixture.with_extension("elf");
    let root = std::env::temp_dir().join(format!("lotus-peripheral-{}", SessionUuid::generate()));
    let media = root.join("owned-media");
    std::fs::create_dir_all(&media).expect("media dir");
    let (bmp, wav, nfc) = owned_media(&media);
    let mut config = HostConfig::new(worker, root.join("store"));
    config.allow_control = true;
    config.prefer_vulkan = false;
    config.max_sessions = 6;
    for (handle, path) in [
        ("fixture", fixture),
        ("elf", elf),
        ("camera", bmp),
        ("mic", wav),
        ("nfc", nfc),
    ] {
        config.assets.insert(handle.into(), path);
    }
    config.profile.insert(
        "deterministic_async_operations".into(),
        SettingValue::Boolean(true),
    );
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let controller = DesktopController::start(config, McpMode::Off).expect("controller");
    let mcp = controller.mcp_server();
    controller
        .commands
        .send(Command::Create {
            kind: SessionKind::Primary {
                card: "desk".into(),
            },
            asset: None,
        })
        .expect("create desk primary");
    wait(&controller, |update| update.sessions.len() == 1);
    let a = controller.latest.lock().expect("snapshot").sessions[0]
        .info
        .id
        .clone();
    let b = call_result(&native_tool_call(
        &runtime,
        "lotus_create_session",
        mcp.lotus_create_session(Parameters(CreateArgs {
            kind: KindArg::Primary,
            card: Some("agent".into()),
            asset: None,
        })),
    ))
    .expect("create agent session")["session"]
        .as_str()
        .expect("agent session id")
        .to_owned();
    wait(&controller, |update| {
        update.sessions.iter().any(|s| s.info.id == b)
    });
    let desktop_target = session_target_for(&controller, &a);
    let experimental =
        controller.latest.lock().expect("snapshot").gdb_status[&desktop_target].backend == "CITnLO";
    PeripheralFixture {
        root,
        controller,
        runtime,
        mcp,
        a,
        b,
        experimental,
    }
}

fn close_peripheral(fx: PeripheralFixture) {
    drop(fx.mcp);
    drop(fx.controller);
    std::fs::remove_dir_all(&fx.root).expect("remove peripheral root");
}

fn peripheral_debug(
    fx: &PeripheralFixture,
    session: &str,
    command: DebugCommand,
) -> Result<Value, String> {
    call_result(&native_tool_call(
        &fx.runtime,
        &format!("{session} {command:?}"),
        fx.mcp.lotus_debug(Parameters(DebugArgs {
            session: session.into(),
            command,
        })),
    ))
}

fn desktop_compare(
    fx: &PeripheralFixture,
    panel: Panel,
    command: DebugCommand,
    volatile: &[&str],
) -> Option<Value> {
    let reply = desktop_command(
        &fx.controller,
        &session_target_for(&fx.controller, &fx.a),
        panel,
        command.clone(),
    );
    same_outcome(
        reply,
        peripheral_debug(fx, &fx.b.clone(), command),
        volatile,
    )
}

fn both(fx: &PeripheralFixture, panel: Panel, command: DebugCommand) -> Option<Value> {
    desktop_compare(fx, panel, command, SESSION_VOLATILE)
}

fn load_and_pause_both(fx: &PeripheralFixture) {
    use lotus_mcp::tool_arguments::LoadArgs;
    for id in [&fx.a, &fx.b] {
        call_result(&native_tool_call(
            &fx.runtime,
            "lotus_load",
            fx.mcp.lotus_load(Parameters(LoadArgs {
                session: id.clone(),
                asset: "fixture".into(),
            })),
        ))
        .expect("load fixture");
        peripheral_debug(fx, id, DebugCommand::Pause).expect("pause via mcp");
        peripheral_debug(fx, id, DebugCommand::Reset).expect("reset via mcp");
    }
}

/// Peripheral, audio, DSP, HIO, surface, matrix and system operations (#154): the desktop
/// drives card `desk` and MCP card `agent`, both booting the owned fixture with
/// deterministic async operations. Equal operations must give equal non-volatile replies
/// or the same refusal. Operations that need console or game data (CIA install, HOME
/// Menu, DSP firmware) are given owned inputs, so only their refusal is compared.
#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE with its owned ELF"]
fn audio_focus_before_load_is_refused_on_both_clients() {
    let fx = open_peripheral();
    let desktop_target = session_target_for(&fx.controller, &fx.a.clone());
    let idle_focus = DebugCommand::AudioFocus { enabled: true };
    let reply = desktop_command(
        &fx.controller,
        &desktop_target,
        Panel::Result,
        idle_focus.clone(),
    );
    assert!(
        matches!(
            &reply,
            DebugStatus::Failed { kind: ErrorKind::ResourceBusy, message }
                if message == "Load content before requesting audio focus"
        ),
        "desktop audio focus refused before load: {reply:?}"
    );
    assert!(
        same_outcome(
            reply,
            peripheral_debug(&fx, &fx.b.clone(), idle_focus),
            SESSION_VOLATILE
        )
        .is_none(),
        "MCP audio focus refused identically before load"
    );
    close_peripheral(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE with its owned ELF"]
fn identity_regeneration_matches_backend_support() {
    let fx = open_peripheral();
    // Before content: identity regeneration, a CIA install of a 3DSX (refused by AM) and
    // a HOME Menu boot without system titles.
    let regenerated = both(
        &fx,
        Panel::Result,
        DebugCommand::SystemRegenerate {
            console_id: true,
            mac: true,
        },
    );
    assert_eq!(
        regenerated.is_some(),
        fx.experimental,
        "regeneration supported iff experimental backend"
    );
    if let Some(regenerated) = regenerated {
        assert_eq!(
            regenerated["session_private"], true,
            "regeneration is session private"
        );
        assert_eq!(
            regenerated["regenerated_console_id"], true,
            "console id regenerated"
        );
        assert_eq!(regenerated["regenerated_mac"], true, "mac regenerated");
    }
    close_peripheral(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE with its owned ELF"]
fn cia_install_and_home_menu_refused_before_load() {
    let fx = open_peripheral();
    assert!(
        both(
            &fx,
            Panel::Result,
            DebugCommand::InstallCia {
                asset: "fixture".into(),
            }
        )
        .is_none(),
        "CIA install of a 3DSX refused on both clients"
    );
    assert!(
        both(&fx, Panel::Result, DebugCommand::BootHomeMenu { region: 0 }).is_none(),
        "HOME Menu boot refused on both clients"
    );
    close_peripheral(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE with its owned ELF"]
fn mic_mount_before_load_matches() {
    use lotus_protocol::debug::AssetKind;
    let fx = open_peripheral();
    let mic = both(
        &fx,
        Panel::Result,
        DebugCommand::AssetMount {
            asset: "mic".into(),
            kind: AssetKind::MicWav,
        },
    )
    .expect("mic mount matches on both clients");
    assert_eq!(mic["mounted"], "mic_wav", "mic mount kind reported");
    close_peripheral(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE with its owned ELF"]
fn camera_mount_after_load_reports_dimensions() {
    use lotus_protocol::debug::AssetKind;
    let fx = open_peripheral();
    load_and_pause_both(&fx);
    // Loaded and paused at the boot state.
    let camera = both(
        &fx,
        Panel::Result,
        DebugCommand::AssetMount {
            asset: "camera".into(),
            kind: AssetKind::CameraBmp,
        },
    )
    .expect("camera mount matches on both clients");
    assert_eq!(
        camera["mounted"], "camera_bmp",
        "camera mount kind reported"
    );
    assert_eq!(
        (camera["width"].as_u64(), camera["height"].as_u64()),
        (Some(8), Some(8)),
        "camera frame dimensions"
    );
    close_peripheral(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE with its owned ELF"]
fn nfc_mount_refused_but_remove_is_private() {
    use lotus_protocol::debug::AssetKind;
    let fx = open_peripheral();
    load_and_pause_both(&fx);
    assert!(
        both(
            &fx,
            Panel::Result,
            DebugCommand::AssetMount {
                asset: "nfc".into(),
                kind: AssetKind::Nfc,
            }
        )
        .is_none(),
        "NFC mount refused on both clients"
    );
    assert_eq!(
        both(&fx, Panel::Result, DebugCommand::NfcRemove).expect("nfc remove matches")
            ["session_private"],
        true,
        "NFC remove is session private"
    );
    close_peripheral(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE with its owned ELF"]
fn dsp_inspect_and_firmware_match_backend() {
    let fx = open_peripheral();
    load_and_pause_both(&fx);
    let dsp = both(&fx, Panel::Result, DebugCommand::DspInspect);
    assert_eq!(
        dsp.is_some(),
        fx.experimental,
        "DSP inspect iff experimental"
    );
    if let Some(dsp) = dsp {
        assert_eq!(dsp["mode"], "HLE", "dsp mode is HLE");
    }
    assert!(
        both(&fx, Panel::Result, DebugCommand::DspLoadFirmware).is_none(),
        "DSP firmware load refused on both clients"
    );
    close_peripheral(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE with its owned ELF"]
fn hio_forward_and_reply_refusals_match() {
    let fx = open_peripheral();
    load_and_pause_both(&fx);
    for enabled in [true, false] {
        let forwarding = both(&fx, Panel::Result, DebugCommand::HioForward { enabled });
        assert_eq!(
            forwarding.is_some(),
            fx.experimental,
            "HIO forward iff experimental"
        );
        if let Some(forwarding) = forwarding {
            assert_eq!(forwarding["forwarding"], enabled, "forwarding state echoes");
        }
    }
    assert!(
        both(
            &fx,
            Panel::Result,
            DebugCommand::HioReply {
                value: 0,
                errno: 0,
                interrupted: false,
            }
        )
        .is_none(),
        "HIO reply without a pending write refused on both clients"
    );
    close_peripheral(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE with its owned ELF"]
fn surface_read_matches_backend() {
    let fx = open_peripheral();
    load_and_pause_both(&fx);
    // The top-screen framebuffer region of VRAM, read the same way on equal guest state.
    let surface = both(
        &fx,
        Panel::Gpu,
        DebugCommand::Surface {
            address: 0x1800_0000,
            width: 64,
            height: 64,
            format: 0,
        },
    );
    assert_eq!(
        surface.is_some(),
        fx.experimental,
        "surface iff experimental"
    );
    if let Some(surface) = surface {
        assert_eq!(surface["width"], 64, "surface width");
        assert_eq!(
            surface["artifacts"][0]["bytes"],
            64 * 64 * 4,
            "surface artifact bytes"
        );
    }
    close_peripheral(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE with its owned ELF"]
fn audio_capture_formats_match_on_both_clients() {
    let fx = open_peripheral();
    load_and_pause_both(&fx);
    for enabled in [true, false] {
        let audio = both(&fx, Panel::Result, DebugCommand::AudioCapture { enabled })
            .expect("audio capture matches on both clients");
        assert_eq!(audio["sample_format"], "s16le", "audio sample format");
        if !enabled {
            assert_eq!(
                audio["artifacts"][0]["mime_type"], "audio/wav",
                "stopped capture is a wav artifact"
            );
        }
    }
    close_peripheral(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE with its owned ELF"]
fn audio_focus_after_load_matches_or_is_unsupported() {
    let fx = open_peripheral();
    load_and_pause_both(&fx);
    // Host playback requires an audio device. Capture above still uses raw guest audio.
    for enabled in [true, false] {
        let command = DebugCommand::AudioFocus { enabled };
        let reply = desktop_command(
            &fx.controller,
            &session_target_for(&fx.controller, &fx.a.clone()),
            Panel::Result,
            command.clone(),
        );
        if let DebugStatus::Failed { kind, message } = &reply {
            assert!(
                enabled
                    && *kind == ErrorKind::Unsupported
                    && message.contains("audio_output_unavailable:"),
                "unexpected audio focus failure: {reply:?}"
            );
        }
        if let Some(focus) = same_outcome(
            reply,
            peripheral_debug(&fx, &fx.b.clone(), command),
            SESSION_VOLATILE,
        ) {
            assert_eq!(focus["focused"], enabled, "focus state echoes");
        }
    }
    close_peripheral(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE with its owned ELF"]
fn content_transform_matches_backend() {
    let fx = open_peripheral();
    load_and_pause_both(&fx);
    let transformed = both(
        &fx,
        Panel::Result,
        DebugCommand::ContentTransform {
            asset: "fixture".into(),
            compress: true,
        },
    );
    assert_eq!(
        transformed.is_some(),
        fx.experimental,
        "content transform iff experimental"
    );
    if let Some(transformed) = transformed {
        assert_eq!(transformed["compressed"], true, "transform compressed");
    }
    close_peripheral(fx);
}

fn matrix_checkpoints(value: &Value) -> Vec<Value> {
    value["profiles"]
        .as_array()
        .expect("profiles array")
        .iter()
        .map(|profile| profile["runs"][0]["checkpoints"].clone())
        .collect()
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE with its owned ELF"]
fn matrix_reports_match_and_artifacts_carry_both_sessions() {
    use lotus_protocol::debug::MatrixProfile;
    let fx = open_peripheral();
    load_and_pause_both(&fx);
    let matrix = DebugCommand::Matrix {
        profiles: ["base", "repeat"]
            .into_iter()
            .map(|name| MatrixProfile {
                name: name.into(),
                backend: None,
                settings: BTreeMap::new(),
            })
            .collect(),
        frames: 2,
        checkpoints: vec![1],
        repeats: 1,
    };
    // Each published report contains its own source session and worker status
    // counters, so the serialization size and hash differ with that provenance.
    let matrix_volatile = [
        SESSION_VOLATILE,
        &[".artifacts[0].sha256", ".artifacts[0].bytes"],
    ]
    .concat();
    let matrix = desktop_compare(&fx, Panel::Result, matrix, &matrix_volatile)
        .expect("matrix matches on both clients");
    assert_eq!(
        matrix["report"]["profiles"][0]["runs"][0]["checkpoints"][0]["frame"], 1,
        "checkpoint frame is 1"
    );
    assert!(
        matrix["report"]["comparisons"][0]["earliest_sampled_divergence"].is_null(),
        "no divergence between profile runs"
    );
    let host = fx.controller.host();
    let reports = host
        .asset_service()
        .artifacts()
        .into_iter()
        .filter(|artifact| artifact.screen == "report")
        .collect::<Vec<_>>();
    assert_eq!(reports.len(), 2, "one report artifact per client");
    for id in [&fx.a, &fx.b] {
        let artifact = reports
            .iter()
            .find(|entry| &entry.session == id)
            .expect("report artifact for session");
        let bytes = host
            .asset_service()
            .read_artifact(&artifact.uri)
            .expect("read report artifact");
        let report: Value = serde_json::from_slice(&bytes).expect("report json");
        assert_eq!(
            report["source_session"],
            id.as_str(),
            "report source session"
        );
        assert_eq!(
            matrix_checkpoints(&report),
            matrix_checkpoints(&matrix["report"]),
            "artifact checkpoints match the reply"
        );
    }
    close_peripheral(fx);
}

#[test]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_DEBUG_FIXTURE with its owned ELF"]
fn hio_reply_round_trip_on_experimental_backend() {
    let fx = open_peripheral();
    load_and_pause_both(&fx);
    if !fx.experimental {
        close_peripheral(fx);
        return;
    }
    // The fixture's mode 5 submits its own HIO write. Reply through each
    // client, then read the 16-byte HIO reply record in guest memory.
    for id in [&fx.a, &fx.b] {
        peripheral_debug(
            &fx,
            id,
            DebugCommand::LoadSymbols {
                asset: "elf".into(),
            },
        )
        .expect("load symbols via mcp");
    }
    let resolve_both = |name: &str| -> u32 {
        let query = || DebugCommand::ResolveSymbol { query: name.into() };
        let left = peripheral_debug(&fx, &fx.a.clone(), query()).expect("resolve on A");
        let right = peripheral_debug(&fx, &fx.b.clone(), query()).expect("resolve on B");
        assert_eq!(
            left["addresses"], right["addresses"],
            "both clients resolve {name} alike"
        );
        left["addresses"][0].as_u64().expect("symbol address") as u32
    };
    let mode = resolve_both("mode");
    let hio = resolve_both("hio");
    both(
        &fx,
        Panel::Result,
        DebugCommand::HioForward { enabled: true },
    )
    .expect("forwarding matches");
    for id in [&fx.a, &fx.b] {
        peripheral_debug(
            &fx,
            id,
            DebugCommand::WriteMemory {
                address: mode,
                bytes: 5u32.to_le_bytes().to_vec(),
            },
        )
        .expect("write mode 5");
        let stop =
            peripheral_debug(&fx, id, DebugCommand::Advance { frames: 1 }).expect("advance to hio");
        assert_eq!(stop["stop"]["reason"], "hio", "{stop}");
    }
    let result = both(
        &fx,
        Panel::Result,
        DebugCommand::HioReply {
            value: 16,
            errno: 0,
            interrupted: false,
        },
    )
    .expect("hio reply matches");
    assert_eq!(result["completed"], true, "hio reply completed");
    let reply = both(
        &fx,
        Panel::Memory,
        DebugCommand::ReadMemory {
            address: hio + 136,
            length: 16,
        },
    )
    .expect("hio record read matches");
    let mut expected = [0u8; 16];
    expected[..8].copy_from_slice(&16i64.to_le_bytes());
    assert_eq!(
        reply["bytes"],
        serde_json::json!(expected),
        "hio reply record bytes"
    );
    close_peripheral(fx);
}
