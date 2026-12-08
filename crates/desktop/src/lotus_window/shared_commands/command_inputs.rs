//! Facts descriptor assembly needs, gathered once per sync from the
//! host snapshot, child panes and preference values. Descriptors take
//! this instead of `&LotusWindow` so label/enabled rules stay pure
//! functions of pushed facts.

use std::sync::Arc;

use lotus_session::supervisor::SessionSummary;

use crate::inspection::Panel;
use crate::lotus_window::ScreenLayout;
use crate::workspace_pane::Zoom;

/// Boolean descriptor facts for one sync, packed into one word.
#[derive(Clone, Copy, Default)]
pub(super) struct CommandFacts(u8);

impl CommandFacts {
    /// A controller (and thus the supervisor) started.
    pub(super) const STARTED: Self = Self(1 << 0);
    /// The host allows control operations.
    pub(super) const CONTROL: Self = Self(1 << 1);
    pub(super) const SESSIONS_OPEN: Self = Self(1 << 2);
    pub(super) const INSPECTOR_OPEN: Self = Self(1 << 3);
    /// An inspector target resolves for debug commands.
    pub(super) const HAS_INSPECTION_TARGET: Self = Self(1 << 4);
    /// The workspace shows a split.
    pub(super) const IN_SPLIT: Self = Self(1 << 5);

    pub(super) fn contains(self, flag: Self) -> bool {
        self.0 & flag.0 != 0
    }

    pub(super) fn insert(&mut self, flag: Self) {
        self.0 |= flag.0;
    }
}

/// One sync's descriptor facts.
pub(crate) struct CommandInputs {
    pub(super) facts: CommandFacts,
    pub(super) zoom: Zoom,
    pub(super) focused_screens: ScreenLayout,
    pub(super) inspector_tab: Panel,
    pub(super) sessions: Arc<[SessionSummary]>,
}
