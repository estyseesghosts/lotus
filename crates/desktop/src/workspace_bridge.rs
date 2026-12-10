//! The seam between the Silvestris workspace widget and LOTUS's public workspace.
//!
//! `TiledWorkspace` commits a gesture locally before it can tell anyone, so it cannot
//! be the second authority for what LOTUS shows. This bridge treats the widget model as
//! a projection of the last acknowledged supervisor revision and turns its local result
//! into one public [`Operation`]. A proposal carries the public revision it was captured
//! at; the next acknowledgement either installs the returned projection or restores the
//! newest authoritative one.
//!
//! Widget revisions and public revisions advance independently: the widget also moves for
//! selection and focus, while one public transaction may be several model operations.

use std::collections::BTreeMap;

use gpui::{Context, Focusable, Window};
use lotus_session::workspace::{
    Axis, Layout, Operation, ScreenLayout, Snapshot, Viewport, RATIO_MAX, RATIO_MIN, WORKSPACE_ID,
};
use silvestris::tiling::model::{
    GroupId, NodeSpec, SplitAxis, TilingPolicy, ViewInstanceId, Workspace, WorkspaceController,
};
use silvestris::tiling::TiledWorkspace;

/// Stable session-to-view mapping. The identity outlives placement and content reloads.
#[derive(Debug, Clone, Default)]
pub(crate) struct ViewIds {
    next: u64,
    by_session: BTreeMap<String, ViewInstanceId>,
    by_view: BTreeMap<ViewInstanceId, String>,
}

impl ViewIds {
    /// The view of `session`, allocated on first use.
    pub(crate) fn view(&mut self, session: &str) -> ViewInstanceId {
        if let Some(view) = self.by_session.get(session) {
            return *view;
        }
        let view = ViewInstanceId(self.next);
        self.next += 1;
        self.by_session.insert(session.to_string(), view);
        self.by_view.insert(view, session.to_string());
        view
    }

    /// The live session a view belongs to, if it is still known.
    #[must_use]
    pub(crate) fn session(&self, view: ViewInstanceId) -> Option<&str> {
        self.by_view.get(&view).map(String::as_str)
    }

    /// The view of a live session, without allocating one.
    #[must_use]
    pub(crate) fn existing(&self, session: &str) -> Option<ViewInstanceId> {
        self.by_session.get(session).copied()
    }

    /// Allocate views for source rows before they are drawn. Candidate drags
    /// must arrive with an id the projection already knows.
    pub(crate) fn views<'a>(&mut self, sessions: impl IntoIterator<Item = &'a str>) {
        for session in sessions {
            self.view(session);
        }
    }
}

/// Why a controller could not be built from a snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProjectionError {
    /// The snapshot names the same session in both tiles.
    Duplicate,
    /// A session is missing its stable view.
    MissingView,
    /// The model refused the projection tree.
    Shape,
    /// The model refused to focus the snapshot's focused tile (F2):
    /// surfaced instead of silently showing focus on the wrong pane.
    Focus(String),
}

/// Builds a widget controller that projects exactly `snapshot`.
///
/// A public `Auto` split has no committed orientation. The widget still needs
/// one, so the bridge draws the measured choice while the public snapshot keeps
/// `Auto`; `measured_axis` is that choice, refreshed from the mounted bounds.
pub(crate) fn project(
    snapshot: &Snapshot,
    ids: &mut ViewIds,
    measured_axis: Axis,
) -> Result<WorkspaceController, ProjectionError> {
    project_with(snapshot, ids, measured_axis, apply_focus)
}

/// `project` with the focus step supplied, so a test can make it fail.
fn project_with(
    snapshot: &Snapshot,
    ids: &mut ViewIds,
    measured_axis: Axis,
    focus: impl FnOnce(&mut WorkspaceController, GroupId) -> Result<(), ProjectionError>,
) -> Result<WorkspaceController, ProjectionError> {
    let spec = match &snapshot.layout {
        Layout::Empty => None,
        Layout::Single { session, .. } => Some(NodeSpec::group([ids.view(session)])),
        Layout::Split {
            first,
            second,
            axis,
            ratio,
            ..
        } => {
            if first == second {
                return Err(ProjectionError::Duplicate);
            }
            let first = ids.view(first);
            let second = ids.view(second);
            let axis = match axis {
                Axis::Horizontal => SplitAxis::Columns,
                Axis::Vertical => SplitAxis::Rows,
                Axis::Auto => match measured_axis {
                    Axis::Vertical => SplitAxis::Rows,
                    Axis::Auto | Axis::Horizontal => SplitAxis::Columns,
                },
            };
            Some(NodeSpec::split(
                axis,
                ratio.clamp(RATIO_MIN, RATIO_MAX),
                NodeSpec::group([first]),
                NodeSpec::group([second]),
            ))
        }
    };
    let workspace = match spec {
        None => Workspace::new(WORKSPACE_ID),
        Some(spec) => {
            Workspace::from_spec(WORKSPACE_ID, spec).map_err(|_| ProjectionError::Shape)?
        }
    };
    let mut controller = WorkspaceController::new(workspace, TilingPolicy::two_pane())
        .map_err(|_| ProjectionError::Shape)?;
    if let (Layout::Split { second, .. }, Viewport::Second) =
        (&snapshot.layout, snapshot.focused_viewport)
    {
        let view = ids.existing(second).ok_or(ProjectionError::MissingView)?;
        let group = controller
            .workspace()
            .group_of(view)
            .map(|group| group.id())
            .ok_or(ProjectionError::MissingView)?;
        focus(&mut controller, group)?;
    }
    Ok(controller)
}

/// Focus `group` in a freshly projected controller, mapping a refusal
/// to `ProjectionError::Focus` (F2) instead of discarding it and
/// leaving the widget focused on the wrong pane.
fn apply_focus(
    controller: &mut WorkspaceController,
    group: GroupId,
) -> Result<(), ProjectionError> {
    let revision = controller.workspace().revision();
    controller
        .apply(
            silvestris::tiling::model::Operation::Focus { group },
            revision,
        )
        .map(|_| ())
        .map_err(|error| ProjectionError::Focus(error.to_string()))
}

/// What the widget intends, after one local gesture.
#[derive(Debug, Clone, PartialEq)]
#[must_use]
pub(crate) struct Proposal {
    /// Public revision the gesture started from.
    pub base: u64,
    /// The one public operation that expresses the local result.
    pub operation: Operation,
}

/// Why a gesture could not become a proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub(crate) enum Refusal {
    /// A prior proposal is waiting for the supervisor.
    Outstanding,
    /// The gesture started from a revision that has already moved.
    Stale,
    /// The local model differs only in state the public workspace does not own.
    NoChange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GestureKind {
    Row,
    Divider,
    Header,
}

/// A user gesture and the public revision captured when it began.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Gesture {
    pub revision: u64,
    pub kind: GestureKind,
}

