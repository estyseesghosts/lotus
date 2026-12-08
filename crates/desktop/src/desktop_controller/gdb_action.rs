//! GDB actions the window can request for a session.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GdbAction {
    Start { port: u16 },
    Stop,
    Status,
}
