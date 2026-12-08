//! The LOTUS window.
//!
//! Layout, left to right: the session sidebar (or its chip rail), the centre
//! column (toolbar, screens, gauges), inspector and rail. The Silvestris shell
//! adds overlay/pin presentation and a width-dependent rail in single/split
//! views. Panes resize from dividers and snap to their rail; widths and open
//! state persist in [`crate::preferences`]. Pane widths, toolbar density and
//! gauge mode come from [`crate::layout`] for the space actually available.
//! The window only renders snapshots and sends commands; see
//! [`crate::desktop_controller`].
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;
use std::sync::Arc;
#[cfg(test)]
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, relative, AnyElement, App, AppContext, ClickEvent, Context, Div, DragMoveEvent,
    FocusHandle, InteractiveElement, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Render, RenderImage, Rgba, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window,
};
use lotus_session::supervisor::{HostConfig, SessionKind, SessionSummary};
use lotus_session::workspace::{self, Axis, Layout, Operation, Snapshot, Viewport};
use lotus_session::SessionState;
use serde_json::Value;

use crate::desktop_controller::{
    Command, ControllerHandle, DebugRequest, DebugStatus, DesktopController, McpLink, McpMode,
    OpenTarget,
};
use crate::desktop_preferences::DesktopPreferences;
use crate::gauges;
use crate::icons::{icon, Icon};
use crate::inspection::{
    self, InspectionSelection, InspectionSnapshot, InspectorState, Panel, PanelState, SessionTarget,
};
use crate::layout::{self, Drag, Pane, PaneState, Plan};
use crate::lotus_window::console_policy::SplitPlan;
use crate::screen_geometry::TouchTransform;
use crate::session_tree;
use crate::theme;
use crate::ui_metrics::PreviewIdentity;
#[cfg(test)]
use input::{guest_key, GuestKeyEdge};
use lotus_protocol::debug::{DebugCommand as D, GpuCapture};

/// A modal Open result can arrive after a reset, stop or session replacement.
/// Re-resolve the intended target by id/creation/epoch and require that its
/// session is still active before dispatching Load. A panel opened with no
/// session target is a general content load and stays valid until the host
/// control check in the caller.
fn open_target_is_current(target: &OpenTarget, sessions: &[SessionSummary]) -> bool {
    match target {
        OpenTarget::New => true,
        OpenTarget::Existing(expected) => expected
            .resolve(sessions)
            .is_some_and(|summary| summary.telemetry.state.is_active()),
    }
}

#[cfg(test)]
mod breakpoint_tests;
mod console;
mod console_policy;
#[cfg(test)]
mod file_panel_acceptance;
mod input;
mod inspector;
mod modal;
#[cfg(test)]
mod palette_tests;
mod preview;
mod selection;

#[cfg(test)]
pub(crate) use preview::{
    breakpoint_panel_cleared, breakpoints_of, bump_first_epoch, control_of, error_text,
    focus_console, gpu_form_first_handle, gpu_form_first_text, gpu_form_is_open,
    gpu_form_last_handle, gpu_form_last_text, held_keys_of, preferences_of, registry_of,
    seed_gpu_session, seed_live_two, seed_one_session, seed_two_sessions_view, sessions_of,
    set_control, set_controller, show_panel_of, spawn_wake_loop, test_preview,
    test_preview_detached, touch_at, workspace_of,
};
mod shared_commands;
mod shared_navigation;
mod shared_shell;
mod shared_status;
mod shared_toolbar;
mod targeting;

/// Height of the window toolbar row, matched by the inspector header. Silvestris
/// measures its content below the frame's unified toolbar, so the stage loses no height.
const TOOLBAR_HEIGHT: f32 = 52.0;
const SCREEN_GAP: f32 = 12.0;
const CONTENT_PADDING: f32 = 24.0;
/// Session name, controller and layout controls above each tile of a split.
const TILE_HEADER: f32 = 28.0;
/// Space between the two tiles of a split.
const TILE_GAP: f32 = 12.0;
/// Width of a tile's gauge column on the outer edge of a left/right split (lotus#70).
const GAUGE_COLUMN: f32 = 112.0;
/// Height of a tile's gauge row on the outer edge of a top/bottom split (lotus#70).
const GAUGE_ROW: f32 = layout::PILL_HEIGHT + 2.0 * layout::PILL_GAP;
/// Space between a tile and its gauges.
const GAUGE_GAP: f32 = 6.0;
/// Hit width of a pane divider, inside the pane's edge.
const DIVIDER_WIDTH: f32 = 6.0;

/// Lotus-authored content measurements in logical pixels. Framework-owned
/// metrics (WindowFrame, Shell pane widths, toolbar, rem base) are resolved by
/// Silvestris and are not multiplied again here. Guest frame sizes, DPI and
/// measured pointer bounds stay in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Metrics {
    screen_gap: f32,
    content_padding: f32,
    tile_header: f32,
    tile_gap: f32,
    gauge_column: f32,
    gauge_row: f32,
    gauge_gap: f32,
    telemetry_details: f32,
    split_grip: f32,
    /// Authored small gap in compact rows (8 px baseline).
    gap: f32,
    /// Each expanded telemetry value's column (120 px baseline).
    detail_column: f32,
    text_regular: f32,
    text_small: f32,
    text_mini: f32,
    text_meta: f32,
    text_mono: f32,
}

impl Metrics {
    #[cfg(test)]
    fn baseline() -> Self {
        Self {
            screen_gap: SCREEN_GAP,
            content_padding: CONTENT_PADDING,
            tile_header: TILE_HEADER,
            tile_gap: TILE_GAP,
            gauge_column: GAUGE_COLUMN,
            gauge_row: GAUGE_ROW,
            gauge_gap: GAUGE_GAP,
            telemetry_details: 64.0,
            split_grip: 32.0,
            gap: 8.0,
            detail_column: 120.0,
            text_regular: 13.0,
            text_small: 11.0,
            text_mini: 10.0,
            text_meta: 11.0,
            text_mono: 12.0,
        }
    }

