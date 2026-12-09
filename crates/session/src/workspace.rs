//! Window workspace: which sessions a windowed LOTUS shows and how (lotus#67).
//!
//! One authoritative presentation state, changed through [`Workspace::apply`] by both the
//! desktop (sidebar, drag and drop) and MCP. It is host/window state only: applying an
//! operation never starts, stops, pauses or reconfigures a worker and never changes the
//! inspector target, controller assignment or audio focus, which are separate state.
//!
//! Sessions are stored by their stable session ID. `Horizontal` is first-left/second-right,
//! `Vertical` first-top/second-bottom; `Auto` lets the window pick from its aspect ratio.
//! Every committed change increments `revision`; an operation that changes nothing commits
//! nothing. With `expected_revision` an operation is refused once the state has moved on, so
//! an agent cannot overwrite a newer arrangement made by a person.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use silvestris_tiling_model::{
    Edge, GroupId, GroupNode, Node, Operation as TilingOperation, Ratio, SplitAxis, SplitId,
    SplitNode, TilingPolicy, ViewInstanceId, Workspace as TilingWorkspace, WorkspaceController,
    WorkspaceId,
};

/// Bounds of the first tile's share of the split axis. Policy, not hardware: below a fifth a
/// 400×240 top screen in a 1280-wide window is under 256 px wide.
pub const RATIO_MIN: f32 = 0.2;
/// Largest first-tile share; above it the second tile is under a fifth.
pub const RATIO_MAX: f32 = 0.8;
/// Even split, used when no ratio was chosen.
pub const RATIO_DEFAULT: f32 = 0.5;

/// The one workspace every host serves (F2): LOTUS has exactly one
/// workspace per host, so there is no second id to allocate.
pub const WORKSPACE_ID: WorkspaceId = WorkspaceId(1);

/// Split direction, or `Auto` to let the window choose from its aspect ratio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    /// Pick the direction from the window's aspect ratio.
    #[default]
    Auto,
    /// First left, second right.
    Horizontal,
    /// First top, second bottom.
    Vertical,
}

/// How one tile arranges a console's top and bottom screens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenLayout {
    /// Pick the arrangement from the tile's shape.
    #[default]
    Auto,
    /// Top screen above the bottom screen.
    Stacked,
    /// Top screen left of the bottom screen.
    SideBySide,
}

/// Which tile of a split receives input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Viewport {
    /// The first tile.
    #[default]
    First,
    /// The second tile; only meaningful in a split.
    Second,
}

/// What the window shows: nothing, one session, or a split.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum Layout {
    /// Nothing shown.
    #[default]
    Empty,
    /// One session filling the window.
    Single {
        /// Session ID shown.
        session: String,
        /// How this tile arranges the console's two screens.
        screens: ScreenLayout,
    },
    /// Two sessions side by side or stacked.
    Split {
        /// Session ID in the first tile.
        first: String,
        /// Session ID in the second tile.
        second: String,
        /// Split direction; `Auto` follows the window aspect ratio.
        axis: Axis,
        /// The first tile's share of the split axis, in `RATIO_MIN..=RATIO_MAX`.
        ratio: f32,
        /// Screen arrangement of each tile, in tile order.
        screens: [ScreenLayout; 2],
    },
}

impl Layout {
    /// Sessions shown, in tile order.
    #[must_use]
    pub fn visible(&self) -> Vec<&str> {
        match self {
            Self::Empty => Vec::new(),
            Self::Single { session, .. } => vec![session],
            Self::Split { first, second, .. } => vec![first, second],
        }
    }

    /// The screen arrangement `session` is shown with, if it is visible.
    #[must_use]
    pub fn screens_of(&self, session: &str) -> Option<ScreenLayout> {
        match self {
            Self::Single {
                session: s,
                screens,
            } if s == session => Some(*screens),
            Self::Split {
                first,
                second,
                screens,
                ..
            } if first == session || second == session => {
                Some(screens[usize::from(second == session)])
            }
            _ => None,
        }
    }

    /// The session in `viewport`; a single view has only the first.
    #[must_use]
    pub fn session_at(&self, viewport: Viewport) -> Option<&str> {
        match (self, viewport) {
            (Self::Single { session, .. }, Viewport::First)
            | (Self::Split { first: session, .. }, Viewport::First)
            | (
                Self::Split {
                    second: session, ..
                },
                Viewport::Second,
            ) => Some(session),
            _ => None,
        }
    }
}

/// Split settings used when a `tile` leaves them out; the desktop persists them.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SplitDefaults {
    /// Direction a new split starts with.
    pub axis: Axis,
    /// First tile's share of the split axis.
    pub ratio: f32,
}

impl Default for SplitDefaults {
    fn default() -> Self {
        Self {
            axis: Axis::Auto,
            ratio: RATIO_DEFAULT,
        }
    }
}

/// One committed workspace state.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Increments with every committed change.
    pub revision: u64,
    /// What is shown.
    pub layout: Layout,
    /// Tile receiving keyboard and touch input; always `First` outside a split.
    pub focused_viewport: Viewport,
}

