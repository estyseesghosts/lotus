//! The versioned lifecycle document (E4 module tree): what the host publishes,
//! atomically, for bridges and later launches to compare against.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::process_liveness::pid_alive;
use super::request_policy::RequestPolicy;
use super::STATE_VERSION;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostState {
    Starting,
    Ready,
    Failed,
    Quitting,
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
