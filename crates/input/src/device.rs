//! A connected device: its connection id, info, current state and event count.

use std::collections::BTreeMap;

use serde::Serialize;

use super::device_id::DeviceId;
use super::device_info::DeviceInfo;
use super::input_snapshot::InputSnapshot;

#[derive(Debug, Clone, PartialEq, Serialize)]
/// A connected device: id, info, current state and event count.
pub struct Device {
    /// Stable connection ID.
    pub id: DeviceId,
    /// Backend description.
    pub info: DeviceInfo,
    /// Latest state.
    pub state: InputSnapshot,
    /// Events received on this connection.
    pub events: u64,
}

/// Device state: handle -> (id, device); the current devices only.
#[derive(Default)]
pub(super) struct Devices {
    pub(super) by_handle: BTreeMap<usize, Device>,
    pub(super) next_id: u64,
}
