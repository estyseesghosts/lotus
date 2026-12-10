//! The main window's frame: window chrome, the measured shell and the
//! pointer drags. `ShellRoot` is the capability the frame re-enters for
//! operations that need the root's own context; `ShellFrame` borrows the
//! owners one frame renders. Nothing here names the composition root.

use std::sync::Arc;

use gpui::div;
use gpui::AnyElement;
use gpui::App;
use gpui::ClickEvent;
use gpui::Context;
use gpui::Entity;
use gpui::FocusHandle;
use gpui::IntoElement;
use gpui::MouseDownEvent;
use gpui::MouseMoveEvent;
use gpui::MouseUpEvent;
use gpui::ParentElement;
use gpui::Styled;
use gpui::Window;
use lotus_session::workspace::Layout;
use silvestris::core::layout::InspectorPreference;
use silvestris::core::layout::ShellPlan;
use silvestris::core::layout::SidebarPreference;
use silvestris::shell::ShellContent;

use crate::desktop_controller::Command;
use crate::desktop_controller::ControllerHandle;
use crate::desktop_preferences::DesktopPreferences;
use crate::inspector::InspectorPane;
use crate::layout::Pane;
use crate::layout::PaneState;
use crate::lotus_window::host_view::HostView;
use crate::lotus_window::pane_targets::PaneTargets;
use crate::lotus_window::selection::Selection;
use crate::lotus_window::shared_commands::PreferenceSnapshot;
use crate::lotus_window::shared_commands::SharedCommands;
use crate::lotus_window::shell_layout::ShellChange;
use crate::lotus_window::shell_layout::ShellLayout;
use crate::lotus_window::shell_view;
use crate::lotus_window::status_model::StatusModel;
use crate::navigation_pane::NavigationPane;
use crate::workspace_pane::WorkspacePane;

/// The owners one frame renders, borrowed together.
pub(super) struct ShellFrame<'a> {
    pub(super) shared_commands: &'a mut SharedCommands,
    pub(super) workspace: &'a mut Entity<WorkspacePane>,
    pub(super) navigation: &'a mut Entity<NavigationPane>,
    pub(super) host: &'a Arc<HostView>,
    pub(super) selection: &'a Selection,
    pub(super) shell: &'a mut ShellLayout,
    pub(super) preferences: &'a Entity<DesktopPreferences>,
    pub(super) inspector: &'a mut Entity<InspectorPane>,
    pub(super) status: &'a mut StatusModel,
    pub(super) snapshot: &'a mut PreferenceSnapshot,
    pub(super) controller: Option<&'a ControllerHandle>,
    pub(super) focus: FocusHandle,
}

impl ShellFrame<'_> {
    fn panes(&mut self) -> PaneTargets<'_> {
        PaneTargets {
            preferences: self.preferences,
            workspace: self.workspace,
            inspector: self.inspector,
            shell: self.shell,
            controller: self.controller,
            status: self.status,
            snapshot: self.snapshot,
        }
    }
}

