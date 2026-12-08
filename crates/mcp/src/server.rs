//! MCP tools over a shared [`Supervisor`].
//!
//! The same server runs headless (`lotus-mcp`) or inside the desktop
//! (`lotus-desktop --mcp`); both frontends then drive the same sessions with
//! the same tools. Every per-session tool takes the session ID, so sessions
//! are addressed independently and run concurrently.
use lotus_session::native_session::InputState;
use lotus_session::supervisor::investigations;
use lotus_session::supervisor::{Artifact, SessionKind, Supervisor};
use lotus_session::telemetry::{Actor, GUEST_REFRESH_HZ};
use rmcp::model::{
    CallToolResult, ContentBlock, ListResourcesResult, ReadResourceRequestParams,
    ReadResourceResponse, ReadResourceResult, Resource, ResourceContents,
};
use rmcp::ErrorData;

mod investigations;
mod lotus_server;
mod resources;
mod workspace;

use crate::tool_arguments::{
    AdvanceArgs, CaptureImageArgs, ControlArgs, ControlOperation, CreateArgs, DebugArgs, GdbArgs,
    GdbOperation, InputArgs, InputPresetArgs, InputPresetOperation, InvestigationArgs,
    InvestigationOperation, KindArg, LoadArgs, MemoryArgs, PinArtifactArgs, RecordTestArgs,
    RegistersArgs, RegressionHistoryArgs, RegressionHistoryOperation, ReleaseArtifactsArgs,
    RestoreInvestigationBreakpointArgs, SessionArgs, SettingsArgs, SettingsChangeArgs,
    SettingsOperation, SettingsSchemaArgs, WorkspaceArgs,
};

pub(crate) use lotus_server::{json, tool_result, unconfigured_host};
pub use lotus_server::{record_test_operation, Frontend, LotusServer};
