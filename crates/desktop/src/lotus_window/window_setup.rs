//! Main-window construction: child entities, their subscriptions and the
//! window hooks. `SetupRoot` is the capability the helpers re-enter for the
//! root's own intent handlers; nothing here names the composition root.

use gpui::App;
use gpui::AppContext;
use gpui::Context;
use gpui::Entity;
use gpui::FocusHandle;
use gpui::Subscription;
use gpui::Window;

use crate::desktop_controller::ControllerHandle;
use crate::desktop_preferences::DesktopPreferences;
use crate::inspection::Panel;
use crate::inspector::InspectorIntent;
use crate::inspector::InspectorPane;
use crate::lotus_window::shared_commands::SharedCommands;
use crate::navigation_pane::NavigationIntent;
use crate::navigation_pane::NavigationPane;
use crate::workspace_pane::WorkspaceIntent;
use crate::workspace_pane::WorkspacePane;

/// The root operations the construction helpers call back into.
pub(super) trait SetupRoot: 'static + Sized {
    fn poll(&mut self, cx: &mut Context<'_, Self>);
    fn end_shell_drag(&mut self, cx: &mut Context<'_, Self>);
    fn apply_inspector_intent(&mut self, intent: &InspectorIntent, cx: &mut Context<'_, Self>);
    fn reveal_inspector(&mut self, cx: &mut App);
    fn apply_navigation_intent(&mut self, intent: &NavigationIntent, cx: &mut Context<'_, Self>);
    fn apply_workspace_intent(&mut self, intent: &WorkspaceIntent, cx: &mut Context<'_, Self>);
}

/// What `subscribe_children` created for the root struct.
pub(super) struct Subscriptions {
    pub(super) scale_observation: Option<Subscription>,
    pub(super) inspector_entity: Entity<InspectorPane>,
    pub(super) inspector_events: Subscription,
    pub(super) inspector_reveal: Subscription,
    pub(super) navigation_entity: Entity<NavigationPane>,
    pub(super) navigation_events: Subscription,
    pub(super) workspace_entity: Entity<WorkspacePane>,
    pub(super) workspace_events: Option<Subscription>,
}

/// The inspector entity and the two subscriptions the window keeps.
struct InspectorWiring {
    entity: Entity<InspectorPane>,
    events: Subscription,
    reveal: Subscription,
}

/// Create the child entities and subscribe to their intents.
pub(super) fn subscribe_children<T: SetupRoot>(
    preferences: &Entity<DesktopPreferences>,
    inspector_panel: &str,
    shared_commands: &SharedCommands,
    window: &mut Window,
    cx: &mut Context<'_, T>,
) -> Subscriptions {
    let (navigation_entity, navigation_events) = make_navigation(cx);
    // A scale edit from any window reaches this window's copy of the
    // entity; when a View command or chord changed the framework value,
    // record it. The handle is kept so two windows do not observe each
    // other's adoptions without bound.
    let observed_preferences = preferences.clone();
    let scale_observation = Some(cx.observe(&shared_commands.registry, move |_, _, cx| {
        crate::lotus_window::shared_shell::adopt_runtime_scale(&observed_preferences, cx)
    }));
    let InspectorWiring {
        entity: inspector_entity,
        events: inspector_events,
        reveal: inspector_reveal,
    } = make_inspector(preferences, inspector_panel, window, cx);
    let workspace_entity = cx.new(|_| WorkspacePane::new());
    let workspace_events = Some(cx.subscribe(&workspace_entity, |view, _, intent, cx| {
        view.apply_workspace_intent(intent, cx);
    }));
    Subscriptions {
        scale_observation,
        inspector_entity,
        inspector_events,
        inspector_reveal,
        navigation_entity,
        navigation_events,
        workspace_entity,
        workspace_events,
    }
}

/// Create the navigation pane and subscribe to its intents.
fn make_navigation<T: SetupRoot>(
    cx: &mut Context<'_, T>,
) -> (Entity<NavigationPane>, Subscription) {
    let entity = cx.new(NavigationPane::new);
    let events = cx.subscribe(&entity, |view, _, intent, cx| {
        view.apply_navigation_intent(intent, cx);
    });
    (entity, events)
}

/// Create the inspector pane and subscribe to its intents and reveals.
fn make_inspector<T: SetupRoot>(
    preferences: &Entity<DesktopPreferences>,
    inspector_panel: &str,
    window: &mut Window,
    cx: &mut Context<'_, T>,
) -> InspectorWiring {
    let entity = cx.new(|cx| {
        InspectorPane::new(
            Panel::from_id(inspector_panel).unwrap_or(Panel::Cpu),
            preferences.clone(),
            window,
            cx,
        )
    });
    let events = cx.subscribe(&entity, |view, _, intent, cx| {
        view.apply_inspector_intent(intent, cx);
    });
    let reveal = cx.subscribe(&entity, |view, _, intent, cx| {
        let crate::inspector::InspectorPaneIntent::Reveal(_panel) = intent;
        view.reveal_inspector(cx);
    });
    InspectorWiring {
        entity,
        events,
        reveal,
    }
}

/// Focus, close and visibility/activation hooks for a new main window.
/// Returns the focus handle the window tracks.
pub(super) fn install_window_hooks<T: SetupRoot>(
    window: &mut Window,
    mcp: crate::desktop_controller::McpMode,
    preferences: &Entity<DesktopPreferences>,
    controller: Option<&ControllerHandle>,
    workspace: &Entity<WorkspacePane>,
    cx: &mut Context<'_, T>,
) -> FocusHandle {
    let controller = controller.cloned();
    let workspace = workspace.clone();
    let focus = cx.focus_handle();
    window.focus(&focus, cx);
    // The Settings window belongs to this one; it never outlives it (lotus#53).
    let close_preferences = preferences.downgrade();
    window.on_window_should_close(cx, move |window, cx| {
        crate::lotus_app::close_main_window(window, mcp, &close_preferences, cx)
    });
    let visibility_controller = controller.clone();
    let visibility_workspace = workspace.clone();
    cx.observe_window_activation(window, move |view, window, cx| {
        if let Some(controller) = &controller {
            controller.ui.activation(window.is_window_active());
        }
        if !window.is_window_active() {
            workspace.update(cx, |pane, _| crate::workspace_pane::release_input(pane));
            view.end_shell_drag(cx);
        }
    })
    .detach();
    cx.observe_window_visibility(window, move |view, visibility, _, cx| {
        if let Some(controller) = &visibility_controller {
            controller.set_preview_visible(visibility.is_visible());
        }
        if visibility.is_visible() {
            visibility_workspace.update(cx, |pane, cx| {
                crate::workspace_pane::publish_visible_sessions(pane, cx)
            });
            view.poll(cx);
            cx.notify();
        }
    })
    .detach();
    focus
}
