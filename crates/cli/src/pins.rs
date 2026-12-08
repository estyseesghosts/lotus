//! Pinned revisions, mirrored from `config/pins.toml`.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Pinned revisions, mirrored from `config/pins.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Pins {
    azahar: AzaharPins,
    gpui: GpuiPins,
    rust: RustPins,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct AzaharPins {
    repository: String,
    fork: String,
    upstream_commit: String,
    integration_branch: String,
    integration_commit: String,
    experimental_branch: String,
    experimental_commit: String,
    vendor_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct GpuiPins {
    repository: String,
    rev: String,
    crate_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct RustPins {
    channel: String,
    host: String,
}

/// Load the pinned revision manifest.
pub(super) fn load_pins() -> Result<Pins> {
    let path = pins_path();
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("cannot parse {}", path.display()))
}

/// Location of the pinned revision manifest.
pub(super) fn pins_path() -> PathBuf {
    // The manifest lives in the repository root. Walk up from the crate
    // directory so the CLI works from a source checkout and from a build
    // directory inside the repository.
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut root = manifest.as_path();
    while let Some(parent) = root.parent() {
        if parent.join("config").join("pins.toml").is_file() {
            return parent.join("config").join("pins.toml");
        }
        root = parent;
    }
    manifest.join("../../config/pins.toml")
}
