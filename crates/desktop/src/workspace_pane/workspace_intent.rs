//! What the workspace pane asks of its window. Guest-input publishing
//! stays direct (the pane holds the controller handle in its input);
//! selection and error-bar decisions travel as intents.

use crate::desktop_controller::Command;

/// One request from the workspace pane to its window.
#[derive(Clone)]
pub(crate) enum WorkspaceIntent {
    /// A controller command (workspace operation, select, inspect).
    Controller(Command),
    /// The measured visible session set for the capture scheduler.
    VisibleSessions(Vec<String>),
    /// Toggle the floating tile inspector for this session.
    ToggleTileInspector(String),
    /// A user-visible error the pane cannot post itself.
    ReportError(String),
    /// The keyboard/focused console changed with an acknowledgement.
    FocusedConsoleChanged(Option<String>),
}
