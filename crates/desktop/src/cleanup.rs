//! Best-effort removal of temporary files and directories.

use std::io;
use std::path::Path;

/// Remove a file, treating an already-absent one as success.
pub(crate) fn remove_if_present(path: impl AsRef<Path>) -> io::Result<()> {
    match std::fs::remove_file(path.as_ref()) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Remove a directory tree, treating an already-absent one as success.
#[cfg(test)]
pub(crate) fn remove_dir_if_present(path: impl AsRef<Path>) -> io::Result<()> {
    match std::fs::remove_dir_all(path.as_ref()) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}
