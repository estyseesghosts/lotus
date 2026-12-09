//! Host-presentation debug commands: audio focus, scaled captures,
//! and profile matrices. These own their lock lifetimes and are
//! routed before the shared precondition sequence (after the scoped
//! target check in `debug_route`).

use std::io;

use lotus_protocol::debug::DebugCommand;

use super::super::profile_comparison::matrix_route;
use super::super::profile_comparison::MatrixDeps;
use super::super::profile_comparison::MatrixRequest;
use super::super::AssetService;
use super::super::HostConfig;
use super::super::PresentationFocus;
use super::super::SessionRegistry;
use super::debug_route::DebugLifecycle;
use crate::build::Builds;

/// The owner services presentation commands read through.
pub(crate) struct HostPresentationDeps<'a> {
    pub(crate) focus: &'a PresentationFocus,
    pub(crate) sessions: &'a SessionRegistry,
    pub(crate) assets: &'a AssetService,
    pub(crate) config: &'a HostConfig,
    pub(crate) builds: &'a Builds,
    pub(crate) lifecycle: &'a dyn DebugLifecycle,
}

pub(crate) async fn run(
    deps: HostPresentationDeps<'_>,
    id: &str,
    command: &DebugCommand,
    client: &str,
) -> io::Result<serde_json::Value> {
    match command {
        DebugCommand::AudioFocus { enabled } => {
            deps.focus
                .focus_audio(id, *enabled, deps.sessions, deps.config)
                .await
        }
        DebugCommand::CaptureScaled { scale } => {
            let artifacts = deps
                .sessions
                .capture_scaled(deps.assets, id, *scale)
                .await?;
            Ok(serde_json::json!({"artifacts": artifacts, "scale": scale}))
        }
        DebugCommand::Matrix {
            profiles,
            frames,
            checkpoints,
            repeats,
        } => {
            matrix_route(
                MatrixDeps {
                    sessions: deps.sessions,
                    config: deps.config,
                    builds: deps.builds,
                    assets: deps.assets,
                },
                deps.lifecycle,
                MatrixRequest {
                    id,
                    profiles,
                    frames: *frames,
                    checkpoints,
                    repeats: *repeats,
                    client,
                },
            )
            .await
        }
        _ => Err(io::Error::other("unrouted host presentation command")),
    }
}
