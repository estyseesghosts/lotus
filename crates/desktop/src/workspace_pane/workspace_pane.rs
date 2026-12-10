//! The workspace pane: the mounted tiled workspace, its consoles, guest
//! input and gesture state. The root pushes a `WorkspaceInput` per poll
//! and mounts the tiled widget this pane creates and reconciles.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
#[cfg(test)]
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{App, AppContext, Context, Entity, EventEmitter, Subscription, Window};
use lotus_session::supervisor::SessionSummary;
use lotus_session::workspace::{self, Axis, Layout, Operation, Snapshot, Viewport};

use super::console::ConsoleViews;
use super::console_policy::SplitPlan;
use super::guest_input::GuestInput;
use super::workspace_intent::WorkspaceIntent;
use crate::desktop_controller::{Command, ControllerHandle, Preview, WorkspaceRejection};
use crate::input_routing::Controllers;
use crate::inspection::SessionTarget;
use crate::lotus_window::Metrics;
use crate::ui_metrics::PreviewIdentity;
use crate::workspace_bridge::WorkspaceBridge;

/// What the root pushes into the pane each poll.
#[derive(Default)]
pub(crate) struct WorkspaceInput {
    pub(crate) controller: Option<ControllerHandle>,
    pub(crate) sessions: Arc<[SessionSummary]>,
    pub(crate) controllers: Controllers,
    pub(crate) selected: String,
    pub(crate) inspected: String,
    pub(crate) inspecting_tile: Option<String>,
    pub(crate) inspector_open: bool,
}

/// The outcome of applying one published workspace snapshot.
#[derive(Default)]
pub(crate) struct SnapshotOutcome {
    pub(crate) error: Option<String>,
}

/// The tiled workspace pane: bridge authority, mounted widget, consoles,
/// tiles and guest input for one window.
pub(crate) struct WorkspacePane {
    /// Public-revision authority for the tiled workspace and its gestures.
    pub(super) bridge: WorkspaceBridge,
    /// The mounted framework widget and its drag-cancellation flag.
    pub(super) mounted: MountedWorkspace,
    /// Console entities, tiles and measured visibility.
    pub(super) console_set: ConsoleSet,
    /// Gesture bookkeeping that must not survive an acknowledgement.
    pub(super) gesture: GestureState,
    pub(super) zoom: Zoom,
    /// Held game keys and the pointer touch stream.
    pub(super) guest: GuestInput,
    /// Host facts pushed by the root each poll.
    pub(super) input: WorkspaceInput,
}

/// The mounted framework widget state.
pub(super) struct MountedWorkspace {
    /// The one framework workspace mounted for empty, single and split states.
    pub(super) tiled: Option<Entity<silvestris::tiling::TiledWorkspace>>,
    pub(super) _events: Option<Subscription>,
    /// A newer acknowledgement has not yet reached the mounted widget.
    pub(super) tiled_stale: bool,
    /// An external commit arrived during direct manipulation; the next
    /// render stops the framework drag before it can release against the
    /// old tree.
    pub(super) cancel_active_drag: bool,
}

/// Console entities by stable view, their tiles and measured visibility.
pub(super) struct ConsoleSet {
    /// Only placed sessions have a console entity.
    pub(super) views: Rc<RefCell<ConsoleViews>>,
    /// Displayed tiles keyed by session id.
    pub(super) tiles: BTreeMap<String, TileView>,
    /// Views the mounted workspace last reported as actually drawn.
    pub(super) visibility: BTreeMap<silvestris::tiling::model::ViewInstanceId, bool>,
    /// At least one layout has reported visibility.
    pub(super) measured: bool,
    /// A placed framework drag is over the sidebar; release untiles it.
    pub(super) tile_over_sidebar: bool,
}

/// Gesture sidecar state cleared by acknowledgements.
pub(super) struct GestureState {
    /// Last split plan, so `Auto` holds its choice near a crossover.
    pub(super) split_held: Cell<Option<SplitPlan>>,
    /// Last workspace rejection already applied to the bridge.
    pub(super) rejection_seen: u64,
    /// Last resolved layout handed to the supervisor.
    pub(super) resolved_sent: Cell<Option<workspace::Resolved>>,
}

