//! A decoded debug image attached to a finished debug request.

use super::Arc;
use super::SessionTarget;

#[derive(Debug)]
/// A rendered debug image with the target it belongs to.
pub struct DebugImage {
    /// Session and epoch it shows.
    pub target: SessionTarget,
    /// The GPUI image.
    pub pixels: Arc<gpui::RenderImage>,
}

impl DebugImage {
    pub(super) fn new(target: &SessionTarget, pixels: image::RgbaImage) -> Self {
        Self {
            target: target.clone(),
            pixels: Arc::new(gpui::RenderImage::new(vec![image::Frame::new(pixels)])),
        }
    }
}
