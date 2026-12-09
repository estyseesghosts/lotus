//! Operating-system interfaces the session layer needs.
//!
//! Each leaf wraps one OS facility behind a safe interface. Keeping them here
//! instead of inside the business modules that use them leaves one audit
//! surface for the crate's unsafe code.

#[cfg(not(windows))]
mod shared_memory_stub;
#[cfg(windows)]
mod windows_shared_memory;

#[cfg(not(windows))]
pub(crate) use shared_memory_stub::Mapping;
#[cfg(windows)]
pub(crate) use windows_shared_memory::Mapping;
