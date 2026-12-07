//! Portable lifecycle for the one shared desktop host per storage root (phase 4.4/4.5).
//!
//! The host owns a supervisor, a window and one MCP transport. Ordinary desktop launches
//! start it or ask it to activate; a stdio MCP bridge attaches to it. Endpoint discovery is
//! separate from compatibility: the endpoint names the canonical root and the local user,
//! while a versioned state document records what the host actually serves.
//!
//! The state document is not a PID file. It carries the process identity, the lifecycle
//! state and the request policy, so a waiting bridge can tell `starting` from `failed`,
//! report the cause, and stop when the host is quitting. A recorded process that is gone is
//! treated as absent, which lets the next launch reclaim the root.
//!
//! Platform transports live in [`crate::local_mcp`] (Windows named pipe) and
//! [`crate::local_socket`] (Linux Unix-domain socket); both are re-exported here so the
//! desktop has one endpoint type.

use std::collections::BTreeMap;
use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant};

use lotus_session::root_lock::HostLock;
use lotus_session::supervisor::HostConfig;
use serde::{Deserialize, Serialize};

#[cfg(windows)]
pub use crate::local_mcp::Endpoint;
#[cfg(unix)]
pub use crate::local_socket::Endpoint;

/// Version of the lifecycle document. Old documents are ignored, not interpreted.
pub const STATE_VERSION: u32 = 2;
/// Version of the transport naming scheme and compatibility rules.
pub const HANDSHAKE_VERSION: u32 = 1;
/// Longest wait for a genuinely starting host.
pub const STARTUP_TIMEOUT: Duration = Duration::from_secs(20);
/// Grace for a root owner to publish `Starting` before it is reported as a non-desktop host.
const OWNER_GRACE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostState {
    Starting,
    Ready,
    Failed,
    Quitting,
}

/// What a client asks the host to provide. Only the parts that decide authority are
/// compared; the host may approve more content at runtime without invalidating a bridge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestPolicy {
    /// `citnlo`, `azahar` or `custom`, from the worker directory.
    pub backend: String,
    pub worker: PathBuf,
    pub allow_control: bool,
    pub assets: BTreeMap<String, PathBuf>,
    pub asset_directories: BTreeMap<String, PathBuf>,
    pub scenarios: BTreeMap<String, PathBuf>,
}

