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

use super::state_document::{HostState, StateDocument};
use crate::platform::process_identity::pid_alive;

/// Which worker backend a policy asks for. Taken from the launch
/// resolver (E3): the packaged backend the resolver selected, or
/// `Custom` when the worker is an explicit non-bundled path. Never
/// guessed from path components.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    /// The bundled CITnLO worker.
    Citnlo,
    /// The bundled AZAHAR worker.
    Azahar,
    /// An explicit non-bundled worker path.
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
    /// Digest of the policy's canonical JSON.
    ///
    /// # Panics
    ///
    /// If `RequestPolicy` fails to serialize; it is a plain serde struct.
    pub fn of(policy: &RequestPolicy) -> Self {
        let bytes = serde_json::to_vec(policy).expect("RequestPolicy is a plain serde struct");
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
    /// Backend the host must run.
    pub backend: BackendKind,
    /// Worker executable.
    pub worker: PathBuf,
    /// Whether clients may control sessions.
    pub allow_control: bool,
    /// Approved content by handle.
    pub assets: BTreeMap<String, PathBuf>,
    /// Approved directories by handle.
    pub asset_directories: BTreeMap<String, PathBuf>,
    /// Approved scenarios by handle.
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
    /// The host is shutting down; retry after it exits.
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

#[cfg(test)]
mod tests {
    use super::super::state_document::InstanceId;
    use super::*;
    use lotus_session::host_resolve::Backend;

    fn policy() -> RequestPolicy {
        RequestPolicy {
            backend: BackendKind::Azahar,
            worker: PathBuf::from("/pkg/runtimes/azahar/ctr-worker"),
            allow_control: true,
            assets: BTreeMap::from([("game".into(), PathBuf::from("/roms/game.3dsx"))]),
            asset_directories: BTreeMap::new(),
            scenarios: BTreeMap::new(),
        }
    }

    fn document(policy: RequestPolicy, state: HostState) -> StateDocument {
        StateDocument {
            version: super::super::STATE_VERSION,
            instance: InstanceId(1),
            pid: std::process::id(),
            state,
            error: None,
            storage_root: PathBuf::from("/storage"),
            policy_digest: policy.digest(),
            policy,
        }
    }

    fn incompatible_message(result: Result<(), Blocked>) -> String {
        match result {
            Err(Blocked::Incompatible(message)) => message,
            other => panic!("expected an incompatible host, got {other:?}"),
        }
    }

    #[test]
    fn identical_ready_policy_is_compatible() {
        let requested = policy();
        let served = document(requested.clone(), HostState::Ready);
        assert!(
            matches!(
                check_compatible(&served, &requested, Path::new("/storage")),
                Ok(())
            ),
            "identical ready policies attach"
        );
    }

    #[test]
    fn starting_and_quitting_hosts_block_without_detail() {
        let requested = policy();
        let starting = document(requested.clone(), HostState::Starting);
        assert!(
            matches!(
                check_compatible(&starting, &requested, Path::new("/storage")),
                Err(Blocked::Starting)
            ),
            "starting host asks the client to wait"
        );
        let quitting = document(requested.clone(), HostState::Quitting);
        assert!(
            matches!(
                check_compatible(&quitting, &requested, Path::new("/storage")),
                Err(Blocked::Quitting)
            ),
            "quitting host refuses attachment"
        );
    }

    #[test]
    fn failed_host_reports_its_error_or_the_default() {
        let requested = policy();
        let mut failed = document(requested.clone(), HostState::Failed);
        failed.error = Some("worker exited".into());
        assert!(
            matches!(
                check_compatible(&failed, &requested, Path::new("/storage")),
                Err(Blocked::Failed(ref message)) if message == "worker exited"
            ),
            "recorded failure is reported verbatim"
        );
        let silent = document(requested.clone(), HostState::Failed);
        assert!(
            matches!(
                check_compatible(&silent, &requested, Path::new("/storage")),
                Err(Blocked::Failed(ref message)) if message == "host start failed"
            ),
            "missing failure text falls back to the default"
        );
    }

    #[test]
    fn ready_host_with_a_dead_pid_blocks_as_starting() {
        let requested = policy();
        let mut served = document(requested.clone(), HostState::Ready);
        served.pid = 0;
        assert!(
            matches!(
                check_compatible(&served, &requested, Path::new("/storage")),
                Err(Blocked::Starting)
            ),
            "a recorded pid that is not alive cannot be attached to"
        );
    }

    #[test]
    fn storage_root_mismatch_names_both_roots() {
        let requested = policy();
        let served = document(requested.clone(), HostState::Ready);
        let message = incompatible_message(check_compatible(
            &served,
            &requested,
            Path::new("/elsewhere"),
        ));
        assert!(
            message.contains("/storage") && message.contains("/elsewhere"),
            "message names served and requested roots: {message}"
        );
    }

    #[test]
    fn backend_worker_and_control_mismatches_are_incompatible() {
        let served = document(policy(), HostState::Ready);

        let mut backend = policy();
        backend.backend = BackendKind::Citnlo;
        let message =
            incompatible_message(check_compatible(&served, &backend, Path::new("/storage")));
        assert!(
            message.contains("azahar") && message.contains("citnlo"),
            "backend mismatch names both backends: {message}"
        );

        let mut worker = policy();
        worker.worker = PathBuf::from("/other/worker");
        let message =
            incompatible_message(check_compatible(&served, &worker, Path::new("/storage")));
        assert!(
            message.contains("/other/worker") && message.contains("same worker"),
            "worker mismatch names the resolved worker: {message}"
        );

        let mut control = policy();
        control.allow_control = false;
        let message =
            incompatible_message(check_compatible(&served, &control, Path::new("/storage")));
        assert!(
            message.contains("allow_control=true") && message.contains("allow_control=false"),
            "control mismatch names both settings: {message}"
        );
    }

    #[test]
    fn handle_sets_must_match_in_both_directions() {
        let mut served = document(policy(), HostState::Ready);
        served
            .policy
            .assets
            .insert("extra".into(), PathBuf::from("/roms/extra.3dsx"));
        let message =
            incompatible_message(check_compatible(&served, &policy(), Path::new("/storage")));
        assert!(
            message.contains("assets") && message.contains("extra"),
            "served-only handle is named: {message}"
        );

        let mut requested = policy();
        requested
            .assets
            .insert("extra".into(), PathBuf::from("/roms/extra.3dsx"));
        let message = incompatible_message(check_compatible(
            &document(policy(), HostState::Ready),
            &requested,
            Path::new("/storage"),
        ));
        assert!(
            message.contains("extra") && message.contains("does not serve"),
            "requested-only handle is named: {message}"
        );
    }

    #[test]
    fn same_handle_with_a_different_path_still_matches() {
        let mut requested = policy();
        requested
            .assets
            .insert("game".into(), PathBuf::from("/elsewhere/game.3dsx"));
        let served = document(policy(), HostState::Ready);
        assert!(
            matches!(
                check_compatible(&served, &requested, Path::new("/storage")),
                Ok(())
            ),
            "handles decide compatibility, paths do not"
        );
    }

    #[test]
    fn digest_round_trips_through_display_and_serde() {
        let digest = policy().digest();
        let text = digest.to_string();
        assert_eq!(text.len(), 64, "digest text is 64 hex digits");
        assert_eq!(
            text.parse::<PolicyDigest>().expect("digest text parses"),
            digest,
            "display and parse round trip"
        );
        let json = serde_json::to_string(&digest).expect("digest serializes");
        assert_eq!(
            serde_json::from_str::<PolicyDigest>(&json).expect("digest json parses"),
            digest,
            "serde round trip"
        );
        assert_eq!(
            serde_json::from_str::<String>(&json).expect("digest json is a string"),
            text,
            "serialized form is the hex text"
        );
    }

    #[test]
    fn digest_rejects_wrong_lengths_and_non_hex_text() {
        for text in [
            String::new(),
            "abc".to_string(),
            "a".repeat(63),
            "a".repeat(65),
            "g".repeat(64),
            format!("{}z", "a".repeat(63)),
        ] {
            let error = text
                .parse::<PolicyDigest>()
                .expect_err("malformed digest text is refused");
            assert!(
                error.contains("policy digest must be 64 hex digits"),
                "error explains the expected shape: {error}"
            );
        }
    }

    #[test]
    fn digest_is_deterministic_and_sensitive_to_the_policy() {
        let base = policy();
        assert_eq!(base.digest(), base.digest(), "same policy, same digest");
        let mut controlled = policy();
        controlled.allow_control = false;
        assert_ne!(
            base.digest(),
            controlled.digest(),
            "allow_control changes the digest"
        );
        let mut relocated = policy();
        relocated
            .assets
            .insert("game".into(), PathBuf::from("/elsewhere/game.3dsx"));
        assert_ne!(
            base.digest(),
            relocated.digest(),
            "asset paths change the digest"
        );
    }

    #[test]
    fn from_resolved_classifies_bundled_workers_by_backend() {
        assert_eq!(
            BackendKind::from_resolved(
                Backend::Azahar,
                Path::new("/pkg/runtimes/azahar/ctr-worker")
            ),
            BackendKind::Azahar,
            "bundled azahar worker keeps its backend"
        );
        assert_eq!(
            BackendKind::from_resolved(
                Backend::CitnLo,
                Path::new("/pkg/runtimes/citnlo/ctr-worker")
            ),
            BackendKind::Citnlo,
            "bundled citnlo worker keeps its backend"
        );
        assert_eq!(
            BackendKind::from_resolved(
                Backend::Azahar,
                Path::new("/pkg/runtimes/citnlo/ctr-worker")
            ),
            BackendKind::Azahar,
            "the resolved backend wins over the directory name"
        );
        assert_eq!(
            BackendKind::from_resolved(Backend::Azahar, Path::new("/opt/custom/worker")),
            BackendKind::Custom,
            "an explicit worker path is custom"
        );
        assert_eq!(
            BackendKind::from_resolved(Backend::CitnLo, Path::new("/tmp/ctr-worker")),
            BackendKind::Custom,
            "a ctr-worker outside the package layout is custom"
        );
        assert_eq!(
            BackendKind::from_resolved(Backend::Azahar, Path::new("/pkg/runtimes/azahar/other")),
            BackendKind::Custom,
            "a bundled directory without the worker name is custom"
        );
    }

    #[test]
    fn backend_kind_display_words_are_stable() {
        assert_eq!(BackendKind::Citnlo.to_string(), "citnlo");
        assert_eq!(BackendKind::Azahar.to_string(), "azahar");
        assert_eq!(BackendKind::Custom.to_string(), "custom");
    }

    #[test]
    fn of_normalizes_relative_paths_to_absolute() {
        let config: HostConfig = serde_json::from_str(
            r#"{"worker":"no/such/worker","storage_root":"/storage","allow_control":true,"assets":{"game":"roms/game.3dsx"}}"#,
        )
        .expect("minimal host config parses");
        let policy = RequestPolicy::of(&config, BackendKind::Custom);
        assert!(policy.worker.is_absolute(), "worker path is made absolute");
        assert!(
            policy.worker.ends_with("no/such/worker"),
            "worker path keeps its tail: {}",
            policy.worker.display()
        );
        assert!(policy.allow_control, "allow_control is carried over");
        let asset = policy.assets.get("game").expect("asset handle is kept");
        assert!(asset.is_absolute(), "asset path is made absolute");
        assert!(
            asset.ends_with("roms/game.3dsx"),
            "asset path keeps its tail: {}",
            asset.display()
        );
    }
}
