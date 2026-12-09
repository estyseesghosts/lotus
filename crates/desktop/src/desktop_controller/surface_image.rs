//! Decode the surface image a `Surface` reply carries.

use std::io;

use serde_json::Value;

use super::DebugCancellation;
use super::DebugImage;
use super::SessionTarget;

/// Decode the surface image a `Surface` reply carries, if it has usable bounds.
pub(super) fn surface_image(
    service: &lotus_session::supervisor::AssetService,
    target: &SessionTarget,
    value: &Value,
    cancellation: &DebugCancellation,
) -> io::Result<Option<DebugImage>> {
    if let (Some(uri), Some(width), Some(height)) = (
        value["artifacts"][0]["uri"].as_str(),
        value["width"].as_u64(),
        value["height"].as_u64(),
    ) {
        if width == 0 || height == 0 || width > 1024 || height > 1024 {
            return Err(io::Error::other("invalid surface image bounds"));
        }
        let size = (width * height * 4) as usize;
        let bytes = service.read_debug_artifact(&target.id, uri, size, cancellation)?;
        let pixels = image::RgbaImage::from_raw(width as u32, height as u32, bytes)
            .filter(|pixels| pixels.as_raw().len() == size)
            .ok_or_else(|| io::Error::other("invalid surface image bounds"))?;
        return Ok(Some(DebugImage::new(target, pixels)));
    }
    Ok(None)
}
