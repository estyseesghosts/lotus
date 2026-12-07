//! One console shown by the tiled workspace.
//!
//! A `ConsoleView` owns the presentation resources of a single session: its
//! preview images, screen arrangement, guest zoom, touch rectangle and the
//! labels derived from its telemetry. The workspace asks the provider for one
//! entity per placed session and never creates a console for an unplaced row.
//! The entity only draws, reports gestures and records what it painted; layout
//! and the public workspace stay with `LotusWindow` and the bridge.
//!
//! The provider must not borrow `LotusWindow`: `content` and `empty` run while
//! the window is already being updated for rendering. All state they need is
//! staged in [`ConsoleViews`] before the frame.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};

use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, AnyElement, App, AppContext, Context, Div, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, KeyUpEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    ParentElement, Pixels, Render, SharedString, Size, Stateful, StatefulInteractiveElement,
    Styled, Window,
};
use silvestris::tiling::model::{Extent, ViewInstanceId};
use silvestris::tiling::{TileDrag, ViewContent, ViewPresentation, ViewProvider};

use crate::ui_metrics::{PreviewIdentity, RenderedBounds};

use super::{
    icon_button, theme, workspace, Axis, ClickEvent, Icon, LotusWindow, Metrics, ScreenLayout,
    Tone, TouchTransform,
};

/// A stable console-to-session mapping for drag candidates and provider lookups.
#[derive(Default)]
pub(crate) struct ConsoleViews {
    views: BTreeMap<ViewInstanceId, gpui::Entity<ConsoleView>>,
    /// Presentation input for a view the provider has not created yet.
    staged: BTreeMap<ViewInstanceId, ConsoleData>,
    /// The last paint of each view, read by the window's poll.
    observations: BTreeMap<ViewInstanceId, PaintObservation>,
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

