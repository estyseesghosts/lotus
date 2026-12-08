//! Raw backend event; `handle` is the backend's runtime index for a device.

use std::time::SystemTime;

use super::axis::Axis;
use super::button::Button;
use super::device_info::DeviceInfo;
use super::input_snapshot::InputSnapshot;

/// Raw backend event; `handle` is the backend's runtime index for a device.
#[derive(Debug, Clone, PartialEq)]
pub enum RawEvent {
    Connected {
        handle: usize,
        info: DeviceInfo,
        state: InputSnapshot,
    },
    Disconnected {
        handle: usize,
    },
    Button {
        handle: usize,
        button: Button,
        pressed: bool,
        time: SystemTime,
    },
    Axis {
        handle: usize,
        axis: Axis,
        value: f32,
        time: SystemTime,
    },
}
