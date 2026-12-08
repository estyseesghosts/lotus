//! Normalized events delivered to the consumer.

use std::time::SystemTime;

use serde::Serialize;

use super::axis::Axis;
use super::button::Button;
use super::device_id::DeviceId;
use super::device_info::DeviceInfo;
use super::input_snapshot::InputSnapshot;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventKind {
    /// A device appeared; `state` resynchronizes anything held at connect time.
    Connected {
        info: DeviceInfo,
        state: InputSnapshot,
    },
    /// The device is gone; consumers release everything it held.
    Disconnected,
    Button {
        button: Button,
        pressed: bool,
    },
    Axis {
        axis: Axis,
        value: f32,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Event {
    pub device: DeviceId,
    pub kind: EventKind,
    #[serde(skip)]
    pub time: SystemTime,
}
