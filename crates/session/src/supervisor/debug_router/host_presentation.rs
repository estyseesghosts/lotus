//! Host-presentation debug commands: audio focus, scaled captures,
//! and profile matrices. These own their lock lifetimes and are
//! routed before the shared precondition sequence (after the scoped
//! target check in `debug_route`).

use std::io;

use lotus_protocol::debug::DebugCommand;

use super::super::profile_comparison::matrix_route;
use super::super::session_handle::SessionHandle;
use super::super::Supervisor;

pub(crate) async fn run(
    host: &Supervisor,
    _handle: &SessionHandle,
    id: &str,
    command: &DebugCommand,
    client: &str,
) -> io::Result<serde_json::Value> {
    match command {
        DebugCommand::AudioFocus { enabled } => host.focus_audio(id, *enabled).await,
        DebugCommand::CaptureScaled { scale } => {
            let artifacts = host
                .session_registry()
                .capture_scaled(host.asset_service(), id, *scale)
                .await?;
            Ok(serde_json::json!({"artifacts": artifacts, "scale": scale}))
        }
        DebugCommand::Matrix {
            profiles,
            frames,
            checkpoints,
            repeats,
        } => matrix_route(host, id, profiles, *frames, checkpoints, *repeats, client).await,
        _ => Err(io::Error::other("unrouted host presentation command")),
    }
}
