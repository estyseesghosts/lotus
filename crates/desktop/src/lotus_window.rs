//! The LOTUS window.
//!
//! Layout, left to right: the session sidebar (or its chip rail), the centre
//! column (toolbar, screens, gauges), inspector and rail. The opt-in shared shell
//! adds overlay/pin presentation and a width-dependent rail in single/split views.
//! The legacy renderer retains its docked single-view inspector. Panes resize
//! from dividers
//! and snap to their rail; widths and open state persist in
//! [`crate::preferences`]. Pane widths, toolbar density and gauge mode come
//! from [`crate::layout`] for the space actually available. The window only
//! renders snapshots and sends commands; see [`crate::desktop_controller`].
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, relative, AnyElement, App, AppContext, ClickEvent, Context, Div, DragMoveEvent,
    FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, KeyUpEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, PathPromptOptions, Render,
    RenderImage, Rgba, SharedString, Stateful, StatefulInteractiveElement, Styled, StyledImage,
    Window,
};
use lotus_session::supervisor::{HostConfig, SessionKind, SessionSummary};
use lotus_session::workspace::{self, Axis, Layout, Operation, Snapshot, Viewport};
use lotus_session::SessionState;
use serde_json::Value;

use crate::desktop_controller::{
    Command, DebugRequest, DebugStatus, DesktopController, McpLink, McpMode, OpenTarget,
};
use crate::desktop_preferences::DesktopPreferences;
use crate::gauges;
use crate::icons::{icon, Icon};
use crate::inspection::{
    self, InspectionSelection, InspectionSnapshot, InspectorState, Panel, PanelState, SessionTarget,
};
use crate::layout::{self, Drag, Pane, PaneState, Plan};
#[cfg(not(feature = "silvestris-ui"))]
use crate::layout::{GaugeMode, ToolbarDensity};
use crate::screen_geometry::TouchTransform;
use crate::session_tree;
#[cfg(not(feature = "silvestris-ui"))]
use crate::session_tree::TreeNode;
use crate::theme;
use crate::tiling::{self, DividerDrag, SessionDrag, Source, Target};
use crate::ui_metrics::PreviewIdentity;
#[cfg(not(feature = "silvestris-ui"))]
use crate::ui_metrics::RenderedTile;
use lotus_protocol::debug::{DebugCommand as D, GpuCapture};

/// Adapts Lotus's existing preference owner to Silvestris's panel-state store.
/// This keeps File > Open state keyed to Lotus's purpose instead of migrating
/// every desktop preference into Silvestris's generic store.
#[cfg(feature = "silvestris-ui")]
struct LotusOpenPanelStates {
    owner: gpui::WeakEntity<LotusWindow>,
    state: std::rc::Rc<std::cell::RefCell<silvestris::file_panel::PanelState>>,
}

#[cfg(feature = "silvestris-ui")]
impl silvestris::file_panel::PanelStateStore for LotusOpenPanelStates {
    fn load(&self, _: &gpui::App) -> silvestris::file_panel::PanelState {
        self.state.borrow().clone()
    }

    fn save(&self, state: silvestris::file_panel::PanelState, cx: &mut gpui::App) {
        *self.state.borrow_mut() = state.clone();
        let _ = self.owner.update(cx, move |view, cx| {
            view.preferences.update(cx, |prefs, cx| {
                let state = state.clone();
                prefs.mutate("open_content_panel", cx, |store| {
                    store.values.open_content_panel = state;
                });
            });
            cx.notify();
        });
    }
}

/// A modal Open result can arrive after a reset, stop or session replacement.
/// Re-resolve the intended target by id/creation/epoch and require that its
/// session is still active before dispatching Load. A panel opened with no
/// session target is a general content load and stays valid until the host
/// control check in the caller.
#[cfg(feature = "silvestris-ui")]
fn open_target_is_current(target: &OpenTarget, sessions: &[SessionSummary]) -> bool {
    match target {
        OpenTarget::New => true,
        OpenTarget::Existing(expected) => expected
            .resolve(sessions)
            .is_some_and(|summary| summary.telemetry.state.is_active()),
    }
}

#[cfg(feature = "silvestris-ui")]
mod breakpoints;
mod builds_panel;
#[cfg(feature = "silvestris-ui")]
mod command_palette;
#[cfg(feature = "silvestris-ui")]
mod console;
mod console_policy;
#[cfg(feature = "silvestris-ui")]
mod cpu_panel;
#[cfg(feature = "silvestris-ui")]
mod event_timeline;
#[cfg(all(test, feature = "silvestris-ui"))]
mod file_panel_acceptance;
#[cfg(feature = "silvestris-ui")]
mod gdb_panel;
#[cfg(feature = "silvestris-ui")]
mod gpu_capture;
#[cfg(feature = "silvestris-ui")]
mod kernel_panel;
#[cfg(feature = "silvestris-ui")]
mod memory_panel;
#[cfg(feature = "silvestris-ui")]
mod memory_search;
#[cfg(feature = "silvestris-ui")]
mod shared_commands;
#[cfg(feature = "silvestris-ui")]
mod shared_navigation;
#[cfg(feature = "silvestris-ui")]
mod shared_shell;
#[cfg(feature = "silvestris-ui")]
mod shared_status;
#[cfg(feature = "silvestris-ui")]
mod shared_toolbar;
#[cfg(feature = "silvestris-ui")]
mod snapshots_panel;
mod targeting;

const TOOLBAR_HEIGHT: f32 = 52.0;
// Silvestris measures its content below the frame's unified toolbar.
#[cfg_attr(feature = "silvestris-ui", allow(dead_code))]
fn workspace_toolbar_height() -> f32 {
    if cfg!(feature = "silvestris-ui") {
        0.0
    } else {
        TOOLBAR_HEIGHT
    }
}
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
    #[cfg(any(test, not(feature = "silvestris-ui")))]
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
        #[cfg(feature = "silvestris-ui")]
        {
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
        #[cfg(not(feature = "silvestris-ui"))]
        {
            let palette = theme::palette(cx);
            Self {
                text_regular: palette.ui_size,
                ..Self::baseline()
            }
        }
    }
}

