//! Workspace gestures: framework drags, tile operations and the
//! pointer/keyboard entry points the consoles call back into.

use gpui::{App, Context, SharedString};
use lotus_session::workspace::{self, Axis, Layout, Operation, Viewport};

use super::routing;
use super::workspace_pane::WorkspacePane;
use crate::desktop_controller::Command;
use crate::session_tree;

/// Borrow the public view id of a session for framework drags.
pub(crate) fn drag_view(
    pane: &WorkspacePane,
    session: &str,
) -> Option<silvestris::tiling::model::ViewInstanceId> {
    pane.bridge.ids().existing(session)
}

/// A framework drag for a sidebar row (unplaced) or a console header
/// (placed). The placed variant names the widget's own revision; the
/// public revision remains in the interaction sidecar.
pub(crate) fn console_drag(
    pane: &WorkspacePane,
    session: &str,
    placed: bool,
    cx: &App,
) -> Option<silvestris::tiling::TileDrag> {
    let view = drag_view(pane, session)?;
    let title = SharedString::from(format!(
        "{} {}",
        session_tree::session_name(&pane.input.sessions, session),
        session_tree::short_id(session)
    ));
    let mut drag = silvestris::tiling::TileDrag::candidate(view, title);
    if placed {
        let revision = pane.mounted.tiled.as_ref().map_or(0, |tiled| {
            tiled.read(cx).controller().workspace().revision().0
        });
        drag.source = Some((
            workspace::WORKSPACE_ID,
            silvestris::tiling::model::Revision(revision),
        ));
    }
    Some(drag)
}

/// A placed console returned to the sidebar by dragging its header there.
pub(crate) fn drop_console_on_sidebar(
    pane: &mut WorkspacePane,
    drag: &silvestris::tiling::TileDrag,
    cx: &mut Context<'_, WorkspacePane>,
) {
    pane.console_set.tile_over_sidebar = false;
    if drag.source.is_none() {
        return;
    }
    let Some(session) = pane.bridge.ids().session(drag.view).map(str::to_string) else {
        return;
    };
    let Some(viewport) = viewport_of(pane, &session) else {
        return;
    };
    let revision = pane.bridge.acknowledged().revision;
    let Ok(gesture) = pane.bridge.interactions_mut().finish(revision) else {
        return;
    };
    if gesture.kind != crate::workspace_bridge::GestureKind::Header {
        return;
    }
    let keep = match (viewport, &pane.bridge.acknowledged().layout) {
        (Viewport::First, Layout::Split { second, .. }) => Some(second.clone()),
        (Viewport::Second, Layout::Split { first, .. }) => Some(first.clone()),
        _ => return,
    };
    pane.send(
        Command::WorkspaceAt(Operation::Untile { keep }, gesture.revision),
        cx,
    );
    cx.notify();
}

fn viewport_of(pane: &WorkspacePane, session: &str) -> Option<Viewport> {
    match &pane.bridge.acknowledged().layout {
        Layout::Single { session: shown, .. } if shown == session => Some(Viewport::First),
        Layout::Split { first, second, .. } if first == session => Some(Viewport::First),
        Layout::Split { second, .. } if second == session => Some(Viewport::Second),
        _ => None,
    }
}

pub(crate) fn set_console_screens(
    pane: &mut WorkspacePane,
    session: &str,
    screens: workspace::ScreenLayout,
    cx: &mut Context<'_, WorkspacePane>,
) {
    let Some(viewport) = viewport_of(pane, session) else {
        return;
    };
    pane.send(
        Command::WorkspaceAt(
            Operation::SetScreenLayout { viewport, screens },
            pane.bridge.acknowledged().revision,
        ),
        cx,
    );
    cx.notify();
}

pub(crate) fn set_console_axis(
    pane: &mut WorkspacePane,
    axis: Axis,
    cx: &mut Context<'_, WorkspacePane>,
) {
    // Keyboard and header actions carry the revision they were invoked at.
    pane.send(
        Command::WorkspaceAt(
            Operation::SetAxis { axis },
            pane.bridge.acknowledged().revision,
        ),
        cx,
    );
    cx.notify();
}

pub(crate) fn untile_console(
    pane: &mut WorkspacePane,
    session: &str,
    cx: &mut Context<'_, WorkspacePane>,
) {
    let keep = match &pane.bridge.acknowledged().layout {
        Layout::Split { first, second, .. } if first == session => Some(second.clone()),
        Layout::Split { first, second, .. } if second == session => Some(first.clone()),
        _ => None,
    };
    pane.send(
        Command::WorkspaceAt(
            Operation::Untile { keep },
            pane.bridge.acknowledged().revision,
        ),
        cx,
    );
    cx.notify();
}

pub(crate) fn touch_console(
    pane: &mut WorkspacePane,
    session: &str,
    point: Option<(u16, u16)>,
    cx: &mut Context<'_, WorkspacePane>,
) {
    // A slot the widget committed locally but the supervisor has not
    // acknowledged is not an input target.
    if !pane.bridge.accepts_input(session) {
        return;
    }
    routing::touch_at(pane, session, point);
    cx.notify();
}

pub(crate) fn drag_console_touch(
    pane: &mut WorkspacePane,
    _session: &str,
    point: Option<(u16, u16)>,
    cx: &mut Context<'_, WorkspacePane>,
) {
    if let Some(session) = pane.guest.touch_session().map(str::to_string) {
        routing::touch_at(pane, &session, point);
        cx.notify();
    }
}

pub(crate) fn release_console_touch(pane: &mut WorkspacePane, cx: &mut Context<'_, WorkspacePane>) {
    routing::release_touch(pane);
    cx.notify();
}

pub(crate) fn begin_console_gesture(
    pane: &mut WorkspacePane,
    kind: crate::workspace_bridge::GestureKind,
    cx: &mut Context<'_, WorkspacePane>,
) {
    let revision = pane.bridge.acknowledged().revision;
    if let Err(refusal) = pane.bridge.interactions_mut().begin(kind, revision) {
        tracing::debug!(?refusal, ?kind, "console gesture not started");
    }
    cx.notify();
}

/// End a gesture that produced no widget commit, such as a click on a
/// header. A proposal already handed to the supervisor keeps its sidecar
/// until the acknowledgement clears it.
pub(crate) fn finish_console_gesture(
    pane: &mut WorkspacePane,
    kind: crate::workspace_bridge::GestureKind,
    cx: &mut Context<'_, WorkspacePane>,
) {
    if pane.bridge.pending().is_none()
        && pane
            .bridge
            .interactions()
            .active()
            .is_some_and(|gesture| gesture.kind == kind)
    {
        pane.bridge.interactions_mut().cancel();
    }
    cx.notify();
}

/// Allocate (or fetch) the stable view id for a session.
pub(crate) fn allocate_view_id(
    pane: &mut WorkspacePane,
    session: &str,
) -> silvestris::tiling::model::ViewInstanceId {
    pane.bridge.ids_mut().view(session)
}

/// The stable view id already allocated for a session, if any.
pub(crate) fn view_id(
    pane: &WorkspacePane,
    session: &str,
) -> Option<silvestris::tiling::model::ViewInstanceId> {
    pane.bridge.ids().existing(session)
}