/// The operations the frame asks the root to perform.
pub(super) trait ShellRoot: 'static + Sized {
    /// Borrow the owners one frame renders.
    fn frame(&mut self) -> ShellFrame<'_>;
    /// Send a controller command, reporting a busy queue.
    fn send_command(&mut self, command: Command);
    /// Assign, unassign or replace a controller.
    fn assign_controller(
        &mut self,
        device: lotus_input::DeviceId,
        session: &Option<String>,
        mode: lotus_input::router::AssignMode,
    );
    /// Open the new-session menu.
    fn open_new_session_menu(
        &mut self,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    );
    /// Start an inspector divider drag.
    fn begin_inspector_divider(&mut self, cx: &mut App);
    /// Advance a shell drag.
    fn shell_drag_move(&mut self, x: f32, window: &Window, cx: &mut Context<'_, Self>);
    /// End a shell drag.
    fn end_shell_drag(&mut self, cx: &mut Context<'_, Self>);
    /// Republish the command model.
    fn sync_commands(&mut self, window: &mut Window, cx: &mut Context<'_, Self>);
    /// Flip the telemetry details panel.
    fn toggle_details(&mut self, cx: &mut Context<'_, Self>);
    /// Dismiss the error banner.
    fn dismiss_error(&mut self, cx: &mut Context<'_, Self>);
}

/// Draw one frame of the main window.
pub(super) fn render_window<T: ShellRoot>(
    view: &mut T,
    window: &mut Window,
    cx: &mut Context<'_, T>,
) -> AnyElement {
    view.sync_commands(window, cx);
    let mut frame = view.frame();
    let theme = crate::theme::palette(cx);
    let empty = matches!(
        frame.workspace.read(cx).acknowledged().layout,
        Layout::Empty
    )
    .then(|| {
        let owner = cx.entity();
        crate::lotus_window::shared_shell::render_empty_workspace(
            frame.host,
            move |kind, asset, cx| {
                owner.update(cx, |view, _| {
                    view.send_command(Command::Create { kind, asset });
                });
            },
        )
    });
    crate::lotus_window::shared_shell::stage_workspace(
        frame.workspace,
        frame.navigation,
        frame.host,
        frame.selection,
        frame.shell,
        frame.preferences,
        frame.controller,
        empty,
        window,
        cx,
    );
    let content = render_shared_window(&mut frame, cx);
    let menu_overlay = Some(
        gpui::deferred(frame.shared_commands.menu.clone())
            .with_priority(1)
            .into_any_element(),
    );
    let focus = frame.focus.clone();
    let listeners = crate::lotus_window::shared_shell::RootListeners {
        on_mouse_down: Box::new(cx.listener(move |_, _, window, cx| {
            // A focusable descendant (console tile, button, input) already
            // claimed focus for this press; taking it back would break the
            // tile's focus-in gesture.
            if !window.default_prevented() {
                window.focus(&focus, cx);
            }
        })),
        on_mouse_move: Box::new(cx.listener(|view, event: &MouseMoveEvent, window, cx| {
            view.shell_drag_move(event.position.x.into(), window, cx);
        })),
        on_mouse_up: Box::new(cx.listener(|view, _: &MouseUpEvent, _, cx| view.end_shell_drag(cx))),
        on_mouse_up_out: Box::new(cx.listener(|view, _: &MouseUpEvent, _, cx| {
            view.end_shell_drag(cx);
        })),
    };
    crate::lotus_window::shared_shell::render_root(
        content,
        menu_overlay,
        frame.shell.dragging(),
        &frame.focus,
        frame.shared_commands.registry.clone(),
        theme,
        listeners,
    )
}

/// The status bar's telemetry-details toggle for this window.
fn details_toggle<T: ShellRoot>(cx: &mut Context<'_, T>) -> Arc<dyn Fn(&mut App) + Send + Sync> {
    let owner = cx.weak_entity();
    Arc::new(move |app: &mut App| {
        owner.update(app, |view, cx| view.toggle_details(cx)).ok();
    })
}

/// The window chrome around the measured shell.
fn render_shared_window<T: ShellRoot>(
    frame: &mut ShellFrame<'_>,
    cx: &mut Context<'_, T>,
) -> AnyElement {
    let toggle_details = details_toggle(cx);
    let shell_view::WindowParts {
        title,
        toolbar,
        status,
    } = shell_view::window_parts(
        frame.shared_commands,
        frame.workspace.read(cx),
        frame.navigation.read(cx),
        frame.host,
        frame.status,
        toggle_details,
        cx,
    );
    let content = div()
        .flex()
        .flex_col()
        .size_full()
        .child(render_shared_shell(frame, cx))
        .into_any_element();
    shell_view::chrome(title, toolbar, status, content, frame.preferences, cx)
}

/// The Silvestris shell with this window's panes measured into it.
fn render_shared_shell<T: ShellRoot>(
    frame: &mut ShellFrame<'_>,
    cx: &mut Context<'_, T>,
) -> AnyElement {
    let owner = cx.entity();
    let sidebar = crate::lotus_window::shared_shell::sidebar_preference(frame.preferences.read(cx));
    let inspector =
        crate::lotus_window::shared_shell::inspector_preference(frame.preferences.read(cx));
    let on_sidebar_change = cx.listener(|view, preference: &SidebarPreference, _, cx| {
        let state = PaneState {
            open: preference.expanded,
            width: preference.width,
        };
        view.frame().panes().set_pane(Pane::Sessions, state, cx);
        cx.notify();
    });
    let on_inspector_change = cx.listener(|view, preference: &InspectorPreference, _, cx| {
        let mut frame = view.frame();
        frame.preferences.update(cx, |prefs, cx| {
            prefs.mutate(cx, |store| store.ui.inspector_pinned = preference.pinned);
        });
        let state = PaneState {
            open: preference.visible,
            width: preference.width,
        };
        frame.panes().set_pane(Pane::Inspector, state, cx);
        cx.notify();
    });
    shell_view::render_shell(
        sidebar,
        inspector,
        move |plan, window, cx| {
            owner.update(cx, |view, cx| {
                let mut frame = view.frame();
                measured_content(&mut frame, plan, window, cx)
            })
        },
        on_sidebar_change,
        on_inspector_change,
    )
}

/// Build the shell's content after Silvestris measured it.
fn measured_content<T: ShellRoot>(
    frame: &mut ShellFrame<'_>,
    plan: &ShellPlan,
    window: &mut Window,
    cx: &mut Context<'_, T>,
) -> ShellContent {
    let spans = frame.shell.record(
        *plan,
        silvestris::scaling::effective(cx).revision(),
        f32::from(window.viewport_size().width),
    );
    let sidebar = measured_sidebar(frame, &spans, cx);
    let workspace = measured_workspace(frame, &spans, window, cx);
    let (target, title) = crate::lotus_window::shared_shell::inspector_target_and_title(
        frame.shell,
        frame.workspace.read(cx),
        frame.host,
        frame.navigation.read(cx),
    );
    let active = frame.shell.drag_pane() == Some(Pane::Inspector);
    let on_divider_drag = cx.listener(|view, _: &MouseDownEvent, _, cx| {
        cx.stop_propagation();
        view.begin_inspector_divider(cx);
    });
    let inspector = shell_view::inspector_column(
        frame.inspector,
        plan,
        &target,
        frame.selection.inspected(),
        active,
        on_divider_drag,
        cx,
    );
    crate::lotus_window::shared_shell::shell_content(sidebar, workspace, inspector, title)
}

/// The sidebar column with its controllers section for one measured frame.
fn measured_sidebar<T: ShellRoot>(
    frame: &mut ShellFrame<'_>,
    spans: &crate::layout::Plan,
    cx: &mut Context<'_, T>,
) -> AnyElement {
    let controller = frame.controller.cloned();
    let on_identify = move |_: &ClickEvent, _: &mut Window, _: &mut App| {
        if let Some(controller) = &controller {
            controller.input().identify();
        }
    };
    let owner = cx.weak_entity();
    let on_assign = move |device, session: Option<String>, mode, cx: &mut App| {
        owner
            .update(cx, |view, _| view.assign_controller(device, &session, mode))
            .ok();
    };
    let on_new_session = cx.listener(|view, event: &ClickEvent, window, cx| {
        view.open_new_session_menu(event, window, cx);
    });
    crate::lotus_window::shared_shell::measured_sidebar(
        frame.navigation,
        frame.host,
        spans,
        on_identify,
        on_assign,
        on_new_session,
        cx,
    )
}

/// The mounted workspace for one measured frame.
fn measured_workspace<T: ShellRoot>(
    frame: &mut ShellFrame<'_>,
    spans: &crate::layout::Plan,
    window: &mut Window,
    cx: &mut Context<'_, T>,
) -> AnyElement {
    let error = render_error(frame.status, cx);
    crate::lotus_window::shared_shell::render_workspace(
        frame.workspace,
        frame.navigation,
        frame.host,
        frame.status.gauges_expanded,
        spans,
        window,
        error,
        cx,
    )
}

/// The dismissible error banner, if any.
fn render_error<T: ShellRoot>(status: &StatusModel, cx: &mut Context<'_, T>) -> Option<AnyElement> {
    let message = status.visible_error()?;
    let dismiss =
        crate::lotus_window::icon_button("dismiss-error", crate::icons::Icon::Close, "Dismiss")
            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| view.dismiss_error(cx)));
    Some(
        silvestris::controls::notice::error_banner(message.to_string(), dismiss, cx)
            .into_any_element(),
    )
}

/// Advance the shell drag from a pointer move.
pub(super) fn shell_drag_move<T: ShellRoot>(
    frame: &mut ShellFrame<'_>,
    x: f32,
    window: &Window,
    cx: &mut Context<'_, T>,
) {
    if !frame.shell.dragging() && !frame.shell.overlay_drag {
        return;
    }
    let inputs =
        crate::lotus_window::shared_shell::shell_inputs(frame.preferences.read(cx), window, cx);
    let overlay_left = frame.shell.overlay_left(frame.workspace.read(cx));
    if let Some((pane, state)) = frame.shell.drag_to_pointer(
        &inputs,
        overlay_left,
        x,
        f32::from(window.viewport_size().width),
        |value| crate::ui_scale::baseline_length(value, cx),
    ) {
        frame.panes().set_pane(pane, state, cx);
    }
    cx.notify();
}

/// End the shell drag, persisting a divider's final baseline width.
pub(super) fn end_shell_drag<T: ShellRoot>(frame: &mut ShellFrame<'_>, cx: &mut Context<'_, T>) {
    if let ShellChange::Persist(pane, state) = frame.shell.end_drag() {
        frame.panes().set_pane(pane, state, cx);
    }
    cx.notify();
}