/// Keyboard reference shown in the inspector's utility menu; mirrors
/// `key_down` and `button`.
const KEYS: [(&str, &str); 16] = [
    ("Z / X", "A / B"),
    ("A / S", "X / Y"),
    ("Q / W", "L / R"),
    ("Arrows", "D-pad"),
    ("Enter", "Start"),
    ("Backspace", "Select"),
    ("Space", "Run / pause"),
    (".", "Step one frame"),
    ("Ctrl+O", "Open file"),
    ("Ctrl+B", "Session sidebar"),
    ("Ctrl+I", "Inspector"),
    ("Ctrl+1…7", "Inspector rail views"),
    ("Ctrl+[ / ]", "Previous / next view"),
    ("Tab", "Move focus through controls"),
    ("Enter / Space", "Activate focused control"),
    ("Esc", "Close menu, return keys to the game"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Menu {
    Closed,
    #[cfg(not(feature = "silvestris-ui"))]
    NewSession,
    #[cfg(not(feature = "silvestris-ui"))]
    Load,
    /// Toolbar actions that do not fit.
    #[cfg(not(feature = "silvestris-ui"))]
    Toolbar,
    /// Inspector views not on the rail (legacy UI; Silvestris uses a pop-up).
    #[cfg(not(feature = "silvestris-ui"))]
    InspectorMore,
    /// Trace import, clipboard command, keyboard reference.
    #[cfg(not(feature = "silvestris-ui"))]
    InspectorUtility,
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

#[cfg(not(feature = "silvestris-ui"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Depth {
    Top,
    Nested,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    Primary,
    Plain,
    Danger,
}

pub struct LotusWindow {
    #[cfg(feature = "silvestris-ui")]
    shared_plan: Cell<Option<silvestris::core::layout::ShellPlan>>,
    /// Scale revision and viewport width that produced `shared_plan`. Event
    /// handlers reuse the measured plan only while both still match.
    #[cfg(feature = "silvestris-ui")]
    shared_plan_key: Cell<Option<(u64, u32)>>,
    #[cfg(feature = "silvestris-ui")]
    shared_sources: gpui::Entity<silvestris::controls::SourceList>,
    #[cfg(feature = "silvestris-ui")]
    shared_commands: shared_commands::SharedCommands,
    /// Held so dropping this window also drops the registry observation that
    /// records a View-menu or keyboard scale change.
    #[cfg(feature = "silvestris-ui")]
    _scale_observation: Option<gpui::Subscription>,
    #[cfg(feature = "silvestris-ui")]
    command_palettes: BTreeMap<SessionTarget, command_palette::CommandPalette>,
    #[cfg(feature = "silvestris-ui")]
    gdb_panel: gdb_panel::GdbPanel,
    #[cfg(feature = "silvestris-ui")]
    gpu_capture: gpu_capture::GpuPanel,
    #[cfg(feature = "silvestris-ui")]
    navigation: crate::navigation::Navigation,
    #[cfg(feature = "silvestris-ui")]
    source_branches: std::collections::BTreeSet<String>,
    #[cfg(feature = "silvestris-ui")]
    source_context: (u64, bool, String),
    /// Public-revision authority for the tiled workspace and its gestures.
    #[cfg(feature = "silvestris-ui")]
    workspace_bridge: crate::workspace_bridge::WorkspaceBridge,
    /// The one framework workspace mounted for empty, single and split states.
    #[cfg(feature = "silvestris-ui")]
    tiled: Option<gpui::Entity<silvestris::tiling::TiledWorkspace>>,
    #[cfg(feature = "silvestris-ui")]
    _tiled_events: Option<gpui::Subscription>,
    /// A newer acknowledgement has not yet reached the mounted widget.
    #[cfg(feature = "silvestris-ui")]
    tiled_stale: bool,
    /// Console entities by stable view. Only placed sessions have one.
    #[cfg(feature = "silvestris-ui")]
    consoles: std::rc::Rc<std::cell::RefCell<console::ConsoleViews>>,
    controller: Option<DesktopController>,
    #[cfg_attr(feature = "silvestris-ui", allow(dead_code))]
    startup_error: String,
    /// This window's handle, so an activation request from another launch can restore it.
    window_handle: gpui::AnyWindowHandle,
    sessions: Arc<Vec<SessionSummary>>,
    cards: Arc<Vec<String>>,
    assets: Arc<Vec<String>>,
    max_sessions: usize,
    control: bool,
    selected: String,
    /// What the window shows, as last published by the shared workspace (lotus#67).
    workspace: Snapshot,
    /// Displayed screens of each shown session (lotus#65).
    tiles: BTreeMap<String, TileView>,
    /// Session the inspector targets, as published by the controller (lotus#71).
    inspected: String,
    /// Tile session whose floating inspector is open in a split; `None` when closed.
    inspect_tile: Option<String>,
    /// Width of that floating inspector. Not saved: the single-view inspector width in
    /// preferences is never changed by a split.
    overlay_width: f32,
    overlay_drag: bool,
    /// Where the session being dragged would land, with its snap preview as fractions of
    /// the stage (lotus#68). Cleared whenever no drag is active.
    drop_target: Option<(Target, (f32, f32, f32, f32))>,
    /// Split ratio while the divider is dragged; committed on release.
    ratio_drag: Option<f32>,
    /// Last split plan, so `Auto` holds its choice near a crossover (lotus#69).
    split_held: Cell<Option<SplitPlan>>,
    #[cfg(feature = "silvestris-ui")]
    /// A placed framework drag is over the sidebar; release untiles it.
    tile_over_sidebar: bool,
    /// Views the mounted workspace last reported as actually drawn. Tracked by
    /// stable view identity so a visibility event from an older projection can
    /// be filtered against the current one.
    #[cfg(feature = "silvestris-ui")]
    console_visibility: BTreeMap<silvestris::tiling::model::ViewInstanceId, bool>,
    /// At least one layout has reported visibility, so the controller may stop
    /// falling back to the logical workspace for its first capture.
    #[cfg(feature = "silvestris-ui")]
    visibility_measured: bool,
    /// An external commit arrived during direct manipulation; the next render
    /// stops the framework drag before it can release against the old tree.
    #[cfg(feature = "silvestris-ui")]
    cancel_active_drag: bool,
    /// Last workspace rejection already applied to the bridge.
    workspace_rejection_seen: u64,
    /// Last resolved layout handed to the supervisor, to report only changes.
    resolved_sent: Cell<Option<workspace::Resolved>>,
    registers: Option<(SessionTarget, Arc<Value>)>,
    inspection: Option<InspectionSnapshot>,
    debug_request: Option<DebugRequest>,
    debug_history: Arc<std::collections::VecDeque<DebugRequest>>,
    #[cfg(feature = "silvestris-ui")]
    snapshot_forms: std::collections::BTreeMap<SessionTarget, snapshots_panel::SnapshotForm>,
    #[cfg(feature = "silvestris-ui")]
    timeline_forms:
        std::collections::BTreeMap<(SessionTarget, Panel), event_timeline::TimelineForm>,
    #[cfg(feature = "silvestris-ui")]
    kernel_panels: std::collections::BTreeMap<SessionTarget, kernel_panel::KernelPanel>,
    toggled_debug_details: BTreeSet<u64>,
    inspection_panel: Panel,
    inspector_state: InspectorState,
    #[cfg(feature = "silvestris-ui")]
    memory_panels: BTreeMap<SessionTarget, memory_panel::MemoryPanel>,
    #[cfg(feature = "silvestris-ui")]
    cpu_forms: BTreeMap<SessionTarget, cpu_panel::CpuForm>,
    #[cfg(feature = "silvestris-ui")]
    breakpoint_panels: BTreeMap<SessionTarget, breakpoints::BreakpointPanel>,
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
    /// Keyboard keys held (GPUI names), for [`Self::keyboard_target`], and pointer touch,
    /// for the tile it started on; the router maps keys through that session's input layout
    /// (lotus#63) and composes them with its controllers (lotus#61).
    keys: std::collections::BTreeSet<String>,
    touching: Option<(u16, u16)>,
    touch_session: Option<String>,
    /// The application's one `desktop.json` owner. Every window reads and
    /// mutates this entity instead of holding a private store clone.
    preferences: gpui::Entity<DesktopPreferences>,
    /// One provider instance owns the opaque location ids used by the open panel.
    #[cfg(feature = "silvestris-ui")]
    file_provider: std::rc::Rc<silvestris::file_panel::StdFsProvider>,
    /// Persisted view/directory-adjacent state for Lotus's Open Content purpose.
    #[cfg(feature = "silvestris-ui")]
    panel_state: std::rc::Rc<std::cell::RefCell<silvestris::file_panel::PanelState>>,
    /// The pane opened most recently keeps its width when space runs out.
    recent: Pane,
    drag: Option<Drag>,
    gauges_expanded: bool,
    menu: Menu,
    zoom: Zoom,
}

impl LotusWindow {
    #[cfg(all(test, feature = "silvestris-ui"))]
    pub(crate) fn test_preview(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let preferences = crate::desktop_preferences::install(None, cx);
        let mut view = Self::new(None, McpMode::Off, window, cx);
        view.preferences = preferences;
        view.inspection_panel = Panel::Cpu;
        view.recent = Pane::Sessions;
        view
    }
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
        let window_handle = window.window_handle();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // The Settings window belongs to this one; it never outlives it (lotus#53).
        #[cfg(feature = "silvestris-ui")]
        let close_owner = cx.weak_entity();
        window.on_window_should_close(cx, move |_window, cx| {
            #[cfg(feature = "silvestris-ui")]
            if let Ok(preferences) = close_owner.read_with(cx, |view, _| view.preferences.clone()) {
                let _ = preferences.update(cx, |prefs, cx| prefs.flush_now(cx));
            }
            crate::settings_window::close(cx);
            #[cfg(all(windows, feature = "silvestris-ui"))]
            crate::investigation_window::close(cx);
            #[cfg(all(windows, feature = "silvestris-ui"))]
            crate::regression_window::close(cx);
            #[cfg(all(windows, feature = "silvestris-ui"))]
            crate::record_test_window::close(cx);
            if mcp == McpMode::Shared {
                _window.minimize_window();
                return false;
            }
            true
        });
        cx.on_blur(&focus, window, |view, _, _| view.release_input())
            .detach();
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
                #[cfg(feature = "silvestris-ui")]
                view.publish_visible_sessions();
                view.poll(cx);
                cx.notify();
            }
        })
        .detach();
        let (controller, startup_error) = match config {
            Some(config) => match DesktopController::start_owned(config, mcp, ownership) {
                Ok(controller) => (Some(controller), String::new()),
                Err(error) => (None, error.to_string()),
            },
            None => (None, String::new()),
        };
        if let Some(controller) = &controller {
            let mut updates = controller.window_updates.clone();
            cx.spawn(async move |this, cx| {
                let mut last_poll = None::<std::time::Instant>;
                loop {
                    // The heartbeat samples device assignments and keeps focus diagnostics live.
                    // Controller publications wake the view promptly for frames and controls.
                    tokio::select! {
                        change = updates.changed() => if change.is_err() { break; },
                        () = cx.background_executor().timer(Duration::from_millis(150)) => {}
                    }
                    // Multiple tiles and status updates can arrive in the same display interval.
                    // One poll consumes the newest of each, including updates during the wait.
                    if let Some(remaining) =
                        last_poll.and_then(|at| Duration::from_millis(16).checked_sub(at.elapsed()))
                    {
                        cx.background_executor().timer(remaining).await;
                    }
                    updates.borrow_and_update();
                    last_poll = Some(std::time::Instant::now());
                    if this.update(cx, Self::poll).is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        let preferences = crate::desktop_preferences::ensure(cx);
        // A background write failure or a later successful retry repaints the
        // window that owns this surface. Every window observes the one entity.
        cx.observe(&preferences, |_, _, cx| cx.notify()).detach();
        #[cfg(feature = "silvestris-ui")]
        let open_panel_state = preferences.read(cx).values().open_content_panel.clone();
        #[cfg(feature = "silvestris-ui")]
        {
            use silvestris::ActiveTheme;
            let active = cx.theme().id;
            preferences.update(cx, |prefs, _| prefs.remember_active_theme(active));
        }
        let values = preferences.read(cx).values().clone();
        #[cfg(feature = "silvestris-ui")]
        let inspector_panel = preferences.read(cx).ui().inspector_panel.clone();
        if let Some(controller) = &controller {
            controller.set_preview_visible(window.is_visible());
            #[cfg(feature = "silvestris-ui")]
            {
                *controller.inspection_selection.lock().unwrap() = InspectionSelection::first_page(
                    Panel::from_id(&inspector_panel).unwrap_or(Panel::Cpu),
                );
            }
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
        #[cfg(feature = "silvestris-ui")]
        let shared_sources = Self::make_shared_sources(cx);
        #[cfg(feature = "silvestris-ui")]
        let shared_commands = shared_commands::SharedCommands::new(window, cx);
        // A scale edit from any window reaches this window's copy of the
        // entity; when a View command or chord changed the framework value,
        // record it. The handle is kept so two windows do not observe each
        // other's adoptions without bound.
        #[cfg(feature = "silvestris-ui")]
        let scale_observation = {
            let registry = shared_commands.registry.clone();
            Some(cx.observe(&registry, |view, _, cx| view.adopt_runtime_scale(cx)))
        };
        Self {
            #[cfg(feature = "silvestris-ui")]
            shared_plan: Cell::new(None),
            #[cfg(feature = "silvestris-ui")]
            shared_plan_key: Cell::new(None),
            #[cfg(feature = "silvestris-ui")]
            shared_sources,
            #[cfg(feature = "silvestris-ui")]
            shared_commands,
            #[cfg(feature = "silvestris-ui")]
            _scale_observation: scale_observation,
            #[cfg(feature = "silvestris-ui")]
            command_palettes: BTreeMap::new(),
            #[cfg(feature = "silvestris-ui")]
            gdb_panel: gdb_panel::GdbPanel::default(),
            #[cfg(feature = "silvestris-ui")]
            gpu_capture: gpu_capture::GpuPanel::default(),
            #[cfg(feature = "silvestris-ui")]
            navigation: crate::navigation::Navigation::default(),
            #[cfg(feature = "silvestris-ui")]
            source_branches: std::collections::BTreeSet::new(),
            #[cfg(feature = "silvestris-ui")]
            source_context: (0, false, String::new()),
            #[cfg(feature = "silvestris-ui")]
            workspace_bridge: crate::workspace_bridge::WorkspaceBridge::default(),
            #[cfg(feature = "silvestris-ui")]
            tiled: None,
            #[cfg(feature = "silvestris-ui")]
            _tiled_events: None,
            #[cfg(feature = "silvestris-ui")]
            tiled_stale: false,
            #[cfg(feature = "silvestris-ui")]
            consoles: std::rc::Rc::new(std::cell::RefCell::new(console::ConsoleViews::default())),
            controller,
            startup_error,
            window_handle,
            sessions: Arc::default(),
            cards: Arc::default(),
            assets: Arc::default(),
            max_sessions: 0,
            control: false,
            selected: String::new(),
            workspace: Snapshot::default(),
            tiles: BTreeMap::new(),
            inspected: String::new(),
            inspect_tile: None,
            overlay_width: layout::INSPECTOR_DEFAULT,
            overlay_drag: false,
            drop_target: None,
            ratio_drag: None,
            split_held: Cell::new(None),
            #[cfg(feature = "silvestris-ui")]
            tile_over_sidebar: false,
            #[cfg(feature = "silvestris-ui")]
            console_visibility: BTreeMap::new(),
            #[cfg(feature = "silvestris-ui")]
            visibility_measured: false,
            #[cfg(feature = "silvestris-ui")]
            cancel_active_drag: false,
            workspace_rejection_seen: 0,
            resolved_sent: Cell::new(None),
            registers: None,
            inspection: None,
            inspector_state: InspectorState::default(),
            #[cfg(feature = "silvestris-ui")]
            memory_panels: BTreeMap::new(),
            #[cfg(feature = "silvestris-ui")]
            cpu_forms: BTreeMap::new(),
            #[cfg(feature = "silvestris-ui")]
            breakpoint_panels: BTreeMap::new(),
            debug_request: None,
            debug_history: Arc::default(),
            #[cfg(feature = "silvestris-ui")]
            snapshot_forms: Default::default(),
            #[cfg(feature = "silvestris-ui")]
            timeline_forms: Default::default(),
            #[cfg(feature = "silvestris-ui")]
            kernel_panels: Default::default(),
            toggled_debug_details: BTreeSet::new(),
            inspection_panel: {
                #[cfg(feature = "silvestris-ui")]
                {
                    Panel::from_id(&inspector_panel).unwrap_or(Panel::Cpu)
                }
                #[cfg(not(feature = "silvestris-ui"))]
                {
                    Panel::Cpu
                }
            },
            surface_image: None,
            surface_target: None,
            error: String::new(),
            dismissed_error: String::new(),
            mcp: McpLink::Off,
            pending: 0,
            waiting: Vec::new(),
            artifacts: None,
            controllers: crate::input_routing::Controllers::default(),
            focus,
            keys: std::collections::BTreeSet::new(),
            touching: None,
            touch_session: None,
            recent: if values.inspector_open {
                Pane::Inspector
            } else {
                Pane::Sessions
            },
            preferences,
            #[cfg(feature = "silvestris-ui")]
            file_provider: std::rc::Rc::new(silvestris::file_panel::StdFsProvider::new()),
            #[cfg(feature = "silvestris-ui")]
            panel_state: std::rc::Rc::new(std::cell::RefCell::new(open_panel_state)),
            drag: None,
            gauges_expanded: false,
            menu: Menu::Closed,
            zoom: Zoom::Fit,
        }
    }

    /// The one framework workspace, created on first draw. Its controller is a
    /// projection of the acknowledged public snapshot, never a second authority.
    #[cfg(feature = "silvestris-ui")]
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
    #[cfg(feature = "silvestris-ui")]
    fn render_empty_workspace(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = theme::palette(cx);
        let mut state = empty_state(
            theme,
            "No sessions",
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
                        workspace_button(
                            theme,
                            "empty-primary",
                            "New primary",
                            Tone::Primary,
                            true,
                        )
                        .on_click(cx.listener(
                            move |view, _: &ClickEvent, _, _| {
                                view.create(
                                    SessionKind::Primary {
                                        card: primary.clone(),
                                    },
                                    None,
                                );
                            },
                        )),
                    )
                    .child(
                        workspace_button(
                            theme,
                            "empty-secondary",
                            "New secondary",
                            Tone::Plain,
                            true,
                        )
                        .on_click(cx.listener(
                            |view, _: &ClickEvent, _, _| {
                                view.create(SessionKind::Secondary { parent: None }, None);
                            },
                        )),
                    ),
            );
        }
        state.into_any_element()
    }

    /// Install the newest acknowledgement into the mounted framework workspace.
    /// `TiledWorkspace::set_controller` can move focus, so this runs after layout
    /// input has been read and restores any focus that was outside the workspace.
    #[cfg(feature = "silvestris-ui")]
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
        if result.is_err() {
            // A malformed acknowledgement is not a reason to hide the last
            // good layout. The next valid revision replaces it.
            self.error = "workspace projection rejected".to_string();
        }
    }

    #[cfg(feature = "silvestris-ui")]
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
                    if hidden.as_deref() == self.touch_session.as_deref() {
                        // Clear the pointer target too: a hidden pane must not
                        // stay the destination for a drag that resumes later.
                        self.touch_session = None;
                        self.touching = None;
                        self.publish_input();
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
    #[cfg(feature = "silvestris-ui")]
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
    #[cfg(feature = "silvestris-ui")]
    pub(super) fn drag_view(
        &self,
        session: &str,
    ) -> Option<silvestris::tiling::model::ViewInstanceId> {
        self.workspace_bridge.ids().existing(session)
    }

    /// A framework drag for a sidebar row (unplaced) or a console header
    /// (placed). The placed variant names the widget's own revision; the
    /// public revision remains in the interaction sidecar.
    #[cfg(feature = "silvestris-ui")]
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
                silvestris::tiling::model::WorkspaceId(1),
                silvestris::tiling::model::Revision(revision),
            ));
        }
        Some(drag)
    }

    /// A placed console returned to the sidebar by dragging its header there.
    #[cfg(feature = "silvestris-ui")]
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
    #[cfg(feature = "silvestris-ui")]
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
    #[cfg(feature = "silvestris-ui")]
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
            inspecting: self.inspect_tile.as_deref() == Some(session)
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
    #[cfg(feature = "silvestris-ui")]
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
    #[cfg(feature = "silvestris-ui")]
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
        {
            let mut views = self.consoles.borrow_mut();
            for (view, data) in &staged {
                views.stage(*view, data.clone());
            }
        }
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

    /// A console click already focuses its view inside the widget; the model's
    /// `Select` becomes the public `FocusViewport` through the bridge. Sending
    /// a second focus operation here would race that proposal.
    #[cfg(feature = "silvestris-ui")]
    pub(super) fn focus_console(&mut self, _session: &str, cx: &mut Context<Self>) {
        cx.notify();
    }

    /// Choose the orientation drawn for a public `Auto` axis from the workspace
    /// bounds the framework actually laid out. The public snapshot keeps
    /// `Auto`; this only changes the projection.
    #[cfg(feature = "silvestris-ui")]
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
        let plan = split_plan(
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
    #[cfg(feature = "silvestris-ui")]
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
    #[cfg(feature = "silvestris-ui")]
    fn stash_empty_workspace(&mut self, cx: &mut Context<Self>) {
        if matches!(self.workspace.layout, Layout::Empty) && self.tiled.is_some() {
            let empty = self.render_empty_workspace(cx);
            self.consoles.borrow_mut().stash_empty(empty);
        }
    }

    #[cfg(feature = "silvestris-ui")]
    fn viewport_of(&self, session: &str) -> Option<Viewport> {
        match &self.workspace.layout {
            Layout::Single { session: shown, .. } if shown == session => Some(Viewport::First),
            Layout::Split { first, second, .. } if first == session => Some(Viewport::First),
            Layout::Split { second, .. } if second == session => Some(Viewport::Second),
            _ => None,
        }
    }

    #[cfg(feature = "silvestris-ui")]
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

    #[cfg(feature = "silvestris-ui")]
    pub(super) fn set_console_axis(&mut self, axis: Axis, cx: &mut Context<Self>) {
        // Keyboard and header actions carry the revision they were invoked at.
        self.send(Command::WorkspaceAt(
            Operation::SetAxis { axis },
            self.workspace.revision,
        ));
        cx.notify();
    }

    #[cfg(feature = "silvestris-ui")]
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

    #[cfg(feature = "silvestris-ui")]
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

    #[cfg(feature = "silvestris-ui")]
    pub(super) fn drag_console_touch(
        &mut self,
        _session: &str,
        point: Option<(u16, u16)>,
        cx: &mut Context<Self>,
    ) {
        if let Some(session) = self.touch_session.clone() {
            self.touch_at(&session, point);
            cx.notify();
        }
    }

    #[cfg(feature = "silvestris-ui")]
    pub(super) fn release_console_touch(&mut self, cx: &mut Context<Self>) {
        self.release_touch();
        cx.notify();
    }

    #[cfg(feature = "silvestris-ui")]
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
    #[cfg(feature = "silvestris-ui")]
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
        #[cfg(feature = "silvestris-ui")]
        if pane == Pane::Inspector {
            if state.open {
                self.release_input();
            }
            if !state.open && self.inspect_tile.take().is_some() {
                self.send(Command::Inspect(None));
            }
        }
        let was_open = self.pane(pane, cx).open;
        self.preferences.update(cx, |prefs, cx| {
            prefs.mutate("pane", cx, |store| {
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

    fn plan(&self, window: &Window, cx: &App) -> Plan {
        #[cfg(feature = "silvestris-ui")]
        {
            self.shared_layout(window, cx)
        }
        #[cfg(not(feature = "silvestris-ui"))]
        {
            // A split has no inspector rail; each tile opens its own floating inspector.
            let inspector = (!self.split()).then(|| self.pane(Pane::Inspector, cx));
            layout::plan_with(
                f32::from(window.viewport_size().width),
                self.pane(Pane::Sessions, cx),
                inspector,
                self.recent,
            )
        }
    }

    fn split(&self) -> bool {
        matches!(self.workspace.layout, Layout::Split { .. })
    }

    /// Open (or, if already open for it, close) the floating inspector of a tile's
    /// session. Never selects it, so audio focus and the gauges' selection stay put.
    fn toggle_tile_inspector(&mut self, session: String, cx: &mut Context<Self>) {
        let same = self.inspect_tile.as_deref() == Some(session.as_str())
            && (!cfg!(feature = "silvestris-ui")
                || self.preferences.read(cx).values().inspector_open);
        let next = (!same).then_some(session);
        self.inspect_tile.clone_from(&next);
        self.send(Command::Inspect(next));
        #[cfg(feature = "silvestris-ui")]
        self.set_pane(
            Pane::Inspector,
            PaneState {
                open: self.inspect_tile.is_some(),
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
        #[cfg(feature = "silvestris-ui")]
        let shown = self.pane(pane, cx).open;
        #[cfg(not(feature = "silvestris-ui"))]
        let shown = {
            let plan = self.plan(_window, cx);
            match pane {
                Pane::Sessions => plan.sessions.is_some(),
                Pane::Inspector => plan.inspector.is_some(),
            }
        };
        if shown {
            self.close_pane(pane, cx);
        } else {
            self.open_pane(pane, cx);
        }
    }

    /// Resize the floating inspector from its inner edge; never saved.
    fn drag_overlay(&mut self, x: f32, window: &Window, cx: &App) {
        let plan = self.plan(window, cx);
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
                self.inspect_tile.as_deref() == Some(first.as_str())
                    && self.split_held.get().is_some_and(|plan| !plan.vertical)
            }
            _ => false,
        }
    }

    fn drag_to(&mut self, x: f32, window: &Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag else {
            return;
        };
        let plan = self.plan(window, cx);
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
                    view.menu = Menu::Closed;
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

    /// Cause when the controller failed to start; empty when it started.
    #[must_use]
    pub fn startup_error_text(&self) -> &str {
        &self.startup_error
    }

    fn poll(&mut self, cx: &mut Context<Self>) {
        let Some(controller) = &self.controller else {
            return;
        };
        if controller.take_activation() {
            let handle = self.window_handle;
            handle
                .update(cx, |_, window, _| window.activate_window())
                .ok();
        }
        let ui = controller.ui.clone();
        let latest = controller.latest.clone();
        let preview_visible = controller.preview_visible();
        ui.poll_started();
        let mut changed = false;
        let controllers = controller.input().controllers();
        if controllers != self.controllers {
            changed = true;
            self.controllers = controllers;
            #[cfg(feature = "silvestris-ui")]
            self.shared_sources.update(cx, |_, cx| cx.notify());
        }
        let target = self.keyboard_target();
        let (
            previews,
            selected,
            snapshot,
            surface,
            save_preferences,
            _navigation_changed,
            targets_changed,
        ) = {
            let mut update = ui.lock_update(&latest);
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
                || self.selected != update.selected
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
                || self.inspected != update.inspected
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
                        let displayed =
                            shown.contains(&id) || (!self.split() && id == self.selected);
                        let details = self.split()
                            || self.gauges_expanded
                            || !cfg!(feature = "silvestris-ui");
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
            #[cfg(feature = "silvestris-ui")]
            {
                changed |= self.gdb_panel.refresh(&update);
            }
            #[cfg(feature = "silvestris-ui")]
            self.gpu_capture.refresh(&update);

            #[cfg(feature = "silvestris-ui")]
            {
                // The public snapshot is the only workspace authority. A widget
                // gesture stays a local projection until this acknowledgement.
                let admission = self
                    .workspace_bridge
                    .acknowledge(update.workspace.clone(), update.workspace.revision);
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
            }
            #[cfg(not(feature = "silvestris-ui"))]
            self.workspace.clone_from(&update.workspace);
            if update.inspected != self.inspected {
                self.inspected.clone_from(&update.inspected);
                if let Some(old) = self.surface_image.take() {
                    cx.drop_image(old, None);
                }
            }
            // The controller clears the tile once it leaves the split or stops; a request
            // still in the queue keeps the local value until it is applied.
            if update.inspect_tile.is_none() && self.inspect_tile.is_some() {
                let requested = self.inspect_tile.as_ref();
                let shown = self.workspace.layout.visible();
                if !matches!(self.workspace.layout, Layout::Split { .. })
                    || !requested.is_some_and(|tile| shown.contains(&tile.as_str()))
                {
                    self.inspect_tile = None;
                    changed = true;
                }
            }
            if let Some(controller) = &self.controller {
                let open = if cfg!(feature = "silvestris-ui") {
                    self.preferences.read(cx).values().inspector_open
                } else if matches!(self.workspace.layout, Layout::Split { .. }) {
                    self.inspect_tile.is_some()
                } else {
                    self.preferences.read(cx).values().inspector_open
                };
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
            )
        };
        if save_preferences {
            if let Layout::Split { axis, ratio, .. } = self.workspace.layout {
                self.preferences.update(cx, |prefs, cx| {
                    prefs.mutate("split", cx, |store| {
                        store.values.split_axis = axis;
                        store.values.split_ratio = ratio;
                    });
                });
            }
        }
        changed |= self.inspection.as_ref().map(|item| Arc::as_ptr(&item.view))
            != snapshot.as_ref().map(|item| Arc::as_ptr(&item.view));
        self.set_inspection(snapshot, cx);
        if selected != self.selected {
            self.selected = selected;
        }
        // Keyboard follows the selection outside a split and the focused tile inside one;
        // what it held is released when it moves.
        if self.keyboard_target() != target {
            self.release_input();
        }
        self.retain_current_inspection(cx);
        if targets_changed {
            self.inspector_state.retain(&self.sessions);
            #[cfg(feature = "silvestris-ui")]
            self.memory_panels
                .retain(|target, _| target.resolve(&self.sessions).is_some());
            #[cfg(feature = "silvestris-ui")]
            self.snapshot_forms
                .retain(|target, _| target.resolve(&self.sessions).is_some());
            #[cfg(feature = "silvestris-ui")]
            self.timeline_forms
                .retain(|(target, _), _| target.resolve(&self.sessions).is_some());
            #[cfg(feature = "silvestris-ui")]
            self.kernel_panels
                .retain(|target, _| target.resolve(&self.sessions).is_some());
            #[cfg(feature = "silvestris-ui")]
            self.cpu_forms
                .retain(|target, _| target.resolve(&self.sessions).is_some());
            #[cfg(feature = "silvestris-ui")]
            self.breakpoint_panels
                .retain(|target, _| target.resolve(&self.sessions).is_some());
            #[cfg(feature = "silvestris-ui")]
            self.command_palettes
                .retain(|target, _| target.resolve(&self.sessions).is_some());
        }
        self.sync_inspection_selection();
        if let Some(surface) =
            surface.filter(|surface| surface.target.is_current(&self.inspected, &self.sessions))
        {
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
                #[cfg(feature = "silvestris-ui")]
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
        #[cfg(feature = "silvestris-ui")]
        if _navigation_changed || self.source_context.2 != self.selected {
            self.sync_shared_sources(cx);
        }
        #[cfg(feature = "silvestris-ui")]
        {
            if !self.tiled_stale {
                self.refresh_auto_axis(cx);
            }
            self.publish_render_observations(cx);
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
            .find(|summary| summary.info.id == self.selected)
    }

    /// One read-only resolution of presentation focus, selection, row and inspector.
    fn targeting(&self) -> targeting::Targeting {
        targeting::Targeting::resolve(
            &self.workspace,
            &self.sessions,
            &self.selected,
            &self.inspected,
            None,
        )
    }

    /// The console that owns keyboard input and global commands.
    fn focused_summary(&self) -> Option<&SessionSummary> {
        self.targeting().focused_summary(&self.sessions)
    }

    /// A named console missing from the committed snapshot yields no target
    /// rather than silently creating an unrelated one.
    #[cfg(not(feature = "silvestris-ui"))]
    fn open_target(&self, id: Option<&str>) -> Option<OpenTarget> {
        match id {
            None => Some(OpenTarget::new()),
            Some(id) => self
                .sessions
                .iter()
                .find(|summary| summary.info.id == id)
                .map(|summary| OpenTarget::existing(SessionTarget::from_summary(summary))),
        }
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
        // Preview windows have no supervisor; their registry dispatch still exercises
        // the same controls by updating the seeded committed projection.
        #[cfg(test)]
        if self.controller.is_none() {
            let tile = usize::from(viewport == workspace::Viewport::Second);
            match &mut self.workspace.layout {
                workspace::Layout::Split { screens: tiles, .. } => tiles[tile] = screens,
                workspace::Layout::Single {
                    screens: current, ..
                } if tile == 0 => {
                    *current = screens;
                }
                _ => return,
            }
            self.workspace.revision += 1;
            return;
        }
        self.send(Command::Workspace(workspace::Operation::SetScreenLayout {
            viewport,
            screens,
        }));
    }

    fn select(&mut self, id: String) {
        self.release_input();
        self.menu = Menu::Closed;
        self.selected = id.clone();
        self.send(Command::Select(id));
    }

    fn create(&mut self, kind: SessionKind, asset: Option<String>) {
        self.menu = Menu::Closed;
        self.send(Command::Create { kind, asset });
    }

    fn toggle_run(&mut self) {
        let Some(summary) = self.focused_summary() else {
            return;
        };
        let id = summary.info.id.clone();
        if summary.telemetry.playing {
            self.send(Command::Pause(id));
        } else if summary.info.asset.is_some() {
            self.send(Command::Play(id));
        }
    }

    fn step(&mut self) {
        if let Some(summary) = self.focused_summary() {
            if summary.info.asset.is_some() {
                let id = summary.info.id.clone();
                self.send(Command::Step(id));
            }
        }
    }

    #[cfg(feature = "silvestris-ui")]
    fn open_file(&mut self, window: &mut Window, target: OpenTarget, cx: &mut Context<Self>) {
        use silvestris::file_panel::OpenPanel;

        if !self.control || self.controller.is_none() || self.has_confirmation() {
            return;
        }
        self.menu = Menu::Closed;
        self.release_input();
        let owner = cx.entity().downgrade();
        let directory = self
            .file_provider
            .home()
            .unwrap_or_else(|| self.file_provider.root());
        let state_store = std::rc::Rc::new(LotusOpenPanelStates {
            owner: owner.clone(),
            state: self.panel_state.clone(),
        });
        OpenPanel::new(self.file_provider.clone())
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

    #[cfg(not(feature = "silvestris-ui"))]
    fn open_file(&mut self, target: OpenTarget, cx: &mut Context<Self>) {
        self.menu = Menu::Closed;
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open homebrew (.3dsx)".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            if let Some(path) = paths.into_iter().next() {
                let _ = this.update(cx, |view, _| {
                    view.send(Command::OpenFile {
                        target: target.clone(),
                        path,
                    })
                });
            }
        })
        .detach();
    }

    /// Put the full local failure report (with log tails) on the clipboard. Local only.
    #[cfg_attr(feature = "silvestris-ui", allow(dead_code))]
    fn copy_failure_report(&mut self, session: String, cx: &mut Context<Self>) {
        let Some(controller) = &self.controller else {
            return;
        };
        let host = controller.host().clone();
        cx.spawn(async move |_, cx| {
            // tokio::sync::Mutex needs no Tokio runtime to be awaited.
            let text = match host.failure_report(&session).await {
                Ok(Some(report)) => report,
                Ok(None) => "no failure recorded for this session".to_string(),
                Err(error) => format!("failure report unavailable: {error}"),
            };
            cx.update(|cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text)));
        })
        .detach();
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
        let Some(controller) = &self.controller else {
            return;
        };
        let keyboard = self.keyboard_target();
        let pointer = self
            .touch_session
            .clone()
            .filter(|id| self.sessions.iter().any(|s| s.info.id == *id))
            .or_else(|| keyboard.clone());
        let input = controller.input();
        input.keyboard_keys(keyboard.as_deref(), self.keys.clone());
        input.pointer(pointer.as_deref(), self.touching);
    }

    fn release_input(&mut self) {
        self.keys.clear();
        self.touching = None;
        self.publish_input();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The confirmation sheet is keyboard-modal. In particular, Escape must
        // reach its alert handler instead of Lotus's root key handler, which
        // would move focus back to the workspace before the sheet can cancel.
        #[cfg(feature = "silvestris-ui")]
        {
            if self.shared_commands.has_confirmation() {
                return;
            }
        }
        let modifiers = &event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();
        if modifiers.control && modifiers.shift && self.split() && self.split_shortcut(key) {
            return;
        }
        if modifiers.control {
            match key {
                "b" => self.toggle_pane(Pane::Sessions, window, cx),
                "i" if self.split() && !cfg!(feature = "silvestris-ui") => {
                    if let Some(session) = self.keyboard_target() {
                        self.toggle_tile_inspector(session, cx);
                    }
                }
                "i" => self.toggle_pane(Pane::Inspector, window, cx),
                "[" | "]" => self.show_panel(self.inspection_panel.cycle(key == "]"), cx),
                digit => {
                    if let Some(panel) = digit
                        .parse::<usize>()
                        .ok()
                        .and_then(|n| n.checked_sub(1))
                        .and_then(|n| Panel::RAIL.get(n))
                    {
                        self.show_panel(*panel, cx);
                    }
                }
            }
            // Ctrl+O needs a context and is handled in the root listener.
            cx.notify();
            return;
        }
        match key {
            "tab" => {
                if modifiers.shift {
                    window.focus_prev(cx);
                } else {
                    window.focus_next(cx);
                }
                self.release_input();
                return;
            }
            "escape" => {
                // Cancels a drag-and-drop or divider drag without committing it.
                if cx.stop_active_drag(window) {
                    self.drop_target = None;
                    self.ratio_drag = None;
                    cx.notify();
                }
                self.menu = Menu::Closed;
                cx.notify();
                window.focus(&self.focus, cx);
                return;
            }
            _ => {}
        }
        // A focused control owns Enter/Space; game keys apply only while the
        // window itself has focus (Esc or a click on the screens returns it).
        if !self.focus.is_focused(window) {
            return;
        }
        // Keys handled here are `lotus_input::layout::RESERVED_KEYS`, which bindings may
        // not use; a held repeat of one must not reach the session either.
        match key {
            "space" if !event.is_held => self.toggle_run(),
            "." if !event.is_held => self.step(),
            key if lotus_input::layout::reserved_key(key).is_some() => {}
            // A repeat can arrive after focus returns from Settings or another app.
            // Only a fresh press may start a game binding in this window.
            key if !event.is_held || self.keys.contains(key) => self.button(key, true),
            _ => {}
        }
    }

    /// A game key went down or up. Which 3DS input it means is the target session's layout.
    fn button(&mut self, key: &str, down: bool) {
        let changed = if down {
            self.keys.insert(key.to_string())
        } else {
            self.keys.remove(key)
        };
        if changed {
            self.publish_input();
        }
    }

    /// Touch on `session`'s bottom screen. A touch starting on another tile first lifts
    /// the one held on the previous tile.
    #[cfg_attr(feature = "silvestris-ui", allow(dead_code))]
    fn touch(&mut self, session: &str, x: f32, y: f32) {
        let coordinate = self.tiles.get(session).and_then(|tile| {
            tile.touch
                .lock()
                .ok()
                .and_then(|rect| rect.as_ref().and_then(|rect| rect.map_logical(x, y)))
        });
        self.touch_at(session, coordinate);
    }

    /// Touch already inverted through the drawn bottom screen. `None` means the
    /// pointer missed the console body; a held touch is lifted.
    fn touch_at(&mut self, session: &str, coordinate: Option<(u16, u16)>) {
        if self.touch_session.as_deref() != Some(session) {
            self.touching = None;
            self.publish_input();
            self.touch_session = Some(session.to_string());
        }
        self.touching = coordinate;
        self.publish_input();
    }

    /// Give keyboard input to a tile of the split. Takes effect when the workspace
    /// publishes the change; [`Self::poll`] then releases what the previous tile held.
    #[cfg_attr(feature = "silvestris-ui", allow(dead_code))]
    fn focus_viewport(&mut self, viewport: Viewport) {
        if self.workspace.focused_viewport != viewport {
            self.send(Command::Workspace(Operation::FocusViewport { viewport }));
        }
    }

    fn release_touch(&mut self) {
        self.touching = None;
        self.publish_input();
    }

    // ---- sidebar -------------------------------------------------------------

    fn render_sidebar(&self, plan: &Plan, cx: &mut Context<Self>) -> AnyElement {
        let theme = theme::palette(cx);
        let Some(width) = plan.sessions else {
            #[cfg(not(feature = "silvestris-ui"))]
            return self.render_rail(plan, cx);
            #[cfg(feature = "silvestris-ui")]
            return gpui::Empty.into_any_element();
        };
        #[cfg(feature = "silvestris-ui")]
        let list = div()
            .flex_1()
            .min_h_0()
            .child(self.shared_sources.clone())
            .into_any_element();
        #[cfg(not(feature = "silvestris-ui"))]
        let list = {
            let tree = session_tree::session_tree(&self.sessions);
            let mut list = div()
                .id("session-tree")
                .flex()
                .flex_col()
                .flex_1()
                .gap(px(2.0))
                .py_1()
                .overflow_y_scroll();
            if tree.is_empty() {
                list = list.child(
                    div()
                        .px_4()
                        .py_2()
                        .text_size(px(theme.small_size))
                        .text_color(theme.text_muted)
                        .child("No sessions running."),
                );
            }
            for node in &tree {
                match node {
                    TreeNode::Card {
                        card,
                        primary,
                        secondaries,
                    } => {
                        list = list.child(match primary {
                            Some(primary) => {
                                self.session_row(primary, Depth::Top, cx).into_any_element()
                            }
                            None => self.offline_card_row(card, cx).into_any_element(),
                        });
                        for secondary in secondaries {
                            list = list.child(self.session_row(secondary, Depth::Nested, cx));
                        }
                    }
                    TreeNode::Detached(secondary) => {
                        list = list.child(self.session_row(secondary, Depth::Top, cx));
                    }
                }
            }
            list.into_any_element()
        };
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(width))
            .h_full()
            .bg(theme.sidebar)
            .when(!cfg!(feature = "silvestris-ui"), |sidebar| {
                sidebar.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .h(px(TOOLBAR_HEIGHT))
                        .px_4()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().size(px(10.0)).rounded(px(2.0)).bg(theme.text))
                                .child(
                                    div()
                                        .text_size(px(theme.ui_size))
                                        .font_weight(theme.workspace_heading_weight)
                                        .child("LOTUS"),
                                ),
                        )
                        .child(
                            icon_button(
                                theme,
                                "collapse",
                                Icon::ChevronLeft,
                                "Collapse sidebar (Ctrl+B)",
                            )
                            .on_click(cx.listener(
                                |view, _: &ClickEvent, _, cx| {
                                    view.close_pane(Pane::Sessions, cx);
                                },
                            )),
                        ),
                )
            })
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
                            icon_button(theme, "new-session", Icon::Plus, "New session").on_click(
                                cx.listener(|view, event: &ClickEvent, window, cx| {
                                    #[cfg(feature = "silvestris-ui")]
                                    view.open_new_session_menu(event, window, cx);
                                    #[cfg(not(feature = "silvestris-ui"))]
                                    {
                                        let _ = (event, window, cx);
                                        view.menu = match view.menu {
                                            Menu::NewSession => Menu::Closed,
                                            _ => Menu::NewSession,
                                        };
                                    }
                                }),
                            ),
                        )
                    }),
            )
            .child(list)
            .child(self.render_controllers(cx))
            .when(!cfg!(feature = "silvestris-ui"), |sidebar| {
                sidebar.child(self.render_sidebar_footer(cx))
            })
            .when(!cfg!(feature = "silvestris-ui"), |sidebar| {
                sidebar.child(self.divider(Pane::Sessions, cx))
            })
            .children({
                #[cfg(feature = "silvestris-ui")]
                let menu: Option<gpui::Empty> = None;
                #[cfg(not(feature = "silvestris-ui"))]
                let menu = (self.menu == Menu::NewSession).then(|| self.render_new_menu(cx));
                menu
            })
            .into_any_element()
    }

    #[cfg(not(feature = "silvestris-ui"))]
    fn render_rail(&self, plan: &Plan, cx: &mut Context<Self>) -> AnyElement {
        let theme = theme::palette(cx);
        let squeezed = plan.squeezed == Some(Pane::Sessions);
        let mut rail = div()
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .flex_none()
            .w(px(layout::SESSION_RAIL))
            .h_full()
            .bg(theme.sidebar)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(px(TOOLBAR_HEIGHT))
                    .w_full()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        icon_button(
                            theme,
                            "expand",
                            Icon::ChevronRight,
                            if squeezed {
                                "Expand sidebar (Ctrl+B); resizing the window may be needed"
                            } else {
                                "Expand sidebar (Ctrl+B)"
                            },
                        )
                        .on_click(cx.listener(
                            |view, _: &ClickEvent, _, cx| {
                                view.open_pane(Pane::Sessions, cx);
                            },
                        )),
                    ),
            );
        let mut chips = div()
            .id("session-rail")
            .flex()
            .flex_col()
            .flex_1()
            .items_center()
            .gap_1()
            .py_2()
            .overflow_y_scroll();
        for node in session_tree::session_tree(&self.sessions) {
            let rows: Vec<(SessionSummary, Depth)> = match node {
                TreeNode::Card {
                    primary,
                    secondaries,
                    ..
                } => primary
                    .map(|primary| (primary, Depth::Top))
                    .into_iter()
                    .chain(secondaries.into_iter().map(|s| (s, Depth::Nested)))
                    .collect(),
                TreeNode::Detached(summary) => vec![(summary, Depth::Top)],
            };
            for (summary, depth) in rows {
                let id = summary.info.id.clone();
                let selected = id == self.selected;
                let label = session_tree::session_label(&summary.info);
                let initial = label.chars().next().unwrap_or('?').to_ascii_uppercase();
                let size = if depth == Depth::Top { 32.0 } else { 24.0 };
                let tip = format!("{label} · {}", state_name(&summary));
                chips = chips.child(with_tooltip(
                    div()
                        .id(SharedString::from(format!("chip-{id}")))
                        .tab_index(0)
                        .relative()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(size))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(if selected {
                            theme.border_strong
                        } else {
                            theme.border
                        })
                        .when(selected, |chip| chip.bg(theme.action_pressed))
                        .when(depth == Depth::Nested, |chip| chip.border_dashed())
                        .hover(|style| style.bg(theme.action_hover))
                        .focus_visible(|style| style.border_color(theme.focus_ring))
                        .cursor_pointer()
                        .text_size(px(theme.small_size))
                        .text_color(theme.text_secondary)
                        .child(initial.to_string())
                        .child(
                            div()
                                .absolute()
                                .top(px(-2.0))
                                .right(px(-2.0))
                                .size(px(7.0))
                                .rounded_full()
                                .bg(state_colour(theme, &summary)),
                        )
                        .on_click(cx.listener(move |view, _: &ClickEvent, _, _| {
                            view.select(id.clone());
                        })),
                    tip,
                ));
            }
        }
        rail = rail
            .child(chips)
            .child(
                div()
                    .flex()
                    .justify_center()
                    .w_full()
                    .py_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(self.preferences_button(cx)),
            )
            .child(self.divider(Pane::Sessions, cx));
        rail.into_any_element()
    }

    fn preferences_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::palette(cx);
        icon_button(theme, "preferences", Icon::Gear, "Settings (Ctrl+,)").on_click(cx.listener(
            |view, _: &ClickEvent, _, cx| {
                view.open_settings(crate::settings_window::Target::Global, cx)
            },
        ))
    }

    /// Open (or focus) the one Settings window on `target` (lotus#53).
    fn open_settings(&mut self, target: crate::settings_window::Target, cx: &mut Context<Self>) {
        self.menu = Menu::Closed;
        let host = self.controller.as_ref().map(|c| c.host().clone());
        let lotus = cx.weak_entity();
        let control = self.control;
        cx.defer(move |cx| crate::settings_window::open(cx, lotus, host, control, target));
    }

    /// A `lotus.desktop.*` value from `desktop.json` (default when unset or unknown).
    pub(crate) fn preference(&self, key: &str, cx: &App) -> serde_json::Value {
        let field = key.strip_prefix("lotus.desktop.").unwrap_or(key);
        serde_json::to_value(self.preferences.read(cx).values())
            .ok()
            .and_then(|values| values.get(field).cloned())
            .unwrap_or_default()
    }

    /// Change one `lotus.desktop.*` value after checking it against the registry, save
    /// `desktop.json` and apply it. Rich Presence stays off while the application ID is
    /// unusable, as the popover it replaces did.
    pub(crate) fn set_preference(
        &mut self,
        key: &str,
        value: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        let Some(descriptor) = lotus_settings::Registry::builtin().get(key) else {
            return;
        };
        if descriptor.validate(&value).is_err() {
            return;
        }
        if key == "lotus.desktop.discord_presence"
            && value == serde_json::Value::Bool(true)
            && crate::presence::application_id(self.preferences.read(cx).values()).is_none()
        {
            return;
        }
        let field = key.strip_prefix("lotus.desktop.").unwrap_or(key);
        let Ok(serde_json::Value::Object(mut values)) =
            serde_json::to_value(self.preferences.read(cx).values())
        else {
            return;
        };
        values.insert(field.to_string(), value);
        let Ok(updated) = serde_json::from_value(serde_json::Value::Object(values)) else {
            return;
        };
        self.preferences.update(cx, |prefs, cx| {
            prefs.mutate("desktop", cx, |store| {
                store.values = updated;
            });
        });
        #[cfg(feature = "silvestris-ui")]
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

    /// Split orientation and ratio as drawn, for drop zones and the divider (lotus#68).
    fn drawn_split(&self) -> (bool, f32) {
        let vertical = self.split_held.get().is_some_and(|plan| plan.vertical);
        let ratio = match &self.workspace.layout {
            Layout::Split { ratio, .. } => self.ratio_drag.unwrap_or(*ratio),
            _ => workspace::RATIO_DEFAULT,
        };
        (vertical, ratio)
    }

    #[cfg_attr(feature = "silvestris-ui", allow(dead_code))]
    fn session_drag(&self, session: &str, source: Source) -> SessionDrag {
        SessionDrag {
            session: session.to_string(),
            label: format!(
                "{} {}",
                self.session_name(session),
                session_tree::short_id(session)
            ),
            source,
            revision: self.workspace.revision,
        }
    }

    /// Commit a dropped session at the target its preview showed. The operation carries
    /// the revision the drag started on, so a layout changed meanwhile refuses it.
    fn drop_session(&mut self, drag: &SessionDrag) {
        let Some((target, _)) = self.drop_target.take() else {
            return;
        };
        // Ended while it was being dragged.
        if !self.sessions.iter().any(|s| s.info.id == drag.session) {
            return;
        }
        let (vertical, _) = self.drawn_split();
        let Some(operation) = tiling::operation(drag, target, &self.workspace.layout, vertical)
        else {
            return;
        };
        self.send(Command::WorkspaceAt(operation, drag.revision));
    }

    /// Track a session drag over the stage: the target under the pointer and its preview.
    #[cfg_attr(feature = "silvestris-ui", allow(dead_code))]
    fn drag_over_stage(&mut self, event: &DragMoveEvent<SessionDrag>, cx: &mut Context<Self>) {
        let (bounds, at) = (event.bounds, event.event.position);
        let target = if bounds.contains(&at) {
            let (vertical, ratio) = self.drawn_split();
            let (x, y) = (
                f32::from(at.x - bounds.origin.x),
                f32::from(at.y - bounds.origin.y),
            );
            let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let size = if vertical { h } else { w };
            // Hit testing uses the spans this window drew this frame.
            let metrics = Metrics::resolve(cx);
            let split = tiling::split_point(size, metrics.content_padding, metrics.tile_gap, ratio)
                / size.max(1.0);
            tiling::stage_target(
                event.drag(cx),
                &self.workspace.layout,
                (x, y, w, h),
                vertical,
                ratio,
                (metrics.content_padding, metrics.tile_gap),
            )
            .map(|target| (target, tiling::preview(target, vertical, split)))
        } else if self
            .drop_target
            .is_some_and(|(target, _)| target == Target::Sidebar)
        {
            return;
        } else {
            None
        };
        if self.drop_target != target {
            self.drop_target = target;
            cx.notify();
        }
    }

    /// Track a session drag over the sidebar: a tile dropped there returns to it.
    fn drag_over_sidebar(&mut self, event: &DragMoveEvent<SessionDrag>, cx: &mut Context<Self>) {
        let inside = event.bounds.contains(&event.event.position);
        let target = if inside {
            let (vertical, _) = self.drawn_split();
            tiling::operation(
                event.drag(cx),
                Target::Sidebar,
                &self.workspace.layout,
                vertical,
            )
            .map(|_| (Target::Sidebar, (0.0, 0.0, 1.0, 1.0)))
        } else if self
            .drop_target
            .is_some_and(|(target, _)| target == Target::Sidebar)
        {
            None
        } else {
            return;
        };
        if self.drop_target != target {
            self.drop_target = target;
            cx.notify();
        }
    }

    /// Keyboard equivalents of the drag actions in a split (lotus#68): Ctrl+Shift+H/V
    /// left/right or top/bottom, R swap, W return the unfocused tile to the sidebar,
    /// Left/Up and Right/Down move the divider by 5%, D equalizes it. Shifted symbols are
    /// avoided: GPUI on Windows reports Ctrl+Shift+, as "<" without shift.
    fn split_shortcut(&mut self, key: &str) -> bool {
        let Layout::Split {
            first,
            second,
            ratio,
            ..
        } = &self.workspace.layout
        else {
            return false;
        };
        let keep = match self.workspace.focused_viewport {
            Viewport::First => first.clone(),
            Viewport::Second => second.clone(),
        };
        let step = |delta: f32| Operation::SetRatio {
            ratio: (ratio + delta).clamp(workspace::RATIO_MIN, workspace::RATIO_MAX),
        };
        let operation = match key.to_ascii_lowercase().as_str() {
            "h" => Operation::SetAxis {
                axis: Axis::Horizontal,
            },
            "v" => Operation::SetAxis {
                axis: Axis::Vertical,
            },
            "r" => Operation::Swap,
            "w" => {
                self.send(Command::WorkspaceAt(
                    Operation::Untile { keep: Some(keep) },
                    self.workspace.revision,
                ));
                return true;
            }
            "left" | "up" => step(-0.05),
            "right" | "down" => step(0.05),
            "d" => Operation::SetRatio {
                ratio: workspace::RATIO_DEFAULT,
            },
            _ => return false,
        };
        // Keyboard actions commit against the revision they were invoked at;
        // a newer layout is never overwritten by a stale key.
        self.send(Command::WorkspaceAt(operation, self.workspace.revision));
        true
    }

    /// The stage as a drop target for sessions and the divider, with the snap preview.
    #[cfg_attr(feature = "silvestris-ui", allow(dead_code))]
    fn render_drop_stage(&self, stage: AnyElement, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::palette(cx);
        let preview = self
            .drop_target
            .filter(|(target, _)| *target != Target::Sidebar)
            .map(|(_, rect)| rect);
        div()
            .id("drop-stage")
            .debug_selector(|| "drop-stage".into())
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(stage)
            .on_drag_move(
                cx.listener(|view, event: &DragMoveEvent<SessionDrag>, _, cx| {
                    view.drag_over_stage(event, cx)
                }),
            )
            .on_drag_move(
                cx.listener(|view, event: &DragMoveEvent<DividerDrag>, _, cx| {
                    let (vertical, _) = view.drawn_split();
                    let (bounds, at) = (event.bounds, event.event.position);
                    let (pos, size) = if vertical {
                        (at.y - bounds.origin.y, bounds.size.height)
                    } else {
                        (at.x - bounds.origin.x, bounds.size.width)
                    };
                    let metrics = Metrics::resolve(cx);
                    let ratio = tiling::ratio_at(
                        f32::from(pos),
                        f32::from(size),
                        metrics.content_padding,
                        metrics.tile_gap,
                    );
                    if view.ratio_drag != Some(ratio) {
                        view.ratio_drag = Some(ratio);
                        cx.notify();
                    }
                }),
            )
            .on_drop(cx.listener(|view, drag: &SessionDrag, _, cx| {
                view.drop_session(drag);
                cx.notify();
            }))
            .children(preview.map(|(x, y, w, h)| {
                div()
                    .absolute()
                    .left(relative(x))
                    .top(relative(y))
                    .w(relative(w))
                    .h(relative(h))
                    .p_2()
                    .child(
                        div()
                            .size_full()
                            .rounded(crate::ui_scale::ui_px(8.0, cx))
                            .border_2()
                            .border_color(theme.info)
                            .bg(theme.info.opacity(0.12)),
                    )
            }))
    }

    /// The sidebar as a drop target: a tile dragged here leaves the split, still running.
    fn render_drop_sidebar(&self, sidebar: AnyElement, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::palette(cx);
        let active = self
            .drop_target
            .is_some_and(|(target, _)| target == Target::Sidebar);
        let root = div()
            .id("drop-sidebar")
            .relative()
            .flex()
            .flex_none()
            .h_full()
            .child(sidebar)
            .on_drag_move(
                cx.listener(|view, event: &DragMoveEvent<SessionDrag>, _, cx| {
                    view.drag_over_sidebar(event, cx)
                }),
            )
            .on_drop(cx.listener(|view, drag: &SessionDrag, _, cx| {
                view.drop_session(drag);
                cx.notify();
            }));
        #[cfg(feature = "silvestris-ui")]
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
        #[cfg(not(feature = "silvestris-ui"))]
        let highlight = active;
        #[cfg(feature = "silvestris-ui")]
        let highlight = active || self.tile_over_sidebar;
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

    #[cfg(not(feature = "silvestris-ui"))]
    fn session_row(
        &self,
        summary: &SessionSummary,
        depth: Depth,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = theme::palette(cx);
        let id = summary.info.id.clone();
        let selected = id == self.selected;
        let group = SharedString::from(format!("row-{id}"));
        let is_primary = matches!(summary.info.kind, SessionKind::Primary { .. });
        let fork = match (&summary.info.kind, &summary.info.asset) {
            (SessionKind::Primary { card }, asset) => Some((card.clone(), asset.clone())),
            _ => None,
        };
        let label = session_tree::session_label(&summary.info);
        // Running, loaded sessions can be dragged onto the stage (lotus#68).
        let draggable = summary.info.asset.is_some() && summary.telemetry.state.is_active();
        let drag = self.session_drag(&id, Source::Row);
        let mut name = div()
            .flex()
            .items_center()
            .gap_1()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .truncate()
                    .text_size(px(theme.ui_size))
                    .text_color(if selected {
                        theme.text
                    } else {
                        theme.text_secondary
                    })
                    .child(label),
            );
        if !is_primary {
            name = name.child(
                div()
                    .flex_none()
                    .font_family(theme.mono)
                    .text_size(px(theme.small_size))
                    .text_color(theme.text_muted)
                    .child(session_tree::short_id(&id)),
            );
        }
        let stop_id = id.clone();
        let mut actions = div()
            .flex()
            .flex_none()
            .gap(px(2.0))
            .invisible()
            .group_hover(group.clone(), |style| style.visible());
        if let Some((card, asset)) = fork.filter(|_| self.control) {
            actions = actions.child(
                icon_button(
                    theme,
                    SharedString::from(format!("fork-{id}")),
                    Icon::Plus,
                    "Secondary from this card",
                )
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    view.create(
                        SessionKind::Secondary {
                            parent: Some(card.clone()),
                        },
                        asset.clone(),
                    );
                })),
            );
        }
        if let SessionKind::Primary { card } = &summary.info.kind {
            let card = card.clone();
            actions = actions.child(
                icon_button(
                    theme,
                    SharedString::from(format!("card-settings-{id}")),
                    Icon::Gear,
                    "Card settings",
                )
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    view.open_settings(crate::settings_window::Target::Card(card.clone()), cx);
                })),
            );
        }
        if let Some(tile) = self.tile_with(summary) {
            actions = actions.child(
                icon_button(
                    theme,
                    SharedString::from(format!("tile-{id}")),
                    Icon::SideBySide,
                    "Show beside the current view",
                )
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    view.send(Command::Workspace(tile.clone()));
                })),
            );
        }
        if self.control {
            actions = actions.child(
                icon_button(
                    theme,
                    SharedString::from(format!("stop-{id}")),
                    Icon::Close,
                    if is_primary {
                        "Stop (card data is kept)"
                    } else {
                        "Stop and discard"
                    },
                )
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    view.send(Command::Stop(stop_id.clone()));
                })),
            );
        }
        div()
            .id(SharedString::from(format!("session-{id}")))
            .group(group.clone())
            .relative()
            .flex()
            .items_center()
            .gap_2()
            .h(px(30.0))
            .mx_2()
            .pl(px(if depth == Depth::Nested { 30.0 } else { 10.0 }))
            .pr_1()
            .rounded(px(6.0))
            .cursor_pointer()
            .when(selected, |row| row.bg(theme.action_pressed))
            .when(!selected, |row| {
                row.hover(|style| style.bg(theme.action_hover))
            })
            .when(depth == Depth::Nested, |row| {
                row.child(
                    div()
                        .absolute()
                        .left(px(16.0))
                        .top_0()
                        .bottom_0()
                        .w(px(1.0))
                        .bg(theme.border_strong),
                )
            })
            .child(state_dot(theme, summary, is_primary, cx))
            .child(name)
            .child(
                div()
                    .flex_none()
                    .font_family(theme.mono)
                    .text_size(px(theme.small_size))
                    .text_color(theme.text_muted)
                    .group_hover(group, |style| style.invisible())
                    .child(row_meta(summary)),
            )
            .child(div().absolute().right(px(4.0)).child(actions))
            .when(draggable, |row| {
                row.on_drag(drag, |drag: &SessionDrag, _, _, cx| {
                    cx.new(|_| DragGhost(drag.label.clone().into()))
                })
            })
            .on_click(cx.listener(move |view, _: &ClickEvent, _, _| view.select(id.clone())))
    }

    #[cfg(not(feature = "silvestris-ui"))]
    fn offline_card_row(&self, card: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::palette(cx);
        let mounted = card.to_string();
        div()
            .id(SharedString::from(format!("offline-{card}")))
            .group("offline")
            .flex()
            .items_center()
            .gap_2()
            .h(px(30.0))
            .mx_2()
            .pl(px(10.0))
            .pr_1()
            .rounded(px(6.0))
            .child(
                div()
                    .size(px(8.0))
                    .rounded(px(2.0))
                    .border_1()
                    .border_color(theme.border_strong),
            )
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .text_size(px(theme.ui_size))
                    .text_color(theme.text_muted)
                    .child(card.to_string()),
            )
            .child({
                let card = card.to_string();
                icon_button(
                    theme,
                    SharedString::from(format!("card-settings-{card}")),
                    Icon::Gear,
                    "Card settings",
                )
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    view.open_settings(crate::settings_window::Target::Card(card.clone()), cx);
                }))
            })
            .when(self.control, |row| {
                row.child(
                    icon_button(
                        theme,
                        SharedString::from(format!("mount-{card}")),
                        Icon::Play,
                        "Start primary session",
                    )
                    .on_click(cx.listener(
                        move |view, _: &ClickEvent, _, _| {
                            view.create(
                                SessionKind::Primary {
                                    card: mounted.clone(),
                                },
                                None,
                            );
                        },
                    )),
                )
            })
    }

    #[cfg(not(feature = "silvestris-ui"))]
    fn render_new_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::palette(cx);
        let mounted: Vec<&str> = self
            .sessions
            .iter()
            .filter_map(|summary| match &summary.info.kind {
                SessionKind::Primary { card } => Some(card.as_str()),
                SessionKind::Secondary { .. } => None,
            })
            .collect();
        let mut menu = popover(theme, "new-session-menu")
            .top(px(TOOLBAR_HEIGHT + 34.0))
            .left(px(8.0))
            .right(px(8.0))
            .on_mouse_down_out(cx.listener(|view, _, _, _| view.menu = Menu::Closed))
            .child(menu_heading(theme, "PRIMARY · PERSISTENT SD"));
        for card in self.cards.iter().filter(|p| !mounted.contains(&p.as_str())) {
            let name = card.clone();
            menu = menu.child(
                menu_item(
                    theme,
                    SharedString::from(format!("open-{card}")),
                    card.clone(),
                    "open",
                )
                .on_click(cx.listener(move |view, _: &ClickEvent, _, _| {
                    view.create(SessionKind::Primary { card: name.clone() }, None);
                })),
            );
        }
        let fresh = session_tree::next_card_name(&self.cards);
        menu = menu
            .child(
                menu_item(theme, "new-card", "New card", fresh.clone()).on_click(cx.listener(
                    move |view, _: &ClickEvent, _, _| {
                        view.create(
                            SessionKind::Primary {
                                card: fresh.clone(),
                            },
                            None,
                        );
                    },
                )),
            )
            .child(div().h(px(1.0)).my_1().bg(theme.border))
            .child(menu_heading(theme, "SECONDARY · DISCARDED ON STOP"))
            .child(
                menu_item(theme, "new-empty", "Empty", "blank SD").on_click(cx.listener(
                    |view, _: &ClickEvent, _, _| {
                        view.create(SessionKind::Secondary { parent: None }, None);
                    },
                )),
            );
        for card in self.cards.iter() {
            let parent = card.clone();
            menu = menu.child(
                menu_item(
                    theme,
                    SharedString::from(format!("copy-{card}")),
                    format!("Copy of {card}"),
                    "snapshot",
                )
                .on_click(cx.listener(move |view, _: &ClickEvent, _, _| {
                    view.create(
                        SessionKind::Secondary {
                            parent: Some(parent.clone()),
                        },
                        None,
                    );
                })),
            );
        }
        menu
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

    #[cfg(feature = "silvestris-ui")]
    pub(crate) fn input_routing(&self) -> Option<Arc<crate::input_routing::InputRouting>> {
        self.controller
            .as_ref()
            .map(|controller| controller.input().clone())
    }

    #[cfg(feature = "silvestris-ui")]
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
            .any(|s| s.info.id == self.selected)
            .then(|| self.selected.clone());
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
                        row.child(compact_tooltip(
                            small_button(theme, "identify-controller", label, Tone::Plain, true)
                                .on_click(cx.listener(|view, _: &ClickEvent, _, _| {
                                    if let Some(controller) = &view.controller {
                                        controller.input().identify();
                                    }
                                })),
                            "Highlight the next controller that presses a button",
                        ))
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
                row = row.child(compact_tooltip(
                    small_button(theme, format!("assign-{device}"), label, Tone::Plain, true)
                        .on_click(cx.listener(move |view, _: &ClickEvent, _, _| {
                            view.assign_controller(device, Some(session.clone()), replace);
                        })),
                    tip,
                ));
            }
            if pad.session.is_some() && self.control {
                row = row.child(
                    small_button(
                        theme,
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

    fn render_sidebar_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::palette(cx);
        let (colour, text) = match self.mcp {
            McpLink::Attached => (theme.success, "MCP attached"),
            McpLink::Shared => (theme.success, "Shared MCP ready"),
            McpLink::Closed => (theme.warning, "MCP disconnected"),
            McpLink::Off => (theme.border_strong, "MCP off"),
        };
        let slots = format!("{} / {}", self.sessions.len(), self.max_sessions);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .pl_4()
            .pr_2()
            .py_2()
            .border_t_1()
            .border_color(theme.border)
            .text_size(px(theme.small_size))
            .text_color(theme.text_muted)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .size(crate::ui_scale::ui_px(6.0, cx))
                            .rounded_full()
                            .bg(colour),
                    )
                    .child(div().flex_1().truncate().child(text))
                    .child(div().font_family(theme.mono).child(slots))
                    .child(self.preferences_button(cx)),
            )
            .when_some(self.artifacts.as_ref(), |footer, usage| {
                // Quota and retention at a glance; details per session in lotus_status.
                let pinned: usize = usage.sessions.values().map(|s| s.pinned).sum();
                footer.child(div().font_family(theme.mono).truncate().child(format!(
                    "artifacts {}/{} · {}/{} MiB · {pinned} pinned",
                    usage.count,
                    usage.max_count,
                    usage.bytes >> 20,
                    usage.max_bytes >> 20
                )))
            })
            .when(!self.control, |footer| footer.child("Read-only host"))
    }

    // ---- main ----------------------------------------------------------------

    /// Session toolbar. Run/Pause and Step stay visible at every width; the
    /// rest become icons, then move into the overflow menu
    /// ([`layout::toolbar_density`]).
    #[cfg(not(feature = "silvestris-ui"))]
    fn render_toolbar(&self, density: ToolbarDensity, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::palette(cx);
        let mut bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(px(TOOLBAR_HEIGHT))
            .px_4()
            .border_b_1()
            .border_color(theme.border);
        let Some(summary) = self.focused_summary() else {
            return bar.child(
                div()
                    .text_size(px(theme.ui_size))
                    .text_color(theme.text_muted)
                    .child("No session selected"),
            );
        };
        let id = summary.info.id.clone();
        let telemetry = &summary.telemetry;
        let loaded = summary.info.asset.is_some();
        let active = telemetry.state.is_active();
        let (kind_label, kind_detail) = match &summary.info.kind {
            SessionKind::Primary { card } => ("PRIMARY", format!("card {card}")),
            SessionKind::Secondary {
                parent: Some(parent),
            } => ("SECONDARY", format!("copy of {parent}")),
            SessionKind::Secondary { parent: None } => ("SECONDARY", "empty".to_string()),
        };
        let detail = match (&summary.info.kind, summary.info.asset.as_deref()) {
            // A secondary is already named after its content.
            (SessionKind::Secondary { .. }, Some(_)) => format!(
                "{kind_detail} · {} · {}",
                session_tree::short_id(&id),
                state_name(summary)
            ),
            (_, asset) => format!(
                "{kind_detail} · {} · {}",
                state_name(summary),
                asset.unwrap_or("no content")
            ),
        };
        let label = session_tree::session_label(&summary.info);
        bar = bar.child(with_tooltip(
            div()
                .id("session-label")
                .flex_shrink_1()
                .min_w(px(48.0))
                .truncate()
                .text_size(px(theme.ui_size))
                .font_weight(theme.medium_weight)
                .child(label.clone()),
            format!("{label}\n{kind_label} · {detail}"),
        ));
        if density >= ToolbarDensity::Icons {
            bar = bar.child(div().flex_none().child(badge(
                kind_label,
                if kind_label == "PRIMARY" {
                    theme.info
                } else {
                    theme.warning
                },
            )));
        }
        if density == ToolbarDensity::Full {
            bar = bar.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(theme.small_size))
                    .text_color(theme.text_muted)
                    .truncate()
                    .child(detail),
            );
        } else {
            bar = bar.child(div().flex_1().min_w_0());
        }
        if (self.pending > 0 || !self.waiting.is_empty()) && density >= ToolbarDensity::Icons {
            // A slow worker operation is named instead of freezing unrelated controls.
            let text = self
                .waiting
                .first()
                .map_or_else(|| "working…".to_string(), |slow| format!("waiting: {slow}"));
            bar = bar.child(
                div()
                    .flex_none()
                    .text_size(px(theme.small_size))
                    .text_color(theme.text_muted)
                    .child(text),
            );
        }
        let labelled = density == ToolbarDensity::Full;
        if self.control && active {
            let run_id = id.clone();
            let playing = telemetry.playing;
            bar = bar
                .child(
                    button(
                        theme,
                        "run",
                        if playing { "Pause" } else { "Run" },
                        Tone::Primary,
                        loaded,
                    )
                    .on_click(cx.listener(
                        move |view, _: &ClickEvent, _, _| {
                            view.send(if playing {
                                Command::Pause(run_id.clone())
                            } else {
                                Command::Play(run_id.clone())
                            });
                        },
                    )),
                )
                .child(
                    tool_button(
                        theme,
                        "step",
                        "Step",
                        Icon::Step,
                        "Step one frame (.)",
                        labelled,
                        loaded && !playing,
                        Tone::Plain,
                    )
                    .on_click(cx.listener(|view, _: &ClickEvent, _, _| view.step())),
                );
        }
        if density == ToolbarDensity::Compact {
            return bar.child(
                icon_button(theme, "toolbar-more", Icon::More, "More actions").on_click(
                    cx.listener(|view, _: &ClickEvent, _, _| {
                        view.menu = match view.menu {
                            Menu::Toolbar => Menu::Closed,
                            _ => Menu::Toolbar,
                        };
                    }),
                ),
            );
        }
        if self.control && active {
            let reset_id = id.clone();
            bar = bar
                .child(
                    tool_button(
                        theme,
                        "reset",
                        "Reset",
                        Icon::Reset,
                        "Reset the guest",
                        labelled,
                        loaded,
                        Tone::Plain,
                    )
                    .on_click(cx.listener(
                        move |view, _: &ClickEvent, _, _| {
                            view.send(Command::Reset(reset_id.clone()))
                        },
                    )),
                )
                .child(
                    tool_button(
                        theme,
                        "load",
                        "Load",
                        Icon::Load,
                        "Load content",
                        labelled,
                        true,
                        Tone::Plain,
                    )
                    .on_click(cx.listener(|view, _: &ClickEvent, _, _| {
                        view.menu = match view.menu {
                            Menu::Load => Menu::Closed,
                            _ => Menu::Load,
                        };
                    })),
                );
        }
        if self.control {
            let stop_id = id.clone();
            bar = bar.child(
                tool_button(
                    theme,
                    "stop",
                    "Stop",
                    Icon::Stop,
                    "Stop session",
                    labelled,
                    true,
                    Tone::Danger,
                )
                .on_click(cx.listener(move |view, _: &ClickEvent, _, _| {
                    view.send(Command::Stop(stop_id.clone()))
                })),
            );
        }
        let zoom_tip = format!(
            "Zoom: {} (click for {})",
            self.zoom.label(),
            self.zoom.next().label()
        );
        let screens_now = self.focused_screens();
        let layout_tip = format!(
            "Screens: {} (click for {})",
            screens_now.label(),
            screens_now.other().label()
        );
        let zoom = if labelled {
            button(theme, "zoom", self.zoom.label(), Tone::Plain, true)
        } else {
            with_tooltip(
                icon_tool(theme, "zoom", Icon::Zoom).child(
                    div()
                        .text_size(px(theme.small_size))
                        .font_family(theme.mono)
                        .child(self.zoom.label()),
                ),
                zoom_tip,
            )
        };
        let screens = if labelled {
            button(theme, "layout", screens_now.label(), Tone::Plain, true)
        } else {
            with_tooltip(icon_tool(theme, "layout", screens_now.icon()), layout_tip)
        };
        bar.child(
            div()
                .flex_none()
                .w(px(1.0))
                .h(px(20.0))
                .mx_1()
                .bg(theme.border),
        )
        .child(zoom.on_click(cx.listener(|view, _: &ClickEvent, _, _| {
            view.release_input();
            view.zoom = view.zoom.next();
        })))
        .child(screens.on_click(cx.listener(|view, _: &ClickEvent, _, _| {
            view.release_input();
            view.set_focused_screens(view.focused_screens().other());
        })))
    }

    /// Everything the compact toolbar leaves out.
    #[cfg(not(feature = "silvestris-ui"))]
    fn render_toolbar_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::palette(cx);
        let mut menu = popover(theme, "toolbar-menu")
            .top(px((workspace_toolbar_height() - 4.0).max(4.0)))
            .right(px(16.0))
            .w(px(240.0))
            .on_mouse_down_out(cx.listener(|view, _, _, _| view.menu = Menu::Closed));
        if let Some(summary) = self.focused_summary() {
            let id = summary.info.id.clone();
            let loaded = summary.info.asset.is_some();
            if self.control && summary.telemetry.state.is_active() {
                let reset_id = id.clone();
                menu = menu
                    .child(menu_heading(theme, "SESSION"))
                    .child(
                        menu_item(theme, "menu-reset", "Reset", "")
                            .when(!loaded, |item| item.opacity(0.4))
                            .on_click(cx.listener(move |view, _: &ClickEvent, _, _| {
                                view.menu = Menu::Closed;
                                if loaded {
                                    view.send(Command::Reset(reset_id.clone()));
                                }
                            })),
                    )
                    .child(menu_item(theme, "menu-load", "Load…", "").on_click(
                        cx.listener(|view, _: &ClickEvent, _, _| view.menu = Menu::Load),
                    ));
            }
            if self.control {
                menu = menu.child(
                    menu_item(theme, "menu-stop", "Stop", "")
                        .text_color(theme.error)
                        .on_click(cx.listener(move |view, _: &ClickEvent, _, _| {
                            view.menu = Menu::Closed;
                            view.send(Command::Stop(id.clone()));
                        })),
                );
            }
            menu = menu.child(div().h(px(1.0)).my_1().bg(theme.border));
        }
        menu = menu.child(menu_heading(theme, "ZOOM"));
        for zoom in [Zoom::Fit, Zoom::Native, Zoom::Double] {
            menu = menu.child(
                checkbox_item(
                    theme,
                    SharedString::from(format!("menu-zoom-{}", zoom.label())),
                    zoom.label(),
                    self.zoom == zoom,
                    true,
                )
                .on_click(cx.listener(move |view, _: &ClickEvent, _, _| {
                    view.release_input();
                    view.zoom = zoom;
                    view.menu = Menu::Closed;
                })),
            );
        }
        menu = menu.child(menu_heading(theme, "SCREENS"));
        for layout in [ScreenLayout::Stacked, ScreenLayout::SideBySide] {
            menu = menu.child(
                checkbox_item(
                    theme,
                    SharedString::from(format!("menu-layout-{}", layout.label())),
                    layout.label(),
                    self.focused_screens() == layout,
                    true,
                )
                .on_click(cx.listener(move |view, _: &ClickEvent, _, _| {
                    view.release_input();
                    view.set_focused_screens(layout);
                    view.menu = Menu::Closed;
                })),
            );
        }
        menu
    }

    #[cfg(not(feature = "silvestris-ui"))]
    fn render_load_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::palette(cx);
        let session = self.selected.clone();
        popover(theme, "load-menu")
            .top(px((workspace_toolbar_height() - 4.0).max(4.0)))
            .right(px(16.0))
            .w(px(280.0))
            .on_mouse_down_out(cx.listener(|view, _, _, _| view.menu = Menu::Closed))
            .child(menu_heading(theme, "APPROVED CONTENT"))
            .child(self.asset_list(Some(session.clone()), cx))
            .child(div().h(px(1.0)).my_1().bg(theme.border))
            .child(
                menu_item(theme, "open-file", "Open file…", "Ctrl+O").on_click(cx.listener(
                    move |view, _: &ClickEvent, _, cx| {
                        if let Some(target) = view.open_target(Some(session.as_str())) {
                            view.open_file(target, cx);
                        }
                    },
                )),
            )
    }

    #[cfg(not(feature = "silvestris-ui"))]
    fn asset_list(&self, session: Option<String>, cx: &mut Context<Self>) -> Div {
        let theme = theme::palette(cx);
        let mut list = div().flex().flex_col();
        if self.assets.is_empty() {
            list = list.child(
                div()
                    .px_2()
                    .py_1()
                    .text_size(px(theme.small_size))
                    .text_color(theme.text_muted)
                    .child("None configured for this host."),
            );
        }
        for asset in self.assets.iter() {
            let handle = asset.clone();
            let session = session.clone();
            list = list.child(
                menu_item(
                    theme,
                    SharedString::from(format!("asset-{asset}")),
                    session_tree::asset_label(asset),
                    asset.clone(),
                )
                .on_click(cx.listener(move |view, _: &ClickEvent, _, _| {
                    view.menu = Menu::Closed;
                    match view.open_target(session.as_deref()) {
                        Some(OpenTarget::Existing(target)) => view.send(Command::Load {
                            target,
                            asset: handle.clone(),
                        }),
                        Some(OpenTarget::New) => view.create(
                            SessionKind::Secondary { parent: None },
                            Some(handle.clone()),
                        ),
                        None => {}
                    }
                })),
            );
        }
        list
    }

    #[cfg_attr(feature = "silvestris-ui", allow(dead_code))]
    fn render_stage(
        &self,
        plan: &Plan,
        gauge_height: f32,
        viewport_height: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme::palette(cx);
        if self.controller.is_none() {
            #[cfg(feature = "silvestris-ui")]
            return self.render_shared_disconnected(cx);
            #[cfg(not(feature = "silvestris-ui"))]
            return empty_state(
                theme,
                "No host configuration",
                if self.startup_error.is_empty() {
                    "Start LOTUS with a host configuration: lotus-desktop [--mcp] host.json"
                        .to_string()
                } else {
                    format!("Host configuration failed: {}", self.startup_error)
                },
            )
            .into_any_element();
        }
        if let Layout::Split { .. } = &self.workspace.layout {
            return self.render_split(plan, gauge_height, viewport_height, cx);
        }
        let Some(summary) = self.presented_summary() else {
            let mut state = empty_state(theme,
                "No sessions",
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
                            workspace_button(
                                theme,
                                "empty-primary",
                                "New primary",
                                Tone::Primary,
                                true,
                            )
                            .on_click(cx.listener(
                                move |view, _: &ClickEvent, _, _| {
                                    view.create(
                                        SessionKind::Primary {
                                            card: primary.clone(),
                                        },
                                        None,
                                    );
                                },
                            )),
                        )
                        .child(
                            workspace_button(
                                theme,
                                "empty-secondary",
                                "New secondary",
                                Tone::Plain,
                                true,
                            )
                            .on_click(cx.listener(
                                |view, _: &ClickEvent, _, _| {
                                    view.create(SessionKind::Secondary { parent: None }, None);
                                },
                            )),
                        ),
                );
            }
            return state.into_any_element();
        };
        if summary.telemetry.state == SessionState::Crashed {
            let known = summary
                .telemetry
                .failure
                .as_ref()
                .is_some_and(|failure| failure["renderer"] == true);
            let session = summary.info.id.clone();
            return empty_state(
                theme,
                "Worker crashed",
                format!(
                    "{} {} Logs and failure.json are kept in the session root. Stop the session \
                     to release its slot.",
                    if known {
                        "Known renderer error."
                    } else if summary.telemetry.failure.is_some() {
                        "Not a known renderer error."
                    } else {
                        "Cause unknown."
                    },
                    summary.telemetry.last_error
                ),
            )
            .child(
                div().mt_2().child(
                    workspace_button(
                        theme,
                        "copy-crash-report",
                        "Copy local crash report",
                        Tone::Plain,
                        true,
                    )
                    .on_click(cx.listener(
                        move |view, _: &ClickEvent, _, cx| {
                            view.copy_failure_report(session.clone(), cx);
                        },
                    )),
                ),
            )
            .into_any_element();
        }
        if summary.info.asset.is_none() {
            #[cfg(not(feature = "silvestris-ui"))]
            let session = summary.info.id.clone();
            let mut state = empty_state(
                theme,
                "Nothing loaded",
                "Choose approved content, or open a .3dsx file.".to_string(),
            );
            #[cfg(feature = "silvestris-ui")]
            if self.control {
                state = state.child(self.render_empty_content_actions(cx));
            }
            #[cfg(not(feature = "silvestris-ui"))]
            if self.control {
                state = state.child(
                    div()
                        .w(px(320.0))
                        .mt_2()
                        .p_1()
                        .rounded(crate::ui_scale::ui_px(8.0, cx))
                        .border_1()
                        .border_color(theme.border)
                        .child(self.asset_list(Some(session.clone()), cx))
                        .child(div().h(px(1.0)).my_1().bg(theme.border))
                        .child(
                            menu_item(theme, "idle-open-file", "Open file…", "Ctrl+O").on_click(
                                cx.listener(move |view, _: &ClickEvent, _, cx| {
                                    if let Some(target) = view.open_target(Some(session.as_str())) {
                                        view.open_file(target, cx);
                                    }
                                }),
                            ),
                        ),
                );
            }
            return state.into_any_element();
        }
        let _ = window;
        let metrics = Metrics::resolve(cx);
        let scale = self.screen_scale(plan, gauge_height, viewport_height, metrics);
        let screens = self.render_screens(
            &summary.info.id,
            self.screens_of(&summary.info.id),
            scale,
            metrics,
            cx,
        );
        div()
            .id("stage")
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .overflow_scroll()
            .child(screens)
            .into_any_element()
    }

    /// Two tiles along the resolved split axis, each with its own header, screens, touch
    /// mapping and images (lotus#65). Geometry comes from [`split_plan`].
    fn render_split(
        &self,
        plan: &Plan,
        gauge_height: f32,
        viewport_height: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme::palette(cx);
        let metrics = Metrics::resolve(cx);
        let Layout::Split {
            first,
            second,
            axis,
            ratio,
            screens,
        } = &self.workspace.layout
        else {
            return div().into_any_element();
        };
        let width = plan.main - 2.0 * metrics.content_padding;
        let height = viewport_height
            - workspace_toolbar_height()
            - gauge_height
            - 2.0 * metrics.content_padding;
        let ratio = self.ratio_drag.unwrap_or(*ratio);
        let split = split_plan(
            width,
            height,
            *axis,
            ratio,
            *screens,
            self.split_held.get(),
            metrics,
        );
        self.split_held.set(Some(split));
        let scale = split.tiles.map(|tile| match self.zoom {
            Zoom::Native => 1.0,
            Zoom::Double => 2.0,
            Zoom::Fit => tile.scale,
        });
        self.report_resolved(workspace::Resolved {
            revision: self.workspace.revision,
            axis: if split.vertical {
                Axis::Vertical
            } else {
                Axis::Horizontal
            },
            screens: split.tiles.map(|tile| match tile.screens {
                ScreenLayout::Stacked => workspace::ScreenLayout::Stacked,
                ScreenLayout::SideBySide => workspace::ScreenLayout::SideBySide,
            }),
            scale,
        });
        let tiles = [
            (Viewport::First, first, second, split.tiles[0]),
            (Viewport::Second, second, first, split.tiles[1]),
        ];
        div()
            .id("stage")
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .overflow_scroll()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .when(split.vertical, |row| row.flex_col())
                    .children(tiles.into_iter().enumerate().flat_map(
                        |(index, (viewport, session, other, tile))| {
                            let gauges = self.render_tile_gauges(
                                theme,
                                viewport,
                                session,
                                split.vertical,
                                tile,
                                cx,
                            );
                            let tile = self.render_tile(viewport, session, other, tile, *axis, cx);
                            // Gauges sit on the outer edge: before the first tile, after the second.
                            let (lead, trail) = match viewport {
                                Viewport::First => (gauges, tile),
                                Viewport::Second => (tile, gauges),
                            };
                            let slot = div()
                                .flex()
                                .flex_none()
                                .gap(px(metrics.gauge_gap))
                                .when(split.vertical, |slot| slot.flex_col())
                                .child(lead)
                                .child(trail)
                                .into_any_element();
                            // The gap between the tiles is the divider (lotus#68).
                            let divider = (index == 0)
                                .then(|| self.render_split_divider(split.vertical, metrics, cx));
                            std::iter::once(slot).chain(divider)
                        },
                    )),
            )
            .into_any_element()
    }

    /// Drag to resize the split; double-click returns it to an even split.
    fn render_split_divider(
        &self,
        vertical: bool,
        metrics: Metrics,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme::palette(cx);
        div()
            .id("split-divider")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .when(vertical, |divider| {
                divider.h(px(metrics.tile_gap)).cursor_row_resize()
            })
            .when(!vertical, |divider| {
                divider.w(px(metrics.tile_gap)).cursor_col_resize()
            })
            .hover(|style| style.bg(theme.action_hover))
            .child(
                div()
                    .rounded(px(1.0))
                    .bg(theme.border_strong)
                    .when(vertical, |grip| grip.w(px(metrics.split_grip)).h(px(2.0)))
                    .when(!vertical, |grip| grip.w(px(2.0)).h(px(metrics.split_grip))),
            )
            .on_drag(DividerDrag, |_: &DividerDrag, _, _, cx| {
                cx.new(|_| DragGhost(SharedString::default()))
            })
            .on_click(cx.listener(|view, event: &ClickEvent, _, _| {
                if event.click_count() >= 2 {
                    view.send(Command::Workspace(Operation::SetRatio {
                        ratio: workspace::RATIO_DEFAULT,
                    }));
                }
            }))
            .into_any_element()
    }

    /// Floating inspector for one tile's session (lotus#71): the same panels and debug
    /// commands as the docked inspector, aimed at [`Self::inspected`], over that tile's side
    /// of the stage without shrinking either tile. Views, run/pause/step and close in its
    /// header; resizable from its inner edge.
    #[cfg(not(feature = "silvestris-ui"))]
    fn render_tile_inspector(
        &self,
        plan: &Plan,
        session: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme::palette(cx);
        let width = self.overlay_width.clamp(
            layout::INSPECTOR_MIN,
            (plan.main - 48.0).max(layout::INSPECTOR_MIN),
        );
        let left = self.overlay_left();
        let summary = self.sessions.iter().find(|s| s.info.id == session);
        // Tiles can share a name; the short id is what the session list shows beside it.
        let label = format!(
            "{} {}",
            self.session_name(session),
            session_tree::short_id(session)
        );
        // Data is shown only once the controller targets this session.
        let ready = self.inspected == session;
        let loaded =
            summary.is_some_and(|s| s.info.asset.is_some() && s.telemetry.state.is_active());
        let playing = summary.is_some_and(|s| s.telemetry.playing);
        let usable = self.control && loaded && ready;
        let (run, step) = (session.to_string(), session.to_string());
        let close = session.to_string();
        let mut views = div()
            .id("overlay-views")
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .overflow_x_scroll()
            .border_b_1()
            .border_color(theme.border);
        for panel in Panel::RAIL.into_iter().chain(Panel::OVERFLOW) {
            views = views.child(
                rail_button(
                    theme,
                    SharedString::from(format!("overlay-view-{}", panel.label())),
                    panel.icon(),
                    panel == self.inspection_panel,
                    true,
                    panel.label(),
                )
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    view.choose_inspection(panel);
                    view.persist_inspection_panel(cx);
                })),
            );
        }
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .h(px(TOOLBAR_HEIGHT))
            .pl_3()
            .pr_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(theme.medium_weight)
                    .child(format!("Inspecting {label}")),
            )
            .child(
                rail_button(
                    theme,
                    "overlay-run",
                    if playing { Icon::Pause } else { Icon::Play },
                    false,
                    usable,
                    format!("{} {label}", if playing { "Pause" } else { "Run" }),
                )
                .on_click(cx.listener(move |view, _: &ClickEvent, _, _| {
                    if usable {
                        view.send(if playing {
                            Command::Pause(run.clone())
                        } else {
                            Command::Play(run.clone())
                        });
                    }
                })),
            )
            .child(
                rail_button(
                    theme,
                    "overlay-step",
                    Icon::Step,
                    false,
                    usable && !playing,
                    format!("Step {label} one frame"),
                )
                .on_click(cx.listener(move |view, _: &ClickEvent, _, _| {
                    if usable && !playing {
                        view.send(Command::Step(step.clone()));
                    }
                })),
            )
            .child(
                icon_button(
                    theme,
                    "overlay-close",
                    Icon::Close,
                    "Close inspector (Ctrl+I)",
                )
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    if view.inspect_tile.as_deref() == Some(close.as_str()) {
                        view.toggle_tile_inspector(close.clone(), cx);
                    }
                })),
            );
        let edge = div()
            .id("overlay-divider")
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(DIVIDER_WIDTH))
            .when(left, |edge| edge.right_0())
            .when(!left, |edge| edge.left_0())
            .cursor_col_resize()
            .hover(|style| style.bg(theme.action_hover))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    view.release_input();
                    view.overlay_drag = true;
                }),
            );
        let body = if ready {
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .child(self.render_inspector(width, false, cx))
                .into_any_element()
        } else {
            tile_message(theme, "Switching inspector…")
        };
        div()
            .id("tile-inspector")
            .absolute()
            // Below the stage toolbar so the selected session's controls stay reachable.
            .top(px(TOOLBAR_HEIGHT))
            .bottom_0()
            .when(left, |overlay| overlay.left(px(plan.sessions_width())))
            .when(!left, |overlay| overlay.right_0())
            .w(px(width))
            .flex()
            .flex_col()
            .bg(theme.inspector)
            .border_1()
            .border_color(theme.border_strong)
            .shadow_lg()
            .occlude()
            .child(header)
            .child(views)
            .child(body)
            .child(edge)
            .into_any_element()
    }

    /// One tile's own gauges (lotus#70): state, FPS, speed, frame (the remaining telemetry
    /// in its tooltip) and the controllers assigned to that session. A column beside a
    /// left/right tile, a row above or below a top/bottom tile.
    fn render_tile_gauges(
        &self,
        theme: theme::Palette,
        viewport: Viewport,
        session: &str,
        vertical: bool,
        tile: TilePlan,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        #[cfg(not(feature = "silvestris-ui"))]
        let metrics = Metrics::baseline();
        let summary = self.sessions.iter().find(|s| s.info.id == session);
        let mut items = Vec::new();
        match summary {
            None => items.push(gauges::Gauge {
                label: "STATE",
                value: "ended".into(),
                colour: theme.text_muted,
                detail: "the session is no longer registered".into(),
            }),
            Some(summary) => {
                items.push(gauges::Gauge {
                    label: "STATE",
                    value: state_name(summary).into(),
                    colour: state_colour(theme, summary),
                    detail: session_tree::session_label(&summary.info).to_string(),
                });
                let [fps, speed, frame, rest @ ..] = gauges::gauges(theme, &summary.telemetry);
                let more = rest
                    .iter()
                    .map(|gauge| format!("{}: {} · {}", gauge.label, gauge.value, gauge.detail))
                    .collect::<Vec<_>>()
                    .join("\n");
                items.extend([
                    fps,
                    speed,
                    gauges::Gauge {
                        detail: format!("{}\n{more}", frame.detail),
                        ..frame
                    },
                ]);
            }
        }
        let paired = pairing(&self.controllers, session);
        if paired.is_empty() {
            items.push(gauges::Gauge {
                label: "PAD",
                value: "none".into(),
                colour: theme.text_muted,
                detail: "No controller is assigned to this session".into(),
            });
        }
        let target = self.session_name(session);
        for pad in paired {
            items.push(gauges::Gauge {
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
        let index = match viewport {
            Viewport::First => 0,
            Viewport::Second => 1,
        };
        #[cfg(feature = "silvestris-ui")]
        let strip = self.render_tile_status(items, vertical, tile, cx);
        #[cfg(not(feature = "silvestris-ui"))]
        let count = items.len() as f32;
        #[cfg(not(feature = "silvestris-ui"))]
        let strip = if vertical {
            let width = ((tile.width - (count - 1.0) * layout::PILL_GAP) / count).max(0.0);
            gauges::gauge_pills(theme, items, width, false, cx)
                .w(px(tile.width.max(0.0)))
                .h(px(metrics.gauge_row))
                .items_center()
        } else {
            gauges::gauge_pills(theme, items, metrics.gauge_column, false, cx)
                .flex_col()
                .w(px(metrics.gauge_column))
                .h(px(tile.height.max(0.0)))
        };
        div()
            .id(SharedString::from(format!("tile-gauges-{index}")))
            .flex_none()
            .overflow_hidden()
            .child(strip)
            .into_any_element()
    }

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

    fn render_tile(
        &self,
        viewport: Viewport,
        session: &str,
        other: &str,
        tile: TilePlan,
        axis: Axis,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme::palette(cx);
        let metrics = Metrics::resolve(cx);
        let focused = self.workspace.focused_viewport == viewport;
        let index = match viewport {
            Viewport::First => 0,
            Viewport::Second => 1,
        };
        let summary = self.sessions.iter().find(|s| s.info.id == session);
        let label = summary.map_or_else(
            || session_tree::short_id(session).to_string(),
            |summary| session_tree::session_label(&summary.info).to_string(),
        );
        let keep = other.to_string();
        let mut header = div()
            .id(SharedString::from(format!("tile-header-{index}")))
            .on_drag(
                self.session_drag(session, Source::Tile),
                |drag: &SessionDrag, _, _, cx| cx.new(|_| DragGhost(drag.label.clone().into())),
            )
            .flex()
            .flex_none()
            .items_center()
            .gap(px(metrics.gap))
            .h(px(metrics.tile_header))
            .px(px(metrics.gap))
            .text_size(px(metrics.text_small))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(if focused {
                        theme.text
                    } else {
                        theme.text_secondary
                    })
                    .child(label.clone()),
            )
            .when(focused, |header| {
                header.child(div().flex_none().text_color(theme.info).child("Keyboard"))
            })
            .child(
                icon_button(
                    theme,
                    SharedString::from(format!("tile-screens-{index}")),
                    tile.screens.other().icon(),
                    "Switch this tile's screen arrangement",
                )
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    let screens = match tile.screens.other() {
                        ScreenLayout::Stacked => workspace::ScreenLayout::Stacked,
                        ScreenLayout::SideBySide => workspace::ScreenLayout::SideBySide,
                    };
                    view.send(Command::Workspace(Operation::SetScreenLayout {
                        viewport,
                        screens,
                    }));
                })),
            );
        if viewport == Viewport::First {
            let (next, label, description) = match axis {
                Axis::Auto => (
                    Axis::Horizontal,
                    "Auto",
                    "Split direction: automatic. Click for left and right",
                ),
                Axis::Horizontal => (
                    Axis::Vertical,
                    "Left | Right",
                    "Split direction: left and right. Click for top and bottom",
                ),
                Axis::Vertical => (
                    Axis::Auto,
                    "Top | Bottom",
                    "Split direction: top and bottom. Click for automatic",
                ),
            };
            header = header.child(compact_tooltip(
                small_button(theme, "tile-axis", label, Tone::Plain, true).on_click(cx.listener(
                    move |view, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        view.send(Command::Workspace(Operation::SetAxis { axis: next }));
                    },
                )),
                description,
            ));
        }
        let inspecting = self.inspect_tile.as_deref() == Some(session);
        let target = session.to_string();
        let description = format!(
            "{} {label} (Ctrl+I on the focused tile)",
            if inspecting {
                "Close inspector for"
            } else {
                "Inspect"
            },
        );
        #[cfg(feature = "silvestris-ui")]
        let inspect = icon_button(
            theme,
            SharedString::from(format!("inspect-{index}")),
            Icon::Cpu,
            description,
        )
        .selected(inspecting);
        #[cfg(not(feature = "silvestris-ui"))]
        let inspect = rail_button(
            theme,
            SharedString::from(format!("inspect-{index}")),
            Icon::Cpu,
            inspecting,
            true,
            description,
        )
        .size(px(24.0));
        header = header.child(
            inspect.on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                view.toggle_tile_inspector(target.clone(), cx);
            })),
        );
        header = header.child(
            icon_button(
                theme,
                SharedString::from(format!("untile-{index}")),
                Icon::Close,
                "Return to the sidebar; the session keeps running",
            )
            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                view.send(Command::WorkspaceAt(
                    Operation::Untile {
                        keep: Some(keep.clone()),
                    },
                    view.workspace.revision,
                ));
            })),
        );
        let body = match summary {
            None => tile_message(theme, "Session ended"),
            Some(summary) if summary.telemetry.state == SessionState::Crashed => {
                tile_message(theme, "Worker crashed")
            }
            Some(summary) if summary.info.asset.is_none() => tile_message(theme, "Nothing loaded"),
            Some(_) => {
                let scale = match self.zoom {
                    Zoom::Native => 1.0,
                    Zoom::Double => 2.0,
                    Zoom::Fit => tile.scale,
                };
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .child(self.render_screens(session, tile.screens, scale, metrics, cx))
                    .into_any_element()
            }
        };
        div()
            .id(SharedString::from(format!("tile-{index}")))
            .flex()
            .flex_col()
            .flex_none()
            .w(px(tile.width.max(0.0)))
            .h(px(tile.height.max(0.0)))
            .rounded(px(6.0))
            .border_1()
            .border_color(if focused { theme.info } else { theme.border })
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _: &MouseDownEvent, _, _| view.focus_viewport(viewport)),
            )
            .child(header)
            .child(body)
            .into_any_element()
    }

    /// Both screens of `session` at `scale`, with its own touch mapping.
    fn render_screens(
        &self,
        session: &str,
        layout: ScreenLayout,
        scale: f32,
        metrics: Metrics,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = theme::palette(cx);
        let tile = self.tiles.get(session);
        let mut top = screen_frame(theme, 400.0 * scale, 240.0 * scale).id("top-screen");
        if let Some(image) = tile.and_then(|tile| tile.images.first()) {
            top = top.child(gpui::img(image.clone()).size_full());
        }
        let rect = tile.map(|tile| tile.touch.clone()).unwrap_or_default();
        let (down, moved) = (session.to_string(), session.to_string());
        let mut bottom = screen_frame(theme, 320.0 * scale, 240.0 * scale)
            .id("touch-screen")
            .cursor_crosshair()
            .child(
                gpui::canvas(
                    move |bounds, _, _| {
                        if let Ok(mut rect) = rect.lock() {
                            *rect = Some(TouchTransform {
                                left: bounds.origin.x.into(),
                                top: bounds.origin.y.into(),
                                width: bounds.size.width.into(),
                                height: bounds.size.height.into(),
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, _, _| {
                    view.touch(&down, event.position.x.into(), event.position.y.into())
                }),
            )
            .on_mouse_move(cx.listener(move |view, event: &MouseMoveEvent, _, _| {
                if view.touching.is_some()
                    && event.dragging()
                    && view.touch_session.as_deref() == Some(moved.as_str())
                {
                    view.touch(&moved, event.position.x.into(), event.position.y.into());
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _, _, _| view.release_touch()),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _, _, _| view.release_touch()),
            );
        if let Some(image) = tile.and_then(|tile| tile.images.get(1)) {
            bottom = bottom.child(gpui::img(image.clone()).size_full());
        }
        div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(metrics.screen_gap))
            .when(layout == ScreenLayout::Stacked, |screens| {
                screens.flex_col()
            })
            .child(top)
            .child(bottom)
    }

    /// Fit picks the largest scale that shows both screens without scrolling
    /// in the centre column left by the panes, toolbar and gauge strip.
    fn screen_scale(
        &self,
        plan: &Plan,
        gauge_height: f32,
        viewport_height: f32,
        metrics: Metrics,
    ) -> f32 {
        match self.zoom {
            Zoom::Native => 1.0,
            Zoom::Double => 2.0,
            Zoom::Fit => {
                let width = plan.main - 2.0 * metrics.content_padding;
                let height = viewport_height
                    - workspace_toolbar_height()
                    - gauge_height
                    - 2.0 * metrics.content_padding;
                fit_scale(self.focused_screens(), width, height, metrics)
            }
        }
    }

    fn debug_details_visible(&self, request: &DebugRequest) -> bool {
        let show_by_default = !matches!(
            (request.panel, request.native_command()),
            (Panel::Gpu, Some(D::GpuConfigure { .. }))
                | (Panel::Breakpoints | Panel::Cpu | Panel::Memory, _)
        ) && !(cfg!(feature = "silvestris-ui")
            && matches!(
                request.panel,
                Panel::States | Panel::Timeline | Panel::Ipc | Panel::Threads
            ));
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
        #[cfg(feature = "silvestris-ui")]
        {
            let panel = self.inspection_panel;
            self.preferences.update(cx, |prefs, cx| {
                prefs.mutate("inspector_panel", cx, |store| {
                    store.ui.inspector_panel = panel.id().into();
                });
            });
        }
        #[cfg(not(feature = "silvestris-ui"))]
        let _ = cx;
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
            *controller.inspection_selection.lock().unwrap() = selection;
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
            .filter(|(target, _)| target.is_current(&self.inspected, &self.sessions));
        self.inspection = self.inspection.take().filter(|snapshot| {
            inspection::snapshot_current(snapshot, &self.inspected, &self.sessions)
        });
        let local_trace = self
            .inspection
            .as_ref()
            .is_some_and(|snapshot| snapshot.target.is_none());
        if local_trace
            || self
                .surface_target
                .as_ref()
                .is_none_or(|target| !target.is_current(&self.inspected, &self.sessions))
        {
            self.surface_target = None;
            if let Some(old) = self.surface_image.take() {
                cx.drop_image(old, None);
            }
        }
    }

    fn inspection_target(&self) -> Option<SessionTarget> {
        #[cfg(feature = "silvestris-ui")]
        if self.shared_inspector_target() != Some(self.inspected.as_str()) {
            return None;
        }
        self.sessions
            .iter()
            .find(|s| s.info.id == self.inspected)
            .map(SessionTarget::from_summary)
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
    fn open_trace(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open event trace (JSONL, up to 64 MiB)".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                if let Some(path) = paths.into_iter().next() {
                    let _ = this.update(cx, |view, _| {
                        view.choose_inspection(Panel::Result);
                        view.send(Command::OpenTrace { path });
                    });
                }
            }
        })
        .detach();
    }
    /// Select an inspector view and make sure the panel shows it.
    fn show_panel(&mut self, panel: Panel, cx: &mut Context<Self>) {
        self.menu = Menu::Closed;
        self.choose_inspection(panel);
        self.persist_inspection_panel(cx);
        if self.split() {
            // The focused tile's floating inspector; the docked pane state stays as saved.
            if self.inspect_tile.is_none() {
                if let Some(session) = self.keyboard_target() {
                    self.toggle_tile_inspector(session, cx);
                }
            }
            #[cfg(feature = "silvestris-ui")]
            self.open_pane(Pane::Inspector, cx);
            return;
        }
        if !self.preferences.read(cx).values().inspector_open || self.recent != Pane::Inspector {
            self.open_pane(Pane::Inspector, cx);
        }
    }

    /// The inspector rail: always visible at the window's right edge. Views
    /// (navigation) at the top, execution quick actions separated at the
    /// bottom. No Stop/Reset/trace commands here.
    #[cfg(not(feature = "silvestris-ui"))]
    fn render_inspector_rail(&self, plan: &Plan, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::palette(cx);
        let open = plan.inspector.is_some();
        let squeezed = plan.squeezed == Some(Pane::Inspector);
        let mut views = div()
            .id("inspector-views")
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .py_2()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        let mut group = "";
        for (index, panel) in Panel::RAIL.into_iter().enumerate() {
            if !group.is_empty() && group != panel.group() {
                views = views.child(div().w(px(20.0)).h(px(1.0)).my_1().bg(theme.border));
            }
            group = panel.group();
            let current = open && self.inspection_panel == panel;
            views = views.child(
                rail_button(
                    theme,
                    SharedString::from(format!("rail-{}", panel as usize)),
                    panel.icon(),
                    current,
                    true,
                    format!("{} (Ctrl+{})", panel.label(), index + 1),
                )
                .on_click(
                    cx.listener(move |view, _: &ClickEvent, _, cx| view.show_panel(panel, cx)),
                ),
            );
        }
        let overflow_current = open && Panel::OVERFLOW.contains(&self.inspection_panel);
        views = views.child(div().w(px(20.0)).h(px(1.0)).my_1().bg(theme.border));
        views = views.child(
            rail_button(
                theme,
                "rail-more",
                Icon::More,
                overflow_current,
                true,
                if overflow_current {
                    format!("More views (showing {})", self.inspection_panel.label())
                } else {
                    "More views: IPC, timeline, audio, settings, result".to_string()
                },
            )
            .on_click(cx.listener(|view, _: &ClickEvent, _, _| {
                view.menu = match view.menu {
                    Menu::InspectorMore => Menu::Closed,
                    _ => Menu::InspectorMore,
                };
            })),
        );
        let summary = self.selected_summary();
        let loaded =
            summary.is_some_and(|s| s.info.asset.is_some() && s.telemetry.state.is_active());
        let playing = summary.is_some_and(|s| s.telemetry.playing);
        let usable = self.control && loaded;
        let why = if !self.control {
            " — read-only host"
        } else if !loaded {
            " — nothing loaded"
        } else {
            ""
        };
        let actions = div()
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .py_2()
            .border_t_1()
            .border_color(theme.border)
            .child(
                rail_button(
                    theme,
                    "rail-run",
                    if playing { Icon::Pause } else { Icon::Play },
                    false,
                    usable,
                    format!("{} (Space){why}", if playing { "Pause" } else { "Run" }),
                )
                .on_click(cx.listener(move |view, _: &ClickEvent, _, _| {
                    if usable {
                        view.toggle_run();
                    }
                })),
            )
            .child(
                rail_button(
                    theme,
                    "rail-step",
                    Icon::Step,
                    false,
                    usable && !playing,
                    format!(
                        "Step one frame (.){}",
                        if why.is_empty() && playing {
                            " — pause first"
                        } else {
                            why
                        }
                    ),
                )
                .on_click(cx.listener(move |view, _: &ClickEvent, _, _| {
                    if usable && !playing {
                        view.step();
                    }
                })),
            );
        div()
            .id("inspector-rail")
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .flex_none()
            .w(px(layout::INSPECTOR_RAIL))
            .h_full()
            .bg(theme.inspector)
            .border_l_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_none()
                    .h(px(TOOLBAR_HEIGHT))
                    .w_full()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        icon_button(theme,
                            "inspector-toggle",
                            if open { Icon::ChevronRight } else { Icon::ChevronLeft },
                            if open {
                                "Collapse inspector (Ctrl+I)"
                            } else if squeezed {
                                "Expand inspector (Ctrl+I); the session sidebar folds to its rail at this width"
                            } else {
                                "Expand inspector (Ctrl+I)"
                            },
                        )
                        .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                            if open {
                                view.close_pane(Pane::Inspector, cx);
                            } else {
                                view.open_pane(Pane::Inspector, cx);
                            }
                        })),
                    ),
            )
            .child(views)
            .child(actions)
            .when(!open && !cfg!(feature = "silvestris-ui"), |rail| rail.child(self.divider(Pane::Inspector, cx)))
            .when(self.menu == Menu::InspectorMore, |rail| {
                rail.child(self.render_more_views(cx))
            })
    }

    #[cfg(not(feature = "silvestris-ui"))]
    fn render_more_views(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::palette(cx);
        let mut menu = popover(theme, "inspector-more")
            .top(px(TOOLBAR_HEIGHT + 8.0))
            .right(px(layout::INSPECTOR_RAIL - 4.0))
            .w(px(200.0))
            .on_mouse_down_out(cx.listener(|view, _, _, _| view.menu = Menu::Closed));
        let mut group = "";
        for panel in Panel::OVERFLOW {
            if group != panel.group() {
                group = panel.group();
                menu = menu.child(menu_heading(theme, group));
            }
            let current = self.inspection_panel == panel;
            menu = menu.child(
                menu_item(
                    theme,
                    SharedString::from(format!("more-{}", panel as usize)),
                    panel.label(),
                    if current { "shown" } else { "" },
                )
                .when(current, |item| item.bg(theme.action_pressed))
                .on_click(
                    cx.listener(move |view, _: &ClickEvent, _, cx| view.show_panel(panel, cx)),
                ),
            );
        }
        menu
    }

    /// Commands that belong to the selected view. `true` marks a command that
    /// replaces or rewinds guest state.
    fn panel_commands(panel: Panel) -> Vec<(&'static str, D, bool)> {
        // `draws` snapshots registers and shader state of the next 8 draws without resource
        // copies; `full` copies every draw's resources (lotus#24).
        #[cfg(not(feature = "silvestris-ui"))]
        let gpu = |enabled, capture| D::GpuConfigure {
            enabled,
            stop_events: vec![],
            capture: Some(capture),
            draw_range: None,
            max_draws: None,
            resources: None,
        };
        match panel {
            #[cfg(not(feature = "silvestris-ui"))]
            Panel::Cpu => vec![
                ("Step", D::Step { core: 0, count: 1 }, false),
                ("Over", D::StepOver { core: 0 }, false),
                ("Out", D::StepOut { core: 0 }, false),
                ("Back", D::ReverseStep { core: 0 }, true),
            ],
            #[cfg(not(feature = "silvestris-ui"))]
            Panel::States => vec![
                (
                    "Save desktop",
                    D::SaveState {
                        name: "desktop".into(),
                    },
                    false,
                ),
                (
                    "Enable rewind",
                    D::RewindConfigure {
                        enabled: true,
                        capacity: 64,
                        budget_mib: 128,
                        interval_frames: None,
                        compression_level: None,
                        compression_queue: None,
                    },
                    false,
                ),
                ("Reverse stop", D::ReverseContinue, true),
            ],
            Panel::Gpu => vec![
                #[cfg(not(feature = "silvestris-ui"))]
                ("Count draws", gpu(true, GpuCapture::Counters), false),
                #[cfg(not(feature = "silvestris-ui"))]
                ("Capture 8 draws", gpu(true, GpuCapture::Draws), false),
                #[cfg(not(feature = "silvestris-ui"))]
                ("Full capture", gpu(true, GpuCapture::Full), false),
                #[cfg(not(feature = "silvestris-ui"))]
                ("Disable capture", gpu(false, GpuCapture::Counters), false),
                ("Record CiTrace", D::CitraceStart, false),
                ("Finish trace", D::CitraceStop, false),
                ("Replay trace", D::CitraceReplay, true),
            ],
            #[cfg(not(feature = "silvestris-ui"))]
            Panel::Ipc | Panel::Timeline => vec![
                ("Trace on", D::Trace { enabled: true }, false),
                ("Trace off", D::Trace { enabled: false }, false),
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

    /// Legacy: icon, view name and group. Silvestris: a pop-up choosing the
    /// view, replacing the rail (HIG p. 341, pop-up instead of tabs).
    fn render_inspector_heading(&self, current: Panel, cx: &mut Context<Self>) -> AnyElement {
        #[cfg(feature = "silvestris-ui")]
        {
            let items = Panel::MENU
                .iter()
                .map(|p| SharedString::from(p.label()))
                .collect();
            let selected = Panel::MENU.iter().position(|p| *p == current);
            div()
                .flex_1()
                .min_w_0()
                .child(
                    silvestris::controls::PopUpButton::new(
                        "inspector-view",
                        "Inspector view",
                        items,
                    )
                    .selected(selected)
                    .size(silvestris::controls::ControlSize::Small)
                    .min_width(140.0)
                    .on_choose(cx.listener(|view, index: &usize, _, cx| {
                        if let Some(panel) = Panel::MENU.get(*index) {
                            view.show_panel(*panel, cx);
                            cx.notify();
                        }
                    })),
                )
                .into_any_element()
        }
        #[cfg(not(feature = "silvestris-ui"))]
        {
            let theme = theme::palette(cx);
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap_2()
                .child(icon(current.icon(), 16.0, theme.text))
                .child(
                    div()
                        .text_size(px(theme.ui_size))
                        .font_weight(theme.medium_weight)
                        .flex_none()
                        .child(current.label()),
                )
                .child(div().flex_1().min_w_0().truncate().child(section_label(
                    theme,
                    current.group(),
                    cx,
                )))
                .into_any_element()
        }
    }

    fn render_inspector(
        &self,
        width: f32,
        docked: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = theme::palette(cx);
        let target = self.inspection_target();
        let current = self.inspection_panel;
        let mut panel = div()
            .id("inspector")
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(width))
            .h_full()
            .bg(theme.inspector)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .h(px(TOOLBAR_HEIGHT))
                    .pl_4()
                    .pr_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(self.render_inspector_heading(current, cx))
                    .child(
                        icon_button(
                            theme,
                            "inspector-utility",
                            Icon::More,
                            "Inspector utilities",
                        )
                        .on_click(cx.listener(
                            |view, event: &ClickEvent, window, cx| {
                                #[cfg(feature = "silvestris-ui")]
                                view.open_inspector_utilities(event, window, cx);
                                #[cfg(not(feature = "silvestris-ui"))]
                                {
                                    let _ = (event, window, cx);
                                    view.menu = match view.menu {
                                        Menu::InspectorUtility => Menu::Closed,
                                        _ => Menu::InspectorUtility,
                                    };
                                }
                            },
                        )),
                    ),
            );
        let commands = Self::panel_commands(current);
        #[cfg(feature = "silvestris-ui")]
        if current == Panel::Commands {
            panel = panel.children(
                target
                    .as_ref()
                    .and_then(|target| self.render_command_palette(target, cx)),
            );
        }
        #[cfg(feature = "silvestris-ui")]
        if current == Panel::Gdb {
            panel = panel.child(self.render_gdb_panel(target.as_ref(), cx));
        }
        #[cfg(feature = "silvestris-ui")]
        if current == Panel::Gpu {
            if let Some(target) = &target {
                if let Some(form) = self.render_gpu_capture_form(target, cx) {
                    return panel.child(form);
                }
                panel = panel.child(self.render_gpu_capture(target, cx));
            }
        }
        if !commands.is_empty() {
            let mut actions = div()
                .flex()
                .flex_none()
                .flex_wrap()
                .gap_1()
                .px_2()
                .py_2()
                .border_b_1()
                .border_color(theme.border);
            for (label, command, disruptive) in commands {
                let target = target.clone();
                let tone = if disruptive {
                    Tone::Danger
                } else {
                    Tone::Plain
                };
                actions = actions.child(
                    small_button(theme, format!("debug-{label}"), label, tone, self.control)
                        .on_click(cx.listener(move |view, _, _, _| {
                            if view.control {
                                view.debug_command(&target, current, command.clone());
                            }
                        })),
                );
            }
            panel = panel.child(actions);
        }
        if docked {
            panel = panel.child(self.divider(Pane::Inspector, cx));
        }
        // Popovers paint last so the row list never covers them.
        #[cfg(feature = "silvestris-ui")]
        let utility: Option<gpui::Empty> = None;
        #[cfg(not(feature = "silvestris-ui"))]
        let utility = (self.menu == Menu::InspectorUtility).then(|| self.render_utility_menu(cx));
        if let Some(request) = self
            .debug_request
            .as_ref()
            .filter(|request| request.panel == current && Some(&request.target) == target.as_ref())
        {
            use std::io::ErrorKind;
            let message = match &request.status {
                DebugStatus::Running => "Running debugger command…".into(),
                DebugStatus::Finished { .. }
                    if matches!(
                        *request.action,
                        crate::desktop_controller::DebugAction::PatchMemory(..)
                    ) =>
                {
                    "Write verified by readback".into()
                }
                DebugStatus::Finished { .. } => "Command completed".into(),
                DebugStatus::Failed { kind, message } => match kind {
                    ErrorKind::PermissionDenied => format!("Control unavailable · {message}"),
                    ErrorKind::Unsupported => format!("Unsupported · {message}"),
                    _ => message.clone(),
                },
                DebugStatus::Cancelled { dispatched: false } => "Cancelled before dispatch".into(),
                DebugStatus::Cancelled { dispatched: true } if request.requires_control => {
                    "Cancelled display. The issued command may still change the session.".into()
                }
                DebugStatus::Cancelled { dispatched: true } => {
                    "Cancelled display. The worker may still finish the command.".into()
                }
                DebugStatus::Expired => "Session or guest changed".into(),
            };
            let message = if request.operation.is_empty() {
                message
            } else {
                format!("{} · {message}", request.operation.replace('_', " "))
            };
            let mut status = div()
                .flex()
                .items_center()
                .justify_between()
                .px_2()
                .py_1()
                .gap_2()
                .text_size(px(theme.small_size))
                .text_color(theme.text_secondary)
                .child(div().min_w_0().child(message));
            if matches!(request.status, DebugStatus::Running) {
                let id = request.id;
                status = status.child(
                    small_button(theme, "cancel-debug", "Cancel", Tone::Plain, true).on_click(
                        cx.listener(move |view, _, _, _| view.send(Command::CancelDebug(id))),
                    ),
                );
            }
            if current != Panel::Result && matches!(request.status, DebugStatus::Finished { .. }) {
                let id = request.id;
                let label = if self.debug_details_visible(request) {
                    if current == Panel::Gpu {
                        "Show draws"
                    } else {
                        "Show panel"
                    }
                } else {
                    "Show result"
                };
                status = status.child(
                    small_button(theme, "debug-details", label, Tone::Plain, true).on_click(
                        cx.listener(move |view, _, _, cx| {
                            if !view.toggled_debug_details.remove(&id) {
                                view.toggled_debug_details.insert(id);
                            }
                            view.poll(cx);
                            cx.notify();
                        }),
                    ),
                );
            }
            panel = panel.child(status);
        }
        let offset = self.inspection_offset(target.as_ref(), current);
        let snapshot = self.inspection.as_ref().filter(|snapshot| {
            snapshot.panel == current
                && snapshot
                    .target
                    .as_ref()
                    .is_none_or(|owner| Some(owner) == target.as_ref())
                && snapshot.offset.is_none_or(|page| page == offset)
                && (current != Panel::Cpu
                    || snapshot.offset.is_none()
                    || target
                        .as_ref()
                        .is_some_and(|target| snapshot.cpu == self.cpu_query(target)))
        });
        #[cfg(feature = "silvestris-ui")]
        if let Some(target) = target.as_ref().filter(|_| current == Panel::Cpu) {
            panel = panel.child(self.render_cpu_controls(target, snapshot, cx));
        }
        #[cfg(feature = "silvestris-ui")]
        if let Some(target) = target.as_ref().filter(|_| current == Panel::Memory) {
            return panel.child(self.render_memory_panel(target, snapshot, cx));
        }
        #[cfg(feature = "silvestris-ui")]
        if let Some(target) = target.as_ref().filter(|target| {
            self.debug_request.as_ref().is_none_or(|request| {
                request.target != **target || !self.debug_details_visible(request)
            })
        }) {
            let specialized = match current {
                Panel::States => Some(self.render_snapshots_panel(target, snapshot, cx)),
                Panel::Timeline | Panel::Ipc => {
                    Some(self.render_event_timeline(target, current, snapshot, cx))
                }
                Panel::Threads => Some(self.render_kernel_panel(target, snapshot, cx)),
                _ => None,
            };
            if let Some(body) = specialized {
                return panel.child(body);
            }
        }
        if let Some(target) = target.as_ref().filter(|_| current == Panel::Gpu) {
            panel = panel.children(self.render_draw_comparison_controls(
                target,
                snapshot.and_then(|snap| snap.view.draw_artifact.as_ref()),
                cx,
            ));
            if let Some(snap) = snapshot {
                panel = panel.children(self.render_saved_textures(&snap.view, cx));
            }
        }
        #[cfg(feature = "silvestris-ui")]
        if let Some(target) = target.as_ref().filter(|_| current == Panel::Breakpoints) {
            if let Some(manager) = snapshot
                .and_then(|snapshot| snapshot.view.breakpoints.as_deref())
                .map(|list| self.render_breakpoint_manager(target, list, cx))
            {
                return panel.child(manager);
            }
        }
        if let Some(target) = target.as_ref().filter(|_| {
            current != Panel::Result && snapshot.is_none_or(|snapshot| snapshot.offset.is_some())
        }) {
            let next = snapshot
                .and_then(|snapshot| snapshot.view.next)
                .filter(|next| *next > offset);
            if offset != 0 || next.is_some() {
                panel = panel.child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_1()
                        .px_2()
                        .py_1()
                        .when(offset != 0, |row| {
                            let target = target.clone();
                            row.child(
                                small_button(
                                    theme,
                                    "inspect-previous",
                                    "Previous page",
                                    Tone::Plain,
                                    true,
                                )
                                .on_click(cx.listener(
                                    move |view, _, _, cx| {
                                        view.change_inspection_page(&target, current, offset, None);
                                        cx.notify();
                                    },
                                )),
                            )
                        })
                        .when_some(next, |row, next| {
                            let target = target.clone();
                            row.child(
                                small_button(theme, "inspect-next", "Next page", Tone::Plain, true)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.change_inspection_page(
                                            &target,
                                            current,
                                            offset,
                                            Some(next),
                                        );
                                        cx.notify();
                                    })),
                            )
                        }),
                );
            }
        }
        if current == Panel::Builds {
            if let Some(target) = &target {
                panel = panel.child(self.render_builds(
                    target,
                    snapshot.and_then(|snapshot| snapshot.view.data.as_deref()),
                    cx,
                ));
            }
        }
        if current == Panel::Builds && snapshot.is_some_and(|snapshot| snapshot.view.data.is_some())
        {
            return panel.children(utility);
        }
        let status = match snapshot {
            #[cfg(feature = "silvestris-ui")]
            None if matches!(current, Panel::Commands | Panel::Gdb) => {
                return panel.children(utility);
            }
            None if current == Panel::Result => {
                Some("No command or imported trace to display".into())
            }
            None if target.is_none() => Some("Select a session to inspect".into()),
            None => Some(format!("Loading {}…", current.label())),
            Some(snapshot) => match &snapshot.view.error {
                Some((std::io::ErrorKind::Unsupported, message)) => {
                    Some(format!("Unsupported · {message}"))
                }
                Some((std::io::ErrorKind::PermissionDenied, message)) => {
                    Some(format!("Read-only · {message}"))
                }
                Some((_, message)) => Some(message.clone()),
                None if snapshot.view.rows.is_empty()
                    && snapshot
                        .view
                        .draws
                        .as_ref()
                        .is_none_or(|draws| draws.is_empty())
                    && snapshot.view.lost == 0 =>
                {
                    Some("No entries on this page".into())
                }
                None => None,
            },
        };
        if let Some(status) = status {
            return panel
                .child(
                    div()
                        .p_3()
                        .text_size(px(theme.ui_size))
                        .text_color(theme.text_secondary)
                        .child(status),
                )
                .children(utility);
        }
        let view = &snapshot
            .expect("a populated inspector view has a snapshot")
            .view;
        if let (Some(draws), Some(target)) = (&view.draws, &target) {
            return panel
                .child(self.render_draw_table(draws.clone(), view.lost, target, cx))
                .children(utility);
        }
        panel = panel
            .child(
                div()
                    .px_2()
                    .pt_2()
                    .text_size(px(theme.small_size))
                    .text_color(theme.text_muted)
                    .truncate()
                    .child(view.source.clone()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_2()
                    .pb_1()
                    .text_size(px(theme.small_size))
                    .child(format!("{} rows · {} lost", view.rows.len(), view.lost)),
            );
        if let Some(image) = &self.surface_image {
            panel = panel.child(
                gpui::img(image.clone())
                    .w_full()
                    .h(crate::ui_scale::ui_px(180.0, cx))
                    .object_fit(gpui::ObjectFit::Contain),
            );
        }
        // Key column scales with the panel; the lane column goes first when narrow.
        let show_lane = width >= 360.0;
        let key_width = (width * 0.36).clamp(90.0, 220.0);
        let rows = view.rows.clone();
        #[cfg(feature = "silvestris-ui")]
        let instruction_width = view.instruction_width;
        #[cfg(feature = "silvestris-ui")]
        let cpu_core = snapshot
            .filter(|snapshot| snapshot.offset.is_some())
            .map(|snapshot| snapshot.cpu.core);
        let weak = cx.entity().downgrade();
        let control = self.control;
        #[cfg(not(feature = "silvestris-ui"))]
        use gpui::uniform_list as inspection_list;
        #[cfg(feature = "silvestris-ui")]
        use silvestris::controls::table::virtual_table as inspection_list;
        panel
            .child(
                inspection_list("inspection-rows", rows.len(), move |range, _, cx| {
                    range
                        .map(|index| {
                            let row = &rows[index];
                            let weak = weak.clone();
                            let target = target.clone();
                            let action = row
                                .action
                                .clone()
                                .filter(|command| control || !command.mutates());
                            let tooltip = format!("{}\n{}", row.key, row.value);
                            #[cfg(feature = "silvestris-ui")]
                            let jump = (current == Panel::Cpu && row.key == "instruction")
                                .then(|| {
                                    inspection::instruction_address(&row.value)
                                        .zip(instruction_width)
                                })
                                .flatten();
                            #[cfg(feature = "silvestris-ui")]
                            let line = silvestris::controls::table::code_row(
                                ("inspection-row", index),
                                28.0,
                                cx,
                            );
                            #[cfg(not(feature = "silvestris-ui"))]
                            let line = {
                                let _ = cx;
                                div()
                                    .id(("inspection-row", index))
                                    .flex()
                                    .h(px(28.0))
                                    .px_2()
                                    .gap_2()
                                    .items_center()
                                    .overflow_hidden()
                                    .font_family(theme.mono)
                                    .text_size(px(theme.small_size))
                            };
                            let line = with_tooltip(
                                line.when(
                                    current == Panel::Cpu && matches!(row.lane, "PC" | "Line"),
                                    |line| line.bg(theme.action_pressed),
                                )
                                .when(show_lane, |line| {
                                    line.child(
                                        div()
                                            .w(px(48.0))
                                            .flex_none()
                                            .text_color(theme.text_muted)
                                            .child(row.lane),
                                    )
                                })
                                .child(
                                    div()
                                        .w(px(key_width))
                                        .flex_none()
                                        .truncate()
                                        .child(row.key.clone()),
                                )
                                .child(
                                    div().flex_1().min_w_0().truncate().child(row.value.clone()),
                                ),
                                tooltip,
                            );
                            #[cfg(feature = "silvestris-ui")]
                            if let (Some((address, length)), Some(target)) = (jump, target.as_ref())
                            {
                                let target = target.clone();
                                return line
                                    .debug_selector(move || format!("instruction-{address:08x}"))
                                    .cursor_pointer()
                                    .hover(|style| style.bg(theme.action_hover))
                                    .on_click(move |_, _, cx| {
                                        let _ = weak.update(cx, |view, cx| {
                                            view.jump_to_breakpoint(&target, address, length, cx);
                                            cx.notify();
                                        });
                                    });
                            }
                            #[cfg(feature = "silvestris-ui")]
                            if let (Some(target), Some(core), Some((register, text))) = (
                                target.as_ref(),
                                cpu_core.filter(|_| {
                                    current == Panel::Cpu && matches!(row.lane, "CPU" | "VFP")
                                }),
                                cpu_panel::register_index(&row.key).and_then(|index| {
                                    let first = row.value.split_whitespace().next()?;
                                    let text = first.strip_prefix("0x").unwrap_or(first);
                                    u32::from_str_radix(text, 16).ok()?;
                                    Some((index, text.to_owned()))
                                }),
                            ) {
                                let target = target.clone();
                                return line
                                    .debug_selector(move || format!("cpu-register-{register}"))
                                    .cursor_pointer()
                                    .on_click(move |_, window, cx| {
                                        let _ = weak.update(cx, |view, cx| {
                                            view.open_cpu_register(
                                                &target,
                                                core,
                                                register,
                                                text.clone(),
                                                window,
                                                cx,
                                            );
                                        });
                                    });
                            }
                            line.when_some(action, |element, command| {
                                element
                                    .cursor_pointer()
                                    .hover(|style| style.bg(theme.action_hover))
                                    .on_click(move |_, window, cx| {
                                        let _ = weak.update(cx, |view, cx| {
                                            #[cfg(feature = "silvestris-ui")]
                                            if let Some(target) = &target {
                                                view.dispatch_inspector_command(
                                                    target,
                                                    current,
                                                    command.clone(),
                                                    window,
                                                    cx,
                                                );
                                            }
                                            #[cfg(not(feature = "silvestris-ui"))]
                                            {
                                                let _ = (window, cx);
                                                view.debug_command(
                                                    &target,
                                                    current,
                                                    command.clone(),
                                                );
                                            }
                                        });
                                    })
                            })
                        })
                        .collect()
                })
                .flex_1()
                .min_h_0(),
            )
            .children(utility)
    }

    fn render_draw_table(
        &self,
        draws: Arc<Vec<inspection::DrawHeader>>,
        lost: u64,
        target: &SessionTarget,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        fn columns(values: [String; 4]) -> gpui::Div {
            let mut row = div().h_full().w_full().px_2().flex().gap_2().items_center();
            for (index, value) in values.into_iter().enumerate() {
                row = row.child(with_tooltip(
                    div()
                        .id(("draw-column", index))
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(value.clone()),
                    value,
                ));
            }
            row
        }
        let theme = theme::palette(cx);
        let target = target.clone();
        let selected = self
            .inspector_state
            .panel(&target, Panel::Gpu)
            .and_then(|state| state.selected_draw);
        let weak = cx.entity().downgrade();
        #[cfg(not(feature = "silvestris-ui"))]
        use gpui::uniform_list as draw_list;
        #[cfg(feature = "silvestris-ui")]
        use silvestris::controls::table::virtual_table as draw_list;
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .text_size(px(theme.small_size))
            .child(div().py_1().text_color(theme.text_secondary).child(format!(
                "{} draws · {} lost",
                draws.len(),
                lost
            )))
            .child(
                div()
                    .id("gpu-draw-columns")
                    .h(crate::ui_scale::ui_px(24.0, cx))
                    .flex_none()
                    .text_color(theme.text_secondary)
                    .child(columns(
                        ["Draw ID", "Command", "Saved inputs", "Capture"].map(str::to_owned),
                    )),
            )
            .child(
                draw_list("gpu-draw-table", draws.len(), move |range, _, _| {
                    range
                        .map(|index| {
                            let header = &draws[index];
                            let draw = header.draw;
                            let target = Some(target.clone());
                            let weak = weak.clone();
                            div()
                                .id(("gpu-draw", index))
                                .debug_selector(move || format!("gpu-draw-{index}"))
                                .h(px(28.0))
                                .flex()
                                .items_center()
                                .font_family(theme.mono)
                                .text_size(px(theme.small_size))
                                .cursor_pointer()
                                .when(selected != Some(draw), |row| {
                                    row.hover(|style| style.bg(theme.action_hover))
                                })
                                .child(
                                    columns([
                                        draw.to_string(),
                                        header
                                            .command
                                            .map_or_else(|| "—".into(), |id| id.to_string()),
                                        header
                                            .vertices
                                            .map_or_else(|| "—".into(), |count| count.to_string()),
                                        header.status().into(),
                                    ])
                                    .when(selected == Some(draw), |cells| {
                                        cells.bg(theme.action_pressed)
                                    }),
                                )
                                .on_click(move |_, _, cx| {
                                    let _ = weak.update(cx, |view, cx| {
                                        view.debug_command(
                                            &target,
                                            Panel::Gpu,
                                            D::GpuDraw { draw },
                                        );
                                        cx.notify();
                                    });
                                })
                        })
                        .collect()
                })
                .flex_1()
                .min_h_0(),
            )
    }

    fn render_draw_comparison_controls(
        &self,
        target: &SessionTarget,
        current: Option<&inspection::DrawArtifact>,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let baseline = self
            .inspector_state
            .panel(target, Panel::Gpu)
            .and_then(|state| state.draw_a.as_ref());
        if baseline.is_none() && current.is_none() {
            return None;
        }
        let theme = theme::palette(cx);
        let mut bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .text_size(px(theme.small_size))
            .child(baseline.map_or_else(
                || "Compare captured draws".into(),
                |a| format!("A · draw {}", a.draw),
            ));
        if let Some(a) = baseline {
            let a = a.clone();
            bar = bar.child(
                small_button(theme, "clear-draw-a", "Clear A", Tone::Plain, true).on_click(
                    cx.listener(move |view, _, _, cx| {
                        if view.inspection_target().as_ref() == Some(&a.target) {
                            view.inspector_state.panel_mut(&a.target, Panel::Gpu).draw_a = None;
                            cx.notify();
                        }
                    }),
                ),
            );
        }
        if let Some(b) = current.filter(|b| baseline.is_none_or(|a| a.draw != b.draw)) {
            let selected = b.clone();
            bar = bar.child(format!("Selected · draw {}", b.draw));
            bar = bar.child(
                small_button(theme, "set-draw-a", "Set as A", Tone::Plain, true).on_click(
                    cx.listener(move |view, _, _, cx| {
                        if view.inspection_target().as_ref() == Some(&selected.target) {
                            view.inspector_state
                                .panel_mut(&selected.target, Panel::Gpu)
                                .draw_a = Some(selected.clone());
                            cx.notify();
                        }
                    }),
                ),
            );
            if let Some(a) = baseline {
                let (a, b) = (a.clone(), b.clone());
                bar = bar.child(
                    small_button(theme, "compare-draws", "Compare as B", Tone::Primary, true)
                        .on_click(cx.listener(move |view, _, _, _| {
                            if view.inspection_target().as_ref() == Some(&b.target) {
                                view.send(Command::CompareGpuDraws {
                                    a: a.clone(),
                                    b: b.clone(),
                                });
                            }
                        })),
                );
            }
        }
        Some(bar)
    }

    fn render_saved_textures(
        &self,
        capture: &inspection::Inspection,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let draw = capture.draw_artifact.as_ref()?;
        if capture.draw_textures.is_empty() {
            return None;
        }
        let theme = theme::palette(cx);
        let mut rows = div().px_2().py_1().text_size(px(theme.small_size));
        for texture in &capture.draw_textures {
            let mut row = div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(texture.label.clone());
            if let Some(reason) = &texture.unavailable {
                row = row.child(div().text_color(theme.text_muted).child(reason.clone()));
            } else {
                let draw = draw.clone();
                let resource = texture.index;
                row = row.child(
                    small_button(
                        theme,
                        format!("preview-saved-texture-{resource}"),
                        "Preview",
                        Tone::Plain,
                        true,
                    )
                    .on_click(cx.listener(move |view, _, _, _| {
                        if view.inspection_target().as_ref() == Some(&draw.target) {
                            view.send(Command::PreviewGpuTexture {
                                draw: draw.clone(),
                                resource,
                            });
                        }
                    })),
                );
            }
            rows = rows.child(row);
        }
        Some(rows)
    }

    /// Utilities that are not tied to the selected view.
    #[cfg(not(feature = "silvestris-ui"))]
    fn render_utility_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::palette(cx);
        let target = self.inspection_target();
        let mut keys = div().flex().flex_col().px_2().pb_1();
        for (key, action) in KEYS {
            keys = keys.child(
                div()
                    .flex()
                    .justify_between()
                    .gap_3()
                    .h(px(20.0))
                    .text_size(px(theme.small_size))
                    .child(div().font_family(theme.mono).child(key))
                    .child(div().text_color(theme.text_muted).child(action)),
            );
        }
        popover(theme, "inspector-utility-menu")
            .top(px(TOOLBAR_HEIGHT - 6.0))
            .right(px(8.0))
            .w(px(280.0))
            .on_mouse_down_out(cx.listener(|view, _, _, _| view.menu = Menu::Closed))
            .child(
                menu_item(theme, "open-trace", "Open JSONL trace…", "≤ 64 MiB").on_click(
                    cx.listener(|view, _, _, cx| {
                        view.menu = Menu::Closed;
                        view.open_trace(cx);
                    }),
                ),
            )
            .child(
                menu_item(
                    theme,
                    "clipboard-command",
                    "Run clipboard JSON",
                    "debug command",
                )
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.menu = Menu::Closed;
                    view.run_clipboard_command(&target, window, cx);
                })),
            )
            .child(div().h(px(1.0)).my_1().bg(theme.border))
            .child(menu_heading(theme, "KEYBOARD"))
            .child(keys)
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
                    #[cfg(feature = "silvestris-ui")]
                    if let Some(target) = target {
                        self.dispatch_inspector_command(target, Panel::Result, command, window, cx);
                    }
                    #[cfg(not(feature = "silvestris-ui"))]
                    {
                        let _ = window;
                        self.debug_command(target, Panel::Result, command);
                    }
                }

                Err(error) => self.error = error.into(),
            },
            Err(error) => self.error = error.to_string(),
        }
    }

    fn render_error(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = theme::palette(cx);
        if self.error.is_empty() || self.error == self.dismissed_error {
            return None;
        }
        let dismiss = icon_button(theme, "dismiss-error", Icon::Close, "Dismiss").on_click(
            cx.listener(|view, _: &ClickEvent, _, cx| {
                view.dismissed_error = view.error.clone();
                cx.notify();
            }),
        );
        #[cfg(feature = "silvestris-ui")]
        return Some(
            silvestris::controls::notice::error_banner(self.error.clone(), dismiss, cx)
                .into_any_element(),
        );
        #[cfg(not(feature = "silvestris-ui"))]
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_3()
                .mx_4()
                .mt_3()
                .px_3()
                .py_2()
                .rounded(px(6.0))
                .border_1()
                .border_color(theme.error)
                .text_size(px(theme.ui_size))
                .child(div().size(px(6.0)).rounded_full().bg(theme.error))
                .child(div().flex_1().child(self.error.clone()))
                .child(dismiss)
                .into_any_element(),
        )
    }

    #[cfg(not(feature = "silvestris-ui"))]
    fn render_gauges(
        &self,
        mode: GaugeMode,
        main: f32,
        summary: &SessionSummary,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme::palette(cx);
        let telemetry = &summary.telemetry;
        match mode {
            GaugeMode::Cards => gauges::gauge_cards(theme, telemetry, cx).into_any_element(),
            GaugeMode::Compact { expanded } => {
                let pills = layout::pills(main);
                let [fps, speed, frame, rest @ ..] = gauges::gauges(theme, telemetry);
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap(px(layout::PILL_GAP))
                    .w(px(main))
                    .p(px(layout::PILL_PADDING))
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(layout::PILL_GAP))
                            .child(gauges::gauge_pills(
                                theme,
                                [fps, speed, frame],
                                pills.primary_width,
                                false,
                                cx,
                            ))
                            .child(
                                icon_button(
                                    theme,
                                    "gauges-disclosure",
                                    if expanded {
                                        Icon::ChevronDown
                                    } else {
                                        Icon::ChevronUp
                                    },
                                    if expanded {
                                        "Show fewer gauges"
                                    } else {
                                        "Show all gauges: audio, renderer, worker, control"
                                    },
                                )
                                .on_click(cx.listener(
                                    |view, _: &ClickEvent, _, _| {
                                        view.gauges_expanded = !view.gauges_expanded;
                                    },
                                )),
                            ),
                    )
                    .when(expanded, |strip| {
                        strip.child(gauges::gauge_pills(
                            theme,
                            rest,
                            pills.secondary_width,
                            true,
                            cx,
                        ))
                    })
                    .into_any_element()
            }
        }
    }
}

