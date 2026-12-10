//! #131/#132/#138: one measured shell for single and split workspaces.
//! Controller inspection remains explicit per tile, otherwise follows selection.
//! Every function takes the owners it acts on and the facts it needs, never the
//! composition root.
use super::div;
use super::gauges;
use super::host_view::HostView;
use super::icon_button;
use super::px;
use super::section_label;
use super::session_tree;
use super::shared_commands::selected_summary;
use super::shared_commands::split;
use super::status_value;
use super::theme;
use super::tile_message;
use super::AnyElement;
use super::Icon;
use super::Metrics;
use super::Pane;
use super::Plan;
use super::SessionSummary;
use super::SharedString;
use super::Tone;
use super::Window;

use crate::desktop_controller::ControllerHandle;
use crate::desktop_preferences::DesktopPreferences;
use crate::inspector::InspectorPane;
use crate::lotus_window::selection::Selection;
use crate::navigation_pane::NavigationPane;
use crate::workspace_pane::WorkspacePane;

use super::shared_helpers::DIVIDER_WIDTH;
use super::shell_layout::ShellInputs;
use super::shell_layout::ShellLayout;
use gpui::prelude::FluentBuilder;
use gpui::App;
use gpui::Entity;
use lotus_session::supervisor::SessionKind;
use lotus_session::workspace::Layout;
use silvestris::core::layout::InspectorPreference;
use silvestris::core::layout::SidebarPreference;

use gpui::ClickEvent;
use gpui::Div;
use gpui::FocusHandle;
use gpui::InteractiveElement;
use gpui::IntoElement;
use gpui::MouseButton;
use gpui::MouseDownEvent;
use gpui::MouseMoveEvent;
use gpui::MouseUpEvent;
use gpui::ParentElement;
use gpui::Stateful;
use gpui::Styled;
use silvestris::command::CommandRegistry;

pub(super) const TELEMETRY_DETAILS_HEIGHT: f32 = 64.0;

/// One boxed pointer listener.
type PointerListener<E> = Box<dyn Fn(&E, &mut Window, &mut App)>;

/// The root's pointer listeners, created where the window context exists.
pub(super) struct RootListeners {
    pub(super) on_mouse_down: PointerListener<MouseDownEvent>,
    pub(super) on_mouse_move: PointerListener<MouseMoveEvent>,
    pub(super) on_mouse_up: PointerListener<MouseUpEvent>,
    pub(super) on_mouse_up_out: PointerListener<MouseUpEvent>,
}

/// The inspector's target and title for one frame.
pub(super) fn inspector_target_and_title(
    shell: &ShellLayout,
    workspace: &WorkspacePane,
    host: &HostView,
    navigation: &NavigationPane,
) -> (String, String) {
    let target = shared_inspector_target(shell, workspace, host, navigation).unwrap_or_default();
    let title = inspector_title(host, &target);
    (target, title)
}

/// The measured shell content from its built columns.
pub(super) fn shell_content(
    sidebar: AnyElement,
    workspace: AnyElement,
    inspector: Option<AnyElement>,
    title: String,
) -> silvestris::shell::ShellContent {
    silvestris::shell::ShellContent {
        sidebar,
        sidebar_rail: gpui::Empty.into_any_element(),
        workspace,
        inspector,
        inspector_title: title.into(),
        inspector_rail: None,
    }
}

