//! Asset service: approved-content catalog, the cached scan listing,
//! and handle resolution. Authorization is rechecked against the
//! catalog on every resolve; the cached listing only feeds display.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::sync::MutexGuard;
use std::time::Instant;

use crate::artifacts::{ArtifactStore, NewArtifact};
use crate::asset_catalog::AssetCatalog;
use crate::build::Builds;
use sha2::{Digest, Sha256};

use super::asset_index::immediate_child;
use super::asset_index::scan_assets;
use super::asset_index::AssetIndex;
use super::lock;
use super::Artifact;
use super::DebugCancellation;
use super::HostConfig;
use super::SessionRegistry;

/// Approved-content catalog, its cached listing, and the scan inputs
/// (builds and host config) the refresh worker scans from.
pub struct AssetService {
    pub(super) catalog: AssetCatalog,
    pub(super) asset_index: AssetIndex,
    pub(super) artifacts: std::sync::Mutex<ArtifactStore>,
    pub(super) builds: Arc<Builds>,
    pub(super) config: HostConfig,
}

impl AssetService {
    pub(super) fn open(
        config: &HostConfig,
        catalog: AssetCatalog,
        artifacts: ArtifactStore,
        builds: Arc<Builds>,
    ) -> Self {
        let asset_index = AssetIndex::new(scan_assets(config, &catalog, &builds));
        Self::new(catalog, asset_index, artifacts, builds, config.clone())
    }

