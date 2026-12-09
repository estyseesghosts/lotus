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
