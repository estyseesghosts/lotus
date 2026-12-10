//! Shell layout state: the last measured Silvestris plan, divider and
//! overlay drags, the most recent pane, and the floating tile inspector
//! target. Plain data; the root measures through `plan`/`record`,
//! applies `ShellChange`s and owns preferences and commands.

use silvestris::core::layout::{self as shared, InspectorPreference, ShellPlan, SidebarPreference};

use crate::layout::{Drag, Pane, PaneState, Plan};
use crate::workspace_pane::WorkspacePane;

/// The shared shell geometry this window measures with.
pub(super) const SHELL_GEOMETRY: shared::ShellGeometry = shared::ShellGeometry {
    sidebar_rail: crate::layout::SESSION_RAIL,
    ..shared::ShellGeometry::LOTUS_LEGACY
};

/// Inputs to one measurement: the scale revision and viewport width
/// that key the cached plan, plus the saved pane preferences.
pub(super) struct ShellInputs {
    pub(super) scale_revision: u64,
    pub(super) viewport_width: f32,
    pub(super) sidebar: SidebarPreference,
    pub(super) inspector: InspectorPreference,
}

/// What a drag or reveal just changed, for the root to apply.
#[derive(Debug, PartialEq)]
pub(super) enum ShellChange {
    /// Nothing changed.
    None,
    /// A divider move computed this pane state; apply it live.
    Live(Pane, PaneState),
    /// A divider drag ended; persist this baseline pane state.
    Persist(Pane, PaneState),
}

/// Facts a reveal decision needs.
pub(super) struct RevealInputs<'a> {
    pub(super) in_split: bool,
    pub(super) focused_tile: Option<&'a str>,
    pub(super) inspector_open: bool,
}

/// What revealing the inspector should do next.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Reveal {
    /// Toggle this tile's floating inspector, then open the pane.
    FloatingToggle(String),
    /// Open the inspector pane.
    OpenPane,
    /// The docked inspector is already open and most recent.
    Nothing,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PlanKey {
    scale_revision: u64,
    viewport_width_bits: u32,
}

struct MeasuredPlan {
    key: PlanKey,
    plan: ShellPlan,
}

/// Shell state that used to live in `Cell`s on the window: the measured
/// plan handlers reuse, and the drags in progress.
pub(super) struct ShellLayout {
    measured: Option<MeasuredPlan>,
    pub(super) overlay_width: f32,
    pub(super) overlay_drag: bool,
    pub(super) recent: Pane,
    drag: Option<Drag>,
    /// The last state a divider move computed, returned by `end_drag`.
    last_drag_state: Option<PaneState>,
    inspect_tile: Option<String>,
}

impl Default for ShellLayout {
    fn default() -> Self {
        Self::new(Pane::Sessions)
    }
}

impl ShellLayout {
    pub(super) fn new(recent: Pane) -> Self {
        Self {
            measured: None,
            overlay_width: crate::layout::INSPECTOR_DEFAULT,
            overlay_drag: false,
            recent,
            drag: None,
            last_drag_state: None,
            inspect_tile: None,
        }
    }

    /// The spans handlers should use: the last drawn plan while its key
    /// matches, else a fresh measurement against it. Measuring for a
    /// handler never replaces the drawn plan; `record` does that.
    pub(super) fn plan(&mut self, inputs: &ShellInputs) -> Plan {
        let key = PlanKey {
            scale_revision: inputs.scale_revision,
            viewport_width_bits: inputs.viewport_width.to_bits(),
        };
        if let Some(measured) = &self.measured {
            if measured.key == key {
                return plan_spans(&measured.plan);
            }
        }
        plan_spans(&shared::plan(shared::PlanInput {
            viewport: inputs.viewport_width,
            geometry: SHELL_GEOMETRY,
            sidebar: inputs.sidebar,
            inspector: inputs.inspector,
            // Option 1 (HIG p. 229 inspector): no rail; a closed inspector
            // is hidden and the toolbar Inspector button reopens it.
            rail_enabled: false,
            previous: self.measured.as_ref().map(|measured| &measured.plan),
        }))
    }

    /// Store the plan Silvestris just drew and return its spans.
    pub(super) fn record(
        &mut self,
        plan: ShellPlan,
        scale_revision: u64,
        viewport_width: f32,
    ) -> Plan {
        let spans = plan_spans(&plan);
        self.measured = Some(MeasuredPlan {
            key: PlanKey {
                scale_revision,
                viewport_width_bits: viewport_width.to_bits(),
            },
            plan,
        });
        spans
    }

