//! #131/#132/#138: one measured shell for single and split workspaces.
//! Controller inspection remains explicit per tile, otherwise follows selection.
use super::div;
use super::gauges;
use super::icon_button;
use super::px;
use super::section_label;
use super::session_tree;
use super::shared_commands::focused_summary;
use super::shared_commands::preferences_error;
use super::shared_commands::presented_summary;
use super::shared_commands::render_preferences_error;
use super::shared_commands::set_pane;
use super::shared_toolbar;
use super::shell_layout::ShellChange;
use super::shell_layout::ShellInputs;
use super::shell_layout::SHELL_GEOMETRY;
use super::status_value;
use super::theme;
use super::tile_message;
use super::AnyElement;
use super::Context;
use super::Icon;
use super::LotusWindow;
use super::Metrics;
use super::Pane;
use super::PaneState;
use super::Plan;
use super::SessionSummary;
use super::SharedString;
use super::Tone;
use super::Window;
use std::sync::Arc;

use super::shared_helpers::DIVIDER_WIDTH;
use gpui::prelude::FluentBuilder;
use gpui::App;
use lotus_session::supervisor::SessionKind;
use lotus_session::workspace::Layout;
use silvestris::core::layout::InspectorPreference;
use silvestris::core::layout::SidebarPreference;
use silvestris::shell::Shell;
use silvestris::shell::ShellContent;

use gpui::ClickEvent;
use gpui::Div;
use gpui::InteractiveElement;
use gpui::IntoElement;
use gpui::MouseButton;
use gpui::MouseDownEvent;
use gpui::ParentElement;
use gpui::Stateful;
use gpui::Styled;

pub(super) const TELEMETRY_DETAILS_HEIGHT: f32 = 64.0;

/// The status bar's telemetry-details toggle for this window.
fn details_toggle(cx: &mut Context<'_, LotusWindow>) -> Arc<dyn Fn(&mut App) + Send + Sync> {
    let entity = cx.entity().downgrade();
    Arc::new(move |app: &mut App| {
        drop(entity.update(app, |view, cx| {
            view.status.gauges_expanded = !view.status.gauges_expanded;
            cx.notify();
        }));
    })
}

pub(super) fn workspace_button(
    id: impl Into<SharedString>,
    label: &'static str,
    tone: Tone,
    enabled: bool,
) -> silvestris::controls::Button {
    small_button_helper(id, label, tone, enabled).size(silvestris::controls::ControlSize::Regular)
}

/// A pane edge that resizes on drag. Lives inside the pane so the centre
/// column's hitboxes (including the touch screen) never overlap it.
/// Mount the inspector pane entity at the measured width; the docked
/// divider stays with the shell drag state (H4).
pub(super) fn render_inspector(
    view: &LotusWindow,
    width: f32,
    docked: bool,
    cx: &mut Context<'_, LotusWindow>,
) -> AnyElement {
    view.inspector
        .update(cx, |pane, _| pane.set_layout(width, docked));
    if docked {
        div()
            .relative()
            .child(view.inspector.clone())
            .child(divider(view, Pane::Inspector, cx))
            .into_any_element()
    } else {
        view.inspector.clone().into_any_element()
    }
}

pub(super) fn divider(
    view: &LotusWindow,
    pane: Pane,
    cx: &mut Context<'_, LotusWindow>,
) -> impl IntoElement {
    let theme = theme::palette(cx);
    let active = view.shell.drag_pane() == Some(pane);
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
                view.workspace
                    .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
                // The saved width, not the drawn span, so a drag that
                // snaps closed restores the same baseline value.
                let start_width = super::shared_commands::pane_state(view, pane, cx).width;
                view.shell.begin_drag(pane, start_width);
            }),
        )
}

pub(super) fn render_sidebar(
    view: &LotusWindow,
    plan: &Plan,
    cx: &mut Context<'_, LotusWindow>,
) -> AnyElement {
    let theme = theme::palette(cx);
    let Some(width) = plan.sessions else {
        return gpui::Empty.into_any_element();
    };
    let list = div()
        .flex_1()
        .min_h_0()
        .child(view.navigation.read(cx).list_entity())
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
                .when(view.host.control, |row| {
                    row.child(
                        icon_button("new-session", Icon::Plus, "New session").on_click(
                            cx.listener(|view, event: &ClickEvent, window, cx| {
                                super::shared_commands::open_new_session_menu(
                                    view, event, window, cx,
                                );
                            }),
                        ),
                    )
                }),
        )
        .child(list)
        .child(render_controllers(view, cx))
        .children({
            let menu: Option<gpui::Empty> = None;
            menu
        })
        .into_any_element()
}

/// Connected controllers (lotus#62): which session each drives, assign/unassign against
/// the selected session, and "Identify" to find a physical pad by pressing a button.
/// Assignment follows running session identity, never selection or focus.
pub(super) fn render_controllers(
    view: &LotusWindow,
    cx: &mut Context<'_, LotusWindow>,
) -> impl IntoElement {
    let theme = theme::palette(cx);
    let listing = &view.host.controllers;
    let selected_id = view.navigation.read(cx).selected().to_string();
    let selected = view
        .host
        .sessions
        .iter()
        .any(|s| s.info.id == selected_id)
        .then(|| selected_id.clone());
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
        section = section.child(controller_row(
            view, pad, listing, &selected, occupant, theme, cx,
        ));
    }
    for entry in &listing.remembered {
        section = section.child(div().truncate().text_color(theme.text_muted).child(format!(
            "{} disconnected; was on {}",
            entry.name,
            session_tree::session_name(&view.host.sessions, &entry.session)
        )));
    }
    section
}

/// Tells the supervisor what the split resolved to when it changes. Render-time, so it
/// sends directly; a full queue is retried on the next frame.
/// One controller pad row in the Controllers section.
pub(super) fn controller_row(
    view: &LotusWindow,
    pad: &lotus_input::router::PadStatus,
    listing: &crate::input_routing::Controllers,
    selected: &Option<String>,
    occupant: Option<lotus_input::DeviceId>,
    theme: theme::Palette,
    cx: &mut Context<'_, LotusWindow>,
) -> Stateful<Div> {
    let device = pad.id;
    let identified = listing.identified == Some(device);
    let target = match &pad.session {
        Some(session) => session_tree::session_name(&view.host.sessions, session),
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
    let on_selected = pad.session.is_some() && pad.session == *selected;
    if let Some(session) = selected
        .clone()
        .filter(|_| view.host.control && !on_selected)
    {
        // The selected session has another controller: offer to replace it.
        let replace = occupant.is_some();
        let mode = if replace {
            lotus_input::router::AssignMode::ReplaceExisting
        } else {
            lotus_input::router::AssignMode::KeepExisting
        };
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
                    let session = Some(session.clone());
                    super::shared_commands::assign_controller(view, device, &session, mode);
                }))
                .tooltip(tip),
        );
    }
    if pad.session.is_some() && view.host.control {
        row = row.child(
            small_button_helper(format!("unassign-{device}"), "Unassign", Tone::Plain, true)
                .on_click(cx.listener(move |view, _: &ClickEvent, _, _| {
                    super::shared_commands::assign_controller(
                        view,
                        device,
                        &None,
                        lotus_input::router::AssignMode::KeepExisting,
                    );
                })),
        );
    }
    row
}