impl LotusWindow {
    /// The mounted shared workspace. Console entities, drags and dividers all
    /// live here; this function only sizes the stage and captures the public
    /// revision before a divider gesture.
    #[cfg(feature = "silvestris-ui")]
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

    /// The portable renderer without Silvestris. It keeps the old split plan
    /// until the shared workspace replaces it on every platform.
    #[cfg(not(feature = "silvestris-ui"))]
    fn render_workspace(
        &mut self,
        plan: &Plan,
        viewport_height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mode = layout::gauge_mode(plan.main, viewport_height, self.gauges_expanded);
        // A split shows each console's gauges beside its own tile instead (lotus#70).
        let split = matches!(self.workspace.layout, Layout::Split { .. });
        let loaded = self
            .selected_summary()
            .filter(|summary| summary.info.asset.is_some() && !split)
            .cloned();
        let gauge_height = if loaded.is_some() {
            layout::gauge_height(mode, plan.main)
        } else {
            0.0
        };
        let stage = self.render_stage(plan, gauge_height, viewport_height, window, cx);
        let gauges = loaded.map(|summary| self.render_gauges(mode, plan.main, &summary, cx));
        let (legacy_toolbar, legacy_load, legacy_actions) = (
            Some(self.render_toolbar(layout::toolbar_density(plan.main), cx)),
            (self.menu == Menu::Load).then(|| self.render_load_menu(cx)),
            (self.menu == Menu::Toolbar).then(|| self.render_toolbar_menu(cx)),
        );
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(plan.main.max(0.0)))
            .min_w_0()
            .h_full()
            .children(legacy_toolbar)
            .children(self.render_error(cx))
            .child(self.render_drop_stage(stage, cx))
            .children(gauges)
            .children(legacy_load)
            .children(legacy_actions)
            .into_any_element()
    }
}

