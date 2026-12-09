//! Investigation records: saved debugger definitions and their
//! restore checks over live sessions.

use std::io;
use std::sync::Arc;

use crate::investigation::{
    Investigation, InvestigationDetails, InvestigationView, SessionReference,
};
use crate::telemetry::Actor;

use super::actor_client;
use super::check_debug_target;
use super::debug_router::execution::check_lease;
use super::SessionState;
use super::Supervisor;

/// Every stored investigation.
pub fn investigations(host: &Supervisor) -> io::Result<Vec<Investigation>> {
    host.investigations.list()
}

/// One investigation with the live states of its references.
pub fn investigation(host: &Supervisor, id: &str) -> io::Result<InvestigationView> {
    let record = host.investigations.get(id)?;
    Ok(InvestigationView::new(host, record))
}

/// Create an investigation from client metadata.
pub fn create_investigation(
    host: &Supervisor,
    details: InvestigationDetails,
) -> io::Result<Investigation> {
    host.config.require_control()?;
    host.investigations.create(details)
}

/// Replace an investigation's metadata at an expected revision.
pub fn update_investigation(
    host: &Supervisor,
    id: &str,
    expected_revision: u64,
    details: InvestigationDetails,
) -> io::Result<Investigation> {
    host.config.require_control()?;
    host.investigations.update(id, expected_revision, details)
}

/// Restore one definition after checking the saved revision, live target,
/// debugger lease and verified executable. The guest must already be paused.
pub async fn restore_investigation_breakpoint(
    host: &Arc<Supervisor>,
    id: String,
    expected_revision: u64,
    index: usize,
    target: &SessionReference,
    actor: Actor,
) -> io::Result<serde_json::Value> {
    host.config.require_control()?;
    let host_clone = Arc::clone(host);
    let record = tokio::task::spawn_blocking(move || host_clone.investigations.get(&id))
        .await
        .map_err(io::Error::other)??;
    record.check_revision(expected_revision)?;
    let breakpoint = record.details.breakpoints.get(index).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "unknown investigation breakpoint index",
        )
    })?;
    let handle = host.session_registry.handle(&target.session)?;
    let mut native = handle.native.lock().await;
    check_debug_target(
        Some((target.created_unix_ms, target.epoch)),
        handle.info().created_unix_ms,
        native.epoch(),
    )?;
    if host.session_registry.is_closing() || handle.is_closed() {
        return Err(io::Error::new(
            io::ErrorKind::NotConnected,
            "debug session is stopping",
        ));
    }
    check_lease(&handle, actor_client(actor))?;
    if native.state() != SessionState::Paused || handle.is_playing() {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "pause the guest before restoring an investigation breakpoint",
        ));
    }
    let mut restored = crate::source_debug::restore(
        &handle.symbols,
        &handle.source_breakpoints,
        &mut native,
        breakpoint,
    )
    .await?;
    restored["investigation"] = record.id.into();
    restored["investigation_revision"] = record.revision.into();
    handle.record(actor, "restore_investigation_breakpoint");
    Ok(restored)
}

/// Check a debugger target against the latest published worker state without
/// waiting for its IPC lock. Scoped dispatch also checks the live epoch.
pub fn debug_target_current(host: &Supervisor, id: &str, expected: (u64, u64)) -> bool {
    !host.session_registry.is_closing()
        && host.session_registry.handle(id).is_ok_and(|handle| {
            !handle.is_closed() && handle.info().created_unix_ms == expected.0 && {
                let telemetry = handle.telemetry();
                telemetry.state.is_active() && telemetry.epoch == expected.1
            }
        })
}

/// Read the live or failed worker's identity without issuing a guest command.
/// A busy worker or changed epoch leaves the identity unavailable.
pub fn investigation_target_identity(
    host: &Supervisor,
    target: &SessionReference,
) -> Option<serde_json::Value> {
    let handle = host.session_registry.handle(&target.session).ok()?;
    let native = handle.native.try_lock().ok()?;
    if handle.info().created_unix_ms != target.created_unix_ms || native.epoch() != target.epoch {
        return None;
    }
    let metadata = crate::native_session::metadata(&native);
    let settings = crate::native_session::settings_values(&native);
    let source = metadata["identity"]["source"]
        .as_str()
        .filter(|source| source.len() == 40 && source.bytes().all(|byte| byte.is_ascii_hexdigit()));
    Some(serde_json::json!({
        "worker_sha256": metadata["identity"]["worker_sha256"],
        "worker_source": source,
        "profile_sha256": (!crate::native_session::profile_hash(&native).is_empty()).then(|| crate::native_session::profile_hash(&native)),
        "content_sha256": native.content_identity()["sha256"],
        "options": {
            "is_new_3ds": settings.get("is_new_3ds").and_then(serde_json::Value::as_bool),
            "use_cpu_jit": settings.get("use_cpu_jit").and_then(serde_json::Value::as_bool),
            "graphics_api": settings.get("graphics_api").and_then(serde_json::Value::as_u64),
        },
    }))
}
