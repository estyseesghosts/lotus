use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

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
#[expect(
    clippy::struct_excessive_bools,
    reason = "launch options are independent flags"
)]
pub struct HostConfig {
    /// Worker executable.
    pub worker: PathBuf,
    /// Data root for cards, settings and artifacts.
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
    /// Whether clients may control sessions.
    #[serde(default)]
    pub allow_control: bool,
    /// Most concurrent sessions.
    #[serde(default = "default_max_sessions")]
    pub max_sessions: usize,
    /// Validated worker settings applied before loading content.
    #[serde(default)]
    pub profile: BTreeMap<String, lotus_protocol::debug::SettingValue>,
    /// Approved worker executables by name.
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

/// `path.canonicalize()` with an error naming the host configuration key and path.
pub(crate) fn canonical(key: &str, path: &Path) -> io::Result<PathBuf> {
    path.canonicalize()
        .map_err(|error| labeled(key, path, &error))
}

pub(crate) fn labeled(key: &str, path: &Path, error: &io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{key}: {}: {error}", path.display()))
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

    /// Configured session limit.
    #[must_use]
    pub fn max_sessions(&self) -> usize {
        self.max_sessions
    }

    /// Whether clients may control sessions.
    #[must_use]
    pub fn allows_control(&self) -> bool {
        self.allow_control
    }

    /// Refuse with `PermissionDenied` unless control is allowed.
    pub fn require_control(&self) -> io::Result<()> {
        if self.allow_control {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "host has not enabled control for this client",
            ))
        }
    }
}

/// Parse a `--asset-dir handle=path` command-line override.
pub fn parse_asset_dir(argument: &str) -> Result<AssetDir, String> {
    match argument.split_once('=') {
        Some((handle, path)) if !handle.is_empty() && !path.is_empty() => Ok(AssetDir {
            handle: handle.to_string(),
            path: PathBuf::from(path),
        }),
        _ => Err(format!("--asset-dir expects handle=path, got {argument:?}")),
    }
}

/// One `--asset-dir handle=path` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetDir {
    /// Approved handle.
    pub handle: String,
    /// Directory it names.
    pub path: PathBuf,
}

impl HostConfig {
    /// Validate limits and canonicalize every configured path.
    pub(super) fn prepare(&mut self) -> io::Result<()> {
        if !(1..=MAX_SESSIONS_LIMIT).contains(&self.max_sessions) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("max_sessions must be in 1..={MAX_SESSIONS_LIMIT}"),
            ));
        }
        validate_profile(&self.profile)?;
        self.worker = canonical("worker", &self.worker)?;
        for (name, worker) in &mut self.workers {
            *worker = canonical(&format!("workers[\"{name}\"]"), worker)?;
        }
        for (handle, path) in &mut self.assets {
            *path = canonical(&format!("assets[\"{handle}\"]"), path)?;
        }
        for (handle, path) in &mut self.asset_directories {
            if handle.is_empty() || handle.contains(['/', '\\']) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "asset directory handles cannot be empty or contain separators",
                ));
            }
            // A directory may be configured before it exists (a build output folder). It
            // lists nothing until created and is canonicalized again on every use.
            *path = std::path::absolute(&*path).map_err(|error| {
                labeled(&format!("asset_directories[\"{handle}\"]"), path, &error)
            })?;
        }
        fs::create_dir_all(&self.storage_root)
            .map_err(|error| labeled("storage_root", &self.storage_root, &error))?;
        self.storage_root = canonical("storage_root", &self.storage_root)?;
        Ok(())
    }
}

/// Check `HostConfig.profile` against the settings registry (lotus#50): every key must be an
/// Azahar worker setting that is not excluded, settable globally, with a valid value. The
/// configured workers' branch is not known before they start, so a CITnLO-only key passes
/// here and the AZAHAR worker refuses it at `settings_set`.
pub fn validate_profile(
    profile: &BTreeMap<String, lotus_protocol::debug::SettingValue>,
) -> io::Result<()> {
    use lotus_settings::{Branch, Owner, Registry, Scope};
    let invalid = |message: String| {
        io::Error::new(io::ErrorKind::InvalidInput, format!("profile: {message}"))
    };
    for (key, value) in profile {
        let value = serde_json::to_value(value).map_err(io::Error::other)?;
        let registry = Registry::builtin();
        let checked = registry
            .validate(key, &value, Scope::Global, Some(Branch::Integration))
            .or_else(|_| registry.validate(key, &value, Scope::Global, Some(Branch::Experimental)))
            .map_err(|error| invalid(error.to_string()))?;
        if checked.owner != Owner::Azahar {
            return Err(invalid(format!(
                "{key} is a Lotus setting, not a worker setting"
            )));
        }
    }
    Ok(())
}