    fn record(&mut self, view: ViewInstanceId, observation: PaintObservation) {
        self.observations.insert(view, observation);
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
    pub(crate) focused: bool,
    /// This console is the first viewport of a split.
    pub(crate) first_viewport: bool,
    pub(crate) in_split: bool,
    /// The split's committed axis; `Auto` means the presented axis is measured.
    pub(crate) split_axis: Axis,
    pub(crate) inspecting: bool,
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

/// Which outer edge of the pane carries this console's telemetry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GaugeSide {
    None,
    LeadingColumn,
    TrailingColumn,
    LeadingRow,
    TrailingRow,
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

/// Forward guest keys from a console tile to its owner session (D4):
/// modified chords and reserved keys never reach the guest.
fn guest_listeners(
    tile: Stateful<Div>,
    session: String,
    parent: gpui::WeakEntity<LotusWindow>,
    cx: &mut Context<'_, ConsoleView>,
) -> Stateful<Div> {
    let down_parent = parent.clone();
    let down_session = session.clone();
    tile.on_key_down(cx.listener(move |view, event: &KeyDownEvent, window, cx| {
        if !view.focus.is_focused(window) {
            return;
        }
        let modifiers = &event.keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform || modifiers.function {
            return;
        }
        let key = event.keystroke.key.clone();
        let held = event.is_held;
        match down_parent.update(cx, |view, _| {
            view.guest_key(
                &down_session,
                &key,
                super::input::GuestKeyEdge::Press { held },
            )
        }) {
            Ok(()) | Err(_) => {}
        }
    }))
    .on_key_up(cx.listener(move |view, event: &KeyUpEvent, window, cx| {
        if !view.focus.is_focused(window) {
            return;
        }
        let key = event.keystroke.key.clone();
        match parent.update(cx, |view, _| {
            view.guest_key(&session, &key, super::input::GuestKeyEdge::Release)
        }) {
            Ok(()) | Err(_) => {}
        }
    }))
}

/// Release held guest keys when the console owning `focus` loses it (D3).
fn release_on_blur(
    focus: &FocusHandle,
    parent: gpui::WeakEntity<LotusWindow>,
    window: &mut Window,
    cx: &mut Context<'_, ConsoleView>,
) {
    cx.on_blur(focus, window, move |_view, _, cx| {
        match parent.update(cx, |view, _| view.release_input()) {
            Ok(()) | Err(_) => {}
        }
    })
    .detach();
}

/// One presented session. Dropping it releases only references to the images
/// and labels; the worker and the public session are owned elsewhere.
pub(crate) struct ConsoleView {
    session: String,
    view: ViewInstanceId,
    data: ConsoleData,
    /// The last `Auto` choice and its Fit score, per console.
    held_screens: Option<(workspace::ScreenLayout, f32)>,
    focus: FocusHandle,
    touch: Arc<Mutex<Option<TouchTransform>>>,
    parent: gpui::WeakEntity<LotusWindow>,
    views: Weak<RefCell<ConsoleViews>>,
}

impl Focusable for ConsoleView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ConsoleView {
    pub(crate) fn new(
        view: ViewInstanceId,
        data: ConsoleData,
        parent: gpui::WeakEntity<LotusWindow>,
        views: Weak<RefCell<ConsoleViews>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        // Losing console focus releases its held guest keys (D3 step 2).
        release_on_blur(&focus, parent.clone(), window, cx);
        Self {
            session: data.session.clone(),
            view,
            data,
            held_screens: None,
            focus,
            touch: Arc::new(Mutex::new(None)),
            parent,
            views,
        }
    }

    /// Replace the presentation state. The caller drops replaced image handles
    /// on the window that owns the atlas.
    pub(crate) fn present(
        &mut self,
        data: ConsoleData,
        cx: &mut Context<Self>,
    ) -> Vec<Arc<gpui::RenderImage>> {
        let old = std::mem::replace(&mut self.data, data);
        if old.session != self.data.session {
            self.session.clone_from(&self.data.session);
        }
        let images_changed = old.images.len() != self.data.images.len()
            || old
                .images
                .iter()
                .zip(&self.data.images)
                .any(|(old, new)| !Arc::ptr_eq(old, new));
        if old.title != self.data.title
            || old.screens != self.data.screens
            || old.zoom != self.data.zoom
            || old.state != self.data.state
            || old.focused != self.data.focused
            || old.inspecting != self.data.inspecting
            || old.first_viewport != self.data.first_viewport
            || old.in_split != self.data.in_split
            || old.split_axis != self.data.split_axis
            || images_changed
        {
            cx.notify();
        }
        old.images
    }

    fn tile(
        &mut self,
        size: Size<Pixels>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (width, height) = (f32::from(size.width), f32::from(size.height));
        if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
            return div().into_any_element();
        }
        let theme = theme::palette(cx);
        let metrics = Metrics::resolve(cx);
        let side = self.gauge_side();
        // Telemetry takes its outer edge from the console, exactly as the split
        // policy predicted before the framework solved the pane.
        let (tile_width, tile_height) = match side {
            GaugeSide::LeadingColumn | GaugeSide::TrailingColumn => (
                (width - metrics.gauge_column - metrics.gauge_gap).max(0.0),
                height,
            ),
            GaugeSide::LeadingRow | GaugeSide::TrailingRow => (
                width,
                (height - metrics.gauge_row - metrics.gauge_gap).max(0.0),
            ),
            GaugeSide::None => (width, height),
        };
        let (screens, gpui_screens, scale) = self.layout(tile_width, tile_height, metrics);
        let header = self.header(gpui_screens, metrics, cx);
        let body = match &self.data.empty {
            ConsoleEmpty::None if scale > 0.0 => self.screens(gpui_screens, scale, metrics, cx),
            ConsoleEmpty::None => {
                // A zero content extent is not drawable and has no touch
                // rectangle.
                div().flex_1().into_any_element()
            }
            ConsoleEmpty::NoContent => silvestris::controls::Notice::new(
                "Nothing loaded",
                "Choose approved content for this session from the session list.".to_string(),
            )
            .into_any_element(),
            ConsoleEmpty::Crashed { message, known } => silvestris::controls::Notice::new(
                "Worker crashed",
                format!(
                    "{} {message}",
                    if *known {
                        "Known renderer error."
                    } else {
                        "Cause unknown."
                    }
                ),
            )
            .into_any_element(),
        };
        let views = self.views.clone();
        let view = self.view;
        let session = self.session.clone();
        let epoch = self.data.epoch;
        let preview = self.data.preview;
        let layout_revision = self.data.layout_revision;
        let requested = self.data.screens;
        let painted = screens;
        let images = [
            !self.data.images.is_empty(),
            self.data.images.get(1).is_some(),
        ];
        let tile = div()
            .id(SharedString::from(format!("tile-{}", self.view.0)))
            .debug_selector({
                let view = self.view.0;
                move || format!("tile-{view}")
            })
            .track_focus(&self.focus)
            .key_context(crate::keymap::CONSOLE)
            .flex()
            .flex_1()
            .flex_col()
            .min_w_0()
            .min_h_0()
            .h_full()
            .rounded(px(6.0))
            .border_1()
            .border_color(if self.data.focused {
                theme.info
            } else {
                theme.border
            })
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _: &MouseDownEvent, window, cx| {
                    window.focus(&view.focus, cx);
                }),
            )
            .child(
                // The paint callback records bounds/draws; it never notifies, so painting cannot feed the next frame.
                gpui::canvas(
                    move |bounds, _, _| {
                        let Some(views) = views.upgrade() else {
                            return;
                        };
                        let paints = views
                            .borrow()
                            .observations
                            .get(&view)
                            .map_or(0, |previous| previous.paints)
                            + 1;
                        views.borrow_mut().record(
                            view,
                            PaintObservation {
                                session: session.clone(),
                                epoch,
                                preview,
                                layout_revision,
                                requested_screens: requested,
                                painted_screens: painted,
                                scale,
                                bounds: RenderedBounds {
                                    left: f32::from(bounds.origin.x),
                                    top: f32::from(bounds.origin.y),
                                    width: f32::from(bounds.size.width),
                                    height: f32::from(bounds.size.height),
                                },
                                painted: images,
                                paints,
                            },
                        );
                    },
                    |_, _, _, _| (),
                )
                .absolute()
                .inset_0(),
            )
            .child(header)
            .child(body);
        let tile = guest_listeners(tile, self.session.clone(), self.parent.clone(), cx);
        let gauges = self.gauges(side, metrics, height, cx);
        match side {
            GaugeSide::LeadingColumn => div()
                .flex()
                .flex_row()
                .size_full()
                .min_w_0()
                .child(gauges)
                .child(tile)
                .into_any_element(),
            GaugeSide::TrailingColumn => div()
                .flex()
                .flex_row()
                .size_full()
                .min_w_0()
                .child(tile)
                .child(gauges)
                .into_any_element(),
            GaugeSide::LeadingRow => div()
                .flex()
                .flex_col()
                .size_full()
                .min_h_0()
                .child(gauges)
                .child(tile)
                .into_any_element(),
            GaugeSide::TrailingRow => div()
                .flex()
                .flex_col()
                .size_full()
                .min_h_0()
                .child(tile)
                .child(gauges)
                .into_any_element(),
            GaugeSide::None => tile.into_any_element(),
        }
    }

    /// Where this console's telemetry sits: the outer edge of a split pane, a
    /// row above a single console, or nowhere when the console has no gauges.
    fn gauge_side(&self) -> GaugeSide {
        if self.data.gauges.is_empty() {
            return GaugeSide::None;
        }
        if !self.data.in_split {
            // The shell's own expandable telemetry panel covers a single view.
            return GaugeSide::None;
        }
        let axis = match self.data.split_axis {
            Axis::Auto => self.data.measured_axis,
            axis => axis,
        };
        match (axis, self.data.first_viewport) {
            (Axis::Horizontal, true) => GaugeSide::LeadingColumn,
            (Axis::Horizontal, false) => GaugeSide::TrailingColumn,
            (Axis::Vertical, true) => GaugeSide::LeadingRow,
            (Axis::Vertical, false) => GaugeSide::TrailingRow,
            (Axis::Auto, _) => GaugeSide::None,
        }
    }

    fn gauges(&self, side: GaugeSide, metrics: Metrics, height: f32, cx: &App) -> AnyElement {
        if side == GaugeSide::None {
            return div().into_any_element();
        }
        let column = matches!(side, GaugeSide::LeadingColumn | GaugeSide::TrailingColumn);
        let items: Vec<_> = self.data.gauges.iter().cloned().enumerate().collect();
        let strip = div()
            .flex()
            .items_center()
            .when(column, |row| {
                row.flex_col()
                    .w(px(metrics.gauge_column))
                    .h(px(height.max(0.0)))
            })
            .when(!column, |row| row.w_full().h(px(metrics.gauge_row)))
            .children(items.into_iter().map(|(index, gauge)| {
                super::shared_shell::status_value(index, gauge, cx)
                    .when(column, |item| item.w_full().flex_none())
                    .when(!column, |item| item.flex_1())
            }));
        div()
            .id("tile-gauges")
            .flex_none()
            .overflow_hidden()
            .when(column, |element| element.w(px(metrics.gauge_column)))
            .when(!column, |element| element.w_full().h(px(metrics.gauge_row)))
            .child(strip)
            .into_any_element()
    }

    /// The arrangement and scale this console actually draws. Explicit axes
    /// are never second-guessed; only `Auto` compares candidates, and it keeps
    /// its previous choice inside the hysteresis band.
    fn layout(
        &mut self,
        width: f32,
        height: f32,
        metrics: Metrics,
    ) -> (workspace::ScreenLayout, ScreenLayout, f32) {
        let (chosen, fit) = super::console_policy::screen_choice(
            self.data.screens,
            width,
            height,
            metrics,
            self.held_screens,
        );
        self.held_screens = Some((chosen, fit));
        let scale = match self.data.zoom {
            ConsoleZoom::Native => 1.0,
            ConsoleZoom::Double => 2.0,
            ConsoleZoom::Fit => fit,
        };
        (chosen, gpui_screens(chosen), scale)
    }

    fn header(
        &self,
        screens: ScreenLayout,
        metrics: Metrics,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme::palette(cx);
        let focused = self.data.focused;
        let title = self.data.title.clone();
        let session = self.session.clone();
        let view = self.view;
        let drag = self.data.drag.clone();
        let mut header = div()
            .id(SharedString::from(format!("tile-header-{}", view.0)))
            .debug_selector({
                let view = view.0;
                move || format!("tile-header-{view}")
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _: &MouseDownEvent, window, cx| {
                    if let Some(parent) = view.parent.upgrade() {
                        parent.update(cx, |parent, cx| {
                            parent.begin_console_gesture(
                                crate::workspace_bridge::GestureKind::Header,
                                cx,
                            );
                        });
                    }
                    window.focus(&view.focus, cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    if let Some(parent) = view.parent.upgrade() {
                        parent.update(cx, |parent, cx| {
                            parent.finish_console_gesture(
                                crate::workspace_bridge::GestureKind::Header,
                                cx,
                            );
                        });
                    }
                }),
            )
            .when_some(drag, |header, drag| {
                header.on_drag(drag, |drag: &TileDrag, _, _, cx| {
                    cx.new(|_| silvestris::tiling::TileGhost::new(drag.title.clone()))
                })
            })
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
                    .child(title),
            )
            .when(focused, |header| {
                header.child(div().flex_none().text_color(theme.info).child("Keyboard"))
            })
            .child(
                icon_button(
                    SharedString::from(format!("tile-screens-{}", view.0)),
                    screens.other().icon(),
                    "Switch this tile's screen arrangement",
                )
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    let next = match view.data.screens {
                        workspace::ScreenLayout::SideBySide => workspace::ScreenLayout::Stacked,
                        _ => workspace::ScreenLayout::SideBySide,
                    };
                    if let Some(parent) = view.parent.upgrade() {
                        parent.update(cx, |parent, cx| {
                            parent.set_console_screens(&view.session, next, cx);
                        });
                    }
                })),
            );
        if self.data.first_viewport && self.data.in_split {
            let (next, label, description) = match self.data.split_axis {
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
            header = header.child(
                super::small_button("tile-axis", label, Tone::Plain, true)
                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        if let Some(parent) = view.parent.upgrade() {
                            parent.update(cx, |parent, cx| {
                                parent.set_console_axis(next, cx);
                            });
                        }
                    }))
                    .tooltip(description),
            );
        }
        let inspecting = self.data.inspecting;
        let description = format!(
            "{} {session} (Ctrl+I on the focused tile)",
            if inspecting {
                "Close inspector for"
            } else {
                "Inspect"
            },
        );
        header = header.child(
            icon_button(
                SharedString::from(format!("inspect-{}", view.0)),
                Icon::Cpu,
                description,
            )
            .selected(inspecting)
            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                if let Some(parent) = view.parent.upgrade() {
                    parent.update(cx, |parent, cx| {
                        parent.toggle_tile_inspector(view.session.clone(), cx);
                    });
                }
            })),
        );
        header = header.child(
            icon_button(
                SharedString::from(format!("untile-{}", view.0)),
                Icon::Close,
                "Return to the sidebar; the session keeps running",
            )
            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                if let Some(parent) = view.parent.upgrade() {
                    parent.update(cx, |parent, cx| parent.untile_console(&view.session, cx));
                }
            })),
        );
        header.into_any_element()
    }

    fn screens(
        &self,
        layout: ScreenLayout,
        scale: f32,
        metrics: Metrics,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme::palette(cx);
        let mut top = super::screen_frame(theme, 400.0 * scale, 240.0 * scale).id("top-screen");
        if let Some(image) = self.data.images.first() {
            top = top.child(gpui::img(image.clone()).size_full());
        }
        let touch = self.touch.clone();
        let mut bottom = super::screen_frame(theme, 320.0 * scale, 240.0 * scale)
            .id("touch-screen")
            .cursor_crosshair()
            .child(
                gpui::canvas(
                    move |bounds, _, _| {
                        if let Ok(mut target) = touch.lock() {
                            *target = Some(TouchTransform {
                                left: bounds.origin.x.into(),
                                top: bounds.origin.y.into(),
                                width: bounds.size.width.into(),
                                height: bounds.size.height.into(),
                            });
                        }
                    },
                    |_, _, _, _| (),
                )
                .absolute()
                .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                    let point = view.guest_point(event.position);
                    if let Some(parent) = view.parent.upgrade() {
                        parent.update(cx, |parent, cx| {
                            parent.touch_console(&view.session, point, cx);
                        });
                    }
                }),
            )
            .on_mouse_move(cx.listener(move |view, event: &MouseMoveEvent, _, cx| {
                if !event.dragging() {
                    return;
                }
                let point = view.guest_point(event.position);
                if let Some(parent) = view.parent.upgrade() {
                    parent.update(cx, |parent, cx| {
                        parent.drag_console_touch(&view.session, point, cx);
                    });
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    if let Some(parent) = view.parent.upgrade() {
                        parent.update(cx, |parent, cx| parent.release_console_touch(cx));
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    if let Some(parent) = view.parent.upgrade() {
                        parent.update(cx, |parent, cx| parent.release_console_touch(cx));
                    }
                }),
            );
        if let Some(image) = self.data.images.get(1) {
            bottom = bottom.child(gpui::img(image.clone()).size_full());
        }
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .gap(px(metrics.screen_gap))
            .when(layout == ScreenLayout::Stacked, |screens| {
                screens.flex_col()
            })
            .child(top)
            .child(bottom)
            .into_any_element()
    }

    /// Invert the bottom screen's painted rectangle. A click outside it, or on
    /// a console with no drawn body, is not a touch.
    fn guest_point(&self, position: gpui::Point<Pixels>) -> Option<(u16, u16)> {
        let (x, y) = (f32::from(position.x), f32::from(position.y));
        self.touch
            .lock()
            .ok()
            .and_then(|rect| rect.as_ref().and_then(|rect| rect.map_logical(x, y)))
    }
}

fn gpui_screens(screens: workspace::ScreenLayout) -> ScreenLayout {
    match screens {
        workspace::ScreenLayout::SideBySide => ScreenLayout::SideBySide,
        _ => ScreenLayout::Stacked,
    }
}

impl Render for ConsoleView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        // The provider measures the console from the framework's final pane
        // bounds, so Fit follows what was drawn, not a parallel tree.
        gpui::container_query(move |size, window, cx| {
            this.update(cx, |view, cx| view.tile(size, window, cx))
        })
        .size_full()
    }
}

/// Creates console entities on demand for the workspace. Only placed sessions
/// reach it; a row that is merely dragged does not start a worker or a view.
pub(crate) struct ConsoleProvider {
    parent: gpui::WeakEntity<LotusWindow>,
    views: Rc<RefCell<ConsoleViews>>,
}

impl ConsoleProvider {
    pub(crate) fn new(
        parent: gpui::WeakEntity<LotusWindow>,
        views: Rc<RefCell<ConsoleViews>>,
    ) -> Self {
        Self { parent, views }
    }
}

impl ViewProvider for ConsoleProvider {
    fn content(&mut self, id: ViewInstanceId, window: &mut Window, cx: &mut App) -> ViewContent {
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
                window,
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