/// The mounted shared workspace. Console entities, drags and dividers all
/// live here; this function only sizes the stage and captures the public
/// revision before a divider gesture.
pub(super) fn render_workspace(
    view: &mut LotusWindow,
    plan: &Plan,
    _viewport_height: f32,
    window: &mut Window,
    cx: &mut Context<'_, LotusWindow>,
) -> AnyElement {
    let tiled = view
        .workspace
        .update(cx, |pane, cx| pane.tiled_workspace(window, cx));
    // A single console keeps the shell's expandable telemetry panel; a split
    // gives each console its own gauge edge instead.
    let split = super::shared_commands::split(view, cx);
    let loaded = super::shared_commands::selected_summary(view, cx)
        .filter(|summary| summary.info.asset.is_some() && !split)
        .cloned();
    let gauges = loaded
        .filter(|_| view.status.gauges_expanded)
        .map(|summary| render_telemetry_details(&summary, cx));
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(plan.main.max(0.0)))
        .min_w_0()
        .h_full()
        .children(view.render_error(cx))
        .child(
            div()
                .flex_1()
                .min_h_0()
                // Capture the public revision on pointer-down. The
                // framework divider drag only knows its own revision.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _: &MouseDownEvent, _, cx| {
                        view.workspace.update(cx, |pane, cx| {
                            crate::workspace_pane::begin_console_gesture(
                                pane,
                                crate::workspace_bridge::GestureKind::Divider,
                                cx,
                            )
                        });
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|view, _, _, cx| {
                        view.workspace.update(cx, |pane, cx| {
                            crate::workspace_pane::finish_console_gesture(
                                pane,
                                crate::workspace_bridge::GestureKind::Divider,
                                cx,
                            )
                        });
                    }),
                )
                .child(tiled),
        )
        .children(gauges)
        .into_any_element()
}

/// Stage presentation inside the workspace pane before a reconcile
/// can create console entities: the provider may not borrow the
/// window to ask. The shared workspace reports from console paint
/// observations in `poll`; a stale drag gesture clears here.
pub(super) fn stage_workspace(
    view: &mut LotusWindow,
    window: &mut Window,
    cx: &mut Context<'_, LotusWindow>,
) {
    let empty = matches!(view.workspace.read(cx).acknowledged().layout, Layout::Empty)
        .then(|| render_empty_workspace(view, cx));
    super::shared_navigation::push_workspace_input(view, cx);
    view.workspace.update(cx, |pane, cx| {
        pane.tiled_workspace(window, cx);
        crate::workspace_pane::prepare_console_views(pane, cx);
        crate::workspace_pane::sync_consoles(pane, cx);
        if let Some(empty) = empty {
            pane.stash_empty_workspace(empty);
        }
        pane.reconcile_if_stale(window, cx);
    });
    // Navigation staging after workspace staging: drag view ids are
    // allocated by prepare above, so the sidebar decorates with them.
    super::shared_navigation::push_navigation_input(view, cx);
    if !cx.has_active_drag() {
        // A drag released outside every drop target, or cancelled.
        view.workspace
            .update(cx, |pane, _| pane.clear_sidebar_drag());
    }
}

/// Lotus's own empty workspace: the framework never invents a session.
pub(super) fn render_empty_workspace(
    view: &LotusWindow,
    cx: &mut Context<'_, LotusWindow>,
) -> AnyElement {
    let mut state = silvestris::controls::Notice::new("No sessions",
        "A primary session keeps a persistent SD card. A secondary is a disposable copy, discarded when it stops.".to_string(),
    );
    if view.host.control {
        let fresh = session_tree::next_card_name(&view.host.cards);
        let primary = view.host.cards.first().cloned().unwrap_or(fresh);
        state = state.child(
            div()
                .flex()
                .gap_2()
                .mt_2()
                .child(
                    workspace_button("empty-primary", "New primary", Tone::Primary, true).on_click(
                        cx.listener(move |view, _: &ClickEvent, _, _| {
                            view.send(crate::desktop_controller::Command::Create {
                                kind: SessionKind::Primary {
                                    card: primary.clone(),
                                },
                                asset: None,
                            });
                        }),
                    ),
                )
                .child(
                    workspace_button("empty-secondary", "New secondary", Tone::Plain, true)
                        .on_click(cx.listener(|view, _: &ClickEvent, _, _| {
                            view.send(crate::desktop_controller::Command::Create {
                                kind: SessionKind::Secondary { parent: None },
                                asset: None,
                            });
                        })),
                ),
        );
    }
    state.into_any_element()
}