impl WorkspacePane {
    pub(crate) fn new() -> Self {
        Self {
            bridge: WorkspaceBridge::default(),
            mounted: MountedWorkspace {
                tiled: None,
                _events: None,
                tiled_stale: false,
                cancel_active_drag: false,
            },
            console_set: ConsoleSet {
                views: Rc::new(RefCell::new(ConsoleViews::default())),
                tiles: BTreeMap::new(),
                visibility: BTreeMap::new(),
                measured: false,
                tile_over_sidebar: false,
            },
            gesture: GestureState {
                split_held: Cell::new(None),
                rejection_seen: 0,
                resolved_sent: Cell::new(None),
            },
            zoom: Zoom::Fit,
            guest: GuestInput::default(),
            input: WorkspaceInput::default(),
        }
    }

    /// Store the facts the next render/poll phases read.
    pub(crate) fn set_input(&mut self, input: WorkspaceInput) {
        self.input = input;
    }

    /// The acknowledged public snapshot: the only workspace authority.
    pub(crate) fn acknowledged(&self) -> &Snapshot {
        self.bridge.acknowledged()
    }

    /// Whether a newer acknowledgement has not reached the mounted widget.
    pub(crate) fn is_stale(&self) -> bool {
        self.mounted.tiled_stale
    }

    /// Send a controller command; a busy queue becomes a window error.
    /// Send a controller command through the window (its handler owns
    /// the busy-queue error message).
    pub(super) fn send(&mut self, command: Command, cx: &mut Context<'_, Self>) {
        cx.emit(WorkspaceIntent::Controller(command));
    }

    /// Apply one published snapshot (and its rejection, if any) to the bridge.
    pub(crate) fn apply_snapshot(
        &mut self,
        snapshot: &Snapshot,
        rejection: Option<&WorkspaceRejection>,
        cx: &mut Context<'_, Self>,
    ) -> SnapshotOutcome {
        let mut outcome = SnapshotOutcome::default();
        let focused_before = self.keyboard_target();
        // The public snapshot is the only workspace authority. A widget
        // gesture stays a local projection until this acknowledgement.
        let admission = self.bridge.acknowledge(snapshot.clone());
        if matches!(admission, crate::workspace_bridge::Admission::Applied) {
            self.mounted.tiled_stale = true;
            self.mounted.cancel_active_drag = true;
        }
        // A refused WorkspaceAt means the widget committed a tree the
        // supervisor would not accept. Drop that proposal, clear the
        // gesture and put the acknowledged projection back.
        if let Some(rejection) = rejection {
            if rejection.sequence > self.gesture.rejection_seen {
                self.gesture.rejection_seen = rejection.sequence;
                outcome.error = Some(rejection.message.clone());
                if self.bridge.reject().is_ok() {
                    self.mounted.tiled_stale = true;
                    self.mounted.cancel_active_drag = true;
                }
            }
        }
        // Keyboard follows the focused tile of the new acknowledgement;
        // what it held is released when the target moves.
        let focused_after = self.keyboard_target();
        if focused_after != focused_before {
            super::routing::release_input(self);
            cx.emit(WorkspaceIntent::FocusedConsoleChanged(focused_after));
        }
        outcome
    }

