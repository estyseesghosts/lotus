//! Host-owned physical controller discovery and events (lotus#59).
//!
//! One [`ControllerService`] per LOTUS host process owns the controller backend on its own
//! thread, so device polling never depends on GPUI render cadence, window selection or a
//! worker. Workers and GPUI never enumerate gamepads. This crate only discovers devices and
//! normalizes their events; [`router`] composes them per session (lotus#61).
//!
//! Identity: a [`DeviceId`] names one *connection* of one device for this host run. It is
//! never reused, and a reconnect gets a new one. The backend's model UUID is reported but is
//! not an identity: two identical pads share it.
//!
//! Backend: gilrs 0.11.2 ([`gilrs_backend`]). On Windows the default `wgi` feature uses
//! Windows Gaming Input, which per gilrs' README "requires an in focus window to be
//! associated with the process to receive events"; the `xinput` feature (build with
//! `--no-default-features --features xinput`) uses XInput instead. The two are mutually
//! exclusive in gilrs-core (`platform/mod.rs`).
#![warn(missing_docs)]
mod axis;
mod bindings;
mod button;
mod controller_backend;
mod controller_service;
mod device;
mod device_id;
mod device_info;
mod diagnostics;
mod event;
mod input_snapshot;
mod problems;
mod raw_event;
mod worker;

#[cfg(feature = "backend")]
pub mod gilrs_backend;
pub mod layout;
pub mod router;
pub mod synthetic;

pub use axis::Axis;
pub use bindings::ActionBindings;
pub use button::Button;
pub use controller_backend::ControllerBackend;
pub use controller_service::{ControllerService, QUEUE, WAIT};
pub use device::Device;
pub use device_id::DeviceId;
pub use device_info::DeviceInfo;
pub use diagnostics::Diagnostics;
pub use event::{Event, EventKind};
pub use input_snapshot::InputSnapshot;
pub use raw_event::RawEvent;