pub(super) fn render_telemetry_details(summary: &SessionSummary, cx: &App) -> AnyElement {
    let theme = theme::palette(cx);
    let metrics = Metrics::resolve(cx);
    div()
        .id("telemetry-details-panel")
        .debug_selector(|| "telemetry-details-panel".into())
        .flex()
        .flex_wrap()
        .items_center()
        .content_center()
        .gap_x(px(metrics.gap))
        .px(px(metrics.gap))
        .h(px(metrics.telemetry_details))
        .flex_none()
        .min_w_0()
        .overflow_hidden()
        .border_t_1()
        .border_color(theme.border)
        .children(
            gauges::gauges(theme, &summary.telemetry)
                .into_iter()
                .skip(3)
                .enumerate()
                .map(|(index, gauge)| status_value(index, gauge, cx).w(px(metrics.detail_column))),
        )
        .into_any_element()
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

// Handbook 05/13 and #127/#133: the frame owns one window-wide unified
// toolbar; shell measurement receives only the remaining content bounds.
pub(super) fn render_shared_window(
    view: &LotusWindow,
    _window: &Window,
    cx: &mut Context<'_, LotusWindow>,
) -> AnyElement {
    let title = presented_summary(view, cx)
        .map(|s| format!("{} — LOTUS", session_tree::session_label(&s.info)))
        .unwrap_or_else(|| "LOTUS".into());
    let focused = focused_summary(view, cx);
    let toolbar = shared_toolbar::toolbar(
        &view.shared_commands,
        view.workspace.read(cx).focused_target().as_ref(),
        focused.as_ref(),
    );
    let presented = focused.filter(|summary| summary.info.asset.is_some());
    let toggle_details = details_toggle(cx);
    let status = view
        .status
        .render(&view.host, presented.as_ref(), toggle_details, cx);
    let content = div()
        .flex()
        .flex_col()
        .size_full()
        .child(render_shared_shell(view, cx));
    let content = match preferences_error(view, cx) {
        Some(message) => content.child(render_preferences_error(message, cx)),
        None => content,
    };
    silvestris::chrome::WindowFrame::new(title)
        .role(silvestris::window_role::WindowRole::Document)
        .toolbar_component(toolbar, cx)
        .bottom_bar_component(status, cx)
        .child(content)
        .into_any_element()
}

/// Persist a scale the framework applied outside the Settings section
/// (View menu, keyboard chord). The pending document is replaced, so an
/// earlier value cannot be written after this one.
pub(super) fn adopt_runtime_scale(view: &mut LotusWindow, cx: &mut Context<'_, LotusWindow>) {
    let current = silvestris::scaling::preferences(cx);
    if view.preferences.read(cx).ui().scale == current {
        return;
    }
    view.preferences.update(cx, |prefs, cx| {
        prefs.mutate(cx, |store| store.ui.scale = current);
    });
}

pub(super) fn shared_inspector_target(view: &LotusWindow, cx: &App) -> Option<String> {
    let explicit = view.shell.inspect_tile().filter(|id| {
        super::shared_commands::split(view, cx)
            && view
                .workspace
                .read(cx)
                .acknowledged()
                .layout
                .visible()
                .contains(id)
            && view.host.sessions.iter().any(|s| s.info.id == *id)
    });
    explicit.map(str::to_string).or_else(|| {
        let selected = view.navigation.read(cx).selected().to_string();
        view.host
            .sessions
            .iter()
            .any(|s| s.info.id == selected)
            .then_some(selected)
    })
}

pub(super) fn shared_sidebar_preference(view: &LotusWindow, cx: &App) -> SidebarPreference {
    let values = view.preferences.read(cx).values();
    SidebarPreference {
        expanded: values.sessions_open,
        width: values.sessions_width,
    }
}

pub(super) fn shared_inspector_preference(view: &LotusWindow, cx: &App) -> InspectorPreference {
    let prefs = view.preferences.read(cx);
    let values = prefs.values();
    InspectorPreference {
        visible: values.inspector_open,
        pinned: prefs.ui().inspector_pinned,
        width: values.inspector_width,
    }
}

/// Advance the active shell drag (divider or inspector overlay) to
/// pointer `x`. Ends on button release or deactivation, not on a
/// move without the button: under mouse capture such moves can come
/// from another input source.
pub(super) fn shell_drag_move(
    view: &mut LotusWindow,
    x: f32,
    window: &Window,
    cx: &mut Context<'_, LotusWindow>,
) {
    if view.shell.overlay_drag {
        let inputs = shell_inputs(view, window, cx);
        let plan = view.shell.plan(&inputs);
        let left = view.overlay_left(cx);
        view.shell
            .drag_overlay(x, f32::from(window.viewport_size().width), left, &plan);
        cx.notify();
        return;
    }
    if !view.shell.dragging() {
        return;
    }
    let inputs = shell_inputs(view, window, cx);
    let plan = view.shell.plan(&inputs);
    if let ShellChange::Live(pane, state) =
        view.shell
            .drag_to(x, f32::from(window.viewport_size().width), &plan, |value| {
                crate::ui_scale::baseline_length(value, cx)
            })
    {
        set_pane(view, pane, state, cx);
    }
    cx.notify();
}

/// End the active shell drag, persisting a divider's final baseline width.
pub(super) fn end_shell_drag(view: &mut LotusWindow, cx: &mut Context<'_, LotusWindow>) {
    if let ShellChange::Persist(pane, state) = view.shell.end_drag() {
        set_pane(view, pane, state, cx);
    }
    cx.notify();
}

/// Measurement inputs for `ShellLayout::plan`: event handlers get
/// exactly the spans the last draw measured, invalidated by a scale
/// revision or width change.
pub(super) fn shell_inputs(view: &LotusWindow, window: &Window, cx: &App) -> ShellInputs {
    ShellInputs {
        scale_revision: silvestris::scaling::effective(cx).revision(),
        viewport_width: f32::from(window.viewport_size().width),
        sidebar: shared_sidebar_preference(view, cx),
        inspector: shared_inspector_preference(view, cx),
    }
}

/// The sidebar column (or nothing when collapsed), wrapped as the
/// navigation pane's drop target.
pub(super) fn sidebar_element(
    view: &mut LotusWindow,
    spans: &Plan,
    cx: &mut Context<'_, LotusWindow>,
) -> AnyElement {
    if spans.sessions.is_none() {
        return gpui::Empty.into_any_element();
    }
    let sidebar = render_sidebar(view, spans, cx);
    view.navigation
        .update(cx, |pane, cx| pane.render_drop_sidebar(sidebar, cx))
}

pub(super) fn render_shared_shell(
    view: &LotusWindow,
    cx: &mut Context<'_, LotusWindow>,
) -> AnyElement {
    let theme = theme::palette(cx);
    let owner = cx.entity();
    Shell::measured(
        "lotus-shell",
        shared_sidebar_preference(view, cx),
        shared_inspector_preference(view, cx),
        false,
        move |plan, size, window, cx| {
            owner.update(cx, |view, cx| {
                let spans = view.shell.record(
                    *plan,
                    silvestris::scaling::effective(cx).revision(),
                    f32::from(window.viewport_size().width),
                );
                let sidebar = sidebar_element(view, &spans, cx);
                let workspace = render_workspace(view, &spans, size.height.into(), window, cx);
                let target = shared_inspector_target(view, cx).unwrap_or_default();
                // The panel names what it inspects; the view pop-up names the view.
                let title = if target.is_empty() {
                    "Inspector".to_string()
                } else {
                    format!(
                        "{} {}",
                        session_tree::session_name(&view.host.sessions, &target),
                        session_tree::short_id(&target)
                    )
                };
                let inspector = plan.dock.or(plan.overlay).map(|span| {
                    let ready = !target.is_empty() && target == view.selection.inspected();
                    let selector = format!(
                        "lotus-inspector-{}-{target}",
                        if ready { "ready" } else { "waiting" }
                    );
                    let content = if ready {
                        render_inspector(view, span.width, false, cx).into_any_element()
                    } else {
                        tile_message(
                            theme,
                            if target.is_empty() {
                                "No session to inspect"
                            } else {
                                "Switching inspector…"
                            },
                        )
                    };
                    div()
                        .id("shared-inspector-content")
                        .debug_selector(move || selector.clone())
                        .size_full()
                        .child(content)
                        .into_any_element()
                });
                ShellContent {
                    sidebar,
                    sidebar_rail: gpui::Empty.into_any_element(),
                    workspace,
                    inspector,
                    inspector_title: title.into(),
                    inspector_rail: None,
                }
            })
        },
    )
    .geometry(SHELL_GEOMETRY)
    .on_sidebar_change(cx.listener(|view, preference: &SidebarPreference, _, cx| {
        apply_sidebar_preference(view, preference, cx);
    }))
    .on_inspector_change(
        cx.listener(|view, preference: &InspectorPreference, _, cx| {
            apply_inspector_preference(view, preference, cx);
        }),
    )
    .into_any_element()
}

fn apply_sidebar_preference(
    view: &mut LotusWindow,
    preference: &SidebarPreference,
    cx: &mut Context<'_, LotusWindow>,
) {
    let state = PaneState {
        open: preference.expanded,
        width: preference.width,
    };
    set_pane(view, Pane::Sessions, state, cx);
    cx.notify();
}

fn apply_inspector_preference(
    view: &mut LotusWindow,
    preference: &InspectorPreference,
    cx: &mut Context<'_, LotusWindow>,
) {
    view.preferences.update(cx, |prefs, cx| {
        prefs.mutate(cx, |store| {
            store.ui.inspector_pinned = preference.pinned;
        });
    });
    let state = PaneState {
        open: preference.visible,
        width: preference.width,
    };
    set_pane(view, Pane::Inspector, state, cx);
    cx.notify();
}

#[cfg(test)]
#[expect(
    clippy::too_many_lines,
    reason = "test scenarios stay under S03's 120-line test limit"
)]
mod tests {
    use super::*;
    use crate::inspection;
    use crate::inspection::InspectionSnapshot;
    use crate::inspection::Panel;
    use crate::inspection::SessionTarget;
    use crate::lotus_window::shared_commands;
    use crate::lotus_window::shared_commands::pane_state;
    use crate::lotus_window::shared_navigation;
    use crate::lotus_window::test_preview;
    use crate::lotus_window::{push_inspector_of, set_host_control, set_host_sessions};
    use gpui::point;
    use gpui::size;
    use gpui::Modifiers;
    use gpui::TestAppContext;
    use gpui::VisualTestContext;
    use image::Frame;
    use image::RgbaImage;
    use lotus_protocol::debug::DebugCommand;
    use lotus_session::supervisor::SessionInfo;
    use lotus_session::telemetry::Telemetry;
    use lotus_session::workspace::Axis;
    use lotus_session::workspace::Snapshot;
    use serde_json::Value;
    use std::time::Duration;

    fn session(id: &str) -> SessionSummary {
        let mut telemetry = Telemetry::new();
        telemetry.state = lotus_session::SessionState::Paused;
        telemetry.epoch = 1;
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
    /// Presentation reads the focused console of a committed workspace.
    fn focus_single(view: &mut LotusWindow, cx: &mut App, id: &str) {
        use lotus_session::workspace::Operation;
        use lotus_session::workspace::Workspace;
        let mut workspace = Workspace::default();
        workspace
            .apply(&Operation::Single { session: id.into() }, None, |_| true)
            .expect("single");
        let seeded = workspace.snapshot();
        view.workspace
            .update(cx, |pane, _| pane.seed_snapshot(seeded));
    }
    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
    }

    const TOOLBAR_ITEMS: [&str; 11] = [
        "shared-open",
        "shared-run",
        "shared-stop",
        "shared-step",
        "shared-screens",
        "shared-zoom",
        "shared-sidebar",
        "shared-inspector",
        "shared-debugger",
        "shared-actions",
        "shared-settings",
    ];

