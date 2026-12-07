//! Worker executable path normalization.

use std::io;
use std::path::{Path, PathBuf};

/// A stale sequence, reset epoch, malformed header or path cannot expose pixels.
pub(super) fn native_path(path: &Path) -> io::Result<PathBuf> {
    let absolute = path.canonicalize()?;
    #[cfg(windows)]
    return windows_native_path(&absolute);
    #[cfg(not(windows))]
    Ok(absolute)
}

#[cfg(windows)]
fn windows_native_path(absolute: &Path) -> io::Result<PathBuf> {
    let text = absolute
        .to_str()
        .ok_or_else(|| io::Error::other("native path must be UTF-8"))?;
    if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
        return Ok(PathBuf::from(format!(r"\\{unc}")));
    }
    if let Some(disk) = text.strip_prefix(r"\\?\") {
        return Ok(PathBuf::from(disk));
    }
    Ok(absolute.to_path_buf())
}
