//! A decoded debug image attached to a finished debug request.

use super::Arc;
use super::SessionTarget;

#[derive(Debug)]
pub struct DebugImage {
    pub target: SessionTarget,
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
