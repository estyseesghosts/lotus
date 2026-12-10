//! One mounted console tile: its header, screens, gauges and guest
//! listeners. Presentation input arrives prebuilt in `ConsoleData`;
//! the provider may not borrow the pane while this renders.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use gpui::{
    div, px, AnyElement, App, AppContext, ClickEvent, Context, Div, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, KeyUpEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement, Pixels, Render, SharedString, Size, Stateful,
    StatefulInteractiveElement, Styled, Window,
};
use silvestris::tiling::model::ViewInstanceId;
use silvestris::tiling::TileDrag;

use super::console::{
    ConsoleData, ConsoleEmpty, ConsoleFlags, ConsoleViews, ConsoleZoom, PaintObservation,
};
use crate::desktop_controller::Command;
use crate::icons::Icon;
use crate::lotus_window::{icon_button, Metrics, ScreenLayout, Tone};
use crate::screen_geometry::TouchTransform;
use crate::theme;
use crate::ui_metrics::RenderedBounds;
use gpui::prelude::FluentBuilder;
use lotus_session::workspace::{self, Axis};

/// The console arrangement the layout chose and the scale it draws at.
struct ScreenPlan {
    screens: workspace::ScreenLayout,
    gpui_screens: ScreenLayout,
    scale: f32,
}

fn focus_and_release(
    view: &mut ConsoleView,
    window: &mut Window,
    cx: &mut Context<'_, ConsoleView>,
) {
    window.focus(&view.focus, cx);
    let session = view.session.clone();
    // An already focused tile has no focus change left to acknowledge, so
    // select it here; a new focus is selected when the workspace commits it.
    let already_focused = view.data.flags.contains(ConsoleFlags::FOCUSED);
    if let Some(parent) = view.parent.upgrade() {
        parent.update(cx, |view, cx| {
            super::guest_input::release_other_guest_keys(view, &session);
            if already_focused {
                view.send(Command::Select(session.clone()), cx);
            }
        });
    }
}

/// Forward guest keys from a console tile to its owner session (D4):
/// modified chords and reserved keys never reach the guest.
fn guest_listeners(
    tile: Stateful<Div>,
    session: String,
    parent: gpui::WeakEntity<super::workspace_pane::WorkspacePane>,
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
            super::guest_input::guest_key(
                view,
                &down_session,
                &key,
                super::guest_input::GuestKeyEdge::Press { held },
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
            super::guest_input::guest_key(
                view,
                &session,
                &key,
                super::guest_input::GuestKeyEdge::Release,
            )
        }) {
            Ok(()) | Err(_) => {}
        }
    }))
}