/// Origin revisions of direct manipulation, kept beside the widget because the
/// framework's own drag does not carry the public revision.
#[derive(Debug, Clone, Default)]
pub(crate) struct InteractionSidecar {
    active: Option<Gesture>,
}

impl InteractionSidecar {
    /// Capture the public revision on pointer-down or key invocation.
    pub(crate) fn begin(&mut self, kind: GestureKind, revision: u64) -> Result<Gesture, Refusal> {
        if self.active.is_some() {
            return Err(Refusal::Outstanding);
        }
        let gesture = Gesture { revision, kind };
        self.active = Some(gesture.clone());
        Ok(gesture)
    }

    /// Reject a late release tagged with an old base. Consumes the gesture.
    pub(crate) fn finish(&mut self, current: u64) -> Result<Gesture, Refusal> {
        let Some(gesture) = self.active.take() else {
            return Err(Refusal::Stale);
        };
        if gesture.revision != current {
            return Err(Refusal::Stale);
        }
        Ok(gesture)
    }

    /// An external commit cancels the gesture instead of letting it commit later.
    pub(crate) fn cancel(&mut self) {
        self.active = None;
    }

    #[must_use]
    pub(crate) fn active(&self) -> Option<&Gesture> {
        self.active.as_ref()
    }
}

/// What a reducer did with one observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub(crate) enum Admission {
    Applied,
    /// A layout for an older (or differently-shaped same) public revision arrived.
    StaleRevision,
    /// The same revision only refreshed non-layout telemetry.
    TelemetryOnly,
}

/// The acknowledged workspace and the proposals waiting for it.
#[derive(Debug, Clone, Default)]
pub(crate) struct WorkspaceBridge {
    acknowledged: Snapshot,
    ids: ViewIds,
    pending: Option<Proposal>,
    interactions: InteractionSidecar,
    /// The measured orientation drawn for a public `Auto` axis. Never
    /// published: an `Auto` snapshot stays `Auto` after a resize.
    measured_axis: Axis,
}

impl WorkspaceBridge {
    #[must_use]
    pub(crate) fn acknowledged(&self) -> &Snapshot {
        &self.acknowledged
    }

    #[must_use]
    pub(crate) fn pending(&self) -> Option<&Proposal> {
        self.pending.as_ref()
    }

    #[must_use]
    pub(crate) fn ids(&self) -> &ViewIds {
        &self.ids
    }

    pub(crate) fn ids_mut(&mut self) -> &mut ViewIds {
        &mut self.ids
    }

    #[must_use]
    pub(crate) fn interactions(&self) -> &InteractionSidecar {
        &self.interactions
    }

    pub(crate) fn interactions_mut(&mut self) -> &mut InteractionSidecar {
        &mut self.interactions
    }

    /// The orientation last measured for a public `Auto` axis.
    #[must_use]
    pub(crate) fn measured_axis(&self) -> Axis {
        self.measured_axis
    }

    /// Record the orientation Auto resolved to. The caller reconciles the
    /// widget when this changes; the public snapshot is untouched.
    pub(crate) fn set_measured_axis(&mut self, axis: Axis) {
        self.measured_axis = axis;
    }

    /// Builds the projection for the current acknowledgement.
    pub(crate) fn controller(&mut self) -> Result<WorkspaceController, ProjectionError> {
        self.controller_with(apply_focus)
    }

    fn controller_with(
        &mut self,
        focus: impl FnOnce(&mut WorkspaceController, GroupId) -> Result<(), ProjectionError>,
    ) -> Result<WorkspaceController, ProjectionError> {
        project_with(&self.acknowledged, &mut self.ids, self.measured_axis, focus)
    }

    /// Installs a newer authoritative projection. The model ack and public revision
    /// move together; a rejected proposal is dropped, and the old gesture is cleared.
    ///
    /// Ordering is by public revision only (F1): the in-process host
    /// cannot restart under a live window, so there is no generation to
    /// compare. A snapshot with a lower revision, or the same revision
    /// with a different layout, is stale — a public revision is immutable.
    pub(crate) fn acknowledge(&mut self, snapshot: Snapshot) -> Admission {
        if snapshot.revision < self.acknowledged.revision {
            return Admission::StaleRevision;
        }
        if snapshot.revision == self.acknowledged.revision && snapshot != self.acknowledged {
            return Admission::StaleRevision;
        }
        if snapshot == self.acknowledged {
            return Admission::TelemetryOnly;
        }
        self.acknowledged = snapshot;
        self.pending = None;
        self.interactions.cancel();
        Admission::Applied
    }

    /// Replace the widget's projection after an acknowledgement or rejection.
    ///
    /// `set_controller` moves focus into the workspace, so focus held by a
    /// sidebar field, modal or other outside element is put back afterwards.
    pub(crate) fn reconcile(
        &mut self,
        workspace: &mut TiledWorkspace,
        window: &mut Window,
        cx: &mut Context<'_, TiledWorkspace>,
    ) -> Result<(), ProjectionError> {
        let root = workspace.focus_handle(cx);
        let outside_focus = window
            .focused(cx)
            .filter(|focused| !root.contains(focused, window));
        let controller = self.controller()?;
        workspace.set_controller(controller, window, cx);
        if let Some(focused) = outside_focus {
            window.focus(&focused, cx);
        }
        Ok(())
    }

    /// Whether `session` is in the last acknowledged layout and may receive input.
    ///
    /// While a proposal is outstanding the unacknowledged slot is absent here,
    /// so guest input, previews and status stay on the acknowledged targets.
    #[must_use]
    pub(crate) fn accepts_input(&self, session: &str) -> bool {
        match &self.acknowledged.layout {
            Layout::Empty => false,
            Layout::Single { session: shown, .. } => shown == session,
            Layout::Split { first, second, .. } => first == session || second == session,
        }
    }

    /// Turns the widget's committed result into one proposal, or refuses while a
    /// previous proposal is outstanding.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the gesture describes one committed local change"
    )]
    pub(crate) fn propose(
        &mut self,
        local: &WorkspaceController,
        screens: &BTreeMap<String, ScreenLayout>,
        gesture: Option<Gesture>,
    ) -> Result<Proposal, Refusal> {
        if self.pending.is_some() {
            return Err(Refusal::Outstanding);
        }
        if let Some(gesture) = &gesture {
            if gesture.revision != self.acknowledged.revision {
                return Err(Refusal::Stale);
            }
        }
        let operation =
            translate(&self.acknowledged, local, &self.ids, screens).ok_or(Refusal::NoChange)?;
        let proposal = Proposal {
            base: self.acknowledged.revision,
            operation,
        };
        self.pending = Some(proposal.clone());
        Ok(proposal)
    }

    /// A proposal the supervisor refused. Returns the acknowledged projection to
    /// install; the next acknowledgement remains authoritative.
    pub(crate) fn reject(&mut self) -> Result<WorkspaceController, ProjectionError> {
        self.reject_with(apply_focus)
    }

    fn reject_with(
        &mut self,
        focus: impl FnOnce(&mut WorkspaceController, GroupId) -> Result<(), ProjectionError>,
    ) -> Result<WorkspaceController, ProjectionError> {
        self.pending = None;
        self.interactions.cancel();
        self.controller_with(focus)
    }

    /// Whether an acknowledgement for `public_revision` completes the pending proposal.
    #[must_use]
    #[cfg(test)]
    pub(crate) fn accepts(&self, public_revision: u64) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|proposal| public_revision > proposal.base)
    }
}