impl Render for LotusWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::palette(cx);
        #[cfg(feature = "silvestris-ui")]
        {
            let _ = self.tiled_workspace(_window, cx);
            // Stage presentation before a reconcile can create console
            // entities: the provider may not borrow this window to ask.
            self.prepare_console_views(cx);
            self.sync_consoles(cx);
            self.stash_empty_workspace(cx);
            if self.tiled_stale && self.tiled.is_some() {
                self.tiled_stale = false;
                self.reconcile_tiled(_window, cx);
            }
        }
        // The shared workspace reports from console paint observations in
        // `poll`; the legacy renderer still synthesises them here.
        #[cfg(not(feature = "silvestris-ui"))]
        if let Some(controller) = &self.controller {
            let tiles = self
                .workspace
                .layout
                .visible()
                .into_iter()
                .filter_map(|session| {
                    let summary = self.sessions.iter().find(|row| row.info.id == session)?;
                    Some(RenderedTile {
                        session: session.to_owned(),
                        summary_epoch: summary.telemetry.epoch,
                        observed_epoch: summary.telemetry.epoch,
                        guest_frames: summary.telemetry.frames,
                        preview: self.tiles.get(session).and_then(|tile| tile.preview),
                        committed_layout_revision: self.workspace.revision,
                        requested_screens: screens_name(
                            self.workspace
                                .layout
                                .screens_of(session)
                                .unwrap_or_default(),
                        )
                        .to_string(),
                        painted_screens: Some(
                            match self.screens_of(session) {
                                ScreenLayout::SideBySide => "side_by_side",
                                ScreenLayout::Stacked => "stacked",
                            }
                            .to_string(),
                        ),
                        scale: 0.0,
                        measured: None,
                        painted: [false, false],
                        paints: 0,
                    })
                })
                .collect();
            controller.ui.rendered(self.workspace.revision, tiles);
        }
        if !cx.has_active_drag() {
            // A drag released outside every drop target, or cancelled.
            self.drop_target = None;
            self.ratio_drag = None;
            #[cfg(feature = "silvestris-ui")]
            {
                self.tile_over_sidebar = false;
            }
        }
        #[cfg(not(feature = "silvestris-ui"))]
        let content = {
            let plan = self.plan(_window, cx);
            let height = f32::from(_window.viewport_size().height);
            let main = self.render_workspace(&plan, height, _window, cx);
            let sidebar = self.render_sidebar(&plan, cx);
            div()
                .flex()
                .size_full()
                .child(self.render_drop_sidebar(sidebar, cx))
                .child(main)
                .when_some(plan.inspector, |root, width| {
                    root.child(self.render_inspector(width, true, cx))
                })
                .when(plan.inspector_rail, |root| {
                    root.child(self.render_inspector_rail(&plan, cx))
                })
                .children(
                    self.inspect_tile
                        .clone()
                        .filter(|_| self.split())
                        .map(|session| self.render_tile_inspector(&plan, &session, cx)),
                )
                .into_any_element()
        };
        #[cfg(feature = "silvestris-ui")]
        self.sync_shared_commands(_window, cx);
        #[cfg(feature = "silvestris-ui")]
        self.ensure_command_palette(_window, cx);
        #[cfg(feature = "silvestris-ui")]
        self.ensure_gdb_panel(_window, cx);
        #[cfg(feature = "silvestris-ui")]
        let content = self.render_shared_window(_window, cx);
        #[cfg(feature = "silvestris-ui")]
        let menu_overlay = Some(gpui::deferred(self.shared_commands.menu.clone()).with_priority(1));
        #[cfg(not(feature = "silvestris-ui"))]
        let menu_overlay: Option<gpui::Empty> = None;
        #[cfg(feature = "silvestris-ui")]
        let confirmation = self
            .render_confirmation(cx)
            .map(|sheet| gpui::deferred(sheet).with_priority(2));
        #[cfg(not(feature = "silvestris-ui"))]
        let confirmation: Option<gpui::Empty> = None;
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
            .on_drop(cx.listener(|view, _: &DividerDrag, _, _| {
                if let (Some(ratio), true) = (view.ratio_drag.take(), view.split()) {
                    view.send(Command::Workspace(Operation::SetRatio { ratio }));
                }
            }))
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
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.modifiers.control && event.keystroke.key == "," {
                    view.open_settings(crate::settings_window::Target::Global, cx);
                    return;
                }
                if event.keystroke.modifiers.control && event.keystroke.key == "o" {
                    #[cfg(feature = "silvestris-ui")]
                    {
                        let target = view
                            .focused_summary()
                            .filter(|summary| summary.telemetry.state.is_active())
                            .map(|summary| {
                                OpenTarget::existing(SessionTarget::from_summary(summary))
                            })
                            .unwrap_or_default();
                        view.open_file(window, target, cx);
                    }
                    #[cfg(not(feature = "silvestris-ui"))]
                    {
                        let target = view
                            .focused_summary()
                            .filter(|summary| summary.telemetry.state.is_active())
                            .map(|summary| {
                                OpenTarget::existing(SessionTarget::from_summary(summary))
                            })
                            .unwrap_or_default();
                        view.open_file(target, cx);
                    }
                    return;
                }
                view.key_down(event, window, cx);
            }))
            .on_key_up(cx.listener(|view, event: &KeyUpEvent, _, _| {
                view.button(&event.keystroke.key, false)
            }))
            .child(content)
            // Silvestris menus.md: mount once as a priority-1 deferred overlay.
            .children(menu_overlay)
            .children(confirmation);
        // Silvestris commands.md: registry shortcuts dispatch at this responder
        // boundary, ahead of the root's key_down (and so guest input).
        #[cfg(feature = "silvestris-ui")]
        return silvestris::command::CommandScope::new(
            "lotus-commands",
            shared_commands::COMMAND_CONTEXT,
            self.shared_commands.registry.clone(),
        )
        .child(root)
        .into_any_element();
        #[cfg(not(feature = "silvestris-ui"))]
        root.into_any_element()
    }
}

