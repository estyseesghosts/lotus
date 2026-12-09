//! Shared native operations used by desktop, CLI and MCP.

use std::collections::BTreeMap;
use std::path::Path;

use lotus_protocol::control::Method;
use serde_json::Value;

use crate::SessionState;

mod frame;
mod native_session;
mod path;
mod preview;
mod profile;

pub use frame::{Frame, FrameLease, InputState, ScreenRegion};
pub(crate) use native_session::worker_hash;
pub use native_session::{NativeSession, RUN_BUDGET};
pub(crate) use preview::preview_with_policy;
pub use preview::{capture, capture_scaled, preview, preview_metrics, read_lease};
pub use profile::{
    apply_profile, branch, decorate, has_settings, metadata, prefer_vulkan, profile_hash,
    start_on_software,
};
pub(crate) use profile::{
    apply_vulkan_refusal, backend_name, needs_vulkan_admission_for_load, observe_boot_settings,
    refresh_profile, settings_values, startup_defaults,
};
