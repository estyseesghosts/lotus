use std::path::PathBuf;

use lotus_protocol::debug::DebugCommand;

use super::DrawArtifact;
use super::GdbAction;
use super::OpenTarget;
use super::Panel;
use super::SessionKind;
use super::SessionTarget;

/// Commands from the window. Each completes asynchronously.
#[derive(Debug, Clone)]
pub enum Command {
    Create {
        kind: SessionKind,
        asset: Option<String>,
    },
    /// Approved content for a console captured when the Load menu opened.
    Load {
        target: SessionTarget,
        asset: String,
    },
    /// A file the person picked; approved for this host, then loaded into the
    /// console captured by the panel, or a new parentless secondary.
    OpenFile {
        target: OpenTarget,
        path: PathBuf,
    },
    Select(String),
    /// Point the inspector at one tile's session without selecting it (lotus#71); `None`
    /// returns it to the selection. Ignored unless that session is shown in a split.
    Inspect(Option<String>),
    DebugAt {
        target: SessionTarget,
        panel: Panel,
        command: DebugCommand,
    },
    PatchMemory {
        target: SessionTarget,
        command: DebugCommand,
        original: Vec<u8>,
    },
    ScanAt {
        target: SessionTarget,
        command: DebugCommand,
        generation: u64,
    },
    KernelAt {
        target: SessionTarget,
        process: u32,
        thread: u32,
        command: DebugCommand,
    },
    CompareGpuDraws {
        a: DrawArtifact,
        b: DrawArtifact,
    },
    PreviewGpuTexture {
        draw: DrawArtifact,
        resource: usize,
    },
    CancelDebug(u64),
    Gdb {
        target: SessionTarget,
        action: GdbAction,
    },
    OpenTrace {
        path: PathBuf,
    },
    ExportTrace {
        target: SessionTarget,
        uri: String,
        path: PathBuf,
    },
    Play(String),
    Pause(String),
    /// Advance one frame and stay paused.
    Step(String),
    Reset(String),
    Stop(String),
    Abort(String),
    /// A layout change through the shared workspace (lotus#67), committed before it returns.
    Workspace(lotus_session::workspace::Operation),
    /// As [`Command::Workspace`], refused if the workspace is no longer at this revision
    /// (a drag-and-drop started on an older layout, lotus#68).
    WorkspaceAt(lotus_session::workspace::Operation, u64),
    /// How the window resolved `Auto` for a split (lotus#69); display only.
    WorkspaceResolved(lotus_session::workspace::Resolved),
}