    /// The last drawn plan, if any (test assertions on the drawn plan).
    #[cfg(test)]
    pub(super) fn measured_plan(&self) -> Option<&ShellPlan> {
        self.measured.as_ref().map(|measured| &measured.plan)
    }

    /// Start a divider drag from the saved width, not the drawn span, so
    /// a drag that snaps closed restores the same baseline value.
    pub(super) fn begin_drag(&mut self, pane: Pane, start_width: f32) {
        self.drag = Some(Drag { pane, start_width });
        self.last_drag_state = None;
    }

    pub(super) fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub(super) fn drag_pane(&self) -> Option<Pane> {
        self.drag.map(|drag| drag.pane)
    }

    /// Advance a divider drag to pointer `x`: solve in baseline units
    /// (the saved width is baseline; the pointer is measured logical).
    pub(super) fn drag_to(
        &mut self,
        x: f32,
        viewport_width: f32,
        plan: &Plan,
        baseline: impl Fn(f32) -> f32,
    ) -> ShellChange {
        let Some(drag) = self.drag else {
            return ShellChange::None;
        };
        let other = match drag.pane {
            Pane::Sessions => plan.inspector_width(),
            Pane::Inspector => plan.sessions_width(),
        };
        let drag = Drag {
            start_width: baseline(drag.start_width),
            ..drag
        };
        let state =
            crate::layout::drag(drag, baseline(x), baseline(viewport_width), baseline(other));
        self.last_drag_state = Some(state);
        ShellChange::Live(drag.pane, state)
    }

    /// Advance the active drag (divider or floating inspector) to pointer
    /// `x`; a divider move returns the pane state to apply.
    pub(super) fn drag_to_pointer(
        &mut self,
        inputs: &ShellInputs,
        overlay_left: bool,
        x: f32,
        viewport_width: f32,
        baseline: impl Fn(f32) -> f32,
    ) -> Option<(Pane, PaneState)> {
        if self.overlay_drag {
            let plan = self.plan(inputs);
            self.drag_overlay(x, viewport_width, overlay_left, &plan);
            return None;
        }
        if !self.dragging() {
            return None;
        }
        let plan = self.plan(inputs);
        match self.drag_to(x, viewport_width, &plan, baseline) {
            ShellChange::Live(pane, state) => Some((pane, state)),
            _ => None,
        }
    }

    /// Whether the floating inspector covers the left side of its tile: the
    /// first tile of a left/right split when the split is horizontal.
    pub(super) fn overlay_left(&self, workspace: &WorkspacePane) -> bool {
        match &workspace.acknowledged().layout {
            lotus_session::workspace::Layout::Split { first, .. } => {
                self.is_inspecting(first) && workspace.held_vertical() == Some(false)
            }
            _ => false,
        }
    }

    /// End any drag. A divider drag that moved returns the baseline
    /// state to persist; the overlay drag is never saved.
    pub(super) fn end_drag(&mut self) -> ShellChange {
        self.overlay_drag = false;
        let Some(drag) = self.drag.take() else {
            return ShellChange::None;
        };
        match self.last_drag_state.take() {
            Some(state) => ShellChange::Persist(drag.pane, state),
            None => ShellChange::None,
        }
    }

    /// Resize the floating inspector from its inner edge; never saved.
    pub(super) fn drag_overlay(&mut self, x: f32, viewport_width: f32, left: bool, plan: &Plan) {
        let width = if left {
            x - plan.sessions_width()
        } else {
            viewport_width - x
        };
        let room = (plan.main - crate::layout::INSPECTOR_MIN).max(crate::layout::INSPECTOR_MIN);
        self.overlay_width = width.clamp(
            crate::layout::INSPECTOR_MIN,
            crate::layout::INSPECTOR_MAX.min(room),
        );
    }

    pub(super) fn inspect_tile(&self) -> Option<&str> {
        self.inspect_tile.as_deref()
    }

    pub(super) fn is_inspecting(&self, session: &str) -> bool {
        self.inspect_tile.as_deref() == Some(session)
    }

    /// Open (or, if already open for it, close) the floating inspector
    /// of a tile's session. Returns the new target.
    pub(super) fn toggle_tile_inspector(
        &mut self,
        session: &str,
        inspector_open: bool,
    ) -> Option<String> {
        let same = self.is_inspecting(session) && inspector_open;
        let next = (!same).then(|| session.to_string());
        self.inspect_tile = next.clone();
        next
    }

