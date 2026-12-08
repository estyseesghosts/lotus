//! A connected device: its connection id, info, current state and event count.

use std::collections::BTreeMap;

use serde::Serialize;

use super::device_id::DeviceId;
use super::device_info::DeviceInfo;
use super::input_snapshot::InputSnapshot;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Device {
    pub id: DeviceId,
    pub info: DeviceInfo,
    pub state: InputSnapshot,
    pub events: u64,
}

/// Device state: handle -> (id, device); the current devices only.
#[derive(Default)]
pub(super) struct Devices {
    pub(super) by_handle: BTreeMap<usize, Device>,
    pub(super) next_id: u64,
}
