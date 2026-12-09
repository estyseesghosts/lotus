//! LOTUS desktop: a GPUI window over the shared session supervisor.
//!
//! The GPUI layer owns presentation only. It never reaches into a native
//! worker: it renders owned snapshots the controller publishes, and sends
//! commands the same supervisor methods MCP uses.

#![warn(missing_docs)]
mod cleanup;
mod command_glyph;
#[doc(hidden)]
pub mod debugger_coverage;
mod debugger_palette;
pub mod desktop_controller;
pub(crate) mod desktop_preferences;
pub(crate) mod gauges;
pub(crate) mod icons;
pub mod input_routing;
pub mod inspection;
pub(crate) mod inspector;
#[cfg(windows)]
mod investigation_window;
pub(crate) mod keymap;
pub mod launch_args;
pub(crate) mod layout;
pub mod lotus_app;
pub mod lotus_window;
pub(crate) mod navigation_pane;
mod pica_texture;
pub mod platform;
pub mod preferences;
pub mod presence;
mod preview_image;
#[cfg(windows)]
mod record_test_window;
#[cfg(windows)]
mod regression_window;
pub mod screen_geometry;
pub(crate) mod session_tree;
pub(crate) mod settings_window;
pub mod shared_host;
pub(crate) mod shutdown;
#[cfg(test)]
pub(crate) mod test_host;
pub(crate) mod theme;
mod toolbar_artwork;
pub mod ui_framework;
pub(crate) mod ui_metrics;
mod ui_scale;
pub(crate) mod workspace_pane;

#[cfg(windows)]
pub(crate) mod local_mcp;
#[cfg(unix)]
pub(crate) mod local_socket;
pub(crate) mod navigation;
pub(crate) mod workspace_bridge;

/// Path to the mock worker the CI bootstrap builds. The toolchain may place a
/// unit-test executable under `target/debug/build/.../out`, so falling back to
/// the workspace profile directory is required as well as `LOTUS_MOCK_NATIVE`.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn mock_native_worker() -> std::path::PathBuf {
    let name = format!("lotus-mock-native{}", std::env::consts::EXE_SUFFIX);
    if let Some(value) = std::env::var_os("LOTUS_MOCK_NATIVE") {
        return std::path::PathBuf::from(value);
    }
    let beside = std::env::current_exe().ok().and_then(|exe| {
        exe.parent()
            .and_then(std::path::Path::parent)
            .map(|dir| dir.join(&name))
    });
    beside.filter(|path| path.is_file()).unwrap_or_else(|| {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/debug")
            .join(name)
    })
}
