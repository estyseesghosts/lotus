//! Root ownership: the storage-root lock (E2/E4) and its path.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::lock;

/// Host-lifetime ownership of the canonical storage root. Held until
/// this host, and with it every session, is gone; stores and worker
/// roots are only touched after it is taken. `Supervisor::close`
/// releases it last, so a restarted host may open the same root while
/// the closing frontend still holds this value.
pub struct RootOwnership {
    ownership: Mutex<Option<crate::root_lock::HostLock>>,
    ownership_path: PathBuf,
}

impl RootOwnership {
    pub(super) fn new(ownership: crate::root_lock::HostLock) -> Self {
        let ownership_path = ownership.path().to_path_buf();
        Self {
            ownership: Mutex::new(Some(ownership)),
            ownership_path,
        }
    }

    /// Path of the root-ownership lock this host held or holds.
    #[must_use]
    pub fn ownership_path(&self) -> &Path {
        &self.ownership_path
    }

    /// Whether this host currently holds the storage-root lock.
    #[must_use]
    pub fn owns_root(&self) -> bool {
        lock(&self.ownership, "RootOwnership.ownership").is_some()
    }

    /// Take the storage-root lock out of this host and return it; the caller
    /// drops it to release the root. Call after `close` and after any
    /// cleanup that relies on owning the root (for example clearing
    /// `host-state.json`): releasing earlier would let a successor claim
    /// the root and publish its own state under the same path.
    pub fn release_root(&self) -> Option<crate::root_lock::HostLock> {
        lock(&self.ownership, "RootOwnership.ownership").take()
    }
}