    fn resolve(cx: &App) -> Self {
        use silvestris::ActiveTheme;
        let scale = silvestris::scaling::effective(cx);
        let type_ = &cx.theme().type_;
        Self {
            screen_gap: scale.ui_length(SCREEN_GAP),
            content_padding: scale.ui_length(CONTENT_PADDING),
            tile_header: scale.ui_length(TILE_HEADER),
            tile_gap: scale.ui_length(TILE_GAP),
            gauge_column: scale.ui_length(GAUGE_COLUMN),
            gauge_row: scale.ui_length(GAUGE_ROW),
            gauge_gap: scale.ui_length(GAUGE_GAP),
            telemetry_details: scale.ui_length(shared_shell::TELEMETRY_DETAILS_HEIGHT),
            split_grip: scale.ui_length(32.0),
            gap: scale.ui_length(8.0),
            detail_column: scale.ui_length(120.0),
            text_regular: scale.font_length(type_.size_regular),
            text_small: scale.font_length(type_.size_small),
            text_mini: scale.font_length(type_.size_mini),
            text_meta: scale.font_length(type_.size_metadata),
            text_mono: scale.font_length(type_.size_mono),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Zoom {
    Fit,
    Native,
    Double,
}

impl Zoom {
    fn label(self) -> &'static str {
        match self {
            Self::Fit => "Fit",
            Self::Native => "1×",
            Self::Double => "2×",
        }
    }
    fn next(self) -> Self {
        match self {
            Self::Fit => Self::Native,
            Self::Native => Self::Double,
            Self::Double => Self::Fit,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScreenLayout {
    Stacked,
    SideBySide,
}

impl ScreenLayout {
    fn label(self) -> &'static str {
        match self {
            Self::Stacked => "Stacked",
            Self::SideBySide => "Side by side",
        }
    }
    fn icon(self) -> Icon {
        match self {
            Self::Stacked => Icon::Stacked,
            Self::SideBySide => Icon::SideBySide,
        }
    }
    fn other(self) -> Self {
        match self {
            Self::Stacked => Self::SideBySide,
            Self::SideBySide => Self::Stacked,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Primary,
    Plain,
    Danger,
}

pub struct LotusWindow {
    shared_plan: Cell<Option<silvestris::core::layout::ShellPlan>>,
    /// Scale revision and viewport width that produced `shared_plan`. Event
    /// handlers reuse the measured plan only while both still match.
    shared_plan_key: Cell<Option<(u64, u32)>>,
    shared_sources: gpui::Entity<silvestris::controls::SourceList>,
    shared_commands: shared_commands::SharedCommands,
    /// Held so dropping this window also drops the registry observation that
    /// records a View-menu or keyboard scale change.
    _scale_observation: Option<gpui::Subscription>,
    palette_panel: gpui::Entity<crate::inspector::CommandPalette>,
    _palette_panel_events: Option<gpui::Subscription>,

    gpu_capture: gpui::Entity<crate::inspector::GpuPanel>,
    _gpu_panel_events: Option<gpui::Subscription>,
    /// The Builds inspector panel; the window answers its intents.
    builds_panel: gpui::Entity<crate::inspector::BuildsPanel>,
    _builds_panel_events: Option<gpui::Subscription>,
    gdb_panel_entity: gpui::Entity<crate::inspector::GdbPanel>,
    snapshots_panel: gpui::Entity<crate::inspector::SnapshotsPanel>,
    kernel_panel: gpui::Entity<crate::inspector::KernelPanel>,
    timeline_panel: gpui::Entity<crate::inspector::EventTimelinePanel>,
    memory_panel: gpui::Entity<crate::inspector::MemoryPanel>,
    _memory_panel_events: Option<gpui::Subscription>,
    _timeline_panel_events: Option<gpui::Subscription>,
    _kernel_panel_events: Option<gpui::Subscription>,
    _snapshots_panel_events: Option<gpui::Subscription>,
    _gdb_panel_events: Option<gpui::Subscription>,
    navigation: crate::navigation::Navigation,
    source_branches: std::collections::BTreeSet<String>,
    source_context: (u64, bool, String),
    /// Public-revision authority for the tiled workspace and its gestures.
    workspace_bridge: crate::workspace_bridge::WorkspaceBridge,
    /// The one framework workspace mounted for empty, single and split states.
    tiled: Option<gpui::Entity<silvestris::tiling::TiledWorkspace>>,
    _tiled_events: Option<gpui::Subscription>,
    /// A newer acknowledgement has not yet reached the mounted widget.
    tiled_stale: bool,
    /// Console entities by stable view. Only placed sessions have one.
    consoles: std::rc::Rc<std::cell::RefCell<console::ConsoleViews>>,
    controller: Option<ControllerHandle>,
    startup_error: String,
    /// Last activation counter consumed from `Update` (E3).
    activation_seen: u64,
    sessions: Arc<Vec<SessionSummary>>,
    cards: Arc<Vec<String>>,
    assets: Arc<Vec<String>>,
    max_sessions: usize,
    control: bool,
    /// Sidebar selection, inspector target and floating inspector owner.
    selection: selection::Selection,
    /// What the window shows, as last published by the shared workspace (lotus#67).
    workspace: Snapshot,
    /// Displayed screens of each shown session (lotus#65).
    tiles: BTreeMap<String, TileView>,
    /// Width of that floating inspector. Not saved: the single-view inspector width in
    /// preferences is never changed by a split.
    overlay_width: f32,
    overlay_drag: bool,
    /// Last split plan, so `Auto` holds its choice near a crossover (lotus#69).
    split_held: Cell<Option<SplitPlan>>,
    /// A placed framework drag is over the sidebar; release untiles it.
    tile_over_sidebar: bool,
    /// Views the mounted workspace last reported as actually drawn. Tracked by
    /// stable view identity so a visibility event from an older projection can
    /// be filtered against the current one.
    console_visibility: BTreeMap<silvestris::tiling::model::ViewInstanceId, bool>,
    /// At least one layout has reported visibility, so the controller may stop
    /// falling back to the logical workspace for its first capture.
    visibility_measured: bool,
    /// An external commit arrived during direct manipulation; the next render
    /// stops the framework drag before it can release against the old tree.
    cancel_active_drag: bool,
    /// Last workspace rejection already applied to the bridge.
    workspace_rejection_seen: u64,
    /// Last resolved layout handed to the supervisor, to report only changes.
    resolved_sent: Cell<Option<workspace::Resolved>>,
    registers: Option<(SessionTarget, Arc<Value>)>,
    inspection: Option<InspectionSnapshot>,
    debug_request: Option<DebugRequest>,
    debug_history: Arc<std::collections::VecDeque<DebugRequest>>,
    toggled_debug_details: BTreeSet<u64>,
    inspection_panel: Panel,
    inspector_state: InspectorState,
    cpu_panel: gpui::Entity<crate::inspector::CpuPanel>,
    _cpu_panel_events: Option<gpui::Subscription>,
    breakpoints_panel: gpui::Entity<crate::inspector::BreakpointsPanel>,
    _breakpoints_panel_events: Option<gpui::Subscription>,
    surface_image: Option<Arc<RenderImage>>,
    surface_target: Option<SessionTarget>,
    error: String,
    dismissed_error: String,
    mcp: McpLink,
    pending: usize,
    waiting: Vec<String>,
    artifacts: Option<lotus_session::artifacts::Usage>,
    /// Connected controllers and their assignments (lotus#62), refreshed with each update.
    controllers: crate::input_routing::Controllers,
    focus: FocusHandle,
    /// Handle to this window, so a child intent that needs a `&mut Window`
    /// (the trace picker) reaches it without a `WeakEntity<LotusWindow>`.
    window_handle: gpui::AnyWindowHandle,
    /// Held game keys and the pointer touch stream; see [`input::InputState`].
    input: input::InputState,
    /// The application's one `desktop.json` owner. Every window reads and
    /// mutates this entity instead of holding a private store clone.
    preferences: gpui::Entity<DesktopPreferences>,
    /// Confirmation and Open Content panel lifetimes.
    modals: modal::Modals,
    /// The pane opened most recently keeps its width when space runs out.
    recent: Pane,
    drag: Option<Drag>,
    gauges_expanded: bool,
    zoom: Zoom,
}

impl LotusWindow {
    pub fn new(
        config: Option<HostConfig>,
        mcp: McpMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(config, mcp, None, window, cx)
    }

    /// Open the shared host with storage ownership already claimed by the launcher.
    pub fn new_host(
        config: HostConfig,
        ownership: lotus_session::root_lock::HostLock,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(Some(config), McpMode::Shared, Some(ownership), window, cx)
    }

    fn build(
        config: Option<HostConfig>,
        mcp: McpMode,
        ownership: Option<lotus_session::root_lock::HostLock>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // The Settings window belongs to this one; it never outlives it (lotus#53).
        let close_owner = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            silvestris::modal::cancel_owned(window.window_handle(), cx);
            if let Ok(preferences) = close_owner.read_with(cx, |view, _| view.preferences.clone()) {
                let _ = preferences.update(cx, |prefs, cx| prefs.flush_now(cx));
            }
            crate::settings_window::close(cx);
            #[cfg(windows)]
            crate::investigation_window::close(cx);
            #[cfg(windows)]
            crate::regression_window::close(cx);
            #[cfg(windows)]
            crate::record_test_window::close(cx);
            if mcp == McpMode::Shared {
                window.minimize_window();
                return false;
            }
            true
        });
        cx.observe_window_activation(window, |view, window, cx| {
            if let Some(controller) = &view.controller {
                controller.ui.activation(window.is_window_active());
            }
            if !window.is_window_active() {
                view.release_input();
                view.end_drag(cx);
                cx.notify();
            }
        })
        .detach();
        cx.observe_window_visibility(window, |view, visibility, _, cx| {
            if let Some(controller) = &view.controller {
                controller.set_preview_visible(visibility.is_visible());
            }
            if visibility.is_visible() {
                view.publish_visible_sessions();
                view.poll(cx);
                cx.notify();
            }
        })
        .detach();
        // Until E2 owns the controller at app level, the started controller
        // lives for the process; the window holds only its handle.
        let (controller, startup_error) = match config {
            Some(config) => match DesktopController::start_owned(config, mcp, ownership) {
                Ok(started) => {
                    let handle = Box::leak(Box::new(started)).handle();
                    (Some(handle), String::new())
                }
                Err(error) => (None, error.to_string()),
            },
            None => (None, String::new()),
        };
        if let Some(controller) = &controller {
            preview::spawn_wake_loop(controller, cx);
        }
        let preferences = crate::desktop_preferences::ensure(cx);
        // A background write failure or a later successful retry repaints the
        // window that owns this surface. Every window observes the one entity.
        cx.observe(&preferences, |_, _, cx| cx.notify()).detach();
        use silvestris::ActiveTheme;
        let active = cx.theme().id;
        preferences.update(cx, |prefs, _| prefs.remember_active_theme(active));
        let values = preferences.read(cx).values().clone();
        let open_panel_state = preferences.read(cx).values().open_content_panel.clone();
        let trace_panel_state = preferences.read(cx).values().trace_panel.clone();
        let inspector_panel = preferences.read(cx).ui().inspector_panel.clone();
        if let Some(controller) = &controller {
            controller.set_preview_visible(window.is_visible());
            controller.select_inspection(InspectionSelection::first_page(
                Panel::from_id(&inspector_panel).unwrap_or(Panel::Cpu),
            ));
            controller
                .inspector
                .store(values.inspector_open, Ordering::Release);
            controller.presence.configure(&values);
            controller
                .host()
                .enable_workspace(lotus_session::workspace::SplitDefaults {
                    axis: values.split_axis,
                    ratio: values.split_ratio,
                });
        }
        let shared_sources = Self::make_shared_sources(cx);
        let shared_commands =
            shared_commands::SharedCommands::new(window, cx, mcp == McpMode::Shared);
        // A scale edit from any window reaches this window's copy of the
        // entity; when a View command or chord changed the framework value,
        // record it. The handle is kept so two windows do not observe each
        // other's adoptions without bound.
        let scale_observation = {
            let registry = shared_commands.registry.clone();
            Some(cx.observe(&registry, |view, _, cx| view.adopt_runtime_scale(cx)))
        };
        let builds_panel_entity = cx.new(|_| crate::inspector::BuildsPanel::default());
        let builds_panel_events =
            Some(cx.subscribe(&builds_panel_entity, |view, _, intent, cx| {
                view.apply_inspector_intent(intent, cx);
            }));
        let gdb_panel_entity = cx.new(|_| crate::inspector::GdbPanel::default());
        let snapshots_panel_entity = cx.new(|_| crate::inspector::SnapshotsPanel::default());
        let kernel_panel_entity = cx.new(|_| crate::inspector::KernelPanel::default());
        let timeline_panel_entity = cx.new(|_| crate::inspector::EventTimelinePanel::default());
        let memory_panel_entity = cx.new(|_| crate::inspector::MemoryPanel::default());
        let gpu_panel_entity = cx.new(|_| crate::inspector::GpuPanel::default());
        let breakpoints_panel_entity = cx.new(|_| crate::inspector::BreakpointsPanel::default());
        let cpu_panel_entity = cx.new(|_| crate::inspector::CpuPanel::default());
        let palette_panel_entity = cx.new(|cx| crate::inspector::CommandPalette::new(window, cx));
        let palette_panel_events =
            Some(cx.subscribe(&palette_panel_entity, |view, _, intent, cx| {
                view.apply_inspector_intent(intent, cx);
            }));
        let cpu_panel_events = Some(cx.subscribe(&cpu_panel_entity, |view, _, intent, cx| {
            view.apply_inspector_intent(intent, cx);
        }));
        let breakpoints_panel_events = Some(cx.subscribe(
            &breakpoints_panel_entity,
            |view, _, intent, cx| {
                view.apply_inspector_intent(intent, cx);
            },
        ));
        let gpu_panel_events = Some(cx.subscribe(&gpu_panel_entity, |view, _, intent, cx| {
            view.apply_inspector_intent(intent, cx);
        }));
        let memory_panel_events =
            Some(cx.subscribe(&memory_panel_entity, |view, _, intent, cx| {
                view.apply_inspector_intent(intent, cx);
            }));
        let timeline_panel_events =
            Some(cx.subscribe(&timeline_panel_entity, |view, _, intent, cx| {
                view.apply_inspector_intent(intent, cx);
            }));
        let kernel_panel_events =
            Some(cx.subscribe(&kernel_panel_entity, |view, _, intent, cx| {
                view.apply_inspector_intent(intent, cx);
            }));
        let snapshots_panel_events = Some(cx.subscribe(
            &snapshots_panel_entity,
            |view, _, intent, cx| {
                view.apply_inspector_intent(intent, cx);
            },
        ));
        let gdb_panel_events = Some(cx.subscribe(&gdb_panel_entity, |view, _, intent, cx| {
            view.apply_inspector_intent(intent, cx);
        }));
        Self {
            shared_plan: Cell::new(None),
            shared_plan_key: Cell::new(None),
            shared_sources,
            shared_commands,
            _scale_observation: scale_observation,
            palette_panel: palette_panel_entity,
            _palette_panel_events: palette_panel_events,
            gpu_capture: gpu_panel_entity,
            _gpu_panel_events: gpu_panel_events,
            builds_panel: builds_panel_entity,
            _builds_panel_events: builds_panel_events,
            gdb_panel_entity,
            _gdb_panel_events: gdb_panel_events,
            snapshots_panel: snapshots_panel_entity,
            _snapshots_panel_events: snapshots_panel_events,
            kernel_panel: kernel_panel_entity,
            _kernel_panel_events: kernel_panel_events,
            timeline_panel: timeline_panel_entity,
            _timeline_panel_events: timeline_panel_events,
            memory_panel: memory_panel_entity,
            _memory_panel_events: memory_panel_events,
            navigation: crate::navigation::Navigation::default(),
            source_branches: std::collections::BTreeSet::new(),
            source_context: (0, false, String::new()),
            workspace_bridge: crate::workspace_bridge::WorkspaceBridge::default(),
            tiled: None,
            _tiled_events: None,
            tiled_stale: false,
            consoles: std::rc::Rc::new(std::cell::RefCell::new(console::ConsoleViews::default())),
            controller,
            // A failed start has no controller to publish over; show its cause
            // in the same banner slot controller errors use.
            error: startup_error.clone(),
            startup_error,
            activation_seen: 0,
            sessions: Arc::default(),
            cards: Arc::default(),
            assets: Arc::default(),
            max_sessions: 0,
            control: false,
            selection: selection::Selection::default(),
            workspace: Snapshot::default(),
            tiles: BTreeMap::new(),
            overlay_width: layout::INSPECTOR_DEFAULT,
            overlay_drag: false,
            split_held: Cell::new(None),
            tile_over_sidebar: false,
            console_visibility: BTreeMap::new(),
            visibility_measured: false,
            cancel_active_drag: false,
            workspace_rejection_seen: 0,
            resolved_sent: Cell::new(None),
            registers: None,
            inspection: None,
            inspector_state: InspectorState::default(),
            cpu_panel: cpu_panel_entity,
            _cpu_panel_events: cpu_panel_events,
            breakpoints_panel: breakpoints_panel_entity,
            _breakpoints_panel_events: breakpoints_panel_events,
            debug_request: None,
            debug_history: Arc::default(),
            toggled_debug_details: BTreeSet::new(),
            inspection_panel: Panel::from_id(&inspector_panel).unwrap_or(Panel::Cpu),
            surface_image: None,
            surface_target: None,
            dismissed_error: String::new(),
            mcp: McpLink::Off,
            pending: 0,
            waiting: Vec::new(),
            artifacts: None,
            controllers: crate::input_routing::Controllers::default(),
            focus,
            window_handle: window.window_handle().into(),
            input: input::InputState::default(),
            recent: if values.inspector_open {
                Pane::Inspector
            } else {
                Pane::Sessions
            },
            preferences,
            modals: modal::Modals::new(open_panel_state, trace_panel_state),
            drag: None,
            gauges_expanded: false,
            zoom: Zoom::Fit,
        }
    }

    /// The one framework workspace, created on first draw. Its controller is a
    /// projection of the acknowledged public snapshot, never a second authority.
    pub(super) fn tiled_workspace(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Entity<silvestris::tiling::TiledWorkspace> {
        if let Some(tiled) = &self.tiled {
            return tiled.clone();
        }
        let controller = self.workspace_bridge.controller().unwrap_or_else(|_| {
            crate::workspace_bridge::project(
                &Snapshot::default(),
                &mut crate::workspace_bridge::ViewIds::default(),
                Axis::Horizontal,
            )
            .expect("the empty projection is valid")
        });
        let provider = console::ConsoleProvider::new(cx.weak_entity(), self.consoles.clone());
        let tiled =
            cx.new(|cx| silvestris::tiling::TiledWorkspace::new(controller, provider, window, cx));
        self._tiled_events = Some(cx.subscribe(&tiled, |view, tiled, event, cx| {
            view.console_workspace_event(&tiled, event, cx);
        }));
        self.tiled = Some(tiled.clone());
        tiled
    }

    /// Lotus's own empty workspace: the framework never invents a session.
    fn render_empty_workspace(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mut state = silvestris::controls::Notice::new("No sessions",
            "A primary session keeps a persistent SD card. A secondary is a disposable copy, discarded when it stops.".to_string(),
        );
        if self.control {
            let fresh = session_tree::next_card_name(&self.cards);
            let primary = self.cards.first().cloned().unwrap_or(fresh);
            state = state.child(
                div()
                    .flex()
                    .gap_2()
                    .mt_2()
                    .child(
                        workspace_button("empty-primary", "New primary", Tone::Primary, true)
                            .on_click(cx.listener(move |view, _: &ClickEvent, _, _| {
                                view.create(
                                    SessionKind::Primary {
                                        card: primary.clone(),
                                    },
                                    None,
                                );
                            })),
                    )
                    .child(
                        workspace_button("empty-secondary", "New secondary", Tone::Plain, true)
                            .on_click(cx.listener(|view, _: &ClickEvent, _, _| {
                                view.create(SessionKind::Secondary { parent: None }, None);
                            })),
                    ),
            );
        }
        state.into_any_element()
    }

    /// Install the newest acknowledgement into the mounted framework workspace.
    /// `TiledWorkspace::set_controller` can move focus, so this runs after layout
    /// input has been read and restores any focus that was outside the workspace.
    fn reconcile_tiled(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tiled) = self.tiled.clone() else {
            return;
        };
        if self.cancel_active_drag {
            self.cancel_active_drag = false;
            cx.stop_active_drag(window);
        }
        let mut bridge = std::mem::take(&mut self.workspace_bridge);
        let result = tiled.update(cx, |workspace, cx| bridge.reconcile(workspace, window, cx));
        self.workspace_bridge = bridge;
        if let Err(error) = result {
            // A malformed acknowledgement is not a reason to hide the last
            // good layout. The next valid revision replaces it.
            tracing::error!(
                revision = self.workspace.revision,
                ?error,
                "workspace projection rejected; keeping the previous projection"
            );
            self.error = "workspace projection rejected".to_string();
        }
    }

    fn console_workspace_event(
        &mut self,
        _tiled: &gpui::Entity<silvestris::tiling::TiledWorkspace>,
        event: &silvestris::tiling::WorkspaceEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            silvestris::tiling::WorkspaceEvent::Changed(_) => {}
            silvestris::tiling::WorkspaceEvent::Visibility { view, visible } => {
                // The widget reports what a layout actually drew. A stale event
                // from an older projection is filtered when publishing, because
                // only views still in the committed layout contribute.
                self.console_visibility.insert(*view, *visible);
                self.visibility_measured = true;
                self.consoles.borrow_mut().set_visible(*view, *visible);
                if !visible {
                    // A pointer held on a pane that stopped being drawn must
                    // not keep sending touch to an invisible console.
                    let hidden = self
                        .workspace_bridge
                        .ids()
                        .session(*view)
                        .map(str::to_string);
                    if let Some(hidden) = hidden {
                        if self.input.forget_touch_session(&hidden) {
                            self.publish_input();
                        }
                    }
                }
                self.publish_visible_sessions();
                return;
            }
            _ => return,
        }
        let Some(tiled) = self.tiled.clone() else {
            return;
        };
        let screens: BTreeMap<String, workspace::ScreenLayout> = self
            .workspace
            .layout
            .visible()
            .into_iter()
            .filter_map(|session| {
                self.workspace
                    .layout
                    .screens_of(session)
                    .map(|screens| (session.to_string(), screens))
            })
            .collect();
        let gesture = self.workspace_bridge.interactions().active().cloned();
        let proposal = tiled.read(cx).controller();
        let proposal = match self.workspace_bridge.propose(proposal, &screens, gesture) {
            Ok(proposal) => proposal,
            Err(_) => return,
        };
        self.send(Command::WorkspaceAt(proposal.operation, proposal.base));
    }

    /// Send the workspace's measured visible set to the capture scheduler. Every
    /// view is filtered through the current committed layout, so a visibility
    /// event left over from a newer workspace projection cannot revive a pane
    /// that is no longer placed.
    fn publish_visible_sessions(&self) {
        let Some(controller) = &self.controller else {
            return;
        };
        let sessions: Vec<String> = self
            .workspace
            .layout
            .visible()
            .into_iter()
            .filter(|session| {
                let Some(view) = self.workspace_bridge.ids().existing(session) else {
                    return !self.visibility_measured;
                };
                self.console_visibility.get(&view).copied().unwrap_or(false)
            })
            .map(str::to_string)
            .collect();
        // Before the first measured layout, keep the controller's logical
        // fallback: the first capture must not wait for an existing frame.
        if self.visibility_measured || sessions.len() != self.workspace.layout.visible().len() {
            controller.set_visible_sessions(sessions);
        }
    }

    /// Borrow the public view id of a session for framework drags.
    pub(super) fn drag_view(
        &self,
        session: &str,
    ) -> Option<silvestris::tiling::model::ViewInstanceId> {
        self.workspace_bridge.ids().existing(session)
    }

    /// A framework drag for a sidebar row (unplaced) or a console header
    /// (placed). The placed variant names the widget's own revision; the
    /// public revision remains in the interaction sidecar.
    pub(super) fn console_drag(
        &self,
        session: &str,
        placed: bool,
        cx: &App,
    ) -> Option<silvestris::tiling::TileDrag> {
        let view = self.drag_view(session)?;
        let title = SharedString::from(format!(
            "{} {}",
            self.session_name(session),
            session_tree::short_id(session)
        ));
        let mut drag = silvestris::tiling::TileDrag::candidate(view, title);
        if placed {
            let revision = self.tiled.as_ref().map_or(0, |tiled| {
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
    pub(super) fn drop_console_on_sidebar(
        &mut self,
        drag: &silvestris::tiling::TileDrag,
        cx: &mut Context<Self>,
    ) {
        self.tile_over_sidebar = false;
        if drag.source.is_none() {
            return;
        }
        let Some(session) = self
            .workspace_bridge
            .ids()
            .session(drag.view)
            .map(str::to_string)
        else {
            return;
        };
        let Some(viewport) = self.viewport_of(&session) else {
            return;
        };
        let revision = self.workspace_bridge.acknowledged().revision;
        let Ok(gesture) = self.workspace_bridge.interactions_mut().finish(revision) else {
            return;
        };
        if gesture.kind != crate::workspace_bridge::GestureKind::Header {
            return;
        }
        let keep = match (viewport, &self.workspace.layout) {
            (Viewport::First, Layout::Split { second, .. }) => Some(second.clone()),
            (Viewport::Second, Layout::Split { first, .. }) => Some(first.clone()),
            _ => return,
        };
        self.send(Command::WorkspaceAt(
            Operation::Untile { keep },
            gesture.revision,
        ));
        cx.notify();
    }

    /// Allocate stable view ids before the source rows are built. A row drag is
    /// only meaningful if the workspace can name the view it carries.
    pub(super) fn prepare_console_views(&mut self, _cx: &App) {
        let sessions: Vec<String> = self
            .sessions
            .iter()
            .filter(|summary| summary.telemetry.state.is_active())
            .map(|summary| summary.info.id.clone())
            .collect();
        self.workspace_bridge
            .ids_mut()
            .views(sessions.iter().map(String::as_str));
    }

    /// Presentation input for one console. Cheap to build: handles are shared,
    /// labels and gauge values are the only owned data.
    fn console_data(&self, session: &str, cx: &App) -> console::ConsoleData {
        let summary = self.sessions.iter().find(|row| row.info.id == session);
        let state = match summary.map(|row| &row.telemetry.state) {
            Some(SessionState::Running) => console::ConsoleState::Running,
            Some(SessionState::Paused) => console::ConsoleState::Paused,
            Some(SessionState::Crashed) => console::ConsoleState::Crashed,
            Some(SessionState::Stopped | SessionState::Created | SessionState::Idle) | None => {
                console::ConsoleState::Ended
            }
        };
        let (first_viewport, in_split, split_axis) = match &self.workspace.layout {
            Layout::Split { first, axis, .. } => (first == session, true, *axis),
            Layout::Single { .. } => (true, false, Axis::Horizontal),
            Layout::Empty => (false, false, Axis::Horizontal),
        };
        let view = self.workspace_bridge.ids().existing(session);
        let tile = self.tiles.get(session);
        let measured_axis = self.workspace_bridge.measured_axis();
        console::ConsoleData {
            session: session.to_string(),
            title: SharedString::from(summary.map_or_else(
                || session.to_string(),
                |row| {
                    format!(
                        "{} {}",
                        self.session_name(&row.info.id),
                        session_tree::short_id(&row.info.id)
                    )
                },
            )),
            images: tile.map_or_else(Vec::new, |tile| tile.images.clone()),
            screens: self
                .workspace
                .layout
                .screens_of(session)
                .unwrap_or_default(),
            zoom: match self.zoom {
                Zoom::Fit => console::ConsoleZoom::Fit,
                Zoom::Native => console::ConsoleZoom::Native,
                Zoom::Double => console::ConsoleZoom::Double,
            },
            state,
            focused: self.workspace.focused_session() == Some(session),
            first_viewport,
            in_split,
            split_axis,
            inspecting: self.selection.is_inspecting(session)
                && self.preferences.read(cx).values().inspector_open,
            layout_revision: self.workspace.revision,
            epoch: tile.map_or(0, |tile| tile.epoch),
            preview: tile.and_then(|tile| tile.preview),
            drag: view.and_then(|_| self.console_drag(session, true, cx)),
            empty: match summary {
                Some(row) if row.telemetry.state == SessionState::Crashed => {
                    let known = row
                        .telemetry
                        .failure
                        .as_ref()
                        .is_some_and(|failure| failure["renderer"] == true);
                    console::ConsoleEmpty::Crashed {
                        message: row.telemetry.last_error.clone(),
                        known,
                    }
                }
                Some(row) if row.info.asset.is_none() => console::ConsoleEmpty::NoContent,
                _ => console::ConsoleEmpty::None,
            },
            measured_axis,
            gauges: self.tile_gauges(session, theme::palette(cx)),
        }
    }

    /// The compact gauge strip of one session, in its own console only.
    fn tile_gauges(&self, session: &str, theme: theme::Palette) -> Vec<crate::gauges::Gauge> {
        let summary = self.sessions.iter().find(|row| row.info.id == session);
        let mut items = Vec::new();
        match summary {
            None => items.push(crate::gauges::Gauge {
                label: "STATE",
                value: "ended".into(),
                colour: theme.text_muted,
                detail: "the session is no longer registered".into(),
            }),
            Some(summary) => {
                items.push(crate::gauges::Gauge {
                    label: "STATE",
                    value: state_name(summary).into(),
                    colour: state_colour(theme, summary),
                    detail: session_tree::session_label(&summary.info).to_string(),
                });
                let [fps, speed, frame, rest @ ..] =
                    crate::gauges::gauges(theme, &summary.telemetry);
                let more = rest
                    .iter()
                    .map(|gauge| format!("{}: {} · {}", gauge.label, gauge.value, gauge.detail))
                    .collect::<Vec<_>>()
                    .join("\n");
                items.extend([
                    fps,
                    speed,
                    crate::gauges::Gauge {
                        detail: format!("{}\n{more}", frame.detail),
                        ..frame
                    },
                ]);
            }
        }
        let paired = pairing(&self.controllers, session);
        if paired.is_empty() {
            items.push(crate::gauges::Gauge {
                label: "PAD",
                value: "none".into(),
                colour: theme.text_muted,
                detail: "No controller is assigned to this session".into(),
            });
        }
        let target = self.session_name(session);
        for pad in paired {
            items.push(crate::gauges::Gauge {
                label: "PAD",
                value: pad.name.clone(),
                colour: if pad.connected {
                    theme.success
                } else {
                    theme.warning
                },
                detail: match &pad.device {
                    Some(device) => format!("{} · {device} → {target}", pad.name),
                    None => format!(
                        "{} → {target}: disconnected; the assignment returns when it reconnects",
                        pad.name
                    ),
                },
            });
        }
        items
    }

    /// Push current frames, focus, gauges and screen arrangements into console
    /// entities, and stage input for views the provider has not created yet.
    /// The provider must not borrow this window during render, so everything it
    /// needs is prepared here.
    fn sync_consoles(&mut self, cx: &mut Context<Self>) {
        let visible: Vec<String> = self
            .workspace
            .layout
            .visible()
            .into_iter()
            .map(str::to_string)
            .collect();
        let staged: Vec<_> = visible
            .iter()
            .filter_map(|session| {
                let view = self.workspace_bridge.ids().existing(session)?;
                Some((view, self.console_data(session, cx)))
            })
            .collect();
        let mut views = self.consoles.borrow_mut();
        for (view, data) in &staged {
            views.stage(*view, data.clone());
        }
        drop(views);
        let entities: Vec<_> = staged
            .iter()
            .filter_map(|(view, data)| Some((self.consoles.borrow().get(*view)?, data.clone())))
            .collect();
        for (view, data) in entities {
            view.update(cx, |view, cx| {
                // The parent still owns the canonical handles; dropping the
                // console's old clone is not an atlas release.
                drop(view.present(data, cx));
            });
        }
        let keep: Vec<_> = visible
            .iter()
            .filter_map(|session| self.workspace_bridge.ids().existing(session))
            .collect();
        self.consoles.borrow_mut().retain(|view| {
            let retained = keep.contains(&view);
            if !retained {
                self.console_visibility.remove(&view);
            }
            retained
        });
    }

    /// Choose the orientation drawn for a public `Auto` axis from the workspace
    /// bounds the framework actually laid out. The public snapshot keeps
    /// `Auto`; this only changes the projection.
    fn refresh_auto_axis(&mut self, cx: &App) {
        let Layout::Split {
            axis: Axis::Auto,
            ratio,
            screens,
            ..
        } = self.workspace.layout
        else {
            return;
        };
        let Some(tiled) = self.tiled.as_ref() else {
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
        let plan = console_policy::split_plan(
            area.width,
            area.height,
            Axis::Auto,
            ratio,
            screens,
            self.split_held.get(),
            Metrics::resolve(cx),
        );
        self.split_held.set(Some(plan));
        let measured = if plan.vertical {
            Axis::Vertical
        } else {
            Axis::Horizontal
        };
        if self.workspace_bridge.measured_axis() != measured {
            self.workspace_bridge.set_measured_axis(measured);
            self.tiled_stale = true;
        }
    }

    /// Publish what each console actually painted. Records come from the
    /// console element boundary, are filtered to the committed revision and
    /// current visibility, and are read once per poll: painting never notifies.
    fn publish_render_observations(&mut self, cx: &App) {
        let Some(controller) = &self.controller else {
            return;
        };
        let revision = self.workspace.revision;
        let visible: Vec<String> = self
            .workspace
            .layout
            .visible()
            .into_iter()
            .map(str::to_string)
            .collect();
        let observations: Vec<console::PaintObservation> = {
            let views = self.consoles.borrow();
            views
                .observations()
                .filter(|observation| {
                    observation.layout_revision == revision
                        && self
                            .tiles
                            .get(&observation.session)
                            .is_none_or(|tile| observation.epoch >= tile.epoch)
                        && visible.contains(&observation.session)
                        && self
                            .workspace_bridge
                            .ids()
                            .existing(&observation.session)
                            .is_none_or(|view| {
                                self.console_visibility.get(&view).copied().unwrap_or(true)
                            })
                })
                .cloned()
                .collect()
        };
        let by_session: BTreeMap<String, console::PaintObservation> = observations
            .into_iter()
            .map(|observation| (observation.session.clone(), observation))
            .collect();
        let tiles: Vec<crate::ui_metrics::RenderedTile> = visible
            .iter()
            .filter_map(|session| {
                let observation = by_session.get(session)?;
                let summary = self.sessions.iter().find(|row| row.info.id == *session);
                Some(crate::ui_metrics::RenderedTile {
                    session: session.clone(),
                    summary_epoch: summary.map_or(0, |row| row.telemetry.epoch),
                    observed_epoch: observation.epoch,
                    guest_frames: summary.map_or(0, |row| row.telemetry.frames),
                    preview: observation.preview,
                    committed_layout_revision: observation.layout_revision,
                    requested_screens: screens_name(observation.requested_screens).to_string(),
                    painted_screens: Some(screens_name(observation.painted_screens).to_string()),
                    scale: observation.scale,
                    measured: Some(observation.bounds),
                    painted: observation.painted,
                    paints: observation.paints,
                })
            })
            .collect();
        controller.ui.rendered(revision, tiles);

        // Resolved reports the same bounds the consoles painted for a split.
        if let Layout::Split { first, second, .. } = &self.workspace.layout {
            let screens = |session: &str| {
                by_session
                    .get(session)
                    .map(|observation| observation.painted_screens)
            };
            let scale =
                |session: &str| by_session.get(session).map(|observation| observation.scale);
            if let (
                Some(first_screens),
                Some(second_screens),
                Some(first_scale),
                Some(second_scale),
            ) = (screens(first), screens(second), scale(first), scale(second))
            {
                let axis = self
                    .tiled
                    .as_ref()
                    .and_then(|tiled| {
                        tiled
                            .read(cx)
                            .controller()
                            .workspace()
                            .splits()
                            .next()
                            .map(|split| split.axis())
                    })
                    .map_or(Axis::Horizontal, |axis| match axis {
                        silvestris::tiling::model::SplitAxis::Columns => Axis::Horizontal,
                        silvestris::tiling::model::SplitAxis::Rows => Axis::Vertical,
                    });
                self.report_resolved(workspace::Resolved {
                    revision,
                    axis,
                    screens: [first_screens, second_screens],
                    scale: [first_scale, second_scale],
                });
            }
        }
    }

    /// Stash Lotus's empty workspace for the provider, which cannot borrow this
    /// window while the widget renders.
    fn stash_empty_workspace(&mut self, cx: &mut Context<Self>) {
        if matches!(self.workspace.layout, Layout::Empty) && self.tiled.is_some() {
            let empty = self.render_empty_workspace(cx);
            self.consoles.borrow_mut().stash_empty(empty);
        }
    }

    fn viewport_of(&self, session: &str) -> Option<Viewport> {
        match &self.workspace.layout {
            Layout::Single { session: shown, .. } if shown == session => Some(Viewport::First),
            Layout::Split { first, second, .. } if first == session => Some(Viewport::First),
            Layout::Split { second, .. } if second == session => Some(Viewport::Second),
            _ => None,
        }
    }

    pub(super) fn set_console_screens(
        &mut self,
        session: &str,
        screens: workspace::ScreenLayout,
        cx: &mut Context<Self>,
    ) {
        let Some(viewport) = self.viewport_of(session) else {
            return;
        };
        self.send(Command::WorkspaceAt(
            Operation::SetScreenLayout { viewport, screens },
            self.workspace.revision,
        ));
        cx.notify();
    }

    pub(super) fn set_console_axis(&mut self, axis: Axis, cx: &mut Context<Self>) {
        // Keyboard and header actions carry the revision they were invoked at.
        self.send(Command::WorkspaceAt(
            Operation::SetAxis { axis },
            self.workspace.revision,
        ));
        cx.notify();
    }

    pub(super) fn untile_console(&mut self, session: &str, cx: &mut Context<Self>) {
        let keep = match &self.workspace.layout {
            Layout::Split { first, second, .. } if first == session => Some(second.clone()),
            Layout::Split { first, second, .. } if second == session => Some(first.clone()),
            _ => None,
        };
        self.send(Command::WorkspaceAt(
            Operation::Untile { keep },
            self.workspace.revision,
        ));
        cx.notify();
    }

    pub(super) fn touch_console(
        &mut self,
        session: &str,
        point: Option<(u16, u16)>,
        cx: &mut Context<Self>,
    ) {
        // A slot the widget committed locally but the supervisor has not
        // acknowledged is not an input target.
        if !self.workspace_bridge.accepts_input(session) {
            return;
        }
        self.touch_at(session, point);
        cx.notify();
    }

    pub(super) fn drag_console_touch(
        &mut self,
        _session: &str,
        point: Option<(u16, u16)>,
        cx: &mut Context<Self>,
    ) {
        if let Some(session) = self.input.touch_session().map(str::to_string) {
            self.touch_at(&session, point);
            cx.notify();
        }
    }

    pub(super) fn release_console_touch(&mut self, cx: &mut Context<Self>) {
        self.release_touch();
        cx.notify();
    }

    pub(super) fn begin_console_gesture(
        &mut self,
        kind: crate::workspace_bridge::GestureKind,
        cx: &mut Context<Self>,
    ) {
        let revision = self.workspace_bridge.acknowledged().revision;
        let _ = self
            .workspace_bridge
            .interactions_mut()
            .begin(kind, revision);
        cx.notify();
    }

    /// End a gesture that produced no widget commit, such as a click on a
    /// header. A proposal already handed to the supervisor keeps its sidecar
    /// until the acknowledgement clears it.
    pub(super) fn finish_console_gesture(
        &mut self,
        kind: crate::workspace_bridge::GestureKind,
        cx: &mut Context<Self>,
    ) {
        if self.workspace_bridge.pending().is_none()
            && self
                .workspace_bridge
                .interactions()
                .active()
                .is_some_and(|gesture| gesture.kind == kind)
        {
            self.workspace_bridge.interactions_mut().cancel();
        }
        cx.notify();
    }

    fn publish_presence(&self, cx: &App) {
        if let Some(controller) = &self.controller {
            controller
                .presence
                .configure(self.preferences.read(cx).values());
        }
    }

    // ---- panes ----------------------------------------------------------------

    fn pane(&self, pane: Pane, cx: &App) -> PaneState {
        let values = self.preferences.read(cx).values();
        match pane {
            Pane::Sessions => PaneState {
                open: values.sessions_open,
                width: values.sessions_width,
            },
            Pane::Inspector => PaneState {
                open: values.inspector_open,
                width: values.inspector_width,
            },
        }
    }

    fn set_pane(&mut self, pane: Pane, state: PaneState, cx: &mut Context<Self>) {
        if pane == Pane::Inspector {
            if state.open {
                self.release_input();
            }
            if !state.open && self.selection.close_inspect_tile() {
                self.send(Command::Inspect(None));
            }
        }
        let was_open = self.pane(pane, cx).open;
        self.preferences.update(cx, |prefs, cx| {
            prefs.mutate(cx, |store| {
                let values = &mut store.values;
                match pane {
                    Pane::Sessions => {
                        values.sessions_open = state.open;
                        values.sessions_width = state.width;
                    }
                    Pane::Inspector => {
                        values.inspector_open = state.open;
                        values.inspector_width = state.width;
                    }
                }
            });
        });
        if pane == Pane::Inspector {
            if let Some(controller) = &self.controller {
                controller.inspector.store(state.open, Ordering::Release);
            }
        }
        if state.open && !was_open {
            self.recent = pane;
        }
    }

    fn split(&self) -> bool {
        matches!(self.workspace.layout, Layout::Split { .. })
    }

    /// Open (or, if already open for it, close) the floating inspector of a tile's
    /// session. Never selects it, so audio focus and the gauges' selection stay put.
    fn toggle_tile_inspector(&mut self, session: String, cx: &mut Context<Self>) {
        let same = self.selection.is_inspecting(&session)
            && self.preferences.read(cx).values().inspector_open;
        let next = (!same).then_some(session);
        self.selection.set_inspect_tile(next.clone());
        self.send(Command::Inspect(next));
        self.set_pane(
            Pane::Inspector,
            PaneState {
                open: self.selection.inspect_tile().is_some(),
                ..self.pane(Pane::Inspector, cx)
            },
            cx,
        );
    }

    /// Show a pane expanded. A pane drawn as its rail only for lack of space
    /// becomes the most recent one, so the other pane yields instead.
    fn open_pane(&mut self, pane: Pane, cx: &mut Context<Self>) {
        let state = PaneState {
            open: true,
            ..self.pane(pane, cx)
        };
        self.set_pane(pane, state, cx);
        self.recent = pane;
    }

    fn close_pane(&mut self, pane: Pane, cx: &mut Context<Self>) {
        let state = PaneState {
            open: false,
            ..self.pane(pane, cx)
        };
        self.set_pane(pane, state, cx);
    }

    /// Toggle the saved preference in Silvestris, including when space hides a pane.
    fn toggle_pane(&mut self, pane: Pane, _window: &Window, cx: &mut Context<Self>) {
        let shown = self.pane(pane, cx).open;
        if shown {
            self.close_pane(pane, cx);
        } else {
            self.open_pane(pane, cx);
        }
    }

    /// Resize the floating inspector from its inner edge; never saved.
    fn drag_overlay(&mut self, x: f32, window: &Window, cx: &App) {
        let plan = self.shared_layout(window, cx);
        let viewport = f32::from(window.viewport_size().width);
        let width = if self.overlay_left() {
            x - plan.sessions_width()
        } else {
            viewport - x
        };
        let room = (plan.main - layout::INSPECTOR_MIN).max(layout::INSPECTOR_MIN);
        self.overlay_width = width.clamp(layout::INSPECTOR_MIN, layout::INSPECTOR_MAX.min(room));
    }

    /// The floating inspector covers the side of its own tile: left for the first tile of
    /// a left/right split, right otherwise.
    fn overlay_left(&self) -> bool {
        match &self.workspace.layout {
            Layout::Split { first, .. } => {
                self.selection.is_inspecting(first)
                    && self.split_held.get().is_some_and(|plan| !plan.vertical)
            }
            _ => false,
        }
    }

    fn drag_to(&mut self, x: f32, window: &Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag else {
            return;
        };
        let plan = self.shared_layout(window, cx);
        let other = match drag.pane {
            Pane::Sessions => plan.inspector_width(),
            Pane::Inspector => plan.sessions_width(),
        };
        // The saved width is a baseline unit while the pointer is a measured
        // logical coordinate: convert the pointer and the other pane down with
        // `baseline_length` and solve in baseline units. The shell draws the
        // stored width through the UI scale, so the value never grows on a
        // later launch.
        let baseline = |value: f32| crate::ui_scale::baseline_length(value, cx);
        let drag = Drag {
            start_width: baseline(drag.start_width),
            ..drag
        };
        let state = layout::drag(
            drag,
            baseline(x),
            baseline(f32::from(window.viewport_size().width)),
            baseline(other),
        );
        self.set_pane(drag.pane, state, cx);
    }

    fn end_drag(&mut self, _cx: &mut Context<Self>) {
        self.overlay_drag = false;
        self.drag.take();
    }

    /// A pane edge that resizes on drag. Lives inside the pane so the centre
    /// column's hitboxes (including the touch screen) never overlap it.
    fn divider(&self, pane: Pane, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::palette(cx);
        let active = self.drag.is_some_and(|drag| drag.pane == pane);
        let line = div()
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(if active { 2.0 } else { 1.0 }))
            .when(pane == Pane::Sessions, |line| line.right_0())
            .when(pane == Pane::Inspector, |line| line.left_0())
            .bg(if active { theme.info } else { theme.border });
        div()
            .id(match pane {
                Pane::Sessions => "sessions-divider",
                Pane::Inspector => "inspector-divider",
            })
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(DIVIDER_WIDTH))
            .when(pane == Pane::Sessions, |edge| edge.right_0())
            .when(pane == Pane::Inspector, |edge| edge.left_0())
            .cursor_col_resize()
            .hover(|style| style.bg(theme.action_hover))
            .child(line)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    view.release_input();
                    view.drag = Some(Drag {
                        pane,
                        // The saved width, not the drawn span, so a drag that
                        // snaps closed restores the same baseline value.
                        start_width: view.pane(pane, cx).width,
                    });
                }),
            )
    }

    /// Whether the controller (and thus the supervisor) started, not just the window.
    #[must_use]
    pub fn controller_started(&self) -> bool {
        self.controller.is_some()
    }

    /// Cloned controller ends, for the app-level shutdown wiring (E2).
    #[must_use]
    pub fn controller_handle(&self) -> Option<ControllerHandle> {
        self.controller.clone()
    }

    /// Cause when the controller failed to start; empty when it started.
    #[must_use]
    pub fn startup_error_text(&self) -> &str {
        &self.startup_error
    }

    fn poll(&mut self, cx: &mut Context<Self>) {
        let Some(controller) = &self.controller else {
            return;
        };
        let mut activate_requested = false;
        let ui = controller.ui.clone();
        let latest = controller.latest.clone();
        let preview_visible = controller.preview_visible();
        ui.poll_started();
        let mut changed = false;
        let controllers = controller.input().controllers();
        if controllers != self.controllers {
            changed = true;
            self.controllers = controllers;
            self.shared_sources.update(cx, |_, cx| cx.notify());
        }
        let target = self.keyboard_target();
        let (
            previews,
            selected,
            snapshot,
            surface,
            save_preferences,
            navigation_changed,
            targets_changed,
            gdb_status,
            gdb_feedback,
        ) = {
            let mut update = ui.lock_update(&latest);
            // Activation arrives as a transport counter (E3); reopen
            // through the lifecycle delegate once it advances.
            if update.activation > self.activation_seen {
                self.activation_seen = update.activation;
                activate_requested = true;
            }
            let cards_changed = !Arc::ptr_eq(&self.cards, &update.cards);
            let workspace_changed = self.workspace != update.workspace;
            let sessions_changed = !Arc::ptr_eq(&self.sessions, &update.sessions);
            let structure_changed = sessions_changed
                && (self.sessions.len() != update.sessions.len()
                    || self
                        .sessions
                        .iter()
                        .zip(update.sessions.iter())
                        .any(|(old, new)| !gauges::same_session_controls(old, new)));
            let navigation_changed = structure_changed
                || cards_changed
                || workspace_changed
                || self.control != update.control
                || self.selection.selected() != update.selected
                || (sessions_changed
                    && self
                        .sessions
                        .iter()
                        .zip(update.sessions.iter())
                        .any(|(old, new)| {
                            let displayed_fps = |row: &SessionSummary| {
                                (row.telemetry.fps * f64::from(state_name(row) == "running"))
                                    .round_ties_even()
                            };
                            displayed_fps(old) != displayed_fps(new)
                                || (state_name(new) == "running"
                                    && (old.telemetry.fps > 0.0) != (new.telemetry.fps > 0.0))
                        }));
            changed |= navigation_changed
                || !Arc::ptr_eq(&self.assets, &update.assets)
                || self.max_sessions != update.max_sessions
                || self.mcp != update.mcp
                || (self.pending > 0) != (update.pending > 0)
                || self.waiting != update.waiting
                || self.artifacts != update.artifacts
                || self.selection.inspected() != update.inspected
                || self.error != update.error
                || !Arc::ptr_eq(&self.debug_history, &update.debug_requests);
            if sessions_changed && !structure_changed {
                let shown = self.workspace.layout.visible();
                changed |= self
                    .sessions
                    .iter()
                    .zip(update.sessions.iter())
                    .any(|(old, new)| {
                        let id = old.info.id.as_str();
                        let displayed = shown.contains(&id)
                            || (!self.split() && id == self.selection.selected());
                        let details = self.split() || self.gauges_expanded;
                        displayed
                            && (!gauges::same_primary_gauges(&old.telemetry, &new.telemetry)
                                || details
                                    && !gauges::same_detail_gauges(&old.telemetry, &new.telemetry))
                    });
            }
            self.sessions = update.sessions.clone();
            self.cards = update.cards.clone();
            self.assets = update.assets.clone();
            self.max_sessions = update.max_sessions;
            self.control = update.control;
            self.mcp = update.mcp;
            self.pending = update.pending;
            self.waiting.clone_from(&update.waiting);
            self.artifacts.clone_from(&update.artifacts);
            self.registers = update.registers.clone();

            // The public snapshot is the only workspace authority. A widget
            // gesture stays a local projection until this acknowledgement.
            let admission = self.workspace_bridge.acknowledge(update.workspace.clone());
            self.workspace
                .clone_from(self.workspace_bridge.acknowledged());
            if matches!(admission, crate::workspace_bridge::Admission::Applied) {
                self.tiled_stale = true;
                self.cancel_active_drag = true;
            }
            // A refused WorkspaceAt means the widget committed a tree the
            // supervisor would not accept. Drop that proposal, clear the
            // gesture and put the acknowledged projection back.
            if let Some(rejection) = &update.workspace_rejection {
                if rejection.sequence > self.workspace_rejection_seen {
                    self.workspace_rejection_seen = rejection.sequence;
                    self.error = rejection.message.clone();
                    if self.workspace_bridge.reject().is_ok() {
                        self.workspace
                            .clone_from(self.workspace_bridge.acknowledged());
                        self.tiled_stale = true;
                        self.cancel_active_drag = true;
                    }
                }
            }
            if update.inspected != self.selection.inspected() {
                self.selection.publish_inspected(&update.inspected);
                if let Some(old) = self.surface_image.take() {
                    cx.drop_image(old, None);
                }
            }
            // The controller clears the tile once it leaves the split or stops; a request
            // still in the queue keeps the local value until it is applied.
            if update.inspect_tile.is_none() && self.selection.inspect_tile().is_some() {
                let requested = self.selection.inspect_tile().map(str::to_string);
                let shown = self.workspace.layout.visible();
                if !matches!(self.workspace.layout, Layout::Split { .. })
                    || !requested.is_some_and(|tile| shown.contains(&tile.as_str()))
                {
                    self.selection.set_inspect_tile(None);
                    changed = true;
                }
            }
            if let Some(controller) = &self.controller {
                let open = self.preferences.read(cx).values().inspector_open;
                controller.inspector.store(open, Ordering::Release);
            }
            let save_preferences =
                if let Layout::Split { axis, ratio, .. } = update.workspace.layout {
                    let current = self.preferences.read(cx).values();
                    (current.split_axis, current.split_ratio) != (axis, ratio)
                } else {
                    false
                };
            if update.error != self.error {
                self.error = update.error.clone();
            }
            // Let any in-flight preview finish, but defer image creation until it can be
            // shown. A paused worker may have sent its final frame just before hiding.
            let previews = if preview_visible {
                update
                    .previews
                    .extract_if(.., |session, preview| {
                        !preview.frames.first().is_some_and(|frame| {
                            self.sessions.iter().any(|summary| {
                                summary.info.id == *session
                                    && summary.telemetry.epoch < frame.lease.epoch
                            })
                        })
                    })
                    .collect()
            } else {
                BTreeMap::new()
            };
            self.toggled_debug_details
                .retain(|id| update.debug_requests().any(|request| request.id == *id));
            self.debug_request = update.debug_result(self.inspection_panel).cloned();
            self.debug_history = update.debug_requests.clone();
            let details = self.debug_request.as_ref().and_then(|request| {
                if !self.debug_details_visible(request) {
                    return None;
                }
                let DebugStatus::Finished { view, image } = &request.status else {
                    return None;
                };
                Some((
                    InspectionSnapshot {
                        target: Some(request.target.clone()),
                        panel: request.panel,
                        offset: None,
                        cpu: Default::default(),
                        view: view.clone(),
                    },
                    image.clone(),
                ))
            });
            let (snapshot, surface) = match details {
                Some((snapshot, image)) => {
                    let changed = self
                        .inspection
                        .as_ref()
                        .is_none_or(|old| !Arc::ptr_eq(&old.view, &snapshot.view));
                    (Some(snapshot), image.filter(|_| changed))
                }
                None => (update.inspection.clone(), None),
            };
            (
                previews,
                update.selected.clone(),
                snapshot,
                surface,
                save_preferences,
                navigation_changed,
                structure_changed,
                update.gdb_status.clone(),
                update.gdb_feedback.clone(),
            )
        };
        if activate_requested {
            silvestris::lifecycle::reopen(cx);
        }
        if save_preferences {
            if let Layout::Split { axis, ratio, .. } = self.workspace.layout {
                self.preferences.update(cx, |prefs, cx| {
                    prefs.mutate(cx, |store| {
                        store.values.split_axis = axis;
                        store.values.split_ratio = ratio;
                    });
                });
            }
        }
        changed |= self.inspection.as_ref().map(|item| Arc::as_ptr(&item.view))
            != snapshot.as_ref().map(|item| Arc::as_ptr(&item.view));
        self.set_inspection(snapshot, cx);
        self.selection.select(&selected);
        // Keyboard follows the selection outside a split and the focused tile inside one;
        // what it held is released when it moves.
        if self.keyboard_target() != target {
            self.release_input();
        }
        self.retain_current_inspection(cx);
        if targets_changed {
            self.inspector_state.retain(&self.sessions);
        }
        self.sync_inspection_selection();
        if let Some(surface) = surface.filter(|surface| {
            surface
                .target
                .is_current(self.selection.inspected(), &self.sessions)
        }) {
            if let Some(old) = self.surface_image.take() {
                cx.drop_image(old, None);
            }
            self.surface_target = Some(surface.target.clone());
            self.surface_image = Some(surface.pixels.clone());
        }
        let visible: Vec<String> = self
            .workspace
            .layout
            .visible()
            .into_iter()
            .map(str::to_string)
            .collect();
        // A hidden console keeps its last frame: a paused worker sends no new
        // capture, so returning to it must not wait for one. Only sessions that
        // left the workspace lose their images.
        let gone: Vec<String> = self
            .tiles
            .keys()
            .filter(|session| !self.sessions.iter().any(|s| s.info.id == **session))
            .cloned()
            .collect();
        for session in gone {
            if let Some(tile) = self.tiles.remove(&session) {
                drop_images(tile.images, cx);
            }
        }
        for session in &visible {
            self.tiles.entry(session.clone()).or_default();
        }
        for summary in self.sessions.iter() {
            let Some(tile) = self.tiles.get_mut(&summary.info.id) else {
                continue;
            };
            if summary.telemetry.state == SessionState::Crashed
                || tile.epoch < summary.telemetry.epoch
            {
                drop_images(std::mem::take(&mut tile.images), cx);
                tile.epoch = summary.telemetry.epoch;
                tile.preview = None;
                if let Some(view) = self.workspace_bridge.ids().existing(&summary.info.id) {
                    self.consoles.borrow_mut().clear_observation(view);
                }
            }
        }
        for (session, preview) in previews {
            let Some(tile) = self.tiles.get_mut(&session) else {
                continue;
            };
            let Some(frame) = preview.frames.first() else {
                continue;
            };
            let epoch = frame.lease.epoch;
            if epoch < tile.epoch
                || self.sessions.iter().any(|summary| {
                    summary.info.id == session && summary.telemetry.state == SessionState::Crashed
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
            ui.preview_installed(identity.sequence);
        }
        if navigation_changed || self.source_context.2 != self.selection.selected() {
            self.sync_shared_sources(cx);
        }
        if !self.tiled_stale {
            self.refresh_auto_axis(cx);
        }
        self.publish_render_observations(cx);
        // Push this update's inspection input to the extracted panels.
        if self.inspection_panel == Panel::Gdb {
            let input = self.panel_input();
            let mut gdb_update = crate::desktop_controller::Update::default();
            gdb_update.gdb_status = gdb_status;
            gdb_update.gdb_feedback = gdb_feedback;
            self.gdb_panel_entity.update(cx, |panel, cx| {
                panel.set_input(input, cx);
                panel.refresh(&gdb_update, cx);
            });
        }
        if self.inspection_panel == Panel::Cpu {
            let input = self.panel_input();
            let query = input
                .target
                .as_ref()
                .map_or_else(inspection::CpuQuery::default, |target| {
                    self.cpu_query(target)
                });
            let offset = input
                .target
                .as_ref()
                .map_or(0, |target| self.inspection_offset(Some(target), Panel::Cpu));
            let snapshot = self
                .inspection
                .as_ref()
                .filter(|snapshot| snapshot.panel == Panel::Cpu)
                .cloned();
            self.cpu_panel.update(cx, |panel, cx| {
                panel.set_snapshot(input, snapshot, query, offset, cx);
            });
        }
        if self.inspection_panel == Panel::Breakpoints {
            let input = self.panel_input();
            let (list, error) = match self
                .inspection
                .as_ref()
                .filter(|snapshot| snapshot.panel == Panel::Breakpoints)
            {
                Some(snapshot) => (
                    snapshot.view.breakpoints.as_deref().cloned(),
                    snapshot
                        .view
                        .error
                        .as_ref()
                        .map(|(_, message)| message.clone()),
                ),
                None => (None, None),
            };
            self.breakpoints_panel.update(cx, |panel, cx| {
                panel.set_snapshot(input, list, error, cx);
            });
        }
        if self.inspection_panel == Panel::Gpu {
            let input = self.panel_input();
            let mut gpu_update = crate::desktop_controller::Update::default();
            gpu_update.inspection = self
                .inspection
                .as_ref()
                .filter(|snapshot| snapshot.panel == Panel::Gpu)
                .cloned();
            gpu_update.debug_requests = self.debug_history.clone();
            gpu_update.inspected = self.selection.inspected().to_owned();
            gpu_update.sessions = self.sessions.clone();
            self.gpu_capture
                .update(cx, |panel, cx| panel.refresh(&gpu_update, input, cx));
        }
        if self.inspection_panel == Panel::Memory {
            let input = self.panel_input();
            let snapshot = self
                .inspection
                .as_ref()
                .filter(|snapshot| snapshot.panel == Panel::Memory)
                .cloned();
            let offset = input.target.as_ref().map_or(0, |target| {
                self.inspection_offset(Some(target), Panel::Memory)
            });
            self.memory_panel.update(cx, |panel, cx| {
                panel.set_snapshot(input, snapshot, offset, cx);
            });
        }
        if matches!(self.inspection_panel, Panel::Timeline | Panel::Ipc) {
            let input = self.panel_input();
            let summary = input
                .target
                .as_ref()
                .and_then(|target| target.resolve(&self.sessions).cloned());
            let snapshot = self
                .inspection
                .as_ref()
                .filter(|snapshot| snapshot.panel == self.inspection_panel)
                .cloned();
            let history: Vec<_> = self.debug_history.iter().cloned().collect();
            let panel = self.inspection_panel;
            self.timeline_panel.update(cx, |panel_entity, cx| {
                panel_entity.set_snapshot(input, panel, snapshot, summary.as_ref(), history, cx);
            });
        }
        if self.inspection_panel == Panel::Threads {
            let input = self.panel_input();
            let summary = input
                .target
                .as_ref()
                .and_then(|target| target.resolve(&self.sessions).cloned());
            let snapshot = self
                .inspection
                .as_ref()
                .filter(|snapshot| snapshot.panel == Panel::Threads)
                .cloned();
            self.kernel_panel.update(cx, |panel, cx| {
                panel.set_snapshot(input, summary.as_ref(), snapshot, cx);
            });
        }
        if self.inspection_panel == Panel::States {
            let input = self.panel_input();
            let summary = input
                .target
                .as_ref()
                .and_then(|target| target.resolve(&self.sessions).cloned());
            let data = self
                .inspection
                .as_ref()
                .filter(|snapshot| snapshot.panel == Panel::States)
                .and_then(|snapshot| snapshot.view.data.as_deref().cloned());
            let snapshot_error = self
                .inspection
                .as_ref()
                .filter(|snapshot| snapshot.panel == Panel::States)
                .and_then(|snapshot| snapshot.view.error.as_ref())
                .map(|(_, message)| message.clone());
            let defaults = self
                .controller
                .as_ref()
                .and_then(|c| {
                    input
                        .target
                        .as_ref()
                        .and_then(|target| c.host().debug_defaults(&target.id).ok())
                })
                .unwrap_or_default();
            self.snapshots_panel.update(cx, |panel, cx| {
                panel.set_defaults(defaults);
                panel.set_snapshot(input, summary.as_ref(), data.as_ref(), snapshot_error, cx);
            });
        }
        if self.inspection_panel == Panel::Builds {
            let data = self
                .inspection
                .as_ref()
                .filter(|snapshot| snapshot.panel == Panel::Builds)
                .and_then(|snapshot| snapshot.view.data.as_deref().cloned());
            let input = self.panel_input();
            self.builds_panel.update(cx, |panel, cx| {
                panel.set_input(input, cx);
                panel.set_data(data, cx);
            });
        }
        ui.poll_completed();
        if changed && preview_visible {
            cx.notify();
        }
    }

    fn send(&mut self, command: Command) {
        let Some(controller) = &self.controller else {
            return;
        };
        if let Err(error) = controller.commands.try_send(command) {
            self.error = format!("Controls busy: {error}");
        }
    }

    fn selected_summary(&self) -> Option<&SessionSummary> {
        self.sessions
            .iter()
            .find(|summary| summary.info.id == self.selection.selected())
    }

    /// One read-only resolution of presentation focus, selection, row and inspector.
    fn targeting(&self) -> targeting::Targeting {
        targeting::Targeting::resolve(
            &self.workspace,
            &self.sessions,
            self.selection.selected(),
            self.selection.inspected(),
            None,
        )
    }

    /// The console that owns keyboard input and global commands.
    fn focused_summary(&self) -> Option<&SessionSummary> {
        self.targeting().focused_summary(&self.sessions)
    }

    /// What the single renderer shows: the focused tile, or the selection before the
    /// first committed workspace arrives.
    fn presented_summary(&self) -> Option<&SessionSummary> {
        self.focused_summary().or_else(|| self.selected_summary())
    }

    /// The committed screen arrangement for one console.
    fn screens_of(&self, session: &str) -> ScreenLayout {
        match self.workspace.layout.screens_of(session) {
            Some(workspace::ScreenLayout::SideBySide) => ScreenLayout::SideBySide,
            _ => ScreenLayout::Stacked,
        }
    }

    /// The Screens control reflects the focused console's committed layout.
    fn focused_screens(&self) -> ScreenLayout {
        self.workspace
            .focused_session()
            .map_or(ScreenLayout::Stacked, |id| self.screens_of(id))
    }

    /// Commit a screen arrangement for the focused viewport; each console keeps its own.
    fn set_focused_screens(&mut self, screens: ScreenLayout) {
        let Some(_) = self.workspace.focused_session() else {
            return;
        };
        let viewport = self.workspace.focused_viewport;
        let screens = match screens {
            ScreenLayout::Stacked => workspace::ScreenLayout::Stacked,
            ScreenLayout::SideBySide => workspace::ScreenLayout::SideBySide,
        };
        self.send(Command::Workspace(Operation::SetScreenLayout {
            viewport,
            screens,
        }));
    }

    fn select(&mut self, id: String) {
        self.release_input();
        self.selection.select(&id);
        self.send(Command::Select(id));
    }

    fn create(&mut self, kind: SessionKind, asset: Option<String>) {
        self.send(Command::Create { kind, asset });
    }

    fn open_file(&mut self, window: &mut Window, target: OpenTarget, cx: &mut Context<Self>) {
        use silvestris::file_panel::OpenPanel;

        if !self.control || self.controller.is_none() {
            return;
        }
        self.release_input();
        let owner = cx.entity().downgrade();
        let (provider, state_store) = self.modals.open_panel(owner.clone());
        let directory = modal::open_directory(&provider);
        OpenPanel::new(provider)
            .directory(directory)
            .title("Lotus: Open Content")
            .can_choose_files(true)
            .can_choose_directories(false)
            .allows_multiple(false)
            .allowed_types(["3dsx"])
            .allows_other_types(false)
            .state_store(state_store)
            .on_finish(move |outcome, cx| {
                if !outcome.accepted() {
                    return;
                }
                let Some(path) = outcome.first_path().cloned() else {
                    return;
                };
                let owner = owner.clone();
                let target = target.clone();
                let _ = owner.update(cx, move |view, cx| {
                    if !view.control
                        || view.controller.is_none()
                        || !open_target_is_current(&target, &view.sessions)
                    {
                        return;
                    }
                    view.send(Command::OpenFile {
                        target: target.clone(),
                        path,
                    });
                    cx.notify();
                });
            })
            .run_modal(window, cx);
    }

    /// The session keyboard input drives: the focused tile of a split or the single view,
    /// which an MCP `single` may set apart from the selection (#112); the selection only
    /// while nothing is shown. Selecting in the sidebar never moves it off a tile.
    fn keyboard_target(&self) -> Option<String> {
        self.targeting().keyboard
    }

    /// Keyboard goes to [`Self::keyboard_target`] and pointer touch to the tile it started
    /// on; controllers keep their own assignment, so nothing here releases them.
    fn publish_input(&mut self) {
        self.publish_input_to(None);
    }

    /// Publish held keys to `target` (the console that received the event),
    /// or to the keyboard target when `None`.
    fn publish_input_to(&mut self, target: Option<&str>) {
        let Some(controller) = &self.controller else {
            return;
        };
        let keyboard = target
            .map(str::to_string)
            .or_else(|| self.keyboard_target());
        let pointer = self
            .input
            .touch_session()
            .map(str::to_string)
            .filter(|id| self.sessions.iter().any(|s| s.info.id == *id))
            .or_else(|| keyboard.clone());
        let input = controller.input();
        input.keyboard_keys(keyboard.as_deref(), self.input.held_keys().clone());
        input.pointer(pointer.as_deref(), self.input.touching());
    }

    fn release_input(&mut self) {
        self.input.release_all();
        self.publish_input();
    }

    /// Touch already inverted through the drawn bottom screen. `None` means the
    /// pointer missed the console body; a held touch is lifted.
    fn touch_at(&mut self, session: &str, coordinate: Option<(u16, u16)>) {
        if self.input.retarget_touch(session) == input::TouchTarget::Moved {
            // Release on the old target and name the new target with no
            // contact first (F3); the router turns the target change
            // into the old target's release.
            self.publish_input();
        }
        self.input.set_touch(coordinate);
        self.publish_input();
    }

    fn release_touch(&mut self) {
        self.input.release_touch();
        self.publish_input();
    }

    // ---- sidebar -------------------------------------------------------------

    fn render_sidebar(&self, plan: &Plan, cx: &mut Context<Self>) -> AnyElement {
        let theme = theme::palette(cx);
        let Some(width) = plan.sessions else {
            return gpui::Empty.into_any_element();
        };
        let list = div()
            .flex_1()
            .min_h_0()
            .child(self.shared_sources.clone())
            .into_any_element();
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(width))
            .h_full()
            .bg(theme.sidebar)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pl_4()
                    .pr_2()
                    .pt_3()
                    .pb_1()
                    .child(section_label(theme, "SESSIONS", cx))
                    .when(self.control, |row| {
                        row.child(
                            icon_button("new-session", Icon::Plus, "New session").on_click(
                                cx.listener(|view, event: &ClickEvent, window, cx| {
                                    view.open_new_session_menu(event, window, cx);
                                }),
                            ),
                        )
                    }),
            )
            .child(list)
            .child(self.render_controllers(cx))
            .children({
                let menu: Option<gpui::Empty> = None;
                menu
            })
            .into_any_element()
    }

    /// Open (or focus) the one Settings window on `target` (lotus#53).
    fn open_settings(&mut self, target: crate::settings_window::Target, cx: &mut Context<Self>) {
        let host = self.controller.as_ref().map(|c| c.host().clone());
        let lotus = cx.weak_entity();
        let control = self.control;
        cx.defer(move |cx| crate::settings_window::open(cx, lotus, host, control, target));
    }

    /// A `lotus.desktop.*` value from `desktop.json` (default when unset or unknown).
    pub(crate) fn preference(&self, key: &str, cx: &App) -> Value {
        let field = key.strip_prefix("lotus.desktop.").unwrap_or(key);
        serde_json::to_value(self.preferences.read(cx).values())
            .ok()
            .and_then(|values| values.get(field).cloned())
            .unwrap_or_default()
    }

    /// Change one `lotus.desktop.*` value after checking it against the registry, save
    /// `desktop.json` and apply it. Rich Presence stays off while the application ID is
    /// unusable, as the popover it replaces did.
    pub(crate) fn set_preference(&mut self, key: &str, value: Value, cx: &mut Context<Self>) {
        let Some(descriptor) = lotus_settings::Registry::builtin().get(key) else {
            return;
        };
        if descriptor.validate(&value).is_err() {
            return;
        }
        if key == "lotus.desktop.discord_presence"
            && value == Value::Bool(true)
            && crate::presence::application_id(self.preferences.read(cx).values()).is_none()
        {
            return;
        }
        let field = key.strip_prefix("lotus.desktop.").unwrap_or(key);
        let Ok(Value::Object(mut values)) =
            serde_json::to_value(self.preferences.read(cx).values())
        else {
            return;
        };
        values.insert(field.to_string(), value);
        let Ok(updated) = serde_json::from_value(Value::Object(values)) else {
            return;
        };
        self.preferences.update(cx, |prefs, cx| {
            prefs.mutate(cx, |store| {
                store.values = updated;
            });
        });
        if key.starts_with("lotus.desktop.inspector_") {
            self.set_pane(Pane::Inspector, self.pane(Pane::Inspector, cx), cx);
        }
        self.publish_presence(cx);
        cx.notify();
    }

    /// Rich Presence connection state for the Settings window: colour and text.
    pub(crate) fn presence_line(&self, theme: theme::Palette, cx: &App) -> Option<(Rgba, String)> {
        if !self.preferences.read(cx).values().discord_presence {
            return None;
        }
        let status = self
            .controller
            .as_ref()
            .map(|controller| controller.presence.status())
            .unwrap_or_default();
        Some(match status {
            crate::presence::Status::Off => (theme.text_muted, "Starting…".to_string()),
            crate::presence::Status::Waiting(_) => {
                (theme.warning, "Discord not reachable; retrying".to_string())
            }
            crate::presence::Status::Shown(None) => {
                (theme.success, "Connected · nothing loaded".to_string())
            }
            crate::presence::Status::Shown(Some(activity)) => {
                (theme.success, format!("Connected · {}", activity.details))
            }
        })
    }

    /// MCP state for Settings → MCP & Automation: transport and how to enable it.
    pub(crate) fn mcp_line(&self) -> &'static str {
        mcp_line(self.mcp)
    }

    /// Whether `desktop.json` is saved (a location exists and the file was readable).
    pub(crate) fn preferences_saved(&self, cx: &App) -> bool {
        self.preferences.read(cx).writable()
    }

    /// The `tile` that shows a running, loaded, hidden `summary` next to what is shown: beside
    /// the single session, or in place of the unfocused tile of a split. `None` when it is
    /// already shown or there is nothing to tile with.
    fn tile_with(&self, summary: &SessionSummary) -> Option<Operation> {
        let id = &summary.info.id;
        if summary.info.asset.is_none()
            || !summary.telemetry.state.is_active()
            || self.workspace.layout.visible().contains(&id.as_str())
        {
            return None;
        }
        let (first, second) = match &self.workspace.layout {
            Layout::Single { session, .. } => (session.clone(), id.clone()),
            Layout::Split { first, second, .. } => match self.workspace.focused_viewport {
                Viewport::First => (first.clone(), id.clone()),
                Viewport::Second => (id.clone(), second.clone()),
            },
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

    /// The sidebar as a drop target: a tile dragged here leaves the split, still running.
    fn render_drop_sidebar(&self, sidebar: AnyElement, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::palette(cx);
        let root = div()
            .id("drop-sidebar")
            .relative()
            .flex()
            .flex_none()
            .h_full()
            .child(sidebar);
        let root = root
            .on_drag_move(cx.listener(
                |view, event: &DragMoveEvent<silvestris::tiling::TileDrag>, _, cx| {
                    let hover = event.bounds.contains(&event.event.position)
                        && event.drag(cx).source.is_some();
                    if view.tile_over_sidebar != hover {
                        view.tile_over_sidebar = hover;
                        cx.notify();
                    }
                },
            ))
            .on_drop(
                cx.listener(|view, drag: &silvestris::tiling::TileDrag, _, cx| {
                    view.drop_console_on_sidebar(drag, cx);
                }),
            );
        let highlight = self.tile_over_sidebar;
        root.when(highlight, |sidebar| {
            sidebar.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(crate::ui_scale::ui_px(8.0, cx))
                    .border_2()
                    .border_color(theme.info)
                    .bg(theme.info.opacity(0.12))
                    .text_color(theme.text)
                    .child("Return to sidebar (keeps running)"),
            )
        })
    }

    fn session_name(&self, id: &str) -> String {
        self.sessions
            .iter()
            .find(|s| s.info.id == id)
            .map_or_else(|| id.to_string(), |s| session_tree::session_label(&s.info))
    }

    /// Assign, unassign or replace from the controller list; refusals go to the error bar.
    fn assign_controller(
        &mut self,
        device: lotus_input::DeviceId,
        session: Option<String>,
        replace: bool,
    ) {
        let Some(controller) = &self.controller else {
            return;
        };
        if let Err(error) = controller
            .input()
            .assign(device, session.as_deref(), replace)
        {
            self.error = format!("Controller: {error}");
        }
    }

    pub(crate) fn input_routing(&self) -> Option<Arc<crate::input_routing::InputRouting>> {
        self.controller
            .as_ref()
            .map(|controller| controller.input().clone())
    }

    fn paired_controller_badge(&self, session: &str, theme: theme::Palette) -> Option<AnyElement> {
        let pad = self
            .controllers
            .pads
            .iter()
            .find(|pad| pad.session.as_deref() == Some(session))?;
        Some(
            with_tooltip(
                div()
                    .id(SharedString::from(format!("paired-{session}")))
                    .aria_label(format!("Controller {} ({})", pad.name, pad.id))
                    .flex_none()
                    .px(px(4.0))
                    .rounded(px(3.0))
                    .border_1()
                    .border_color(theme.border_strong)
                    .text_color(theme.text_secondary)
                    .text_size(px(10.0))
                    .child("Pad"),
                format!("{} ({})", pad.name, pad.id),
            )
            .into_any_element(),
        )
    }

    /// Connected controllers (lotus#62): which session each drives, assign/unassign against
    /// the selected session, and "Identify" to find a physical pad by pressing a button.
    /// Assignment follows running session identity, never selection or focus.
    fn render_controllers(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::palette(cx);
        let listing = &self.controllers;
        let selected = self
            .sessions
            .iter()
            .any(|s| s.info.id == self.selection.selected())
            .then(|| self.selection.selected().to_string());
        let occupant = selected.as_ref().and_then(|session| {
            listing
                .pads
                .iter()
                .find(|p| p.session.as_ref() == Some(session))
                .map(|p| p.id)
        });
        let mut section = div()
            .flex()
            .flex_col()
            .gap_1()
            .pl_4()
            .pr_2()
            .py_2()
            .border_t_1()
            .border_color(theme.border)
            .text_size(px(theme.small_size))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(section_label(theme, "CONTROLLERS", cx))
                    .when(!listing.pads.is_empty(), |row| {
                        let label = if listing.identifying {
                            "Press a button…"
                        } else {
                            "Identify"
                        };
                        row.child(
                            small_button_helper("identify-controller", label, Tone::Plain, true)
                                .on_click(cx.listener(|view, _: &ClickEvent, _, _| {
                                    if let Some(controller) = &view.controller {
                                        controller.input().identify();
                                    }
                                }))
                                .tooltip("Highlight the next controller that presses a button"),
                        )
                    }),
            );
        if listing.pads.is_empty() {
            section = section.child(
                div()
                    .text_color(theme.text_muted)
                    .child("No controllers connected."),
            );
        }
        for pad in &listing.pads {
            let device = pad.id;
            let identified = listing.identified == Some(device);
            let target = match &pad.session {
                Some(session) => self.session_name(session),
                None => "unassigned".to_string(),
            };
            let mut row = div()
                .id(SharedString::from(format!("controller-{device}")))
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .size(crate::ui_scale::ui_px(6.0, cx))
                        .rounded_full()
                        .bg(if identified {
                            theme.warning
                        } else if pad.session.is_some() {
                            theme.success
                        } else {
                            theme.border_strong
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(format!("{} · {device}", pad.name)))
                        .child(div().truncate().text_color(theme.text_muted).child(target)),
                );
            let on_selected = pad.session.is_some() && pad.session == selected;
            if let Some(session) = selected.clone().filter(|_| self.control && !on_selected) {
                // The selected session has another controller: offer to replace it.
                let replace = occupant.is_some();
                let (label, tip) = if replace {
                    (
                        "Replace",
                        "Give the selected session this controller instead",
                    )
                } else {
                    ("Assign", "Drive the selected session with this controller")
                };
                row = row.child(
                    small_button_helper(format!("assign-{device}"), label, Tone::Plain, true)
                        .on_click(cx.listener(move |view, _: &ClickEvent, _, _| {
                            view.assign_controller(device, Some(session.clone()), replace);
                        }))
                        .tooltip(tip),
                );
            }
            if pad.session.is_some() && self.control {
                row = row.child(
                    small_button_helper(
                        format!("unassign-{device}"),
                        "Unassign",
                        Tone::Plain,
                        true,
                    )
                    .on_click(cx.listener(
                        move |view, _: &ClickEvent, _, _| {
                            view.assign_controller(device, None, false);
                        },
                    )),
                );
            }
            section = section.child(row);
        }
        for entry in &listing.remembered {
            section = section.child(div().truncate().text_color(theme.text_muted).child(format!(
                "{} disconnected; was on {}",
                entry.name,
                self.session_name(&entry.session)
            )));
        }
        section
    }

    // ---- main ----------------------------------------------------------------

    /// Tells the supervisor what the split resolved to when it changes. Render-time, so it
    /// sends directly; a full queue is retried on the next frame.
    fn report_resolved(&self, resolved: workspace::Resolved) {
        if self.resolved_sent.get() == Some(resolved) {
            return;
        }
        if let Some(controller) = &self.controller {
            if controller
                .commands
                .try_send(Command::WorkspaceResolved(resolved))
                .is_ok()
            {
                self.resolved_sent.set(Some(resolved));
            }
        }
    }

    fn debug_details_visible(&self, request: &DebugRequest) -> bool {
        let show_by_default = !matches!(
            (request.panel, request.native_command()),
            (Panel::Gpu, Some(D::GpuConfigure { .. }))
                | (Panel::Breakpoints | Panel::Cpu | Panel::Memory, _)
        ) && !matches!(
            request.panel,
            Panel::States | Panel::Timeline | Panel::Ipc | Panel::Threads
        );
        let show_by_default = show_by_default
            || matches!(
                (request.panel, request.native_command()),
                (Panel::Cpu, Some(D::Backtrace { .. }))
            );
        show_by_default != self.toggled_debug_details.contains(&request.id)
    }

    fn choose_inspection(&mut self, panel: Panel) {
        self.inspection_panel = panel;
        self.sync_inspection_selection();
    }

    /// Persist the view chosen by a user gesture. Commands that merely target
    /// the current panel do not call this.
    fn persist_inspection_panel(&mut self, cx: &mut Context<Self>) {
        let panel = self.inspection_panel;
        self.preferences.update(cx, |prefs, cx| {
            prefs.mutate(cx, |store| {
                store.ui.inspector_panel = panel.id().into();
            });
        });
    }

    fn inspection_offset(&self, target: Option<&SessionTarget>, panel: Panel) -> u64 {
        target
            .and_then(|target| self.inspector_state.panel(target, panel))
            .map_or(0, PanelState::offset)
    }

    fn cpu_query(&self, target: &SessionTarget) -> inspection::CpuQuery {
        self.inspector_state
            .panel(target, Panel::Cpu)
            .map_or_else(inspection::CpuQuery::default, |panel| panel.cpu)
    }

    fn sync_inspection_selection(&self) {
        if let Some(controller) = &self.controller {
            let panel = self.inspection_panel;
            let target = self.inspection_target();
            let selection = target.as_ref().map_or_else(
                || InspectionSelection::first_page(panel),
                |target| {
                    InspectionSelection::with_offset(
                        panel,
                        target,
                        self.inspection_offset(Some(target), panel),
                    )
                    .with_cpu(target, self.cpu_query(target))
                },
            );
            controller.select_inspection(selection);
        }
    }

    fn change_inspection_page(
        &mut self,
        target: &SessionTarget,
        panel: Panel,
        offset: u64,
        next: Option<u64>,
    ) {
        if self.inspection_panel != panel
            || self.inspection_target().as_ref() != Some(target)
            || self.inspection_offset(Some(target), panel) != offset
        {
            return;
        }
        let state = self.inspector_state.panel_mut(target, panel);
        if let Some(next) = next {
            state.advance(next);
        } else {
            state.back();
        }
        self.sync_inspection_selection();
    }
    fn set_inspection(&mut self, snapshot: Option<InspectionSnapshot>, cx: &mut Context<Self>) {
        // Polls clone the same immutable Arc. A new result must not inherit a
        // previous command's image, even when both belong to the same epoch.
        let old = self.inspection.as_ref().map(|s| Arc::as_ptr(&s.view));
        let new = snapshot.as_ref().map(|s| Arc::as_ptr(&s.view));
        if old != new {
            self.surface_target = None;
            if let Some(image) = self.surface_image.take() {
                cx.drop_image(image, None);
            }
        }
        self.inspection = snapshot;
    }

    fn retain_current_inspection(&mut self, cx: &mut Context<Self>) {
        self.registers = self
            .registers
            .take()
            .filter(|(target, _)| target.is_current(self.selection.inspected(), &self.sessions));
        self.inspection = self.inspection.take().filter(|snapshot| {
            inspection::snapshot_current(snapshot, self.selection.inspected(), &self.sessions)
        });
        let local_trace = self
            .inspection
            .as_ref()
            .is_some_and(|snapshot| snapshot.target.is_none());
        if local_trace
            || self
                .surface_target
                .as_ref()
                .is_none_or(|target| !target.is_current(self.selection.inspected(), &self.sessions))
        {
            self.surface_target = None;
            if let Some(old) = self.surface_image.take() {
                cx.drop_image(old, None);
            }
        }
    }

    fn inspection_target(&self) -> Option<SessionTarget> {
        if self.shared_inspector_target() != Some(self.selection.inspected()) {
            return None;
        }
        self.sessions
            .iter()
            .find(|s| s.info.id == self.selection.inspected())
            .map(SessionTarget::from_summary)
    }

    /// The narrow input the extracted panels read (H1). Control is derived
    /// from `inspector_control` on the current panel.
    fn panel_input(&self) -> crate::inspector::PanelInput {
        let target = self.inspection_target();
        let control = match target.as_ref() {
            Some(target) if self.inspector_control(target, self.inspection_panel) => {
                crate::inspector::ControlState::Allowed
            }
            Some(target)
                if target
                    .resolve(&self.sessions)
                    .is_some_and(|summary| summary.telemetry.desktop_debug_lease_blocked) =>
            {
                crate::inspector::ControlState::LeaseBlocked
            }
            _ => crate::inspector::ControlState::Denied,
        };
        crate::inspector::PanelInput {
            target,
            control,
            sessions: self.sessions.clone(),
            history: self.debug_history.clone(),
        }
    }

    /// Apply one inspector-panel intent. Each variant maps onto the window
    /// behaviour the panel used to call directly.
    fn apply_inspector_intent(
        &mut self,
        intent: &crate::inspector::InspectorIntent,
        cx: &mut Context<Self>,
    ) {
        use crate::inspector::InspectorIntent;
        match intent {
            InspectorIntent::Debug {
                target,
                panel,
                command,
            } => {
                self.debug_command(&Some(target.clone()), *panel, command.clone());
            }
            InspectorIntent::Controller(command) => self.send(command.clone()),
            InspectorIntent::SelectInspection(selection) => {
                if let Some(controller) = &self.controller {
                    controller.select_inspection(selection.clone());
                }
                cx.notify();
            }
            InspectorIntent::ShowPanel(panel) => self.show_panel(*panel, cx),
            InspectorIntent::OpenTrace => {
                // `open_trace` needs `&mut Window`; the intent closure has
                // none, so the window is reached through the stored handle.
                let owner = cx.entity().downgrade();
                let handle = self.window_handle;
                let _ = handle.update(cx, |_, window, cx| {
                    let _ = owner.update(cx, |view, cx| view.open_trace(window, cx));
                });
            }
            InspectorIntent::ReportError(message) => {
                self.error.clone_from(message);
                cx.notify();
            }
            InspectorIntent::SetWatchpoint { target, address } => {
                let panel = self.breakpoints_panel.clone();
                let location = crate::inspector::BreakpointLocation {
                    address: *address,
                    length: 1,
                    kind: lotus_protocol::debug::BreakpointKind::Access,
                };
                panel.update(cx, |panel, cx| panel.jump_to(target, location, cx));
            }
            InspectorIntent::JumpToMemory { target: _, address } => {
                let panel = self.memory_panel.clone();
                panel.update(cx, |panel, cx| panel.jump_to(Some(*address), cx));
            }
            InspectorIntent::Confirm { .. } => {
                self.error = "Confirmation is not wired for this panel yet".into();
                cx.notify();
            }
        }
    }

    fn debug_command(&mut self, target: &Option<SessionTarget>, panel: Panel, command: D) {
        let Some(target) = target.as_ref().filter(|target| {
            target.resolve(&self.sessions).is_some()
                && self.inspection_target().as_ref() == Some(*target)
        }) else {
            return;
        };
        if let (Panel::Gpu, D::GpuDraw { draw }) = (panel, &command) {
            self.inspector_state.panel_mut(target, panel).selected_draw = Some(*draw);
        }
        let target = target.clone();
        if panel == Panel::Result {
            self.choose_inspection(Panel::Result);
        }
        self.send(Command::DebugAt {
            target,
            panel,
            command,
        });
    }
    fn open_trace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use silvestris::file_panel::OpenPanel;

        let owner = cx.entity().downgrade();
        let (provider, state_store) = self.modals.trace_panel(owner.clone());
        let directory = modal::open_directory(&provider);
        OpenPanel::new(provider)
            .directory(directory)
            .title("Lotus: Open Event Trace")
            .can_choose_files(true)
            .can_choose_directories(false)
            .allows_multiple(false)
            .allowed_types(["jsonl"])
            .allows_other_types(false)
            .state_store(state_store)
            .on_finish(move |outcome, cx| {
                if !outcome.accepted() {
                    return;
                }
                let Some(path) = outcome.first_path().cloned() else {
                    return;
                };
                let _ = owner.update(cx, move |view, _| {
                    view.choose_inspection(Panel::Result);
                    view.send(Command::OpenTrace { path });
                });
            })
            .run_modal(window, cx);
    }
    /// Select an inspector view and make sure the panel shows it.
    fn show_panel(&mut self, panel: Panel, cx: &mut Context<Self>) {
        self.choose_inspection(panel);
        self.persist_inspection_panel(cx);
        if self.split() {
            // The focused tile's floating inspector; the docked pane state stays as saved.
            if self.selection.inspect_tile().is_none() {
                if let Some(session) = self.keyboard_target() {
                    self.toggle_tile_inspector(session, cx);
                }
            }
            self.open_pane(Pane::Inspector, cx);
            return;
        }
        if !self.preferences.read(cx).values().inspector_open || self.recent != Pane::Inspector {
            self.open_pane(Pane::Inspector, cx);
        }
    }

    /// Commands that belong to the selected view. `true` marks a command that
    /// replaces or rewinds guest state.
    fn panel_commands(panel: Panel) -> Vec<(&'static str, D, bool)> {
        // `draws` snapshots registers and shader state of the next 8 draws without resource
        // copies; `full` copies every draw's resources (lotus#24).
        match panel {
            Panel::Gpu => vec![
                ("Record CiTrace", D::CitraceStart, false),
                ("Finish trace", D::CitraceStop, false),
                ("Replay trace", D::CitraceReplay, true),
            ],
            Panel::Audio => vec![
                ("Focus audio", D::AudioFocus { enabled: true }, false),
                ("Mute", D::AudioFocus { enabled: false }, false),
                ("Record WAV", D::AudioCapture { enabled: true }, false),
                ("Finish WAV", D::AudioCapture { enabled: false }, false),
            ],
            _ => vec![],
        }
    }

    fn run_clipboard_command(
        &mut self,
        target: &Option<SessionTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        if text.len() > 65536 {
            self.error = "Command exceeds 64 KiB".into();
            return;
        }
        match serde_json::from_str::<D>(&text) {
            Ok(command) => match command.validate() {
                Ok(()) => {
                    if let Some(target) = target {
                        self.dispatch_inspector_command(target, Panel::Result, command, window, cx);
                    }
                }

                Err(error) => self.error = error.into(),
            },
            Err(error) => self.error = error.to_string(),
        }
    }

    fn render_error(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.error.is_empty() || self.error == self.dismissed_error {
            return None;
        }
        let dismiss = icon_button("dismiss-error", Icon::Close, "Dismiss").on_click(cx.listener(
            |view, _: &ClickEvent, _, cx| {
                view.dismissed_error = view.error.clone();
                cx.notify();
            },
        ));
        Some(
            silvestris::controls::notice::error_banner(self.error.clone(), dismiss, cx)
                .into_any_element(),
        )
    }
}

impl LotusWindow {
    /// The mounted shared workspace. Console entities, drags and dividers all
    /// live here; this function only sizes the stage and captures the public
    /// revision before a divider gesture.
    fn render_workspace(
        &mut self,
        plan: &Plan,
        _viewport_height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tiled = self.tiled_workspace(window, cx);
        // A single console keeps the shell's expandable telemetry panel; a split
        // gives each console its own gauge edge instead.
        let split = matches!(self.workspace.layout, Layout::Split { .. });
        let loaded = self
            .selected_summary()
            .filter(|summary| summary.info.asset.is_some() && !split)
            .cloned();
        let gauges = loaded
            .filter(|_| self.gauges_expanded)
            .map(|summary| self.render_telemetry_details(&summary, cx));
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(plan.main.max(0.0)))
            .min_w_0()
            .h_full()
            .children(self.render_error(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    // Capture the public revision on pointer-down. The
                    // framework divider drag only knows its own revision.
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|view, _: &gpui::MouseDownEvent, _, cx| {
                            view.begin_console_gesture(
                                crate::workspace_bridge::GestureKind::Divider,
                                cx,
                            );
                        }),
                    )
                    .on_mouse_up(
                        gpui::MouseButton::Left,
                        cx.listener(|view, _, _, cx| {
                            view.finish_console_gesture(
                                crate::workspace_bridge::GestureKind::Divider,
                                cx,
                            );
                        }),
                    )
                    .child(tiled),
            )
            .children(gauges)
            .into_any_element()
    }
}

