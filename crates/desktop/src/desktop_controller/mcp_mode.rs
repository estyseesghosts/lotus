/// Whether the window also serves MCP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpMode {
    /// MCP server disabled.
    Off,
    /// Explicitly isolated: one stdio client, its own supervisor.
    Stdio,
    /// The shared desktop host: a window plus one local transport for many clients.
    Shared,
}