    /// `toolbar_component` uses the fitted layout height, so independently
    /// enlarged text cannot push a control below the workspace. The baseline
    /// height path would leave the band at its unfitted size.
    #[test]
    fn fitted_toolbar_height_keeps_enlarged_text_above_the_workspace() {
        use silvestris::core::scale_preferences::ScalePercent;
        use silvestris::core::scale_preferences::ScalePreferences;
        for theme in silvestris::ThemeId::ALL {
            let mut app = TestAppContext::single();
            app.update(|cx| cx.set_reduce_motion(true));
            app.update(|cx| {
                silvestris::test_support::initialize(
                    silvestris::ThemePreference::explicit(theme),
                    cx,
                )
            });
            let (_view, cx) = app.add_window_view(test_preview);
            cx.simulate_resize(size(px(1280.), px(880.)));
            draw(cx);
            let baseline = cx
                .debug_bounds("silvestris-toolbar-band")
                .expect("toolbar band")
                .size
                .height
                .as_f32();

            for percent in [150, ScalePercent::MAX.get()] {
                cx.update(|_, cx| {
                    silvestris::scaling::set_preferences(
                        ScalePreferences::default().with_font_percent(
                            ScalePercent::try_from(percent).expect("supported font size"),
                        ),
                        cx,
                    );
                });
                draw(cx);
                let band = cx
                    .debug_bounds("silvestris-toolbar-band")
                    .unwrap_or_else(|| panic!("{theme:?}: {percent}% toolbar band"));
                let workspace = cx.debug_bounds("shell-workspace").unwrap();
                assert_eq!(band.bottom(), workspace.top(), "{theme:?}: {percent}%");
                assert!(
                    band.size.height.as_f32() >= baseline,
                    "{theme:?}: {percent}% shrank the fitted toolbar"
                );
                let mut mounted = 0;
                for item in TOOLBAR_ITEMS {
                    if let Some(bounds) = cx.debug_bounds(item) {
                        mounted += 1;
                        assert!(
                            bounds.top() >= band.top() - px(0.5)
                                && bounds.bottom() <= band.bottom() + px(0.5),
                            "{theme:?}: {percent}% {item} left the toolbar band"
                        );
                    }
                }
                assert!(mounted > 0, "{theme:?}: {percent}% mounted no toolbar item");
            }
        }
    }

