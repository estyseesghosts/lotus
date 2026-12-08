//! Worker capability advertisement.
//!
//! Capabilities are reported by the worker at handshake. They must be
//! generated from actual build flags and runtime checks, never from what the
//! protocol crate would like the worker to support. [`feature`] names the
//! optional control features a worker may list.

pub mod feature;

mod capabilities;

pub use capabilities::{Capabilities, ConsoleModel, FeatureMap, Features, RenderBackend};
