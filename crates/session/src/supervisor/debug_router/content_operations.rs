//! Content debug commands: storage browse, CIA/content installation,
//! and system asset mounting.

use std::io;

use crate::SessionState;

use lotus_protocol::debug::DebugCommand;

use super::super::pause_if_running;
use super::super::profile_comparison::browse_route;
use super::super::session_handle::SessionHandle;
use super::super::Supervisor;
use super::execution::check_lease;

pub(crate) async fn run(
    host: &Supervisor,
    handle: &SessionHandle,
    native: &mut crate::native_session::NativeSession,
    command: &DebugCommand,
    client: &str,
    id: &str,
) -> io::Result<serde_json::Value> {
    if let DebugCommand::StorageBrowse {
        area,
        path,
        offset,
        limit,
    } = command
    {
        return browse_route(host, handle, *area, path, *offset, *limit, native);
    }
    if let DebugCommand::InstallCia { asset } | DebugCommand::ContentTransform { asset, .. } =
        command
    {
        check_lease(handle, client)?;
        handle.set_playing(false);
        pause_if_running(native).await?;
        let kind = if matches!(command, DebugCommand::InstallCia { .. }) {
            lotus_protocol::debug::AssetKind::Cia
        } else {
            lotus_protocol::debug::AssetKind::Rom
        };
        crate::assets::mount(&handle.root, &host.resolve_asset(asset)?, kind)?;
        let mut result = native.debug(command).await?;
        host.import_debug_artifacts(id, &handle.root, &mut result)?;
        return Ok(result);
    }
    if let DebugCommand::AssetMount { asset, kind } = command {
        check_lease(handle, client)?;
        if !matches!(
            kind,
            lotus_protocol::debug::AssetKind::MicWav
                | lotus_protocol::debug::AssetKind::CameraBmp
                | lotus_protocol::debug::AssetKind::Nfc
        ) && native.state() != SessionState::Idle
        {
            return Err(io::Error::other(
                "system assets must be mounted before loading content",
            ));
        }
        handle.set_playing(false);
        pause_if_running(native).await?;
        crate::assets::mount(&handle.root, &host.resolve_asset(asset)?, *kind)?;
        return native.debug(command).await;
    }
    Err(io::Error::other("unrouted content command"))
}
