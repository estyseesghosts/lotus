//! What a client asks the host to provide, and how compatibility is decided.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use lotus_session::host_resolve::{self, Backend};
use lotus_session::supervisor::HostConfig;
use serde::{de, Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};

use super::process_liveness::pid_alive;
use super::state_document::{HostState, StateDocument};

/// Which worker backend a policy asks for. Taken from the launch
/// resolver (E3): the packaged backend the resolver selected, or
/// `Custom` when the worker is an explicit non-bundled path. Never
/// guessed from path components.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    Citnlo,
    Azahar,
    Custom,
}

impl BackendKind {
    /// Classify a resolved launch: bundled workers keep the resolver's
    /// backend; any other worker path is `Custom` (its exact path is
    /// still compared via `RequestPolicy::worker`).
    #[must_use]
    pub fn from_resolved(backend: Backend, worker: &Path) -> Self {
        if !host_resolve::is_bundled_worker(worker) {
            return Self::Custom;
        }
        match backend {
            Backend::CitnLo => Self::Citnlo,
            Backend::Azahar => Self::Azahar,
        }
    }
}

impl fmt::Display for BackendKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Citnlo => "citnlo",
            Self::Azahar => "azahar",
            Self::Custom => "custom",
        })
    }
}

/// SHA-256 of a policy's canonical JSON (sorted maps via `BTreeMap`,
/// normalized paths via `RequestPolicy::of`). The handshake compares
/// digests so no MCP byte moves before policies match (E3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PolicyDigest(pub [u8; 32]);

impl PolicyDigest {
    #[must_use]
    pub fn of(policy: &RequestPolicy) -> Self {
        let bytes = serde_json::to_vec(policy).expect("policy serializes");
        Self(Sha256::digest(bytes).into())
    }
}

impl fmt::Display for PolicyDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl FromStr for PolicyDigest {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let error = || format!("policy digest must be 64 hex digits, got {text:?}");
        if text.len() != 64 {
            return Err(error());
        }
        let mut bytes = [0u8; 32];
        for (index, pair) in text.as_bytes().chunks(2).enumerate() {
            let pair = std::str::from_utf8(pair).map_err(|_| error())?;
            bytes[index] = u8::from_str_radix(pair, 16).map_err(|_| error())?;
        }
        Ok(Self(bytes))
    }
}

impl Serialize for PolicyDigest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for PolicyDigest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(de::Error::custom)
    }
}

/// What a client asks the host to provide. Only the parts that decide authority are
/// compared; the host may approve more content at runtime without invalidating a bridge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestPolicy {
    pub backend: BackendKind,
    pub worker: PathBuf,
    pub allow_control: bool,
    pub assets: BTreeMap<String, PathBuf>,
    pub asset_directories: BTreeMap<String, PathBuf>,
    pub scenarios: BTreeMap<String, PathBuf>,
}

impl RequestPolicy {
    /// Build from a resolved host config and its backend classification.
    /// Paths are normalized so equal policies serialize identically.
    #[must_use]
    pub fn of(config: &HostConfig, backend: BackendKind) -> Self {
        Self {
            backend,
            worker: normalize(&config.worker),
            allow_control: config.allow_control,
            assets: normalize_map(&config.assets),
            asset_directories: normalize_map(&config.asset_directories),
            scenarios: normalize_map(&config.scenarios),
        }
    }

    /// SHA-256 of this policy's canonical JSON (see `PolicyDigest`).
    #[must_use]
    pub fn digest(&self) -> PolicyDigest {
        PolicyDigest::of(self)
    }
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