    /// Install preview frames into tiles, dropping replaced/superseded
    /// images so streaming stays bounded. Returns whether any tile changed.
    pub(crate) fn apply_previews(
        &mut self,
        previews: BTreeMap<String, Preview>,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let mut changed = false;
        let visible: Vec<String> = self
            .bridge
            .acknowledged()
            .layout
            .visible()
            .into_iter()
            .map(str::to_string)
            .collect();
        // A hidden console keeps its last frame: a paused worker sends no
        // new capture, so returning to it must not wait for one. Only
        // sessions that left the workspace lose their images.
        let gone: Vec<String> = self
            .console_set
            .tiles
            .keys()
            .filter(|session| !self.input.sessions.iter().any(|s| s.info.id == **session))
            .cloned()
            .collect();
        for session in gone {
            if let Some(tile) = self.console_set.tiles.remove(&session) {
                drop_images(tile.images, cx);
            }
        }
        for session in &visible {
            self.console_set.tiles.entry(session.clone()).or_default();
        }
        for summary in self.input.sessions.iter() {
            let Some(tile) = self.console_set.tiles.get_mut(&summary.info.id) else {
                continue;
            };
            if summary.telemetry.state == lotus_session::SessionState::Crashed
                || tile.epoch < summary.telemetry.epoch
            {
                drop_images(std::mem::take(&mut tile.images), cx);
                tile.epoch = summary.telemetry.epoch;
                tile.preview = None;
                if let Some(view) = self.bridge.ids().existing(&summary.info.id) {
                    self.console_set.views.borrow_mut().clear_observation(view);
                }
            }
        }
        for (session, preview) in previews {
            let Some(tile) = self.console_set.tiles.get_mut(&session) else {
                continue;
            };
            let Some(frame) = preview.frames.first() else {
                continue;
            };
            let epoch = frame.lease.epoch;
            if epoch < tile.epoch
                || self.input.sessions.iter().any(|summary| {
                    summary.info.id == session
                        && summary.telemetry.state == lotus_session::SessionState::Crashed
                })
            {
                continue;
            }
            let identity = PreviewIdentity {
                epoch,
                sequence: preview.sequence,
                worker_sequence: frame.lease.sequence,
            };
            let Some(images) = crate::preview_image::make_pair(preview.frames) else {
                continue;
            };
            drop_images(std::mem::replace(&mut tile.images, images), cx);
            tile.epoch = epoch;
            tile.preview = Some(identity);
            changed = true;
            if let Some(controller) = &self.input.controller {
                controller.ui.preview_installed(identity.sequence);
            }
        }
        changed
    }

    /// The console entity for a view id, if the provider created one.
    pub(crate) fn console_entity(
        &self,
        view: silvestris::tiling::model::ViewInstanceId,
    ) -> Option<Entity<super::console_view::ConsoleView>> {
        self.console_set.views.borrow().get(view)
    }

    /// The focused session id from the targeting projection.
    pub(crate) fn focused_id(&self) -> Option<String> {
        self.targeting().focused
    }

    /// Reconcile the mounted widget if a newer acknowledgement is pending.
    pub(crate) fn reconcile_if_stale(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.mounted.tiled_stale && self.mounted.tiled.is_some() {
            self.mounted.tiled_stale = false;
            self.reconcile_tiled(window, cx);
        }
    }

    /// Whether a placed framework drag is over the sidebar.
    pub(crate) fn tile_over_sidebar(&self) -> bool {
        self.console_set.tile_over_sidebar
    }

    /// Set the sidebar-drop flag (drag-move hover).
    pub(crate) fn set_tile_over_sidebar(&mut self, over: bool) {
        self.console_set.tile_over_sidebar = over;
    }

    /// Clear the sidebar-drop flag (the render path calls this when no drag
    /// is active outside every drop target).
    pub(crate) fn clear_sidebar_drag(&mut self) {
        self.console_set.tile_over_sidebar = false;
    }

    /// Stash the root-built empty-workspace element for the provider.
    pub(crate) fn stash_empty_workspace(&mut self, empty: gpui::AnyElement) {
        if matches!(self.bridge.acknowledged().layout, Layout::Empty)
            && self.mounted.tiled.is_some()
        {
            self.console_set.views.borrow_mut().stash_empty(empty);
        }
    }

    /// Whether the held Auto split plan chose vertical stacking.
    pub(crate) fn held_vertical(&self) -> Option<bool> {
        self.gesture.split_held.get().map(|plan| plan.vertical)
    }

    /// The current zoom level.
    pub(crate) fn zoom(&self) -> Zoom {
        self.zoom
    }

    /// Set the zoom level for every console.
    pub(crate) fn set_zoom(&mut self, zoom: Zoom) {
        self.zoom = zoom;
    }

    /// Ask the window to toggle the tile inspector for `session`.
    pub(crate) fn toggle_tile_inspector(&mut self, session: String, cx: &mut Context<'_, Self>) {
        cx.emit(WorkspaceIntent::ToggleTileInspector(session));
    }

