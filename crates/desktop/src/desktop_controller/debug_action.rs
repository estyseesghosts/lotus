//! Debug actions the inspector can dispatch.

use lotus_protocol::debug::DebugCommand;

use super::DrawArtifact;

#[derive(Clone, Debug)]
pub enum DebugAction {
    Native(DebugCommand),
    PatchMemory(DebugCommand, Vec<u8>),
    ScanAt(DebugCommand, u64),
    KernelAt(DebugCommand, u32, u32),
    CompareGpuDraws { a: DrawArtifact, b: DrawArtifact },
    PreviewGpuTexture { draw: DrawArtifact, resource: usize },
}