    fn require_control(&self) -> io::Result<()> {
        if self.config.allow_control {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "host has not enabled control for this client",
            ))
        }
    }

    pub(super) fn new(
        catalog: AssetCatalog,
        asset_index: AssetIndex,
        artifacts: ArtifactStore,
        builds: Arc<Builds>,
        config: HostConfig,
    ) -> Self {
        Self {
            catalog,
            asset_index,
            artifacts: std::sync::Mutex::new(artifacts),
            builds,
            config,
        }
    }

    /// Publish a batch of artifacts for `session`, enforcing the byte
    /// quota and evicting older artifacts to fit it.
    pub(crate) fn publish(
        &self,
        sessions: &SessionRegistry,
        session: &str,
        batch: Vec<NewArtifact>,
    ) -> io::Result<Vec<Artifact>> {
        if batch
            .iter()
            .any(|item| item.bytes.len() as u64 > crate::artifacts::MAX_ARTIFACT_BYTES)
        {
            return Err(io::Error::other("artifact byte quota reached"));
        }
        let live = sessions.sessions();
        let total = batch.iter().map(|item| item.bytes.len() as u64).sum();
        let (reservation, directory, retry) = {
            let mut store = lock(&self.artifacts, "ArtifactStore.artifacts");
            let reservation = store.reserve(session, batch.len(), total, &live, Instant::now())?;
            let retry = store.take_undeleted();
            (reservation, store.directory().to_path_buf(), retry)
        };
        // Evictions are committed; a file that cannot be deleted now is retried next publish.
        let undeleted: Vec<PathBuf> = retry
            .into_iter()
            .chain(reservation.evicted.iter().cloned())
            .filter(|path| {
                fs::remove_file(path).is_err_and(|error| error.kind() != io::ErrorKind::NotFound)
            })
            .collect();
        if !undeleted.is_empty() {
            lock(&self.artifacts, "ArtifactStore.artifacts").defer_delete(undeleted);
        }
        match crate::artifacts::write_batch(&directory, session, batch) {
            Ok(written) => Ok(lock(&self.artifacts, "ArtifactStore.artifacts").commit(
                &reservation,
                written,
                Instant::now(),
            )),
            Err(error) => {
                lock(&self.artifacts, "ArtifactStore.artifacts").abandon(&reservation);
                Err(error)
            }
        }
    }

    /// Artifact count/byte usage against the quota, for `live` sessions.
    #[must_use]
    pub fn artifact_usage(&self, sessions: &SessionRegistry) -> crate::artifacts::Usage {
        let live = sessions.sessions();
        lock(&self.artifacts, "ArtifactStore.artifacts").usage(&live)
    }

    /// Approved content handles.
    pub fn assets(&self) -> Vec<String> {
        lock(&self.asset_index.snapshot, "AssetIndex.snapshot")
            .handles
            .clone()
    }

    /// Configured and user-approved asset directories that cannot be listed now.
    #[must_use]
    pub fn unavailable_asset_directories(&self) -> BTreeMap<String, String> {
        lock(&self.asset_index.snapshot, "AssetIndex.snapshot")
            .unavailable
            .clone()
    }

    /// The application-owned content directory (`<storage_root>/content`).
    #[must_use]
    pub fn content_directory(&self) -> &Path {
        self.catalog.content()
    }

    /// Local approvals for Settings: files and directories, by handle.
    /// Borrows the catalog under its lock for the guard's lifetime, so a
    /// render reads both maps without cloning (E5).
    #[must_use]
    pub fn local_approvals(&self) -> LocalApprovals<'_> {
        LocalApprovals {
            document: self.catalog.approvals(),
        }
    }

    /// Request a rescan from the refresh worker. Coalesces with a scan in flight.
    pub fn refresh_assets(&self) {
        self.asset_index.request();
    }

    /// Scan now on the calling thread and publish the result. Blocks for
    /// the scan's duration: for tests and hosts without a refresh worker
    /// only. Approvals use `asset_index.request()` instead (E5).
    pub fn rescan_assets_now(&self) {
        let snapshot = scan_assets(&self.config, &self.catalog, &self.builds);
        let generation = self.asset_index.dirty.load(Ordering::Acquire);
        self.asset_index.publish(snapshot, generation);
    }

    /// Approve a file chosen by the local desktop user. Never reachable from MCP. The
    /// approval is durable before it becomes usable.
    pub fn approve_local_asset(&self, path: &Path) -> io::Result<String> {
        let handle = self.catalog.approve_file(path)?;
        // The listing catches up on the refresh worker; resolve_asset
        // already rechecks the catalog, so the file loads at once (E5).
        self.asset_index.request();
        Ok(handle)
    }

    /// Approve a directory whose direct `.3dsx` children become `<handle>/<file>`.
    pub fn approve_asset_directory(&self, path: &Path) -> io::Result<String> {
        let handle = self.catalog.approve_directory(path)?;
        self.asset_index.request();
        Ok(handle)
    }

    /// Revoke a local approval. Configuration handles are not revocable here.
    pub fn revoke_asset(&self, handle: &str) -> io::Result<bool> {
        let revoked = self.catalog.revoke(handle)?;
        if revoked {
            self.asset_index.request();
        }
        Ok(revoked)
    }

    /// Resolved path of an approved handle.
    pub fn asset_path(&self, handle: &str) -> Option<PathBuf> {
        let path = self.resolve_asset(handle).ok()?;
        Some(path.canonicalize().unwrap_or(path))
    }

    pub(super) fn resolve_asset(&self, handle: &str) -> io::Result<PathBuf> {
        // Authorization is rechecked here on every use, never taken from the cached
        // listing: a revocation applies even if an older scan is still finishing.
        if let Some(path) = self.builds.resolve(handle) {
            return Ok(path);
        }
        if let Some(path) = self.config.assets.get(handle) {
            return Ok(path.clone());
        }
        if let Some(path) = self.catalog.assets().get(handle) {
            return Ok(path.clone());
        }
        if let Some((directory, name)) = handle.rsplit_once('/') {
            if let Some(root) = self.config.asset_directories.get(directory) {
                if let Some(path) = immediate_child(root, name)? {
                    return Ok(path);
                }
            }
            if let Some(root) = self.catalog.directories().get(directory) {
                if let Some(path) = immediate_child(root, name)? {
                    return Ok(path);
                }
            }
            if directory == "content" {
                if let Some(path) = immediate_child(self.catalog.content(), name)? {
                    return Ok(path);
                }
            }
        }
        // The handle stays unknown; the category says whether an approved directory is
        // merely absent right now or the caller never had access to this name.
        let unavailable = handle.rsplit_once('/').is_some_and(|(directory, _)| {
            self.unavailable_asset_directories().contains_key(directory)
        });
        Err(crate::error::categorized(
            io::ErrorKind::PermissionDenied,
            if unavailable {
                crate::error::FailureCategory::AssetUnavailable
            } else {
                crate::error::FailureCategory::AssetDenied
            },
            "unknown asset handle",
        ))
    }

    /// Every catalogued artifact.
    #[must_use]
    pub fn artifacts(&self) -> Vec<Artifact> {
        lock(&self.artifacts, "ArtifactStore.artifacts").list()
    }
    /// Resolve only catalogued immutable captures, never interpret a URI as a path. An
    /// evicted or released URI fails with `NotFound` and says so.
    pub fn read_artifact(&self, uri: &str) -> io::Result<Vec<u8>> {
        let (artifact, path) =
            lock(&self.artifacts, "ArtifactStore.artifacts").open_artifact(uri)?;
        let file = fs::File::open(path).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                io::Error::new(io::ErrorKind::NotFound, "artifact expired while being read")
            } else {
                error
            }
        })?;
        let mut data = Vec::new();
        file.take(artifact.bytes as u64 + 1)
            .read_to_end(&mut data)?;
        if data.len() != artifact.bytes || format!("{:x}", Sha256::digest(&data)) != artifact.sha256
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "artifact identity mismatch",
            ));
        }
        Ok(data)
    }
    /// Read bounded desktop captures with cancellation points between disk reads.
    pub fn read_debug_artifact(
        &self,
        session: &str,
        uri: &str,
        limit: usize,
        cancellation: &DebugCancellation,
    ) -> io::Result<Vec<u8>> {
        cancellation.check()?;
        let (artifact, path) =
            lock(&self.artifacts, "ArtifactStore.artifacts").open_artifact(uri)?;
        if artifact.session != session {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "capture artifact belongs to another session",
            ));
        }
        if artifact.bytes > limit {
            return Err(io::Error::other("desktop artifact exceeds size limit"));
        }
        let mut file = fs::File::open(path)?;
        let mut data = Vec::with_capacity(artifact.bytes);
        let mut hash = Sha256::new();
        let mut buffer = [0; 64 * 1024];
        loop {
            cancellation.check()?;
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            if read > artifact.bytes - data.len() {
                return Err(io::Error::other("artifact identity mismatch"));
            }
            hash.update(&buffer[..read]);
            data.extend_from_slice(&buffer[..read]);
        }
        if data.len() != artifact.bytes || format!("{:x}", hash.finalize()) != artifact.sha256 {
            return Err(io::Error::other("artifact identity mismatch"));
        }
        Ok(data)
    }
    /// Delete artifacts now. All URIs must be catalogued, or nothing is released.
    pub fn release_artifacts(&self, uris: &[String]) -> io::Result<usize> {
        self.require_control()?;
        let files = lock(&self.artifacts, "ArtifactStore.artifacts").release(uris)?;
        for path in &files {
            drop(fs::remove_file(path));
        }
        Ok(files.len())
    }
    /// Keep an artifact until released (or unpin it). Limited to the session's floor.
    pub fn pin_artifact(&self, uri: &str, pinned: bool) -> io::Result<Artifact> {
        self.require_control()?;
        lock(&self.artifacts, "ArtifactStore.artifacts").pin(uri, pinned)
    }

    /// Publish files a debug command wrote below the session root (`gpu/`, `audio/`,
    /// `movies/`, `content/`) as host artifacts, replacing `result.artifacts`.
    pub(super) fn import_debug_artifacts(
        &self,
        sessions: &SessionRegistry,
        id: &str,
        root: &Path,
        result: &mut serde_json::Value,
    ) -> io::Result<()> {
        let Some(files) = result["artifacts"].as_array() else {
            return Ok(());
        };
        if files.len() > crate::artifacts::MAX_BATCH {
            return Err(io::Error::other("artifact batch exceeds budget"));
        }
        let root = root.canonicalize()?;
        let mut batch = Vec::new();
        for file in files {
            let relative = Path::new(
                file["path"]
                    .as_str()
                    .ok_or_else(|| io::Error::other("invalid artifact path"))?,
            );
            if relative
                .components()
                .any(|part| !matches!(part, std::path::Component::Normal(_)))
                || !relative.components().next().is_some_and(|part| {
                    ["gpu", "audio", "movies", "content"]
                        .iter()
                        .any(|allowed| part.as_os_str() == std::ffi::OsStr::new(allowed))
                })
            {
                return Err(io::Error::other("artifact path outside capture folders"));
            }
            let path = root.join(relative).canonicalize()?;
            if !path.starts_with(&root) {
                return Err(io::Error::other("artifact escaped session root"));
            }
            if fs::metadata(&path)?.len() > crate::artifacts::MAX_ARTIFACT_BYTES {
                return Err(io::Error::other("artifact byte quota reached"));
            }
            batch.push(NewArtifact {
                bytes: fs::read(&path)?,
                screen: file["format"].as_str().unwrap_or("capture").to_string(),
                width: file["width"].as_u64().unwrap_or(0) as u32,
                height: file["height"].as_u64().unwrap_or(0) as u32,
                mime_type: match file["format"].as_str() {
                    Some("json") => "application/json",
                    Some("wav") => "audio/wav",
                    Some("citrace") => "application/x-citrace",
                    _ => "application/octet-stream",
                }
                .into(),
                extension: "",
            });
        }
        let published = self.publish(sessions, id, batch)?;
        result["artifacts"] = serde_json::to_value(published).map_err(io::Error::other)?;
        Ok(())
    }
}

/// Borrowed local approvals for one render (see `Supervisor::local_approvals`).
pub struct LocalApprovals<'a> {
    document: MutexGuard<'a, crate::asset_catalog::Document>,
}

impl LocalApprovals<'_> {
    /// Approved files, by handle.
    #[must_use]
    pub fn files(&self) -> &BTreeMap<String, PathBuf> {
        &self.document.assets
    }

    /// Approved directories, by handle.
    #[must_use]
    pub fn directories(&self) -> &BTreeMap<String, PathBuf> {
        &self.document.directories
    }
}

/// Path-free failure summary for telemetry (lotus#47).
pub(super) fn failure_value(report: &crate::failure::FailureReport) -> serde_json::Value {
    serde_json::json!({
        "cause": report.cause,
        "summary": report.summary(),
        "renderer": report.cause.is_renderer(),
        "exit_code": report.exit_code,
        "gpu": report.gpu,
    })
}