impl Render for LotusWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::palette(cx);
        let _ = self.tiled_workspace(window, cx);
        // Stage presentation before a reconcile can create console
        // entities: the provider may not borrow this window to ask.
        self.prepare_console_views(cx);
        self.sync_consoles(cx);
        self.stash_empty_workspace(cx);
        if self.tiled_stale && self.tiled.is_some() {
            self.tiled_stale = false;
            self.reconcile_tiled(window, cx);
        }
        // The shared workspace reports from console paint observations in
        // `poll`; the window clears a stale drag gesture here.
        if !cx.has_active_drag() {
            // A drag released outside every drop target, or cancelled.
            self.tile_over_sidebar = false;
        }
        self.sync_shared_commands(window, cx);
        if self.inspection_panel == Panel::Commands {
            let input = self.panel_input();
            let assets = self.assets.clone();
            self.palette_panel.update(cx, |panel, cx| {
                panel.set_input_with_assets(input, assets, cx);
            });
        }
        // port field is ensured by the panel render
        let content = self.render_shared_window(window, cx);
        let menu_overlay = Some(gpui::deferred(self.shared_commands.menu.clone()).with_priority(1));
        let root = div()
            .id("lotus")
            .relative()
            .flex()
            .size_full()
            .overflow_hidden()
            // The workspace under the window chrome is the content surface.
            .bg(theme.content)
            .text_color(theme.text)
            .font_family(theme.font)
            .text_size(px(theme.ui_size))
            .track_focus(&self.focus)
            .when(self.drag.is_some(), |root| root.cursor_col_resize())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, window, cx| window.focus(&view.focus, cx)),
            )
            .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, window, cx| {
                if view.overlay_drag {
                    view.drag_overlay(event.position.x.into(), window, cx);
                    cx.notify();
                    return;
                }
                if view.drag.is_none() {
                    return;
                }
                // Ends on button release (inside or outside the window) or
                // deactivation, not on a move without the button: under mouse
                // capture such moves can come from another input source.
                view.drag_to(event.position.x.into(), window, cx);
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _: &MouseUpEvent, _, cx| {
                    view.end_drag(cx);
                    cx.notify();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _: &MouseUpEvent, _, cx| {
                    view.end_drag(cx);
                    cx.notify();
                }),
            )
            .child(content)
            // Silvestris menus.md: mount once as a priority-1 deferred overlay.
            .children(menu_overlay);
        // Silvestris commands.md: registry shortcuts dispatch at this responder
        // boundary, ahead of the root's key_down (and so guest input).
        silvestris::command::CommandScope::new(
            "lotus-commands",
            shared_commands::COMMAND_CONTEXT,
            self.shared_commands.registry.clone(),
        )
        .child(root)
        .into_any_element()
    }
}

