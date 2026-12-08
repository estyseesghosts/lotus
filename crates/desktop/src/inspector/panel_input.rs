//! The narrow input every panel reads. Computed once per window update by
//! the composition root; a panel never reaches for the window, a session
//! list or another panel.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::desktop_controller::DebugRequest;
use crate::inspection::SessionTarget;

/// Whether a mutating debugger command may run now (H1 step 1).
///
/// Replaces the `bool` `control`, which also had to say why it was false.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ControlState {
    /// The user holds control and the target exists.
    Allowed,
    /// The user does not hold control for this target.
    Denied,
    /// A desktop debug lease holds the session.
    LeaseBlocked,
    /// A command for this panel is still running.
    Busy,
}

impl ControlState {
    /// Whether a mutating command enabled by this state may be sent.
    pub(crate) fn permits_mutation(self) -> bool {
        matches!(self, Self::Allowed)
    }
}

impl Default for ControlState {
    fn default() -> Self {
        Self::Denied
    }
}

/// Everything a panel is allowed to read.
#[derive(Clone)]
pub(crate) struct PanelInput {
    /// The session the inspector currently targets, already resolved.
    pub(crate) target: Option<SessionTarget>,
    /// Whether this panel may send a mutating debugger command now.
    pub(crate) control: ControlState,
    /// The session list, for resolving a captured target.
    pub(crate) sessions: Arc<Vec<lotus_session::supervisor::SessionSummary>>,
    /// Request history, newest first by id insertion order.
    pub(crate) history: Arc<VecDeque<DebugRequest>>,
}

impl PanelInput {
    /// The input before the first update: no target, no control.
    pub(crate) fn empty() -> Self {
        Self {
            target: None,
            control: ControlState::Denied,
            sessions: Arc::default(),
            history: Arc::default(),
        }
    }
}
