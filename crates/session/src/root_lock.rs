//! Exclusive `worker.lock` acquisition (#116) and the host-lifetime storage guard.
//!
//! On Unix, std's `File::try_lock` is `flock`, which belongs to the open file description.
//! A `fork` on another thread copies the descriptor into the child until its `exec` closes it
//! (`O_CLOEXEC`), so a lock can stay held briefly after its owner closed it; ~300 µs was
//! measured with parallel worker spawns. `WouldBlock` is retried for [`SETTLE`] before it is
//! reported. A lock held by a live process still fails, only later. Windows handles are not
//! inherited by `std` children, so there it is a single attempt.

use std::fs::{File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

/// Longest wait for a transiently inherited copy to close.
#[cfg(unix)]
pub(crate) const SETTLE: std::time::Duration = std::time::Duration::from_millis(250);

pub(crate) fn try_lock(file: &File) -> Result<(), TryLockError> {
    try_lock_impl(file)
}

#[cfg(unix)]
fn try_lock_impl(file: &File) -> Result<(), TryLockError> {
    let start = std::time::Instant::now();
    loop {
        match file.try_lock() {
            Err(TryLockError::WouldBlock) if start.elapsed() < SETTLE => {
                std::thread::sleep(std::time::Duration::from_micros(200));
            }
            result => return result,
        }
    }
}

#[cfg(not(unix))]
fn try_lock_impl(file: &File) -> Result<(), TryLockError> {
    file.try_lock()
}

/// Exclusive host-lifetime ownership of one canonical storage root (`host.lock`).
///
/// The path is canonicalized before the lock is taken, so two spellings of one directory
/// contend for the same inode. No process deletes or recreates the file: a waiting start sees
/// the lock held by a live host instead of a fresh empty inode. The lock is released when the
/// value, and with it the open handle, is dropped after every session has stopped. It is
/// separate from the launcher's coordination lock, which only decides who starts a desktop.
#[derive(Debug)]
pub struct HostLock {
    file: File,
    path: PathBuf,
}

impl HostLock {
    /// Take ownership of `root`; the caller must have created it already.
    pub fn acquire(root: &Path) -> io::Result<Self> {
        let root = root.canonicalize().map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("storage_root: {}: {error}", root.display()),
            )
        })?;
        let path = root.join("host.lock");
        let file = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|error| {
                io::Error::new(error.kind(), format!("{}: {error}", path.display()))
            })?;
        match try_lock(&file) {
            Ok(()) => Ok(Self { file, path }),
            Err(TryLockError::WouldBlock) => Err(crate::error::categorized(
                io::ErrorKind::ResourceBusy,
                crate::error::FailureCategory::BusyRoot,
                format!(
                    "storage root {} is in use by another LOTUS host; close that window or pass a different data directory",
                    root.display()
                ),
            )),
            Err(TryLockError::Error(error)) => {
                Err(io::Error::new(error.kind(), format!("{}: {error}", path.display())))
            }
        }
    }

    /// The lock file this guard holds open.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for HostLock {
    fn drop(&mut self) {
        if let Err(error) = self.file.unlock() {
            tracing::debug!(%error, "could not release the storage root lock");
        }
    }
}

#[cfg(all(test, unix))]
#[expect(clippy::unwrap_used, reason = "tests assert by panicking")]
mod tests {
    use super::*;
    use std::time::Duration;

    fn lock_file(name: &str) -> (PathBuf, File) {
        let dir =
            std::env::temp_dir().join(format!("lotus-root-lock-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("worker.lock");
        let file = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        (dir, file)
    }

    #[test]
    fn lock_released_by_a_short_lived_holder_is_acquired() {
        let (dir, holder) = lock_file("transient");
        holder.try_lock().unwrap();
        let contender = File::options()
            .read(true)
            .write(true)
            .open(dir.join("worker.lock"))
            .unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(5));
            drop(holder);
        });
        try_lock(&contender).expect("lock freed within SETTLE");
        release.join().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn lock_held_for_longer_is_refused() {
        let (dir, holder) = lock_file("held");
        holder.try_lock().unwrap();
        let contender = File::options()
            .read(true)
            .write(true)
            .open(dir.join("worker.lock"))
            .unwrap();
        assert!(matches!(
            try_lock(&contender),
            Err(TryLockError::WouldBlock)
        ));
        drop(holder);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
