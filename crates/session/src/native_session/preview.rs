//! Preview acquisition and metrics: bounded ring reads, capture copies and the
//! per-session preview policy.

use std::fs::{self, File};
use std::io::{self, Read};

use super::Frame;
use super::FrameLease;
use super::Method;
use super::NativeSession;
use super::Path;
use super::SessionState;
use super::Value;

impl NativeSession {
    /// Counters of this session's live previews.
    pub fn preview_metrics(&self) -> &crate::telemetry::PreviewMetrics {
        &self.preview_metrics
    }

    /// Capture both screens at scale 1.
    pub async fn capture(&mut self) -> io::Result<Vec<Frame>> {
        self.capture_scaled(1).await
    }
    /// Capture both screens at `scale` (1-4).
    pub async fn capture_scaled(&mut self, scale: u32) -> io::Result<Vec<Frame>> {
        if !(1..=4).contains(&scale) {
            return Err(io::Error::other("capture scale 1..4"));
        }
        self.preview_metrics.captures += 1;
        let data = self
            .operation(Method::Capture, serde_json::json!({"scale":scale}))
            .await?;
        let leases: Vec<FrameLease> =
            serde_json::from_value(data["frames"].clone()).map_err(io::Error::other)?;
        if leases.len() != 2 {
            return Err(io::Error::other(
                "capture must contain exactly two native screens",
            ));
        }
        leases
            .into_iter()
            .map(|lease| {
                let bgra = self.read_lease(&lease)?;
                Ok(Frame { lease, bgra })
            })
            .collect()
    }

    /// Screens for live display. Uses the worker's shared-memory ring when offered (no disk
    /// writes; on Vulkan possibly the previous request's frame, see `preview_ring`), else an
    /// explicit capture. Also returns the presented frame the pixels belong to, when known.
    /// Frames from an earlier epoch are refused.
    /// Both screens of the newest previewable frame and its number. A running Vulkan worker
    /// never waits for the GPU: it may answer with its previous slot again
    /// ([`Self::preview_metrics`] `fresh` is then false) or, right after a load or reset,
    /// with no frames yet (an empty list).
    pub async fn preview(&mut self) -> io::Result<(Vec<Frame>, Option<u64>)> {
        self.preview_with_policy(false).await
    }

    /// During continuous playback, request a nonblocking preview even between bounded runs.
    pub(crate) async fn preview_with_policy(
        &mut self,
        nonblocking: bool,
    ) -> io::Result<(Vec<Frame>, Option<u64>)> {
        if !self.shared_preview {
            // An explicit capture is always a new, exact frame.
            let frames = self.capture().await?;
            self.preview_metrics.fresh = true;
            return Ok((frames, None));
        }
        let params = if nonblocking {
            serde_json::json!({"nonblocking": true})
        } else {
            Value::Null
        };
        let data = self.operation(Method::Preview, params).await?;
        let reply: crate::preview_ring::PreviewReply =
            serde_json::from_value(data).map_err(io::Error::other)?;
        self.preview_metrics.observe(&reply);
        if reply.frames.is_empty() && !reply.new_frame {
            return Ok((Vec::new(), None));
        }
        if reply.frames.len() != 2 {
            return Err(io::Error::other("preview must contain exactly two screens"));
        }
        if self
            .preview_ring
            .as_ref()
            .is_none_or(|ring| ring.name != reply.name || ring.size() != reply.bytes)
        {
            self.preview_ring = None;
            self.preview_ring = Some(crate::preview_ring::Mapping::open(
                &reply.name,
                reply.bytes,
            )?);
        }
        let ring = self
            .preview_ring
            .as_ref()
            .expect("the preview ring was mapped just above");
        let epoch = self.epoch();
        let mut frames = Vec::with_capacity(2);
        for lease in reply.frames {
            crate::preview_ring::validate(&lease, ring.size())?;
            if lease.epoch != epoch {
                return Err(io::Error::other("preview from an earlier epoch"));
            }
            if ring.bytes(lease.offset, crate::preview_ring::HEADER)
                != crate::preview_ring::header(&lease)
            {
                return Err(io::Error::other("stale or malformed preview slot"));
            }
            let bgra = ring
                .bytes(lease.offset + crate::preview_ring::HEADER, lease.bytes)
                .to_vec();
            frames.push(Frame {
                lease: FrameLease {
                    screen: lease.screen,
                    path: String::new(),
                    epoch: lease.epoch,
                    sequence: lease.sequence,
                    slot: lease.slot,
                    width: lease.width,
                    height: lease.height,
                    stride: lease.stride,
                    format: lease.format,
                    orientation: lease.orientation,
                    bytes: lease.bytes,
                },
                bgra,
            });
        }
        Ok((frames, Some(reply.frame)))
    }

    /// Read the pixels a lease names, checking its identity.
    pub fn read_lease(&self, lease: &FrameLease) -> io::Result<Vec<u8>> {
        if !matches!(
            self.worker.state(),
            SessionState::Paused | SessionState::Running
        ) || self.worker.epoch() != lease.epoch
        {
            return Err(io::Error::other("frame lease invalidated by lifecycle"));
        }
        read_frame(&self.root, lease)
    }
}

fn read_frame(root: &Path, lease: &FrameLease) -> io::Result<Vec<u8>> {
    let expected_width = match lease.screen.as_str() {
        "top" => 400,
        "bottom" => 320,
        _ => 0,
    };
    let expected_path = format!("frames/{}-{}.bgra", lease.screen, lease.sequence % 3);
    let scale = lease.height / 240;
    if expected_width == 0
        || !(1..=4).contains(&scale)
        || lease.width != expected_width * scale
        || lease.height != 240 * scale
        || lease.stride != lease.width * 4
        || lease.bytes != (lease.stride * lease.height) as usize
        || lease.slot != lease.sequence % 3
        || lease.path != expected_path
        || lease.format != "bgra8"
        || lease.orientation != "top_left_row_major"
    {
        return Err(io::Error::other("invalid frame lease"));
    }
    // Bound allocation before reading. The worker is serialized by mutable ownership.
    let path = root.join(expected_path);
    if fs::metadata(&path)?.len() != lease.bytes as u64 + 32 {
        return Err(io::Error::other("invalid frame size"));
    }
    let mut data = Vec::with_capacity(lease.bytes + 32);
    File::open(path)?
        .take(lease.bytes as u64 + 33)
        .read_to_end(&mut data)?;
    let mut expected = Vec::with_capacity(32);
    expected.extend_from_slice(b"LTRF");
    expected.extend_from_slice(&1u32.to_le_bytes());
    expected.extend_from_slice(&lease.epoch.to_le_bytes());
    expected.extend_from_slice(&lease.sequence.to_le_bytes());
    expected.extend_from_slice(&lease.width.to_le_bytes());
    expected.extend_from_slice(&lease.height.to_le_bytes());
    if data.len() != lease.bytes + 32 || data[..32] != expected {
        return Err(io::Error::other("stale or malformed frame slot"));
    }
    Ok(data[32..].to_vec())
}

// MinGW std::filesystem rejects Rust's verbatim canonical path syntax.