/// Largest scale at which both screens fit `width` x `height`, at least 0.5.
#[must_use]
/// Screens of one shown session and where its touch screen was last laid out.
#[derive(Default)]
struct TileView {
    images: Vec<Arc<RenderImage>>,
    epoch: u64,
    preview: Option<PreviewIdentity>,
    #[cfg_attr(feature = "silvestris-ui", allow(dead_code))]
    touch: Arc<Mutex<Option<TouchTransform>>>,
}

/// Replaced frames leave the sprite atlas immediately so streaming stays bounded.
fn drop_images(images: Vec<Arc<RenderImage>>, cx: &mut Context<LotusWindow>) {
    for old in images {
        cx.drop_image(old, None);
    }
}

#[cfg(feature = "silvestris-ui")]
fn tile_message(_: theme::Palette, text: &'static str) -> AnyElement {
    silvestris::controls::Notice::new(text, "").into_any_element()
}

#[cfg(not(feature = "silvestris-ui"))]
fn tile_message(theme: theme::Palette, text: &'static str) -> AnyElement {
    div()
        .flex()
        .flex_1()
        .items_center()
        .justify_center()
        .text_color(theme.text_muted)
        .child(text)
        .into_any_element()
}

pub(crate) use console_policy::{SplitPlan, TilePlan};