    /// The three registered secondary chords dispatch the same global commands
    /// as their toolbar and menu entries: Ctrl+B and Ctrl+I toggle the saved
    /// panes through `desktop.json`, and Ctrl+, opens exactly one Settings
    /// window even when pressed again.
    #[test]
    fn global_shortcuts_toggle_saved_panes_and_open_one_settings_window() {
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(silvestris::ThemePreference::default(), cx)
        });
        let path = std::env::temp_dir().join(format!(
            "lotus-shortcuts-{}-{:?}.json",
            std::process::id(),
            std::thread::current().id()
        ));
        crate::cleanup::remove_if_present(&path).expect("remove the test file");
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            view.preferences = crate::desktop_preferences::install(Some(path.clone()), cx);
            view
        });
        draw(cx);

        cx.simulate_keystrokes("ctrl-b");
        draw(cx);
        cx.update(|_, cx| {
            assert!(
                !view.read(cx).preferences.read(cx).values().sessions_open,
                "Ctrl+B did not close the Sessions pane"
            );
        });
        // The write is queued off the UI thread; no chord writes synchronously.
        cx.executor()
            .advance_clock(silvestris::persist_queue::SETTLE + Duration::from_millis(20));
        draw(cx);
        let saved: Value =
            serde_json::from_slice(&std::fs::read(&path).expect("Ctrl+B must save desktop.json"))
                .expect("desktop.json is JSON");
        assert_eq!(saved["sessions_open"], Value::Bool(false));

        cx.simulate_keystrokes("ctrl-i");
        draw(cx);
        cx.update(|_, cx| {
            assert!(
                view.read(cx).preferences.read(cx).values().inspector_open,
                "Ctrl+I did not open the Inspector pane"
            );
        });
        cx.executor()
            .advance_clock(silvestris::persist_queue::SETTLE + Duration::from_millis(20));
        draw(cx);
        let saved: Value =
            serde_json::from_slice(&std::fs::read(&path).expect("Ctrl+I must save desktop.json"))
                .expect("desktop.json is JSON");
        assert_eq!(saved["inspector_open"], Value::Bool(true));

        let before = cx.update(|_, cx| cx.windows().len());
        cx.simulate_keystrokes("ctrl-,");
        draw(cx);
        assert_eq!(
            cx.update(|_, cx| cx.windows().len()),
            before + 1,
            "Ctrl+, did not open a Settings window"
        );
        cx.simulate_keystrokes("ctrl-,");
        draw(cx);
        assert_eq!(
            cx.update(|_, cx| cx.windows().len()),
            before + 1,
            "Ctrl+, opened a second Settings window"
        );

        crate::cleanup::remove_if_present(path).expect("remove the test file");
    }

    #[test]
    fn frame_budgets_chrome_and_keeps_toolbar_controls_reachable_at_minimum_width() {
        for theme in silvestris::ThemeId::ALL {
            let mut app = TestAppContext::single();
            app.update(|cx| {
                silvestris::test_support::initialize(
                    silvestris::ThemePreference::explicit(theme),
                    cx,
                )
            });
            let (view, cx) = app.add_window_view(test_preview);
            for width in [720., 1280.] {
                frame_at_width(&view, cx, theme, width);
            }
        }
    }

    /// One viewport width of the frame-budget scenario.
    fn frame_at_width(
        view: &gpui::Entity<LotusWindow>,
        cx: &mut VisualTestContext,
        theme: silvestris::ThemeId,
        width: f32,
    ) {
        cx.simulate_resize(size(px(width), px(880.)));
        draw(cx);
        let metrics = silvestris::core::theme(theme).metrics;
        let workspace = cx.debug_bounds("shell-workspace").unwrap();
        let toolbar = cx.debug_bounds("silvestris-toolbar-band").unwrap();
        let status = cx.debug_bounds("lotus-status").unwrap();
        assert_eq!(toolbar.top(), px(metrics.titlebar_height));
        assert_eq!(toolbar.bottom(), workspace.top());
        assert_eq!(workspace.bottom(), status.top());
        assert_eq!(status.bottom(), px(880.));
        // At the 720 px minimum the measured planner moves the two
        // centre groups (Display and Panels) to overflow as whole
        // groups. The edge groups are pinned: Session stays on the
        // left and App (Debugger/Actions/Settings) stays on the right.
        let direct: Vec<&str> = if width >= 1280. {
            vec![
                "shared-open",
                "shared-run",
                "shared-stop",
                "shared-step",
                "shared-screens",
                "shared-zoom",
                "shared-sidebar",
                "shared-inspector",
                "shared-debugger",
                "shared-actions",
                "shared-settings",
            ]
        } else {
            vec![
                "shared-open",
                "shared-run",
                "shared-stop",
                "shared-step",
                "shared-debugger",
                "shared-actions",
                "shared-settings",
            ]
        };
        if width < 1280. {
            assert!(
                cx.debug_bounds("toolbar-overflow").is_some(),
                "{theme:?}: overflow missing at {width}"
            );
        }
        for control in direct {
            let bounds = cx
                .debug_bounds(control)
                .unwrap_or_else(|| panic!("{theme:?} at {width}px lost toolbar control {control}"));
            assert!(
                bounds.left() >= px(0.) && bounds.right() <= px(width),
                "{theme:?} {width} {control}: {bounds:?}"
            );
            assert!(
                bounds.top() >= toolbar.top() && bounds.bottom() <= toolbar.bottom(),
                "{theme:?} {width} {control}: {bounds:?} vs {toolbar:?}"
            );
        }
        // The no-host toolbar still exposes navigation/settings, and
        // disabled Run cannot synthesize a guest control action.
        let run = cx.debug_bounds("shared-run").unwrap();
        cx.simulate_click(run.center(), Modifiers::default());
        draw(cx);
        cx.update(|_, cx| assert!(view.read(cx).workspace.read(cx).held_keys().is_empty()));
        if width >= 1280. {
            let inspector = cx.debug_bounds("shared-inspector").unwrap();
            cx.simulate_click(inspector.center(), Modifiers::default());
            draw(cx);
            cx.update(|_, cx| assert!(view.read(cx).preferences.read(cx).values().inspector_open));
            // Close before the next size.
            cx.simulate_click(inspector.center(), Modifiers::default());
            draw(cx);
            cx.update(|_, cx| assert!(!view.read(cx).preferences.read(cx).values().inspector_open));
        }
    }

    #[test]
    fn collapsed_sidebar_gives_the_workspace_its_full_width() {
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(silvestris::ThemePreference::default(), cx)
        });
        let (_, cx) = app.add_window_view(test_preview);
        cx.simulate_resize(size(px(900.), px(700.)));
        draw(cx);
        let open = cx.debug_bounds("shell-workspace").unwrap();
        let toggle = cx.debug_bounds("shared-sidebar").unwrap().center();
        assert!(open.left() > px(0.));
        assert!(cx.debug_bounds("sidebar-divider").is_some());

        cx.simulate_click(toggle, Modifiers::default());
        draw(cx);
        let closed = cx.debug_bounds("shell-workspace").unwrap();
        assert_eq!(closed.left(), px(0.));
        assert_eq!(closed.right(), open.right());
        assert!(cx.debug_bounds("sidebar-divider").is_none());
        // Settings stays reachable either directly or through the overflow
        // menu; at 900 px the App group is the one the planner moves there.
        assert!(
            cx.debug_bounds("shared-settings").is_some()
                || cx.debug_bounds("toolbar-overflow").is_some()
        );

        cx.simulate_click(toggle, Modifiers::default());
        draw(cx);
        assert_eq!(cx.debug_bounds("shell-workspace"), Some(open));
        assert!(cx.debug_bounds("sidebar-divider").is_some());
    }

    #[test]
    fn divider_saves_coalesce_and_write_the_latest_preference() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("lotus-divider-{}-{nonce}.json", std::process::id()));
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            view.preferences = crate::desktop_preferences::install(Some(path.clone()), cx);
            view
        });
        for width in [350., 411.] {
            cx.update(|_, cx| {
                view.update(cx, |view, cx| {
                    view.preferences.update(cx, |prefs, cx| {
                        prefs.mutate(cx, |store| {
                            store.values.sessions_width = width;
                        });
                    });
                })
            });
            draw(cx);
            cx.executor().advance_clock(Duration::from_millis(100));
            draw(cx);
            assert!(!path.exists(), "do not write while the divider is moving");
        }
        cx.executor()
            .advance_clock(silvestris::persist_queue::SETTLE + Duration::from_millis(20));
        draw(cx);
        assert_eq!(
            crate::preferences::Store::load(Some(path.clone()))
                .values
                .sessions_width,
            411.
        );
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.preferences = crate::desktop_preferences::install(None, cx);
            })
        });
        std::fs::remove_file(path).unwrap();
    }

    /// A divider width is persisted in baseline units: restarting at UI 150%
    /// resolves it to 1.5x logical pixels once, never compounding.
    #[test]
    fn restored_divider_widths_stay_baseline_across_a_scale_restart() {
        use silvestris::core::scale_preferences::ScalePercent;
        use silvestris::core::scale_preferences::ScalePreferences;

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("lotus-restore-{}-{nonce}.json", std::process::id()));
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
                cx,
            );
            silvestris::scaling::set_preferences(
                ScalePreferences::default()
                    .with_ui_percent(ScalePercent::try_from(150).unwrap())
                    .with_font_percent(ScalePercent::try_from(100).unwrap()),
                cx,
            );
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            view.preferences = crate::desktop_preferences::install(Some(path.clone()), cx);
            view
        });
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                // This is the baseline width the framework reports after a
                // drag; it is stored unchanged.
                let state = PaneState {
                    open: true,
                    width: 320.0,
                };
                set_pane(view, Pane::Inspector, state, cx);
            });
            crate::desktop_preferences::get(cx)
                .unwrap()
                .update(cx, |prefs, cx| prefs.flush_now(cx))
                .unwrap();
        });
        let restored = crate::preferences::Store::load(Some(path.clone()))
            .values
            .inspector_width;
        assert_eq!(restored, 320.0, "baseline, not scaled logical pixels");
        cx.update(|_, cx| {
            let scale = silvestris::scaling::effective(cx);
            assert_eq!(scale.ui_length(restored), 480.0);
            assert_eq!(scale.baseline_length(480.0), restored);
        });
        std::fs::remove_file(path).unwrap();
    }

    /// A failed desktop.json write renders the persistent banner; Dismiss
    /// hides it without forgetting the error, and the window keeps running.
    #[test]
    fn a_failed_write_shows_a_dismissible_banner() {
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
                cx,
            );
        });
        // A path under /proc cannot be created as an ordinary file.
        let prefs = app.update(|cx| {
            crate::desktop_preferences::install(
                Some(std::path::PathBuf::from(
                    "/proc/lotus-desktop-save-test.json",
                )),
                cx,
            )
        });
        let (_view, cx) = app.add_window_view(test_preview);
        cx.simulate_resize(size(px(1280.), px(880.)));
        draw(cx);
        prefs.update(cx, |prefs, cx| {
            prefs.mutate(cx, |store| store.values.sessions_width = 401.0);
            assert!(prefs.flush_now(cx).is_err());
        });
        draw(cx);
        let banner = cx
            .debug_bounds("preferences-save-error")
            .expect("a failed write is visible");
        let dismiss = cx
            .debug_bounds("preferences-save-dismiss")
            .expect("the banner can be dismissed");
        assert!(banner.contains(&dismiss.center()));
        cx.simulate_click(dismiss.center(), Modifiers::default());
        draw(cx);
        assert!(cx.debug_bounds("preferences-save-error").is_none());
        cx.update(|_, cx| {
            assert!(
                prefs.read(cx).last_error().is_some(),
                "the error is retained after dismissal"
            );
        });
    }

    /// A pinned inspector saved by an earlier process docks on the first
    /// frame; restart must not silently close it or reopen it as an overlay.
    #[test]
    fn a_saved_pinned_inspector_docks_on_startup() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("lotus-pinned-{}-{nonce}.json", std::process::id()));
        std::fs::write(
            &path,
            br#"{"inspector_open":true,"inspector_width":420,
                 "silvestris":{"inspector_pinned":true}}"#,
        )
        .unwrap();
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            view.preferences = crate::desktop_preferences::install(Some(path.clone()), cx);
            view
        });
        cx.simulate_resize(size(px(1280.), px(880.)));
        draw(cx);
        let (presentation, dock) = cx.update(|_, cx| {
            let view = view.read(cx);
            let measured = view.shell.measured_plan().expect("measured plan");
            (measured.presentation, measured.dock)
        });
        assert_eq!(presentation, silvestris::core::layout::Presentation::Docked);
        assert_eq!(dock.map(|span| span.width), Some(420.0));
        std::fs::remove_file(path).unwrap();
    }

    /// Begin a sessions divider drag and move it to logical `x`.
    fn drag_sessions_divider(view: &gpui::Entity<LotusWindow>, cx: &mut VisualTestContext, x: f32) {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                let start_width = pane_state(view, Pane::Sessions, cx).width;
                view.shell.begin_drag(Pane::Sessions, start_width);
                let inputs = shell_inputs(view, window, cx);
                let plan = view.shell.plan(&inputs);
                if let ShellChange::Live(pane, state) =
                    view.shell
                        .drag_to(x, f32::from(window.viewport_size().width), &plan, |value| {
                            crate::ui_scale::baseline_length(value, cx)
                        })
                {
                    set_pane(view, pane, state, cx);
                }
            });
        });
    }

    /// A divider dragged at UI 150% draws at 1.5x the pointer's baseline
    /// distance and stores that baseline width; hit tests and the drawing
    /// share the same measured plan.
    #[test]
    fn dragging_a_divider_at_150_percent_stores_baseline_pixels() {
        use silvestris::core::scale_preferences::ScalePercent;
        use silvestris::core::scale_preferences::ScalePreferences;

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("lotus-drag-{}-{nonce}.json", std::process::id()));
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
                cx,
            );
            silvestris::scaling::set_preferences(
                ScalePreferences::default()
                    .with_ui_percent(ScalePercent::try_from(150).unwrap())
                    .with_font_percent(ScalePercent::try_from(100).unwrap()),
                cx,
            );
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            view.preferences = crate::desktop_preferences::install(Some(path.clone()), cx);
            view
        });
        cx.simulate_resize(size(px(1920.), px(1200.)));
        draw(cx);
        // 240 logical pixels of pointer travel is 160 baseline pixels, or 240
        // drawn at 150%; the stored width must stay 240 baseline pixels either
        // way and must not grow on a second pass.
        drag_sessions_divider(&view, cx, 360.0);
        draw(cx);
        let (stored, plan_width) = cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                (
                    pane_state(view, Pane::Sessions, cx).width,
                    view.shell.measured_plan().map(|plan| plan.sidebar.width),
                )
            })
        });
        assert_eq!(stored, 240.0, "the stored width stays in baseline pixels");
        let plan_width = plan_width.expect("measured plan");
        assert_eq!(
            plan_width, 360.0,
            "the drawn span resolves the baseline width through the UI scale"
        );
        let handlers = cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                let inputs = shell_inputs(view, window, cx);
                view.shell.plan(&inputs).sessions_width()
            })
        });
        assert_eq!(
            handlers, plan_width,
            "handlers read the drawn plan, not a re-measured one"
        );
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                if let ShellChange::Persist(pane, state) = view.shell.end_drag() {
                    set_pane(view, pane, state, cx);
                }
                view.preferences = crate::desktop_preferences::install(None, cx);
            })
        });
        crate::cleanup::remove_if_present(path).expect("remove the test file");
    }

    #[test]
    fn detail_expansion_reserves_only_its_measured_workspace_height() {
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(silvestris::ThemePreference::default(), cx)
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            let mut loaded = session("loaded");
            loaded.info.asset = Some("fixture.3dsx".into());
            view.navigation
                .update(cx, |pane, _| pane.set_selected(loaded.info.id.clone()));
            focus_single(&mut view, cx, "loaded");
            set_host_sessions(&mut view, vec![loaded]);
            view
        });
        cx.simulate_resize(size(px(720.), px(560.)));
        draw(cx);
        let workspace = cx.debug_bounds("shell-workspace").unwrap();
        assert!(cx.debug_bounds("telemetry-details-panel").is_none());
        let disclosure = cx.debug_bounds("telemetry-details").unwrap();
        assert!(disclosure.right() <= workspace.right());
        cx.simulate_click(disclosure.center(), Modifiers::default());
        draw(cx);
        let details = cx.debug_bounds("telemetry-details-panel").unwrap();
        assert_eq!(details.size.height, px(TELEMETRY_DETAILS_HEIGHT));
        assert_eq!(details.bottom(), workspace.bottom());
        cx.update(|_, cx| assert!(view.read(cx).status.gauges_expanded));
    }

    /// Mounted-shell fixture (G3): two paused sessions, A selected and
    /// inspected, a single workspace, inspector closed. Returns the
    /// closed-inspector workspace bounds for comparison.
    fn open_mounted_shell() -> (
        gpui::Entity<LotusWindow>,
        &'static mut VisualTestContext,
        gpui::Bounds<gpui::Pixels>,
    ) {
        let app: &'static mut TestAppContext = Box::leak(Box::new(TestAppContext::single()));
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            view.preferences = crate::desktop_preferences::install(None, cx);
            set_host_sessions(&mut view, vec![session("a"), session("b")]);
            view.navigation
                .update(cx, |pane, _| pane.set_selected("a".into()));
            view.selection.publish_inspected("a");
            set_host_control(&mut view, true);
            {
                let seeded = Snapshot {
                    revision: 1,
                    layout: Layout::Single {
                        session: "a".into(),
                        screens: Default::default(),
                    },
                    ..Snapshot::default()
                };
                view.workspace
                    .update(cx, |pane, _| pane.seed_snapshot(seeded));
            }
            shared_navigation::sync_shared_sources(&mut view, cx);
            view
        });
        cx.update(|_, cx| push_inspector_of(&view, cx));
        cx.simulate_resize(size(px(1400.), px(900.)));
        draw(cx);
        let closed = cx.debug_bounds("shell-workspace").unwrap();
        (view, cx, closed)
    }

    fn open_tile_inspector_b(view: &gpui::Entity<LotusWindow>, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let mut seeded = view.workspace.read(cx).acknowledged().clone();
                seeded.layout = Layout::Split {
                    first: "a".into(),
                    second: "b".into(),
                    axis: Axis::Horizontal,
                    ratio: 0.5,
                    screens: Default::default(),
                };
                seeded.revision += 1;
                view.workspace
                    .update(cx, |pane, _| pane.seed_snapshot(seeded));
                shared_commands::toggle_tile_inspector(view, "b", cx);
                cx.notify();
            })
        });
        draw(cx);
    }

    /// Replay the offset journey without asserts: B's Timeline cursor is
    /// paging at u32::MAX + 20, a GPU draw was requested, selection is on A.
    /// Returns (a target, b target, cursor).
    fn replay_offset_journey(
        view: &gpui::Entity<LotusWindow>,
        cx: &mut VisualTestContext,
    ) -> (SessionTarget, SessionTarget, u64) {
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.selection.publish_inspected("b");
            })
        });
        cx.update(|_, cx| push_inspector_of(view, cx));
        let result = cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let b = shared_commands::inspection_target(view, cx).expect("target b");
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, cx| pane.choose(Panel::Timeline, cx));
                }
                let cursor = u64::from(u32::MAX) + 20;
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, cx| {
                        pane.change_inspection_page(&b, Panel::Timeline, 0, Some(cursor), cx)
                    });
                }
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, cx| pane.choose(Panel::Logs, cx));
                }
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, cx| pane.choose(Panel::Timeline, cx));
                }
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, cx| pane.choose(Panel::Gpu, cx));
                }
                shared_commands::debug_command(
                    view,
                    &Some(b.clone()),
                    Panel::Gpu,
                    DebugCommand::GpuDraw { draw: 19 },
                    cx,
                );
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, cx| pane.choose(Panel::Timeline, cx));
                }
                shared_commands::toggle_tile_inspector(view, "a", cx);
                view.selection.publish_inspected("a");
                let a = shared_commands::inspection_target(view, cx).expect("target a");
                (a, b, cursor)
            })
        });
        cx.update(|_, cx| push_inspector_of(view, cx));
        result
    }

    #[test]
    fn closed_inspector_leaves_workspace_reaching_right_edge() {
        let (_view, cx, closed) = open_mounted_shell();
        // Option 1: a closed inspector leaves no rail; the workspace reaches
        // the window's right edge.
        assert!(
            cx.debug_bounds("shell-inspector-rail").is_none(),
            "no inspector rail while closed"
        );
        assert_eq!(
            closed.right(),
            px(1400.),
            "workspace reaches the right edge"
        );
    }

    #[test]
    fn ctrl_i_opens_inspector_as_overlay_without_guest_keys() {
        let (view, cx, closed) = open_mounted_shell();
        cx.simulate_keystrokes("ctrl-i");
        draw(cx);
        assert_eq!(
            cx.debug_bounds("shell-workspace").unwrap(),
            closed,
            "overlay inspector does not resize the workspace"
        );
        assert!(
            cx.debug_bounds("lotus-inspector-ready-a").is_some(),
            "inspector is ready for A"
        );
        assert!(
            cx.debug_bounds("inspector-view").is_some(),
            "view pop-up replaces the rail"
        );
        cx.simulate_keystrokes("z");
        cx.update(|_, cx| {
            assert!(
                view.read(cx).workspace.read(cx).held_keys().is_empty(),
                "guest key did not reach the worker while the inspector is open"
            )
        });
    }

    #[test]
    fn escape_closes_menu_then_inspector_and_restores_focus() {
        let (view, cx, _closed) = open_mounted_shell();
        cx.simulate_keystrokes("ctrl-i");
        draw(cx);
        let utility = cx
            .debug_bounds("inspector-utility")
            .expect("inspector utility button");
        cx.simulate_click(utility.center(), Modifiers::default());
        draw(cx);
        cx.update(|_, cx| {
            assert!(
                view.read(cx).shared_commands.menu.read(cx).is_open(),
                "utility menu opens"
            )
        });
        cx.simulate_keystrokes("escape");
        draw(cx);
        cx.update(|_, cx| {
            assert!(
                !view.read(cx).shared_commands.menu.read(cx).is_open(),
                "first Escape closes only the menu"
            );
            assert!(
                view.read(cx).preferences.read(cx).values().inspector_open,
                "inspector stays open after the menu closes"
            );
        });
        cx.simulate_keystrokes("escape");
        draw(cx);
        cx.update(|window, cx| {
            assert!(
                !view.read(cx).preferences.read(cx).values().inspector_open,
                "second Escape closes the inspector"
            );
            assert!(
                view.read(cx).focus.is_focused(window),
                "focus returns to the window root"
            );
        });
    }

    #[test]
    fn tile_inspector_opens_waiting_for_b_without_acting_on_old_target() {
        let (view, cx, closed) = open_mounted_shell();
        open_tile_inspector_b(&view, cx);
        assert_eq!(
            cx.debug_bounds("shell-workspace").unwrap(),
            closed,
            "tile inspector overlay does not resize the workspace"
        );
        assert!(
            cx.debug_bounds("shell-inspector-rail").is_none(),
            "no rail for the tile inspector"
        );
        assert!(
            cx.debug_bounds("lotus-inspector-waiting-b").is_some(),
            "inspector waits for B"
        );
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                assert!(
                    shared_commands::inspection_target(view, cx).is_none(),
                    "do not act on previous target data"
                );
            })
        });
    }

    #[test]
    fn inspection_offsets_are_per_target_and_per_panel() {
        let (view, cx, _closed) = open_mounted_shell();
        open_tile_inspector_b(&view, cx);
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.selection.publish_inspected("b"); // controller acknowledges the request
            })
        });
        cx.update(|_, cx| push_inspector_of(&view, cx));
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let target = shared_commands::inspection_target(view, cx);
                let b = target.clone().unwrap();
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, cx| pane.choose(Panel::Timeline, cx));
                }
                let cursor = u64::from(u32::MAX) + 20;
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, cx| {
                        pane.change_inspection_page(&b, Panel::Timeline, 0, Some(cursor), cx)
                    });
                }
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, cx| pane.choose(Panel::Logs, cx));
                }
                assert_eq!(
                    view.inspector
                        .read(cx)
                        .inspection_offset(Some(&b), Panel::Logs),
                    0,
                    "Logs has its own offset for B"
                );
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, cx| pane.choose(Panel::Timeline, cx));
                }
                assert_eq!(
                    view.inspector
                        .read(cx)
                        .inspection_offset(Some(&b), Panel::Timeline),
                    cursor,
                    "Timeline offset survives a Logs visit"
                );
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, cx| pane.choose(Panel::Gpu, cx));
                }
                shared_commands::debug_command(
                    view,
                    &Some(b.clone()),
                    Panel::Gpu,
                    DebugCommand::GpuDraw { draw: 19 },
                    cx,
                );
                assert_eq!(
                    view.inspector.read(cx).tab(),
                    Panel::Gpu,
                    "GPU panel chosen"
                );
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, cx| pane.choose(Panel::Timeline, cx));
                }
                shared_commands::toggle_tile_inspector(view, "a", cx);
                view.selection.publish_inspected("a");
                let a = shared_commands::inspection_target(view, cx).unwrap();
                assert!(
                    view.inspector
                        .read(cx)
                        .inspector_state()
                        .panel(&a, Panel::Gpu)
                        .is_none(),
                    "A has no GPU panel state from B's request"
                );
                assert_eq!(
                    view.inspector
                        .read(cx)
                        .inspection_offset(Some(&a), Panel::Timeline),
                    0,
                    "A's Timeline offset starts at zero"
                );
            })
        });
    }

    #[test]
    fn inspection_state_survives_tile_switches_and_frame_bumps() {
        let (view, cx, _closed) = open_mounted_shell();
        open_tile_inspector_b(&view, cx);
        let (a, b, cursor) = replay_offset_journey(&view, cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, cx| {
                        pane.change_inspection_page(&a, Panel::Timeline, 0, Some(128), cx)
                    });
                }
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, cx| {
                        pane.change_inspection_page(&b, Panel::Timeline, cursor, None, cx)
                    });
                }
                shared_commands::toggle_tile_inspector(view, "b", cx);
                view.selection.publish_inspected("b");
                assert_eq!(
                    view.inspector
                        .read(cx)
                        .inspection_offset(Some(&b), Panel::Timeline),
                    cursor,
                    "B's cursor survives the tile switch back"
                );
                {
                    let mut sessions = view.host.sessions.to_vec();
                    sessions[1].telemetry.frames += 1;
                    set_host_sessions(view, sessions);
                }
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, _| {
                        let sessions = pane.input_sessions().to_vec();
                        pane.inspector_state_mut().retain(&sessions)
                    });
                }
                assert_eq!(
                    view.inspector
                        .read(cx)
                        .inspection_offset(Some(&b), Panel::Timeline),
                    cursor,
                    "B's cursor survives a frame bump"
                );
                assert_eq!(
                    view.inspector
                        .read(cx)
                        .inspector_state()
                        .panel(&b, Panel::Gpu)
                        .unwrap()
                        .selected_draw,
                    Some(19),
                    "B's GPU draw selection survives"
                );
            })
        });
    }

    /// Journey phase: page A/B offsets, install B's result surface, and
    /// confirm an ordinary poll retains it.
    fn surface_retention_journey(
        view: &gpui::Entity<LotusWindow>,
        cx: &mut VisualTestContext,
        a: &SessionTarget,
        b: &SessionTarget,
        cursor: u64,
    ) {
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, cx| {
                        pane.change_inspection_page(a, Panel::Timeline, 0, Some(128), cx)
                    });
                }
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, cx| {
                        pane.change_inspection_page(b, Panel::Timeline, cursor, None, cx)
                    });
                }
                shared_commands::toggle_tile_inspector(view, "b", cx);
                view.selection.publish_inspected("b");
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, cx| pane.choose(Panel::Cpu, cx));
                }
                let snapshot = InspectionSnapshot {
                    target: Some(b.clone()),
                    panel: Panel::Result,
                    offset: None,
                    cpu: Default::default(),
                    view: Arc::new(inspection::Inspection::from_value(
                        &serde_json::json!({"old": 1}),
                        Panel::Result,
                    )),
                };
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, cx| {
                        pane.set_inspection(Some(snapshot.clone()), cx)
                    });
                }
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, _| {
                        pane.set_surface_for_test(
                            b.clone(),
                            Arc::new(gpui::RenderImage::new(vec![Frame::new(RgbaImage::new(
                                1, 1,
                            ))])),
                        )
                    });
                }
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, cx| pane.set_inspection(Some(snapshot), cx));
                }
                assert!(
                    view.inspector.read(cx).has_surface(),
                    "ordinary poll retains the same result image"
                );
            })
        });
    }

    /// Replacement phase: a different result drops the surface, then B's
    /// epoch bump evicts its panel state, offset, inspection and image
    /// while A's offset survives.
    fn surface_replacement_evicts_epoch(
        view: &gpui::Entity<LotusWindow>,
        cx: &mut VisualTestContext,
        a: &SessionTarget,
        b: &SessionTarget,
    ) {
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let replacement = InspectionSnapshot {
                    target: Some(b.clone()),
                    panel: Panel::Result,
                    offset: None,
                    cpu: Default::default(),
                    view: Arc::new(inspection::Inspection::from_value(
                        &serde_json::json!({"new": 2}),
                        Panel::Result,
                    )),
                };
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, cx| pane.set_inspection(Some(replacement), cx));
                }
                assert!(
                    !view.inspector.read(cx).has_surface(),
                    "a different command result cannot inherit the image"
                );
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, _| {
                        pane.set_surface_for_test(
                            b.clone(),
                            Arc::new(gpui::RenderImage::new(vec![Frame::new(RgbaImage::new(
                                1, 1,
                            ))])),
                        )
                    });
                }
                {
                    let mut sessions = view.host.sessions.to_vec();
                    sessions[1].telemetry.epoch += 1;
                    set_host_sessions(view, sessions);
                }
                {
                    let pane = view.inspector.clone();
                    let sessions = view.host.sessions.clone();
                    pane.update(cx, |pane, cx| {
                        pane.inspector_state_mut().retain(&sessions);
                        pane.retain_current_inspection(cx);
                    });
                }
                let new_b = shared_commands::inspection_target(view, cx).unwrap();
                assert!(
                    view.inspector
                        .read(cx)
                        .inspector_state()
                        .panel(b, Panel::Gpu)
                        .is_none(),
                    "old epoch GPU state evicted"
                );
                assert!(
                    view.inspector
                        .read(cx)
                        .inspector_state()
                        .panel(&new_b, Panel::Gpu)
                        .is_none(),
                    "new epoch starts without GPU state"
                );
                assert_eq!(
                    view.inspector
                        .read(cx)
                        .inspection_offset(Some(b), Panel::Timeline),
                    0,
                    "old epoch offset evicted"
                );
                assert_eq!(
                    view.inspector
                        .read(cx)
                        .inspection_offset(Some(&new_b), Panel::Timeline),
                    0,
                    "new epoch offset starts at zero"
                );
                assert_eq!(
                    view.inspector
                        .read(cx)
                        .inspection_offset(Some(a), Panel::Timeline),
                    128,
                    "A's offset survives B's epoch change"
                );
                assert!(
                    view.inspector.read(cx).snapshot().is_none(),
                    "old epoch inspection dropped"
                );
                assert!(
                    !view.inspector.read(cx).has_surface(),
                    "old epoch image is evicted"
                );
            })
        });
    }

    #[test]
    fn surface_image_is_retained_replaced_and_evicted_by_epoch() {
        let (view, cx, _closed) = open_mounted_shell();
        open_tile_inspector_b(&view, cx);
        let (a, b, cursor) = replay_offset_journey(&view, cx);
        surface_retention_journey(&view, cx, &a, &b, cursor);
        surface_replacement_evicts_epoch(&view, cx, &a, &b);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                shared_commands::debug_command(
                    view,
                    &Some(b.clone()),
                    Panel::Result,
                    DebugCommand::Registers { core: 0 },
                    cx,
                );
                assert_eq!(
                    view.inspector.read(cx).tab(),
                    Panel::Cpu,
                    "old epoch action rejected"
                );
                set_host_control(view, false);
                shared_commands::debug_command(
                    view,
                    &shared_commands::inspection_target(view, cx),
                    Panel::Cpu,
                    DebugCommand::Registers { core: 0 },
                    cx,
                );
                assert_eq!(
                    view.inspector.read(cx).tab(),
                    Panel::Cpu,
                    "contextual read keeps its panel"
                );
                set_host_control(view, true);
                shared_commands::debug_command(
                    view,
                    &shared_commands::inspection_target(view, cx),
                    Panel::Result,
                    DebugCommand::Registers { core: 0 },
                    cx,
                );
                assert_eq!(
                    view.inspector.read(cx).tab(),
                    Panel::Result,
                    "current target can act"
                );
            })
        });
    }

    #[test]
    fn pinning_docks_inspector_overlay_at_narrow_width_and_restores() {
        let (view, cx, closed) = open_mounted_shell();
        open_tile_inspector_b(&view, cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                {
                    let pane = view.inspector.clone();
                    pane.update(cx, |pane, cx| pane.choose(Panel::Cpu, cx));
                }
                view.preferences.update(cx, |prefs, cx| {
                    prefs.mutate(cx, |store| store.ui.inspector_pinned = true)
                });
                cx.notify();
            })
        });
        draw(cx);
        let docked = cx.debug_bounds("shell-workspace").unwrap();
        assert_eq!(
            docked.size.width,
            closed.size.width - px(420.),
            "docked inspector takes 420 px from the workspace"
        );
        cx.simulate_resize(size(px(750.), px(900.)));
        draw(cx);
        cx.update(|_, cx| {
            assert!(
                view.read(cx).preferences.read(cx).ui().inspector_pinned,
                "pin survives the narrow resize"
            );
            assert_eq!(
                view.read(cx)
                    .shell
                    .measured_plan()
                    .expect("measured plan")
                    .presentation,
                silvestris::core::layout::Presentation::Overlay,
                "narrow width presents the inspector as overlay"
            );
        });
        cx.simulate_resize(size(px(1400.), px(900.)));
        draw(cx);
        assert_eq!(
            cx.debug_bounds("shell-workspace").unwrap(),
            docked,
            "wide width restores the docked geometry"
        );
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.preferences.update(cx, |prefs, cx| {
                    prefs.mutate(cx, |store| store.ui.inspector_pinned = false)
                });
                cx.notify();
            })
        });
        draw(cx);
        assert_eq!(
            cx.debug_bounds("shell-workspace").unwrap(),
            closed,
            "unpinning restores the closed geometry"
        );
    }

    #[test]
    fn click_inside_workspace_clears_tile_inspector_and_input() {
        let (view, cx, closed) = open_mounted_shell();
        open_tile_inspector_b(&view, cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.preferences.update(cx, |prefs, cx| {
                    prefs.mutate(cx, |store| store.ui.inspector_pinned = true)
                });
                cx.notify();
            })
        });
        draw(cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.preferences.update(cx, |prefs, cx| {
                    prefs.mutate(cx, |store| store.ui.inspector_pinned = false)
                });
                cx.notify();
            })
        });
        draw(cx);
        let hit = point(closed.left() + px(10.), closed.center().y);
        cx.simulate_click(hit, Modifiers::default());
        draw(cx);
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert!(
                !view.preferences.read(cx).values().inspector_open,
                "inspector closed by the workspace click"
            );
            assert!(
                view.shell.inspect_tile().is_none(),
                "tile inspector cleared"
            );
            assert_eq!(
                view.navigation.read(cx).selected(),
                "a",
                "selection stays A"
            );
            assert!(
                matches!(
                    view.workspace.read(cx).acknowledged().layout,
                    Layout::Split { .. }
                ),
                "split layout kept"
            );
            assert!(
                view.workspace.read(cx).held_keys().is_empty(),
                "no guest keys held"
            );
        });
    }

    #[test]
    fn theme_switch_preserves_layout_selection_and_rows() {
        let (view, cx, closed) = open_mounted_shell();
        let before = cx.update(|_, cx| {
            let view = view.read(cx);
            (
                view.navigation.read(cx).selected().to_string(),
                view.selection.inspected().to_string(),
                view.workspace.read(cx).acknowledged().clone(),
                view.inspector.read(cx).tab(),
                view.navigation
                    .read(cx)
                    .list_entity()
                    .read(cx)
                    .state()
                    .rows()
                    .to_vec(),
                view.preferences.read(cx).values().clone(),
            )
        });
        for id in silvestris::ThemeId::ALL {
            cx.update(|_, cx| {
                view.update(cx, |view, cx| {
                    view.preferences
                        .update(cx, |prefs, cx| prefs.set_theme(cx, id))
                })
            });
            draw(cx);
            let bounds = cx.debug_bounds("shell-workspace").unwrap();
            let toolbar = cx.debug_bounds("silvestris-toolbar-band").unwrap();
            let status = cx.debug_bounds("lotus-status").unwrap();
            assert_eq!(
                (bounds.left(), bounds.size.width),
                (closed.left(), closed.size.width),
                "theme {id:?} keeps the workspace column"
            );
            assert_eq!(
                bounds.top(),
                toolbar.bottom(),
                "theme {id:?} keeps the workspace below the toolbar"
            );
            assert_eq!(
                bounds.bottom(),
                status.top(),
                "theme {id:?} keeps the workspace above the status bar"
            );
            cx.update(|_, cx| {
                let view = view.read(cx);
                assert_eq!(
                    (
                        view.navigation.read(cx).selected().to_string(),
                        view.selection.inspected().to_string(),
                        view.workspace.read(cx).acknowledged().clone(),
                        view.inspector.read(cx).tab(),
                        view.navigation
                            .read(cx)
                            .list_entity()
                            .read(cx)
                            .state()
                            .rows()
                            .to_vec(),
                        view.preferences.read(cx).values().clone()
                    ),
                    before,
                    "theme {id:?} preserves selection, layout and rows"
                );
            });
        }
    }
}
