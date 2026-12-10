//! Window chrome and shell composition: the pieces the root renders,
//! taking the owners they draw and the callbacks the root wires.
//! Nothing here names the composition root.

use gpui::div;
use gpui::AnyElement;
use gpui::App;
use gpui::IntoElement;
use gpui::ParentElement;
use gpui::Styled;
use gpui::Window;
use silvestris::bottom_bar::BottomBar;
use silvestris::core::layout::InspectorPreference;
use silvestris::core::layout::ShellPlan;
use silvestris::core::layout::SidebarPreference;
use silvestris::shell::Shell;
use silvestris::shell::ShellContent;
use silvestris::toolbar::Toolbar;

use crate::desktop_preferences::DesktopPreferences;
use crate::inspector::InspectorPane;
use crate::lotus_window::host_view::HostView;
use crate::lotus_window::shared_commands::focused_summary;
use crate::lotus_window::shared_commands::preferences_error;
use crate::lotus_window::shared_commands::presented_summary;
use crate::lotus_window::shared_commands::render_preferences_error;
use crate::lotus_window::shared_commands::SharedCommands;
use crate::lotus_window::shared_shell;
use crate::lotus_window::shared_toolbar;
use crate::lotus_window::shell_layout;
use crate::lotus_window::status_model::StatusModel;
use crate::navigation_pane::NavigationPane;
use crate::session_tree;
use crate::workspace_pane::WorkspacePane;
use gpui::Entity;

/// Title, toolbar and status bar for one frame.
pub(super) struct WindowParts {
    pub(super) title: String,
    pub(super) toolbar: Toolbar,
    pub(super) status: BottomBar,
}

/// Title, toolbar and status bar for one frame.
pub(super) fn window_parts(
    commands: &SharedCommands,
    workspace: &WorkspacePane,
    navigation: &NavigationPane,
    host: &HostView,
    status: &StatusModel,
    toggle_details: std::sync::Arc<dyn Fn(&mut App) + Send + Sync>,
    cx: &App,
) -> WindowParts {
    let title = presented_summary(workspace, navigation, &host.sessions)
        .map(|s| format!("{} — LOTUS", session_tree::session_label(&s.info)))
        .unwrap_or_else(|| "LOTUS".into());
    let focused = focused_summary(workspace, &host.sessions);
    let toolbar = shared_toolbar::toolbar(
        commands,
        workspace.focused_target().as_ref(),
        focused.as_ref(),
    );
    let presented = focused.filter(|summary| summary.info.asset.is_some());
    let status = status.render(host, presented.as_ref(), toggle_details, cx);
    WindowParts {
        title,
        toolbar,
        status,
    }
}

/// Wrap the shell content in the window frame, with the save-error banner.
pub(super) fn chrome(
    title: String,
    toolbar: Toolbar,
    status: BottomBar,
    mut content: AnyElement,
    preferences: &Entity<DesktopPreferences>,
    cx: &mut App,
) -> AnyElement {
    if let Some(message) = preferences_error(preferences.read(cx)) {
        content = div()
            .flex()
            .flex_col()
            .size_full()
            .child(content)
            .child(render_preferences_error(message, preferences.clone(), cx))
            .into_any_element();
    }
    silvestris::chrome::WindowFrame::new(title)
        .role(silvestris::window_role::WindowRole::Document)
        .toolbar_component(toolbar, cx)
        .bottom_bar_component(status, cx)
        .child(content)
        .into_any_element()
}

/// The Silvestris shell with the root's measured content inside it.
pub(super) fn render_shell(
    sidebar: SidebarPreference,
    inspector: InspectorPreference,
    on_measured: impl Fn(&ShellPlan, &mut Window, &mut App) -> ShellContent + 'static,
    on_sidebar_change: impl Fn(&SidebarPreference, &mut Window, &mut App) + 'static,
    on_inspector_change: impl Fn(&InspectorPreference, &mut Window, &mut App) + 'static,
) -> AnyElement {
    Shell::measured(
        "lotus-shell",
        sidebar,
        inspector,
        false,
        move |plan, _size, window, cx| on_measured(plan, window, cx),
    )
    .geometry(shell_layout::SHELL_GEOMETRY)
    .on_sidebar_change(on_sidebar_change)
    .on_inspector_change(on_inspector_change)
    .into_any_element()
}

/// The inspector column for one measured frame, when the shell docks or
/// overlays it.
pub(super) fn inspector_column(
    inspector: &mut Entity<InspectorPane>,
    plan: &ShellPlan,
    target: &str,
    inspected: &str,
    active: bool,
    on_divider_drag: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut App) + 'static,
    cx: &mut App,
) -> Option<AnyElement> {
    plan.dock.or(plan.overlay).map(|span| {
        shared_shell::inspector_content(
            inspector,
            span.width,
            target,
            inspected,
            active,
            on_divider_drag,
            cx,
        )
    })
}