impl RequestPolicy {
    #[must_use]
    pub fn of(config: &HostConfig) -> Self {
        Self {
            backend: backend_of(&config.worker),
            worker: normalize(&config.worker),
            allow_control: config.allow_control,
            assets: normalize_map(&config.assets),
            asset_directories: normalize_map(&config.asset_directories),
            scenarios: normalize_map(&config.scenarios),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateDocument {
    pub version: u32,
    /// Instance generation: a restarted host has a different PID, so a stale
    /// document from a previous instance is never mistaken for the current one.
    pub pid: u32,
    pub state: HostState,
    #[serde(default)]
    pub error: Option<String>,
    pub storage_root: PathBuf,
    pub policy: RequestPolicy,
}

pub fn state_path(root: &Path) -> PathBuf {
    root.join("host-state.json")
}

/// Write lifecycle state atomically. Only the host process writes it.
pub fn write_state(
    root: &Path,
    policy: &RequestPolicy,
    state: HostState,
    error: Option<String>,
) -> io::Result<()> {
    let document = StateDocument {
        version: STATE_VERSION,
        pid: std::process::id(),
        state,
        error,
        storage_root: root.to_path_buf(),
        policy: policy.clone(),
    };
    let bytes = serde_json::to_vec_pretty(&document).map_err(io::Error::other)?;
    let path = state_path(root);
    let temporary = root.join(format!(".host-state.{}.tmp", std::process::id()));
    fs::write(&temporary, bytes)?;
    fs::rename(&temporary, &path)
}

pub fn read_state(root: &Path) -> Option<StateDocument> {
    let text = fs::read_to_string(state_path(root)).ok()?;
    let document: StateDocument = serde_json::from_str(&text).ok()?;
    (document.version == STATE_VERSION).then_some(document)
}

/// A state document whose recorded process is still alive.
#[must_use]
pub fn live_state(root: &Path) -> Option<StateDocument> {
    read_state(root).filter(|document| pid_alive(document.pid))
}

/// Remove the state file. A missing file is success; other failures are
/// returned so the shutdown sequence can record them (E2).
pub fn clear_state(root: &Path) -> io::Result<()> {
    match fs::remove_file(state_path(root)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Backend a worker path belongs to, for the compatibility handshake.
#[must_use]
pub fn backend_of(worker: &Path) -> String {
    for part in worker.components() {
        if let std::path::Component::Normal(part) = part {
            let part = part.to_string_lossy().to_ascii_lowercase();
            if part == "citnlo" || part == "azahar" {
                return part;
            }
        }
    }
    "custom".to_string()
}

fn normalize(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    fs::canonicalize(&absolute).unwrap_or(absolute)
}

fn normalize_map(paths: &BTreeMap<String, PathBuf>) -> BTreeMap<String, PathBuf> {
    paths
        .iter()
        .map(|(name, path)| (name.clone(), normalize(path)))
        .collect()
}

/// Whether a recorded host process is still alive.
#[must_use]
pub fn pid_alive(pid: u32) -> bool {
    pid_alive_impl(pid)
}

#[cfg(unix)]
fn pid_alive_impl(pid: u32) -> bool {
    // Signal 0 probes existence and permission only. `kill(-1, 0)` would probe every
    // process, so reject values that cannot be a real pid before narrowing.
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    // A zombie still answers signal 0 until its parent reaps it, but it cannot serve
    // requests; a killed host must not keep looking live to a waiting launch.
    if zombie_impl(pid) {
        return false;
    }
    // SAFETY: kill(pid, 0) has no side effects.
    let result = unsafe { libc::kill(pid as libc::pid_t, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(windows)]
fn pid_alive_impl(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: the process handle is closed before return.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut code = 0;
        let ok = GetExitCodeProcess(process, &mut code).is_ok();
        drop(CloseHandle(process));
        ok && code == STILL_ACTIVE.0 as u32
    }
}

#[cfg(not(any(unix, windows)))]
fn pid_alive_impl(_pid: u32) -> bool {
    false
}

/// Whether `pid` is a zombie waiting to be reaped.
#[cfg(target_os = "linux")]
fn zombie_impl(pid: u32) -> bool {
    // `state` follows the parenthesized command name; the name may itself contain ')'.
    let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    stat.rsplit_once(')')
        .and_then(|(_, rest)| rest.trim_start().chars().next())
        == Some('Z')
}

#[cfg(all(unix, not(target_os = "linux")))]
fn zombie_impl(_pid: u32) -> bool {
    false
}

/// Why a client may not attach to the current host.
#[derive(Debug)]
pub enum Blocked {
    /// The host is still starting; retry after a wait.
    Starting,
    /// The host reported a startup or runtime failure; report its cause immediately.
    Failed(String),
    /// The request differs from what the host serves; report it immediately.
    Incompatible(String),
    Quitting,
}

/// Validate a live host document against this client's normalized request.
pub fn check_compatible(
    document: &StateDocument,
    requested: &RequestPolicy,
    root: &Path,
) -> Result<(), Blocked> {
    match document.state {
        HostState::Starting => return Err(Blocked::Starting),
        HostState::Quitting => return Err(Blocked::Quitting),
        HostState::Failed => {
            return Err(Blocked::Failed(
                document
                    .error
                    .clone()
                    .unwrap_or_else(|| "host start failed".into()),
            ))
        }
        HostState::Ready => {}
    }
    if !pid_alive(document.pid) {
        return Err(Blocked::Starting);
    }
    if document.storage_root != root {
        return Err(Blocked::Incompatible(format!(
            "host serves {} but this client asked for {}",
            document.storage_root.display(),
            root.display()
        )));
    }
    let served = &document.policy;
    if served.backend != requested.backend {
        return Err(Blocked::Incompatible(format!(
            "host worker backend is {}, this client selected {}; start the host with the same backend",
            served.backend, requested.backend
        )));
    }
    if served.worker != requested.worker {
        return Err(Blocked::Incompatible(format!(
            "host runs {} but this client resolved {}; start the host with the same worker",
            served.worker.display(),
            requested.worker.display()
        )));
    }
    if served.allow_control != requested.allow_control {
        return Err(Blocked::Incompatible(format!(
            "host has allow_control={}, this client has allow_control={}; both must use the same host configuration",
            served.allow_control, requested.allow_control
        )));
    }
    require_same("assets", &served.assets, &requested.assets)?;
    require_same(
        "asset directories",
        &served.asset_directories,
        &requested.asset_directories,
    )?;
    require_same("scenarios", &served.scenarios, &requested.scenarios)?;
    Ok(())
}

fn require_same(
    name: &str,
    served: &BTreeMap<String, PathBuf>,
    requested: &BTreeMap<String, PathBuf>,
) -> Result<(), Blocked> {
    if let Some(handle) = served
        .keys()
        .find(|handle| !requested.contains_key(*handle))
    {
        return Err(Blocked::Incompatible(format!(
            "host approved {name} handle {handle}, which this client did not request; both must use the same host configuration"
        )));
    }
    if let Some(handle) = requested
        .keys()
        .find(|handle| !served.contains_key(*handle))
    {
        return Err(Blocked::Incompatible(format!(
            "this client requested {name} handle {handle}, which the host does not serve; both must use the same host configuration"
        )));
    }
    Ok(())
}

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

/// Effective user ID of this process (Unix). Used to scope the socket name
/// and directory, and to check peer credentials.
#[cfg(unix)]
#[must_use]
pub fn effective_uid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lotus_session::supervisor::HostConfig;

    fn config(root: &Path) -> HostConfig {
        HostConfig::new("/packages/runtimes/citnlo/ctr-worker", root)
    }

    #[test]
    fn state_round_trips_and_a_dead_owner_is_not_live() {
        let root = std::env::temp_dir().join(format!("lotus-state-{}", std::process::id()));
        fs::create_dir_all(&root).expect("root");
        let policy = RequestPolicy::of(&config(&root));
        write_state(&root, &policy, HostState::Starting, None).expect("write");
        let document = read_state(&root).expect("read");
        assert_eq!(document.state, HostState::Starting);
        assert_eq!(document.policy, policy);
        assert!(live_state(&root).is_some());
        let mut dead = document;
        dead.pid = u32::MAX;
        let bytes = serde_json::to_vec(&dead).expect("serialize");
        fs::write(state_path(&root), bytes).expect("write dead");
        assert!(live_state(&root).is_none());
        clear_state(&root).expect("clear");
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_zombie_host_is_not_live() {
        let mut child = std::process::Command::new("true").spawn().expect("spawn");
        let pid = child.id();
        // `true` exits immediately; without a wait it remains a zombie in /proc.
        for _ in 0..100 {
            if !pid_alive(pid) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!pid_alive(pid), "a zombie must not look like a live host");
        let _ = child.wait();
    }

    #[test]
    fn narrower_requests_are_reported_with_the_differing_setting() {
        let root = std::env::temp_dir().join(format!("lotus-compat-{}", std::process::id()));
        fs::create_dir_all(&root).expect("root");
        let mut served = RequestPolicy::of(&config(&root));
        let mut requested = served.clone();
        requested.allow_control = true;
        assert!(matches!(
            check_compatible(
                &StateDocument {
                    version: STATE_VERSION,
                    pid: std::process::id(),
                    state: HostState::Ready,
                    error: None,
                    storage_root: root.clone(),
                    policy: served.clone(),
                },
                &requested,
                &root
            ),
            Err(Blocked::Incompatible(message)) if message.contains("allow_control")
        ));
        // A host may approve more content than a client asked for; the client must not be
        // granted it silently.
        served.allow_control = requested.allow_control;
        served
            .assets
            .insert("added".into(), root.join("added.3dsx"));
        assert!(matches!(
            check_compatible(
                &StateDocument {
                    version: STATE_VERSION,
                    pid: std::process::id(),
                    state: HostState::Ready,
                    error: None,
                    storage_root: root.clone(),
                    policy: served,
                },
                &requested,
                &root
            ),
            Err(Blocked::Incompatible(message)) if message.contains("added")
        ));
        let _ = fs::remove_dir_all(root);
    }
}