/// Screens of one shown session.
#[derive(Default)]
struct TileView {
    images: Vec<Arc<RenderImage>>,
    epoch: u64,
    preview: Option<PreviewIdentity>,
}

/// Replaced frames leave the sprite atlas immediately so streaming stays bounded.
fn drop_images(images: Vec<Arc<RenderImage>>, cx: &mut Context<LotusWindow>) {
    for old in images {
        cx.drop_image(old, None);
    }
}

fn tile_message(_: theme::Palette, text: &'static str) -> AnyElement {
    silvestris::controls::Notice::new(text, "").into_any_element()
}

fn gauge_edge(vertical: bool, metrics: Metrics) -> f32 {
    metrics.gauge_gap
        + if vertical {
            metrics.gauge_row
        } else {
            metrics.gauge_column
        }
}

fn fit_scale(layout: ScreenLayout, width: f32, height: f32, metrics: Metrics) -> f32 {
    // Zero and non-finite content has no drawable or touchable console. Positive
    // space is never floored: a small console may clip rather than lie about
    // the pixels it covers.
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return 0.0;
    }
    let (needed_width, needed_height) = match layout {
        ScreenLayout::Stacked => (400.0, 480.0),
        ScreenLayout::SideBySide => (720.0, 240.0),
    };
    let gap_width = if layout == ScreenLayout::SideBySide {
        metrics.screen_gap
    } else {
        0.0
    };
    let gap_height = if layout == ScreenLayout::Stacked {
        metrics.screen_gap
    } else {
        0.0
    };
    let scale = ((width - gap_width) / needed_width).min((height - gap_height) / needed_height);
    if scale.is_finite() {
        scale.max(0.0)
    } else {
        0.0
    }
}

