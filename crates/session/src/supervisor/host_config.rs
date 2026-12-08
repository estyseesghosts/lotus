use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::ArtifactQuota;
use super::BuildProfile;
use super::SourceRoot;

/// Sessions per host unless the configuration raises it; four is the tested load.
pub const DEFAULT_MAX_SESSIONS: usize = 4;
/// Upper bound accepted for `max_sessions`.
pub const MAX_SESSIONS_LIMIT: usize = 16;

/// Host configuration, never accepted as a tool-call argument.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostConfig {
    pub worker: PathBuf,
    pub storage_root: PathBuf,
    /// Approved content, by handle.
    #[serde(default)]
    pub assets: BTreeMap<String, PathBuf>,
    /// Approved scenario documents, by handle, for MCP validation and evidence export.
    #[serde(default)]
    pub scenarios: BTreeMap<String, PathBuf>,
    /// Approved directories: every `.3dsx` directly inside is `<handle>/<file>`.
    #[serde(default)]
    pub asset_directories: BTreeMap<String, PathBuf>,
    /// Local directories `source_excerpt` may read, keyed by handle (lotus#77).
    #[serde(default)]
    pub source_roots: BTreeMap<String, SourceRoot>,
    /// Trusted local builds, by name (lotus#79). Never settable by a client.
    #[serde(default)]
    pub build_profiles: BTreeMap<String, BuildProfile>,
    #[serde(default)]
    pub allow_control: bool,
    #[serde(default = "default_max_sessions")]
    pub max_sessions: usize,
    /// Validated worker settings applied before loading content.
    #[serde(default)]
    pub profile: BTreeMap<String, lotus_protocol::debug::SettingValue>,
    #[serde(default)]
    pub workers: BTreeMap<String, PathBuf>,
    /// New sessions whose `profile` names no `graphics_api` use Vulkan, falling back to
    /// software (reason in telemetry) when the worker refuses Vulkan setup. Default true for
    /// every frontend; `false` keeps the worker default (software). Pin a renderer with
    /// `profile.graphics_api` (0 software, 2 Vulkan) for reference or determinism runs.
    #[serde(default = "default_prefer_vulkan")]
    pub prefer_vulkan: bool,
    /// Artifact count/byte quota, per-session floor and lease ([`crate::artifacts`]).
    #[serde(default)]
    pub artifacts: ArtifactQuota,
    /// Seed each new worker root's `shaders/` from the last clean stop of the same worker
    /// binary ([`crate::shader_seed`]). Off by default until measured; off for cold-start or
    /// cache-sensitive benchmarks.
    #[serde(default)]
    pub shader_seed: bool,
    /// Interactive or batch workload, expensive-tool budgets and memory admission
    /// ([`crate::policy`]).
    #[serde(default)]
    pub policy: crate::policy::Policy,
}

fn default_prefer_vulkan() -> bool {
    true
}

fn default_max_sessions() -> usize {
    DEFAULT_MAX_SESSIONS
}

impl HostConfig {
    /// Configuration with no assets, control denied and the default session limit.
    pub fn new(worker: impl Into<PathBuf>, storage_root: impl Into<PathBuf>) -> Self {
        Self {
            worker: worker.into(),
            storage_root: storage_root.into(),
            assets: BTreeMap::new(),
            scenarios: BTreeMap::new(),
            asset_directories: BTreeMap::new(),
            source_roots: BTreeMap::new(),
            build_profiles: BTreeMap::new(),
            allow_control: false,
            max_sessions: DEFAULT_MAX_SESSIONS,
            profile: BTreeMap::new(),
            workers: BTreeMap::new(),
            prefer_vulkan: true,
            artifacts: ArtifactQuota::default(),
            shader_seed: false,
            policy: crate::policy::Policy::default(),
        }
    }
}

/// Parse a `--asset-dir handle=path` command-line override.
pub fn parse_asset_dir(argument: &str) -> Result<(String, PathBuf), String> {
    match argument.split_once('=') {
        Some((handle, path)) if !handle.is_empty() && !path.is_empty() => {
            Ok((handle.to_string(), PathBuf::from(path)))
        }
        _ => Err(format!("--asset-dir expects handle=path, got {argument:?}")),
    }
}
