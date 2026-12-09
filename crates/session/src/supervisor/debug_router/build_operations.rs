//! Build debug commands: run, inspect, cancel, compare and relaunch
//! builds. Builds run outside every session; only relaunch touches
//! the routed session.

use std::io;

use lotus_protocol::debug::DebugCommand;

use super::super::debug_dispatch::relaunch_build;
use super::super::lock;
use super::super::session_handle::SessionHandle;
use super::super::Supervisor;

const INFO_POISONED: &str = "SessionHandle.info mutex poisoned: a thread panicked while holding it";

pub(crate) async fn run(
    host: &Supervisor,
    handle: &SessionHandle,
    id: &str,
    command: &DebugCommand,
    client: &str,
    scope: &super::super::DebugScope<'_>,
) -> io::Result<serde_json::Value> {
    match command {
        DebugCommand::Build { profile } => {
            host.require_control()?;
            host.builds.start(profile)
        }
        DebugCommand::BuildStatus { job, log_from } => {
            let mut status = host.builds.status(*job, *log_from)?;
            status["active_asset"] = serde_json::json!(lock(&handle.info, INFO_POISONED).asset);
            Ok(status)
        }
        DebugCommand::BuildCancel { job } => {
            host.require_control()?;
            host.builds.cancel(*job)
        }
        DebugCommand::CompareBuilds { a, b } => {
            let (builds, a, b) = (host.builds.clone(), *a, *b);
            tokio::task::spawn_blocking(move || builds.compare(a, b))
                .await
                .map_err(io::Error::other)?
        }
        DebugCommand::RelaunchBuild { job } => {
            relaunch_build(host, id, handle, *job, client, scope).await
        }
        _ => Err(io::Error::other("unrouted build command")),
    }
}
