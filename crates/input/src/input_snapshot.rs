//! Every pressed button and non-zero axis of a device at one moment.

use std::collections::BTreeMap;

use serde::Serialize;

use super::axis::Axis;
use super::button::Button;

/// Every pressed button and non-zero axis of a device at one moment.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct InputSnapshot {
    /// Pressed buttons.
    pub buttons: Vec<Button>,
    /// Non-zero axes and their values.
    pub axes: BTreeMap<Axis, f32>,
}
