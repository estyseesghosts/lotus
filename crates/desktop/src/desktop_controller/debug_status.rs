//! Status of one debug request.

use std::io;

use super::Arc;
use super::DebugImage;
use super::Inspection;

#[derive(Clone, Debug)]
/// Status of one debug request.
pub enum DebugStatus {
    /// The worker has not answered yet.
    Running,
    /// The worker answered.
    Finished {
        /// Decoded reply.
        view: Arc<Inspection>,
        /// Rendered image, for image replies.
        image: Option<Arc<DebugImage>>,
    },
    /// The request failed.
    Failed {
        /// I/O error kind.
        kind: io::ErrorKind,
        /// Error text.
        message: String,
    },
    /// The request was cancelled.
    Cancelled {
        /// Whether it had reached the worker.
        dispatched: bool,
    },
    /// Its target or epoch is gone.
    Expired,
}
