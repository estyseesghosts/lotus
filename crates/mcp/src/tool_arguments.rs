//! Typed arguments for every MCP tool.

use lotus_session::investigation::{InvestigationDetails, SessionReference};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Arguments of `lotus_investigation`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InvestigationArgs {
    /// Read or change the record.
    pub operation: InvestigationOperation,
}

/// Arguments of `lotus_regression_history`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RegressionHistoryArgs {
    /// Which history query.
    pub operation: RegressionHistoryOperation,
}

/// Regression-history query.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum RegressionHistoryOperation {
    /// Every saved comparison.
    List,
    /// One saved comparison by ID.
    Detail {
        /// Comparison ID.
        id: String,
    },
    /// Compare two saved revisions.
    Compare {
        /// Baseline revision ID.
        baseline: String,
        /// Candidate revision ID.
        candidate: String,
    },
}

/// Arguments of `lotus_record_test`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordTestArgs {
    /// Session to record.
    pub session: String,
    /// What to do.
    pub operation: RecordTestOperation,
}

/// One guest memory value a mark keeps as a `memory` assertion.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordTestRead {
    /// Guest address.
    pub address: u32,
    /// 1, 2 or 4 bytes, little-endian. Default 4.
    #[serde(default = "default_read_width")]
    pub width: u8,
}

fn default_read_width() -> u8 {
    4
}

/// A screen rectangle a mark hashes by itself, in native pixels from the top-left.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordTestRegion {
    /// `top` (400x240) or `bottom` (320x240).
    pub screen: String,
    /// Left edge in native pixels.
    pub x: u32,
    /// Top edge in native pixels.
    pub y: u32,
    /// Region width.
    pub width: u32,
    /// Region height.
    pub height: u32,
}

/// Recording action.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum RecordTestOperation {
    /// Reload the session's content and record from frame 0.
    Start,
    /// Pause at a frame boundary, keep both screen hashes, these regions' hashes and these
    /// values, and resume.
    Mark {
        /// Mark label.
        label: String,
        /// Memory values to keep.
        #[serde(default)]
        memory: Vec<RecordTestRead>,
        /// Regions to hash.
        #[serde(default)]
        regions: Vec<RecordTestRegion>,
    },
    /// End the recording at the current frame; the session stays paused.
    Stop,
    /// Current recording state.
    Status,
    /// Throw the recording away.
    Discard,
    /// Write `recorded-tests/<name>/scenario.yaml` and `manifest.json` under the storage
    /// root. `stop_frame` trims the end; `omit_marks` drops marks by index;
    /// `omit_screen_hashes` keeps only the region and memory assertions of those marks;
    /// `assertions` are extra version 2 scenario assertions.
    Export {
        /// Export name; the directory under `recorded-tests/`.
        name: String,
        /// Frame to trim the recording at.
        #[serde(default)]
        stop_frame: Option<u64>,
        /// Mark indices whose screen hashes are dropped.
        #[serde(default)]
        omit_marks: Vec<usize>,
        /// Mark indices whose screen hashes are the only assertions kept.
        #[serde(default)]
        omit_screen_hashes: Vec<usize>,
        /// Extra version 2 scenario assertions.
        #[serde(default)]
        assertions: Vec<serde_json::Value>,
    },
}

/// Arguments for restoring a saved breakpoint.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RestoreInvestigationBreakpointArgs {
    /// Investigation ID.
    pub id: String,
    /// Revision the caller saw.
    pub expected_revision: u64,
    /// Zero-based position in the saved record's breakpoints.
    pub index: usize,
    /// Session creation to restore into.
    pub target: SessionReference,
}

/// A CiTrace event range inside an exported bundle.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EvidenceTraceSlice {
    /// URI of a CiTrace capture saved in the investigation's traces.
    pub uri: String,
    /// Zero-based event index in the CiTrace stream.
    pub offset: u32,
    /// Number of events requested, from 1 to 128. The final slice may be shorter.
    pub limit: u32,
}

