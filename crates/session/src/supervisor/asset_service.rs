//! Asset service: approved-content catalog, the cached scan listing,
//! and handle resolution. Authorization is rechecked against the
//! catalog on every resolve; the cached listing only feeds display.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::sync::MutexGuard;

use crate::asset_catalog::AssetCatalog;
use crate::build::Builds;

use super::asset_index::immediate_child;
use super::asset_index::scan_assets;
use super::asset_index::AssetIndex;
use super::lock;
use super::HostConfig;

/// Approved-content catalog, its cached listing, and the scan inputs
/// (builds and host config) the refresh worker scans from.
pub struct AssetService {
    pub(super) catalog: AssetCatalog,
    pub(super) asset_index: AssetIndex,
    pub(super) builds: Arc<Builds>,
    pub(super) config: HostConfig,
}

impl AssetService {
    pub(super) fn new(
        catalog: AssetCatalog,
        asset_index: AssetIndex,
        builds: Arc<Builds>,
        config: HostConfig,
    ) -> Self {
        Self {
            catalog,
            asset_index,
            builds,
            config,
        }
    }

    pub fn assets(&self) -> Vec<String> {
        lock(&self.asset_index.snapshot).handles.clone()
    }

    /// Configured and user-approved asset directories that cannot be listed now.
    #[must_use]
    pub fn unavailable_asset_directories(&self) -> BTreeMap<String, String> {
        lock(&self.asset_index.snapshot).unavailable.clone()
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
