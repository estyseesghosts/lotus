//! One typed registry of settings (lotus#50): Azahar worker settings and Lotus-owned ones.
//!
//! The Azahar half is generated: `azahar-inventory.json` is written by
//! `tools/settings_inventory.py` from the pinned workers' `settings_list`
//! (`ctr_worker/debug.h`). It holds each binding's type, stock default, range, choices, apply
//! class per branch and consumer citations. This crate adds what the worker cannot know:
//! intent group, label, scopes, owner and availability, and the Lotus-owned settings of the
//! host configuration and the desktop. CLI, MCP and the desktop read descriptors from here
//! instead of keeping their own bounds and defaults.
//!
//! Keys: Azahar settings keep their worker names (`graphics_api`, `cfg.000a0000`), as host
//! profiles already use them. Lotus settings are `lotus.host.*`, `lotus.desktop.*`, the
//! per-session input layout `lotus.input.*` (lotus#63) and debugger defaults `lotus.debug.*`
//! (lotus#56).
//! One-shot actions (capture a GPU frame, start a trace, set a breakpoint, create a session)
//! are tools, not settings, and are not registered.

#![warn(missing_docs)]
mod azahar;
mod debug_settings;
mod descriptor;
mod drift;
mod input_settings;
mod lotus;
mod registry;
mod setting_error;

pub use descriptor::{
    Apply, Availability, Branch, Descriptor, Group, Kind, Owner, Presentation, Scope, Scopes,
    SETTINGS_BOUNDS_KEY,
};
pub use drift::Drift;
pub use registry::Registry;
pub use setting_error::SettingError;

#[cfg(test)]
mod tests;
