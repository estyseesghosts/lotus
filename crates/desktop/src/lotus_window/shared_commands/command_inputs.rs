//! Facts descriptor assembly needs, gathered once per sync from the
//! host snapshot, child panes and preference values. Descriptors take
//! this instead of the window so label/enabled rules stay pure
//! functions of pushed facts.

use std::sync::Arc;

use lotus_session::supervisor::SessionSummary;

use crate::desktop_controller::ControllerHandle;
use crate::desktop_preferences::DesktopPreferences;
use crate::inspection::Panel;
use crate::lotus_window::selection::Selection;
use crate::lotus_window::shell_layout::ShellLayout;
use crate::lotus_window::HostView;
use crate::lotus_window::ScreenLayout;
use crate::navigation_pane::NavigationPane;
use crate::workspace_pane::WorkspacePane;
use crate::workspace_pane::Zoom;

use crate::inspector::InspectorPane;
use crate::lotus_window::shared_commands::intents;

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

/// Gather one sync's descriptor facts from the host snapshot, child panes
/// and preference values.
#[expect(
    clippy::too_many_arguments,
    reason = "one argument per owner the descriptors read; bundling them is the banned context struct"
)]
pub(in crate::lotus_window) fn gather(
    host: &HostView,
    preferences: &DesktopPreferences,
    workspace: &WorkspacePane,
    navigation: &NavigationPane,
    shell: &ShellLayout,
    selection: &Selection,
    inspector: &InspectorPane,
    controller: Option<&ControllerHandle>,
) -> CommandInputs {
    let values = preferences.values();
    let mut facts = CommandFacts::default();
    if controller.is_some() {
        facts.insert(CommandFacts::STARTED);
    }
    if host.control {
        facts.insert(CommandFacts::CONTROL);
    }
    if values.sessions_open {
        facts.insert(CommandFacts::SESSIONS_OPEN);
    }
    if values.inspector_open {
        facts.insert(CommandFacts::INSPECTOR_OPEN);
    }
    if intents::inspection_target(shell, workspace, host, navigation, selection).is_some() {
        facts.insert(CommandFacts::HAS_INSPECTION_TARGET);
    }
    if intents::split(workspace) {
        facts.insert(CommandFacts::IN_SPLIT);
    }
    CommandInputs {
        facts,
        zoom: workspace.zoom(),
        focused_screens: intents::focused_screens(workspace),
        inspector_tab: inspector.tab(),
        sessions: host.sessions.clone(),
    }
}