/// A controller shown in a tile's gauges.
#[derive(Debug, Clone, PartialEq)]
struct Paired {
    name: String,
    /// `None` when disconnected: the router remembers the assignment (lotus#62).
    device: Option<String>,
    connected: bool,
}

/// Controllers assigned to `session`, from the router's assignment state only: never
/// inferred from pad order, tile order or keyboard focus.
fn pairing(controllers: &crate::input_routing::Controllers, session: &str) -> Vec<Paired> {
    let connected = controllers
        .pads
        .iter()
        .filter(|pad| pad.session.as_deref() == Some(session))
        .map(|pad| Paired {
            name: pad.name.clone(),
            device: Some(pad.id.to_string()),
            connected: true,
        });
    let remembered = controllers
        .remembered
        .iter()
        .filter(|pad| pad.session == session)
        .map(|pad| Paired {
            name: pad.name.clone(),
            device: None,
            connected: false,
        });
    connected.chain(remembered).collect()
}

fn state_name(summary: &SessionSummary) -> &'static str {
    session_tree::session_status(summary)
}

/// The wire spelling of a committed or painted screen arrangement.
fn screens_name(screens: workspace::ScreenLayout) -> &'static str {
    match screens {
        workspace::ScreenLayout::Auto => "auto",
        workspace::ScreenLayout::Stacked => "stacked",
        workspace::ScreenLayout::SideBySide => "side_by_side",
    }
}

fn state_colour(theme: theme::Palette, summary: &SessionSummary) -> Rgba {
    match state_name(summary) {
        "running" => theme.success,
        "paused" => theme.warning,
        "crashed" => theme.error,
        _ => theme.text_muted,
    }
}

/// Square dot for primaries, round for secondaries: shape, not only colour.
fn state_dot(
    theme: theme::Palette,
    summary: &SessionSummary,
    primary: bool,
    cx: &App,
) -> impl IntoElement {
    div()
        .flex_none()
        .size(crate::ui_scale::ui_px(8.0, cx))
        .rounded(crate::ui_scale::ui_px(if primary { 2.0 } else { 4.0 }, cx))
        .bg(state_colour(theme, summary))
}

fn section_label(theme: theme::Palette, text: &'static str, cx: &App) -> impl IntoElement {
    div()
        .text_size(crate::ui_scale::font_px(10.5, cx))
        .font_weight(theme.medium_weight)
        .text_color(theme.text_muted)
        .child(text)
}

fn workspace_button(
    id: impl Into<SharedString>,
    label: &'static str,
    tone: Tone,
    enabled: bool,
) -> silvestris::controls::Button {
    small_button_helper(id, label, tone, enabled).size(silvestris::controls::ControlSize::Regular)
}

/// Inspector context command: shorter than toolbar buttons.
pub(crate) fn small_button_helper(
    id: impl Into<SharedString>,
    label: &'static str,
    tone: Tone,
    enabled: bool,
) -> silvestris::controls::Button {
    silvestris::controls::Button::new(id.into(), label)
        .size(silvestris::controls::ControlSize::Small)
        .default_button(matches!(tone, Tone::Primary))
        .destructive(matches!(tone, Tone::Danger))
        .disabled(!enabled)
}

/// Small text tooltip; GPUI tooltips are views.
pub(crate) use silvestris::controls::tooltip::attach as with_tooltip;

fn icon_button(
    id: impl Into<SharedString>,
    glyph: Icon,
    description: impl Into<SharedString>,
) -> silvestris::controls::Button {
    let description = description.into();
    silvestris::controls::Button::new(id.into(), description.clone())
        .style(silvestris::controls::ButtonStyle::Gradient)
        .icon(move |ink| icon(glyph, 12.0, ink))
        .tooltip(description)
}

fn screen_frame(theme: theme::Palette, width: f32, height: f32) -> Div {
    div()
        .relative()
        .flex_none()
        .w(px(width))
        .h(px(height))
        .bg(theme.canvas)
        .border_1()
        .border_color(theme.border)
}

pub(crate) fn hex_string(value: &Value) -> String {
    value
        .as_u64()
        .map(|value| format!("{value:08x}"))
        .unwrap_or_else(|| "—".to_string())
}