/// The window root: content, the deferred menu overlay and the pointer
/// listeners, inside the command scope.
pub(super) fn render_root(
    content: AnyElement,
    menu_overlay: Option<AnyElement>,
    dragging: bool,
    focus: &FocusHandle,
    registry: Entity<CommandRegistry>,
    theme: theme::Palette,
    listeners: RootListeners,
) -> AnyElement {
    let RootListeners {
        on_mouse_down,
        on_mouse_move,
        on_mouse_up,
        on_mouse_up_out,
    } = listeners;
    let root = div()
        .id("lotus")
        .relative()
        .flex()
        .size_full()
        .overflow_hidden()
        // No background here: this root wraps the whole WindowFrame, and on
        // Linux the frame reserves a transparent client-decoration band for
        // its drawn shadow. An opaque fill at this level paints that band.
        .text_color(theme.text)
        .font_family(theme.font)
        .text_size(px(theme.ui_size))
        .track_focus(focus)
        .when(dragging, |root| root.cursor_col_resize())
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            on_mouse_down(event, window, cx)
        })
        .on_mouse_move(move |event, window, cx| on_mouse_move(event, window, cx))
        .on_mouse_up(MouseButton::Left, move |event, window, cx| {
            on_mouse_up(event, window, cx)
        })
        .on_mouse_up_out(MouseButton::Left, move |event, window, cx| {
            on_mouse_up_out(event, window, cx)
        })
        .child(content)
        // Silvestris menus.md: mount once as a priority-1 deferred overlay.
        .children(menu_overlay);
    // Silvestris commands.md: registry shortcuts dispatch at this responder
    // boundary, ahead of the root's key_down (and so guest input).
    silvestris::command::CommandScope::new(
        "lotus-commands",
        super::shared_commands::COMMAND_CONTEXT,
        registry,
    )
    .child(root)
    .into_any_element()
}

pub(super) fn workspace_button(
    id: impl Into<SharedString>,
    label: &'static str,
    tone: Tone,
    enabled: bool,
) -> silvestris::controls::Button {
    small_button_helper(id, label, tone, enabled).size(silvestris::controls::ControlSize::Regular)
}

/// The inspector pane at the measured width. Only the docked
/// presentation mounts the resize divider.
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "docked and active are independent shell facts; an enum would couple them"
)]
pub(super) fn render_inspector(
    inspector: &mut Entity<InspectorPane>,
    width: f32,
    docked: bool,
    active: bool,
    cx: &mut App,
    on_divider_drag: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    inspector.update(cx, |pane, _| pane.set_layout(width, docked));
    if docked {
        div()
            .relative()
            .child(inspector.clone())
            .child(divider(Pane::Inspector, active, cx, on_divider_drag))
            .into_any_element()
    } else {
        inspector.clone().into_any_element()
    }
}

/// A pane edge that resizes on drag. Lives inside the pane so the centre
/// column's hitboxes (including the touch screen) never overlap it.
pub(super) fn divider(
    pane: Pane,
    active: bool,
    cx: &App,
    on_mouse_down: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let theme = theme::palette(cx);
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
        .on_mouse_down(MouseButton::Left, on_mouse_down)
}

pub(super) fn render_sidebar(
    navigation: &Entity<NavigationPane>,
    host: &HostView,
    plan: &Plan,
    on_new_session: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    controllers: AnyElement,
    cx: &App,
) -> AnyElement {
    let theme = theme::palette(cx);
    let Some(width) = plan.sessions else {
        return gpui::Empty.into_any_element();
    };
    let list = div()
        .flex_1()
        .min_h_0()
        .child(navigation.read(cx).list_entity())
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
                .when(host.control, |row| {
                    row.child(
                        icon_button("new-session", Icon::Plus, "New session")
                            .on_click(on_new_session),
                    )
                }),
        )
        .child(list)
        .child(controllers)
        .children({
            let menu: Option<gpui::Empty> = None;
            menu
        })
        .into_any_element()
}