#[cfg(test)]
impl SplitPlan {
    /// Space each tile's gauges take on its outer edge, gap included: left of the first
    /// and right of the second tile, or above the first and below the second.
    fn gauge_edge(&self) -> f32 {
        gauge_edge(self.vertical, Metrics::baseline())
    }
}

fn gauge_edge(vertical: bool, metrics: Metrics) -> f32 {
    metrics.gauge_gap
        + if vertical {
            metrics.gauge_row
        } else {
            metrics.gauge_column
        }
}

fn split_plan(
    width: f32,
    height: f32,
    axis: Axis,
    ratio: f32,
    screens: [workspace::ScreenLayout; 2],
    held: Option<SplitPlan>,
    metrics: Metrics,
) -> SplitPlan {
    console_policy::split_plan(width, height, axis, ratio, screens, held, metrics)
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

#[cfg(not(feature = "silvestris-ui"))]
fn row_meta(summary: &SessionSummary) -> String {
    session_tree::session_detail(summary)
}

fn section_label(theme: theme::Palette, text: &'static str, cx: &App) -> impl IntoElement {
    div()
        .text_size(crate::ui_scale::font_px(10.5, cx))
        .font_weight(theme.medium_weight)
        .text_color(theme.text_muted)
        .child(text)
}

#[cfg(not(feature = "silvestris-ui"))]
fn badge(text: &'static str, colour: Rgba) -> impl IntoElement {
    div()
        .px(px(6.0))
        .py(px(1.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(colour)
        .text_size(px(10.0))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(colour)
        .child(text)
}

#[cfg(not(feature = "silvestris-ui"))]
fn tone_colour(theme: theme::Palette, tone: Tone) -> Rgba {
    match tone {
        Tone::Primary => theme.primary_text,
        Tone::Plain => theme.text,
        Tone::Danger => theme.error,
    }
}

/// Bordered (or filled, for `Primary`) control; keyboard focusable.
#[cfg(not(feature = "silvestris-ui"))]
fn control(
    theme: theme::Palette,
    id: impl Into<SharedString>,
    tone: Tone,
    enabled: bool,
    height: f32,
) -> Stateful<Div> {
    let base = div()
        .id(id.into())
        .tab_index(0)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap_1()
        .h(px(height))
        .rounded(px(6.0))
        .font_weight(theme.medium_weight)
        .whitespace_nowrap()
        .text_color(tone_colour(theme, tone))
        .focus_visible(|style| style.border_color(theme.focus_ring));
    let base = match tone {
        Tone::Primary => base
            .bg(theme.primary_fill)
            .border_1()
            .border_color(theme.primary_fill),
        Tone::Plain | Tone::Danger => base.border_1().border_color(theme.border),
    };
    if enabled {
        base.cursor_pointer().hover(move |style| match tone {
            Tone::Primary => style.opacity(0.88),
            Tone::Plain | Tone::Danger => style
                .bg(theme.action_hover)
                .border_color(theme.border_strong),
        })
    } else {
        base.opacity(0.4)
    }
}

#[cfg(feature = "silvestris-ui")]
fn workspace_button(
    theme: theme::Palette,
    id: impl Into<SharedString>,
    label: &'static str,
    tone: Tone,
    enabled: bool,
) -> CompactButton {
    small_button(theme, id, label, tone, enabled).size(silvestris::controls::ControlSize::Regular)
}

#[cfg(not(feature = "silvestris-ui"))]
use button as workspace_button;

#[cfg(not(feature = "silvestris-ui"))]
fn button(
    theme: theme::Palette,
    id: impl Into<SharedString>,
    label: &'static str,
    tone: Tone,
    enabled: bool,
) -> Stateful<Div> {
    control(theme, id, tone, enabled, 30.0)
        .px_3()
        .text_size(px(theme.ui_size))
        .child(label)
}

/// Inspector context command: shorter than toolbar buttons.
#[cfg(feature = "silvestris-ui")]
type CompactButton = silvestris::controls::Button;
#[cfg(not(feature = "silvestris-ui"))]
type CompactButton = Stateful<Div>;

fn compact_tooltip(button: CompactButton, text: impl Into<SharedString>) -> CompactButton {
    #[cfg(feature = "silvestris-ui")]
    return button.tooltip(text);
    #[cfg(not(feature = "silvestris-ui"))]
    with_tooltip(button, text)
}

#[cfg(feature = "silvestris-ui")]
fn small_button(
    _: theme::Palette,
    id: impl Into<SharedString>,
    label: &'static str,
    tone: Tone,
    enabled: bool,
) -> CompactButton {
    CompactButton::new(id.into(), label)
        .size(silvestris::controls::ControlSize::Small)
        .default_button(matches!(tone, Tone::Primary))
        .destructive(matches!(tone, Tone::Danger))
        .disabled(!enabled)
}

#[cfg(not(feature = "silvestris-ui"))]
fn small_button(
    theme: theme::Palette,
    id: impl Into<SharedString>,
    label: &'static str,
    tone: Tone,
    enabled: bool,
) -> Stateful<Div> {
    control(theme, id, tone, enabled, 26.0)
        .px_2()
        .text_size(px(theme.small_size))
        .child(label)
}

/// Square icon control for the condensed toolbar.
#[cfg(not(feature = "silvestris-ui"))]
fn icon_tool(theme: theme::Palette, id: impl Into<SharedString>, glyph: Icon) -> Stateful<Div> {
    control(theme, id, Tone::Plain, true, 30.0)
        .min_w(px(30.0))
        .px(px(7.0))
        .child(icon(glyph, 16.0, theme.text))
}

/// Toolbar action: labelled at full width, otherwise an icon with a tooltip.
#[allow(
    clippy::too_many_arguments,
    reason = "Explicit palette added to the legacy toolbar composer; shared command migration is tracked in #133."
)]
#[cfg(not(feature = "silvestris-ui"))]
fn tool_button(
    theme: theme::Palette,
    id: &'static str,
    label: &'static str,
    glyph: Icon,
    description: &'static str,
    labelled: bool,
    enabled: bool,
    tone: Tone,
) -> Stateful<Div> {
    if labelled {
        return button(theme, id, label, tone, enabled);
    }
    with_tooltip(
        control(theme, id, tone, enabled, 30.0)
            .w(px(30.0))
            .child(icon(glyph, 16.0, tone_colour(theme, tone))),
        description,
    )
}

/// Inspector rail entry. The current view gets a surface, a stronger icon and
/// a bar on the outer edge, so it does not depend on colour alone.
#[cfg(not(feature = "silvestris-ui"))]
fn rail_button(
    theme: theme::Palette,
    id: impl Into<SharedString>,
    glyph: Icon,
    current: bool,
    enabled: bool,
    description: impl Into<SharedString>,
) -> Stateful<Div> {
    let button = div()
        .id(id.into())
        .tab_index(0)
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(32.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(|style| style.border_color(theme.focus_ring))
        .child(icon(
            glyph,
            16.0,
            if current {
                theme.text
            } else {
                theme.text_secondary
            },
        ))
        .when(current, |button| {
            button.bg(theme.action_pressed).child(
                div()
                    .absolute()
                    .left(px(-5.0))
                    .top(px(7.0))
                    .h(px(16.0))
                    .w(px(3.0))
                    .rounded(px(1.0))
                    .bg(theme.text),
            )
        })
        .when(enabled, |button| {
            button
                .cursor_pointer()
                .hover(|style| style.bg(theme.action_hover))
        })
        .when(!enabled, |button| button.opacity(0.4));
    with_tooltip(button, description)
}

/// What follows the pointer during a drag: the session's name, or nothing for the divider.
#[cfg_attr(feature = "silvestris-ui", allow(dead_code))]
struct DragGhost(SharedString);

impl Render for DragGhost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::palette(cx);
        if self.0.is_empty() {
            return div();
        }
        div()
            .px_2()
            .py_1()
            .rounded(px(4.0))
            .bg(theme.window)
            .border_1()
            .border_color(theme.info)
            .font_family(theme.font)
            .text_size(px(theme.small_size))
            .text_color(theme.text)
            .child(self.0.clone())
    }
}