/// Investigation action.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum InvestigationOperation {
    /// List saved investigations by ID, title and revision.
    List,
    /// Read a saved record and its reference status. Omit ID for the attached record.
    Get {
        /// Investigation ID; the attached record when omitted.
        id: Option<String>,
    },
    /// Select a saved investigation for this connection and return its current view.
    Attach {
        /// Investigation to select.
        id: String,
    },
    /// Clear this connection's selection.
    Detach,
    /// Save a new investigation. Requires host control.
    Create {
        /// Metadata for the new record.
        details: Box<InvestigationDetails>,
    },
    /// Archive evidence from the expected revision. Select up to two saved screenshot URIs.
    Export {
        /// Investigation to export.
        id: String,
        /// Revision the caller saw.
        expected_revision: u64,
        /// Saved screenshot URIs to include, at most two.
        #[serde(default)]
        screenshots: Vec<String>,
        /// Select up to two distinct saved CiTrace captures and event ranges.
        #[serde(default)]
        trace_slices: Vec<EvidenceTraceSlice>,
        /// Include a host-approved scenario with a pinned content hash. Review its free-text
        /// fields before sharing the bundle. Original fixture paths are removed.
        #[serde(default)]
        replay_scenario: Option<String>,
        /// Opt in only after reviewing all notes and relative source paths for sensitive data.
        #[serde(default)]
        include_notes: bool,
    },
    /// Read a bundle by its SHA-256 ID, including selected PNG images.
    Bundle {
        /// Bundle ID (its SHA-256).
        bundle: String,
    },
    /// Read the JSON metadata and Markdown summary of a saved bundle.
    Summary {
        /// Bundle ID (its SHA-256).
        bundle: String,
    },
    /// Replace details if the revision still matches. Requires host control.
    Update {
        /// Investigation to update.
        id: String,
        /// Revision the caller saw.
        expected_revision: u64,
        /// New metadata.
        details: Box<InvestigationDetails>,
    },
}

/// Where a setting is set (`lotus_settings::Scope`).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SettingsScope {
    /// Host configuration and the desktop window.
    Global,
    /// A card's primary session.
    Primary,
    /// A running secondary session.
    SecondaryRuntime,
}

impl From<SettingsScope> for lotus_settings::Scope {
    fn from(scope: SettingsScope) -> Self {
        match scope {
            SettingsScope::Global => Self::Global,
            SettingsScope::Primary => Self::Primary,
            SettingsScope::SecondaryRuntime => Self::SecondaryRuntime,
        }
    }
}

/// Saved global defaults, a primary card's saved overrides, or a running session.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "target", rename_all = "snake_case", deny_unknown_fields)]
pub enum SettingsTargetArg {
    /// The saved global defaults.
    Global,
    /// A primary card's saved overrides.
    Card {
        /// Card ID.
        card: String,
    },
    /// A running session's runtime overrides.
    Session {
        /// Session ID.
        session: String,
    },
}

impl From<SettingsTargetArg> for lotus_session::supervisor::SettingsTarget {
    fn from(target: SettingsTargetArg) -> Self {
        match target {
            SettingsTargetArg::Global => Self::Global,
            SettingsTargetArg::Card { card } => Self::Card { card },
            SettingsTargetArg::Session { session } => Self::Session { session },
        }
    }
}

/// Arguments of `lotus_settings`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsArgs {
    /// Where to read.
    pub target: SettingsTargetArg,
}

/// Settings action.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SettingsOperation {
    /// Save (global, card) or apply now (secondary session) `key` = `value`.
    Set,
    /// Remove the override of `key`, resuming inheritance.
    Unset,
    /// Remove every override of the target.
    Reset,
}

/// Arguments of `lotus_settings_change`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsChangeArgs {
    /// Where to change.
    pub target: SettingsTargetArg,
    /// What to do.
    pub operation: SettingsOperation,
    /// Registry key, e.g. `cpu_clock_percentage`; required for set and unset.
    #[serde(default)]
    pub key: Option<String>,
    /// JSON value checked against the registry type and bounds; required for set.
    #[serde(default)]
    pub value: Option<serde_json::Value>,
}

/// Preset-library action.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InputPresetOperation {
    /// Builtin and saved presets, with files that could not be read.
    List,
    /// One preset's JSON (`name`).
    Export,
    /// Save exported JSON (`json`); a taken name gets a `-N` suffix.
    Import,
    /// Copy `name` (builtin or saved) to `to`.
    Duplicate,
    /// Rename saved preset `name` to `to`.
    Rename,
    /// Delete saved preset `name`.
    Delete,
}

/// Arguments of `lotus_input_preset`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InputPresetArgs {
    /// What to do.
    pub operation: InputPresetOperation,
    /// Preset name for export, duplicate, rename and delete.
    #[serde(default)]
    pub name: Option<String>,
    /// New name for duplicate and rename: 1-32 of a-z, 0-9, `-`, `_`.
    #[serde(default)]
    pub to: Option<String>,
    /// Exported preset for import.
    #[serde(default)]
    pub json: Option<String>,
}