    /// Closes the floating inspector; returns whether it was open.
    pub(super) fn close_inspect_tile(&mut self) -> bool {
        self.inspect_tile.take().is_some()
    }

    /// Drop the floating inspector target when the controller cleared it
    /// and the requested tile is no longer drawn in a split. Returns
    /// whether a target was dropped.
    pub(super) fn clear_hidden_inspect_tile(
        &mut self,
        inspect_tile: Option<&str>,
        layout: &lotus_session::workspace::Layout,
    ) -> bool {
        if inspect_tile.is_some() || self.inspect_tile.is_none() {
            return false;
        }
        let requested = self.inspect_tile.as_deref();
        let shown = layout.visible();
        if matches!(layout, lotus_session::workspace::Layout::Split { .. })
            && requested.is_some_and(|tile| shown.contains(&tile))
        {
            return false;
        }
        self.inspect_tile = None;
        true
    }

    /// Decide a reveal: in a split the focused tile's floating
    /// inspector; docked, reopen only when closed or not most recent.
    pub(super) fn reveal_inspector(&self, inputs: &RevealInputs<'_>) -> Reveal {
        if inputs.in_split {
            return match (self.inspect_tile.as_deref(), inputs.focused_tile) {
                (None, Some(session)) => Reveal::FloatingToggle(session.to_string()),
                _ => Reveal::OpenPane,
            };
        }
        if !inputs.inspector_open || self.recent != Pane::Inspector {
            Reveal::OpenPane
        } else {
            Reveal::Nothing
        }
    }
}

/// Project the measured Silvestris plan onto the window's internal span type.
fn plan_spans(plan: &ShellPlan) -> Plan {
    Plan {
        sessions: plan.sidebar_expanded.then_some(plan.sidebar.width),
        inspector: plan.dock.map(|span| span.width),
        inspector_rail: plan.rail.is_some(),
        squeezed: plan.sidebar_demoted.then_some(Pane::Sessions),
        main: plan.workspace.width,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs(viewport_width: f32) -> ShellInputs {
        ShellInputs {
            scale_revision: 1,
            viewport_width,
            sidebar: SidebarPreference {
                expanded: true,
                width: 280.0,
            },
            inspector: InspectorPreference {
                visible: true,
                pinned: false,
                width: 320.0,
            },
        }
    }

    #[test]
    fn toggle_tile_inspector_opens_then_closes_the_same_tile() {
        let mut shell = ShellLayout::new(Pane::Sessions);
        assert_eq!(
            shell.toggle_tile_inspector("a", true),
            Some("a".to_string())
        );
        assert!(shell.is_inspecting("a"));
        assert_eq!(shell.toggle_tile_inspector("a", true), None);
        assert!(!shell.is_inspecting("a"));
    }

    #[test]
    fn end_drag_persists_only_after_a_move() {
        let mut shell = ShellLayout::new(Pane::Sessions);
        shell.begin_drag(Pane::Sessions, 280.0);
        assert_eq!(shell.end_drag(), ShellChange::None);
        shell.begin_drag(Pane::Sessions, 280.0);
        let plan = shell.plan(&inputs(1200.0));
        assert!(matches!(
            shell.drag_to(400.0, 1200.0, &plan, |value| value),
            ShellChange::Live(Pane::Sessions, _)
        ));
        assert!(matches!(
            shell.end_drag(),
            ShellChange::Persist(Pane::Sessions, _)
        ));
        assert_eq!(shell.end_drag(), ShellChange::None);
    }

    #[test]
    fn reveal_in_split_toggles_focused_tile_only_when_closed() {
        let mut shell = ShellLayout::new(Pane::Sessions);
        let split = |focused_tile| RevealInputs {
            in_split: true,
            focused_tile,
            inspector_open: true,
        };
        assert_eq!(
            shell.reveal_inspector(&split(Some("a"))),
            Reveal::FloatingToggle("a".to_string())
        );
        shell.toggle_tile_inspector("a", true);
        assert_eq!(shell.reveal_inspector(&split(Some("a"))), Reveal::OpenPane);
        let docked = RevealInputs {
            in_split: false,
            focused_tile: None,
            inspector_open: true,
        };
        assert_eq!(shell.reveal_inspector(&docked), Reveal::OpenPane);
        shell.recent = Pane::Inspector;
        assert_eq!(
            shell.reveal_inspector(&RevealInputs {
                in_split: false,
                focused_tile: None,
                inspector_open: true,
            }),
            Reveal::Nothing
        );
    }
}