impl Snapshot {
    /// The session keyboard input goes to: the focused tile's, or the single view's.
    #[must_use]
    pub fn focused_session(&self) -> Option<&str> {
        self.layout.session_at(self.focused_viewport)
    }
}

/// What `lotus_status.workspace` and `lotus_workspace get` report.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Status {
    /// False on a headless host: there is no window and every change is refused.
    pub available: bool,
    /// The committed state this status describes.
    #[serde(flatten)]
    pub snapshot: Snapshot,
    /// Split settings a new split starts from.
    pub defaults: SplitDefaults,
    /// What the window actually drew for this revision (lotus#69); `None` until it lays
    /// the split out, outside a split, or when the report is for an older revision.
    pub resolved: Option<Resolved>,
}

/// The window's resolved split: `Auto` replaced by the chosen axis and screen
/// arrangement, and the guest-pixel scale of each tile.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Resolved {
    /// Workspace revision this layout was computed for.
    pub revision: u64,
    /// `Horizontal` or `Vertical`, never `Auto`.
    pub axis: Axis,
    /// `Stacked` or `SideBySide`, never `Auto`.
    pub screens: [ScreenLayout; 2],
    /// Host pixels per guest pixel, per tile.
    pub scale: [f32; 2],
}

/// One workspace change, applied atomically.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Operation {
    /// Show two distinct sessions side by side; unset fields keep the current split's value,
    /// or the defaults when not split.
    Tile {
        /// Session ID in the first tile.
        first: String,
        /// Session ID in the second tile; must differ from `first`.
        second: String,
        /// Split direction; the current one when unset.
        #[serde(default)]
        axis: Option<Axis>,
        /// First tile's share; the current one when unset.
        #[serde(default)]
        ratio: Option<f32>,
        /// Screen arrangement per tile; the current one when unset.
        #[serde(default)]
        screens: Option<[ScreenLayout; 2]>,
    },
    /// Show one session alone. From a split, the other tile's session returns to the sidebar.
    Single {
        /// Session ID shown alone.
        session: String,
    },
    /// Leave a split showing `keep`, or the first tile when unset.
    Untile {
        /// Session kept in the single view; the first tile when unset.
        #[serde(default)]
        keep: Option<String>,
    },
    /// Exchange the sessions of the two tiles.
    Swap,
    /// Change the split direction.
    SetAxis {
        /// New split direction.
        axis: Axis,
    },
    /// Change the first tile's share of the split axis.
    SetRatio {
        /// New first-tile share.
        ratio: f32,
    },
    /// Change one tile's screen arrangement.
    SetScreenLayout {
        /// Tile whose screens change.
        viewport: Viewport,
        /// New screen arrangement.
        screens: ScreenLayout,
    },
    /// Move input focus to a tile.
    FocusViewport {
        /// Tile that receives input.
        viewport: Viewport,
    },
}

/// Why a workspace operation was refused.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum WorkspaceError {
    /// The caller's expected revision is no longer current.
    #[error("workspace changed: expected revision {expected}, current {current}; read it again")]
    Stale {
        /// Revision the caller saw.
        expected: u64,
        /// Revision now committed.
        current: u64,
    },
    /// The session ID is not live.
    #[error("no session {0}")]
    UnknownSession(String),
    /// A split named the same session twice.
    #[error("a split needs two different sessions, both were {0}")]
    Duplicate(String),
    /// The ratio is outside `RATIO_MIN..=RATIO_MAX`.
    #[error("split ratio {0} outside {RATIO_MIN}..={RATIO_MAX}")]
    Ratio(f32),
    /// The operation needs a split and the window shows one session.
    #[error("the workspace is not split")]
    NotSplit,
    /// The session is not one of the split's tiles.
    #[error("{0} is not shown in the split")]
    NotVisible(String),
    /// The tiling model rejected the placement.
    #[error("the tiling model refused the placement: {0}")]
    Model(String),
}

/// One operation against the candidate workspace, before it is committed.
struct Pending {
    before: Snapshot,
    candidate: Candidate,
    requested_axis: Axis,
    current_axis: Axis,
    current_ratio: f32,
}

impl Pending {
    fn apply(&mut self, operation: &Operation) -> Result<(), WorkspaceError> {
        match operation {
            Operation::Tile {
                first,
                second,
                axis,
                ratio,
                screens,
            } => self.tile(first, second, *axis, *ratio, screens.as_ref())?,
            Operation::Single { session } => self.candidate.place_single(session)?,
            Operation::Untile { keep } => self.untile(keep.as_deref())?,
            Operation::Swap => self.swap()?,
            Operation::SetAxis { axis } => self.set_axis(*axis)?,
            Operation::SetRatio { ratio } => self.set_ratio(*ratio)?,
            Operation::SetScreenLayout { viewport, screens } => {
                self.set_screen_layout(*viewport, *screens)?
            }
            Operation::FocusViewport { viewport } => self.focus_viewport(*viewport)?,
        }
        Ok(())
    }

