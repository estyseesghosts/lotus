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
/// What happened to a device.
pub enum EventKind {
    /// A device appeared; `state` resynchronizes anything held at connect time.
    Connected {
        /// Backend description.
        info: DeviceInfo,
        /// State at connection.
        state: InputSnapshot,
    },
    /// The device is gone; consumers release everything it held.
    Disconnected,
    /// A button changed.
    Button {
        /// Which button.
        button: Button,
        /// New state.
        pressed: bool,
    },
    /// An axis changed.
    Axis {
        /// Which axis.
        axis: Axis,
        /// New value.
        value: f32,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
/// One normalized event.
pub struct Event {
    /// Device it happened to.
    pub device: DeviceId,
    /// What happened.
    pub kind: EventKind,
    /// When the backend saw it; not serialized.
    #[serde(skip)]
    pub time: SystemTime,
}
