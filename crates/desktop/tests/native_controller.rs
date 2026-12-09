//! Native controller acceptance without a GUI automation dependency.
//!
//! Covers the session model end to end on real workers: a primary keeps its
//! card data, a secondary copied from it diverges and is deleted on stop,
//! sessions run concurrently, crash isolation holds, and an MCP server sharing
//! the controller's supervisor sees and drives the same sessions.
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;
use std::time::Instant;

use lotus_desktop::desktop_controller::Command;
use lotus_desktop::desktop_controller::DebugStatus;
use lotus_desktop::desktop_controller::DesktopController;
use lotus_desktop::desktop_controller::McpMode;
use lotus_desktop::desktop_controller::Update;
use lotus_desktop::inspection::Panel;
use lotus_desktop::inspection::SessionTarget;
use lotus_mcp::tool_arguments::AdvanceArgs;
use lotus_mcp::tool_arguments::SessionArgs;
use lotus_protocol::debug::DebugCommand;
use lotus_protocol::debug::GpuCapture;
use lotus_protocol::envelope::SessionUuid;
use lotus_session::supervisor::HostConfig;
use lotus_session::supervisor::SessionKind;
use lotus_session::SessionState;
use rmcp::handler::server::wrapper::Parameters;

fn wait(controller: &DesktopController, what: &str, predicate: impl Fn(&Update) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(35);
    loop {
        {
            let state = controller.latest.lock().expect("controller snapshot");
            if predicate(&state) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "deadline waiting for {what}; last error: {}",
                state.error
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn session<'a>(
    update: &'a Update,
    id: &str,
) -> Option<&'a lotus_session::supervisor::SessionSummary> {
    update.sessions.iter().find(|s| s.info.id == id)
}

fn selected(controller: &DesktopController) -> String {
    controller.latest.lock().expect("snapshot").selected.clone()
}

/// Live native-controller fixture (G3): a started desktop controller
/// over a real worker with the fixture asset registered.
struct NativeControllerFixture {
    root: PathBuf,
    controller: DesktopController,
    card: PathBuf,
}

fn open_native_controller() -> NativeControllerFixture {
    let worker = PathBuf::from(std::env::var_os("LOTUS_NATIVE_WORKER").expect("native worker"));
    let fixture = PathBuf::from(std::env::var_os("LOTUS_FIXTURE").expect("fixture"));
    let root = std::env::temp_dir().join(format!("lotus-controller-{}", SessionUuid::generate()));
    let mut config = HostConfig::new(worker, root.clone());
    config.assets = BTreeMap::from([("fixture".into(), fixture)]);
    config.allow_control = true;
    config.policy.gpu_capture_sessions = Some(1);
    let controller = DesktopController::start(config, McpMode::Off).expect("controller");
    NativeControllerFixture {
        card: root.join("cards/dev"),
        root,
        controller,
    }
}

fn send(fx: &NativeControllerFixture, command: Command) {
    fx.controller.commands.send(command).expect("command");
}

fn create_primary(fx: &NativeControllerFixture) -> String {
    // Primary: created with content, autoplays, streams frames.
    send(
        fx,
        Command::Create {
            kind: SessionKind::Primary { card: "dev".into() },
            asset: Some("fixture".into()),
        },
    );
    wait(&fx.controller, "primary", |state| state.sessions.len() == 1);
    let primary = selected(&fx.controller);
    wait(&fx.controller, "primary preview", |state| {
        state.previews.contains_key(&primary)
            && session(state, &primary).is_some_and(|s| s.telemetry.fps > 0.0)
    });
    primary
}

fn write_card_marker(fx: &NativeControllerFixture) {
    std::fs::create_dir_all(fx.card.join("sdmc")).expect("card sdmc");
    std::fs::write(fx.card.join("sdmc/marker"), b"primary").expect("marker");
}

fn create_secondary(fx: &NativeControllerFixture, primary: &str) -> String {
    // Secondary copied from the card runs concurrently in its own root.
    send(
        fx,
        Command::Create {
            kind: SessionKind::Secondary {
                parent: Some("dev".into()),
            },
            asset: Some("fixture".into()),
        },
    );
    wait(&fx.controller, "secondary", |state| {
        state.sessions.len() == 2 && state.selected != primary
    });
    selected(&fx.controller)
}

fn create_both(fx: &NativeControllerFixture) -> (String, String) {
    let primary = create_primary(fx);
    write_card_marker(fx);
    let secondary = create_secondary(fx, &primary);
    (primary, secondary)
}

fn gpu_capture(enabled: bool) -> DebugCommand {
    DebugCommand::GpuConfigure {
        enabled,
        stop_events: vec![],
        capture: Some(GpuCapture::Events),
        draw_range: None,
        max_draws: None,
        resources: None,
    }
}

fn secondary_target_of(controller: &DesktopController, secondary: &str) -> SessionTarget {
    let update = controller.latest.lock().expect("snapshot");
    let summary = session(&update, secondary).expect("secondary summary");
    SessionTarget {
        id: secondary.to_string(),
        created_unix_ms: summary.info.created_unix_ms,
        epoch: summary.telemetry.epoch,
    }
}

#[test]
#[ignore = "requires external native worker and homebrew fixture"]
fn primary_autoplays_streams_frames_and_owns_card_marker() {
    let fx = open_native_controller();
    let _primary = create_primary(&fx);
    write_card_marker(&fx);
    assert_eq!(
        std::fs::read(fx.card.join("sdmc/marker")).expect("card marker"),
        b"primary",
        "primary wrote its card marker"
    );
    drop(fx.controller);
    std::fs::remove_dir_all(&fx.root)
        .expect("controller releases workers, logs and locks on close");
}

#[test]
#[ignore = "requires external native worker and homebrew fixture"]
fn second_primary_on_same_card_is_refused() {
    let fx = open_native_controller();
    let _primary = create_primary(&fx);
    // A second primary on the same card is refused.
    send(
        &fx,
        Command::Create {
            kind: SessionKind::Primary { card: "dev".into() },
            asset: None,
        },
    );
    wait(&fx.controller, "duplicate refusal", |state| {
        state.error.contains("already has a primary")
    });
    assert!(
        fx.controller
            .latest
            .lock()
            .expect("snapshot")
            .error
            .contains("already has a primary"),
        "duplicate primary error names the existing primary"
    );
    drop(fx.controller);
    std::fs::remove_dir_all(&fx.root)
        .expect("controller releases workers, logs and locks on close");
}

#[test]
#[ignore = "requires external native worker and homebrew fixture"]
fn secondary_copies_card_diverges_and_runs_concurrently() {
    let fx = open_native_controller();
    let (primary, secondary) = create_both(&fx);
    let scratch = fx.root.join("scratch").join(&secondary);
    assert_eq!(
        std::fs::read(scratch.join("sdmc/marker")).expect("copied card"),
        b"primary",
        "secondary starts from the copied card"
    );
    std::fs::write(scratch.join("sdmc/marker"), b"secondary").expect("diverge");
    wait(&fx.controller, "both running", |state| {
        [&primary, &secondary].iter().all(|id| {
            session(state, id).is_some_and(|s| s.telemetry.playing && s.telemetry.frames > 0)
        })
    });
    drop(fx.controller);
    std::fs::remove_dir_all(&fx.root)
        .expect("controller releases workers, logs and locks on close");
}

#[test]
#[ignore = "requires external native worker and homebrew fixture"]
fn capture_budget_refuses_second_recording_while_sibling_runs() {
    let fx = open_native_controller();
    let (primary, secondary) = create_both(&fx);
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime
        .block_on(lotus_session::supervisor::debug(
            fx.controller.host(),
            &primary,
            &gpu_capture(true),
            lotus_session::telemetry::Actor::Host,
        ))
        .expect("first recording gets the host slot");
    send(
        &fx,
        Command::DebugAt {
            target: secondary_target_of(&fx.controller, &secondary),
            panel: Panel::Gpu,
            command: gpu_capture(true),
        },
    );
    wait(&fx.controller, "capture budget refusal", |update| {
        update.debug_result(Panel::Gpu).is_some_and(|request| matches!(
            &request.status, DebugStatus::Failed { kind: std::io::ErrorKind::ResourceBusy, message }
            if message.contains(&primary)
        ))
    });
    let frames = fx
        .controller
        .host()
        .session_registry()
        .summary(&secondary)
        .expect("secondary summary")
        .telemetry
        .frames;
    wait(
        &fx.controller,
        "sibling runs after capture refusal",
        |update| {
            session(update, &secondary).is_some_and(|session| session.telemetry.frames > frames)
        },
    );
    assert!(
        session(&fx.controller.latest.lock().expect("snapshot"), &primary)
            .is_some_and(|s| s.telemetry.playing),
        "primary keeps running after the refusal"
    );
    runtime
        .block_on(lotus_session::supervisor::debug(
            fx.controller.host(),
            &primary,
            &gpu_capture(false),
            lotus_session::telemetry::Actor::Host,
        ))
        .expect("release recording slot");
    drop(fx.controller);
    std::fs::remove_dir_all(&fx.root)
        .expect("controller releases workers, logs and locks on close");
}

#[test]
#[ignore = "requires external native worker and homebrew fixture"]
fn mcp_server_shares_sessions_and_drives_secondary() {
    let fx = open_native_controller();
    let (primary, secondary) = create_both(&fx);
    // MCP over the same supervisor sees both and drives the secondary.
    let server = fx.controller.mcp_server();
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    send(&fx, Command::Play(primary.clone()));
    runtime.block_on(async {
        let status = server.lotus_status().await;
        assert!(
            status.contains("\"frontend\":\"windowed\""),
            "status reports the windowed frontend"
        );
        assert!(
            status.contains(&primary) && status.contains(&secondary),
            "status lists both sessions"
        );
        let advanced = server
            .lotus_run_until(Parameters(AdvanceArgs {
                session: secondary.clone(),
                frames: 10,
            }))
            .await;
        assert_ne!(
            advanced.is_error,
            Some(true),
            "run_until secondary: {:?}",
            advanced.content
        );
        let focused = server
            .lotus_focus_session(Parameters(SessionArgs {
                session: primary.clone(),
            }))
            .await;
        assert_ne!(focused.is_error, Some(true), "focus primary succeeded");
    });
    wait(&fx.controller, "agent pause and focus", |state| {
        state.selected == primary
            && session(state, &secondary).is_some_and(|s| {
                !s.telemetry.playing
                    && s.telemetry.state == SessionState::Paused
                    && s.telemetry.last_operation == "run_until 10"
            })
    });
    assert_eq!(
        selected(&fx.controller),
        primary,
        "MCP focus selected the primary"
    );
    drop(fx.controller);
    std::fs::remove_dir_all(&fx.root)
        .expect("controller releases workers, logs and locks on close");
}

#[test]
#[ignore = "requires external native worker and homebrew fixture"]
fn aborting_secondary_leaves_primary_running_and_discards_guest_data() {
    let fx = open_native_controller();
    let (primary, secondary) = create_both(&fx);
    let scratch = fx.root.join("scratch").join(&secondary);
    // Step, then crash isolation: aborting the secondary leaves the primary running.
    send(&fx, Command::Step(secondary.clone()));
    send(&fx, Command::Abort(secondary.clone()));
    wait(&fx.controller, "secondary crash", |state| {
        session(state, &secondary).is_some_and(|s| s.telemetry.state == SessionState::Crashed)
            && session(state, &primary).is_some_and(|s| s.telemetry.playing)
    });
    send(&fx, Command::Stop(secondary.clone()));
    wait(&fx.controller, "secondary removed", |state| {
        session(state, &secondary).is_none()
    });
    assert!(
        !scratch.join("sdmc").exists(),
        "secondary guest data discarded"
    );
    assert!(
        scratch.join("worker.stderr.log").exists(),
        "abnormal end keeps logs"
    );
    drop(fx.controller);
    std::fs::remove_dir_all(&fx.root)
        .expect("controller releases workers, logs and locks on close");
}

#[test]
#[ignore = "requires external native worker and homebrew fixture"]
fn reset_and_stop_primary_persists_card() {
    let fx = open_native_controller();
    let primary = create_primary(&fx);
    write_card_marker(&fx);
    // Reset and stop the primary; its card persists.
    send(&fx, Command::Reset(primary.clone()));
    wait(&fx.controller, "reset", |state| {
        session(state, &primary).is_some_and(|s| !s.telemetry.playing && s.telemetry.frames == 0)
    });
    send(&fx, Command::Stop(primary.clone()));
    wait(&fx.controller, "primary stopped", |state| {
        state.sessions.is_empty()
    });
    assert_eq!(
        std::fs::read(fx.card.join("sdmc/marker")).expect("persisted"),
        b"primary",
        "card marker persists after stop"
    );
    drop(fx.controller);
    std::fs::remove_dir_all(&fx.root)
        .expect("controller releases workers, logs and locks on close");
}
