//! Publishing measured state outward: visible sessions, paint
//! observations and the resolved split report.

use std::collections::BTreeMap;

use gpui::{App, Context};
use lotus_session::workspace::{self, Axis, Layout};

use super::console::PaintObservation;
use super::workspace_intent::WorkspaceIntent;
use super::workspace_pane::WorkspacePane;
use crate::desktop_controller::Command;
use crate::lotus_window::screens_name;

/// Send the workspace's measured visible set to the capture scheduler. Every
/// view is filtered through the current committed layout, so a visibility
/// event left over from a newer workspace projection cannot revive a pane
/// that is no longer placed.
pub(crate) fn publish_visible_sessions(pane: &WorkspacePane, cx: &mut Context<'_, WorkspacePane>) {
    if pane.input.controller.is_none() {
        return;
    }
    let sessions: Vec<String> = pane
        .bridge
        .acknowledged()
        .layout
        .visible()
        .into_iter()
        .filter(|session| {
            let Some(view) = pane.bridge.ids().existing(session) else {
                return !pane.console_set.measured;
            };
            pane.console_set
                .visibility
                .get(&view)
                .copied()
                .unwrap_or(false)
        })
        .map(str::to_string)
        .collect();
    // Before the first measured layout, keep the controller's logical
    // fallback: the first capture must not wait for an existing frame.
    if pane.console_set.measured
        || sessions.len() != pane.bridge.acknowledged().layout.visible().len()
    {
        cx.emit(WorkspaceIntent::VisibleSessions(sessions));
    }
}

/// Publish what each console actually painted. Records come from the
/// console element boundary, are filtered to the committed revision and
/// current visibility, and are read once per poll: painting never notifies.
pub(crate) fn publish_render_observations(pane: &mut WorkspacePane, cx: &App) {
    let Some(controller) = &pane.input.controller else {
        return;
    };
    let revision = pane.bridge.acknowledged().revision;
    let visible: Vec<String> = pane
        .bridge
        .acknowledged()
        .layout
        .visible()
        .into_iter()
        .map(str::to_string)
        .collect();
    let observations: Vec<PaintObservation> = {
        let views = pane.console_set.views.borrow();
        views
            .observations()
            .filter(|observation| {
                observation.layout_revision == revision
                    && pane
                        .console_set
                        .tiles
                        .get(&observation.session)
                        .is_none_or(|tile| observation.epoch >= tile.epoch)
                    && visible.contains(&observation.session)
                    && pane
                        .bridge
                        .ids()
                        .existing(&observation.session)
                        .is_none_or(|view| {
                            pane.console_set
                                .visibility
                                .get(&view)
                                .copied()
                                .unwrap_or(true)
                        })
            })
            .cloned()
            .collect()
    };
    let by_session: BTreeMap<String, PaintObservation> = observations
        .into_iter()
        .map(|observation| (observation.session.clone(), observation))
        .collect();
    let tiles: Vec<crate::ui_metrics::RenderedTile> = visible
        .iter()
        .filter_map(|session| {
            let observation = by_session.get(session)?;
            let summary = pane
                .input
                .sessions
                .iter()
                .find(|row| row.info.id == *session);
            Some(crate::ui_metrics::RenderedTile {
                session: session.clone(),
                summary_epoch: summary.map_or(0, |row| row.telemetry.epoch),
                observed_epoch: observation.epoch,
                guest_frames: summary.map_or(0, |row| row.telemetry.frames),
                preview: observation.preview,
                committed_layout_revision: observation.layout_revision,
                requested_screens: screens_name(observation.requested_screens).to_string(),
                painted_screens: Some(screens_name(observation.painted_screens).to_string()),
                scale: observation.scale,
                measured: Some(observation.bounds),
                painted: observation.painted,
                paints: observation.paints,
            })
        })
        .collect();
    controller.ui.rendered(revision, tiles);

    let layout = pane.bridge.acknowledged().layout.clone();
    if let Layout::Split { first, second, .. } = &layout {
        report_split(pane, revision, first, second, &by_session, cx);
    }
}

fn report_resolved(pane: &WorkspacePane, resolved: workspace::Resolved) {
    if pane.gesture.resolved_sent.get() == Some(resolved) {
        return;
    }
    if let Some(controller) = &pane.input.controller {
        if controller
            .commands
            .try_send(Command::WorkspaceResolved(resolved))
            .is_ok()
        {
            pane.gesture.resolved_sent.set(Some(resolved));
        }
    }
}

/// Report the painted split bounds as the resolved layout, once.
fn report_split(
    pane: &mut WorkspacePane,
    revision: u64,
    first: &str,
    second: &str,
    by_session: &BTreeMap<String, PaintObservation>,
    cx: &App,
) {
    let screens = |session: &str| {
        by_session
            .get(session)
            .map(|observation| observation.painted_screens)
    };
    let scale = |session: &str| by_session.get(session).map(|observation| observation.scale);
    if let (Some(first_screens), Some(second_screens), Some(first_scale), Some(second_scale)) =
        (screens(first), screens(second), scale(first), scale(second))
    {
        let axis = pane
            .mounted
            .tiled
            .as_ref()
            .and_then(|tiled| {
                tiled
                    .read(cx)
                    .controller()
                    .workspace()
                    .splits()
                    .next()
                    .map(|split| split.axis())
            })
            .map_or(Axis::Horizontal, |axis| match axis {
                silvestris::tiling::model::SplitAxis::Columns => Axis::Horizontal,
                silvestris::tiling::model::SplitAxis::Rows => Axis::Vertical,
            });
        report_resolved(
            pane,
            workspace::Resolved {
                revision,
                axis,
                screens: [first_screens, second_screens],
                scale: [first_scale, second_scale],
            },
        );
    }
}
