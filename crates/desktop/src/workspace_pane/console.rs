//! One console shown by the tiled workspace.
//!
//! A `ConsoleView` owns the presentation resources of a single session: its
//! preview images, screen arrangement, guest zoom, touch rectangle and the
//! labels derived from its telemetry. The workspace asks the provider for one
//! entity per placed session and never creates a console for an unplaced row.
//! The entity only draws, reports gestures and records what it painted; layout
//! and the public workspace stay with `WorkspacePane` and the bridge.
//!
//! The provider must not borrow `WorkspacePane`: `content` and `empty` run while
//! the window is already being updated for rendering. All state they need is
//! staged in [`ConsoleViews`] before the frame.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{AnyElement, App, AppContext, SharedString, Window};
use silvestris::tiling::model::{Extent, ViewInstanceId};
use silvestris::tiling::{TileDrag, ViewContent, ViewPresentation, ViewProvider};

use super::console_view::ConsoleView;
use crate::ui_metrics::{PreviewIdentity, RenderedBounds};

use lotus_session::workspace::{self, Axis};

use crate::lotus_window::Metrics;

/// A stable console-to-session mapping for drag candidates and provider lookups.
#[derive(Default)]
pub(crate) struct ConsoleViews {
    views: BTreeMap<ViewInstanceId, gpui::Entity<ConsoleView>>,
    /// Presentation input for a view the provider has not created yet.
    staged: BTreeMap<ViewInstanceId, ConsoleData>,
    /// The last paint of each view, read by the window's poll.
    pub(super) observations: BTreeMap<ViewInstanceId, PaintObservation>,
    /// Lotus's empty-workspace element, built before the tiled widget renders.
    empty: Option<AnyElement>,
    /// Views reported visible by the workspace, so a hidden console is not
    /// mistaken for one that has not painted yet.
    visible: BTreeMap<ViewInstanceId, bool>,
}

impl ConsoleViews {
    pub(crate) fn insert(&mut self, view: ViewInstanceId, entity: gpui::Entity<ConsoleView>) {
        self.views.insert(view, entity);
    }

    pub(crate) fn get(&self, view: ViewInstanceId) -> Option<gpui::Entity<ConsoleView>> {
        self.views.get(&view).cloned()
    }

    pub(crate) fn retain(&mut self, mut keep: impl FnMut(ViewInstanceId) -> bool) {
        self.views.retain(|view, _| keep(*view));
        self.staged.retain(|view, _| keep(*view));
        self.observations.retain(|view, _| keep(*view));
        self.visible.retain(|view, _| keep(*view));
    }

    pub(crate) fn stage(&mut self, view: ViewInstanceId, data: ConsoleData) {
        self.staged.insert(view, data);
    }

    fn take_staged(&mut self, view: ViewInstanceId) -> Option<ConsoleData> {
        self.staged.get(&view).cloned()
    }

    /// Mark a view as actually visible or hidden after a workspace layout.
    pub(crate) fn set_visible(&mut self, view: ViewInstanceId, visible: bool) {
        self.visible.insert(view, visible);
        if !visible {
            // A hidden console keeps its images but draws nothing; the last
            // observation must not stand for the current frame.
            self.observations.remove(&view);
        }
    }

    pub(crate) fn observations(&self) -> impl Iterator<Item = &PaintObservation> {
        self.observations.values()
    }

    /// Forget a stale paint, for example after replacement content advanced the
    /// epoch. The next frame records a fresh observation.
    pub(crate) fn clear_observation(&mut self, view: ViewInstanceId) {
        self.observations.remove(&view);
    }

    pub(crate) fn stash_empty(&mut self, empty: AnyElement) {
        self.empty = Some(empty);
    }

    fn take_empty(&mut self) -> Option<AnyElement> {
        self.empty.take()
    }

    pub(super) fn record(&mut self, view: ViewInstanceId, observation: PaintObservation) {
        self.observations.insert(view, observation);
    }
}

/// Boolean presentation facts for one console, packed into one word.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ConsoleFlags(u8);

impl ConsoleFlags {
    /// This console is the focused tile.
    pub(crate) const FOCUSED: Self = Self(1 << 0);
    /// This console is the first viewport of a split.
    pub(crate) const FIRST_VIEWPORT: Self = Self(1 << 1);
    /// This console is one tile of a split.
    pub(crate) const IN_SPLIT: Self = Self(1 << 2);
    /// The floating inspector is open for this console.
    pub(crate) const INSPECTING: Self = Self(1 << 3);

    pub(crate) fn contains(self, flag: Self) -> bool {
        self.0 & flag.0 != 0
    }

    pub(crate) fn insert(&mut self, flag: Self) {
        self.0 |= flag.0;
    }
}