    fn tile(
        &mut self,
        first: &str,
        second: &str,
        axis: Option<Axis>,
        ratio: Option<f32>,
        screens: Option<&[ScreenLayout; 2]>,
    ) -> Result<(), WorkspaceError> {
        if first == second {
            return Err(WorkspaceError::Duplicate(first.to_string()));
        }
        // Screen metadata is a candidate edit; a later refusal discards it.
        if let Some([first_screens, second_screens]) = screens {
            self.candidate.set_screens(first, *first_screens);
            self.candidate.set_screens(second, *second_screens);
        }
        let ratio = ratio.map(check_ratio).transpose()?;
        let requested = axis.unwrap_or(self.current_axis);
        let ratio = ratio.unwrap_or(self.current_ratio);
        let focused_session = self.before.focused_session().map(str::to_string);
        let focus = if focused_session.as_deref() == Some(first) {
            Viewport::First
        } else if focused_session.as_deref() == Some(second) {
            Viewport::Second
        } else {
            self.before.focused_viewport
        };
        self.candidate.place_pair(
            first,
            second,
            model_axis(requested, &self.candidate.controller),
            ratio,
            focus,
        )?;
        self.requested_axis = requested;
        Ok(())
    }

    fn untile(&mut self, keep: Option<&str>) -> Result<(), WorkspaceError> {
        let Layout::Split { first, second, .. } = &self.before.layout else {
            return Err(WorkspaceError::NotSplit);
        };
        let keep = keep.unwrap_or(first);
        if keep != first && keep != second {
            return Err(WorkspaceError::NotVisible(keep.to_string()));
        }
        self.candidate.place_single(keep)
    }

    fn swap(&mut self) -> Result<(), WorkspaceError> {
        if !matches!(self.before.layout, Layout::Split { .. }) {
            return Err(WorkspaceError::NotSplit);
        }
        let groups = self.candidate.groups();
        let [first, second] = groups.as_slice() else {
            return Err(WorkspaceError::NotSplit);
        };
        self.candidate.apply(TilingOperation::SwapGroups {
            first: *first,
            second: *second,
        })?;
        let split = self
            .candidate
            .split()
            .ok_or_else(|| WorkspaceError::Model("swap left no split".to_string()))?;
        let ratio = self
            .candidate
            .controller
            .workspace()
            .split(split)
            .map(|split| split.ratio().get())
            .ok_or_else(|| WorkspaceError::Model("swap left no ratio".to_string()))?;
        let ratio = Ratio::new(1.0 - ratio)
            .ok_or_else(|| WorkspaceError::Model("inverted ratio is invalid".to_string()))?;
        self.candidate
            .apply(TilingOperation::SetRatio { split, ratio })
    }

    fn set_axis(&mut self, requested: Axis) -> Result<(), WorkspaceError> {
        if !matches!(self.before.layout, Layout::Split { .. }) {
            return Err(WorkspaceError::NotSplit);
        }
        self.requested_axis = requested;
        if requested != Axis::Auto {
            let split = self.candidate.split().ok_or(WorkspaceError::NotSplit)?;
            self.candidate.apply(TilingOperation::Reorient {
                split,
                axis: model_axis(requested, &self.candidate.controller),
            })?;
        }
        Ok(())
    }

    fn set_ratio(&mut self, ratio: f32) -> Result<(), WorkspaceError> {
        let ratio = check_ratio(ratio)?;
        if !matches!(self.before.layout, Layout::Split { .. }) {
            return Err(WorkspaceError::NotSplit);
        }
        let split = self.candidate.split().ok_or(WorkspaceError::NotSplit)?;
        self.candidate.apply(TilingOperation::SetRatio {
            split,
            ratio: Ratio::new(ratio).ok_or(WorkspaceError::Ratio(ratio))?,
        })
    }

    fn set_screen_layout(
        &mut self,
        viewport: Viewport,
        layout: ScreenLayout,
    ) -> Result<(), WorkspaceError> {
        let session = self
            .before
            .layout
            .session_at(viewport)
            .ok_or(WorkspaceError::NotSplit)?;
        self.candidate.set_screens(session, layout);
        Ok(())
    }

    fn focus_viewport(&mut self, viewport: Viewport) -> Result<(), WorkspaceError> {
        if viewport == Viewport::Second && !matches!(self.before.layout, Layout::Split { .. }) {
            return Err(WorkspaceError::NotSplit);
        }
        self.candidate.focus(viewport)
    }
}

/// Authoritative presentation state of one host, backed by the tiling model.
#[derive(Debug, Clone)]
pub struct Workspace {
    revision: u64,
    /// Authoritative placement tree. The public [`Layout`] is a projection of it.
    controller: WorkspaceController,
    /// Stable typed view identity and screen arrangement per live session. The identity
    /// outlives placement and content reloads; content epochs belong to session state.
    sessions: BTreeMap<String, ViewRecord>,
    next_view: u64,
    /// Requested split axis. Kept separately from the model axis so `Auto` survives a
    /// measured `Columns`/`Rows` choice.
    axis: Axis,
    defaults: SplitDefaults,
}

