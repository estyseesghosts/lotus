//! Held keyboard keys and the pointer touch stream.
//!
//! This owner records which keys are held and where the pointer touch
//! started (and on which session). It does not decide what reaching a
//! worker means: the router behind `InputRouting` —
//! `lotus_input::router::Router` in `crates/input/src/router.rs`,
//! reached through `crate::input_routing::InputRouting` — turns target
//! changes into releases on the old target and suppresses held state
//! across retargets, so a release reaches the worker that received
//! the press. Blur, hidden-console and session-replacement clearing
//! lives here only as dropping the recorded state; publishing the
//! release is the caller's `publish_input` through that router.

use std::collections::BTreeSet;

use super::workspace_pane::WorkspacePane;

/// One guest-key edge from a console tile (D4).
#[derive(Clone, Copy)]
pub(crate) enum GuestKeyEdge {
    Press { held: bool },
    Release,
}

/// Release held guest keys when focus moves to another console (D4):
/// a held key never follows the user across tiles.
pub(crate) fn release_other_guest_keys(view: &mut WorkspacePane, session: &str) {
    if view.guest.held_keys().is_empty() {
        return;
    }
    let Some(controller) = &view.input.controller else {
        return;
    };
    let previous = controller
        .input()
        .keyboard_target()
        .filter(|previous| previous != session);
    if let Some(previous) = previous {
        view.guest.release_all();
        super::routing::publish_input_to(view, Some(&previous));
    }
}

/// A guest key press/release received by `session`'s console (D4):
/// reserved keys and held repeats of unheld keys never reach the guest.
pub(crate) fn guest_key(view: &mut WorkspacePane, session: &str, key: &str, edge: GuestKeyEdge) {
    if lotus_input::layout::reserved_key(key).is_some() {
        return;
    }
    if matches!(edge, GuestKeyEdge::Press { .. }) {
        release_other_guest_keys(view, session);
    }
    let changed = match edge {
        GuestKeyEdge::Press { held } => {
            if held && !view.guest.is_held(key) {
                return;
            }
            view.guest.press(key)
        }
        GuestKeyEdge::Release => view.guest.release_key(key),
    };
    if changed {
        super::routing::publish_input_to(view, Some(session));
    }
}

/// Whether `retarget_touch` changed the touch's session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub(crate) enum TouchTarget {
    Unchanged,
    Moved,
}

#[derive(Default)]
pub(crate) struct GuestInput {
    /// Game keys held, in the input router's GPUI key names.
    keys: BTreeSet<String>,
    /// Tile the pointer touch started on; `None` while no pointer is held.
    touch_session: Option<String>,
    touching: Option<(u16, u16)>,
}

impl GuestInput {
    pub(crate) fn held_keys(&self) -> &BTreeSet<String> {
        &self.keys
    }

    pub(crate) fn is_held(&self, key: &str) -> bool {
        self.keys.contains(key)
    }

    pub(crate) fn touch_session(&self) -> Option<&str> {
        self.touch_session.as_deref()
    }

    pub(crate) fn touching(&self) -> Option<(u16, u16)> {
        self.touching
    }

    /// Records a key press. Returns whether the held set changed, so a repeat
    /// of an already-held key does not republish.
    pub(crate) fn press(&mut self, key: &str) -> bool {
        self.keys.insert(key.to_string())
    }

    /// Records a key release. A key-up with no matching press changes nothing.
    pub(crate) fn release_key(&mut self, key: &str) -> bool {
        self.keys.remove(key)
    }

    /// Retarget the pointer touch to `session` (F3). On a move the old
    /// coordinates are dropped (`touching` becomes `None`) and `Moved`
    /// is returned so the caller publishes the release on the old
    /// target and the new target with no contact *before* calling
    /// `set_touch` with the new coordinates.
    pub(crate) fn retarget_touch(&mut self, session: &str) -> TouchTarget {
        if self.touch_session.as_deref() == Some(session) {
            return TouchTarget::Unchanged;
        }
        self.touching = None;
        self.touch_session = Some(session.to_string());
        TouchTarget::Moved
    }

    /// Set the pointer touch coordinates for the current target.
    pub(crate) fn set_touch(&mut self, coordinate: Option<(u16, u16)>) {
        self.touching = coordinate;
    }

    pub(crate) fn release_touch(&mut self) {
        self.touching = None;
    }

    /// Drops every held key and the pointer target, e.g. on blur or when the
    /// console that received them stops being drawn. Returns whether anything
    /// was held, so the caller only republishes after a real release.
    pub(crate) fn release_all(&mut self) -> bool {
        let held = !self.keys.is_empty() || self.touch_session.is_some() || self.touching.is_some();
        self.keys.clear();
        self.touch_session = None;
        self.touching = None;
        held
    }

    /// Drops the pointer target when `session` stopped being drawn, so a drag
    /// that resumes later cannot keep sending touch to a hidden console.
    pub(crate) fn forget_touch_session(&mut self, session: &str) -> bool {
        if self.touch_session.as_deref() != Some(session) {
            return false;
        }
        self.touch_session = None;
        self.touching = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{GuestInput, TouchTarget};

    #[test]
    fn a_key_up_without_a_press_does_not_report_a_change() {
        let mut input = GuestInput::default();
        assert!(input.press("a"));
        assert!(!input.press("a"), "a repeat is not a new press");
        assert!(input.is_held("a"));
        assert!(input.release_key("a"));
        assert!(!input.release_key("a"));
        assert!(!input.is_held("a"));
    }

    #[test]
    fn retargeting_a_touch_drops_the_old_coordinates_until_set() {
        let mut input = GuestInput::default();
        assert_eq!(input.retarget_touch("a"), TouchTarget::Moved);
        input.set_touch(Some((10, 20)));
        assert_eq!(input.retarget_touch("a"), TouchTarget::Unchanged);
        assert_eq!(
            input.touching(),
            Some((10, 20)),
            "unmoved retarget keeps coordinates"
        );
        input.set_touch(Some((11, 21)));
        assert_eq!(input.touch_session(), Some("a"));
        assert_eq!(input.touching(), Some((11, 21)));
        assert_eq!(input.retarget_touch("b"), TouchTarget::Moved);
        assert_eq!(input.touch_session(), Some("b"));
        assert_eq!(
            input.touching(),
            None,
            "moved retarget drops coordinates until set_touch"
        );
        input.set_touch(Some((1, 2)));
        assert_eq!(input.touching(), Some((1, 2)));
    }

    #[test]
    fn releasing_all_reports_whether_anything_was_held() {
        let mut input = GuestInput::default();
        assert!(!input.release_all());
        input.press("x");
        assert_eq!(input.retarget_touch("a"), TouchTarget::Moved);
        assert!(input.release_all());
        assert!(input.held_keys().is_empty());
        assert!(input.touch_session().is_none());
    }

    #[test]
    fn forgetting_a_session_only_clears_its_own_pointer_target() {
        let mut input = GuestInput::default();
        assert_eq!(input.retarget_touch("a"), TouchTarget::Moved);
        input.set_touch(Some((3, 4)));
        assert!(!input.forget_touch_session("b"));
        assert_eq!(input.touching(), Some((3, 4)));
        assert!(input.forget_touch_session("a"));
        assert!(input.touch_session().is_none());
        assert!(input.touching().is_none());
    }
}
