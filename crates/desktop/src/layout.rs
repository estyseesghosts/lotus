//! Window geometry for the desktop: pane widths and divider drags.
//!
//! Everything here is in GPUI logical pixels. `Window::viewport_size` is already
//! divided by the display scale, so a 1440 px wide window at 200% is planned as
//! 720 logical pixels; UI scale and window size reduce to the same inputs.
//! Pure functions so the policy is unit-tested without a window.

/// Silvestris uses the unified toolbar to reopen a fully hidden sidebar.
pub(crate) const SESSION_RAIL: f32 = 0.0;
pub(crate) const SESSION_MIN: f32 = 200.0;
pub(crate) const SESSION_MAX: f32 = 440.0;
pub(crate) const SESSION_DEFAULT: f32 = 264.0;
/// Inspector quick-access rail; always shown, outermost on the right.
pub(crate) const INSPECTOR_RAIL: f32 = 44.0;
pub(crate) const INSPECTOR_MIN: f32 = 300.0;
pub(crate) const INSPECTOR_MAX: f32 = 760.0;
pub(crate) const INSPECTOR_DEFAULT: f32 = 420.0;
/// Narrowest centre column: the compact toolbar (label, Run, Step, overflow)
/// and Fit screens at their 0.5 minimum (200 px wide stacked) still fit.
pub(crate) const MAIN_MIN: f32 = 320.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pane {
    Sessions,
    Inspector,
}

/// A pane's user-chosen state. `width` is kept while closed so reopening
/// restores it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PaneState {
    pub open: bool,
    pub width: f32,
}

/// What is rendered for one viewport width.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Plan {
    /// Session sidebar width when shown expanded.
    pub sessions: Option<f32>,
    /// Inspector panel width beside its rail, `None` when only the rail shows.
    pub inspector: Option<f32>,
    /// A pane the user left open that is drawn as its rail for lack of space.
    pub squeezed: Option<Pane>,
    /// False in a split: the inspector rail and panel are gone, width included (lotus#71).
    pub inspector_rail: bool,
    pub main: f32,
}

impl Plan {
    #[must_use]
    pub(crate) fn sessions_width(&self) -> f32 {
        self.sessions.unwrap_or(SESSION_RAIL)
    }
    #[must_use]
    pub(crate) fn inspector_width(&self) -> f32 {
        if self.inspector_rail {
            INSPECTOR_RAIL + self.inspector.unwrap_or(0.0)
        } else {
            0.0
        }
    }
}

fn limits(pane: Pane) -> (f32, f32) {
    match pane {
        Pane::Sessions => (SESSION_MIN, SESSION_MAX),
        Pane::Inspector => (INSPECTOR_MIN, INSPECTOR_MAX),
    }
}

/// An in-progress divider drag.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Drag {
    pub pane: Pane,
    /// Saved width when the drag began; restored if the drag snaps closed.
    pub start_width: f32,
}

/// Pane state for a divider at window x `pointer`.
///
/// The proposed width is the pointer's distance from the pane's window edge.
/// Below half the minimum the pane snaps closed; at or above it, it is open
/// and clamped to `[min, max]`, where `max` also leaves [`MAIN_MIN`] for the
/// centre column beside `other` (the other pane's rendered width). Same
/// threshold in both directions, as VS Code's split view does
/// (`src/vs/base/browser/ui/splitview/splitview.ts`, `onSashStart`:
/// `halfSize = Math.floor(viewItem.viewMinimumSize / 2)`), so ordinary
/// resizing above the minimum never sticks.
#[must_use]
pub(crate) fn drag(drag: Drag, pointer: f32, viewport: f32, other: f32) -> PaneState {
    let (min, max) = limits(drag.pane);
    let (proposed, rail) = match drag.pane {
        Pane::Sessions => (pointer, 0.0),
        Pane::Inspector => (viewport - pointer - INSPECTOR_RAIL, INSPECTOR_RAIL),
    };
    if proposed < min / 2.0 {
        return PaneState {
            open: false,
            width: drag.start_width,
        };
    }
    let room = viewport - other - rail - MAIN_MIN;
    PaneState {
        open: true,
        width: proposed.min(max).min(room).max(min),
    }
}

/// Gauge pill metrics shared by the split gauge row.
pub(crate) const PILL_HEIGHT: f32 = 28.0;
pub(crate) const PILL_GAP: f32 = 6.0;

#[cfg(test)]
mod tests {
    use super::*;

    const OPEN_S: PaneState = PaneState {
        open: true,
        width: SESSION_DEFAULT,
    };
    const OPEN_I: PaneState = PaneState {
        open: true,
        width: INSPECTOR_DEFAULT,
    };
    const CLOSED_I: PaneState = PaneState {
        open: false,
        width: INSPECTOR_DEFAULT,
    };

    #[test]
    fn dragging_snaps_at_half_the_minimum_in_both_directions() {
        let d = Drag {
            pane: Pane::Sessions,
            start_width: 300.0,
        };
        assert_eq!(
            drag(d, 99.0, 1600.0, 464.0),
            PaneState {
                open: false,
                width: 300.0
            }
        );
        assert_eq!(drag(d, 100.0, 1600.0, 464.0).width, SESSION_MIN);
        assert!(drag(d, 100.0, 1600.0, 464.0).open);
        assert_eq!(drag(d, 333.0, 1600.0, 464.0).width, 333.0);
        assert_eq!(drag(d, 900.0, 1600.0, 464.0).width, SESSION_MAX);
        // Never past the centre minimum: 1000 - 464 - 320 = 216.
        assert_eq!(drag(d, 400.0, 1000.0, 464.0).width, 216.0);
        let d = Drag {
            pane: Pane::Inspector,
            start_width: 500.0,
        };
        // Pointer 1200 in a 1600 window: 1600 - 1200 - 44 = 356 wide.
        assert_eq!(drag(d, 1200.0, 1600.0, 264.0).width, 356.0);
        assert!(!drag(d, 1600.0 - 44.0 - 149.0, 1600.0, 264.0).open);
        assert!(drag(d, 1600.0 - 44.0 - 150.0, 1600.0, 264.0).open);
    }
}
