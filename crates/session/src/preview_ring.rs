//! Read side of the worker's shared-memory live preview ring (worker `preview` method,
//! `ctr_worker/frames.h` `PreviewRing`). Windows only: the worker creates a pagefile-backed
//! named section and the host maps it read-only. The worker writes a slot only while
//! answering `preview`, and the host copies it before its next request to that worker
//! (the session's command lock serializes both), so a slot is never read while written.
//! Every read still checks the slot's LTRF header against the lease.

#[cfg(not(windows))]
mod platform_stub;
#[cfg(windows)]
mod platform_windows;
mod preview_ring;

pub(crate) use preview_ring::{header, validate, HEADER};
pub(crate) use preview_ring::{PreviewReply, WorkerPreviewStats};

#[cfg(not(windows))]
pub(crate) use platform_stub::Mapping;
#[cfg(windows)]
pub(crate) use platform_windows::Mapping;
