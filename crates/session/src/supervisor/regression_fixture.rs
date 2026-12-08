#[cfg(windows)]
use std::io;
#[cfg(windows)]
use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;

/// Hashed .3dsx in the host's temporary build store, valid until the host closes.
#[cfg(windows)]
pub struct RegressionFixture {
    pub path: PathBuf,
    pub sha256: String,
}

/// Bounded size check for owned Windows regression workspace files.
#[cfg(windows)]
pub fn regression_workspace_bytes(root: &Path, max_bytes: u64) -> io::Result<u64> {
    crate::build::check_build_tree(root, max_bytes)
}
