//! Routing precondition order: a stopped session's handle is gone, so
//! resolution fails before any feature or state check can run.

use lotus_protocol::debug::DebugCommand;
use lotus_session::error::{category, FailureCategory};
use lotus_session::supervisor::{HostConfig, SessionKind, Supervisor};
use lotus_session::telemetry::Actor;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stopped_session_fails_resolution_before_feature_check() {
    let root = std::env::temp_dir().join(format!(
        "lotus-debug-router-{}",
        lotus_protocol::envelope::SessionUuid::generate()
    ));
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
    let error = host
        .debug_at(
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
