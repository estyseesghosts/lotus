//! Debug lease commands: acquire and release the session's single
//! debug lease for one connection.

use std::io;

use lotus_protocol::debug::DebugCommand;

use super::super::actor_client;
use super::super::lock;
use super::super::session_handle::SessionHandle;
use super::super::Actor;
use super::execution::release_debug_lease;

pub(crate) fn run(
    handle: &SessionHandle,
    command: &DebugCommand,
    client: &str,
) -> io::Result<serde_json::Value> {
    if let DebugCommand::LeaseAcquire { owner } = command {
        if owner != client {
            return Err(io::Error::other("lease owner must match this connection"));
        }
        let mut lease = lock(&handle.lease, "SessionHandle.lease");
        if lease.as_ref().is_some_and(|owner| owner != client) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "debug lease held by another client",
            ));
        }
        *lease = Some(client.to_string());
        handle.telemetry().desktop_debug_lease_blocked = client != actor_client(Actor::Desktop);
        return Ok(serde_json::json!({"lease": client}));
    }
    if let DebugCommand::LeaseRelease { owner } = command {
        release_debug_lease(handle, owner, client)?;
        return Ok(serde_json::json!({"released": client}));
    }
    Err(io::Error::other("unrouted lease command"))
}