/// Small text tooltip; GPUI tooltips are views.
#[cfg(not(feature = "silvestris-ui"))]
struct Tooltip(SharedString);

#[cfg(not(feature = "silvestris-ui"))]
impl Render for Tooltip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::palette(cx);
        div()
            .max_w(px(360.0))
            .px_2()
            .py_1()
            .rounded(px(4.0))
            .bg(theme.window)
            .border_1()
            .border_color(theme.border_strong)
            .font_family(theme.font)
            .text_size(px(theme.small_size))
            .text_color(theme.text)
            .child(self.0.clone())
    }
}

#[cfg(feature = "silvestris-ui")]
pub(crate) use silvestris::controls::tooltip::attach as with_tooltip;

#[cfg(not(feature = "silvestris-ui"))]
pub(crate) fn with_tooltip(element: Stateful<Div>, text: impl Into<SharedString>) -> Stateful<Div> {
    let text = text.into();
    element.tooltip(move |_, cx| cx.new(|_| Tooltip(text.clone())).into())
}

#[cfg(feature = "silvestris-ui")]
fn icon_button(
    _: theme::Palette,
    id: impl Into<SharedString>,
    glyph: Icon,
    description: impl Into<SharedString>,
) -> CompactButton {
    let description = description.into();
    CompactButton::new(id.into(), description.clone())
        .style(silvestris::controls::ButtonStyle::Gradient)
        .icon(move |ink| icon(glyph, 12.0, ink))
        .tooltip(description)
}

#[cfg(not(feature = "silvestris-ui"))]
fn icon_button(
    theme: theme::Palette,
    id: impl Into<SharedString>,
    glyph: Icon,
    description: impl Into<SharedString>,
) -> Stateful<Div> {
    let description: SharedString = description.into();
    let button = div()
        .id(id.into())
        .role(gpui::Role::Button)
        .aria_label(description.clone())
        .tab_index(0)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(24.0))
        .rounded(px(5.0))
        .border_1()
        .border_color(gpui::transparent_black())
        .cursor_pointer()
        .hover(|style| style.bg(theme.action_hover))
        .focus_visible(|style| style.border_color(theme.focus_ring))
        .child(icon(glyph, 14.0, theme.text_secondary));
    with_tooltip(button, description)
}

#[cfg(not(feature = "silvestris-ui"))]
fn popover(theme: theme::Palette, id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .flex()
        .flex_col()
        .p_1()
        .rounded(px(8.0))
        .bg(theme.window)
        .border_1()
        .border_color(theme.border_strong)
        .shadow_lg()
        .occlude()
}

#[cfg(not(feature = "silvestris-ui"))]
fn menu_heading(theme: theme::Palette, text: &'static str) -> impl IntoElement {
    div().px_2().pt_2().pb_1().child(
        div()
            .text_size(px(10.5))
            .font_weight(theme.medium_weight)
            .text_color(theme.text_muted)
            .child(text),
    )
}

#[cfg(not(feature = "silvestris-ui"))]
fn menu_item(
    theme: theme::Palette,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    detail: impl Into<SharedString>,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .tab_index(0)
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .h(px(28.0))
        .px_2()
        .rounded(px(5.0))
        .border_1()
        .border_color(gpui::transparent_black())
        .cursor_pointer()
        .hover(|style| style.bg(theme.action_hover))
        .focus_visible(|style| style.border_color(theme.focus_ring))
        .child(div().truncate().child(label.into()))
        .child(
            div()
                .flex_none()
                .text_size(px(theme.small_size))
                .text_color(theme.text_muted)
                .child(detail.into()),
        )
}

/// Menu row with a check box drawn as a shape, so state is not colour alone.
#[cfg(not(feature = "silvestris-ui"))]
fn checkbox_item(
    theme: theme::Palette,
    id: impl Into<SharedString>,
    label: &'static str,
    checked: bool,
    enabled: bool,
) -> Stateful<Div> {
    let mut item = div()
        .id(id.into())
        .tab_index(0)
        .flex()
        .items_center()
        .gap_2()
        .h(px(28.0))
        .px_2()
        .rounded(px(5.0))
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(|style| style.border_color(theme.focus_ring))
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(14.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(theme.border_strong)
                .when(checked, |box_| {
                    box_.bg(theme.text)
                        .child(div().size(px(6.0)).rounded(px(1.0)).bg(theme.window))
                }),
        )
        .child(div().flex_1().truncate().child(label));
    if enabled {
        item = item
            .cursor_pointer()
            .hover(|style| style.bg(theme.action_hover));
    } else {
        item = item.opacity(0.4);
    }
    item
}

#[cfg(feature = "silvestris-ui")]
fn empty_state(
    _: theme::Palette,
    title: &'static str,
    body: String,
) -> silvestris::controls::Notice {
    silvestris::controls::Notice::new(title, body)
}

