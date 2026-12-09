use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use super::lock;
use super::HostConfig;
use super::Supervisor;

const WAKE_POISONED: &str = "AssetIndex.wake mutex poisoned: a thread panicked while holding it";
const HOOK_POISONED: &str = "AssetIndex.hook mutex poisoned: a thread panicked while holding it";

/// Cached listing of every approved content handle and the directories that failed.
#[derive(Clone, Default)]
pub(super) struct AssetSnapshot {
    pub(super) handles: Vec<String>,
    pub(super) unavailable: BTreeMap<String, String>,
    pub(super) generation: u64,
}

/// One scan in flight at a time. Requests bump a generation; a result older than the
/// current generation is discarded instead of publishing a revoked handle.
/// `hook` is a one-shot worker hook production never sets (see the test impl).
#[derive(Default)]
pub(super) struct AssetIndex {
    pub(super) snapshot: Mutex<AssetSnapshot>,
    pub(super) dirty: AtomicU64,
    pub(super) wake: Mutex<Option<std::sync::mpsc::SyncSender<()>>>,
    pub(super) worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    pub(super) hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl AssetIndex {
    pub(super) fn new(snapshot: AssetSnapshot) -> Self {
        let index = Self::default();
        *lock(&index.snapshot, "AssetIndex.snapshot") = snapshot;
        index
    }

    pub(super) fn request(&self) {
        self.dirty.fetch_add(1, Ordering::AcqRel);
        if let Some(wake) = &*lock(&self.wake, WAKE_POISONED) {
            // A full channel already means a scan is pending; it will observe the new
            // generation when it runs.
            let _sent = wake.try_send(());
        }
    }

    pub(super) fn publish(&self, mut snapshot: AssetSnapshot, generation: u64) {
        snapshot.generation = generation;
        *lock(&self.snapshot, "AssetIndex.snapshot") = snapshot;
    }

    /// Publish only if no request arrived while the snapshot was being taken.
    pub(super) fn publish_if_current(&self, snapshot: AssetSnapshot, generation: u64) -> bool {
        if self.dirty.load(Ordering::Acquire) != generation {
            return false;
        }
        self.publish(snapshot, generation);
        true
    }

    /// Start the periodic refresh thread unless one is running already.
    pub(super) fn start(&self, host: std::sync::Weak<Supervisor>) {
        let mut worker = lock(&self.worker, "AssetIndex.worker");
        if worker.is_some() {
            return;
        }
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        *lock(&self.wake, WAKE_POISONED) = Some(sender);
        let spawned = std::thread::Builder::new()
            .name("lotus-assets".into())
            .spawn(move || {
                while let Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                    receiver.recv_timeout(Duration::from_secs(2))
                {
                    let Some(host) = host.upgrade() else { break };
                    let generation = host.asset_service.asset_index.dirty.load(Ordering::Acquire);
                    if let Some(hook) =
                        lock(&host.asset_service.asset_index.hook, HOOK_POISONED).take()
                    {
                        hook();
                    }
                    let snapshot = scan_assets(
                        &host.asset_service.config,
                        &host.asset_service.catalog,
                        &host.asset_service.builds,
                    );
                    host.asset_service
                        .asset_index
                        .publish_if_current(snapshot, generation);
                }
            });
        *worker = spawned.ok();
    }
}

impl Drop for AssetIndex {
    fn drop(&mut self) {
        *lock(&self.wake, WAKE_POISONED) = None;
        if let Some(worker) = lock(&self.worker, "AssetIndex.worker").take() {
            drop(worker.join());
        }
    }
}

/// Serializes the scan-hook tests, which share the process.
#[cfg(test)]
pub(super) static SCAN_TEST_LOCK: Mutex<()> = Mutex::new(());

/// Test-only hook installer. The hook field and its worker-side take are
/// production code; only this setter is test-only, so production scans
/// run through the identical path with no hook installed.
#[cfg(test)]
impl AssetIndex {
    pub(super) fn set_scan_hook(&self, hook: Box<dyn FnOnce() + Send>) {
        *lock(&self.hook, HOOK_POISONED) = Some(hook);
    }
}

pub(super) fn scan_assets(
    config: &HostConfig,
    catalog: &crate::asset_catalog::AssetCatalog,
    builds: &crate::build::Builds,
) -> AssetSnapshot {
    let mut handles: Vec<String> = config.assets.keys().cloned().collect();
    let mut unavailable = BTreeMap::new();
    let mut directories: Vec<(String, PathBuf)> = config
        .asset_directories
        .iter()
        .map(|(handle, path)| (handle.clone(), path.clone()))
        .collect();
    directories.extend(catalog.directories());
    for (handle, directory) in directories {
        match list_content(&directory) {
            Ok(names) => {
                handles.extend(names.into_iter().map(|name| format!("{handle}/{name}")));
            }
            Err(error) => {
                unavailable.insert(handle, error);
            }
        }
    }
    handles.extend(catalog.assets().keys().cloned());
    if let Ok(names) = list_content(catalog.content()) {
        handles.extend(names.into_iter().map(|name| format!("content/{name}")));
    }
    handles.extend(builds.assets());
    handles.sort();
    handles.dedup();
    AssetSnapshot {
        handles,
        unavailable,
        generation: 0,
    }
}

/// `.3dsx` files directly inside `directory`, or why it cannot be listed now.
pub(super) fn list_content(directory: &Path) -> Result<Vec<String>, String> {
    let root = directory
        .canonicalize()
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    if !root.is_dir() {
        return Err(format!("{}: not a directory", directory.display()));
    }
    let mut names = Vec::new();
    let entries =
        fs::read_dir(&root).map_err(|error| format!("{}: {error}", directory.display()))?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_content_name(&name) && entry.path().is_file() {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// Canonical path of `name` directly inside `root`, or `None` when it is absent, not a
/// file, a link leaving the root, or a nested name.
pub(super) fn immediate_child(root: &Path, name: &str) -> io::Result<Option<PathBuf>> {
    if !name.contains(['/', '\\']) && name != ".." && is_content_name(name) {
        let Ok(root) = root.canonicalize() else {
            return Ok(None);
        };
        let Ok(path) = root.join(name).canonicalize() else {
            return Ok(None);
        };
        if path.parent() == Some(root.as_path()) && path.is_file() {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

pub(super) fn is_content_name(name: &str) -> bool {
    name.len() > ".3dsx".len()
        && name
            .get(name.len() - 5..)
            .is_some_and(|extension| extension.eq_ignore_ascii_case(".3dsx"))
}
