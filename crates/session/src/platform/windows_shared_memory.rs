//! Read-only view of one worker's pagefile-backed preview ring section.
//!
//! This wraps an OS facility, not application logic: `OpenFileMappingW`,
//! `MapViewOfFile`, `UnmapViewOfFile` and `CloseHandle` have no safe binding in
//! our dependencies (`windows-sys` exposes the raw FFI), so calling them
//! requires `unsafe`. Performance is not the reason for the wrapper: the calls
//! run once per mapping, and the mapped view is then read as an ordinary
//! slice. Keeping them in this leaf gives the unsafe code one audit surface
//! and `preview_ring` a safe `Mapping`.

use std::io;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Memory::{
    MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS,
};

/// A read-only view of one worker's ring.
pub struct Mapping {
    pub name: String,
    handle: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
}

impl std::fmt::Debug for Mapping {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mapping")
            .field("name", &self.name)
            .field("len", &self.len)
            .finish_non_exhaustive()
    }
}

// The view is read-only memory owned by this value; it is only read through `bytes`.
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}

impl Mapping {
    pub fn open(name: &str, len: usize) -> io::Result<Self> {
        if !name.starts_with(r"Local\lotus-ctr-") {
            return Err(io::Error::other("unexpected preview mapping name"));
        }
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        // SAFETY: `wide` is NUL-terminated; a null handle is checked.
        let handle = unsafe { OpenFileMappingW(FILE_MAP_READ, 0, wide.as_ptr()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: valid section handle; mapping fails if `len` exceeds the section.
        let view = unsafe { MapViewOfFile(handle, FILE_MAP_READ, 0, 0, len) };
        if view.Value.is_null() {
            let error = io::Error::last_os_error();
            // SAFETY: handle came from OpenFileMappingW above.
            unsafe { CloseHandle(handle) };
            return Err(error);
        }
        Ok(Self {
            name: name.to_string(),
            handle,
            view,
            len,
        })
    }

    pub fn size(&self) -> usize {
        self.len
    }

    pub fn bytes(&self, offset: usize, len: usize) -> &[u8] {
        assert!(offset.checked_add(len).is_some_and(|end| end <= self.len));
        // SAFETY: bounds checked against the mapped length; the view lives as long as self.
        unsafe { std::slice::from_raw_parts(self.view.Value.cast::<u8>().add(offset), len) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: both came from a successful open and are released once.
        unsafe {
            UnmapViewOfFile(self.view);
            CloseHandle(self.handle);
        }
    }
}