#[cfg(not(feature = "silvestris-ui"))]
fn empty_state(theme: theme::Palette, title: &'static str, body: String) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_2()
        .p_6()
        .child(
            div()
                .text_size(px(theme.ui_size))
                .font_weight(theme.medium_weight)
                .child(title),
        )
        .child(
            div()
                .max_w(px(420.0))
                .text_center()
                .text_size(px(theme.ui_size))
                .text_color(theme.text_muted)
                .child(body),
        )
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
        super::split_plan(
            width,
            height,
            axis,
            ratio,
            screens,
            held,
            Metrics::baseline(),
        )
    }

    fn fit_scale(layout: ScreenLayout, width: f32, height: f32) -> f32 {
        super::fit_scale(layout, width, height, Metrics::baseline())
    }

    /// UI 150%, font 100%, device scale 1.25: authored geometry grows once,
    /// explicit typography does not follow the interface, and the bottom
    /// screen still maps to 320 x 240 guest coordinates.
    #[cfg(feature = "silvestris-ui")]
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
        let (_view, cx) = app.add_window_view(LotusWindow::test_preview);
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

    #[cfg(feature = "silvestris-ui")]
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

    #[cfg(feature = "silvestris-ui")]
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
            let mut view = LotusWindow::test_preview(window, cx);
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
            view.selected = target.id.clone();
            view.inspected = target.id.clone();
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
        let total = off.tiles[0].width + off.tiles[1].width + 2.0 * off.gauge_edge() + TILE_GAP;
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
                        let gauges = 2.0 * plan.gauge_edge();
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

    /// The rendered main window presents the focused tile while the sidebar keeps
    /// its own selection. Global commands, the Screens radio and the inspector each
    /// read their own routing fact, and the stage shows the focused tile's pixels.
    #[test]
    fn rendered_presentation_routes_to_focus_not_selection() {
        use super::shared_commands::{GlobalCommand, SessionCommand};
        use gpui::{px, size, TestAppContext};
        use lotus_session::workspace::{
            Operation, ScreenLayout as SessionScreens, Viewport, Workspace,
        };
        use std::sync::{Arc, Mutex};

        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = LotusWindow::test_preview(window, cx);
            view.sessions = Arc::new(vec![
                summary("a", 5, lotus_session::SessionState::Running),
                summary("b", 9, lotus_session::SessionState::Paused),
            ]);
            view.selected = "a".into();
            view.inspected = "a".into();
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
                        touch: Arc::new(Mutex::new(None)),
                    },
                );
            }
            view
        });
        cx.simulate_resize(size(px(1280.), px(880.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let (focused, keyboard, presented, selected, inspector, displayed, screens) =
            cx.update(|_, cx| {
                let view = view.read(cx);
                (
                    view.targeting().focused.clone(),
                    view.keyboard_target(),
                    view.presented_summary()
                        .map(|summary| summary.info.id.clone()),
                    view.selected.clone(),
                    view.inspection_target().map(|target| target.id),
                    view.targeting().displayed,
                    view.focused_screens(),
                )
            });
        assert_eq!(focused.as_deref(), Some("b"));
        assert_eq!(keyboard.as_deref(), Some("b"));
        assert_eq!(presented.as_deref(), Some("b"));
        assert_eq!(selected, "a");
        assert_eq!(inspector.as_deref(), Some("a"));
        assert_eq!(displayed, [Some("a".into()), Some("b".into())]);
        assert_eq!(screens, ScreenLayout::SideBySide);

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
            assert!(descriptor.enabled);
            assert_eq!(descriptor.label, "Run");
            // Screens radio follows B's committed arrangement, not A's.
            let descriptors = view.shared_commands.registry.read(cx);
            let checked = |layout: ScreenLayout| {
                descriptors
                    .descriptors()
                    .get(&GlobalCommand::Screens(layout).id().into())
                    .is_some_and(|descriptor| descriptor.checked)
            };
            assert!(checked(ScreenLayout::SideBySide));
            assert!(!checked(ScreenLayout::Stacked));
            // The stage carries B's pixels; A's distinct frame is not shown.
            let shown = view.tiles.get("b").expect("B tile").images[0]
                .as_bytes(0)
                .expect("top pixels");
            let other = view.tiles.get("a").expect("A tile").images[0]
                .as_bytes(0)
                .expect("top pixels");
            assert_eq!(shown[0], 0x77);
            assert_eq!(other[0], 0x11);
        });
    }

    /// The A-selected/B-displayed controller scenario through the mounted main
    /// window: an MCP `single(B)` presents B, while selection, epochs, pixels,
    /// keyboard and the Screens radio all read their own committed fact.
    #[test]
    fn mcp_single_presents_b_while_a_stays_selected_in_the_window() {
        use super::shared_commands::{GlobalCommand, SessionCommand};
        use gpui::{px, size, TestAppContext};
        use lotus_protocol::envelope::SessionUuid;
        use lotus_session::supervisor::SessionKind;
        use lotus_session::telemetry::Actor;
        use lotus_session::workspace::Operation;
        use std::time::{Duration, Instant};

        let worker = {
            let beside = std::env::current_exe()
                .expect("test exe")
                .parent()
                .and_then(|deps| deps.parent())
                .map(|debug| debug.join("lotus-mock-native"));
            beside.filter(|path| path.exists()).unwrap_or_else(|| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../target/debug/lotus-mock-native")
            })
        };
        let base =
            std::env::temp_dir().join(format!("lotus-window-ab-{}", SessionUuid::generate()));
        std::fs::create_dir_all(&base).expect("base");
        let asset = base.join("demo.3dsx");
        std::fs::write(&asset, b"3DSX").expect("asset");
        let mut config = HostConfig::new(worker, base.join("store"));
        config.allow_control = true;
        config.assets.insert("demo".into(), asset);

        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = LotusWindow::new(Some(config), McpMode::Off, window, cx);
            view.preferences = crate::desktop_preferences::install(None, cx);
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
        let wait =
            |cx: &mut gpui::VisualTestContext, what: &str, ready: &dyn Fn(&LotusWindow) -> bool| {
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
                    if done {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            };
        wait(cx, "two sessions", &|view: &LotusWindow| {
            view.sessions.len() == 2 && view.pending == 0
        });
        let (a, b) = cx.update(|_, cx| {
            let view = view.read(cx);
            let ids: Vec<String> = view.sessions.iter().map(|s| s.info.id.clone()).collect();
            (ids[0].clone(), ids[1].clone())
        });
        // A playing, B paused: a stale Run label would be visible.
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.send(Command::Play(a.clone()));
                view.send(Command::Pause(b.clone()));
            })
        });
        wait(cx, "A playing and B paused", &|view: &LotusWindow| {
            let state = |id: &str| {
                view.sessions
                    .iter()
                    .find(|s| s.info.id == id)
                    .map(|s| (s.telemetry.state, s.telemetry.playing))
            };
            state(&a) == Some((lotus_session::SessionState::Running, true))
                && state(&b) == Some((lotus_session::SessionState::Paused, false))
        });
        // B's arrangement differs from A's so the radio has something to follow.
        cx.update(|_, cx| view.update(cx, |view, _| view.send(Command::Select(b.clone()))));
        wait(cx, "B shown", &|view: &LotusWindow| {
            view.selected == b && view.workspace.layout.visible() == [b.as_str()]
        });
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.send(Command::Workspace(Operation::SetScreenLayout {
                    viewport: lotus_session::workspace::Viewport::First,
                    screens: lotus_session::workspace::ScreenLayout::SideBySide,
                }));
            })
        });
        wait(cx, "B side by side", &|view: &LotusWindow| {
            view.focused_screens() == ScreenLayout::SideBySide
        });
        cx.update(|_, cx| view.update(cx, |view, _| view.send(Command::Select(a.clone()))));
        wait(cx, "A shown again", &|view: &LotusWindow| {
            view.selected == a && view.workspace.layout.visible() == [a.as_str()]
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
        wait(cx, "B presented", &|view: &LotusWindow| {
            view.workspace.layout.visible() == [b.as_str()]
        });
        wait(cx, "B preview", &|view: &LotusWindow| {
            view.tiles
                .get(&b)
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
        let (focused, keyboard, presented_epoch, presented_state, selected, checked) =
            cx.update(|_, cx| {
                let view = view.read(cx);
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
                    view.selected.clone(),
                    checked,
                )
            });
        assert_eq!(focused.as_deref(), Some(b.as_str()));
        assert_eq!(keyboard.as_deref(), Some(b.as_str()));
        assert_eq!(presented_epoch, b_epoch);
        assert_eq!(presented_state, lotus_session::SessionState::Paused);
        assert_eq!(selected, a, "the workspace never changes the selection");
        assert!(checked);

        cx.update(|_, cx| {
            let view = view.read(cx);
            let run = view.session_command_id(SessionCommand::Run);
            let descriptors = view.shared_commands.registry.read(cx);
            let run = descriptors.descriptors().get(&run).expect("run descriptor");
            assert!(run.enabled);
            assert_eq!(run.label, "Run", "A playing leaked into B's label");
            let tile = view.tiles.get(&b).expect("B tile");
            assert_eq!(
                tile.preview.as_ref().map(|preview| preview.epoch),
                Some(b_epoch)
            );
            let pixel = |id: &str| {
                view.tiles
                    .get(id)
                    .and_then(|tile| tile.images.first())
                    .and_then(|image| image.as_bytes(0))
                    .map(|bytes| bytes[0])
            };
            let (a_pixel, b_pixel) = (pixel(&a), pixel(&b));
            assert_ne!(a_pixel, b_pixel, "the workers sent distinct pixels");
            let shown = tile.images[0].as_bytes(0).expect("B top pixels");
            assert_eq!(Some(shown[0]), b_pixel, "the stage shows B's pixels");
        });
        // The rendered console boundary reports B, not the selected A.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|_, cx| {
            view.update(cx, |view, cx| view.poll(cx));
        });
        let rendered = cx.update(|_, cx| {
            view.read(cx)
                .controller
                .as_ref()
                .expect("controller")
                .ui
                .snapshot()["rendered_workspace"]
                .clone()
        });
        assert_eq!(
            rendered["revision"],
            cx.update(|_, cx| view.read(cx).workspace.revision)
        );
        let rows = rendered["tiles"].as_array().expect("painted tiles");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["session"], b);
        assert_eq!(rows[0]["observed_epoch"], b_epoch);
        assert_ne!(rows[0]["session"], a, "selection did not paint A");
        drop(view);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The mounted shared workspace across both axes, Auto, per-console screen
    /// arrangements, unequal and equal ratios, a shrink to the focus fallback
    /// and recovery on grow. Two real workers stay registered throughout.
    #[test]
    fn tiled_workspace_keeps_layouts_screens_and_two_workers() {
        use gpui::{px, size, TestAppContext};
        use lotus_protocol::envelope::SessionUuid;
        use lotus_session::supervisor::SessionKind;
        use lotus_session::telemetry::Actor;
        use lotus_session::workspace::{
            Axis as SessionAxis, Layout as SessionLayout, Operation, ScreenLayout as SessionScreens,
        };
        use std::time::{Duration, Instant};

        let worker = {
            let beside = std::env::current_exe()
                .expect("test exe")
                .parent()
                .and_then(|deps| deps.parent())
                .map(|debug| debug.join("lotus-mock-native"));
            beside.filter(|path| path.exists()).unwrap_or_else(|| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../target/debug/lotus-mock-native")
            })
        };
        let base =
            std::env::temp_dir().join(format!("lotus-window-tiling-{}", SessionUuid::generate()));
        std::fs::create_dir_all(&base).expect("base");
        let asset = base.join("demo.3dsx");
        std::fs::write(&asset, b"3DSX").expect("asset");
        let mut config = HostConfig::new(worker, base.join("store"));
        config.allow_control = true;
        config.assets.insert("demo".into(), asset);

        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = LotusWindow::new(Some(config), McpMode::Off, window, cx);
            view.preferences = crate::desktop_preferences::install(None, cx);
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

        let wait =
            |cx: &mut gpui::VisualTestContext, what: &str, ready: &dyn Fn(&LotusWindow) -> bool| {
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
            };

        let draw_and_poll = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |view, cx| {
                    view.poll(cx);
                    cx.notify();
                });
                window.draw(cx).clear(cx);
            });
        };

        wait(cx, "two sessions", &|view: &LotusWindow| {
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
        wait(cx, "both playing", &|view: &LotusWindow| {
            view.sessions
                .iter()
                .all(|s| s.telemetry.state == lotus_session::SessionState::Running)
        });
        let pids: Vec<u32> = cx.update(|_, cx| {
            view.read(cx)
                .sessions
                .iter()
                .filter_map(|s| s.telemetry.pid)
                .collect()
        });
        assert_eq!(pids.len(), 2, "two worker processes: {pids:?}");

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
        wait(cx, "single", &|view: &LotusWindow| {
            view.workspace.revision == single.revision
        });

        // Horizontal at an uneven ratio with distinct per-console screens.
        let tiled = host
            .update_workspace(
                &Operation::Tile {
                    first: a.clone(),
                    second: b.clone(),
                    axis: Some(SessionAxis::Horizontal),
                    ratio: Some(0.3),
                    screens: Some([SessionScreens::Stacked, SessionScreens::SideBySide]),
                },
                Some(single.revision),
                Actor::Mcp,
            )
            .expect("horizontal tile");
        wait(cx, "horizontal tile", &|view: &LotusWindow| {
            view.workspace.revision == tiled.revision
        });
        wait(cx, "both consoles painted", &|view: &LotusWindow| {
            view.consoles.borrow().observations().count() == 2
        });
        let (axis, ratio, tiles) = cx.update(|_, cx| {
            let view = view.read(cx);
            let tiled = view.tiled.clone().expect("mounted workspace");
            let controller = tiled.read(cx).controller();
            let split = controller.workspace().splits().next().expect("a split");
            let groups = controller.workspace().groups().count();
            let observations: Vec<_> = view
                .consoles
                .borrow()
                .observations()
                .map(|row| {
                    (
                        row.session.clone(),
                        row.requested_screens,
                        row.painted_screens,
                        row.scale,
                    )
                })
                .collect();
            (split.axis(), split.ratio().get(), (groups, observations))
        });
        assert_eq!(
            axis,
            silvestris::tiling::model::SplitAxis::Columns,
            "horizontal means columns"
        );
        assert!((ratio - 0.3).abs() < 1e-3, "ratio {ratio}");
        let (groups, observations) = tiles;
        assert_eq!(groups, 2);
        let painted = |session: &str| {
            observations
                .iter()
                .find(|row| row.0 == session)
                .map(|row| (row.2, row.3))
                .expect("painted console")
        };
        assert_eq!(
            painted(&a).0,
            SessionScreens::Stacked,
            "first console keeps its own arrangement"
        );
        assert_eq!(
            painted(&b).0,
            SessionScreens::SideBySide,
            "second console keeps its own arrangement"
        );
        wait(cx, "both previews installed", &|view: &LotusWindow| {
            view.tiles
                .get(&a)
                .is_some_and(|tile| tile.preview.is_some())
                && view
                    .tiles
                    .get(&b)
                    .is_some_and(|tile| tile.preview.is_some())
        });
        draw_and_poll(cx);
        // The measured render record comes from the console paint boundary,
        // not the logical split tree.
        let rendered = cx.update(|_, cx| {
            view.read(cx)
                .controller
                .as_ref()
                .expect("controller")
                .ui
                .snapshot()["rendered_workspace"]
                .clone()
        });
        assert_eq!(rendered["revision"], tiled.revision);
        let rows = rendered["tiles"].as_array().expect("painted tiles");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["session"], a);
        assert_eq!(rows[1]["session"], b);
        for row in rows {
            assert!(row["measured"]["width"].as_f64().unwrap_or(0.0) > 0.0);
            assert!(row["measured"]["height"].as_f64().unwrap_or(0.0) > 0.0);
            assert_eq!(row["painted"], serde_json::json!([true, true]));
            assert_eq!(row["committed_layout_revision"], tiled.revision);
            assert!(matches!(
                row["painted_screens"].as_str(),
                Some("stacked" | "side_by_side")
            ));
        }
        wait(cx, "measured report", &|_| {
            host.workspace().resolved.is_some()
        });
        // The measured report matches the public split and per-console screens.
        let status = host.workspace();
        let resolved = status.resolved.expect("a measured split");
        assert_eq!(resolved.revision, tiled.revision);
        assert_eq!(resolved.axis, SessionAxis::Horizontal);
        assert_eq!(
            resolved.screens,
            [SessionScreens::Stacked, SessionScreens::SideBySide]
        );

        // Vertical keeps each session's screens and its worker.
        let vertical = host
            .update_workspace(
                &Operation::SetAxis {
                    axis: SessionAxis::Vertical,
                },
                Some(tiled.revision),
                Actor::Mcp,
            )
            .expect("vertical");
        wait(cx, "vertical", &|view: &LotusWindow| {
            view.workspace.revision == vertical.revision
        });
        draw_and_poll(cx);
        cx.update(|_, cx| {
            let view = view.read(cx);
            let tiled = view.tiled.clone().expect("mounted workspace");
            let axis = tiled
                .read(cx)
                .controller()
                .workspace()
                .splits()
                .next()
                .expect("a split")
                .axis();
            assert_eq!(axis, silvestris::tiling::model::SplitAxis::Rows);
            let observations: Vec<_> = view
                .consoles
                .borrow()
                .observations()
                .map(|row| (row.session.clone(), row.painted_screens))
                .collect();
            assert!(observations.contains(&(a.clone(), SessionScreens::Stacked)));
            assert!(observations.contains(&(b.clone(), SessionScreens::SideBySide)));
        });

        // Swap exchanges placements, keeps screens by session and inverts 0.3.
        let swapped = host
            .update_workspace(&Operation::Swap, Some(vertical.revision), Actor::Mcp)
            .expect("swap");
        wait(cx, "swap", &|view: &LotusWindow| {
            view.workspace.revision == swapped.revision
        });
        draw_and_poll(cx);
        cx.update(|_, cx| {
            let view = view.read(cx);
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
            assert_eq!(groups.len(), 2);
            let split = workspace.splits().next().expect("a split");
            assert!((split.ratio().get() - 0.7).abs() < 1e-3);
        });
        assert_eq!(
            host.workspace().snapshot.layout.screens_of(&a),
            Some(SessionScreens::Stacked)
        );
        assert_eq!(
            host.workspace().snapshot.layout.screens_of(&b),
            Some(SessionScreens::SideBySide)
        );

        // Auto keeps the public axis while the window draws a measured one.
        let auto = host
            .update_workspace(
                &Operation::SetAxis {
                    axis: SessionAxis::Auto,
                },
                Some(swapped.revision),
                Actor::Mcp,
            )
            .expect("auto");
        wait(cx, "auto", &|view: &LotusWindow| {
            view.workspace.revision == auto.revision
        });
        draw_and_poll(cx);
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert!(matches!(
                view.workspace.layout,
                SessionLayout::Split {
                    axis: SessionAxis::Auto,
                    ..
                }
            ));
            assert_ne!(
                view.workspace_bridge.measured_axis(),
                SessionAxis::Auto,
                "Auto is drawn as a concrete orientation"
            );
            assert_eq!(
                host.workspace().snapshot.layout,
                view.workspace.layout,
                "measuring Auto never changes the public arrangement"
            );
        });

        // Shrink below both consoles' minimums: the model keeps the split and
        // shows the focused pane; the hidden console stops painting.
        let (focused_before, inspected_before, controllers_before) = cx.update(|_, cx| {
            view.update(cx, |view, _| {
                // A pointer held on the second console must be released when
                // that pane stops being drawn.
                view.touch_at(&b, Some((10, 10)));
                assert_eq!(view.touch_session.as_deref(), Some(b.as_str()));
                (
                    view.keyboard_target(),
                    view.inspected.clone(),
                    view.controllers.clone(),
                )
            })
        });
        cx.simulate_resize(size(px(300.), px(300.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        wait(cx, "focus fallback", &|view: &LotusWindow| {
            view.controller
                .as_ref()
                .is_some_and(|controller| controller.visible_sessions().0.len() == 1)
        });
        cx.update(|_, cx| {
            let view = view.read(cx);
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
                "{:?}",
                geometry.mode
            );
        });
        assert!(matches!(
            host.workspace().snapshot.layout,
            SessionLayout::Split { .. }
        ));
        assert_eq!(
            cx.update(|_, cx| view.read(cx).keyboard_target()),
            focused_before,
            "a hidden pane is still placed and keeps focus"
        );
        // The pointer held on the hidden console is lifted.
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert!(
                view.touch_session.is_none(),
                "held touch released: touch={:?} vis={:?} hidden={:?}",
                view.touch_session,
                view.console_visibility,
                view.workspace.layout
            );
            assert!(view.touching.is_none());
        });
        draw_and_poll(cx);
        let sequence = |view: &LotusWindow, session: &str| {
            view.tiles
                .get(session)
                .and_then(|tile| tile.preview)
                .map(|preview| preview.sequence)
                .unwrap_or(0)
        };
        let hidden_sequences = cx.update(|_, cx| {
            let view = view.read(cx);
            (sequence(view, &a), sequence(view, &b))
        });
        // While hidden, the second console stops receiving captures; the
        // visible one keeps advancing. A late reply from before the hide is
        // discarded by its visible generation.
        for _ in 0..4 {
            std::thread::sleep(Duration::from_millis(100));
            draw_and_poll(cx);
        }
        let (visible_after, hidden_after) = cx.update(|_, cx| {
            let view = view.read(cx);
            (sequence(view, &a), sequence(view, &b))
        });
        assert!(
            visible_after > hidden_sequences.0,
            "the visible preview keeps advancing"
        );
        assert_eq!(
            hidden_after, hidden_sequences.1,
            "the hidden console receives no new preview"
        );

        // Grow: both consoles paint again at the committed revision.
        cx.simulate_resize(size(px(1280.), px(880.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        wait(cx, "both consoles recovered", &|view: &LotusWindow| {
            let revision = view.workspace.revision;
            view.consoles
                .borrow()
                .observations()
                .filter(|row| row.layout_revision == revision)
                .count()
                == 2
        });
        wait(cx, "visible previews restored", &|view: &LotusWindow| {
            sequence(view, &a) > visible_after && sequence(view, &b) > hidden_after
        });
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(view.keyboard_target(), focused_before);
            assert_eq!(view.inspected, inspected_before);
            assert_eq!(view.controllers, controllers_before);
            assert_eq!(
                view.controller
                    .as_ref()
                    .expect("controller")
                    .visible_sessions()
                    .0
                    .len(),
                2
            );
        });

        // A capture stalled across a visible-set change must be dropped rather
        // than published. Stop the other session while the first holds a late
        // reply; the survivor resumes, and a replacement worker can rejoin.
        let (a_pid, b_pid) = cx.update(|_, cx| {
            let view = view.read(cx);
            let pid = |session: &str| {
                view.sessions
                    .iter()
                    .find(|row| row.info.id == session)
                    .and_then(|row| row.telemetry.pid)
                    .expect("worker pid")
            };
            (pid(&a), pid(&b))
        });
        assert_ne!(a_pid, b_pid);
        std::fs::write(
            base.join("store")
                .join("scratch")
                .join(&a)
                .join("mock-stall-ms"),
            "2500 capture",
        )
        .expect("stall");
        wait(cx, "stalled capture in flight", &|_| {
            host.frontend_metrics()["pending"]
                .as_array()
                .is_some_and(|rows| {
                    rows.iter().any(|row| {
                        row["kind"] == "preview"
                            && row["session"] == a.as_str()
                            && row["age_ms"].as_f64().unwrap_or(0.0) > 500.0
                    })
                })
        });
        let stalled_sequence = cx.update(|_, cx| sequence(view.read(cx), &a));
        let stale_before = host.frontend_metrics()["stale_dropped"]
            .as_u64()
            .unwrap_or(0);
        cx.update(|_, cx| {
            view.update(cx, |view, _| view.send(Command::Stop(b.clone())));
        });
        wait(
            cx,
            "stopped session leaves the split",
            &|view: &LotusWindow| {
                let visible = view.workspace.layout.visible();
                view.sessions.len() == 1 && visible.len() == 1 && visible[0] == a
            },
        );
        cx.update(|window, cx| window.draw(cx).clear(cx));
        wait(cx, "late stalled frame discarded", &|_| {
            host.frontend_metrics()["stale_dropped"]
                .as_u64()
                .unwrap_or(0)
                > stale_before
        });
        wait(cx, "surviving preview resumes", &|view: &LotusWindow| {
            sequence(view, &a) > stalled_sequence
        });

        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.send(Command::Create {
                    kind: SessionKind::Secondary { parent: None },
                    asset: Some("demo".into()),
                });
            });
        });
        wait(cx, "replacement session", &|view: &LotusWindow| {
            view.sessions.len() == 2 && view.pending == 0
        });
        let c = cx.update(|_, cx| {
            view.read(cx)
                .sessions
                .iter()
                .map(|row| row.info.id.clone())
                .find(|id| id != &a && id != &b)
                .expect("replacement id")
        });
        let c_pid = cx.update(|_, cx| {
            view.read(cx)
                .sessions
                .iter()
                .find(|row| row.info.id == c)
                .and_then(|row| row.telemetry.pid)
                .expect("replacement pid")
        });
        assert_ne!(c_pid, a_pid);
        assert_ne!(c_pid, b_pid);
        cx.update(|_, cx| {
            view.update(cx, |view, _| view.send(Command::Play(c.clone())));
        });
        let revision = host.workspace().snapshot.revision;
        let retiled = host
            .update_workspace(
                &Operation::Tile {
                    first: a.clone(),
                    second: c.clone(),
                    axis: Some(SessionAxis::Horizontal),
                    ratio: Some(0.5),
                    screens: None,
                },
                Some(revision),
                Actor::Mcp,
            )
            .expect("retile replacement");
        wait(cx, "replacement split", &|view: &LotusWindow| {
            view.workspace.revision == retiled.revision
        });
        wait(
            cx,
            "replacement paints and previews",
            &|view: &LotusWindow| {
                sequence(view, &a) > 0
                    && sequence(view, &c) > 0
                    && view
                        .consoles
                        .borrow()
                        .observations()
                        .filter(|row| row.layout_revision == retiled.revision)
                        .count()
                        == 2
            },
        );

        // Untiling keeps both workers registered and advancing.
        let frames_before: BTreeMap<String, u64> = cx.update(|_, cx| {
            view.read(cx)
                .sessions
                .iter()
                .map(|s| (s.info.id.clone(), s.telemetry.frames))
                .collect()
        });
        let untiled = host
            .update_workspace(
                &Operation::Untile {
                    keep: Some(a.clone()),
                },
                Some(host.workspace().snapshot.revision),
                Actor::Mcp,
            )
            .expect("untile");
        wait(cx, "untile", &|view: &LotusWindow| {
            view.workspace.revision == untiled.revision
        });
        wait(cx, "both workers still run", &|view: &LotusWindow| {
            view.sessions.len() == 2
                && view.sessions.iter().all(|s| {
                    s.telemetry.state == lotus_session::SessionState::Running
                        && s.telemetry.frames > *frames_before.get(&s.info.id).unwrap_or(&0)
                })
        });
        assert_eq!(
            cx.update(|_, cx| view.read(cx).workspace.layout.visible().len()),
            1
        );

        drop(view);
        let _ = std::fs::remove_dir_all(&base);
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
            let mut view = LotusWindow::test_preview(window, cx);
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
}
