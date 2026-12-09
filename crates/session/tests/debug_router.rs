//! Routing precondition order: resolution, then the closed/inactive check,
//! then the feature and state checks.

use lotus_protocol::debug::DebugCommand;
use lotus_session::error::{category, FailureCategory};
use lotus_session::supervisor::{debug_at, HostConfig, SessionKind, Supervisor};
use lotus_session::telemetry::Actor;

fn host_root(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "lotus-debug-router-{name}-{}",
        lotus_protocol::envelope::SessionUuid::generate()
    ))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stopped_session_fails_resolution_before_feature_check() {
    let root = host_root("stopped");
    let mut config = HostConfig::new(env!("CARGO_BIN_EXE_lotus-mock-native"), root.join("store"));
    config.allow_control = true;
    let host = Supervisor::new(config).expect("host");
    let info = host
        .create(SessionKind::Secondary { parent: None }, None, Actor::Host)
        .await
        .expect("create");
    let summary = host.session_registry().summary(&info.id).expect("summary");
    let expected = (summary.info.created_unix_ms, summary.telemetry.epoch);
    host.stop(&info.id, Actor::Host).await.expect("stop");
    let error = debug_at(
        &host,
        &info.id,
        expected.0,
        expected.1,
        &DebugCommand::CitraceStart,
        Actor::Host,
    )
    .await
    .expect_err("stopped session cannot be debugged");
    assert_eq!(
        category(&error),
        Some(FailureCategory::MissingSession),
        "handle resolution precedes precondition checks: {error}"
    );
    drop(std::fs::remove_dir_all(root));
}

/// H7: the closed/inactive check is second, before the required-feature
/// check. The worker is killed without unregistering its handle, so the
/// session resolves but is no longer active; `EventsConfigure` both mutates
/// and requires a feature the mock worker does not advertise.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn inactive_session_refuses_before_the_feature_check() {
    let root = host_root("inactive");
    let mut config = HostConfig::new(env!("CARGO_BIN_EXE_lotus-mock-native"), root.join("store"));
    config.allow_control = true;
    let host = Supervisor::new(config).expect("host");
    let info = host
        .create(SessionKind::Secondary { parent: None }, None, Actor::Host)
        .await
        .expect("create");
    let summary = host.session_registry().summary(&info.id).expect("summary");
    let expected = (summary.info.created_unix_ms, summary.telemetry.epoch);
    host.abort(&info.id, Actor::Host).await.expect("abort");
    let command = DebugCommand::EventsConfigure {
        notify: None,
        history: None,
    };
    let error = debug_at(
        &host,
        &info.id,
        expected.0,
        expected.1,
        &command,
        Actor::Host,
    )
    .await
    .expect_err("inactive session cannot be debugged");
    assert_eq!(
        error.kind(),
        std::io::ErrorKind::NotConnected,
        "the closed/inactive check precedes the required-feature check: {error}"
    );
    assert_eq!(
        error.to_string(),
        "debug session is stopping",
        "the closed/inactive check names its refusal"
    );
    host.stop(&info.id, Actor::Host)
        .await
        .expect("stop the crashed session");
    drop(std::fs::remove_dir_all(root));
}