/// Connected controllers (lotus#62): which session each drives, assign/unassign
/// against the selected session, and "Identify" to find a physical pad by
/// pressing a button. Assignment follows running session identity, never
/// selection or focus.
pub(super) fn render_controllers(
    host: &HostView,
    selected: &str,
    on_identify: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_assign: impl Fn(lotus_input::DeviceId, Option<String>, lotus_input::router::AssignMode, &mut App)
        + Clone
        + 'static,
    cx: &App,
) -> impl IntoElement {
    let theme = theme::palette(cx);
    let listing = &host.controllers;
    let selected = host
        .sessions
        .iter()
        .any(|s| s.info.id == selected)
        .then(|| selected.to_string());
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
                            .on_click(on_identify)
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
            pad,
            listing,
            &host.sessions,
            host.control,
            &selected,
            occupant,
            theme,
            on_assign.clone(),
            cx,
        ));
    }
    for entry in &listing.remembered {
        section = section.child(div().truncate().text_color(theme.text_muted).child(format!(
            "{} disconnected; was on {}",
            entry.name,
            session_tree::session_name(&host.sessions, &entry.session)
        )));
    }
    section
}

/// One controller pad row in the Controllers section.
#[expect(
    clippy::too_many_arguments,
    reason = "one argument per fact the row shows; bundling them is the banned context struct"
)]
fn controller_row(
    pad: &lotus_input::router::PadStatus,
    listing: &crate::input_routing::Controllers,
    sessions: &[SessionSummary],
    control: bool,
    selected: &Option<String>,
    occupant: Option<lotus_input::DeviceId>,
    theme: theme::Palette,
    on_assign: impl Fn(lotus_input::DeviceId, Option<String>, lotus_input::router::AssignMode, &mut App)
        + Clone
        + 'static,
    cx: &App,
) -> Stateful<Div> {
    let device = pad.id;
    let identified = listing.identified == Some(device);
    let target = match &pad.session {
        Some(session) => session_tree::session_name(sessions, session),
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
    if let Some(session) = selected.clone().filter(|_| control && !on_selected) {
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
        let assign = on_assign.clone();
        row = row.child(
            small_button_helper(format!("assign-{device}"), label, Tone::Plain, true)
                .on_click(move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    assign(device, Some(session.clone()), mode, cx);
                })
                .tooltip(tip),
        );
    }
    if pad.session.is_some() && control {
        row = row.child(
            small_button_helper(format!("unassign-{device}"), "Unassign", Tone::Plain, true)
                .on_click(move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    on_assign(
                        device,
                        None,
                        lotus_input::router::AssignMode::KeepExisting,
                        cx,
                    );
                }),
        );
    }
    row
}

/// The mounted shared workspace. Console entities, drags and dividers all
/// live here; this function only sizes the stage and captures the public
/// revision before a divider gesture.
#[expect(
    clippy::too_many_arguments,
    reason = "one argument per owner the stage renders; bundling them is the banned context struct"
)]
pub(super) fn render_workspace(
    workspace: &mut Entity<WorkspacePane>,
    navigation: &Entity<NavigationPane>,
    host: &HostView,
    gauges_expanded: bool,
    plan: &Plan,
    window: &mut Window,
    error_banner: Option<AnyElement>,
    cx: &mut App,
) -> AnyElement {
    let tiled = workspace.update(cx, |pane, cx| pane.tiled_workspace(window, cx));
    // A single console keeps the shell's expandable telemetry panel; a split
    // gives each console its own gauge edge instead.
    let split = split(workspace.read(cx));
    let loaded = selected_summary(navigation.read(cx), &host.sessions)
        .filter(|summary| summary.info.asset.is_some() && !split)
        .cloned();
    let gauges = loaded
        .filter(|_| gauges_expanded)
        .map(|summary| render_telemetry_details(&summary, cx));
    let begin = workspace.clone();
    let finish = workspace.clone();
    let theme = theme::palette(cx);
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(plan.main.max(0.0)))
        // The workspace under the window chrome is the content surface.
        // It lives inside the frame, not on the window root.
        .bg(theme.content)
        .min_w_0()
        .h_full()
        .children(error_banner)
        .child(
            div()
                .flex_1()
                .min_h_0()
                // Capture the public revision on pointer-down. The
                // framework divider drag only knows its own revision.
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    begin.update(cx, |pane, cx| {
                        crate::workspace_pane::begin_console_gesture(
                            pane,
                            crate::workspace_bridge::GestureKind::Divider,
                            cx,
                        );
                    });
                })
                .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                    finish.update(cx, |pane, cx| {
                        crate::workspace_pane::finish_console_gesture(
                            pane,
                            crate::workspace_bridge::GestureKind::Divider,
                            cx,
                        );
                    });
                })
                .child(tiled),
        )
        .children(gauges)
        .into_any_element()
}

