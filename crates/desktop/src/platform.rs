//! Operating-system interfaces the desktop layer needs.
//!
//! Each leaf wraps one OS facility behind a safe interface. Keeping them here
//! instead of inside the business modules that use them leaves one audit
//! surface for the crate's unsafe code.

pub(crate) mod process_identity;
#[cfg(windows)]
pub mod window_visibility;