#[derive(Debug, Clone)]
struct ViewRecord {
    view: ViewInstanceId,
    screens: ScreenLayout,
}

impl Default for Workspace {
    fn default() -> Self {
        let controller =
            WorkspaceController::new(TilingWorkspace::new(WORKSPACE_ID), TilingPolicy::two_pane())
                .expect("the two-pane policy is a valid constant");
        Self {
            revision: 0,
            controller,
            sessions: BTreeMap::new(),
            next_view: 0,
            axis: Axis::Auto,
            defaults: SplitDefaults::default(),
        }
    }
}

fn check_ratio(ratio: f32) -> Result<f32, WorkspaceError> {
    if (RATIO_MIN..=RATIO_MAX).contains(&ratio) {
        Ok(ratio)
    } else {
        Err(WorkspaceError::Ratio(ratio))
    }
}

/// The concrete arrangement requested by a public axis. `Auto` keeps the model's current
/// orientation when split and starts in columns, the wider default, otherwise.
fn model_axis(requested: Axis, controller: &WorkspaceController) -> SplitAxis {
    match requested {
        Axis::Horizontal => SplitAxis::Columns,
        Axis::Vertical => SplitAxis::Rows,
        Axis::Auto => controller
            .workspace()
            .splits()
            .next()
            .map_or(SplitAxis::Columns, SplitNode::axis),
    }
}

/// One transaction's private copy. Every model change and screen edit lands here first;
/// only a projection that differs from the committed snapshot is published.
struct Candidate {
    controller: WorkspaceController,
    sessions: BTreeMap<String, ViewRecord>,
    next_view: u64,
}

impl Candidate {
    fn view(&mut self, session: &str) -> ViewInstanceId {
        if let Some(record) = self.sessions.get(session) {
            return record.view;
        }
        let view = ViewInstanceId(self.next_view);
        self.next_view += 1;
        self.sessions.insert(
            session.to_string(),
            ViewRecord {
                view,
                screens: ScreenLayout::Auto,
            },
        );
        view
    }

    fn set_screens(&mut self, session: &str, screens: ScreenLayout) {
        self.view(session);
        if let Some(record) = self.sessions.get_mut(session) {
            record.screens = screens;
        }
    }

    fn apply(&mut self, operation: TilingOperation) -> Result<(), WorkspaceError> {
        let expected = self.controller.workspace().revision();
        self.controller
            .apply(operation, expected)
            .map(|_| ())
            .map_err(|rejection| WorkspaceError::Model(rejection.to_string()))
    }

    fn placed_views(&self) -> Vec<ViewInstanceId> {
        self.controller.workspace().views().collect()
    }

    fn groups(&self) -> Vec<GroupId> {
        self.controller
            .workspace()
            .groups()
            .map(GroupNode::id)
            .collect()
    }

    fn split(&self) -> Option<SplitId> {
        self.controller
            .workspace()
            .splits()
            .next()
            .map(SplitNode::id)
    }

    fn focus(&mut self, viewport: Viewport) -> Result<(), WorkspaceError> {
        let groups = self.groups();
        let index = usize::from(viewport == Viewport::Second);
        if let Some(group) = groups.get(index) {
            self.apply(TilingOperation::Focus { group: *group })?;
        }
        Ok(())
    }

    fn remove_all(&mut self) -> Result<(), WorkspaceError> {
        for view in self.placed_views() {
            self.apply(TilingOperation::Remove { view })?;
        }
        Ok(())
    }

    fn place_pair(
        &mut self,
        first: &str,
        second: &str,
        axis: SplitAxis,
        ratio: f32,
        focus: Viewport,
    ) -> Result<(), WorkspaceError> {
        let ratio = Ratio::new(ratio).ok_or(WorkspaceError::Ratio(ratio))?;
        let first_view = self.view(first);
        let second_view = self.view(second);
        self.remove_all()?;
        self.apply(TilingOperation::Insert {
            view: first_view,
            group: None,
            index: None,
        })?;
        let group =
            self.groups().first().copied().ok_or_else(|| {
                WorkspaceError::Model("inserting a view left no group".to_string())
            })?;
        let edge = match axis {
            SplitAxis::Columns => Edge::Right,
            SplitAxis::Rows => Edge::Bottom,
        };
        self.apply(TilingOperation::Split {
            group,
            edge,
            view: second_view,
        })?;
        let split = self
            .split()
            .ok_or_else(|| WorkspaceError::Model("splitting left no split".to_string()))?;
        self.apply(TilingOperation::SetRatio { split, ratio })?;
        self.focus(focus)
    }

    fn place_single(&mut self, session: &str) -> Result<(), WorkspaceError> {
        let keep = self.view(session);
        for view in self.placed_views() {
            if view != keep {
                self.apply(TilingOperation::Remove { view })?;
            }
        }
        if !self.controller.workspace().contains(keep) {
            self.apply(TilingOperation::Insert {
                view: keep,
                group: None,
                index: None,
            })?;
        }
        self.focus(Viewport::First)
    }

