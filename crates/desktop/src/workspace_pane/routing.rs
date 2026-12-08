//! Input routing reads: focused/keyboard targets and publishing held
//! guest input to the controller's input router.

use gpui::Context;
use lotus_session::workspace::{self, Operation};

use super::workspace_pane::WorkspacePane;
use crate::desktop_controller::Command;

/// Keyboard goes to [`Self::keyboard_target`] and pointer touch to the tile it started
/// on; controllers keep their own assignment, so nothing here releases them.
pub(crate) fn publish_input(pane: &mut WorkspacePane) {
    publish_input_to(pane, None);
}

/// Publish held keys to `target` (the console that received the event),
/// or to the keyboard target when `None`.
pub(crate) fn publish_input_to(pane: &mut WorkspacePane, target: Option<&str>) {
    let Some(controller) = &pane.input.controller else {
        return;
    };
    let keyboard = target
        .map(str::to_string)
        .or_else(|| pane.keyboard_target());
    let pointer = pane
        .guest
        .touch_session()
        .map(str::to_string)
        .filter(|id| pane.input.sessions.iter().any(|s| s.info.id == *id))
        .or_else(|| keyboard.clone());
    let input = controller.input();
    input.keyboard_keys(keyboard.as_deref(), pane.guest.held_keys().clone());
    input.pointer(pointer.as_deref(), pane.guest.touching());
}

pub(crate) fn release_input(pane: &mut WorkspacePane) {
    pane.guest.release_all();
    publish_input(pane);
}

/// Touch already inverted through the drawn bottom screen. `None` means the
/// pointer missed the console body; a held touch is lifted.
pub(crate) fn touch_at(pane: &mut WorkspacePane, session: &str, coordinate: Option<(u16, u16)>) {
    if pane.guest.retarget_touch(session) == super::guest_input::TouchTarget::Moved {
        // Release on the old target and name the new target with no
        // contact first (F3); the router turns the target change
        // into the old target's release.
        publish_input(pane);
    }
    pane.guest.set_touch(coordinate);
    publish_input(pane);
}

pub(super) fn release_touch(pane: &mut WorkspacePane) {
    pane.guest.release_touch();
    publish_input(pane);
}

/// The committed screen arrangement for one shown session.
pub(crate) fn screens_of(pane: &WorkspacePane, session: &str) -> Option<workspace::ScreenLayout> {
    pane.bridge.acknowledged().layout.screens_of(session)
}

/// The Screens control reflects the focused console's committed layout.
pub(crate) fn focused_screens(pane: &WorkspacePane) -> Option<workspace::ScreenLayout> {
    pane.bridge
        .acknowledged()
        .focused_session()
        .and_then(|id| screens_of(pane, id))
}

/// Commit a screen arrangement for the focused viewport; each console keeps its own.
pub(crate) fn set_focused_screens(
    pane: &mut WorkspacePane,
    screens: workspace::ScreenLayout,
    cx: &mut Context<'_, WorkspacePane>,
) {
    let ack = pane.bridge.acknowledged();
    if ack.focused_session().is_none() {
        return;
    }
    pane.send(
        Command::Workspace(Operation::SetScreenLayout {
            viewport: ack.focused_viewport,
            screens,
        }),
        cx,
    );
}
