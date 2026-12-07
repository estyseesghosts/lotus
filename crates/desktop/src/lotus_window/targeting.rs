//! Read-only routing projection for one committed workspace snapshot.
//!
//! Presentation focus (the tile receiving keyboard input and global commands),
//! sidebar selection (inspector, gauges and audio focus), a captured row target
//! and the inspector's configured target are separate facts. This projection keeps
//! them separate and makes an absent target `None` instead of falling through to
//! another session.

use lotus_session::supervisor::SessionSummary;
use lotus_session::workspace::{Snapshot, Viewport};

use crate::inspection::SessionTarget;

/// One resolution of the routing facts used by the window's read and action paths.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Targeting {
    /// Session occupying the focused viewport; `None` when the workspace is empty.
    pub focused: Option<String>,
    /// Keyboard destination: the focused tile, or the selection while nothing is shown.
    pub keyboard: Option<String>,
    /// Row whose action was captured when it was pressed, never re-derived.
    pub row: Option<SessionTarget>,
    /// Sidebar selection with its creation time and epoch.
    pub selected: Option<SessionTarget>,
    /// Inspector target with epoch, following the configured follow/pin rule.
    pub inspector: Option<SessionTarget>,
    /// Session shown in each viewport; absence is meaningful.
    pub displayed: [Option<String>; 2],
}

impl Targeting {
    /// Resolve every routing fact from one committed snapshot and the current summaries.
    pub(super) fn resolve(
        snapshot: &Snapshot,
        sessions: &[SessionSummary],
        selected: &str,
        inspected: &str,
        row: Option<SessionTarget>,
    ) -> Self {
        let target = |id: &str| {
            sessions
                .iter()
                .find(|summary| summary.info.id == id)
                .map(SessionTarget::from_summary)
        };
        let focused = snapshot
            .focused_session()
            .filter(|id| sessions.iter().any(|summary| summary.info.id == *id))
            .map(str::to_string);
        let displayed = [Viewport::First, Viewport::Second].map(|viewport| {
            snapshot
                .layout
                .session_at(viewport)
                .filter(|id| sessions.iter().any(|summary| summary.info.id == *id))
                .map(str::to_string)
        });
        let keyboard = focused.clone().or_else(|| {
            sessions
                .iter()
                .any(|summary| summary.info.id == selected)
                .then(|| selected.to_string())
        });
        // A target whose epoch has moved on is absent, not silently current.
        let inspector = target(inspected).filter(|target| target.resolve(sessions).is_some());
        Self {
            focused,
            keyboard,
            row,
            selected: target(selected),
            inspector,
            displayed,
        }
    }

    /// The summary of the presented console, if it still exists.
    pub(super) fn focused_summary<'a>(
        &self,
        sessions: &'a [SessionSummary],
    ) -> Option<&'a SessionSummary> {
        let id = self.focused.as_deref()?;
        sessions.iter().find(|summary| summary.info.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lotus_session::supervisor::{SessionInfo, SessionKind};
    use lotus_session::telemetry::Telemetry;
    use lotus_session::workspace::{Layout, Operation, ScreenLayout, Viewport, Workspace};

    fn summary(id: &str, epoch: u64) -> SessionSummary {
        let mut telemetry = Telemetry::new();
        telemetry.epoch = epoch;
        SessionSummary {
            info: SessionInfo {
                id: id.into(),
                kind: SessionKind::Secondary { parent: None },
                asset: Some("fixture.3dsx".into()),
                created_unix_ms: 1,
            },
            telemetry,
        }
    }

    fn snapshot(screens: Option<[ScreenLayout; 2]>) -> Snapshot {
        let mut workspace = Workspace::default();
        workspace
            .apply(
                &Operation::Tile {
                    first: "a".into(),
                    second: "b".into(),
                    axis: None,
                    ratio: None,
                    screens,
                },
                None,
                |_| true,
            )
            .expect("tile");
        workspace
            .apply(
                &Operation::FocusViewport {
                    viewport: Viewport::Second,
                },
                None,
                |_| true,
            )
            .expect("focus");
        workspace.snapshot()
    }

    /// Presenting B while A stays selected keeps every routing fact separate, and a
    /// stale epoch makes the inspector target explicitly absent.
    #[test]
    fn routing_keeps_focus_selection_row_and_inspector_apart() {
        let sessions = vec![summary("a", 4), summary("b", 9)];
        let row = SessionTarget::from_summary(&sessions[1]);
        let targeting = Targeting::resolve(
            &snapshot(Some([ScreenLayout::Stacked, ScreenLayout::SideBySide])),
            &sessions,
            "a",
            "b",
            Some(row.clone()),
        );
        assert_eq!(targeting.focused.as_deref(), Some("b"));
        assert_eq!(targeting.keyboard.as_deref(), Some("b"));
        assert_eq!(
            targeting.selected.as_ref().map(|t| t.id.as_str()),
            Some("a")
        );
        assert_eq!(targeting.row, Some(row));
        assert_eq!(
            targeting
                .inspector
                .as_ref()
                .map(|t| (t.id.as_str(), t.epoch)),
            Some(("b", 9))
        );
        assert_eq!(targeting.displayed, [Some("a".into()), Some("b".into())]);
        assert_eq!(
            targeting
                .focused_summary(&sessions)
                .map(|s| s.info.id.as_str()),
            Some("b")
        );

        // An inspector naming a session that no longer exists is explicitly absent.
        let replaced = vec![summary("a", 4), summary("b", 10)];
        let absent = Targeting::resolve(&snapshot(None), &replaced, "a", "missing", None);
        assert_eq!(absent.inspector, None);
        assert_eq!(absent.row, None);
        // Absence stays explicit instead of falling through to the selection.
        assert_eq!(absent.focused.as_deref(), Some("b"));
        let empty = Targeting::resolve(&Workspace::default().snapshot(), &replaced, "a", "b", None);
        assert_eq!(empty.focused, None);
        assert_eq!(empty.keyboard.as_deref(), Some("a"));
        assert_eq!(empty.displayed, [None, None]);
        assert!(matches!(
            Workspace::default().snapshot().layout,
            Layout::Empty
        ));
    }

    /// The focused tile's session is gone: presentation focus is absent,
    /// keyboard falls back to the selection, and the empty viewport stays
    /// explicitly absent rather than showing another session.
    #[test]
    fn absent_focused_session_falls_back_to_the_selection_for_keyboard() {
        let sessions = vec![summary("a", 4)];
        let targeting = Targeting::resolve(&snapshot(None), &sessions, "a", "a", None);
        assert_eq!(targeting.focused, None, "focused session no longer exists");
        assert_eq!(
            targeting.keyboard.as_deref(),
            Some("a"),
            "keyboard falls back to the selection"
        );
        assert_eq!(
            targeting.displayed,
            [Some("a".into()), None],
            "the gone session's viewport stays empty"
        );
        assert_eq!(
            targeting.selected.as_ref().map(|t| t.id.as_str()),
            Some("a"),
            "selection still resolves"
        );
        assert_eq!(
            targeting
                .inspector
                .as_ref()
                .map(|t| (t.id.as_str(), t.epoch)),
            Some(("a", 4)),
            "inspector resolves the live session"
        );
        assert_eq!(
            targeting
                .focused_summary(&sessions)
                .map(|s| s.info.id.as_str()),
            None,
            "no presented console summary"
        );
    }
}
