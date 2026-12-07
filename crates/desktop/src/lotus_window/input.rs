//! Held keyboard keys and the pointer touch stream.
//!
//! The window decides which session receives this input (the focused tile of a
//! split, or the single view). This owner only guarantees the invariants around
//! that decision: a release reaches the worker that received the press, and a
//! blur, a hidden console or a replaced session cannot leave input held.

use std::collections::BTreeSet;

use super::LotusWindow;

/// One guest-key edge from a console tile (D4).
#[derive(Clone, Copy)]
pub(super) enum GuestKeyEdge {
    Press { held: bool },
    Release,
}

/// Release held guest keys when focus moves to another console (D4):
/// a held key never follows the user across tiles.
pub(super) fn release_other_guest_keys(view: &mut LotusWindow, session: &str) {
    if view.input.held_keys().is_empty() {
        return;
    }
    let Some(controller) = &view.controller else {
        return;
    };
    let previous = controller
        .input()
        .keyboard_target()
        .filter(|previous| previous != session);
    if let Some(previous) = previous {
        view.input.release_all();
        view.publish_input_to(Some(&previous));
    }
}

/// A guest key press/release received by `session`'s console (D4):
/// reserved keys and held repeats of unheld keys never reach the guest.
pub(super) fn guest_key(view: &mut LotusWindow, session: &str, key: &str, edge: GuestKeyEdge) {
    if lotus_input::layout::reserved_key(key).is_some() {
        return;
    }
    if matches!(edge, GuestKeyEdge::Press { .. }) {
        release_other_guest_keys(view, session);
    }
    let changed = match edge {
        GuestKeyEdge::Press { held } => {
            if held && !view.input.is_held(key) {
                return;
            }
            view.input.press(key)
        }
        GuestKeyEdge::Release => view.input.release_key(key),
    };
    if changed {
        view.publish_input_to(Some(session));
    }
}

#[derive(Default)]
pub(super) struct InputState {
    /// Game keys held, in the input router's GPUI key names.
    keys: BTreeSet<String>,
    /// Tile the pointer touch started on; `None` while no pointer is held.
    touch_session: Option<String>,
    touching: Option<(u16, u16)>,
}

impl InputState {
    pub(super) fn held_keys(&self) -> &BTreeSet<String> {
        &self.keys
    }

    pub(super) fn is_held(&self, key: &str) -> bool {
        self.keys.contains(key)
    }

    pub(super) fn touch_session(&self) -> Option<&str> {
        self.touch_session.as_deref()
    }

    pub(super) fn touching(&self) -> Option<(u16, u16)> {
        self.touching
    }

    /// Records a key press. Returns whether the held set changed, so a repeat
    /// of an already-held key does not republish.
    pub(super) fn press(&mut self, key: &str) -> bool {
        self.keys.insert(key.to_string())
    }

    /// Records a key release. A key-up with no matching press changes nothing.
    pub(super) fn release_key(&mut self, key: &str) -> bool {
        self.keys.remove(key)
    }

    /// Holds a pointer touch on `session`. A touch moved from another session is
    /// reported so the caller publishes the new target before coordinates.
    pub(super) fn hold_touch(&mut self, session: &str, coordinate: Option<(u16, u16)>) -> bool {
        let moved = self.touch_session.as_deref() != Some(session);
        if moved {
            self.touching = None;
            self.touch_session = Some(session.to_string());
        }
        self.touching = coordinate;
        moved
    }

    pub(super) fn release_touch(&mut self) {
        self.touching = None;
    }

    /// Drops every held key and the pointer target, e.g. on blur or when the
    /// console that received them stops being drawn. Returns whether anything
    /// was held, so the caller only republishes after a real release.
    pub(super) fn release_all(&mut self) -> bool {
        let held = !self.keys.is_empty() || self.touch_session.is_some() || self.touching.is_some();
        self.keys.clear();
        self.touch_session = None;
        self.touching = None;
        held
    }

    /// Drops the pointer target when `session` stopped being drawn, so a drag
    /// that resumes later cannot keep sending touch to a hidden console.
    pub(super) fn forget_touch_session(&mut self, session: &str) -> bool {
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
    use super::InputState;

    #[test]
    fn a_key_up_without_a_press_does_not_report_a_change() {
        let mut input = InputState::default();
        assert!(input.press("a"));
        assert!(!input.press("a"), "a repeat is not a new press");
        assert!(input.is_held("a"));
        assert!(input.release_key("a"));
        assert!(!input.release_key("a"));
        assert!(!input.is_held("a"));
    }

    #[test]
    fn a_touch_moving_to_another_session_drops_the_old_coordinates() {
        let mut input = InputState::default();
        assert!(input.hold_touch("a", Some((10, 20))));
        assert!(!input.hold_touch("a", Some((11, 21))));
        assert_eq!(input.touch_session(), Some("a"));
        assert_eq!(input.touching(), Some((11, 21)));
        assert!(input.hold_touch("b", Some((1, 2))));
        assert_eq!(input.touch_session(), Some("b"));
    }

    #[test]
    fn releasing_all_reports_whether_anything_was_held() {
        let mut input = InputState::default();
        assert!(!input.release_all());
        input.press("x");
        input.hold_touch("a", None);
        assert!(input.release_all());
        assert!(input.held_keys().is_empty());
        assert!(input.touch_session().is_none());
    }

    #[test]
    fn forgetting_a_session_only_clears_its_own_pointer_target() {
        let mut input = InputState::default();
        input.hold_touch("a", Some((3, 4)));
        assert!(!input.forget_touch_session("b"));
        assert_eq!(input.touching(), Some((3, 4)));
        assert!(input.forget_touch_session("a"));
        assert!(input.touch_session().is_none());
        assert!(input.touching().is_none());
    }
}
