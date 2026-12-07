//! Waiting for the shared host: bounded readiness waits and the one-time spawn
//! coordination between bridges that might both start the host.

use std::fs::{self, File, TryLockError};
use std::io;
use std::path::Path;
use std::process::Child;
use std::time::{Duration, Instant};

use lotus_session::root_lock::HostLock;

use super::request_policy::{check_compatible, Blocked, RequestPolicy};
use super::state_document::{live_state, HostState, StateDocument};
use super::STARTUP_TIMEOUT;

/// Grace for a root owner to publish `Starting` before it is reported as a non-desktop host.
const OWNER_GRACE: Duration = Duration::from_secs(2);

/// Ask a running host to show and focus its window. Written atomically; the host notices
/// the nonce change on its next poll.
pub fn request_activation(root: &Path) -> io::Result<()> {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos() as u64)
        ^ u64::from(std::process::id());
    let path = root.join("activate-request");
    let temporary = root.join(format!(".activate-request.{}.tmp", std::process::id()));
    fs::write(&temporary, format!("{nonce}\n"))?;
    fs::rename(&temporary, &path)
}

/// Whether an activation was requested since `seen`; updates `seen` to the current nonce.
pub fn take_activation(root: &Path, seen: &mut u64) -> bool {
    let Ok(text) = fs::read_to_string(root.join("activate-request")) else {
        return false;
    };
    let nonce = text.trim().parse::<u64>().unwrap_or(0);
    if nonce != 0 && nonce != *seen {
        *seen = nonce;
        let _ = fs::remove_file(root.join("activate-request"));
        return true;
    }
    false
}

/// Wait, bounded, for an already-owned host to become ready. Used by a second desktop
/// launch and by bridge races; it never spawns.
pub fn await_ready(root: &Path, requested: &RequestPolicy) -> io::Result<StateDocument> {
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    loop {
        if let Some(document) = live_state(root) {
            match check_compatible(&document, requested, root) {
                Ok(()) if document.state == HostState::Ready => return Ok(document),
                Ok(()) => {}
                Err(Blocked::Failed(error)) => {
                    return Err(io::Error::other(format!(
                        "the LOTUS desktop for {} failed to start: {error}",
                        root.display()
                    )))
                }
                Err(Blocked::Incompatible(error)) => {
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, error))
                }
                Err(Blocked::Quitting | Blocked::Starting) => {}
            }
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "the shared LOTUS desktop for {} did not become ready; see host-state.json and desktop-mcp.log in that directory",
                    root.display()
                ),
            ));
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

/// Actionable refusal for a root owned by a host that does not serve a shared desktop.
#[must_use]
pub fn root_busy(root: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::ResourceBusy,
        format!(
            "storage root {} is in use by another LOTUS host that is not serving a shared desktop (for example a headless lotus-mcp); quit it or pass a different data directory",
            root.display()
        ),
    )
}

/// Wait until a compatible host is ready, spawning a detached one through `spawn` when the
/// root is free. `spawn` returns the child so early failure is reported instead of waiting
/// out [`STARTUP_TIMEOUT`].
pub fn wait_or_spawn(
    root: &Path,
    requested: &RequestPolicy,
    mut spawn: impl FnMut() -> io::Result<Child>,
) -> io::Result<()> {
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    let mut started: Option<Child> = None;
    let mut owner_grace: Option<Instant> = None;
    // Hold the spawn coordination until the host is ready or this attempt fails; another
    // bridge must not start a second host in the gap between fork and its root lock.
    let mut coordination: Option<File> = None;
    loop {
        if let Some(document) = live_state(root) {
            match check_compatible(&document, requested, root) {
                Ok(()) if document.state == HostState::Ready => return Ok(()),
                Ok(()) => {}
                Err(Blocked::Failed(error)) => {
                    return Err(io::Error::other(format!(
                        "the LOTUS desktop for {} failed to start: {error}",
                        root.display()
                    )))
                }
                Err(Blocked::Incompatible(error)) => {
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, error))
                }
                Err(Blocked::Quitting | Blocked::Starting) => {}
            }
        } else if started.is_none() {
            if coordination.is_none() {
                coordination = coordination_lock(root)?;
            }
            if coordination.is_some() {
                started = try_spawn(root, &mut spawn, &mut owner_grace)?;
            }
        }
        if let Some(child) = &mut started {
            if let Some(status) = child.try_wait()? {
                // A raced host may have won the root; use it rather than the child's failure.
                if live_state(root).is_some_and(|document| {
                    check_compatible(&document, requested, root).is_ok()
                        && document.state == HostState::Ready
                }) {
                    return Ok(());
                }
                if !status.success() {
                    return Err(io::Error::other(format!(
                        "the shared LOTUS desktop exited during startup ({status}); see desktop-mcp.log in {}",
                        root.display()
                    )));
                }
            }
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "the shared LOTUS desktop for {} did not become ready; see host-state.json and desktop-mcp.log in that directory",
                    root.display()
                ),
            ));
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

/// Start one host, but only when the root is actually free. The root ownership probe is
/// released immediately: the spawned host must take it itself, and the guard only decides
/// whether an existing non-desktop owner makes waiting pointless.
fn try_spawn(
    root: &Path,
    spawn: &mut impl FnMut() -> io::Result<Child>,
    owner_grace: &mut Option<Instant>,
) -> io::Result<Option<Child>> {
    if live_state(root).is_some() {
        return Ok(None);
    }
    match HostLock::acquire(root) {
        Ok(ownership) => drop(ownership),
        Err(error) if error.kind() == io::ErrorKind::ResourceBusy => {
            let first_seen = *owner_grace.get_or_insert_with(Instant::now);
            if first_seen.elapsed() < OWNER_GRACE {
                return Ok(None);
            }
            return Err(io::Error::new(
                io::ErrorKind::ResourceBusy,
                format!(
                    "storage root {} is owned by another LOTUS host that is not serving a shared desktop; quit it or choose a different data directory",
                    root.display()
                ),
            ));
        }
        Err(error) => return Err(error),
    }
    spawn().map(Some)
}

/// Coordination between processes that might spawn the same host. It does not own storage;
/// the host takes [`HostLock`] after it starts.
fn coordination_lock(root: &Path) -> io::Result<Option<File>> {
    let path = root.join("desktop-mcp-start.lock");
    let file = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error),
    }
}
