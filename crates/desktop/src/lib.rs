//! LOTUS desktop: a GPUI window over the shared session supervisor.
//!
//! The GPUI layer owns presentation only. It never reaches into a native
//! worker: it renders owned snapshots the controller publishes, and sends
//! commands the same supervisor methods MCP uses.

mod command_glyph;
#[doc(hidden)]
pub mod debugger_coverage;
mod debugger_palette;
pub mod desktop_controller;
pub mod desktop_preferences;
pub mod gauges;
pub mod icons;
pub mod input_routing;
pub mod inspection;
#[cfg(windows)]
mod investigation_window;
pub mod layout;
pub mod lotus_window;
mod pica_texture;
pub mod preferences;
pub mod presence;
mod preview_image;
#[cfg(windows)]
mod record_test_window;
#[cfg(windows)]
mod regression_window;
pub mod screen_geometry;
pub mod session_tree;
pub mod settings_window;
pub mod shared_host;
pub mod theme;
pub mod tiling;
mod toolbar_artwork;
pub mod ui_framework;
pub mod ui_metrics;
mod ui_scale;

#[cfg(windows)]
pub mod local_mcp;
#[cfg(unix)]
pub mod local_socket;
pub mod navigation;
pub mod workspace_bridge;
