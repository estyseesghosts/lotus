//! Raw backend event; `handle` is the backend's runtime index for a device.

use std::time::SystemTime;

use super::axis::Axis;
use super::button::Button;
use super::device_info::DeviceInfo;
use super::input_snapshot::InputSnapshot;

/// Raw backend event; `handle` is the backend's runtime index for a device.
#[derive(Debug, Clone, PartialEq)]
pub enum RawEvent {
    /// A device appeared.
    Connected {
        /// Backend runtime index.
        handle: usize,
        /// Backend description.
        info: DeviceInfo,
        /// State at connection.
        state: InputSnapshot,
    },
    /// A device is gone.
    Disconnected {
        /// Backend runtime index.
        handle: usize,
    },
    /// A button changed.
    Button {
        /// Backend runtime index.
        handle: usize,
        /// Which button.
        button: Button,
        /// New state.
        pressed: bool,
        /// When the backend saw it.
        time: SystemTime,
    },
    /// An axis changed.
    Axis {
        /// Backend runtime index.
        handle: usize,
        /// Which axis.
        axis: Axis,
        /// New value.
        value: f32,
        /// When the backend saw it.
        time: SystemTime,
    },
}