    fn projection(&self, axis: Axis) -> (Layout, Viewport) {
        project(&self.controller, &self.sessions, axis)
    }
}

fn project(
    controller: &WorkspaceController,
    sessions: &BTreeMap<String, ViewRecord>,
    axis: Axis,
) -> (Layout, Viewport) {
    let workspace = controller.workspace();
    let Some(root) = workspace.root() else {
        return (Layout::Empty, Viewport::First);
    };
    let groups: Vec<&GroupNode> = workspace.groups().collect();
    let shown = |group: &GroupNode| {
        sessions
            .iter()
            .find(|(_, record)| record.view == group.selected())
            .map(|(session, record)| (session.clone(), record.screens))
    };
    match root {
        Node::Group(_) => {
            let Some((session, screens)) = groups.first().and_then(|group| shown(group)) else {
                return (Layout::Empty, Viewport::First);
            };
            (Layout::Single { session, screens }, Viewport::First)
        }
        Node::Split(split) => {
            let Some((first, first_screens)) = groups.first().and_then(|group| shown(group)) else {
                return (Layout::Empty, Viewport::First);
            };
            let Some((second, second_screens)) = groups.get(1).and_then(|group| shown(group))
            else {
                return (Layout::Empty, Viewport::First);
            };
            let focused = if workspace.focused_group() == Some(groups[1].id()) {
                Viewport::Second
            } else {
                Viewport::First
            };
            (
                Layout::Split {
                    first,
                    second,
                    axis,
                    ratio: split.ratio().get(),
                    screens: [first_screens, second_screens],
                },
                focused,
            )
        }
    }
}

