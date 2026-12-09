//! Debug actions the inspector can dispatch.

use lotus_protocol::debug::DebugCommand;

use super::DrawArtifact;

#[derive(Clone, Debug)]
/// Debug actions the inspector can dispatch.
pub enum DebugAction {
    /// One protocol command.
    Native(DebugCommand),
    /// Write memory, keeping the bytes to restore.
    PatchMemory(DebugCommand, Vec<u8>),
    /// Scan command tied to a scan generation.
    ScanAt(DebugCommand, u64),
    /// Kernel command for a process and thread.
    KernelAt(DebugCommand, u32, u32),
    /// Compare two captured draws.
    CompareGpuDraws {
        /// First draw.
        a: DrawArtifact,
        /// Second draw.
        b: DrawArtifact,
    },
    /// Preview one texture of a captured draw.
    PreviewGpuTexture {
        /// Draw holding the texture.
        draw: DrawArtifact,
        /// Resource index inside it.
        resource: usize,
    },
}
