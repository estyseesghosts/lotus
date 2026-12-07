//! X-TOOLCHAIN: the active compiler must match `rust-toolchain.toml`.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result};

use crate::report::Finding;

/// Compare `rustc -vV` against the pinned channel.
pub(crate) fn check(root: &Path) -> Result<Vec<Finding>> {
    let path = root.join("rust-toolchain.toml");
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let document: toml::Value =
        toml::from_str(&text).with_context(|| format!("cannot parse {}", path.display()))?;
    let channel = document
        .get("toolchain")
        .and_then(|toolchain| toolchain.get("channel"))
        .and_then(toml::Value::as_str)
        .context("rust-toolchain.toml has no [toolchain] channel")?;
    let output = Command::new("rustc")
        .arg("-vV")
        .output()
        .context("cannot run rustc")?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let release = stdout
        .lines()
        .find_map(|line| line.strip_prefix("release: "))
        .unwrap_or("<unknown>");
    if channel.starts_with(release) {
        Ok(Vec::new())
    } else {
        Ok(vec![Finding::new(
            "X-TOOLCHAIN",
            "rust-toolchain.toml",
            7,
            "channel",
            1,
            format!("rustc is {release} but rust-toolchain.toml pins {channel}"),
        )])
    }
}
