//! The versioned lifecycle document (E4 module tree): what the host publishes,
//! atomically, for bridges and later launches to compare against.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::OnceLock;

use serde::{de, Deserialize, Deserializer, Serialize, Serializer};

use super::process_liveness::pid_alive;
use super::request_policy::{PolicyDigest, RequestPolicy};
use super::STATE_VERSION;

/// One host process's identity, generated once and carried in the state
/// document and the transport handshake (E3). Unlike the PID it is never
/// reused, so a restarted host cannot be confused with its predecessor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InstanceId(pub u128);

impl InstanceId {
    /// A fresh identity from the process-unique session generator.
    #[must_use]
    pub fn generate() -> Self {
        Self(u128::from_be_bytes(
            lotus_protocol::envelope::SessionUuid::generate().0,
        ))
    }
}

impl fmt::Display for InstanceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:032x}", self.0)
    }
}

impl FromStr for InstanceId {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text.len() != 32 {
            return Err(format!("instance id must be 32 hex digits, got {text:?}"));
        }
        u128::from_str_radix(text, 16)
            .map(Self)
            .map_err(|_| format!("instance id must be 32 hex digits, got {text:?}"))
    }
}

impl Serialize for InstanceId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for InstanceId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(de::Error::custom)
    }
}

/// This process's instance identity, generated on first use.
#[must_use]
pub fn current_instance() -> InstanceId {
    static INSTANCE: OnceLock<InstanceId> = OnceLock::new();
    *INSTANCE.get_or_init(InstanceId::generate)
}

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
    /// Which host instance published this document (E3). The PID below is
    /// only a liveness hint; PIDs are reused, instance ids are not.
    pub instance: InstanceId,
    pub pid: u32,
    pub state: HostState,
    #[serde(default)]
    pub error: Option<String>,
    pub storage_root: PathBuf,
    pub policy: RequestPolicy,
    /// Digest of `policy`, repeated for handshake comparison (E3).
    pub policy_digest: PolicyDigest,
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
        instance: current_instance(),
        pid: std::process::id(),
        state,
        error,
        storage_root: root.to_path_buf(),
        policy_digest: policy.digest(),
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