    /// The one framework workspace, created on first draw. Its controller is a
    /// projection of the acknowledged public snapshot, never a second authority.
    pub(crate) fn tiled_workspace(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Entity<silvestris::tiling::TiledWorkspace> {
        if let Some(tiled) = &self.mounted.tiled {
            return tiled.clone();
        }
        let controller = self.bridge.controller().unwrap_or_else(|_| {
            crate::workspace_bridge::project(
                &Snapshot::default(),
                &mut crate::workspace_bridge::ViewIds::default(),
                Axis::Horizontal,
            )
            .expect("the empty projection is valid")
        });
        let provider =
            super::console::ConsoleProvider::new(cx.weak_entity(), self.console_set.views.clone());
        let tiled =
            cx.new(|cx| silvestris::tiling::TiledWorkspace::new(controller, provider, window, cx));
        self.mounted._events = Some(cx.subscribe(&tiled, |view, tiled, event, cx| {
            view.console_workspace_event(&tiled, event, cx);
        }));
        self.mounted.tiled = Some(tiled.clone());
        tiled
    }

    /// Install the newest acknowledgement into the mounted framework workspace.
    /// `TiledWorkspace::set_controller` can move focus, so this runs after layout
    /// input has been read and restores any focus that was outside the workspace.
    fn reconcile_tiled(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(tiled) = self.mounted.tiled.clone() else {
            return;
        };
        if self.mounted.cancel_active_drag {
            self.mounted.cancel_active_drag = false;
            cx.stop_active_drag(window);
        }
        let mut bridge = std::mem::take(&mut self.bridge);
        let result = tiled.update(cx, |workspace, cx| bridge.reconcile(workspace, window, cx));
        self.bridge = bridge;
        if let Err(error) = result {
            // A malformed acknowledgement is not a reason to hide the last
            // good layout. The next valid revision replaces it.
            tracing::error!(
                revision = self.bridge.acknowledged().revision,
                ?error,
                "workspace projection rejected; keeping the previous projection"
            );
            cx.emit(WorkspaceIntent::ReportError(
                "workspace projection rejected".into(),
            ));
        }
    }

    fn console_workspace_event(
        &mut self,
        _tiled: &Entity<silvestris::tiling::TiledWorkspace>,
        event: &silvestris::tiling::WorkspaceEvent,
        cx: &mut Context<'_, Self>,
    ) {
        match event {
            silvestris::tiling::WorkspaceEvent::Changed(_) => {}
            silvestris::tiling::WorkspaceEvent::Visibility { view, visible } => {
                // The widget reports what a layout actually drew. A stale event
                // from an older projection is filtered when publishing, because
                // only views still in the committed layout contribute.
                self.console_set.visibility.insert(*view, *visible);
                self.console_set.measured = true;
                self.console_set
                    .views
                    .borrow_mut()
                    .set_visible(*view, *visible);
                if !visible {
                    // A pointer held on a pane that stopped being drawn must
                    // not keep sending touch to an invisible console.
                    let hidden = self.bridge.ids().session(*view).map(str::to_string);
                    if let Some(hidden) = hidden {
                        if self.guest.forget_touch_session(&hidden) {
                            super::routing::publish_input(self);
                        }
                    }
                }
                super::publish::publish_visible_sessions(self, cx);
                return;
            }
            _ => return,
        }
        let Some(tiled) = self.mounted.tiled.clone() else {
            return;
        };
        let screens: BTreeMap<String, workspace::ScreenLayout> = self
            .bridge
            .acknowledged()
            .layout
            .visible()
            .into_iter()
            .filter_map(|session| {
                self.bridge
                    .acknowledged()
                    .layout
                    .screens_of(session)
                    .map(|screens| (session.to_string(), screens))
            })
            .collect();
        let gesture = self.bridge.interactions().active().cloned();
        let proposal = tiled.read(cx).controller();
        let proposal = match self.bridge.propose(proposal, &screens, gesture) {
            Ok(proposal) => proposal,
            Err(_) => return,
        };
        self.send(Command::WorkspaceAt(proposal.operation, proposal.base), cx);
    }

    /// Choose the orientation drawn for a public `Auto` axis from the workspace
    /// bounds the framework actually laid out. The public snapshot keeps
    /// `Auto`; this only changes the projection.
    pub(crate) fn refresh_auto_axis(&mut self, cx: &App) {
        let Layout::Split {
            axis: Axis::Auto,
            ratio,
            screens,
            ..
        } = self.bridge.acknowledged().layout
        else {
            return;
        };
        let Some(tiled) = self.mounted.tiled.as_ref() else {
            return;
        };
        let Some(Ok(geometry)) = tiled.read(cx).geometry() else {
            return;
        };
        let area = geometry
            .dividers
            .first()
            .map(|divider| divider.area)
            .or_else(|| {
                geometry
                    .groups
                    .iter()
                    .map(|group| group.bounds)
                    .reduce(|a, b| {
                        let x = a.x.min(b.x);
                        let y = a.y.min(b.y);
                        let right = a.right().max(b.right());
                        let bottom = a.bottom().max(b.bottom());
                        silvestris::tiling::model::Rect::new(x, y, right - x, bottom - y)
                    })
            });
        let Some(area) = area else {
            return;
        };
        let plan = super::console_policy::split_plan(
            area.width,
            area.height,
            Axis::Auto,
            ratio,
            screens,
            self.gesture.split_held.get(),
            Metrics::resolve(cx),
        );
        self.gesture.split_held.set(Some(plan));
        let measured = if plan.vertical {
            Axis::Vertical
        } else {
            Axis::Horizontal
        };
        if self.bridge.measured_axis() != measured {
            self.bridge.set_measured_axis(measured);
            self.mounted.tiled_stale = true;
        }
    }

    /// The session keyboard input drives: the focused tile of a split or the single view,
    /// which an MCP `single` may set apart from the selection (#112); the selection only
    /// while nothing is shown. Selecting in the sidebar never moves it off a tile.
    pub(crate) fn keyboard_target(&self) -> Option<String> {
        self.targeting().keyboard
    }

    /// The `tile` that shows a running, loaded, hidden `summary` next to what is shown: beside
    /// the single session, or in place of the unfocused tile of a split. `None` when it is
    /// already shown or there is nothing to tile with.
    pub(crate) fn tile_with(&self, summary: &SessionSummary) -> Option<Operation> {
        let id = &summary.info.id;
        if summary.info.asset.is_none()
            || !summary.telemetry.state.is_active()
            || self
                .bridge
                .acknowledged()
                .layout
                .visible()
                .contains(&id.as_str())
        {
            return None;
        }
        let (first, second) = match &self.bridge.acknowledged().layout {
            Layout::Single { session, .. } => (session.clone(), id.clone()),
            Layout::Split { first, second, .. } => {
                match self.bridge.acknowledged().focused_viewport {
                    Viewport::First => (first.clone(), id.clone()),
                    Viewport::Second => (id.clone(), second.clone()),
                }
            }
            Layout::Empty => return None,
        };
        Some(Operation::Tile {
            first,
            second,
            axis: None,
            ratio: None,
            screens: None,
        })
    }

    /// One read-only resolution of presentation focus, selection, row and inspector.
    fn targeting(&self) -> super::targeting::Targeting {
        super::targeting::Targeting::resolve(
            self.bridge.acknowledged(),
            &self.input.sessions,
            &self.input.selected,
            &self.input.inspected,
            None,
        )
    }

    /// The console that owns keyboard input and global commands, resolved.
    pub(crate) fn focused_target(&self) -> Option<SessionTarget> {
        self.targeting()
            .focused_summary(&self.input.sessions)
            .map(SessionTarget::from_summary)
    }

    /// Focus the focused console's tile, cancelling any active drag first.
    pub(crate) fn focus_console(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if cx.stop_active_drag(window) {
            cx.notify();
        }
        let Some(id) = self.focused_id() else {
            return;
        };
        let view_id = super::gestures::allocate_view_id(self, &id);
        let console = self.console_entity(view_id);
        if let Some(console) = console {
            let handle = console.read(cx).focus.clone();
            window.focus(&handle, cx);
        }
    }
}

#[cfg(test)]
impl WorkspacePane {
    /// Record a held guest key without publishing (test seeding).
    pub(crate) fn press_guest_key(&mut self, key: &str) {
        self.guest.press(key);
    }
    /// Whether a guest key is currently held.
    pub(crate) fn input_is_held(&self, key: &str) -> bool {
        self.guest.is_held(key)
    }
    /// The session the pointer touch started on, if any.
    pub(crate) fn touch_session(&self) -> Option<&str> {
        self.guest.touch_session()
    }
    /// Current pointer touch coordinates, if held.
    pub(crate) fn touching(&self) -> Option<(u16, u16)> {
        self.guest.touching()
    }
    /// Begin a bridge gesture (test seeding of the interaction sidecar).
    pub(crate) fn begin_gesture(
        &mut self,
        kind: crate::workspace_bridge::GestureKind,
        revision: u64,
    ) -> Result<crate::workspace_bridge::Gesture, crate::workspace_bridge::Refusal> {
        self.bridge.interactions_mut().begin(kind, revision)
    }
    /// Paint observations retained for views not yet published.
    pub(crate) fn observation_count(&self) -> usize {
        self.console_set.views.borrow().observations().count()
    }
    /// Paint observations at one layout revision (test reads).
    pub(crate) fn observation_count_at_revision(&self, revision: u64) -> usize {
        self.console_set
            .views
            .borrow()
            .observations()
            .filter(|row| row.layout_revision == revision)
            .count()
    }
    /// The painted screen arrangement recorded for a session (test reads).
    pub(crate) fn painted_screens_for(&self, session: &str) -> Option<workspace::ScreenLayout> {
        self.console_set
            .views
            .borrow()
            .observations()
            .find(|row| row.session == session)
            .map(|row| row.painted_screens)
    }
    /// All retained observations as (session, painted screens) (test reads).
    pub(crate) fn observations_summary(&self) -> Vec<(String, workspace::ScreenLayout)> {
        self.console_set
            .views
            .borrow()
            .observations()
            .map(|row| (row.session.clone(), row.painted_screens))
            .collect()
    }
    /// The session a view id was allocated for (test reads).
    pub(crate) fn session_for_view_id(
        &self,
        id: silvestris::tiling::model::ViewInstanceId,
    ) -> Option<String> {
        self.bridge.ids().session(id).map(str::to_string)
    }
    /// Held guest keys (test reads and the palette typing guard).
    pub(crate) fn held_keys(&self) -> &BTreeSet<String> {
        self.guest.held_keys()
    }
    /// The installed tile for a session, if any (test reads).
    pub(crate) fn tile(&self, session: &str) -> Option<&TileView> {
        self.console_set.tiles.get(session)
    }
    /// Insert a tile directly (test fixtures seed frames this way).
    pub(crate) fn insert_tile(&mut self, session: String, tile: TileView) {
        self.console_set.tiles.insert(session, tile);
    }
    /// Install a committed snapshot directly (test previews seed the
    /// bridge this way instead of publishing through the controller).
    pub(crate) fn seed_snapshot(&mut self, snapshot: Snapshot) {
        assert_eq!(
            self.bridge.acknowledge(snapshot),
            crate::workspace_bridge::Admission::Applied,
            "a committed snapshot applies"
        );
        self.mounted.tiled_stale = true;
    }
    /// The focused viewport of the acknowledged snapshot.
    pub(crate) fn focused_viewport(&self) -> Viewport {
        self.bridge.acknowledged().focused_viewport
    }
    /// The concrete axis the Auto split was last measured as.
    pub(crate) fn measured_axis(&self) -> Axis {
        self.bridge.measured_axis()
    }
    /// The mounted framework workspace, if created.
    pub(crate) fn tiled_entity(&self) -> Option<Entity<silvestris::tiling::TiledWorkspace>> {
        self.mounted.tiled.clone()
    }
    /// Sessions shown in each viewport, from the targeting projection.
    pub(crate) fn displayed(&self) -> [Option<String>; 2] {
        self.targeting().displayed
    }
}

impl EventEmitter<WorkspaceIntent> for WorkspacePane {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Zoom {
    Fit,
    Native,
    Double,
}

impl Zoom {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Fit => "Fit",
            Self::Native => "1×",
            Self::Double => "2×",
        }
    }
    pub(crate) fn next(self) -> Self {
        match self {
            Self::Fit => Self::Native,
            Self::Native => Self::Double,
            Self::Double => Self::Fit,
        }
    }
}

#[derive(Default)]
pub(crate) struct TileView {
    pub(crate) images: Vec<Arc<gpui::RenderImage>>,
    pub(crate) epoch: u64,
    pub(crate) preview: Option<PreviewIdentity>,
}

fn drop_images(images: Vec<Arc<gpui::RenderImage>>, cx: &mut App) {
    for old in images {
        cx.drop_image(old, None);
    }
}
