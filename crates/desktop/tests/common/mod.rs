//! Shared fixtures for the desktop integration tests.

use std::path::PathBuf;

/// Path to `lotus-mock-native`, built by the CI bootstrap next to the profile
/// directory. Cargo may place the test executable under
/// `target/debug/build/<package>/<hash>/out`, so the workspace profile
/// directory is the fallback. `LOTUS_MOCK_NATIVE` overrides both.
pub(crate) fn mock_worker() -> PathBuf {
    let name = format!("lotus-mock-native{}", std::env::consts::EXE_SUFFIX);
    if let Some(value) = std::env::var_os("LOTUS_MOCK_NATIVE") {
        return PathBuf::from(value);
    }
    let beside = std::env::current_exe().ok().and_then(|exe| {
        exe.parent()
            .and_then(std::path::Path::parent)
            .map(|dir| dir.join(&name))
    });
    let path = beside.filter(|path| path.is_file()).unwrap_or_else(|| {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/debug")
            .join(name)
    });
    assert!(
        path.is_file(),
        "{} missing: run `cargo build -p lotus-session --bin lotus-mock-native` \
         or set LOTUS_MOCK_NATIVE",
        path.display()
    );
    path
}

/// Remove a test directory, tolerating one another cleanup already removed.
pub(crate) fn remove_dir_if_present(path: impl AsRef<std::path::Path>) {
    match std::fs::remove_dir_all(path.as_ref()) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => panic!("remove {}: {error}", path.as_ref().display()),
    }
}