/// Arguments of `lotus_settings_schema`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsSchemaArgs {
    /// Only settings settable at this scope; omitted lists every setting.
    #[serde(default)]
    pub scope: Option<SettingsScope>,
}

/// Arguments of `lotus_validate_scenario`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ValidateScenarioArgs {
    /// Host-approved scenario handle; never a filesystem path.
    pub path: String,
}

/// Persistence of a new session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum KindArg {
    /// Mounts a persistent card; guest SD/NAND writes are kept.
    Primary,
    /// Disposable: empty, or a copy of `card`; writes are discarded on stop.
    #[default]
    Secondary,
}

/// Arguments of `lotus_create`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateArgs {
    /// Defaults to `secondary`.
    #[serde(default)]
    pub kind: KindArg,
    /// Primary: card to mount (created if new). Secondary: card to copy, or omit for empty.
    #[serde(default)]
    pub card: Option<String>,
    /// Approved content handle to load paused; omit to create an idle session.
    #[serde(default)]
    pub asset: Option<String>,
}

/// Arguments naming one session.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionArgs {
    /// Session ID.
    pub session: String,
}

/// Arguments of `lotus_capture_image`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CaptureImageArgs {
    /// Session ID.
    pub session: String,
    /// Integer scale from 1 to 4. Omit for native screen dimensions.
    #[schemars(range(min = 1, max = 4))]
    pub scale: Option<u32>,
}

/// Arguments of `lotus_load`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LoadArgs {
    /// Session ID.
    pub session: String,
    /// Approved content handle from `lotus_status`.
    pub asset: String,
}

/// Arguments of `lotus_advance`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AdvanceArgs {
    /// Session ID.
    pub session: String,
    /// Frames to advance, 1-600.
    pub frames: u16,
}

/// Session control action.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ControlOperation {
    /// Run continuously until paused; returns immediately.
    Run,
    /// Pause the running session.
    Pause,
    /// Reset the guest.
    Reset,
    /// End the session. A secondary's guest data is deleted.
    Stop,
}

/// Arguments of `lotus_control`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ControlArgs {
    /// Session ID.
    pub session: String,
    /// What to do.
    pub operation: ControlOperation,
}

/// Arguments of `lotus_memory`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemoryArgs {
    /// Session ID.
    pub session: String,
    /// Guest address to read from.
    pub address: u32,
    /// Bytes to read, at most one page.
    pub length: u16,
}

/// Arguments of `lotus_registers`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RegistersArgs {
    /// Session ID.
    pub session: String,
    /// CPU core, 0 by default; checked against the active core count.
    #[serde(default)]
    pub core: u32,
}

/// Arguments of `lotus_input`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InputArgs {
    /// Session ID.
    pub session: String,
    /// Input owner; `live` for the person at the window.
    pub owner: String,
    /// Pressed buttons in `NativeButton` bit order.
    pub buttons: u32,
    /// Touch x in bottom-screen pixels.
    pub x: u16,
    /// Touch y in bottom-screen pixels.
    pub y: u16,
    /// Whether the touchscreen is pressed.
    pub touch: bool,
    /// Circle Pad `[x, y]`, each -1..=1, x right, y up. Omitted means centred.
    #[serde(default)]
    pub circle_pad: [f32; 2],
    /// C-stick `[x, y]` (New 3DS), same convention. Omitted means centred.
    #[serde(default)]
    pub c_stick: [f32; 2],
}

/// Typed debug operations, with limits checked by the shared session API.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DebugArgs {
    /// Session ID.
    pub session: String,
    /// Command to run, with its limits checked by the session API.
    pub command: lotus_protocol::debug::DebugCommand,
}

/// GDB server action.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GdbOperation {
    /// Start the server and return its port.
    Start,
    /// Stop the server.
    Stop,
    /// Current server state.
    Status,
}

/// Arguments of `lotus_gdb`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GdbArgs {
    /// Session ID.
    pub session: String,
    /// What to do.
    pub operation: GdbOperation,
    /// Port to listen on; 0 picks one.
    #[serde(default)]
    pub port: u16,
}

/// Arguments of `lotus_release_artifacts`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReleaseArtifactsArgs {
    /// `lotus://artifact/...` URIs; all must be catalogued or none is released.
    pub uris: Vec<String>,
}

/// Arguments of `lotus_pin_artifact`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PinArtifactArgs {
    /// Artifact URI to pin or unpin.
    pub uri: String,
    /// True keeps the artifact until released; false makes it evictable again.
    pub pinned: bool,
}