/// One public operation expressing the difference between the acknowledged snapshot
/// and the widget's committed tree. `None` when there is nothing to commit.
pub(crate) fn translate(
    acknowledged: &Snapshot,
    local: &WorkspaceController,
    ids: &ViewIds,
    screens: &BTreeMap<String, ScreenLayout>,
) -> Option<Operation> {
    let groups = local_groups(local, ids);
    let focused = focused_session(local, ids);
    match groups.as_slice() {
        [] => None,
        [(_, sessions)] => single_operation(acknowledged, sessions.first()?),
        [(_, first), (_, second), ..] => split_operation(
            acknowledged,
            local,
            first.first()?,
            second.first()?,
            focused.as_deref(),
            screens,
        ),
    }
}

/// The sessions of every group in the mounted widget.
fn local_groups(local: &WorkspaceController, ids: &ViewIds) -> Vec<(GroupId, Vec<String>)> {
    let mut groups = Vec::new();
    for group in local.workspace().groups() {
        let mut sessions = Vec::new();
        for view in group.tabs() {
            if let Some(session) = ids.session(*view) {
                sessions.push(session.to_string());
            }
        }
        groups.push((group.id(), sessions));
    }
    groups
}

fn focused_session(local: &WorkspaceController, ids: &ViewIds) -> Option<String> {
    local
        .workspace()
        .focused_view()
        .and_then(|view| ids.session(view))
        .map(str::to_string)
}

/// A widget showing one session maps to a single-view operation.
fn single_operation(acknowledged: &Snapshot, session: &str) -> Option<Operation> {
    match &acknowledged.layout {
        Layout::Single { session: shown, .. } if shown == session => None,
        _ => Some(Operation::Single {
            session: session.to_string(),
        }),
    }
}

/// A split maps to the axis, ratio, focus or swap operation that changed.
fn split_operation(
    acknowledged: &Snapshot,
    local: &WorkspaceController,
    first: &str,
    second: &str,
    focused: Option<&str>,
    screens: &BTreeMap<String, ScreenLayout>,
) -> Option<Operation> {
    let workspace = local.workspace();
    let split = workspace.splits().next()?;
    let axis = match split.axis() {
        SplitAxis::Columns => Axis::Horizontal,
        SplitAxis::Rows => Axis::Vertical,
    };
    let ratio = split.ratio().get();
    match &acknowledged.layout {
        Layout::Split {
            first: a,
            second: b,
            axis: old_axis,
            ..
        } if a == first && b == second && matches_axis(axis, *old_axis) => {
            let old_ratio = match &acknowledged.layout {
                Layout::Split { ratio, .. } => *ratio,
                _ => ratio,
            };
            if (ratio - old_ratio).abs() > f32::EPSILON {
                return Some(Operation::SetRatio { ratio });
            }
            let viewport = if focused == Some(second) {
                Viewport::Second
            } else {
                Viewport::First
            };
            if viewport != acknowledged.focused_viewport {
                return Some(Operation::FocusViewport { viewport });
            }
            None
        }
        Layout::Split {
            first: a,
            second: b,
            ..
        } if a == second && b == first => Some(Operation::Swap),
        Layout::Split {
            first: a,
            second: b,
            ..
        } if a == first && b == second => Some(Operation::SetAxis { axis }),
        _ => Some(Operation::Tile {
            first: first.to_string(),
            second: second.to_string(),
            axis: Some(axis),
            ratio: Some(ratio),
            screens: Some([
                screens.get(first).copied().unwrap_or(ScreenLayout::Auto),
                screens.get(second).copied().unwrap_or(ScreenLayout::Auto),
            ]),
        }),
    }
}

