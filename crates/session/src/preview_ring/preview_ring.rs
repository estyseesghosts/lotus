//! Preview lease and reply types, and the lease/header checks against
//! the native screen geometry.

use std::io;

use serde::Deserialize;

/// Bytes of one slot's LTRF header (same layout as the capture files).
pub(crate) const HEADER: usize = 32;

#[derive(Debug, Clone, Deserialize)]
pub struct PreviewLease {
    pub screen: String,
    pub offset: usize,
    pub epoch: u64,
    pub sequence: u64,
    pub slot: u64,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: String,
    pub orientation: String,
    pub bytes: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PreviewReply {
    pub name: String,
    pub bytes: usize,
    pub frames: Vec<PreviewLease>,
    /// Presented frame the pixels belong to (Vulkan may return the previous request's).
    pub frame: u64,
    pub current_frame: u64,
    pub current_epoch: u64,
    /// False when a running Vulkan worker had no newer completed readback and answered with
    /// its last slot again (lotus#25); absent from older workers, which always copy.
    #[serde(default = "fresh")]
    pub new_frame: bool,
    /// Worker preview counters (`frames.h` `PreviewRing::Stats`); absent from older workers.
    #[serde(default)]
    pub stats: Option<WorkerPreviewStats>,
}

fn fresh() -> bool {
    true
}

/// Cumulative preview counters of one worker process.
#[derive(Debug, Clone, Default, Deserialize, serde::Serialize, PartialEq, Eq)]
pub struct WorkerPreviewStats {
    pub requests: u64,
    /// Requests answered with the previous slot.
    pub reused: u64,
    /// Screen pairs read back from the GPU.
    pub readbacks: u64,
    /// Requests that submitted no readback because every staging slot was still in flight.
    pub skipped_busy: u64,
    /// GPU waits, which happen only for paused requests.
    pub gpu_waits: u64,
    pub gpu_wait_ns: u64,
    pub copied_bytes: u64,
}

/// Checks a lease against the native screen geometry and the ring size.
pub(crate) fn validate(lease: &PreviewLease, ring_bytes: usize) -> io::Result<()> {
    let width = match lease.screen.as_str() {
        "top" => 400,
        "bottom" => 320,
        _ => 0,
    };
    let end = lease
        .offset
        .checked_add(HEADER)
        .and_then(|at| at.checked_add(lease.bytes));
    if width == 0
        || lease.width != width
        || lease.height != 240
        || lease.stride != lease.width * 4
        || lease.bytes != (lease.stride * lease.height) as usize
        || lease.format != "bgra8"
        || lease.orientation != "top_left_row_major"
        || end.is_none_or(|end| end > ring_bytes)
    {
        return Err(io::Error::other("invalid preview lease"));
    }
    Ok(())
}

/// The 32-byte header the worker writes before each screen's pixels.
#[must_use]
pub(crate) fn header(lease: &PreviewLease) -> [u8; HEADER] {
    let mut out = [0u8; HEADER];
    out[..4].copy_from_slice(b"LTRF");
    out[4..8].copy_from_slice(&1u32.to_le_bytes());
    out[8..16].copy_from_slice(&lease.epoch.to_le_bytes());
    out[16..24].copy_from_slice(&lease.sequence.to_le_bytes());
    out[24..28].copy_from_slice(&lease.width.to_le_bytes());
    out[28..32].copy_from_slice(&lease.height.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lease(screen: &str, width: u32, offset: usize) -> PreviewLease {
        PreviewLease {
            screen: screen.into(),
            offset,
            epoch: 3,
            sequence: 7,
            slot: 1,
            width,
            height: 240,
            stride: width * 4,
            format: "bgra8".into(),
            orientation: "top_left_row_major".into(),
            bytes: (width * 240 * 4) as usize,
        }
    }

    #[test]
    fn leases_must_fit_the_ring_and_native_geometry() {
        let ring = 3 * (2 * HEADER + 400 * 240 * 4 + 320 * 240 * 4);
        assert!(validate(&lease("top", 400, 0), ring).is_ok());
        assert!(validate(&lease("bottom", 320, ring - HEADER - 320 * 240 * 4), ring).is_ok());
        assert!(validate(&lease("bottom", 320, ring - 10), ring).is_err());
        assert!(validate(&lease("bottom", 320, usize::MAX - 4), ring).is_err());
        assert!(validate(&lease("top", 320, 0), ring).is_err());
        let mut scaled = lease("top", 400, 0);
        scaled.format = "rgba8".into();
        assert!(validate(&scaled, ring).is_err());
        let header = header(&lease("top", 400, 0));
        assert_eq!(&header[..4], b"LTRF");
        assert_eq!(u64::from_le_bytes(header[8..16].try_into().unwrap()), 3);
    }
}