/// What a console draws, copied from the acknowledged session at the start of
/// a frame. Presentation resources stay in the entity, so a grouped or hidden
/// console keeps its last frame without asking the worker again.
#[derive(Clone, Default)]
pub(crate) struct ConsoleData {
    pub(crate) session: String,
    pub(crate) title: SharedString,
    pub(crate) images: Vec<Arc<gpui::RenderImage>>,
    /// The arrangement requested by the committed workspace; `Auto` is resolved
    /// by the console from its measured body.
    pub(crate) screens: workspace::ScreenLayout,
    pub(crate) zoom: ConsoleZoom,
    pub(crate) state: ConsoleState,
    pub(crate) flags: ConsoleFlags,
    /// The split's committed axis; `Auto` means the presented axis is measured.
    pub(crate) split_axis: Axis,
    /// Committed public revision this presentation belongs to.
    pub(crate) layout_revision: u64,
    pub(crate) epoch: u64,
    pub(crate) preview: Option<PreviewIdentity>,
    /// The framework drag payload for this console's header.
    pub(crate) drag: Option<TileDrag>,
    /// A console with no drawable guest gets Lotus's explanatory state instead
    /// of two empty screen frames.
    pub(crate) empty: ConsoleEmpty,
    /// The axis the workspace actually presents; `Auto` carries the measured choice.
    pub(crate) measured_axis: Axis,
    /// This session's own gauge values, copied from its committed telemetry.
    pub(crate) gauges: Vec<crate::gauges::Gauge>,
}

impl ConsoleData {
    /// The smallest body the console is usable at, in logical units. Screen
    /// content is authored at baseline size; the header, gauges, gaps and the
    /// title follow the independently enlarged UI and text metrics, so a large
    /// font asks the solver for a wider pane instead of clipping its header.
    fn minimum(&self, metrics: Metrics) -> Extent {
        // The smallest pane in which the header, one fully visible guest screen
        // and the gauge edge fit. Fit scales the screens from here down; this is
        // not a promise that both screens fit at 1:1.
        let (width, height) = (48.0, 48.0);
        let title = (self.title.chars().count().min(24) as f32) * metrics.text_small * 0.6;
        let controls = 3.0 * metrics.tile_header + 2.0 * metrics.gap;
        Extent::new(
            (width + metrics.screen_gap * 2.0 + metrics.gauge_column + metrics.gauge_gap)
                .max(title + controls),
            height
                + metrics.screen_gap * 2.0
                + metrics.tile_header
                + metrics.gauge_row
                + metrics.gauge_gap,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ConsoleZoom {
    #[default]
    Fit,
    Native,
    Double,
}

/// What a console shows when it has no guest screens to draw.
#[derive(Clone, Default)]
pub(crate) enum ConsoleEmpty {
    #[default]
    None,
    NoContent,
    Crashed {
        message: String,
        known: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ConsoleState {
    #[default]
    Running,
    Paused,
    Crashed,
    Ended,
}

/// What one console painted, recorded at its element boundary.
#[derive(Clone)]
pub(crate) struct PaintObservation {
    pub(crate) session: String,
    pub(crate) epoch: u64,
    pub(crate) preview: Option<PreviewIdentity>,
    pub(crate) layout_revision: u64,
    pub(crate) requested_screens: workspace::ScreenLayout,
    pub(crate) painted_screens: workspace::ScreenLayout,
    pub(crate) scale: f32,
    pub(crate) bounds: RenderedBounds,
    pub(crate) painted: [bool; 2],
    pub(crate) paints: u64,
}

/// Mouse-down on a tile focuses it and releases the previous console's
/// held guest keys (D4): a held key never follows the user across tiles.
pub(crate) struct ConsoleProvider {
    parent: gpui::WeakEntity<super::workspace_pane::WorkspacePane>,
    views: Rc<RefCell<ConsoleViews>>,
}

impl ConsoleProvider {
    pub(crate) fn new(
        parent: gpui::WeakEntity<super::workspace_pane::WorkspacePane>,
        views: Rc<RefCell<ConsoleViews>>,
    ) -> Self {
        Self { parent, views }
    }
}

impl ViewProvider for ConsoleProvider {
    fn content(&mut self, id: ViewInstanceId, _window: &mut Window, cx: &mut App) -> ViewContent {
        if let Some(existing) = self.views.borrow().get(id) {
            let focus = existing.read(cx).focus.clone();
            return ViewContent {
                view: existing.into(),
                focus,
            };
        }
        let data = self
            .views
            .borrow_mut()
            .take_staged(id)
            .unwrap_or_else(|| ConsoleData {
                title: "Session".into(),
                state: ConsoleState::Ended,
                ..ConsoleData::default()
            });
        let created = cx.new(|cx| {
            ConsoleView::new(
                id,
                data,
                self.parent.clone(),
                Rc::downgrade(&self.views),
                cx,
            )
        });
        self.views.borrow_mut().insert(id, created.clone());
        ViewContent {
            view: created.clone().into(),
            focus: created.read(cx).focus.clone(),
        }
    }

    fn presentation(&self, id: ViewInstanceId, cx: &App) -> ViewPresentation {
        let Some(console) = self.views.borrow().get(id) else {
            return ViewPresentation::new("Session");
        };
        let console = console.read(cx);
        let busy = matches!(console.data.state, ConsoleState::Running);
        let minimum = console.data.minimum(Metrics::resolve(cx));
        ViewPresentation::new(console.data.title.clone())
            .busy(busy)
            .minimum(minimum.width, minimum.height)
    }

    fn empty(&mut self, _window: &mut Window, _cx: &mut App) -> Option<AnyElement> {
        self.views.borrow_mut().take_empty()
    }
}