fn matches_axis(measured: Axis, requested: Axis) -> bool {
    requested == Axis::Auto || measured == requested
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Propose a local change, asserting it was admitted at the acknowledged revision.
    pub(super) fn propose(
        bridge: &mut WorkspaceBridge,
        local: &WorkspaceController,
        gesture: Option<Gesture>,
    ) {
        let proposal = bridge
            .propose(local, &BTreeMap::new(), gesture)
            .expect("the proposal is admitted");
        assert_eq!(proposal.base, bridge.acknowledged().revision);
    }

    /// Acknowledge a committed snapshot, asserting that it applied.
    pub(super) fn acknowledge(bridge: &mut WorkspaceBridge, snapshot: Snapshot) {
        assert_eq!(
            bridge.acknowledge(snapshot),
            Admission::Applied,
            "a committed snapshot applies"
        );
    }

    use silvestris::tiling::model::Ratio;

    pub(super) fn split_snapshot(first: &str, second: &str, ratio: f32, revision: u64) -> Snapshot {
        Snapshot {
            revision,
            layout: Layout::Split {
                first: first.to_string(),
                second: second.to_string(),
                axis: Axis::Horizontal,
                ratio,
                screens: [ScreenLayout::Auto; 2],
            },
            focused_viewport: Viewport::First,
        }
    }

    fn split_controller(
        bridge: &mut WorkspaceBridge,
        first: &str,
        second: &str,
        ratio: f32,
        revision: u64,
    ) -> WorkspaceController {
        acknowledge(bridge, split_snapshot(first, second, ratio, revision));
        bridge.controller().expect("the snapshot projects")
    }

    fn ratio_of(controller: &WorkspaceController) -> f32 {
        controller
            .workspace()
            .splits()
            .next()
            .expect("a split")
            .ratio()
            .get()
    }

    fn split_id(controller: &WorkspaceController) -> silvestris::tiling::model::SplitId {
        controller
            .workspace()
            .splits()
            .next()
            .expect("a split")
            .id()
    }

    #[test]
    fn projection_round_trips_to_no_operation() {
        let mut bridge = WorkspaceBridge::default();
        let local = split_controller(&mut bridge, "a", "b", 0.5, 1);
        assert_eq!(
            translate(bridge.acknowledged(), &local, &bridge.ids, &BTreeMap::new()),
            None
        );
    }

    #[test]
    fn a_single_projection_round_trips_to_no_operation() {
        let mut bridge = WorkspaceBridge::default();
        acknowledge(
            &mut bridge,
            Snapshot {
                revision: 1,
                layout: Layout::Single {
                    session: "a".to_string(),
                    screens: ScreenLayout::Auto,
                },
                focused_viewport: Viewport::First,
            },
        );
        let local = bridge.controller().expect("the snapshot projects");
        assert_eq!(
            translate(bridge.acknowledged(), &local, &bridge.ids, &BTreeMap::new()),
            None,
            "already showing the single session needs no operation"
        );
    }

    #[test]
    fn a_ratio_difference_of_exactly_epsilon_is_no_request() {
        let mut bridge = WorkspaceBridge::default();
        let mut local = split_controller(&mut bridge, "a", "b", 0.5, 1);
        let revision = local.workspace().revision();
        local
            .apply(
                silvestris::tiling::model::Operation::SetRatio {
                    split: split_id(&local),
                    ratio: Ratio::new(0.5 + f32::EPSILON).expect("ratio in range"),
                },
                revision,
            )
            .expect("the ratio fits");
        assert_eq!(
            translate(bridge.acknowledged(), &local, &bridge.ids, &BTreeMap::new()),
            None,
            "a difference of exactly EPSILON is below the request threshold"
        );
    }

    #[test]
    fn a_session_shared_with_the_acknowledged_split_is_a_tile_not_a_swap() {
        let mut bridge = WorkspaceBridge::default();
        let local = split_controller(&mut bridge, "a", "b", 0.5, 1);
        // The acknowledged split shares only its first session with the
        // local second tile; the swap needs both slots exchanged.
        acknowledge(&mut bridge, split_snapshot("b", "c", 0.5, 2));
        let operation = translate(bridge.acknowledged(), &local, &bridge.ids, &BTreeMap::new())
            .expect("the change is representable");
        assert!(
            matches!(operation, Operation::Tile { .. }),
            "one shared session in one slot is a retile, got {operation:?}"
        );
    }

    #[test]
    fn a_divider_gesture_becomes_one_ratio_request() {
        let mut bridge = WorkspaceBridge::default();
        let mut local = split_controller(&mut bridge, "a", "b", 0.5, 3);
        let revision = local.workspace().revision();
        local
            .apply(
                silvestris::tiling::model::Operation::SetRatio {
                    split: split_id(&local),
                    ratio: Ratio::new(0.7).unwrap(),
                },
                revision,
            )
            .expect("the ratio fits");
        let gesture = bridge
            .interactions_mut()
            .begin(GestureKind::Divider, 3)
            .expect("no gesture is active");
        let proposal = bridge
            .propose(&local, &BTreeMap::new(), Some(gesture))
            .expect("the change is representable");
        assert_eq!(proposal.base, 3);
        assert_eq!(proposal.operation, Operation::SetRatio { ratio: 0.7 });
    }

    #[test]
    fn a_group_swap_becomes_a_swap_request() {
        let mut bridge = WorkspaceBridge::default();
        let mut local = split_controller(&mut bridge, "a", "b", 0.5, 4);
        let revision = local.workspace().revision();
        local
            .apply(
                silvestris::tiling::model::Operation::SwapGroups {
                    first: GroupId(1),
                    second: GroupId(2),
                },
                revision,
            )
            .expect("two groups swap");
        let proposal = bridge
            .propose(&local, &BTreeMap::new(), None)
            .expect("the swap is representable");
        assert_eq!(proposal.operation, Operation::Swap);
    }

    #[test]
    fn untiling_translates_to_single() {
        let mut bridge = WorkspaceBridge::default();
        let mut local = split_controller(&mut bridge, "a", "b", 0.5, 5);
        let revision = local.workspace().revision();
        local
            .apply(
                silvestris::tiling::model::Operation::RemoveGroup { group: GroupId(2) },
                revision,
            )
            .expect("one group leaves");
        let proposal = bridge
            .propose(&local, &BTreeMap::new(), None)
            .expect("a single group is representable");
        assert_eq!(
            proposal.operation,
            Operation::Single {
                session: "a".to_string()
            }
        );
    }

    #[test]
    fn a_pending_proposal_gates_the_next_gesture() {
        let mut bridge = WorkspaceBridge::default();
        let mut local = split_controller(&mut bridge, "a", "b", 0.5, 6);
        let revision = local.workspace().revision();
        local
            .apply(
                silvestris::tiling::model::Operation::SetRatio {
                    split: split_id(&local),
                    ratio: Ratio::new(0.6).unwrap(),
                },
                revision,
            )
            .expect("the ratio fits");
        propose(&mut bridge, &local, None);
        assert!(
            bridge.pending().is_some(),
            "the queued proposal is visible to the caller"
        );
        assert_eq!(
            bridge.propose(&local, &BTreeMap::new(), None),
            Err(Refusal::Outstanding)
        );
        assert!(bridge.accepts(7));
        assert!(!bridge.accepts(6));
    }

    #[test]
    fn an_external_commit_makes_the_release_stale() {
        let mut bridge = WorkspaceBridge::default();
        let local = split_controller(&mut bridge, "a", "b", 0.5, 1);
        let gesture = bridge
            .interactions_mut()
            .begin(GestureKind::Divider, 1)
            .expect("no gesture is active");
        assert_eq!(
            bridge.acknowledge(split_snapshot("b", "a", 0.5, 2)),
            Admission::Applied
        );
        // The release still carries the old base, and the sidecar was cleared.
        assert_eq!(
            bridge.propose(&local, &BTreeMap::new(), Some(gesture)),
            Err(Refusal::Stale)
        );
        assert_eq!(bridge.interactions_mut().finish(1), Err(Refusal::Stale));
    }

    #[test]
    fn a_gesture_finishes_only_at_its_own_revision() {
        let mut bridge = WorkspaceBridge::default();
        let gesture = bridge
            .interactions_mut()
            .begin(GestureKind::Divider, 5)
            .expect("no gesture is active");
        assert_eq!(
            bridge.interactions().active(),
            Some(&gesture),
            "the sidecar exposes the in-flight gesture"
        );
        assert_eq!(
            bridge.interactions_mut().finish(6),
            Err(Refusal::Stale),
            "a release tagged with another revision is stale"
        );
        bridge
            .interactions_mut()
            .begin(GestureKind::Divider, 7)
            .expect("the refusal consumed the gesture");
        assert_eq!(
            bridge.interactions_mut().finish(7),
            Ok(Gesture {
                revision: 7,
                kind: GestureKind::Divider,
            }),
            "a release at the gesture's own revision commits"
        );
    }

    #[test]
    fn a_second_focused_widget_round_trips_to_no_operation() {
        let mut bridge = WorkspaceBridge::default();
        let mut snapshot = split_snapshot("a", "b", 0.5, 1);
        snapshot.focused_viewport = Viewport::Second;
        acknowledge(&mut bridge, snapshot);
        let local = bridge.controller().expect("the snapshot projects");
        assert_eq!(
            translate(bridge.acknowledged(), &local, &bridge.ids, &BTreeMap::new()),
            None,
            "the widget's focused session is the acknowledged second viewport"
        );
    }

    /// F2: a Second-focused snapshot projects focus onto the second
    /// group — the widget and the public snapshot agree (previously
    /// the Focus result was discarded and could silently disagree).
    #[test]
    fn second_focused_snapshot_focuses_the_second_group() {
        let mut bridge = WorkspaceBridge::default();
        let mut snapshot = split_snapshot("a", "b", 0.5, 3);
        snapshot.focused_viewport = Viewport::Second;
        acknowledge(&mut bridge, snapshot);
        let controller = bridge.controller().expect("the snapshot projects");
        let second_view = bridge.ids().existing("b").expect("b has a view");
        let second_group = controller
            .workspace()
            .group_of(second_view)
            .expect("b is placed")
            .id();
        assert_eq!(
            controller.workspace().focused_group(),
            Some(second_group),
            "widget focus is the snapshot's second tile"
        );
    }

    /// F2: a refused Focus surfaces as ProjectionError::Focus instead
    /// of being discarded.
    #[test]
    fn apply_focus_reports_refusal_for_an_unknown_group() {
        let mut bridge = WorkspaceBridge::default();
        acknowledge(&mut bridge, split_snapshot("a", "b", 0.5, 3));
        let mut controller = bridge.controller().expect("the snapshot projects");
        let error = apply_focus(&mut controller, GroupId(u64::MAX))
            .expect_err("an unknown group must be refused");
        assert!(
            matches!(error, ProjectionError::Focus(_)),
            "refusal mapped to Focus: {error:?}"
        );
    }

    /// F2 trap: rejecting a proposal after a Second-focused
    /// acknowledgement restores that focused projection, not a
    /// stale first-pane focus.
    #[test]
    fn rejection_restores_the_focused_acknowledged_projection() {
        let mut bridge = WorkspaceBridge::default();
        let mut snapshot = split_snapshot("a", "b", 0.4, 2);
        snapshot.focused_viewport = Viewport::Second;
        acknowledge(&mut bridge, snapshot);
        let mut local = bridge.controller().expect("the snapshot projects");
        let revision = local.workspace().revision();
        local
            .apply(
                silvestris::tiling::model::Operation::SetRatio {
                    split: split_id(&local),
                    ratio: Ratio::new(0.7).unwrap(),
                },
                revision,
            )
            .expect("the ratio fits");
        propose(&mut bridge, &local, None);
        let restored = bridge.reject().expect("the snapshot projects");
        let second_view = bridge.ids().existing("b").expect("b has a view");
        let second_group = restored
            .workspace()
            .group_of(second_view)
            .expect("b is placed")
            .id();
        assert_eq!(
            restored.workspace().focused_group(),
            Some(second_group),
            "rejection restored the acknowledged Second focus"
        );
        assert_eq!(ratio_of(&restored), 0.4);
    }

    /// F2 trap: when projecting the acknowledged snapshot during a
    /// rejection fails to focus, no stale proposal projection is
    /// installed and the acknowledged snapshot stays authoritative.
    #[test]
    fn a_focus_failure_during_rejection_keeps_the_acknowledged_projection() {
        let mut bridge = WorkspaceBridge::default();
        let mut snapshot = split_snapshot("a", "b", 0.4, 2);
        snapshot.focused_viewport = Viewport::Second;
        acknowledge(&mut bridge, snapshot);
        let mut local = bridge.controller().expect("the snapshot projects");
        let revision = local.workspace().revision();
        local
            .apply(
                silvestris::tiling::model::Operation::SetRatio {
                    split: split_id(&local),
                    ratio: Ratio::new(0.7).unwrap(),
                },
                revision,
            )
            .expect("the ratio fits");
        propose(&mut bridge, &local, None);
        let error = bridge
            .reject_with(|_, _| Err(ProjectionError::Focus("injected refusal".into())))
            .expect_err("the injected focus failure surfaces");
        assert!(
            matches!(error, ProjectionError::Focus(_)),
            "the failure keeps its Focus variant: {error:?}"
        );
        assert!(
            bridge.pending().is_none(),
            "the dropped proposal is not left pending"
        );
        assert_eq!(
            bridge.acknowledged().revision,
            2,
            "the acknowledged snapshot is unchanged"
        );
        let restored = bridge.reject().expect("a later projection succeeds");
        assert_eq!(
            ratio_of(&restored),
            0.4,
            "the widget is restored from the acknowledged snapshot, not the proposal"
        );
    }

    #[test]
    fn rejection_restores_the_authoritative_projection() {
        let mut bridge = WorkspaceBridge::default();
        let mut local = split_controller(&mut bridge, "a", "b", 0.4, 2);
        let revision = local.workspace().revision();
        local
            .apply(
                silvestris::tiling::model::Operation::SetRatio {
                    split: split_id(&local),
                    ratio: Ratio::new(0.7).unwrap(),
                },
                revision,
            )
            .expect("the ratio fits");
        propose(&mut bridge, &local, None);
        let restored = bridge.reject().expect("the snapshot projects");
        assert!(bridge.pending().is_none());
        assert_eq!(bridge.acknowledged().revision, 2);
        assert_eq!(
            translate(
                bridge.acknowledged(),
                &restored,
                &bridge.ids,
                &BTreeMap::new()
            ),
            None
        );
        assert_eq!(ratio_of(&restored), 0.4);
    }

    #[test]
    fn a_second_project_keeps_view_identity() {
        let mut ids = ViewIds::default();
        let a = ids.view("a");
        let b = ids.view("b");
        assert_eq!(ids.view("a"), a);
        assert_ne!(a, b);
        assert_eq!(ids.session(a), Some("a"));
        assert_eq!(ids.existing("b"), Some(b));
        assert_eq!(ids.existing("c"), None);
    }

    #[test]
    fn two_rapid_gestures_are_serialized() {
        let mut bridge = WorkspaceBridge::default();
        let mut local = split_controller(&mut bridge, "a", "b", 0.5, 10);
        let revision = local.workspace().revision();
        local
            .apply(
                silvestris::tiling::model::Operation::SetRatio {
                    split: split_id(&local),
                    ratio: Ratio::new(0.3).unwrap(),
                },
                revision,
            )
            .expect("the ratio fits");
        let first = bridge
            .interactions_mut()
            .begin(GestureKind::Divider, 10)
            .expect("no gesture is active");
        propose(&mut bridge, &local, Some(first));
        assert_eq!(
            bridge.interactions_mut().begin(GestureKind::Divider, 10),
            Err(Refusal::Outstanding)
        );
    }

    #[test]
    fn an_unchanged_projection_is_no_proposal() {
        let mut bridge = WorkspaceBridge::default();
        let local = split_controller(&mut bridge, "a", "b", 0.5, 11);
        assert_eq!(
            bridge.propose(&local, &BTreeMap::new(), None),
            Err(Refusal::NoChange)
        );
        assert!(bridge.pending().is_none());
    }

    #[test]
    fn a_public_revision_cannot_change_layout() {
        let mut bridge = WorkspaceBridge::default();
        acknowledge(&mut bridge, split_snapshot("a", "b", 0.5, 12));
        assert_eq!(
            bridge.acknowledge(split_snapshot("b", "a", 0.5, 12)),
            Admission::StaleRevision
        );
        assert_eq!(
            bridge.acknowledged().layout,
            split_snapshot("a", "b", 0.5, 12).layout
        );
    }

    /// F1 regression trap: re-acknowledging the identical snapshot is
    /// telemetry-only — it neither reapplies layout nor drops a
    /// pending proposal.
    #[test]
    fn telemetry_only_reacknowledgement_keeps_projection() {
        let mut bridge = WorkspaceBridge::default();
        acknowledge(&mut bridge, split_snapshot("a", "b", 0.5, 20));
        assert_eq!(
            bridge.acknowledge(split_snapshot("a", "b", 0.5, 20)),
            Admission::TelemetryOnly
        );
        assert_eq!(bridge.acknowledged().revision, 20);
    }

    #[test]
    fn acknowledgement_barriers_do_not_move_backwards() {
        let mut bridge = WorkspaceBridge::default();
        acknowledge(&mut bridge, split_snapshot("a", "b", 0.5, 20));
        assert_eq!(
            bridge.acknowledge(split_snapshot("b", "a", 0.5, 22)),
            Admission::Applied
        );
        assert_eq!(
            bridge.acknowledge(split_snapshot("a", "b", 0.5, 21)),
            Admission::StaleRevision
        );
        assert_eq!(bridge.acknowledged().revision, 22);
    }

    #[test]
    fn auto_does_not_masquerade_as_an_explicit_axis_request() {
        let mut bridge = WorkspaceBridge::default();
        acknowledge(
            &mut bridge,
            Snapshot {
                revision: 30,
                layout: Layout::Split {
                    first: "a".to_string(),
                    second: "b".to_string(),
                    axis: Axis::Auto,
                    ratio: 0.5,
                    screens: [ScreenLayout::Auto; 2],
                },
                focused_viewport: Viewport::First,
            },
        );
        let mut local = bridge.controller().expect("the snapshot projects");
        let revision = local.workspace().revision();
        local
            .apply(
                silvestris::tiling::model::Operation::Reorient {
                    split: split_id(&local),
                    axis: SplitAxis::Rows,
                },
                revision,
            )
            .expect("the split reorients");
        assert_eq!(
            bridge.propose(&local, &BTreeMap::new(), None),
            Err(Refusal::NoChange)
        );
    }

    #[test]
    fn an_explicit_axis_change_is_one_public_operation() {
        let mut bridge = WorkspaceBridge::default();
        let mut local = split_controller(&mut bridge, "a", "b", 0.5, 31);
        let revision = local.workspace().revision();
        local
            .apply(
                silvestris::tiling::model::Operation::Reorient {
                    split: split_id(&local),
                    axis: SplitAxis::Rows,
                },
                revision,
            )
            .expect("the split reorients");
        let proposal = bridge
            .propose(&local, &BTreeMap::new(), None)
            .expect("the axis is explicit");
        assert_eq!(
            proposal.operation,
            Operation::SetAxis {
                axis: Axis::Vertical
            }
        );
    }

    #[test]
    fn a_pending_slot_is_not_an_input_target() {
        let mut bridge = WorkspaceBridge::default();
        acknowledge(
            &mut bridge,
            Snapshot {
                revision: 32,
                layout: Layout::Single {
                    session: "a".to_string(),
                    screens: ScreenLayout::Auto,
                },
                focused_viewport: Viewport::First,
            },
        );
        let local = project(
            &Snapshot {
                revision: 33,
                layout: Layout::Single {
                    session: "b".to_string(),
                    screens: ScreenLayout::Auto,
                },
                focused_viewport: Viewport::First,
            },
            &mut bridge.ids,
            Axis::Horizontal,
        )
        .expect("the local projection is legal");
        propose(&mut bridge, &local, None);
        assert!(bridge.accepts_input("a"));
        assert!(!bridge.accepts_input("b"));
        assert_eq!(bridge.acknowledged().revision, 32);
    }

    #[test]
    fn mcp_focus_change_cancels_a_drag_release() {
        let mut bridge = WorkspaceBridge::default();
        let local = split_controller(&mut bridge, "a", "b", 0.5, 40);
        let gesture = bridge
            .interactions_mut()
            .begin(GestureKind::Divider, 40)
            .expect("no gesture is active");
        let mut moved = split_snapshot("a", "b", 0.5, 41);
        moved.focused_viewport = Viewport::Second;
        assert_eq!(bridge.acknowledge(moved), Admission::Applied);
        assert_eq!(
            bridge.propose(&local, &BTreeMap::new(), Some(gesture)),
            Err(Refusal::Stale)
        );
        assert!(!bridge.accepts_input("new"));
        assert!(bridge.accepts_input("b"));
    }
}