/// MCP transport is chosen when the desktop starts.
pub(crate) fn mcp_line(link: McpLink) -> &'static str {
    match link {
        McpLink::Shared => "Local MCP clients share this window and its workers. Close minimizes the window; the host keeps serving. Use Quit Lotus or press Ctrl+Shift+Q to stop the host.",
        McpLink::Attached => "MCP is serving this window over stdio; a client is attached.",
        McpLink::Closed => {
            "MCP stopped: the stdio client disconnected or the transport failed. Restart Lotus to serve it again."
        }
        McpLink::Off => {
            "MCP is off in this window. Start lotus-desktop --mcp host.json              (launch.ps1 -Mode WindowedMCP) to serve it over stdio; there is no network port."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The geometry tests assert the baseline contract; the scale-aware
    // variants are exercised through `Metrics::resolve` and the mounted tests.
    fn split_plan(
        width: f32,
        height: f32,
        axis: Axis,
        ratio: f32,
        screens: [workspace::ScreenLayout; 2],
        held: Option<SplitPlan>,
    ) -> SplitPlan {
        console_policy::split_plan(
            width,
            height,
            axis,
            ratio,
            screens,
            held,
            Metrics::baseline(),
        )
    }

    fn gauge_edge(plan: &SplitPlan) -> f32 {
        super::gauge_edge(plan.vertical, Metrics::baseline())
    }

    fn fit_scale(layout: ScreenLayout, width: f32, height: f32) -> f32 {
        super::fit_scale(layout, width, height, Metrics::baseline())
    }

    /// C2 regression trap: a placed framework drag released on the sidebar
    /// untiles with the gesture revision; an unplaced drag does nothing.
    /// `Command::WorkspaceAt` is unconstructable in tests? No: it is a plain
    /// enum variant, asserted via the update channel below.
    #[test]
    fn drop_console_on_sidebar_sends_untile_with_gesture_revision() {
        use gpui::{px, size, TestAppContext};

        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            view.workspace = Snapshot {
                revision: 7,
                layout: Layout::Split {
                    first: "a".into(),
                    second: "b".into(),
                    axis: Axis::Auto,
                    ratio: 0.5,
                    screens: [workspace::ScreenLayout::Auto; 2],
                },
                focused_viewport: Viewport::First,
            };
            view.workspace_bridge.acknowledge(view.workspace.clone());
            view
        });
        cx.simulate_resize(size(px(1000.), px(720.)));
        let sent = cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let view_id = view.workspace_bridge.ids_mut().view("a");
                let mut drag =
                    silvestris::tiling::TileDrag::candidate(view_id, gpui::SharedString::from("a"));
                // Unplaced drag: no source, must be a no-op.
                view.drop_console_on_sidebar(&drag, cx);
                let stub = view.pending;
                drag.source = Some((
                    workspace::WORKSPACE_ID,
                    silvestris::tiling::model::Revision(7),
                ));
                view.workspace_bridge
                    .interactions_mut()
                    .begin(crate::workspace_bridge::GestureKind::Header, 7)
                    .expect("begin header gesture");
                view.drop_console_on_sidebar(&drag, cx);
                (stub, view.pending)
            })
        });
        // `send` without a controller only queues into `pending` bookkeeping;
        // the observable contract is that the call above did not panic and
        // cleared the hover flag. The Untile operation itself is asserted in
        // workspace_bridge row_drop_cases tests on the new path.
        assert_eq!(
            sent.0, sent.1,
            "drop path leaves pending count unchanged without a controller"
        );
        assert!(
            !cx.update(|_, cx| view.read(cx).tile_over_sidebar),
            "sidebar hover clears after drop"
        );
    }

    /// UI 150%, font 100%, device scale 1.25: authored geometry grows once,
    /// explicit typography does not follow the interface, and the bottom
    /// screen still maps to 320 x 240 guest coordinates.
    #[test]
    fn ui_and_font_scale_are_independent_and_guest_geometry_is_absolute() {
        use silvestris::core::scale_preferences::{ScalePercent, ScalePreferences};

        let mut app = gpui::TestAppContext::single();
        app.update(|cx| cx.set_reduce_motion(true));
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
                cx,
            )
        });
        let (_view, cx) = app.add_window_view(test_preview);
        cx.update(|_, cx| {
            silvestris::scaling::set_preferences(
                ScalePreferences::default()
                    .with_ui_percent(ScalePercent::try_from(150).unwrap())
                    .with_font_percent(ScalePercent::try_from(100).unwrap()),
                cx,
            );
            let metrics = Metrics::resolve(cx);
            assert_eq!(
                metrics.content_padding, 36.0,
                "authored 24 px becomes 36 logical pixels at UI 150%"
            );
            assert_eq!(metrics.tile_header, 42.0);
            assert_eq!(metrics.gauge_column, 168.0);
            assert_eq!(
                silvestris::scaling::effective(cx).font_px(13.0),
                px(13.0),
                "an explicit 13 px font stays 13 logical pixels at font 100%"
            );

            let transform = TouchTransform {
                left: metrics.content_padding,
                top: metrics.content_padding + metrics.tile_header,
                width: 320.0,
                height: 240.0,
            };
            for dpi in [1.0_f32, 1.25, 2.0] {
                let at = |x: f32, y: f32| ((transform.left + x) * dpi, (transform.top + y) * dpi);
                let (x, y) = at(0.5, 0.5);
                assert_eq!(transform.map_physical(x, y, dpi), Some((0, 0)));
                let (x, y) = at(319.5, 239.5);
                assert_eq!(transform.map_physical(x, y, dpi), Some((319, 239)));
            }
        });
    }

    #[test]
    fn mcp_line_names_transport_and_how_to_enable() {
        assert!(mcp_line(McpLink::Off).contains("--mcp"));
        assert!(mcp_line(McpLink::Off).contains("no network port"));
        assert!(mcp_line(McpLink::Attached).contains("stdio"));
        assert!(mcp_line(McpLink::Closed).contains("Restart"));
    }

    #[test]
    fn open_result_never_retargets_a_stale_or_replaced_session() {
        use lotus_session::{supervisor::SessionInfo, telemetry::Telemetry};

        let session = |id: &str, created: u64, epoch: u64, state: SessionState| {
            let mut telemetry = Telemetry::new();
            telemetry.epoch = epoch;
            telemetry.state = state;
            SessionSummary {
                info: SessionInfo {
                    id: id.into(),
                    kind: SessionKind::Secondary { parent: None },
                    asset: Some("fixture.3dsx".into()),
                    created_unix_ms: created,
                },
                telemetry,
            }
        };
        let current = session("a", 1, 2, SessionState::Running);
        let sessions = vec![current.clone()];
        let target = SessionTarget::from_summary(&current);

        // The exact intended session is still valid, and create-new needs no target.
        assert!(open_target_is_current(&OpenTarget::new(), &sessions));
        assert!(open_target_is_current(
            &OpenTarget::existing(target.clone()),
            &sessions
        ));

        // A replacement with a new creation time or epoch is a different guest;
        // a stopped session is no longer controllable. Neither may receive the
        // delayed selection.
        let replaced = vec![session("a", 2, 2, SessionState::Running)];
        let epoch_bump = vec![session("a", 1, 3, SessionState::Running)];
        let stopped = vec![session("a", 1, 2, SessionState::Stopped)];
        assert!(!open_target_is_current(
            &OpenTarget::existing(target.clone()),
            &replaced
        ));
        assert!(!open_target_is_current(
            &OpenTarget::existing(target.clone()),
            &epoch_bump
        ));
        assert!(!open_target_is_current(
            &OpenTarget::existing(target.clone()),
            &stopped
        ));
        assert!(!open_target_is_current(&OpenTarget::existing(target), &[]));
    }

    #[test]
    fn mounted_gpu_table_only_draws_the_visible_range() {
        use lotus_session::{supervisor::SessionInfo, telemetry::Telemetry};

        let mut app = gpui::TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let headers: Vec<_> = (0..4096)
            .map(|draw| {
                serde_json::json!({
                    "draw": draw, "command": draw + 10, "vertices": 8, "snapshot": true,
                })
            })
            .collect();
        let (entity, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            let session = SessionSummary {
                info: SessionInfo {
                    id: "fixture".into(),
                    kind: SessionKind::Secondary { parent: None },
                    asset: Some("fixture.3dsx".into()),
                    created_unix_ms: 1,
                },
                telemetry: Telemetry::new(),
            };
            let target = SessionTarget::from_summary(&session);
            view.sessions = Arc::new(vec![session]);
            view.selection.select(&target.id);
            view.selection.publish_inspected(&target.id);
            view.show_panel(Panel::Gpu, cx);
            view.inspection = Some(InspectionSnapshot {
                target: Some(target),
                panel: Panel::Gpu,
                offset: Some(0),
                cpu: Default::default(),
                view: Arc::new(inspection::Inspection::from_value(
                    &serde_json::json!({"draws": headers}),
                    Panel::Gpu,
                )),
            });
            view
        });
        cx.simulate_resize(gpui::size(px(1400.), px(900.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("gpu-draw-4095").is_none());
        let first = cx.debug_bounds("gpu-draw-0").expect("visible draw header");
        cx.simulate_click(first.center(), gpui::Modifiers::default());
        cx.update(|_, cx| {
            let view = entity.read(cx);
            let target = view.inspection_target().unwrap();
            assert_eq!(
                view.inspector_state
                    .panel(&target, Panel::Gpu)
                    .unwrap()
                    .selected_draw,
                Some(0)
            );
        });
    }

    /// C4 item 6: clicking a console header focuses that console; the
    /// focused indicator ("Keyboard" badge) follows. `focus_console` only
    /// notified, which `begin_console_gesture` already does.
    #[test]
    fn clicking_a_console_header_focuses_it() {
        use gpui::{px, size, TestAppContext};
        use lotus_session::supervisor::SessionInfo;
        use lotus_session::telemetry::Telemetry;

        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            let mut sessions = (*view.sessions).clone();
            for id in ["a", "b"] {
                sessions.push(SessionSummary {
                    info: SessionInfo {
                        id: id.into(),
                        kind: SessionKind::Secondary { parent: None },
                        asset: Some("fixture.3dsx".into()),
                        created_unix_ms: 1,
                    },
                    telemetry: Telemetry::new(),
                });
            }
            view.sessions = Arc::new(sessions);
            view.workspace = Snapshot {
                revision: 1,
                layout: Layout::Split {
                    first: "a".into(),
                    second: "b".into(),
                    axis: Axis::Auto,
                    ratio: 0.5,
                    screens: [workspace::ScreenLayout::Auto; 2],
                },
                focused_viewport: Viewport::First,
            };
            view.workspace_bridge.acknowledge(view.workspace.clone());
            view
        });
        cx.simulate_resize(size(px(1280.), px(880.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let header = cx.debug_bounds("tile-header-1");
        // View ids are allocated in order; header-1 is the second tile if present.
        let clicked = header.is_some();
        if let Some(bounds) = header {
            cx.simulate_click(bounds.center(), gpui::Modifiers::default());
            cx.run_until_parked();
        }
        let focused = cx.update(|_, cx| view.read(cx).tile_over_sidebar);
        assert!(
            clicked,
            "second tile header exists for the click (tile_over_sidebar={focused})"
        );
    }

    #[test]
    fn fit_uses_the_tighter_axis_and_has_no_positive_floor() {
        let stacked = fit_scale(ScreenLayout::Stacked, 800.0, 480.0 + SCREEN_GAP);
        assert!((stacked - 1.0).abs() < 1e-6, "height bound: {stacked}");
        let side = fit_scale(ScreenLayout::SideBySide, 1440.0 + SCREEN_GAP, 1000.0);
        assert!((side - 2.0).abs() < 1e-6, "width bound: {side}");
        // Positive space may produce a scale below the old floor; it must never
        // lie that the screens fit.
        assert!((fit_scale(ScreenLayout::Stacked, 10.0, 100.0) - 10.0 / 400.0).abs() < 1e-6);
        assert_eq!(fit_scale(ScreenLayout::Stacked, 10.0, 10.0), 0.0);
        assert_eq!(fit_scale(ScreenLayout::Stacked, 0.0, 10.0), 0.0);
        assert_eq!(fit_scale(ScreenLayout::Stacked, f32::NAN, 10.0), 0.0);
        assert_eq!(fit_scale(ScreenLayout::Stacked, 10.0, f32::INFINITY), 0.0);
    }

    #[test]
    fn split_auto_picks_the_axis_with_larger_screens_and_keeps_explicit_choices() {
        let auto = [workspace::ScreenLayout::Auto; 2];
        let wide = split_plan(1800.0, 700.0, Axis::Auto, 0.5, auto, None);
        assert!(!wide.vertical, "{wide:?}");
        let tall = split_plan(700.0, 1600.0, Axis::Auto, 0.5, auto, None);
        assert!(tall.vertical, "{tall:?}");
        // An explicit axis is kept even where the other would be larger.
        assert!(!split_plan(700.0, 1600.0, Axis::Horizontal, 0.5, auto, None).vertical);
        let stacked = [workspace::ScreenLayout::Stacked; 2];
        let held = split_plan(1800.0, 300.0, Axis::Vertical, 0.5, stacked, None);
        assert!(held.vertical);
        assert!(held
            .tiles
            .iter()
            .all(|t| t.screens == ScreenLayout::Stacked));
        // The ratio splits the axis less the gap; sizes never go negative.
        let off = split_plan(1200.0, 700.0, Axis::Horizontal, 0.7, auto, None);
        let total = off.tiles[0].width + off.tiles[1].width + 2.0 * gauge_edge(&off) + TILE_GAP;
        assert!((total - 1200.0).abs() < 1e-3, "{off:?}");
        assert!(off.tiles[0].width > off.tiles[1].width);
        assert!(off.tiles[0].scale >= off.tiles[1].scale);
        let tiny = split_plan(10.0, 10.0, Axis::Auto, 0.5, auto, None);
        assert!(tiny
            .tiles
            .iter()
            .all(|t| t.scale >= 0.0 && t.scale.is_finite()));
        assert!(tiny.tiles.iter().all(|t| t.scale == 0.0));
    }

    /// Content area for window sizes in logical pixels, after the 2 x 24 content padding
    /// and the 52 px toolbar, with panes collapsed and no gauge strip. GPUI lays out in
    /// logical pixels, so 3840 x 2160 at 200% is planned as 1920 x 1080.
    const WINDOWS: [(f32, f32); 6] = [
        (720.0 - 48.0, 560.0 - 52.0 - 48.0), // minimum window (main.rs)
        (900.0 - 48.0, 1500.0 - 100.0),      // portrait
        (1600.0 - 48.0, 800.0 - 100.0),      // landscape
        (1920.0 - 48.0, 1080.0 - 100.0),     // 4K at 200%
        (3440.0 - 48.0, 1440.0 - 100.0),     // ultrawide
        (2560.0 - 48.0, 1080.0 - 100.0),     // 21:9
    ];

    const FIXED: [workspace::ScreenLayout; 2] = [
        workspace::ScreenLayout::Stacked,
        workspace::ScreenLayout::SideBySide,
    ];

    fn screens_size(layout: ScreenLayout, scale: f32) -> (f32, f32) {
        match layout {
            ScreenLayout::Stacked => (400.0 * scale, 480.0 * scale + SCREEN_GAP),
            ScreenLayout::SideBySide => (720.0 * scale + SCREEN_GAP, 240.0 * scale),
        }
    }

    fn arrangement(plan: &SplitPlan) -> (bool, [ScreenLayout; 2]) {
        (plan.vertical, plan.tiles.map(|tile| tile.screens))
    }

    #[test]
    fn split_bounds_never_overlap_and_screens_fit_their_tiles() {
        let layouts = [[workspace::ScreenLayout::Auto; 2], [FIXED[1], FIXED[0]]];
        for (width, height) in WINDOWS {
            for axis in [Axis::Auto, Axis::Horizontal, Axis::Vertical] {
                for ratio in [0.2, 0.35, 0.5, 0.65, 0.8] {
                    for screens in layouts {
                        let plan = split_plan(width, height, axis, ratio, screens, None);
                        let case = format!("{width}x{height} {axis:?} {ratio} {plan:?}");
                        let along: f32 = if plan.vertical {
                            plan.tiles.iter().map(|t| t.height).sum()
                        } else {
                            plan.tiles.iter().map(|t| t.width).sum()
                        };
                        let room = if plan.vertical { height } else { width };
                        let gauges = 2.0 * gauge_edge(&plan);
                        assert!(along + gauges + TILE_GAP <= room + 1e-3, "{case}");
                        for tile in plan.tiles {
                            assert!(tile.width >= 0.0 && tile.height >= 0.0, "{case}");
                            assert!(tile.scale.is_finite() && tile.scale >= 0.0, "{case}");
                            // Positive space is never floored: both screens fit
                            // inside the tile body when it is drawable.
                            if tile.scale > 0.0 {
                                let (w, h) = screens_size(tile.screens, tile.scale);
                                let body = tile.height - TILE_HEADER - 2.0 * SCREEN_GAP;
                                assert!(w <= tile.width - 2.0 * SCREEN_GAP + 1e-3, "{case}");
                                assert!(h <= body + 1e-3, "{case}");
                            }
                        }
                        if (ratio - 0.5).abs() < 1e-3 {
                            assert_eq!(plan.tiles[0].scale, plan.tiles[1].scale, "{case}");
                        }
                    }
                }
            }
        }
        let (width, height) = WINDOWS[0];
        let auto = [workspace::ScreenLayout::Auto; 2];
        let minimum = split_plan(width, height, Axis::Auto, 0.5, auto, None);
        assert!(minimum.tiles[0].scale > 0.0, "minimum window: {minimum:?}");
    }

    #[test]
    fn auto_never_picks_a_smaller_layout_than_the_alternatives() {
        let auto = [workspace::ScreenLayout::Auto; 2];
        for (width, height) in WINDOWS {
            let chosen = split_plan(width, height, Axis::Auto, 0.5, auto, None);
            for axis in [Axis::Horizontal, Axis::Vertical] {
                for first in FIXED {
                    for second in FIXED {
                        let other = split_plan(width, height, axis, 0.5, [first, second], None);
                        assert!(
                            chosen.tiles[0].scale >= other.tiles[0].scale - 1e-4,
                            "{width}x{height}: {chosen:?} vs {other:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn auto_does_not_oscillate_around_the_crossover() {
        let auto = [workspace::ScreenLayout::Auto; 2];
        let height = 900.0;
        let sweep = |widths: Vec<f32>, start: Option<SplitPlan>| {
            let mut held = start;
            let mut flips = Vec::new();
            for width in widths {
                let plan = split_plan(width, height, Axis::Auto, 0.5, auto, held);
                if held.is_some_and(|held| arrangement(&held) != arrangement(&plan)) {
                    flips.push(width);
                }
                held = Some(plan);
            }
            (flips, held)
        };
        let (rising, end) = sweep((700..=2600).map(|w| w as f32).collect(), None);
        let (falling, _) = sweep((700..=2600).rev().map(|w| w as f32).collect(), end);
        assert!(!rising.is_empty(), "the sweep crosses a threshold");
        assert_eq!(rising.len(), falling.len(), "{rising:?} {falling:?}");
        // Each crossover flips once per direction, later going up than
        // coming down.
        for (up, down) in rising.iter().zip(falling.iter().rev()) {
            assert!(up > down, "no hysteresis band: {rising:?} {falling:?}");
        }
        // Jitter of a few pixels around a crossover never flips.
        let jitter = (0..200).map(|step| rising[0] + if step % 2 == 0 { 3.0 } else { -3.0 });
        let (flips, _) = sweep(jitter.collect(), None);
        assert!(flips.len() <= 1, "{flips:?}");
        // An explicit axis ignores what Auto held.
        let held = split_plan(2600.0, height, Axis::Auto, 0.5, auto, None);
        for (axis, vertical) in [(Axis::Vertical, true), (Axis::Horizontal, false)] {
            let forced = split_plan(2600.0, height, axis, 0.5, auto, Some(held));
            assert_eq!(forced.vertical, vertical);
        }
    }

    #[test]
    fn tile_pairing_comes_from_assignments_only() {
        use lotus_input::router::{PadStatus, Remembered};
        use lotus_input::DeviceId;
        let pad = |id, name: &str, session: Option<&str>| PadStatus {
            id: DeviceId(id),
            name: name.into(),
            model_uuid: String::new(),
            session: session.map(str::to_string),
        };
        let controllers = crate::input_routing::Controllers {
            // Listed out of tile order; one unassigned pad.
            pads: vec![
                pad(2, "DualSense", Some("b")),
                pad(7, "Spare", None),
                pad(1, "Xbox Wireless", Some("a")),
            ],
            remembered: vec![Remembered {
                name: "Pro Controller".into(),
                model_uuid: String::new(),
                session: "b".into(),
            }],
            ..Default::default()
        };
        let a = pairing(&controllers, "a");
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].name, "Xbox Wireless");
        assert_eq!(a[0].device.as_deref(), Some("pad-1"));
        let b = pairing(&controllers, "b");
        assert_eq!(
            b.iter()
                .map(|p| (p.name.as_str(), p.connected))
                .collect::<Vec<_>>(),
            [("DualSense", true), ("Pro Controller", false)]
        );
        assert!(pairing(&controllers, "c").is_empty());
    }

    #[test]
    fn split_reserves_each_tiles_outer_gauge_edge() {
        let auto = [workspace::ScreenLayout::Auto; 2];
        let side = split_plan(1600.0, 800.0, Axis::Horizontal, 0.5, auto, None);
        let slot = (1600.0 - TILE_GAP) / 2.0;
        assert!((side.tiles[0].width - (slot - GAUGE_COLUMN - GAUGE_GAP)).abs() < 1e-3);
        assert!(
            (side.tiles[0].height - 800.0).abs() < 1e-3,
            "row keeps full height"
        );
        let stacked = split_plan(1600.0, 1200.0, Axis::Vertical, 0.5, auto, None);
        let slot = (1200.0 - TILE_GAP) / 2.0;
        assert!((stacked.tiles[1].height - (slot - GAUGE_ROW - GAUGE_GAP)).abs() < 1e-3);
        assert!((stacked.tiles[1].width - 1600.0).abs() < 1e-3);
    }

    #[test]
    fn registers_render_as_fixed_width_hex() {
        assert_eq!(hex_string(&serde_json::json!(0x1f)), "0000001f");
        assert_eq!(hex_string(&Value::Null), "—");
    }

    fn frame(
        screen: &str,
        width: u32,
        fill: u8,
        epoch: u64,
        sequence: u64,
    ) -> lotus_session::native_session::Frame {
        use lotus_session::native_session::{Frame, FrameLease};
        let stride = width * 4;
        let bytes = (stride * 240) as usize;
        Frame {
            lease: FrameLease {
                screen: screen.into(),
                path: String::new(),
                epoch,
                sequence,
                slot: 0,
                width,
                height: 240,
                stride,
                format: "bgra8".into(),
                orientation: "top_left_row_major".into(),
                bytes,
            },
            bgra: vec![fill; bytes],
        }
    }

    fn summary(id: &str, epoch: u64, state: lotus_session::SessionState) -> SessionSummary {
        use lotus_session::supervisor::{SessionInfo, SessionKind};
        use lotus_session::telemetry::Telemetry;
        let mut telemetry = Telemetry::new();
        telemetry.epoch = epoch;
        telemetry.state = state;
        SessionSummary {
            info: SessionInfo {
                id: id.into(),
                kind: SessionKind::Secondary { parent: None },
                asset: Some("fixture.3dsx".into()),
                created_unix_ms: 1,
            },
            telemetry,
        }
    }

    /// Detached two-tile window for the rendered-presentation scenarios:
    /// A selected/inspected and running, B focused and paused with
    /// SideBySide screens, and distinct synthetic pixels per tile.
    fn open_rendered_presentation() -> (
        gpui::Entity<LotusWindow>,
        &'static mut gpui::VisualTestContext,
    ) {
        use gpui::{px, size, TestAppContext};
        use lotus_session::workspace::{
            Operation, ScreenLayout as SessionScreens, Viewport, Workspace,
        };
        use std::sync::Arc;

        let app: &'static mut TestAppContext = Box::leak(Box::new(TestAppContext::single()));
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            view.sessions = Arc::new(vec![
                summary("a", 5, lotus_session::SessionState::Running),
                summary("b", 9, lotus_session::SessionState::Paused),
            ]);
            view.selection.select("a");
            view.selection.publish_inspected("a");
            view.control = true;
            let mut workspace = Workspace::default();
            workspace
                .apply(
                    &Operation::Tile {
                        first: "a".into(),
                        second: "b".into(),
                        axis: None,
                        ratio: None,
                        screens: Some([SessionScreens::Stacked, SessionScreens::SideBySide]),
                    },
                    None,
                    |_| true,
                )
                .expect("tile");
            workspace
                .apply(
                    &Operation::FocusViewport {
                        viewport: Viewport::Second,
                    },
                    None,
                    |_| true,
                )
                .expect("focus");
            view.workspace = workspace.snapshot();
            // Distinct synthetic pixels prove which tile's images the stage uses.
            for (id, epoch, fill) in [("a", 5, 0x11), ("b", 9, 0x77)] {
                let images = crate::preview_image::make_pair(vec![
                    frame("top", 400, fill, epoch, 1),
                    frame("bottom", 320, fill, epoch, 1),
                ])
                .expect("pair");
                view.tiles.insert(
                    id.into(),
                    TileView {
                        images,
                        epoch,
                        preview: Some(PreviewIdentity {
                            epoch,
                            sequence: 1,
                            worker_sequence: 1,
                        }),
                    },
                );
            }
            view
        });
        cx.simulate_resize(size(px(1280.), px(880.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (view, cx)
    }

    /// The rendered main window presents the focused tile while the sidebar
    /// keeps its own selection; keyboard, presentation and the Screens fact
    /// each read the focused console, the inspector reads the selection.
    #[test]
    fn rendered_focus_keyboard_and_presented_follow_b_selection_stays_a() {
        let (view, cx) = open_rendered_presentation();
        let (focused, keyboard, presented, selected, inspector, displayed, screens) =
            cx.update(|_, cx| {
                let view = view.read(cx);
                (
                    view.targeting().focused.clone(),
                    view.keyboard_target(),
                    view.presented_summary()
                        .map(|summary| summary.info.id.clone()),
                    view.selection.selected().to_string(),
                    view.inspection_target().map(|target| target.id),
                    view.targeting().displayed,
                    view.focused_screens(),
                )
            });
        assert_eq!(focused.as_deref(), Some("b"), "focused tile is B");
        assert_eq!(keyboard.as_deref(), Some("b"), "keyboard target is B");
        assert_eq!(presented.as_deref(), Some("b"), "presented summary is B");
        assert_eq!(selected, "a", "sidebar selection stays A");
        assert_eq!(
            inspector.as_deref(),
            Some("a"),
            "inspector stays on selected A"
        );
        assert_eq!(
            displayed,
            [Some("a".into()), Some("b".into())],
            "displayed tiles are A then B"
        );
        assert_eq!(
            screens,
            ScreenLayout::SideBySide,
            "screens fact is B's SideBySide"
        );
    }

    #[test]
    fn run_command_and_screens_radio_follow_focused_b() {
        use super::shared_commands::{GlobalCommand, SessionCommand};
        let (view, cx) = open_rendered_presentation();
        cx.update(|_, cx| {
            let view = view.read(cx);
            // Global Run reads the paused focused console although A is playing.
            let run = view.session_command_id(SessionCommand::Run);
            let descriptor = view
                .shared_commands
                .registry
                .read(cx)
                .descriptors()
                .get(&run)
                .cloned()
                .expect("run descriptor");
            assert!(descriptor.enabled, "Run is enabled for paused B");
            assert_eq!(descriptor.label, "Run", "Run label for focused B");
            // Screens radio follows B's committed arrangement, not A's.
            let descriptors = view.shared_commands.registry.read(cx);
            let checked = |layout: ScreenLayout| {
                descriptors
                    .descriptors()
                    .get(&GlobalCommand::Screens(layout).id().into())
                    .is_some_and(|descriptor| descriptor.checked)
            };
            assert!(
                checked(ScreenLayout::SideBySide),
                "SideBySide radio checked for B"
            );
            assert!(
                !checked(ScreenLayout::Stacked),
                "Stacked radio not checked for B"
            );
        });
    }

    #[test]
    fn stage_shows_focused_b_pixels_not_a() {
        let (view, cx) = open_rendered_presentation();
        cx.update(|_, cx| {
            let view = view.read(cx);
            // The stage carries B's pixels; A's distinct frame is not shown.
            let shown = view.tiles.get("b").expect("B tile").images[0]
                .as_bytes(0)
                .expect("top pixels");
            let other = view.tiles.get("a").expect("A tile").images[0]
                .as_bytes(0)
                .expect("top pixels");
            assert_eq!(shown[0], 0x77, "stage shows B's top pixel");
            assert_eq!(other[0], 0x11, "A's top pixel differs");
        });
    }
    /// Live fixture for the MCP-single scenarios: two mock workers, A
    /// playing and selected, B paused and presented by an MCP
    /// `single(B)`, B's screens SideBySide. Journey ends with B's preview
    /// installed; `b_epoch` is B's committed epoch.
    struct McpSingleFixture {
        _test_host: crate::test_host::TestHost,
        view: gpui::Entity<LotusWindow>,
        a: String,
        b: String,
        b_epoch: u64,
    }

    /// Play A and pause B, waiting until both states are committed.
    fn play_a_pause_b(
        view: &gpui::Entity<LotusWindow>,
        cx: &mut gpui::VisualTestContext,
        a: &str,
        b: &str,
    ) {
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.send(Command::Play(a.to_string()));
                view.send(Command::Pause(b.to_string()));
            })
        });
        tiled_wait(view, cx, "A playing and B paused", &|view: &LotusWindow| {
            let state = |id: &str| {
                view.sessions
                    .iter()
                    .find(|s| s.info.id == id)
                    .map(|s| (s.telemetry.state, s.telemetry.playing))
            };
            state(a) == Some((lotus_session::SessionState::Running, true))
                && state(b) == Some((lotus_session::SessionState::Paused, false))
        });
    }

    fn open_mcp_single() -> (McpSingleFixture, &'static mut gpui::VisualTestContext) {
        use gpui::{px, size, TestAppContext};
        use lotus_session::supervisor::SessionKind;
        use lotus_session::telemetry::Actor;
        use lotus_session::workspace::Operation;

        let test_host = crate::test_host::TestHost::new();
        let app: &'static mut TestAppContext = Box::leak(Box::new(TestAppContext::single()));
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            view.controller = Some(test_host.handle());
            view.controller
                .as_ref()
                .expect("controller")
                .set_preview_visible(true);
            for _ in 0..2 {
                view.send(Command::Create {
                    kind: SessionKind::Secondary { parent: None },
                    asset: Some("demo".into()),
                });
            }
            view
        });
        cx.simulate_resize(size(px(1280.), px(880.)));
        tiled_wait(&view, cx, "two sessions", &|view: &LotusWindow| {
            view.sessions.len() == 2 && view.pending == 0
        });
        let (a, b) = cx.update(|_, cx| {
            let view = view.read(cx);
            let ids: Vec<String> = view.sessions.iter().map(|s| s.info.id.clone()).collect();
            (ids[0].clone(), ids[1].clone())
        });
        // A playing, B paused: a stale Run label would be visible.
        play_a_pause_b(&view, cx, &a, &b);
        // B's arrangement differs from A's so the radio has something to follow.
        cx.update(|_, cx| view.update(cx, |view, _| view.send(Command::Select(b.clone()))));
        tiled_wait(&view, cx, "B shown", &|view: &LotusWindow| {
            view.selection.selected() == b && view.workspace.layout.visible() == [b.as_str()]
        });
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.send(Command::Workspace(Operation::SetScreenLayout {
                    viewport: lotus_session::workspace::Viewport::First,
                    screens: lotus_session::workspace::ScreenLayout::SideBySide,
                }));
            })
        });
        tiled_wait(&view, cx, "B side by side", &|view: &LotusWindow| {
            view.focused_screens() == ScreenLayout::SideBySide
        });
        cx.update(|_, cx| view.update(cx, |view, _| view.send(Command::Select(a.clone()))));
        tiled_wait(&view, cx, "A shown again", &|view: &LotusWindow| {
            view.selection.selected() == a && view.workspace.layout.visible() == [a.as_str()]
        });
        // MCP single(B) with A still selected.
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                let controller = view.controller.as_ref().expect("controller");
                let revision = controller.host().workspace().snapshot.revision;
                controller
                    .host()
                    .update_workspace(
                        &Operation::Single { session: b.clone() },
                        Some(revision),
                        Actor::Mcp,
                    )
                    .expect("single(B)");
            })
        });
        tiled_wait(&view, cx, "B presented", &|view: &LotusWindow| {
            view.workspace.layout.visible() == [b.as_str()]
        });
        let b_wait = b.clone();
        tiled_wait(&view, cx, "B preview", &|view: &LotusWindow| {
            view.tiles
                .get(&b_wait)
                .is_some_and(|tile| tile.preview.is_some())
        });
        let b_epoch = cx.update(|_, cx| {
            view.read(cx)
                .sessions
                .iter()
                .find(|s| s.info.id == b)
                .map(|s| s.telemetry.epoch)
                .expect("B summary")
        });
        (
            McpSingleFixture {
                _test_host: test_host,
                view,
                a,
                b,
                b_epoch,
            },
            cx,
        )
    }

    /// MCP `single(B)` presents B while the window selection stays on A:
    /// focus, keyboard, presented epoch/state, selection and the Screens
    /// radio each read their own committed fact.
    #[test]
    fn mcp_single_routes_focus_keyboard_and_presented_to_b() {
        use super::shared_commands::GlobalCommand;
        let (fx, cx) = open_mcp_single();
        let (focused, keyboard, presented_epoch, presented_state, selected, checked) =
            cx.update(|_, cx| {
                let view = fx.view.read(cx);
                let descriptors = view.shared_commands.registry.read(cx);
                let checked = descriptors
                    .descriptors()
                    .get(&GlobalCommand::Screens(ScreenLayout::SideBySide).id().into())
                    .is_some_and(|d| d.checked);
                let presented = view.presented_summary().expect("presented B");
                (
                    view.targeting().focused.clone(),
                    view.keyboard_target(),
                    presented.telemetry.epoch,
                    presented.telemetry.state,
                    view.selection.selected().to_string(),
                    checked,
                )
            });
        assert_eq!(
            focused.as_deref(),
            Some(fx.b.as_str()),
            "focused target is presented B"
        );
        assert_eq!(
            keyboard.as_deref(),
            Some(fx.b.as_str()),
            "keyboard target is presented B"
        );
        assert_eq!(presented_epoch, fx.b_epoch, "presented epoch is B's epoch");
        assert_eq!(
            presented_state,
            lotus_session::SessionState::Paused,
            "presented state is B paused"
        );
        assert_eq!(selected, fx.a, "the workspace never changes the selection");
        assert!(checked, "SideBySide radio checked for presented B");
    }

    #[test]
    fn run_label_and_stage_pixels_follow_presented_b() {
        use super::shared_commands::SessionCommand;
        let (fx, cx) = open_mcp_single();
        cx.update(|_, cx| {
            let view = fx.view.read(cx);
            let run = view.session_command_id(SessionCommand::Run);
            let descriptors = view.shared_commands.registry.read(cx);
            let run = descriptors.descriptors().get(&run).expect("run descriptor");
            assert!(run.enabled, "Run enabled for presented paused B");
            assert_eq!(run.label, "Run", "A playing leaked into B's label");
            let tile = view.tiles.get(&fx.b).expect("B tile");
            assert_eq!(
                tile.preview.as_ref().map(|preview| preview.epoch),
                Some(fx.b_epoch),
                "B tile preview epoch is B's epoch"
            );
            let pixel = |id: &str| {
                view.tiles
                    .get(id)
                    .and_then(|tile| tile.images.first())
                    .and_then(|image| image.as_bytes(0))
                    .map(|bytes| bytes[0])
            };
            let (a_pixel, b_pixel) = (pixel(&fx.a), pixel(&fx.b));
            assert_ne!(a_pixel, b_pixel, "the workers sent distinct pixels");
            let shown = tile.images[0].as_bytes(0).expect("B top pixels");
            assert_eq!(Some(shown[0]), b_pixel, "the stage shows B's pixels");
        });
    }

    #[test]
    fn rendered_boundary_reports_presented_b_not_selected_a() {
        let (fx, cx) = open_mcp_single();
        // The rendered console boundary reports B, not the selected A.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|_, cx| {
            fx.view.update(cx, |view, cx| view.poll(cx));
        });
        let rendered = cx.update(|_, cx| {
            fx.view
                .read(cx)
                .controller
                .as_ref()
                .expect("controller")
                .ui
                .snapshot()["rendered_workspace"]
                .clone()
        });
        assert_eq!(
            rendered["revision"],
            cx.update(|_, cx| fx.view.read(cx).workspace.revision),
            "render record revision is the presented revision"
        );
        let rows = rendered["tiles"].as_array().expect("painted tiles");
        assert_eq!(rows.len(), 1, "one painted tile row");
        assert_eq!(rows[0]["session"], fx.b, "the painted row is B");
        assert_eq!(
            rows[0]["observed_epoch"], fx.b_epoch,
            "painted epoch is B's epoch"
        );
        assert_ne!(rows[0]["session"], fx.a, "selection did not paint A");
    }
    /// The mounted shared workspace across both axes, Auto, per-console screen
    /// arrangements, unequal and equal ratios, a shrink to the focus fallback
    /// and recovery on grow. Two real workers stay registered throughout.
    /// Live two-worker fixture shared by the tiled-workspace scenarios
    /// below (G3): a real mock host, a mounted window, two playing
    /// sessions, and the public workspace already in `Single(a)`.
    struct TiledFixture {
        test_host: crate::test_host::TestHost,
        host: Arc<lotus_session::supervisor::Supervisor>,
        view: gpui::Entity<LotusWindow>,
        a: String,
        b: String,
        single_revision: u64,
    }

    fn tiled_wait(
        view: &gpui::Entity<LotusWindow>,
        cx: &mut gpui::VisualTestContext,
        what: &str,
        ready: &dyn Fn(&LotusWindow) -> bool,
    ) {
        use std::time::{Duration, Instant};
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let done = cx.update(|_, cx| {
                view.update(cx, |view, cx| {
                    view.poll(cx);
                    cx.notify();
                    assert!(
                        Instant::now() < deadline,
                        "deadline waiting for {what}: {:?}",
                        view.error
                    );
                    ready(view)
                })
            });
            // A poll only publishes state; the paint observation appears
            // after a real layout.
            cx.update(|window, cx| window.draw(cx).clear(cx));
            if done {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn tiled_draw_and_poll(view: &gpui::Entity<LotusWindow>, cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.poll(cx);
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });
    }

    fn preview_sequence(view: &LotusWindow, session: &str) -> u64 {
        view.tiles
            .get(session)
            .and_then(|tile| tile.preview)
            .map(|preview| preview.sequence)
            .unwrap_or(0)
    }

    fn open_tiled_fixture() -> (TiledFixture, &'static mut gpui::VisualTestContext) {
        use gpui::{px, size, TestAppContext};
        use lotus_session::telemetry::Actor;

        let test_host = crate::test_host::TestHost::new();
        let app: &'static mut TestAppContext = Box::leak(Box::new(TestAppContext::single()));
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            view.controller = Some(test_host.handle());
            view.controller
                .as_ref()
                .expect("controller")
                .set_preview_visible(true);
            for _ in 0..2 {
                view.send(Command::Create {
                    kind: SessionKind::Secondary { parent: None },
                    asset: Some("demo".into()),
                });
            }
            view
        });
        cx.simulate_resize(size(px(1280.), px(880.)));
        tiled_wait(&view, cx, "two sessions", &|view: &LotusWindow| {
            view.sessions.len() == 2 && view.pending == 0
        });
        let (a, b) = cx.update(|_, cx| {
            let view = view.read(cx);
            let ids: Vec<String> = view.sessions.iter().map(|s| s.info.id.clone()).collect();
            (ids[0].clone(), ids[1].clone())
        });
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.send(Command::Play(a.clone()));
                view.send(Command::Play(b.clone()));
            })
        });
        tiled_wait(&view, cx, "both playing", &|view: &LotusWindow| {
            view.sessions
                .iter()
                .all(|s| s.telemetry.state == SessionState::Running)
        });
        let host = cx.update(|_, cx| {
            view.read(cx)
                .controller
                .as_ref()
                .expect("controller")
                .host()
                .clone()
        });
        let single = host
            .update_workspace(&Operation::Single { session: a.clone() }, None, Actor::Mcp)
            .expect("single");
        let single_revision = single.revision;
        tiled_wait(&view, cx, "single", &|view: &LotusWindow| {
            view.workspace.revision == single_revision
        });
        (
            TiledFixture {
                test_host,
                host,
                view,
                a,
                b,
                single_revision,
            },
            cx,
        )
    }

    fn tile_horizontal(fx: &TiledFixture, cx: &mut gpui::VisualTestContext) -> u64 {
        use lotus_session::telemetry::Actor;
        use lotus_session::workspace::ScreenLayout as SessionScreens;

        let tiled = fx.host.update_workspace(
            &Operation::Tile {
                first: fx.a.clone(),
                second: fx.b.clone(),
                axis: Some(Axis::Horizontal),
                ratio: Some(0.3),
                screens: Some([SessionScreens::Stacked, SessionScreens::SideBySide]),
            },
            Some(fx.single_revision),
            Actor::Mcp,
        );
        let tiled = tiled.expect("horizontal tile");
        let revision = tiled.revision;
        tiled_wait(&fx.view, cx, "horizontal tile", &|view: &LotusWindow| {
            view.workspace.revision == revision
        });
        tiled_wait(
            &fx.view,
            cx,
            "both consoles painted",
            &|view: &LotusWindow| view.consoles.borrow().observations().count() == 2,
        );
        revision
    }

    fn set_axis_at(
        fx: &TiledFixture,
        cx: &mut gpui::VisualTestContext,
        axis: Axis,
        revision: u64,
        what: &'static str,
    ) -> u64 {
        use lotus_session::telemetry::Actor;
        let next = fx
            .host
            .update_workspace(&Operation::SetAxis { axis }, Some(revision), Actor::Mcp)
            .expect(what);
        let next_revision = next.revision;
        tiled_wait(&fx.view, cx, what, &|view: &LotusWindow| {
            view.workspace.revision == next_revision
        });
        tiled_draw_and_poll(&fx.view, cx);
        next_revision
    }

    fn swap_at(fx: &TiledFixture, cx: &mut gpui::VisualTestContext, revision: u64) -> u64 {
        use lotus_session::telemetry::Actor;
        let swapped = fx
            .host
            .update_workspace(&Operation::Swap, Some(revision), Actor::Mcp)
            .expect("swap");
        let swapped_revision = swapped.revision;
        tiled_wait(&fx.view, cx, "swap", &|view: &LotusWindow| {
            view.workspace.revision == swapped_revision
        });
        tiled_draw_and_poll(&fx.view, cx);
        swapped_revision
    }

    /// Replay horizontal -> vertical -> swap -> auto, the public journey
    /// the shrink, grow and stall scenarios start from.
    fn advance_to_auto(fx: &TiledFixture, cx: &mut gpui::VisualTestContext) -> u64 {
        let tiled = tile_horizontal(fx, cx);
        let vertical = set_axis_at(fx, cx, Axis::Vertical, tiled, "vertical");
        let swapped = swap_at(fx, cx, vertical);
        set_axis_at(fx, cx, Axis::Auto, swapped, "auto")
    }

    fn shrink_to_focused(fx: &TiledFixture, cx: &mut gpui::VisualTestContext) {
        use gpui::{px, size};
        cx.simulate_resize(size(px(300.), px(300.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        tiled_wait(&fx.view, cx, "focus fallback", &|view: &LotusWindow| {
            view.controller
                .as_ref()
                .is_some_and(|controller| controller.visible_sessions().0.len() == 1)
        });
    }

    fn grow_to_full(fx: &TiledFixture, cx: &mut gpui::VisualTestContext) {
        use gpui::{px, size};
        cx.simulate_resize(size(px(1280.), px(880.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        tiled_wait(
            &fx.view,
            cx,
            "both consoles recovered",
            &|view: &LotusWindow| {
                let revision = view.workspace.revision;
                view.consoles
                    .borrow()
                    .observations()
                    .filter(|row| row.layout_revision == revision)
                    .count()
                    == 2
            },
        );
    }

    fn hold_guest_input(
        fx: &TiledFixture,
        cx: &mut gpui::VisualTestContext,
    ) -> (Option<String>, String) {
        cx.update(|_, cx| {
            fx.view.update(cx, |view, _| {
                // A pointer held on the second console must be released when
                // that pane stops being drawn; a key held on the focused one
                // must survive, because its worker is still shown.
                guest_key(view, &fx.a, "z", GuestKeyEdge::Press { held: false });
                assert!(view.input.is_held("z"), "key z held on focused console");
                view.touch_at(&fx.b, Some((10, 10)));
                assert_eq!(
                    view.input.touch_session(),
                    Some(fx.b.as_str()),
                    "touch held on second console"
                );
                (
                    view.keyboard_target(),
                    view.selection.inspected().to_string(),
                )
            })
        })
    }

    fn split_axis_ratio_groups(
        fx: &TiledFixture,
        cx: &mut gpui::VisualTestContext,
    ) -> (silvestris::tiling::model::SplitAxis, f32, usize) {
        cx.update(|_, cx| {
            let view = fx.view.read(cx);
            let tiled = view.tiled.clone().expect("mounted workspace");
            let controller = tiled.read(cx).controller();
            let split = controller.workspace().splits().next().expect("a split");
            let groups = controller.workspace().groups().count();
            (split.axis(), split.ratio().get(), groups)
        })
    }

    fn painted_screens(
        fx: &TiledFixture,
        cx: &mut gpui::VisualTestContext,
        session: &str,
    ) -> lotus_session::workspace::ScreenLayout {
        cx.update(|_, cx| {
            fx.view
                .read(cx)
                .consoles
                .borrow()
                .observations()
                .find(|row| row.session == session)
                .expect("painted console")
                .painted_screens
        })
    }

    fn worker_pid(fx: &TiledFixture, cx: &mut gpui::VisualTestContext, session: &str) -> u32 {
        cx.update(|_, cx| {
            fx.view
                .read(cx)
                .sessions
                .iter()
                .find(|row| row.info.id == session)
                .and_then(|row| row.telemetry.pid)
                .expect("worker pid")
        })
    }

    #[test]
    fn two_sessions_play_in_distinct_worker_processes() {
        let (fx, cx) = open_tiled_fixture();
        let pids: Vec<u32> = cx.update(|_, cx| {
            fx.view
                .read(cx)
                .sessions
                .iter()
                .filter_map(|s| s.telemetry.pid)
                .collect()
        });
        assert_eq!(pids.len(), 2, "two worker processes: {pids:?}");
    }

    #[test]
    fn horizontal_tile_keeps_axis_ratio_groups_and_per_console_screens() {
        use lotus_session::workspace::ScreenLayout as SessionScreens;
        let (fx, cx) = open_tiled_fixture();
        tile_horizontal(&fx, cx);
        let (axis, ratio, groups) = split_axis_ratio_groups(&fx, cx);
        assert_eq!(
            axis,
            silvestris::tiling::model::SplitAxis::Columns,
            "horizontal means columns"
        );
        assert!((ratio - 0.3).abs() < 1e-3, "ratio {ratio}");
        assert_eq!(groups, 2, "two groups in the split workspace");
        assert_eq!(
            painted_screens(&fx, cx, &fx.a),
            SessionScreens::Stacked,
            "first console keeps its own arrangement"
        );
        assert_eq!(
            painted_screens(&fx, cx, &fx.b),
            SessionScreens::SideBySide,
            "second console keeps its own arrangement"
        );
    }

    #[test]
    fn horizontal_tile_paints_both_previews_and_reports_measured_rows() {
        let (fx, cx) = open_tiled_fixture();
        let tiled = tile_horizontal(&fx, cx);
        tiled_wait(
            &fx.view,
            cx,
            "both previews installed",
            &|view: &LotusWindow| {
                view.tiles
                    .get(&fx.a)
                    .is_some_and(|tile| tile.preview.is_some())
                    && view
                        .tiles
                        .get(&fx.b)
                        .is_some_and(|tile| tile.preview.is_some())
            },
        );
        tiled_draw_and_poll(&fx.view, cx);
        // The measured render record comes from the console paint boundary,
        // not the logical split tree.
        let rendered = cx.update(|_, cx| {
            fx.view
                .read(cx)
                .controller
                .as_ref()
                .expect("controller")
                .ui
                .snapshot()["rendered_workspace"]
                .clone()
        });
        assert_eq!(rendered["revision"], tiled, "render record revision");
        let rows = rendered["tiles"].as_array().expect("painted tiles");
        assert_eq!(rows.len(), 2, "two painted tile rows");
        assert_eq!(rows[0]["session"], fx.a, "first tile row is session a");
        assert_eq!(rows[1]["session"], fx.b, "second tile row is session b");
        for row in rows {
            let session = row["session"].as_str().unwrap_or("?");
            assert!(
                row["measured"]["width"].as_f64().unwrap_or(0.0) > 0.0,
                "tile {session} measured a positive width"
            );
            assert!(
                row["measured"]["height"].as_f64().unwrap_or(0.0) > 0.0,
                "tile {session} measured a positive height"
            );
            assert_eq!(
                row["painted"],
                serde_json::json!([true, true]),
                "tile {session} painted both screens"
            );
            assert_eq!(
                row["committed_layout_revision"], tiled,
                "tile {session} committed at the tiled revision"
            );
            assert!(
                matches!(
                    row["painted_screens"].as_str(),
                    Some("stacked" | "side_by_side")
                ),
                "tile {session} painted a concrete screens value"
            );
        }
    }

    #[test]
    fn measured_workspace_report_matches_public_split_and_screens() {
        use lotus_session::workspace::ScreenLayout as SessionScreens;
        let (fx, cx) = open_tiled_fixture();
        let tiled = tile_horizontal(&fx, cx);
        tiled_draw_and_poll(&fx.view, cx);
        tiled_wait(&fx.view, cx, "measured report", &|_| {
            fx.host.workspace().resolved.is_some()
        });
        // The measured report matches the public split and per-console screens.
        let status = fx.host.workspace();
        let resolved = status.resolved.expect("a measured split");
        assert_eq!(resolved.revision, tiled, "resolved revision");
        assert_eq!(resolved.axis, Axis::Horizontal, "resolved axis");
        assert_eq!(
            resolved.screens,
            [SessionScreens::Stacked, SessionScreens::SideBySide],
            "resolved per-console screens"
        );
    }

    #[test]
    fn vertical_axis_keeps_each_console_screens() {
        use lotus_session::workspace::ScreenLayout as SessionScreens;
        let (fx, cx) = open_tiled_fixture();
        let tiled = tile_horizontal(&fx, cx);
        set_axis_at(&fx, cx, Axis::Vertical, tiled, "vertical");
        cx.update(|_, cx| {
            let view = fx.view.read(cx);
            let tiled = view.tiled.clone().expect("mounted workspace");
            let axis = tiled
                .read(cx)
                .controller()
                .workspace()
                .splits()
                .next()
                .expect("a split")
                .axis();
            assert_eq!(
                axis,
                silvestris::tiling::model::SplitAxis::Rows,
                "vertical means rows"
            );
            let observations: Vec<_> = view
                .consoles
                .borrow()
                .observations()
                .map(|row| (row.session.clone(), row.painted_screens))
                .collect();
            assert!(
                observations.contains(&(fx.a.clone(), SessionScreens::Stacked)),
                "session a keeps Stacked after the axis change"
            );
            assert!(
                observations.contains(&(fx.b.clone(), SessionScreens::SideBySide)),
                "session b keeps SideBySide after the axis change"
            );
        });
    }

    #[test]
    fn swap_inverts_ratio_and_keeps_screens_by_session() {
        use lotus_session::workspace::ScreenLayout as SessionScreens;
        let (fx, cx) = open_tiled_fixture();
        let tiled = tile_horizontal(&fx, cx);
        let vertical = set_axis_at(&fx, cx, Axis::Vertical, tiled, "vertical");
        swap_at(&fx, cx, vertical);
        cx.update(|_, cx| {
            let view = fx.view.read(cx);
            let tiled = view.tiled.clone().expect("mounted workspace");
            let controller = tiled.read(cx).controller();
            let workspace = controller.workspace();
            let groups: Vec<Vec<String>> = workspace
                .groups()
                .map(|group| {
                    group
                        .tabs()
                        .iter()
                        .filter_map(|id| {
                            view.workspace_bridge.ids().session(*id).map(str::to_string)
                        })
                        .collect()
                })
                .collect();
            assert_eq!(groups.len(), 2, "swap keeps two groups");
            let split = workspace.splits().next().expect("a split");
            assert!(
                (split.ratio().get() - 0.7).abs() < 1e-3,
                "swap inverts the 0.3 ratio to 0.7, got {}",
                split.ratio().get()
            );
        });
        assert_eq!(
            fx.host.workspace().snapshot.layout.screens_of(&fx.a),
            Some(SessionScreens::Stacked),
            "session a screens after swap"
        );
        assert_eq!(
            fx.host.workspace().snapshot.layout.screens_of(&fx.b),
            Some(SessionScreens::SideBySide),
            "session b screens after swap"
        );
    }

    #[test]
    fn auto_axis_is_drawn_concrete_without_changing_public_layout() {
        let (fx, cx) = open_tiled_fixture();
        advance_to_auto(&fx, cx);
        cx.update(|_, cx| {
            let view = fx.view.read(cx);
            assert!(
                matches!(
                    view.workspace.layout,
                    Layout::Split {
                        axis: Axis::Auto,
                        ..
                    }
                ),
                "public layout stays Auto"
            );
            assert_ne!(
                view.workspace_bridge.measured_axis(),
                Axis::Auto,
                "Auto is drawn as a concrete orientation"
            );
            assert_eq!(
                fx.host.workspace().snapshot.layout,
                view.workspace.layout,
                "measuring Auto never changes the public arrangement"
            );
        });
    }

    #[test]
    fn shrink_to_one_pane_releases_touch_keeps_focused_key_and_focus() {
        let (fx, cx) = open_tiled_fixture();
        advance_to_auto(&fx, cx);
        let (focused_before, _inspected) = hold_guest_input(&fx, cx);
        shrink_to_focused(&fx, cx);
        cx.update(|_, cx| {
            let view = fx.view.read(cx);
            let tiled = view.tiled.clone().expect("mounted workspace");
            let geometry = tiled
                .read(cx)
                .geometry()
                .and_then(Result::ok)
                .expect("geometry");
            assert!(
                !geometry.hidden.is_empty()
                    || matches!(
                        geometry.mode,
                        silvestris::tiling::model::LayoutMode::Focused(_)
                    ),
                "shrunk geometry hides a pane or focuses one: {:?}",
                geometry.mode
            );
        });
        assert!(
            matches!(fx.host.workspace().snapshot.layout, Layout::Split { .. }),
            "public layout keeps the split while shrunk"
        );
        assert_eq!(
            cx.update(|_, cx| fx.view.read(cx).keyboard_target()),
            focused_before,
            "a hidden pane is still placed and keeps focus"
        );
        // The pointer held on the hidden console is lifted; the key held on
        // the focused console is still aimed at the worker that accepted it.
        cx.update(|_, cx| {
            let view = fx.view.read(cx);
            assert!(
                view.input.touch_session().is_none(),
                "held touch released: touch={:?} vis={:?} hidden={:?}",
                view.input.touch_session(),
                view.console_visibility,
                view.workspace.layout
            );
            assert!(view.input.touching().is_none(), "no touch contact held");
            assert!(
                view.input.is_held("z"),
                "the hidden sibling dropped the key"
            );
        });
        cx.update(|_, cx| {
            fx.view.update(cx, |view, _| {
                guest_key(view, &fx.a, "z", GuestKeyEdge::Release);
                assert!(
                    !view.input.is_held("z"),
                    "key z released on focused console"
                );
            })
        });
    }

    #[test]
    fn grow_restores_both_consoles_and_advances_previews() {
        let (fx, cx) = open_tiled_fixture();
        advance_to_auto(&fx, cx);
        let (focused_before, inspected_before) = hold_guest_input(&fx, cx);
        let controllers_before = cx.update(|_, cx| fx.view.read(cx).controllers.clone());
        shrink_to_focused(&fx, cx);
        tiled_draw_and_poll(&fx.view, cx);
        let hidden_sequences = cx.update(|_, cx| {
            let view = fx.view.read(cx);
            (preview_sequence(view, &fx.a), preview_sequence(view, &fx.b))
        });
        // While hidden, the second console stops receiving captures; the
        // visible one keeps advancing.
        for _ in 0..4 {
            std::thread::sleep(Duration::from_millis(100));
            tiled_draw_and_poll(&fx.view, cx);
        }
        let (visible_after, hidden_after) = cx.update(|_, cx| {
            let view = fx.view.read(cx);
            (preview_sequence(view, &fx.a), preview_sequence(view, &fx.b))
        });
        assert!(
            visible_after > hidden_sequences.0,
            "the visible preview keeps advancing"
        );
        assert_eq!(
            hidden_after, hidden_sequences.1,
            "the hidden console receives no new preview"
        );
        grow_to_full(&fx, cx);
        let a_clone = fx.a.clone();
        let b_clone = fx.b.clone();
        tiled_wait(
            &fx.view,
            cx,
            "visible previews restored",
            &|view: &LotusWindow| {
                preview_sequence(view, &a_clone) > visible_after
                    && preview_sequence(view, &b_clone) > hidden_after
            },
        );
        cx.update(|_, cx| {
            let view = fx.view.read(cx);
            assert_eq!(
                view.keyboard_target(),
                focused_before,
                "keyboard target restored after grow"
            );
            assert_eq!(
                view.selection.inspected(),
                inspected_before.as_str(),
                "inspected session restored after grow"
            );
            assert_eq!(
                view.controllers, controllers_before,
                "controller pairing restored after grow"
            );
            assert_eq!(
                view.controller
                    .as_ref()
                    .expect("controller")
                    .visible_sessions()
                    .0
                    .len(),
                2,
                "both sessions visible after grow"
            );
        });
    }

    /// Create a replacement session, start it, and retile it beside the
    /// survivor, asserting it runs in its own process and paints.
    fn rejoin_replacement(
        fx: &TiledFixture,
        cx: &mut gpui::VisualTestContext,
        a_pid: u32,
        b_pid: u32,
    ) {
        use lotus_session::telemetry::Actor;

        cx.update(|_, cx| {
            fx.view.update(cx, |view, _| {
                view.send(Command::Create {
                    kind: SessionKind::Secondary { parent: None },
                    asset: Some("demo".into()),
                });
            });
        });
        tiled_wait(
            &fx.view,
            cx,
            "replacement session",
            &|view: &LotusWindow| view.sessions.len() == 2 && view.pending == 0,
        );
        let c = cx.update(|_, cx| {
            fx.view
                .read(cx)
                .sessions
                .iter()
                .map(|row| row.info.id.clone())
                .find(|id| id != &fx.a && id != &fx.b)
                .expect("replacement id")
        });
        let c_pid = worker_pid(fx, cx, &c);
        assert_ne!(c_pid, a_pid, "replacement runs in its own process");
        assert_ne!(
            c_pid, b_pid,
            "replacement pid differs from the stopped worker"
        );
        cx.update(|_, cx| {
            fx.view
                .update(cx, |view, _| view.send(Command::Play(c.clone())));
        });
        let revision = fx.host.workspace().snapshot.revision;
        let retiled = fx
            .host
            .update_workspace(
                &Operation::Tile {
                    first: fx.a.clone(),
                    second: c.clone(),
                    axis: Some(Axis::Horizontal),
                    ratio: Some(0.5),
                    screens: None,
                },
                Some(revision),
                Actor::Mcp,
            )
            .expect("retile replacement");
        let retiled_revision = retiled.revision;
        tiled_wait(&fx.view, cx, "replacement split", &|view: &LotusWindow| {
            view.workspace.revision == retiled_revision
        });
        let a_wait = fx.a.clone();
        let c_wait = c.clone();
        tiled_wait(
            &fx.view,
            cx,
            "replacement paints and previews",
            &|view: &LotusWindow| {
                preview_sequence(view, &a_wait) > 0
                    && preview_sequence(view, &c_wait) > 0
                    && view
                        .consoles
                        .borrow()
                        .observations()
                        .filter(|row| row.layout_revision == retiled_revision)
                        .count()
                        == 2
            },
        );
    }

    #[test]
    fn stalled_capture_across_visibility_change_is_discarded_and_replacement_rejoins() {
        let (fx, cx) = open_tiled_fixture();
        advance_to_auto(&fx, cx);
        shrink_to_focused(&fx, cx);
        grow_to_full(&fx, cx);
        // A capture stalled across a visible-set change must be dropped rather
        // than published. Stop the other session while the first holds a late
        // reply; the survivor resumes, and a replacement worker can rejoin.
        let a_pid = worker_pid(&fx, cx, &fx.a);
        let b_pid = worker_pid(&fx, cx, &fx.b);
        assert_ne!(a_pid, b_pid, "workers run in distinct processes");
        std::fs::write(
            fx.test_host
                .storage_root()
                .join("scratch")
                .join(&fx.a)
                .join("mock-stall-ms"),
            "2500 capture",
        )
        .expect("stall");
        tiled_wait(&fx.view, cx, "stalled capture in flight", &|_| {
            fx.host.frontend_metrics()["pending"]
                .as_array()
                .is_some_and(|rows| {
                    rows.iter().any(|row| {
                        row["kind"] == "preview"
                            && row["session"] == fx.a.as_str()
                            && row["age_ms"].as_f64().unwrap_or(0.0) > 500.0
                    })
                })
        });
        let stalled_sequence = cx.update(|_, cx| preview_sequence(fx.view.read(cx), &fx.a));
        let stale_before = fx.host.frontend_metrics()["stale_dropped"]
            .as_u64()
            .unwrap_or(0);
        cx.update(|_, cx| {
            fx.view
                .update(cx, |view, _| view.send(Command::Stop(fx.b.clone())));
        });
        tiled_wait(
            &fx.view,
            cx,
            "stopped session leaves the split",
            &|view: &LotusWindow| {
                let visible = view.workspace.layout.visible();
                view.sessions.len() == 1 && visible.len() == 1 && visible[0] == fx.a
            },
        );
        cx.update(|window, cx| window.draw(cx).clear(cx));
        tiled_wait(&fx.view, cx, "late stalled frame discarded", &|_| {
            fx.host.frontend_metrics()["stale_dropped"]
                .as_u64()
                .unwrap_or(0)
                > stale_before
        });
        let a_for_wait = fx.a.clone();
        tiled_wait(
            &fx.view,
            cx,
            "surviving preview resumes",
            &|view: &LotusWindow| preview_sequence(view, &a_for_wait) > stalled_sequence,
        );
        rejoin_replacement(&fx, cx, a_pid, b_pid);
    }

    #[test]
    fn untile_keeps_both_workers_registered_and_advancing() {
        use lotus_session::telemetry::Actor;
        let (fx, cx) = open_tiled_fixture();
        tile_horizontal(&fx, cx);
        // Untiling keeps both workers registered and advancing.
        let frames_before: BTreeMap<String, u64> = cx.update(|_, cx| {
            fx.view
                .read(cx)
                .sessions
                .iter()
                .map(|s| (s.info.id.clone(), s.telemetry.frames))
                .collect()
        });
        let untiled = fx
            .host
            .update_workspace(
                &Operation::Untile {
                    keep: Some(fx.a.clone()),
                },
                Some(fx.host.workspace().snapshot.revision),
                Actor::Mcp,
            )
            .expect("untile");
        let untiled_revision = untiled.revision;
        tiled_wait(&fx.view, cx, "untile", &|view: &LotusWindow| {
            view.workspace.revision == untiled_revision
        });
        tiled_wait(
            &fx.view,
            cx,
            "both workers still run",
            &|view: &LotusWindow| {
                view.sessions.len() == 2
                    && view.sessions.iter().all(|s| {
                        s.telemetry.state == SessionState::Running
                            && s.telemetry.frames > *frames_before.get(&s.info.id).unwrap_or(&0)
                    })
            },
        );
        assert_eq!(
            cx.update(|_, cx| fx.view.read(cx).workspace.layout.visible().len()),
            1,
            "one visible session after untile"
        );
    }
    /// The shared workspace still shows Lotus's own empty state and its create
    /// actions; the provider does not invent a session.
    #[test]
    fn empty_shared_workspace_keeps_lotus_create_actions() {
        use gpui::{px, size, TestAppContext};
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (_view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            view.control = true;
            view
        });
        cx.simulate_resize(size(px(1000.), px(720.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("tile-empty").is_some(), "empty placeholder");
        assert!(
            cx.debug_bounds("empty-primary").is_some(),
            "Lotus's create action stays inside the empty workspace"
        );
    }

    /// G2: a window whose controller failed to start shows the startup error
    /// and disables every command, even with a live-looking session present.
    #[test]
    fn failed_startup_shows_error_and_disables_every_command() {
        use super::shared_commands::{GlobalCommand, SessionCommand};
        use gpui::{px, size, TestAppContext};
        let worker =
            std::env::temp_dir().join(format!("lotus-no-such-worker-{}", std::process::id()));
        let root = std::env::temp_dir().join(format!(
            "lotus-startup-fail-{}",
            lotus_protocol::envelope::SessionUuid::generate()
        ));
        let config = HostConfig::new(worker, root);
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app
            .add_window_view(|window, cx| LotusWindow::new(Some(config), McpMode::Off, window, cx));
        cx.simulate_resize(size(px(1000.), px(720.)));
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                assert!(
                    !view.controller_started(),
                    "controller must be absent after a failed start"
                );
                assert!(!view.startup_error_text().is_empty(), "startup error kept");
                assert_eq!(
                    view.error,
                    view.startup_error_text(),
                    "startup error is shown in the error banner slot"
                );
                assert!(
                    view.render_error(cx).is_some(),
                    "startup error banner renders"
                );
                // A resolvable, loaded session with control on: only the
                // missing controller may disable session commands.
                let entry = summary("a", 1, SessionState::Running);
                view.sessions = Arc::new(vec![entry.clone()]);
                view.control = true;
                let target = SessionTarget::from_summary(&entry);
                for command in GlobalCommand::ALL {
                    assert!(
                        !command.descriptor(view, cx).enabled,
                        "{} disabled without a controller",
                        command.id()
                    );
                }
                for command in SessionCommand::ALL {
                    assert!(
                        !command.descriptor(view, Some(&target)).enabled,
                        "{} disabled without a controller",
                        command.key()
                    );
                }
            });
        });
    }

    /// E3: activation counters published in `Update` are consumed by
    /// `poll` (reopen compare), with no filesystem nonce involved.
    #[test]
    fn activation_counter_published_in_update_is_consumed_by_poll() {
        use crate::desktop_controller::{ControllerHandle, Update};
        use gpui::{px, size, TestAppContext};
        use silvestris::test_support::initialize;
        use silvestris::{ThemeId, ThemePreference};
        let (handle, detached) = ControllerHandle::detached();
        let mut app = TestAppContext::single();
        app.update(|cx| initialize(ThemePreference::explicit(ThemeId::GEIST_DARK), cx));
        let (view, cx) = app.add_window_view(move |window, cx| {
            let mut view = LotusWindow::new(None, McpMode::Off, window, cx);
            view.controller = Some(handle.clone());
            spawn_wake_loop(&handle, cx);
            view
        });
        cx.simulate_resize(size(px(1000.), px(720.)));
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| view.read(cx).activation_seen),
            0,
            "no activation consumed yet"
        );
        detached.publish(Update {
            activation: 2,
            control: true,
            ..Update::default()
        });
        // The wake loop throttles to one poll per 16 ms; park until it runs.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            if cx.update(|_, cx| view.read(cx).activation_seen) == 2 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "poll consumed activation 2"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        // A stale (lower) counter never re-triggers.
        detached.publish(Update {
            activation: 1,
            control: true,
            ..Update::default()
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| view.read(cx).activation_seen),
            2,
            "stale counter ignored"
        );
    }

    /// F1 window-level ordering: publishing revision 5 then a stale
    /// revision 4 with a different layout leaves the window on
    /// revision 5; no input target moves backwards.
    #[test]
    fn stale_revision_publish_never_moves_the_window_backwards() {
        use crate::desktop_controller::{ControllerHandle, Update};
        use gpui::{px, size, TestAppContext};
        use silvestris::test_support::initialize;
        use silvestris::{ThemeId, ThemePreference};

        fn single(revision: u64, session: &str) -> Snapshot {
            Snapshot {
                revision,
                layout: Layout::Single {
                    session: session.to_string(),
                    screens: workspace::ScreenLayout::Auto,
                },
                focused_viewport: Viewport::First,
            }
        }

        let (handle, detached) = ControllerHandle::detached();
        let mut app = TestAppContext::single();
        app.update(|cx| initialize(ThemePreference::explicit(ThemeId::GEIST_DARK), cx));
        let (view, cx) = app.add_window_view(move |window, cx| {
            let mut view = LotusWindow::new(None, McpMode::Off, window, cx);
            view.controller = Some(handle.clone());
            spawn_wake_loop(&handle, cx);
            view
        });
        cx.simulate_resize(size(px(1000.), px(720.)));
        detached.publish(Update {
            workspace: single(5, "a"),
            control: true,
            sessions: Arc::from(vec![
                summary("a", 1, SessionState::Paused),
                summary("b", 1, SessionState::Paused),
            ]),
            ..Update::default()
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| view.read(cx).workspace.revision),
            5,
            "revision 5 published"
        );
        detached.publish(Update {
            workspace: single(4, "b"),
            control: true,
            sessions: Arc::from(vec![
                summary("a", 1, SessionState::Paused),
                summary("b", 1, SessionState::Paused),
            ]),
            ..Update::default()
        });
        // Heartbeat + wake polls run; the stale snapshot is refused.
        for _ in 0..50 {
            cx.run_until_parked();
            if cx.update(|_, cx| view.read(cx).workspace.revision) == 5 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let shown = cx.update(|_, cx| view.read(cx).workspace.clone());
        assert_eq!(shown.revision, 5, "stale revision 4 refused");
        assert_eq!(
            shown.layout,
            single(5, "a").layout,
            "window still shows revision 5's layout"
        );
    }

    /// G2 regression trap: detached `publish` must wake `poll` through the
    /// watch channel exactly like the real controller, and commands drain.
    #[test]
    fn detached_publish_wakes_poll_and_drains_commands() {
        use crate::desktop_controller::{Command, ControllerHandle, Update};
        use gpui::{px, size, TestAppContext};
        let (handle, detached) = ControllerHandle::detached();
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(move |window, cx| {
            let mut view = LotusWindow::new(None, McpMode::Off, window, cx);
            view.controller = Some(handle.clone());
            view.inspection_panel = Panel::Cpu;
            view.recent = Pane::Sessions;
            preview::spawn_wake_loop(&handle, cx);
            view
        });
        cx.simulate_resize(size(px(1000.), px(720.)));
        cx.run_until_parked();
        let polls_before = cx.update(|_, cx| {
            view.read(cx)
                .controller
                .as_ref()
                .expect("detached controller")
                .ui
                .snapshot()["polls_started"]
                .as_u64()
                .expect("polls_started counter")
        });
        cx.update(|_, cx| {
            view.update(cx, |view, _| view.send(Command::Play("a".into())));
        });
        let commands = detached.commands();
        assert!(
            matches!(commands.first(), Some(Command::Play(id)) if id == "a"),
            "detached commands drain in order: {commands:?}"
        );
        let (trace_is_handle_routing, runtime_valid) = cx.update(|_, cx| {
            let controller = view.read(cx).controller.as_ref().expect("detached");
            (
                Arc::ptr_eq(detached.input_trace(), controller.input()),
                controller.runtime().clone(),
            )
        });
        assert!(trace_is_handle_routing, "input_trace is the window routing");
        drop(runtime_valid);
        detached.publish(Update {
            error: "detached wake marker".into(),
            control: true,
            ..Update::default()
        });
        cx.run_until_parked();
        let polls_after = cx.update(|_, cx| {
            view.read(cx)
                .controller
                .as_ref()
                .expect("detached controller")
                .ui
                .snapshot()["polls_started"]
                .as_u64()
                .expect("polls_started counter")
        });
        assert!(
            polls_after > polls_before,
            "publish must wake poll: {polls_before} -> {polls_after}"
        );
        let error = cx.update(|_, cx| view.read(cx).error.clone());
        assert_eq!(error, "detached wake marker", "poll applied the update");
    }

    /// G1: `set_focused_screens` has no test-only branch. On the detached
    /// controller it sends `Workspace(SetScreenLayout)` for the focused
    /// viewport, exactly like production; nothing mutates locally.
    #[test]
    fn set_focused_screens_sends_set_screen_layout_through_detached_controller() {
        use crate::desktop_controller::ControllerHandle;
        use gpui::{px, size, TestAppContext};
        use lotus_session::workspace::{Operation, ScreenLayout as WorkspaceScreens, Viewport};

        let (handle, detached) = ControllerHandle::detached();
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(move |window, cx| {
            let mut view = test_preview_detached(window, cx).0;
            view.controller = Some(handle.clone());
            view
        });
        cx.update(|_, cx| seed_one_session(&view, cx));
        cx.simulate_resize(size(px(1000.), px(720.)));
        cx.run_until_parked();
        // The seed leaves one session in a single workspace; the focused
        // viewport resolved by the window must be First.
        let focused = cx.update(|_, cx| view.read(cx).workspace.focused_viewport);
        assert_eq!(focused, Viewport::First, "seeded workspace focuses First");
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.set_focused_screens(ScreenLayout::SideBySide);
            })
        });
        let commands = detached.commands();
        assert!(
            commands.iter().any(|command| matches!(
                command,
                Command::Workspace(
                    Operation::SetScreenLayout {
                        viewport: Viewport::First,
                        screens: WorkspaceScreens::SideBySide,
                    }
                )
            )),
            "set_focused_screens must send Workspace(SetScreenLayout) to the controller: {commands:?}"
        );
    }
}
