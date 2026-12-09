/// MCP link as shown in the window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum McpLink {
    #[default]
    /// Not started.
    Off,
    /// Connected to the shared host.
    Attached,
    /// The link closed.
    Closed,
    /// The shared host serves this window.
    Shared,
}