#[cfg(test)]
#[expect(
    clippy::too_many_lines,
    reason = "test scenarios stay under S03's 120-line test limit"
)]
mod widget_tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    use silvestris::tiling::model::Ratio;

    use gpui::prelude::Context;
    use gpui::prelude::InteractiveElement;
    use gpui::prelude::IntoElement;
    use gpui::prelude::ParentElement;
    use gpui::prelude::Render;
    use gpui::prelude::Styled;
    use gpui::AppContext as _;
    use gpui::{div, App, Entity, FocusHandle, TestAppContext, Window};

    struct Label {
        focus: FocusHandle,
    }

    impl Render for Label {
        fn render(&mut self, _: &mut Window, _: &mut Context<'_, Self>) -> impl IntoElement {
            div().size_full().track_focus(&self.focus)
        }
    }

    struct Provider;

    impl silvestris::tiling::ViewProvider for Provider {
        fn content(
            &mut self,
            _: ViewInstanceId,
            _: &mut Window,
            cx: &mut App,
        ) -> silvestris::tiling::ViewContent {
            let label = cx.new(|cx| Label {
                focus: cx.focus_handle(),
            });
            let focus = label.read(cx).focus.clone();
            silvestris::tiling::ViewContent {
                view: label.into(),
                focus,
            }
        }

        fn presentation(&self, _: ViewInstanceId, _: &App) -> silvestris::tiling::ViewPresentation {
            silvestris::tiling::ViewPresentation::new("console").minimum(80.0, 60.0)
        }
    }

    struct Root {
        sidebar: Option<Entity<Label>>,
        workspace: Entity<TiledWorkspace>,
    }

    impl Render for Root {
        fn render(&mut self, _: &mut Window, _: &mut Context<'_, Self>) -> impl IntoElement {
            let mut root = div().size_full();
            if let Some(sidebar) = &self.sidebar {
                root = root.child(sidebar.clone());
            }
            root.child(self.workspace.clone())
        }
    }

    fn changed_count(events: &Rc<RefCell<Vec<silvestris::tiling::WorkspaceEvent>>>) -> usize {
        events
            .borrow()
            .iter()
            .filter(|event| matches!(event, silvestris::tiling::WorkspaceEvent::Changed(_)))
            .count()
    }

    fn ratio_of(workspace: &TiledWorkspace) -> f32 {
        workspace
            .controller()
            .workspace()
            .splits()
            .next()
            .expect("a split")
            .ratio()
            .get()
    }

    #[test]
    fn a_widget_commit_becomes_one_public_proposal() {
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            );
        });
        let changed = Rc::new(RefCell::new(Vec::new()));
        let bridge = Rc::new(RefCell::new(WorkspaceBridge::default()));
        let (root, cx) = app.add_window_view(|window, cx| {
            let controller = {
                let mut bridge = bridge.borrow_mut();
                tests::acknowledge(&mut bridge, tests::split_snapshot("a", "b", 0.5, 10));
                bridge.controller().expect("the snapshot projects")
            };
            let agent = cx.new(|cx| TiledWorkspace::new(controller, Provider, window, cx));
            let seen = changed.clone();
            cx.subscribe(&agent, move |_, _, event, _| {
                seen.borrow_mut().push(event.clone());
            })
            .detach();
            Root {
                sidebar: None,
                workspace: agent,
            }
        });
        let workspace = cx.read(|cx| root.read(cx).workspace.clone());
        let split = cx.read(|cx| {
            workspace
                .read(cx)
                .controller()
                .workspace()
                .splits()
                .next()
                .expect("a split")
                .id()
        });
        let gesture = bridge
            .borrow_mut()
            .interactions_mut()
            .begin(GestureKind::Divider, 10)
            .expect("no gesture is active");
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace
                    .apply(
                        silvestris::tiling::model::Operation::SetRatio {
                            split,
                            ratio: Ratio::new(0.7).unwrap(),
                        },
                        window,
                        cx,
                    )
                    .expect("the ratio fits");
            });
        });
        assert_eq!(changed_count(&changed), 1);
        let local = cx.read(|cx| workspace.read(cx).controller().clone());
        let proposal = bridge
            .borrow_mut()
            .propose(&local, &BTreeMap::new(), Some(gesture))
            .expect("the local ratio is representable");
        assert_eq!(proposal.base, 10);
        assert_eq!(proposal.operation, Operation::SetRatio { ratio: 0.7 });
        assert_eq!(bridge.borrow().acknowledged().revision, 10);

        cx.update(|window, cx| {
            let mut bridge = bridge.borrow_mut();
            assert_eq!(
                bridge.acknowledge(tests::split_snapshot("a", "b", 0.7, 11)),
                Admission::Applied
            );
            workspace.update(cx, |workspace, cx| {
                bridge
                    .reconcile(workspace, window, cx)
                    .expect("the acknowledgement projects");
            });
        });
        assert_eq!(changed_count(&changed), 1);
        assert_eq!(cx.read(|cx| ratio_of(workspace.read(cx))), 0.7);
        assert_eq!(bridge.borrow().acknowledged().revision, 11);
        assert!(bridge.borrow().pending().is_none());
    }

    #[test]
    fn reconcile_restores_focus_outside_the_workspace() {
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            );
        });
        let bridge = Rc::new(RefCell::new(WorkspaceBridge::default()));
        let sidebar_focus = Rc::new(RefCell::new(None));
        let (root, cx) = app.add_window_view(|window, cx| {
            let controller = {
                let mut bridge = bridge.borrow_mut();
                tests::acknowledge(&mut bridge, tests::split_snapshot("a", "b", 0.5, 12));
                bridge.controller().expect("the snapshot projects")
            };
            let sidebar = cx.new(|cx| Label {
                focus: cx.focus_handle(),
            });
            *sidebar_focus.borrow_mut() = Some(sidebar.read(cx).focus.clone());
            let agent = cx.new(|cx| TiledWorkspace::new(controller, Provider, window, cx));
            Root {
                sidebar: Some(sidebar),
                workspace: agent,
            }
        });
        let workspace = cx.read(|cx| root.read(cx).workspace.clone());
        let sidebar_focus = sidebar_focus.borrow().clone().expect("a sidebar focus");
        cx.update(|window, cx| {
            window.focus(&sidebar_focus, cx);
            assert_eq!(window.focused(cx), Some(sidebar_focus.clone()));
            let mut bridge = bridge.borrow_mut();
            tests::acknowledge(&mut bridge, tests::split_snapshot("b", "a", 0.5, 13));
            workspace.update(cx, |workspace, cx| {
                bridge
                    .reconcile(workspace, window, cx)
                    .expect("the acknowledgement projects");
            });
        });
        assert_eq!(
            cx.update(|window, cx| window.focused(cx)),
            Some(sidebar_focus)
        );
    }

    #[test]
    fn rejection_restores_the_pinned_widget_before_another_frame() {
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            );
        });
        let changed = Rc::new(RefCell::new(Vec::new()));
        let bridge = Rc::new(RefCell::new(WorkspaceBridge::default()));
        let (root, cx) = app.add_window_view(|window, cx| {
            let controller = {
                let mut bridge = bridge.borrow_mut();
                tests::acknowledge(&mut bridge, tests::split_snapshot("a", "b", 0.5, 14));
                bridge.controller().expect("the snapshot projects")
            };
            let agent = cx.new(|cx| TiledWorkspace::new(controller, Provider, window, cx));
            let seen = changed.clone();
            cx.subscribe(&agent, move |_, _, event, _| {
                seen.borrow_mut().push(event.clone());
            })
            .detach();
            Root {
                sidebar: None,
                workspace: agent,
            }
        });
        let workspace = cx.read(|cx| root.read(cx).workspace.clone());
        let split = cx.read(|cx| {
            workspace
                .read(cx)
                .controller()
                .workspace()
                .splits()
                .next()
                .expect("a split")
                .id()
        });
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace
                    .apply(
                        silvestris::tiling::model::Operation::SetRatio {
                            split,
                            ratio: Ratio::new(0.75).unwrap(),
                        },
                        window,
                        cx,
                    )
                    .expect("the ratio fits");
                let mut bridge = bridge.borrow_mut();
                tests::propose(&mut bridge, workspace.controller(), None);
                let authoritative = bridge.reject().expect("the snapshot projects");
                workspace.set_controller(authoritative, window, cx);
            });
        });
        assert_eq!(changed_count(&changed), 1);
        assert_eq!(cx.read(|cx| ratio_of(workspace.read(cx))), 0.5);
        assert_eq!(bridge.borrow().acknowledged().revision, 14);
        assert!(bridge.borrow().pending().is_none());
        assert!(bridge.borrow().accepts_input("a"));
        assert!(!bridge.borrow().accepts_input("c"));
    }

    #[test]
    fn an_external_writer_cancels_the_widget_gesture() {
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            );
        });
        let bridge = Rc::new(RefCell::new(WorkspaceBridge::default()));
        let (root, cx) = app.add_window_view(|window, cx| {
            let controller = {
                let mut bridge = bridge.borrow_mut();
                tests::acknowledge(&mut bridge, tests::split_snapshot("a", "b", 0.5, 15));
                bridge.controller().expect("the snapshot projects")
            };
            let agent = cx.new(|cx| TiledWorkspace::new(controller, Provider, window, cx));
            Root {
                sidebar: None,
                workspace: agent,
            }
        });
        let workspace = cx.read(|cx| root.read(cx).workspace.clone());
        let split = cx.read(|cx| {
            workspace
                .read(cx)
                .controller()
                .workspace()
                .splits()
                .next()
                .expect("a split")
                .id()
        });
        let gesture = bridge
            .borrow_mut()
            .interactions_mut()
            .begin(GestureKind::Divider, 15)
            .expect("no gesture is active");
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace
                    .apply(
                        silvestris::tiling::model::Operation::SetRatio {
                            split,
                            ratio: Ratio::new(0.7).unwrap(),
                        },
                        window,
                        cx,
                    )
                    .expect("the drag fits");
                let mut bridge = bridge.borrow_mut();
                assert_eq!(
                    bridge.acknowledge(tests::split_snapshot("b", "a", 0.5, 16)),
                    Admission::Applied
                );
                bridge
                    .reconcile(workspace, window, cx)
                    .expect("the external layout projects");
            });
        });
        let local = cx.read(|cx| workspace.read(cx).controller().clone());
        assert_eq!(
            bridge
                .borrow_mut()
                .propose(&local, &BTreeMap::new(), Some(gesture)),
            Err(Refusal::Stale)
        );
        assert_eq!(cx.read(|cx| ratio_of(workspace.read(cx))), 0.5);
        assert_eq!(bridge.borrow().acknowledged().revision, 16);
    }
    fn drop_geometry(
        local: &WorkspaceController,
        width: f32,
        height: f32,
    ) -> silvestris::tiling::model::Geometry {
        use silvestris::tiling::model::{
            solve, Extent, GeometryContext, LayoutMetrics, ViewMinimums,
        };
        solve(
            local.workspace(),
            local.policy(),
            &GeometryContext {
                viewport: Extent::new(width, height),
                metrics: LayoutMetrics {
                    divider: 1.0,
                    hit: 5.0,
                    strip: 0.0,
                    padding: 0.0,
                    scale: 1.0,
                },
                minimums: ViewMinimums::uniform(Extent::new(1.0, 1.0)),
            },
        )
        .expect("the context is valid")
    }

    #[test]
    fn row_drop_cases_map_to_public_operations() {
        use silvestris::tiling::model::{drop_operation, zone_at, DropZone, Edge, Rejection};

        // Empty workspace: a candidate becomes the only placement.
        let mut bridge = WorkspaceBridge::default();
        let mut local = bridge.controller().expect("empty projects");
        let added = bridge.ids_mut().view("c");
        let geometry = drop_geometry(&local, 1000.0, 700.0);
        assert_eq!(
            zone_at(local.workspace(), &geometry, 500.0, 350.0),
            Some(DropZone::Empty)
        );
        let operation = drop_operation(local.workspace(), local.policy(), added, DropZone::Empty)
            .expect("empty accepts");
        let revision = local.workspace().revision();
        local.apply(operation, revision).expect("insert");
        assert_eq!(
            translate(bridge.acknowledged(), &local, &bridge.ids, &BTreeMap::new()),
            Some(Operation::Single {
                session: "c".to_string()
            })
        );

        // A single console: the indicated edge puts the new session first.
        let mut bridge = WorkspaceBridge::default();
        let single = Snapshot {
            revision: 3,
            layout: Layout::Single {
                session: "a".to_string(),
                screens: ScreenLayout::Stacked,
            },
            focused_viewport: Viewport::First,
        };
        tests::acknowledge(&mut bridge, single);
        let mut local = bridge.controller().expect("single projects");
        let added = bridge.ids_mut().view("c");
        let geometry = drop_geometry(&local, 1000.0, 700.0);
        let zone = zone_at(local.workspace(), &geometry, 4.0, 350.0).expect("left edge");
        assert_eq!(
            zone,
            DropZone::Edge(local.workspace().groups().next().unwrap().id(), Edge::Left)
        );
        let operation =
            drop_operation(local.workspace(), local.policy(), added, zone).expect("split");
        let revision = local.workspace().revision();
        local.apply(operation, revision).expect("split applies");
        assert_eq!(
            translate(bridge.acknowledged(), &local, &bridge.ids, &BTreeMap::new()),
            Some(Operation::Tile {
                first: "c".to_string(),
                second: "a".to_string(),
                axis: Some(Axis::Horizontal),
                ratio: Some(0.5),
                screens: Some([ScreenLayout::Auto, ScreenLayout::Auto]),
            })
        );

        // A full split: the centre replaces the member under the pointer and
        // keeps the other placement, axis and ratio.
        let mut bridge = WorkspaceBridge::default();
        let split = tests::split_snapshot("a", "b", 0.3, 8);
        tests::acknowledge(&mut bridge, split);
        let mut local = bridge.controller().expect("split projects");
        let added = bridge.ids_mut().view("c");
        let geometry = drop_geometry(&local, 1000.0, 700.0);
        let zone = zone_at(local.workspace(), &geometry, 750.0, 350.0).expect("right member");
        assert!(matches!(zone, DropZone::Center(_)));
        let operation =
            drop_operation(local.workspace(), local.policy(), added, zone).expect("replace");
        let revision = local.workspace().revision();
        local.apply(operation, revision).expect("replace applies");
        assert_eq!(
            translate(bridge.acknowledged(), &local, &bridge.ids, &BTreeMap::new()),
            Some(Operation::Tile {
                first: "a".to_string(),
                second: "c".to_string(),
                axis: Some(Axis::Horizontal),
                ratio: Some(0.3),
                screens: Some([ScreenLayout::Auto, ScreenLayout::Auto]),
            })
        );

        // An edge on a full split previews a third group, which the two-pane
        // policy refuses; the preview and the release both reject it.
        let mut local = bridge.controller().expect("split projects");
        let added = bridge.ids_mut().view("d");
        let geometry = drop_geometry(&local, 1000.0, 700.0);
        let zone = zone_at(local.workspace(), &geometry, 4.0, 350.0).expect("left edge");
        assert!(matches!(zone, DropZone::Edge(_, Edge::Left)));
        let operation =
            drop_operation(local.workspace(), local.policy(), added, zone).expect("split op");
        let revision = local.workspace().revision();
        assert!(matches!(
            local.apply(operation, revision),
            Err(Rejection::Policy(_))
        ));
        assert_eq!(local.workspace().groups().count(), 2);
    }
}
