//! Status of one debug request.

use std::io;

use super::Arc;
use super::DebugImage;
use super::Inspection;

#[derive(Clone, Debug)]
pub enum DebugStatus {
    Running,
    Finished {
        view: Arc<Inspection>,
        image: Option<Arc<DebugImage>>,
    },
    Failed {
        kind: io::ErrorKind,
        message: String,
    },
    Cancelled {
        dispatched: bool,
    },
    Expired,
}
