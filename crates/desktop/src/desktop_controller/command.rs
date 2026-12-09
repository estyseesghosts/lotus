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
    /// Start a new session.
    Create {
        /// Primary card or secondary scratch.
        kind: SessionKind,
        /// Approved content to load paused, if any.
        asset: Option<String>,
    },
    /// Approved content for a console captured when the Load menu opened.
    Load {
        /// Console captured when the menu opened.
        target: SessionTarget,
        /// Approved content handle.
        asset: String,
    },
    /// A file the person picked; approved for this host, then loaded into the
    /// console captured by the panel, or a new parentless secondary.
    OpenFile {
        /// Captured console, or a new session.
        target: OpenTarget,
        /// Picked file path.
        path: PathBuf,
    },
    /// Select a session in the window.
    Select(String),
    /// Point the inspector at one tile's session without selecting it (lotus#71); `None`
    /// returns it to the selection. Ignored unless that session is shown in a split.
    Inspect(Option<String>),
    /// Run a debug command for one session.
    DebugAt {
        /// Session to debug.
        target: SessionTarget,
        /// Panel the request belongs to.
        panel: Panel,
        /// Command to run.
        command: DebugCommand,
    },
    /// Write guest memory and keep the original bytes.
    PatchMemory {
        /// Session to write.
        target: SessionTarget,
        /// Write to run.
        command: DebugCommand,
        /// Bytes to restore when the write is refused.
        original: Vec<u8>,
    },
    /// Run a memory scan for one session.
    ScanAt {
        /// Session to scan.
        target: SessionTarget,
        /// Scan command.
        command: DebugCommand,
        /// Scan generation it belongs to.
        generation: u64,
    },
    /// Run a kernel command for one process and thread.
    KernelAt {
        /// Session to query.
        target: SessionTarget,
        /// Process ID.
        process: u32,
        /// Thread ID.
        thread: u32,
        /// Command to run.
        command: DebugCommand,
    },
    /// Compare two captured GPU draws.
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
    /// Cancel a pending debug request by ID.
    CancelDebug(u64),
    /// Run a GDB action for one session.
    Gdb {
        /// Session the listener belongs to.
        target: SessionTarget,
        /// What to do.
        action: GdbAction,
    },
    /// Open a trace file.
    OpenTrace {
        /// Trace file to open.
        path: PathBuf,
    },
    /// Export one artifact to a file.
    ExportTrace {
        /// Session that owns the artifact.
        target: SessionTarget,
        /// Artifact URI to export.
        uri: String,
        /// Destination path.
        path: PathBuf,
    },
    /// Resume a session.
    Play(String),
    /// Pause it.
    Pause(String),
    /// Advance one frame and stay paused.
    Step(String),
    /// Reset the guest.
    Reset(String),
    /// Stop the session.
    Stop(String),
    /// Abort the worker.
    Abort(String),
    /// A layout change through the shared workspace (lotus#67), committed before it returns.
    Workspace(lotus_session::workspace::Operation),
    /// As [`Command::Workspace`], refused if the workspace is no longer at this revision
    /// (a drag-and-drop started on an older layout, lotus#68).
    WorkspaceAt(lotus_session::workspace::Operation, u64),
    /// How the window resolved `Auto` for a split (lotus#69); display only.
    WorkspaceResolved(lotus_session::workspace::Resolved),
}
