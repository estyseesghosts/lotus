//! GDB actions the window can request for a session.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// A GDB action requested from the window.
pub enum GdbAction {
    /// Start the listener.
    Start {
        /// Port to listen on; 0 picks one.
        port: u16,
    },
    /// Stop the listener.
    Stop,
    /// Report its state.
    Status,
}
