//! What a client asks the host to provide, and how compatibility is decided.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use lotus_session::supervisor::HostConfig;
use serde::{Deserialize, Serialize};

use super::process_liveness::pid_alive;
use super::state_document::{HostState, StateDocument};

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
