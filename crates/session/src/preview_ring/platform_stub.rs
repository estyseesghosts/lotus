//! Shared-memory previews are Windows only; this stub refuses to open.

use std::io;

/// Workers only offer shared-memory previews on Windows.
#[derive(Debug)]
pub(crate) struct Mapping {
    pub name: String,
}

impl Mapping {
    pub(crate) fn open(_name: &str, _len: usize) -> io::Result<Self> {
        Err(io::Error::other("shared-memory preview is Windows only"))
    }
    pub(crate) fn size(&self) -> usize {
        0
    }
    pub(crate) fn bytes(&self, _offset: usize, _len: usize) -> &[u8] {
        &[]
    }
}