/// Stage presentation inside the workspace pane before a reconcile
/// can create console entities: the provider may not borrow the
/// window to ask. The shared workspace reports from console paint
/// observations in `poll`; a stale drag gesture clears here.
#[expect(
    clippy::too_many_arguments,
    reason = "one argument per owner the staging reaches; bundling them is the banned context struct"
)]
pub(super) fn stage_workspace(
    workspace: &mut Entity<WorkspacePane>,
    navigation: &mut Entity<NavigationPane>,
    host: &HostView,
    selection: &Selection,
    shell: &ShellLayout,
    preferences: &Entity<DesktopPreferences>,
    controller: Option<&ControllerHandle>,
    empty: Option<AnyElement>,
    window: &mut Window,
    cx: &mut App,
) {
    super::shared_navigation::push_workspace_input(
        workspace,
        host,
        navigation,
        selection,
        shell,
        preferences,
        controller,
        cx,
    );
    workspace.update(cx, |pane, cx| {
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
    let input = super::shared_navigation::navigation_input(host, workspace.read(cx));
    navigation.update(cx, |pane, _| pane.set_input(input));
    if !cx.has_active_drag() {
        // A drag released outside every drop target, or cancelled.
        workspace.update(cx, |pane, _| pane.clear_sidebar_drag());
    }
}

/// Lotus's own empty workspace: the framework never invents a session.
pub(super) fn render_empty_workspace(
    host: &HostView,
    create: impl Fn(SessionKind, Option<String>, &mut App) + Clone + 'static,
) -> AnyElement {
    let mut state = silvestris::controls::Notice::new("No sessions",
        "A primary session keeps a persistent SD card. A secondary is a disposable copy, discarded when it stops.".to_string(),
    );
    if host.control {
        let fresh = session_tree::next_card_name(&host.cards);
        let primary = host.cards.first().cloned().unwrap_or(fresh);
        let primary_create = create.clone();
        let primary_card = primary.clone();
        let secondary_create = create;
        state = state.child(
            div()
                .flex()
                .gap_2()
                .mt_2()
                .child(
                    workspace_button("empty-primary", "New primary", Tone::Primary, true).on_click(
                        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                            primary_create(
                                SessionKind::Primary {
                                    card: primary_card.clone(),
                                },
                                None,
                                cx,
                            );
                        },
                    ),
                )
                .child(
                    workspace_button("empty-secondary", "New secondary", Tone::Plain, true)
                        .on_click(move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                            secondary_create(SessionKind::Secondary { parent: None }, None, cx);
                        }),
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

/// Persist a scale the framework applied outside the Settings section
/// (View menu, keyboard chord). The pending document is replaced, so an
/// earlier value cannot be written after this one.
pub(super) fn adopt_runtime_scale(preferences: &Entity<DesktopPreferences>, cx: &mut App) {
    let current = silvestris::scaling::preferences(cx);
    if preferences.read(cx).ui().scale == current {
        return;
    }
    preferences.update(cx, |prefs, cx| {
        prefs.mutate(cx, |store| store.ui.scale = current);
    });
}

pub(super) fn shared_inspector_target(
    shell: &ShellLayout,
    workspace: &WorkspacePane,
    host: &HostView,
    navigation: &NavigationPane,
) -> Option<String> {
    let explicit = shell.inspect_tile().filter(|id| {
        matches!(workspace.acknowledged().layout, Layout::Split { .. })
            && workspace.acknowledged().layout.visible().contains(id)
            && host.sessions.iter().any(|s| s.info.id == *id)
    });
    explicit.map(str::to_string).or_else(|| {
        let selected = navigation.selected().to_string();
        host.sessions
            .iter()
            .any(|s| s.info.id == selected)
            .then_some(selected)
    })
}

/// The inspector's title: what it inspects, or the plain name.
pub(super) fn inspector_title(host: &HostView, target: &str) -> String {
    if target.is_empty() {
        "Inspector".to_string()
    } else {
        format!(
            "{} {}",
            session_tree::session_name(&host.sessions, target),
            session_tree::short_id(target)
        )
    }
}

/// The inspector body for `target`; a target the controller has not
/// acknowledged yet shows a waiting message instead of stale data.
pub(super) fn inspector_content(
    inspector: &mut Entity<InspectorPane>,
    width: f32,
    target: &str,
    inspected: &str,
    active: bool,
    on_divider_drag: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    cx: &mut App,
) -> AnyElement {
    let ready = !target.is_empty() && target == inspected;
    let selector = format!(
        "lotus-inspector-{}-{target}",
        if ready { "ready" } else { "waiting" }
    );
    let content = if ready {
        render_inspector(inspector, width, false, active, cx, on_divider_drag).into_any_element()
    } else {
        tile_message(
            theme::palette(cx),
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
}

pub(super) fn sidebar_preference(preferences: &DesktopPreferences) -> SidebarPreference {
    let values = preferences.values();
    SidebarPreference {
        expanded: values.sessions_open,
        width: values.sessions_width,
    }
}

pub(super) fn inspector_preference(preferences: &DesktopPreferences) -> InspectorPreference {
    let values = preferences.values();
    InspectorPreference {
        visible: values.inspector_open,
        pinned: preferences.ui().inspector_pinned,
        width: values.inspector_width,
    }
}

/// Measurement inputs for `ShellLayout::plan`: event handlers get
/// exactly the spans the last draw measured, invalidated by a scale
/// revision or width change.
pub(super) fn shell_inputs(
    preferences: &DesktopPreferences,
    window: &Window,
    cx: &App,
) -> ShellInputs {
    ShellInputs {
        scale_revision: silvestris::scaling::effective(cx).revision(),
        viewport_width: f32::from(window.viewport_size().width),
        sidebar: sidebar_preference(preferences),
        inspector: inspector_preference(preferences),
    }
}

/// The sidebar column with its controllers section for one measured frame.
pub(super) fn measured_sidebar(
    navigation: &mut Entity<NavigationPane>,
    host: &HostView,
    plan: &Plan,
    on_identify: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_assign: impl Fn(lotus_input::DeviceId, Option<String>, lotus_input::router::AssignMode, &mut App)
        + Clone
        + 'static,
    on_new_session: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &mut App,
) -> AnyElement {
    let selected = navigation.read(cx).selected().to_string();
    let controllers =
        render_controllers(host, &selected, on_identify, on_assign, cx).into_any_element();
    sidebar_element(navigation, host, plan, on_new_session, controllers, cx)
}

/// The sidebar column (or nothing when collapsed), wrapped as the
/// navigation pane's drop target.
pub(super) fn sidebar_element(
    navigation: &mut Entity<NavigationPane>,
    host: &HostView,
    plan: &Plan,
    on_new_session: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    controllers: AnyElement,
    cx: &mut App,
) -> AnyElement {
    if plan.sessions.is_none() {
        return gpui::Empty.into_any_element();
    }
    let sidebar = render_sidebar(navigation, host, plan, on_new_session, controllers, cx);
    navigation.update(cx, |pane, cx| pane.render_drop_sidebar(sidebar, cx))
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
    use crate::layout::PaneState;
    use crate::lotus_window::shared_commands;
    use crate::lotus_window::shared_navigation;
    use crate::lotus_window::shell_layout::ShellChange;
    use crate::lotus_window::test_preview;
    use crate::lotus_window::LotusWindow;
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
    use std::sync::Arc;
    use std::time::Duration;

    fn toggle_tile_inspector(
        view: &mut LotusWindow,
        session: &str,
        cx: &mut gpui::Context<'_, LotusWindow>,
    ) {
        view.pane_targets().toggle_tile_inspector(session, cx);
    }

    fn debug_command(
        view: &mut LotusWindow,
        target: &Option<SessionTarget>,
        panel: Panel,
        command: DebugCommand,
        cx: &mut gpui::Context<'_, LotusWindow>,
    ) {
        view.debug_command(target.as_ref(), panel, command, cx);
    }

    fn inspection_target(view: &LotusWindow, cx: &App) -> Option<SessionTarget> {
        shared_commands::inspection_target(
            &view.shell,
            view.workspace.read(cx),
            &view.host,
            view.navigation.read(cx),
            &view.selection,
        )
    }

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
        view: &Entity<LotusWindow>,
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
                view.pane_targets().set_pane(Pane::Inspector, state, cx);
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
    fn drag_sessions_divider(view: &Entity<LotusWindow>, cx: &mut VisualTestContext, x: f32) {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                let start_width =
                    shared_commands::pane_state(view.preferences.read(cx), Pane::Sessions).width;
                view.shell.begin_drag(Pane::Sessions, start_width);
                let inputs = shell_inputs(view.preferences.read(cx), window, cx);
                let plan = view.shell.plan(&inputs);
                if let ShellChange::Live(pane, state) =
                    view.shell
                        .drag_to(x, f32::from(window.viewport_size().width), &plan, |value| {
                            crate::ui_scale::baseline_length(value, cx)
                        })
                {
                    view.pane_targets().set_pane(pane, state, cx);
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
                    shared_commands::pane_state(view.preferences.read(cx), Pane::Sessions).width,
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
                let inputs = shell_inputs(view.preferences.read(cx), window, cx);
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
                    view.pane_targets().set_pane(pane, state, cx);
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
        Entity<LotusWindow>,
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
            let input = shared_navigation::navigation_input(&view.host, view.workspace.read(cx));
            view.navigation
                .update(cx, |pane, cx| pane.sync_sources(input, cx));
            view
        });
        cx.update(|_, cx| push_inspector_of(&view, cx));
        cx.simulate_resize(size(px(1400.), px(900.)));
        draw(cx);
        let closed = cx.debug_bounds("shell-workspace").unwrap();
        (view, cx, closed)
    }

    fn open_tile_inspector_b(view: &Entity<LotusWindow>, cx: &mut VisualTestContext) {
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
                toggle_tile_inspector(view, "b", cx);
                cx.notify();
            })
        });
        draw(cx);
    }

    /// Replay the offset journey without asserts: B's Timeline cursor is
    /// paging at u32::MAX + 20, a GPU draw was requested, selection is on A.
    /// Returns (a target, b target, cursor).
    fn replay_offset_journey(
        view: &Entity<LotusWindow>,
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
                let b = inspection_target(view, cx).expect("target b");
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
                debug_command(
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
                toggle_tile_inspector(view, "a", cx);
                view.selection.publish_inspected("a");
                let a = inspection_target(view, cx).expect("target a");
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
                    inspection_target(view, cx).is_none(),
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
                let target = inspection_target(view, cx);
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
                debug_command(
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
                toggle_tile_inspector(view, "a", cx);
                view.selection.publish_inspected("a");
                let a = inspection_target(view, cx).unwrap();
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
                toggle_tile_inspector(view, "b", cx);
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
        view: &Entity<LotusWindow>,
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
                toggle_tile_inspector(view, "b", cx);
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
        view: &Entity<LotusWindow>,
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
                let new_b = inspection_target(view, cx).unwrap();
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
                debug_command(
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
                debug_command(
                    view,
                    &inspection_target(view, cx),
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
                debug_command(
                    view,
                    &inspection_target(view, cx),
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