/// One presented session. Dropping it releases only references to the images
/// and labels; the worker and the public session are owned elsewhere.
pub(crate) struct ConsoleView {
    session: String,
    view: ViewInstanceId,
    pub(super) data: ConsoleData,
    /// The last `Auto` choice and its Fit score, per console.
    held_screens: Option<(workspace::ScreenLayout, f32)>,
    pub(super) focus: FocusHandle,
    touch: Rc<Cell<Option<TouchTransform>>>,
    parent: gpui::WeakEntity<super::workspace_pane::WorkspacePane>,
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
        parent: gpui::WeakEntity<super::workspace_pane::WorkspacePane>,
        views: Weak<RefCell<ConsoleViews>>,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        Self {
            session: data.session.clone(),
            view,
            data,
            held_screens: None,
            focus,
            touch: Rc::new(Cell::new(None)),
            parent,
            views,
        }
    }

    /// Replace the presentation state. The caller drops replaced image handles
    /// on the window that owns the atlas.
    pub(crate) fn present(
        &mut self,
        data: ConsoleData,
        cx: &mut Context<'_, Self>,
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
            || old.flags != self.data.flags
            || old.split_axis != self.data.split_axis
            || images_changed
        {
            cx.notify();
        }
        old.images
    }

    /// The tile body for the current empty/content state.
    fn body(
        &self,
        gpui_screens: ScreenLayout,
        scale: f32,
        metrics: Metrics,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        match &self.data.empty {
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
        }
    }

    /// The paint-boundary observer: records bounds/draws without
    /// notifying, so painting cannot feed the next frame.
    fn paint_observer(&self, scale: f32, painted: workspace::ScreenLayout) -> AnyElement {
        let views = self.views.clone();
        let view = self.view;
        let session = self.session.clone();
        let epoch = self.data.epoch;
        let preview = self.data.preview;
        let layout_revision = self.data.layout_revision;
        let requested = self.data.screens;
        let images = [
            !self.data.images.is_empty(),
            self.data.images.get(1).is_some(),
        ];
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
        .inset_0()
        .into_any_element()
    }

    /// Place the gauges strip on its outer edge around the tile.
    fn arranged(&self, side: GaugeSide, tile: Stateful<Div>, gauges: AnyElement) -> AnyElement {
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

    fn tile(
        &mut self,
        size: Size<Pixels>,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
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
        let ScreenPlan {
            screens,
            gpui_screens,
            scale,
        } = self.layout(tile_width, tile_height, metrics);
        let header = self.header(gpui_screens, metrics, cx);
        let body = self.body(gpui_screens, scale, metrics, cx);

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
            .border_color(if self.data.flags.contains(ConsoleFlags::FOCUSED) {
                theme.info
            } else {
                theme.border
            })
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _: &MouseDownEvent, window, cx| {
                    focus_and_release(view, window, cx);
                }),
            )
            .child(self.paint_observer(scale, screens))
            .child(header)
            .child(body);
        let tile = guest_listeners(tile, self.session.clone(), self.parent.clone(), cx);
        let gauges = self.gauges(side, metrics, height, cx);
        self.arranged(side, tile, gauges)
    }

    /// Where this console's telemetry sits: the outer edge of a split pane, a
    /// row above a single console, or nowhere when the console has no gauges.
    fn gauge_side(&self) -> GaugeSide {
        if self.data.gauges.is_empty() {
            return GaugeSide::None;
        }
        if !self.data.flags.contains(ConsoleFlags::IN_SPLIT) {
            // The shell's own expandable telemetry panel covers a single view.
            return GaugeSide::None;
        }
        let axis = match self.data.split_axis {
            Axis::Auto => self.data.measured_axis,
            axis => axis,
        };
        match (axis, self.data.flags.contains(ConsoleFlags::FIRST_VIEWPORT)) {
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
                crate::lotus_window::status_value(index, gauge, cx)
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

    /// The arrangement and scale this console actually draws.
    /// Explicit axes
    /// are never second-guessed; only `Auto` compares candidates, and it keeps
    /// its previous choice inside the hysteresis band.
    fn layout(&mut self, width: f32, height: f32, metrics: Metrics) -> ScreenPlan {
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
        ScreenPlan {
            screens: chosen,
            gpui_screens: gpui_screens(chosen),
            scale,
        }
    }

    /// The header button switching this tile's screen arrangement.
    fn screens_button(&self, screens: ScreenLayout, cx: &mut Context<'_, Self>) -> AnyElement {
        icon_button(
            SharedString::from(format!("tile-screens-{}", self.view.0)),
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
                    super::gestures::set_console_screens(parent, &view.session, next, cx);
                });
            }
        }))
        .into_any_element()
    }

    /// The split-axis cycle button, shown only on the first split tile.
    fn axis_button(&self, cx: &mut Context<'_, Self>) -> Option<AnyElement> {
        if !(self.data.flags.contains(ConsoleFlags::FIRST_VIEWPORT)
            && self.data.flags.contains(ConsoleFlags::IN_SPLIT))
        {
            return None;
        }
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
        Some(
            crate::lotus_window::small_button_helper("tile-axis", label, Tone::Plain, true)
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    if let Some(parent) = view.parent.upgrade() {
                        parent.update(cx, |parent, cx| {
                            super::gestures::set_console_axis(parent, next, cx);
                        });
                    }
                }))
                .tooltip(description)
                .into_any_element(),
        )
    }

    /// The header button toggling this tile's floating inspector.
    fn inspect_button(&self, cx: &mut Context<'_, Self>) -> AnyElement {
        let inspecting = self.data.flags.contains(ConsoleFlags::INSPECTING);
        let description = format!(
            "{} {} (Ctrl+I on the focused tile)",
            if inspecting {
                "Close inspector for"
            } else {
                "Inspect"
            },
            self.session
        );
        icon_button(
            SharedString::from(format!("inspect-{}", self.view.0)),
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
        }))
        .into_any_element()
    }

    /// The header button returning this tile to the sidebar.
    fn untile_button(&self, cx: &mut Context<'_, Self>) -> AnyElement {
        icon_button(
            SharedString::from(format!("untile-{}", self.view.0)),
            Icon::Close,
            "Return to the sidebar; the session keeps running",
        )
        .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            if let Some(parent) = view.parent.upgrade() {
                parent.update(cx, |parent, cx| {
                    super::gestures::untile_console(parent, &view.session, cx)
                });
            }
        }))
        .into_any_element()
    }

    fn header(
        &self,
        screens: ScreenLayout,
        metrics: Metrics,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = theme::palette(cx);
        let focused = self.data.flags.contains(ConsoleFlags::FOCUSED);
        let title = self.data.title.clone();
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
                            super::gestures::begin_console_gesture(
                                parent,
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
                            super::gestures::finish_console_gesture(
                                parent,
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
            .child(self.screens_button(screens, cx));
        if let Some(button) = self.axis_button(cx) {
            header = header.child(button);
        }
        header = header
            .child(self.inspect_button(cx))
            .child(self.untile_button(cx));
        header.into_any_element()
    }

    /// The bottom (touch) screen with its touch/guest listeners.
    fn bottom_screen(&self, scale: f32, cx: &mut Context<'_, Self>) -> Stateful<Div> {
        let theme = theme::palette(cx);
        let touch = self.touch.clone();
        let mut bottom = crate::lotus_window::screen_frame(theme, 320.0 * scale, 240.0 * scale)
            .id("touch-screen")
            .cursor_crosshair()
            .child(
                gpui::canvas(
                    move |bounds, _, _| {
                        touch.set(Some(TouchTransform {
                            left: bounds.origin.x.into(),
                            top: bounds.origin.y.into(),
                            width: bounds.size.width.into(),
                            height: bounds.size.height.into(),
                        }));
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
                            super::gestures::touch_console(parent, &view.session, point, cx);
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
                        super::gestures::drag_console_touch(parent, &view.session, point, cx);
                    });
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    if let Some(parent) = view.parent.upgrade() {
                        parent.update(cx, |parent, cx| {
                            super::gestures::release_console_touch(parent, cx)
                        });
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    if let Some(parent) = view.parent.upgrade() {
                        parent.update(cx, |parent, cx| {
                            super::gestures::release_console_touch(parent, cx)
                        });
                    }
                }),
            );
        if let Some(image) = self.data.images.get(1) {
            bottom = bottom.child(gpui::img(image.clone()).size_full());
        }
        bottom
    }

    fn screens(
        &self,
        layout: ScreenLayout,
        scale: f32,
        metrics: Metrics,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = theme::palette(cx);
        let mut top =
            crate::lotus_window::screen_frame(theme, 400.0 * scale, 240.0 * scale).id("top-screen");
        if let Some(image) = self.data.images.first() {
            top = top.child(gpui::img(image.clone()).size_full());
        }
        let bottom = self.bottom_screen(scale, cx);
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
        self.touch.get().and_then(|rect| rect.map_logical(x, y))
    }
}

fn gpui_screens(screens: workspace::ScreenLayout) -> ScreenLayout {
    match screens {
        workspace::ScreenLayout::SideBySide => ScreenLayout::SideBySide,
        _ => ScreenLayout::Stacked,
    }
}

impl Render for ConsoleView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let this = cx.entity();
        // The provider measures the console from the framework's final pane
        // bounds, so Fit follows what was drawn, not a parallel tree.
        gpui::container_query(move |size, window, cx| {
            this.update(cx, |view, cx| view.tile(size, window, cx))
        })
        .size_full()
    }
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