/// `lotus_workspace` (lotus#72): read or change what the LOTUS window shows. Mirrors
/// `lotus_session::workspace::Operation`, which has no JSON schema of its own.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceArgs {
    /// Read or change the workspace.
    pub operation: WorkspaceOperation,
    /// Refuse the change unless the workspace is still at this revision (from `get` or
    /// `lotus_status.workspace`), so a newer change by the person is never overwritten.
    #[serde(default)]
    pub expected_revision: Option<u64>,
}

/// Split direction argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AxisArg {
    /// Follow the window's aspect ratio.
    Auto,
    /// First tile left, second right.
    Horizontal,
    /// First tile on top, second below.
    Vertical,
}

/// Screen arrangement argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScreensArg {
    /// Follow the tile's shape.
    Auto,
    /// Top above bottom.
    Stacked,
    /// Top left of bottom.
    SideBySide,
}

/// Tile argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ViewportArg {
    /// The first tile.
    First,
    /// The second tile.
    Second,
}

/// Workspace action.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkspaceOperation {
    /// Current revision, layout, focused viewport and split defaults. Read-only.
    Get,
    /// Show two different sessions together. Unset fields keep the current split's value,
    /// or the saved defaults. Ratio is the first tile's share, 0.2 to 0.8.
    Tile {
        /// Session ID in the first tile.
        first: String,
        /// Session ID in the second tile.
        second: String,
        /// Split direction; the current one when unset.
        #[serde(default)]
        axis: Option<AxisArg>,
        /// First tile's share; the current one when unset.
        #[serde(default)]
        ratio: Option<f32>,
        /// Screen arrangement per tile; the current one when unset.
        #[serde(default)]
        screens: Option<[ScreensArg; 2]>,
    },
    /// Show one session alone; the other tile's session returns to the sidebar.
    Single {
        /// Session ID to show alone.
        session: String,
    },
    /// Leave a split, keeping `keep` (default: the first tile).
    Untile {
        /// Session to keep; the first tile when unset.
        #[serde(default)]
        keep: Option<String>,
    },
    /// Exchange the two tiles' sessions.
    Swap,
    /// Change the split direction.
    SetAxis {
        /// New split direction.
        axis: AxisArg,
    },
    /// Change the first tile's share.
    SetRatio {
        /// New ratio.
        ratio: f32,
    },
    /// Change one tile's screen arrangement.
    SetScreenLayout {
        /// Tile whose screens change.
        viewport: ViewportArg,
        /// New screen arrangement.
        screens: ScreensArg,
    },
    /// Which tile receives the window's keyboard input.
    FocusViewport {
        /// Tile that receives input.
        viewport: ViewportArg,
    },
}

impl From<AxisArg> for lotus_session::workspace::Axis {
    fn from(axis: AxisArg) -> Self {
        match axis {
            AxisArg::Auto => Self::Auto,
            AxisArg::Horizontal => Self::Horizontal,
            AxisArg::Vertical => Self::Vertical,
        }
    }
}

impl From<ScreensArg> for lotus_session::workspace::ScreenLayout {
    fn from(screens: ScreensArg) -> Self {
        match screens {
            ScreensArg::Auto => Self::Auto,
            ScreensArg::Stacked => Self::Stacked,
            ScreensArg::SideBySide => Self::SideBySide,
        }
    }
}

impl From<ViewportArg> for lotus_session::workspace::Viewport {
    fn from(viewport: ViewportArg) -> Self {
        match viewport {
            ViewportArg::First => Self::First,
            ViewportArg::Second => Self::Second,
        }
    }
}

impl WorkspaceOperation {
    /// The workspace change, or `None` for `get`.
    #[must_use]
    pub fn change(self) -> Option<lotus_session::workspace::Operation> {
        use lotus_session::workspace::Operation;
        Some(match self {
            Self::Get => return None,
            Self::Tile {
                first,
                second,
                axis,
                ratio,
                screens,
            } => Operation::Tile {
                first,
                second,
                axis: axis.map(Into::into),
                ratio,
                screens: screens.map(|pair| pair.map(Into::into)),
            },
            Self::Single { session } => Operation::Single { session },
            Self::Untile { keep } => Operation::Untile { keep },
            Self::Swap => Operation::Swap,
            Self::SetAxis { axis } => Operation::SetAxis { axis: axis.into() },
            Self::SetRatio { ratio } => Operation::SetRatio { ratio },
            Self::SetScreenLayout { viewport, screens } => Operation::SetScreenLayout {
                viewport: viewport.into(),
                screens: screens.into(),
            },
            Self::FocusViewport { viewport } => Operation::FocusViewport {
                viewport: viewport.into(),
            },
        })
    }
}