impl Workspace {
    /// The committed state, projected from the tiling model.
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        let (layout, focused_viewport) = project(&self.controller, &self.sessions, self.axis);
        Snapshot {
            revision: self.revision,
            layout,
            focused_viewport,
        }
    }

    /// Split defaults used when an operation leaves them out.
    #[must_use]
    pub fn defaults(&self) -> SplitDefaults {
        self.defaults
    }

    /// Replaces the split defaults; out-of-range ratios fall back to the default.
    pub fn set_defaults(&mut self, defaults: SplitDefaults) {
        self.defaults = SplitDefaults {
            axis: defaults.axis,
            ratio: check_ratio(defaults.ratio).unwrap_or(RATIO_DEFAULT),
        };
    }

    /// Validates `operation` against the current state and `live` (whether a session ID
    /// exists), then commits it whole or not at all.
    pub fn apply(
        &mut self,
        operation: &Operation,
        expected_revision: Option<u64>,
        live: impl Fn(&str) -> bool,
    ) -> Result<Snapshot, WorkspaceError> {
        if let Some(expected) = expected_revision.filter(|e| *e != self.revision) {
            return Err(WorkspaceError::Stale {
                expected,
                current: self.revision,
            });
        }
        let known = |id: &str| {
            if live(id) {
                Ok(())
            } else {
                Err(WorkspaceError::UnknownSession(id.to_string()))
            }
        };
        match operation {
            Operation::Tile { first, second, .. } => {
                known(first)?;
                known(second)?;
            }
            Operation::Single { session } => known(session)?,
            _ => {}
        }
        let before = self.snapshot();
        let mut pending = Pending {
            before: before.clone(),
            candidate: Candidate {
                controller: self.controller.clone(),
                sessions: self.sessions.clone(),
                next_view: self.next_view,
            },
            requested_axis: self.axis,
            current_axis: match &before.layout {
                Layout::Split { axis, .. } => *axis,
                _ => self.defaults.axis,
            },
            current_ratio: match &before.layout {
                Layout::Split { ratio, .. } => *ratio,
                _ => self.defaults.ratio,
            },
        };
        pending.apply(operation)?;
        Ok(self.commit(before, pending))
    }

    /// Install the candidate projection if it changed anything.
    fn commit(&mut self, before: Snapshot, pending: Pending) -> Snapshot {
        let (layout, focused_viewport) = pending.candidate.projection(pending.requested_axis);
        if layout == before.layout && focused_viewport == before.focused_viewport {
            return before;
        }
        self.controller = pending.candidate.controller;
        self.sessions = pending.candidate.sessions;
        self.next_view = pending.candidate.next_view;
        self.axis = pending.requested_axis;
        self.revision += 1;
        self.snapshot()
    }

    /// Fallback when a session is gone (stopped or removed; a crashed session stays
    /// registered and keeps its tile). A split collapses to the remaining tile without
    /// touching that session's worker; a single view becomes empty. Commits only on change.
    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.snapshot();
        if !before.layout.visible().contains(&id) {
            self.sessions.remove(id);
            return false;
        }
        let Some(view) = self.sessions.get(id).map(|record| record.view) else {
            return false;
        };
        let mut candidate = Candidate {
            controller: self.controller.clone(),
            sessions: self.sessions.clone(),
            next_view: self.next_view,
        };
        if candidate
            .apply(TilingOperation::Remove { view })
            .and_then(|()| candidate.focus(Viewport::First))
            .is_err()
        {
            return false;
        }
        let (layout, focused_viewport) = candidate.projection(self.axis);
        if layout == before.layout && focused_viewport == before.focused_viewport {
            return false;
        }
        self.controller = candidate.controller;
        self.sessions = candidate.sessions;
        self.next_view = candidate.next_view;
        self.revision += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live(id: &str) -> bool {
        ["a", "b", "c"].contains(&id)
    }

    fn tile(first: &str, second: &str) -> Operation {
        Operation::Tile {
            first: first.into(),
            second: second.into(),
            axis: None,
            ratio: None,
            screens: None,
        }
    }

    #[test]
    fn tile_carries_focus_and_screens_by_session() {
        let mut w = Workspace::default();
        w.apply(&tile("a", "b"), None, live).unwrap();
        w.apply(
            &Operation::SetScreenLayout {
                viewport: Viewport::First,
                screens: ScreenLayout::Stacked,
            },
            None,
            live,
        )
        .unwrap();
        w.apply(
            &Operation::SetScreenLayout {
                viewport: Viewport::Second,
                screens: ScreenLayout::SideBySide,
            },
            None,
            live,
        )
        .unwrap();
        w.apply(
            &Operation::FocusViewport {
                viewport: Viewport::First,
            },
            None,
            live,
        )
        .unwrap();
        // Reorder: A keeps focus and stacked screens in the second tile.
        let s = w.apply(&tile("b", "a"), None, live).unwrap();
        assert_eq!(s.layout.session_at(s.focused_viewport), Some("a"));
        assert_eq!(s.layout.screens_of("a"), Some(ScreenLayout::Stacked));
        assert_eq!(s.layout.screens_of("b"), Some(ScreenLayout::SideBySide));
        // Replacing the unfocused B: A keeps everything, C starts auto.
        let s = w.apply(&tile("c", "a"), None, live).unwrap();
        assert_eq!(s.layout.session_at(s.focused_viewport), Some("a"));
        assert_eq!(s.layout.screens_of("a"), Some(ScreenLayout::Stacked));
        assert_eq!(s.layout.screens_of("c"), Some(ScreenLayout::Auto));
        // Replacing the focused A: focus stays on its slot, which B now fills.
        let s = w.apply(&tile("c", "b"), None, live).unwrap();
        assert_eq!(s.focused_viewport, Viewport::Second);
        assert_eq!(s.layout.session_at(s.focused_viewport), Some("b"));
        // An explicit `screens` still wins.
        let s = w
            .apply(
                &Operation::Tile {
                    first: "b".into(),
                    second: "c".into(),
                    axis: None,
                    ratio: None,
                    screens: Some([ScreenLayout::Auto, ScreenLayout::Stacked]),
                },
                None,
                live,
            )
            .unwrap();
        assert_eq!(s.layout.screens_of("c"), Some(ScreenLayout::Stacked));
        // From a single view, the shown session keeps focus and screens wherever it lands.
        w.apply(
            &Operation::Single {
                session: "a".into(),
            },
            None,
            live,
        )
        .unwrap();
        let s = w.apply(&tile("b", "a"), None, live).unwrap();
        assert_eq!(s.layout.session_at(s.focused_viewport), Some("a"));
    }

    #[test]
    fn transitions_commit_and_count_revisions() {
        let mut w = Workspace::default();
        let s = w
            .apply(
                &Operation::Single {
                    session: "a".into(),
                },
                None,
                live,
            )
            .unwrap();
        assert_eq!(s.revision, 1);
        let s = w.apply(&tile("a", "b"), Some(1), live).unwrap();
        assert_eq!(s.revision, 2);
        assert_eq!(s.layout.visible(), ["a", "b"]);
        // Idempotent: the same tile again commits nothing.
        assert_eq!(w.apply(&tile("a", "b"), None, live).unwrap().revision, 2);
        let s = w
            .apply(&Operation::SetRatio { ratio: 0.3 }, None, live)
            .unwrap();
        let s2 = w.apply(&Operation::Swap, Some(s.revision), live).unwrap();
        let Layout::Split { first, ratio, .. } = &s2.layout else {
            panic!()
        };
        assert_eq!(first, "b");
        assert!((ratio - 0.7).abs() < 1e-6);
        assert_eq!(s2.focused_viewport, Viewport::Second);
        let s3 = w
            .apply(
                &Operation::Untile {
                    keep: Some("a".into()),
                },
                None,
                live,
            )
            .unwrap();
        assert_eq!(s3.layout.visible(), ["a"]);
        assert_eq!(s3.focused_viewport, Viewport::First);
    }

    #[test]
    fn invalid_requests_change_nothing() {
        let mut w = Workspace::default();
        w.apply(&tile("a", "b"), None, live).unwrap();
        let before = w.snapshot();
        for (op, expected) in [
            (tile("a", "a"), WorkspaceError::Duplicate("a".into())),
            (tile("a", "z"), WorkspaceError::UnknownSession("z".into())),
            (
                Operation::Tile {
                    first: "a".into(),
                    second: "c".into(),
                    axis: None,
                    ratio: Some(0.95),
                    screens: None,
                },
                WorkspaceError::Ratio(0.95),
            ),
            (
                Operation::SetRatio { ratio: 0.1 },
                WorkspaceError::Ratio(0.1),
            ),
            (
                Operation::Untile {
                    keep: Some("c".into()),
                },
                WorkspaceError::NotVisible("c".into()),
            ),
        ] {
            assert_eq!(w.apply(&op, None, live), Err(expected));
            assert_eq!(w.snapshot(), before);
        }
        w.apply(
            &Operation::Single {
                session: "c".into(),
            },
            None,
            live,
        )
        .unwrap();
        assert_eq!(
            w.apply(&Operation::Swap, None, live),
            Err(WorkspaceError::NotSplit)
        );
        assert_eq!(
            w.apply(
                &Operation::FocusViewport {
                    viewport: Viewport::Second
                },
                None,
                live
            ),
            Err(WorkspaceError::NotSplit)
        );
    }

    #[test]
    fn stale_revision_is_refused() {
        let mut w = Workspace::default();
        let agent_read = w.apply(&tile("a", "b"), None, live).unwrap().revision;
        // A person drags in between.
        w.apply(&Operation::Swap, None, live).unwrap();
        let after_drag = w.snapshot();
        assert_eq!(
            w.apply(&tile("a", "b"), Some(agent_read), live),
            Err(WorkspaceError::Stale {
                expected: agent_read,
                current: agent_read + 1
            })
        );
        assert_eq!(w.snapshot(), after_drag);
    }

    #[test]
    fn removal_collapses_to_the_remaining_tile() {
        let mut w = Workspace::default();
        w.apply(
            &Operation::Tile {
                first: "a".into(),
                second: "b".into(),
                axis: Some(Axis::Vertical),
                ratio: None,
                screens: Some([ScreenLayout::Stacked, ScreenLayout::SideBySide]),
            },
            None,
            live,
        )
        .unwrap();
        w.apply(
            &Operation::FocusViewport {
                viewport: Viewport::Second,
            },
            None,
            live,
        )
        .unwrap();
        let revision = w.snapshot().revision;
        assert!(!w.remove("c"));
        assert_eq!(w.snapshot().revision, revision);
        assert!(w.remove("a"));
        let s = w.snapshot();
        assert_eq!(
            s.layout,
            Layout::Single {
                session: "b".into(),
                screens: ScreenLayout::SideBySide
            }
        );
        assert_eq!(s.focused_viewport, Viewport::First);
        assert!(w.remove("b"));
        assert_eq!(w.snapshot().layout, Layout::Empty);
    }

    #[test]
    fn tile_uses_defaults_then_keeps_current_split_settings() {
        let mut w = Workspace::default();
        w.set_defaults(SplitDefaults {
            axis: Axis::Vertical,
            ratio: 0.4,
        });
        w.apply(&tile("a", "b"), None, live).unwrap();
        w.apply(
            &Operation::SetAxis {
                axis: Axis::Horizontal,
            },
            None,
            live,
        )
        .unwrap();
        let s = w.apply(&tile("c", "a"), None, live).unwrap();
        let Layout::Split { axis, ratio, .. } = s.layout else {
            panic!()
        };
        assert_eq!((axis, ratio), (Axis::Horizontal, 0.4));
        w.set_defaults(SplitDefaults {
            axis: Axis::Auto,
            ratio: 3.0,
        });
        assert_eq!(w.defaults().ratio, RATIO_DEFAULT);
    }

    #[test]
    fn refused_tile_discards_candidate_screen_edits() {
        let mut w = Workspace::default();
        w.apply(&tile("a", "b"), None, live).unwrap();
        let before = w.snapshot();
        let err = w
            .apply(
                &Operation::Tile {
                    first: "a".into(),
                    second: "c".into(),
                    axis: None,
                    ratio: Some(0.95),
                    screens: Some([ScreenLayout::Stacked, ScreenLayout::SideBySide]),
                },
                None,
                live,
            )
            .unwrap_err();
        assert_eq!(err, WorkspaceError::Ratio(0.95));
        assert_eq!(w.snapshot(), before);
    }

    #[test]
    fn screens_follow_sessions_through_single_swap_and_retile() {
        let mut w = Workspace::default();
        w.apply(&tile("a", "b"), None, live).unwrap();
        for (viewport, screens) in [
            (Viewport::First, ScreenLayout::Stacked),
            (Viewport::Second, ScreenLayout::SideBySide),
        ] {
            w.apply(
                &Operation::SetScreenLayout { viewport, screens },
                None,
                live,
            )
            .unwrap();
        }
        let s = w.apply(&Operation::Swap, None, live).unwrap();
        assert_eq!(s.layout.screens_of("a"), Some(ScreenLayout::Stacked));
        assert_eq!(s.layout.screens_of("b"), Some(ScreenLayout::SideBySide));
        w.apply(
            &Operation::Single {
                session: "a".into(),
            },
            None,
            live,
        )
        .unwrap();
        let s = w.apply(&tile("a", "b"), None, live).unwrap();
        assert_eq!(s.layout.screens_of("a"), Some(ScreenLayout::Stacked));
        assert_eq!(s.layout.screens_of("b"), Some(ScreenLayout::SideBySide));
    }

    #[test]
    fn auto_axis_is_requested_state_not_the_model_orientation() {
        let mut w = Workspace::default();
        let s = w.apply(&tile("a", "b"), None, live).unwrap();
        assert_eq!(s.layout.session_at(Viewport::First), Some("a"));
        let Layout::Split { axis, .. } = s.layout else {
            panic!()
        };
        assert_eq!(axis, Axis::Auto);
        let s = w
            .apply(
                &Operation::SetAxis {
                    axis: Axis::Horizontal,
                },
                None,
                live,
            )
            .unwrap();
        let Layout::Split { axis, .. } = s.layout else {
            panic!()
        };
        assert_eq!(axis, Axis::Horizontal);
        let s = w
            .apply(&Operation::SetAxis { axis: Axis::Auto }, None, live)
            .unwrap();
        let Layout::Split { axis, .. } = s.layout else {
            panic!()
        };
        assert_eq!(axis, Axis::Auto);
        let revision = s.revision;
        assert_eq!(
            w.apply(&Operation::SetAxis { axis: Axis::Auto }, None, live)
                .unwrap()
                .revision,
            revision
        );
    }

    #[test]
    fn public_projection_keeps_its_serialized_shape() {
        let mut w = Workspace::default();
        w.apply(&tile("a", "b"), None, live).unwrap();
        w.apply(&Operation::SetRatio { ratio: 0.3 }, None, live)
            .unwrap();
        w.apply(
            &Operation::SetScreenLayout {
                viewport: Viewport::First,
                screens: ScreenLayout::Stacked,
            },
            None,
            live,
        )
        .unwrap();
        w.apply(
            &Operation::SetScreenLayout {
                viewport: Viewport::Second,
                screens: ScreenLayout::SideBySide,
            },
            None,
            live,
        )
        .unwrap();
        let s = w
            .apply(
                &Operation::FocusViewport {
                    viewport: Viewport::Second,
                },
                None,
                live,
            )
            .unwrap();
        assert_eq!(
            serde_json::to_string(&s).unwrap(),
            r#"{"revision":5,"layout":{"mode":"split","first":"a","second":"b","axis":"auto","ratio":0.3,"screens":["stacked","side_by_side"]},"focused_viewport":"second"}"#
        );
        let operation: Operation =
            serde_json::from_str(r#"{"op":"tile","first":"a","second":"b"}"#).unwrap();
        assert_eq!(operation, tile("a", "b"));
        assert_eq!(
            serde_json::to_string(&operation).unwrap(),
            r#"{"op":"tile","first":"a","second":"b","axis":null,"ratio":null,"screens":null}"#
        );
    }

    #[test]
    fn screens_of_only_answers_for_the_shown_session() {
        let single = Layout::Single {
            session: "a".into(),
            screens: ScreenLayout::Stacked,
        };
        assert_eq!(
            single.screens_of("a"),
            Some(ScreenLayout::Stacked),
            "the shown single session reports its arrangement"
        );
        assert_eq!(
            single.screens_of("b"),
            None,
            "a session that is not shown has no arrangement"
        );
        let split = Layout::Split {
            first: "a".into(),
            second: "b".into(),
            axis: Axis::Auto,
            ratio: 0.5,
            screens: [ScreenLayout::Stacked, ScreenLayout::SideBySide],
        };
        assert_eq!(split.screens_of("a"), Some(ScreenLayout::Stacked));
        assert_eq!(split.screens_of("b"), Some(ScreenLayout::SideBySide));
        assert_eq!(
            split.screens_of("c"),
            None,
            "a session outside the split has no arrangement"
        );
        assert_eq!(
            Layout::Empty.screens_of("a"),
            None,
            "an empty layout shows nothing"
        );
    }

    #[test]
    fn defaults_round_trip_what_was_set() {
        let mut w = Workspace::default();
        assert_eq!(w.defaults(), SplitDefaults::default());
        w.set_defaults(SplitDefaults {
            axis: Axis::Vertical,
            ratio: 0.4,
        });
        assert_eq!(
            w.defaults(),
            SplitDefaults {
                axis: Axis::Vertical,
                ratio: 0.4
            },
            "defaults() returns the configured values, not the built-in ones"
        );
    }

    #[test]
    fn tile_without_ratio_keeps_the_current_ratio_not_the_default() {
        let mut w = Workspace::default();
        w.apply(&tile("a", "b"), None, live).unwrap();
        w.apply(&Operation::SetRatio { ratio: 0.3 }, None, live)
            .unwrap();
        let s = w.apply(&tile("c", "a"), None, live).unwrap();
        let Layout::Split { ratio, .. } = s.layout else {
            panic!("expected a split layout")
        };
        assert!(
            (ratio - 0.3).abs() < 1e-6,
            "an omitted ratio keeps the shown ratio, got {ratio}"
        );
    }
}
