//! Poll wake loop and the detached test-preview window constructor.

use std::time::Duration;

use gpui::Context;
#[cfg(test)]
use gpui::Window;

use super::LotusWindow;
#[cfg(test)]
use super::Pane;
use crate::desktop_controller::ControllerHandle;
#[cfg(test)]
use crate::desktop_controller::McpMode;
#[cfg(test)]
use crate::inspection::Panel;
#[cfg(test)]
use lotus_session::supervisor::SessionSummary;

/// Spawn the poll wake loop for a handle (production and detached tests).
pub(crate) fn spawn_wake_loop(handle: &ControllerHandle, cx: &mut Context<'_, LotusWindow>) {
    let mut updates = handle.window_updates.clone();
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
            if this.update(cx, LotusWindow::poll).is_err() {
                break;
            }
        }
    })
    .detach();
}

/// A preview window on a detached controller. With `wake`, the production
/// poll wake loop runs so `publish` wakes `poll`; legacy previews leave it
/// off because their tests set view state directly and a heartbeat poll
/// would overwrite it with the detached snapshot. Returns the detached ends.
#[cfg(test)]
fn preview_detached(
    window: &mut Window,
    cx: &mut Context<'_, LotusWindow>,
    wake: bool,
) -> (LotusWindow, crate::desktop_controller::DetachedController) {
    // `build` adopts the installed preferences via `ensure`, exactly as in
    // production; a test that installed a file-backed entity keeps it.
    let (handle, detached) = ControllerHandle::detached();
    let mut view = LotusWindow::new(None, McpMode::Off, window, cx);
    view.controller = Some(handle);
    view.inspector
        .update(cx, |pane, cx| pane.choose(Panel::Cpu, cx));
    view.shell.recent = Pane::Sessions;
    if wake {
        spawn_wake_loop(view.controller.as_ref().expect("detached handle"), cx);
    }
    (view, detached)
}

/// A detached preview window with its wake loop running. Returns the ends.
#[cfg(test)]
pub(crate) fn test_preview_detached(
    window: &mut Window,
    cx: &mut Context<'_, LotusWindow>,
) -> (LotusWindow, crate::desktop_controller::DetachedController) {
    preview_detached(window, cx, true)
}

/// A detached preview window without a wake loop (see `preview_detached`).
/// The ends are forgotten so queued commands never see a disconnect.
#[cfg(test)]
pub(crate) fn test_preview(window: &mut Window, cx: &mut Context<'_, LotusWindow>) -> LotusWindow {
    let (view, detached) = preview_detached(window, cx, false);
    std::mem::forget(detached);
    view
}

/// Test accessors for suites outside `lotus_window` (keymap conformance):
/// the fields stay private, these read/seed them under `cfg(test)`.
#[cfg(test)]
pub(crate) fn registry_of(
    view: &gpui::Entity<LotusWindow>,
    cx: &gpui::App,
) -> gpui::Entity<silvestris::command::CommandRegistry> {
    view.read(cx).shared_commands.registry.clone()
}

#[cfg(test)]
pub(crate) fn preferences_of(
    view: &gpui::Entity<LotusWindow>,
    cx: &gpui::App,
) -> gpui::Entity<crate::desktop_preferences::DesktopPreferences> {
    view.read(cx).preferences.clone()
}

#[cfg(test)]
pub(crate) fn error_text(view: &gpui::Entity<LotusWindow>, cx: &gpui::App) -> String {
    view.read(cx).status.error.clone()
}

#[cfg(test)]
pub(crate) fn control_of(view: &gpui::Entity<LotusWindow>, cx: &gpui::App) -> bool {
    view.read(cx).host.control
}

#[cfg(test)]
pub(crate) fn set_control(view: &gpui::Entity<LotusWindow>, cx: &mut gpui::App, control: bool) {
    view.update(cx, |view, _| set_host_control(view, control));
}

/// Replace the host snapshot's session list (test seeding).
#[cfg(test)]
pub(crate) fn set_host_sessions(view: &mut LotusWindow, sessions: Vec<SessionSummary>) {
    view.host = std::sync::Arc::new(super::host_view::HostView {
        sessions: std::sync::Arc::from(sessions),
        connected: view.controller.is_some(),
        ..(*view.host).clone()
    });
}

/// Replace the host snapshot's asset list (test seeding).
#[cfg(test)]
pub(crate) fn set_host_assets(view: &mut LotusWindow, assets: Vec<String>) {
    view.host = std::sync::Arc::new(super::host_view::HostView {
        assets: std::sync::Arc::from(assets),
        ..(*view.host).clone()
    });
}

/// Replace the host snapshot's control flag (test seeding).
#[cfg(test)]
pub(crate) fn set_host_control(view: &mut LotusWindow, control: bool) {
    view.host = std::sync::Arc::new(super::host_view::HostView {
        control,
        connected: view.controller.is_some(),
        ..(*view.host).clone()
    });
}

#[cfg(test)]
/// Seed a single-session committed workspace focused on `id`.
#[cfg(test)]
pub(crate) fn focus_single_workspace(view: &mut LotusWindow, cx: &mut gpui::App, id: &str) {
    use lotus_session::workspace::{Operation, Workspace};
    let mut workspace = Workspace::default();
    workspace
        .apply(&Operation::Single { session: id.into() }, None, |_| true)
        .expect("single");
    let seeded = workspace.snapshot();
    view.workspace
        .update(cx, |pane, _| pane.seed_snapshot(seeded));
}

#[cfg(test)]
pub(crate) fn workspace_of(
    view: &gpui::Entity<LotusWindow>,
    cx: &gpui::App,
) -> lotus_session::workspace::Snapshot {
    view.read(cx).workspace.read(cx).acknowledged().clone()
}

#[cfg(test)]
pub(crate) fn sessions_of(view: &gpui::Entity<LotusWindow>, cx: &gpui::App) -> Vec<SessionSummary> {
    view.read(cx).host.sessions.to_vec()
}

/// Seed two paused sessions tiled A|B with B focused, A selected, control
/// on. Call during construction: the tiled widget caches its projection
/// on first render, so seeding must precede that render.
#[cfg(test)]
pub(crate) fn seed_two_sessions_view(view: &mut LotusWindow, cx: &mut Context<'_, LotusWindow>) {
    use lotus_session::supervisor::SessionInfo;
    use lotus_session::supervisor::SessionKind;
    use lotus_session::supervisor::SessionSummary;
    use lotus_session::telemetry::Telemetry;
    {
        let entry = |id: &str| {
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
        };
        set_host_sessions(view, vec![entry("a"), entry("b")]);
        let mut workspace = lotus_session::workspace::Workspace::default();
        workspace
            .apply(
                &lotus_session::workspace::Operation::Tile {
                    first: "a".into(),
                    second: "b".into(),
                    axis: None,
                    ratio: None,
                    screens: None,
                },
                None,
                |_| true,
            )
            .expect("tile");
        workspace
            .apply(
                &lotus_session::workspace::Operation::FocusViewport {
                    viewport: lotus_session::workspace::Viewport::Second,
                },
                None,
                |_| true,
            )
            .expect("focus second");
        let seeded = workspace.snapshot();
        view.workspace
            .update(cx, |pane, _| pane.seed_snapshot(seeded));
        view.navigation
            .update(cx, |pane, _| pane.set_selected("a".into()));
        set_host_control(view, true);
        // Reconcile the tiled widget onto the seeded projection now. The
        // poll reads the detached snapshot (empty sessions, no control),
        // so restore the seeded facts it just overwrote.
        let seeded_sessions = view.host.sessions.to_vec();
        view.poll(cx);
        set_host_sessions(view, seeded_sessions);
        set_host_control(view, true);
    }
}

/// Focus the console tile presenting `session`.
#[cfg(test)]
pub(crate) fn focus_console(
    view: &gpui::Entity<LotusWindow>,
    window: &mut Window,
    cx: &mut gpui::App,
    session: &str,
) {
    use gpui::Focusable as _;
    view.update(cx, |view, cx| {
        if let Some(id) = crate::workspace_pane::view_id(view.workspace.read(cx), session) {
            if let Some(console) = view.workspace.read(cx).console_entity(id) {
                let handle = console.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
        }
    });
}

/// Drive `touch_at` for `session` (F3 live touch tests).
#[cfg(test)]
pub(crate) fn touch_at(
    view: &gpui::Entity<LotusWindow>,
    cx: &mut gpui::App,
    session: &str,
    coordinate: Option<(u16, u16)>,
) {
    view.update(cx, |view, cx| {
        view.workspace.update(cx, |pane, _| {
            crate::workspace_pane::touch_at(pane, session, coordinate)
        })
    });
}

/// Tile the first two live sessions A|B (B focused, A selected) and
/// reconcile. Returns their ids in tile order.
#[cfg(test)]
pub(crate) fn seed_live_two(
    view: &gpui::Entity<LotusWindow>,
    cx: &mut gpui::App,
) -> (String, String) {
    use lotus_session::workspace::Operation;
    use lotus_session::workspace::Viewport;
    use lotus_session::workspace::Workspace;
    let mut ids = (String::new(), String::new());
    view.update(cx, |view, cx| {
        let (a, b) = (
            view.host.sessions[0].info.id.clone(),
            view.host.sessions[1].info.id.clone(),
        );
        let mut workspace = Workspace::default();
        workspace
            .apply(
                &Operation::Tile {
                    first: a.clone(),
                    second: b.clone(),
                    axis: None,
                    ratio: None,
                    screens: None,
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
            .expect("focus second");
        let seeded = workspace.snapshot();
        view.workspace
            .update(cx, |pane, _| pane.seed_snapshot(seeded));
        view.poll(cx);
        view.navigation
            .update(cx, |pane, _| pane.set_selected(a.clone()));
        ids = (a, b);
    });
    ids
}

/// Replace a preview's detached handle with a live one (construction-time).
#[cfg(test)]
pub(crate) fn set_controller(view: &mut LotusWindow, handle: ControllerHandle) {
    view.controller = Some(handle);
}

/// Seed one paused session in a single workspace with host control on.
#[cfg(test)]
pub(crate) fn seed_one_session(view: &gpui::Entity<LotusWindow>, cx: &mut gpui::App) {
    use lotus_session::supervisor::SessionInfo;
    use lotus_session::supervisor::SessionKind;
    use lotus_session::supervisor::SessionSummary;
    use lotus_session::telemetry::Telemetry;
    view.update(cx, |view, cx| {
        let mut telemetry = Telemetry::new();
        telemetry.state = lotus_session::SessionState::Paused;
        telemetry.epoch = 1;
        set_host_sessions(
            view,
            vec![SessionSummary {
                info: SessionInfo {
                    id: "a".into(),
                    kind: SessionKind::Secondary { parent: None },
                    asset: Some("fixture.3dsx".into()),
                    created_unix_ms: 1,
                },
                telemetry,
            }],
        );
        let mut workspace = lotus_session::workspace::Workspace::default();
        workspace
            .apply(
                &lotus_session::workspace::Operation::Single {
                    session: "a".into(),
                },
                None,
                |_| true,
            )
            .expect("single");
        let seeded = workspace.snapshot();
        view.workspace
            .update(cx, |pane, _| pane.seed_snapshot(seeded));
        view.navigation
            .update(cx, |pane, _| pane.set_selected("a".into()));
        set_host_control(view, true);
        // Poll reconciles the tiled widget; it reads the detached snapshot
        // (empty sessions, no control), so restore the seeded facts after.
        let seeded_sessions = view.host.sessions.to_vec();
        view.poll(cx);
        set_host_sessions(view, seeded_sessions);
        set_host_control(view, true);
    });
}

/// Show an inspector panel on a preview window.
#[cfg(test)]
pub(crate) fn show_panel_of(
    view: &mut LotusWindow,
    panel: Panel,
    cx: &mut Context<'_, LotusWindow>,
) {
    super::shared_commands::show_panel(view, panel, cx);
}

/// The GPU capture form's first draw field text, for the mounted test.
#[cfg(test)]
pub(crate) fn gpu_form_first_handle(
    view: &gpui::Entity<LotusWindow>,
    cx: &gpui::App,
) -> Option<gpui::FocusHandle> {
    view.read(cx)
        .inspector
        .read(cx)
        .gpu_panel()
        .read(cx)
        .form_first_handle(cx)
}

#[cfg(test)]
pub(crate) fn gpu_form_last_handle(
    view: &gpui::Entity<LotusWindow>,
    cx: &gpui::App,
) -> Option<gpui::FocusHandle> {
    view.read(cx)
        .inspector
        .read(cx)
        .gpu_panel()
        .read(cx)
        .form_last_handle(cx)
}

#[cfg(test)]
pub(crate) fn gpu_form_first_text(
    view: &gpui::Entity<LotusWindow>,
    cx: &gpui::App,
) -> Option<String> {
    view.read(cx)
        .inspector
        .read(cx)
        .gpu_panel()
        .read(cx)
        .form_first_text(cx)
}

#[cfg(test)]
pub(crate) fn gpu_form_last_text(
    view: &gpui::Entity<LotusWindow>,
    cx: &gpui::App,
) -> Option<String> {
    view.read(cx)
        .inspector
        .read(cx)
        .gpu_panel()
        .read(cx)
        .form_last_text(cx)
}

/// The retained breakpoint list for a target, from the window snapshot.
#[cfg(test)]
pub(crate) fn breakpoints_of(
    view: &LotusWindow,
    cx: &gpui::App,
    target: &crate::inspection::SessionTarget,
) -> Option<crate::inspection::BreakpointList> {
    view.inspector
        .read(cx)
        .snapshot()
        .filter(|snap| snap.panel == Panel::Breakpoints && snap.target.as_ref() == Some(target))
        .and_then(|snap| snap.view.breakpoints.as_deref().cloned())
}

/// The retained inspection snapshot.
#[cfg(test)]
pub(crate) fn inspection_of(
    view: &LotusWindow,
    cx: &gpui::App,
) -> Option<crate::inspection::InspectionSnapshot> {
    view.inspector.read(cx).snapshot().cloned()
}

/// The inspector view currently chosen.
#[cfg(test)]
pub(crate) fn inspection_panel_of(view: &LotusWindow, cx: &gpui::App) -> Panel {
    view.inspector.read(cx).tab()
}

/// The current debug request for the chosen view.
#[cfg(test)]
pub(crate) fn debug_request_of(
    view: &LotusWindow,
    cx: &gpui::App,
) -> Option<crate::desktop_controller::DebugRequest> {
    view.inspector.read(cx).debug_request().cloned()
}

/// Whether the breakpoints panel's state for `old` has been dropped.
#[cfg(test)]
pub(crate) fn breakpoint_panel_cleared(
    view: &LotusWindow,
    cx: &gpui::App,
    old: &crate::inspection::SessionTarget,
) -> bool {
    view.inspector
        .read(cx)
        .breakpoints_panel()
        .read(cx)
        .bound_target()
        != Some(old)
}

/// The CPU address form's field entity, for the mounted tests.
#[cfg(test)]
pub(crate) fn cpu_address_field_of(
    view: &gpui::Entity<LotusWindow>,
    cx: &gpui::App,
) -> Option<gpui::Entity<silvestris::controls::TextField>> {
    view.read(cx)
        .inspector
        .read(cx)
        .cpu_panel()
        .read(cx)
        .address_field()
}

/// The CPU register form's (field, core, register), for the mounted tests.
#[cfg(test)]
pub(crate) fn cpu_register_form_of(
    view: &gpui::Entity<LotusWindow>,
    cx: &gpui::App,
) -> Option<(gpui::Entity<silvestris::controls::TextField>, u32, u32)> {
    view.read(cx)
        .inspector
        .read(cx)
        .cpu_panel()
        .read(cx)
        .register_form()
}

/// The panel input for the current inspection target, computed live.
#[cfg(test)]
pub(crate) fn panel_input_of(view: &LotusWindow, cx: &gpui::App) -> crate::inspector::PanelInput {
    let pane = view.inspector.read(cx);
    pane.panel_input_for(view.host.control, pane.tab())
}

/// Push the window's live inspection state into the pane (tests that
/// seed the window directly instead of publishing through a controller).
#[cfg(test)]
pub(crate) fn push_inspector_of(view: &gpui::Entity<LotusWindow>, cx: &mut gpui::App) {
    view.update(cx, |view, cx| {
        let pane = view.inspector.read(cx);
        let input = crate::inspector::InspectorInput {
            target: super::shared_commands::inspection_target(view, cx),
            effective: super::shared_shell::shared_inspector_target(view, cx),
            inspected: view.selection.inspected().to_owned(),
            sessions: view.host.sessions.clone(),
            control: view.host.control,
            registers: pane.registers().clone(),
            history: pane.history().clone(),
            background: pane.snapshot().cloned(),
            assets: view.host.assets.clone(),
            gdb_status: std::collections::BTreeMap::new(),
            gdb_feedback: std::collections::BTreeMap::new(),
            controller: view.controller.clone(),
        };
        view.inspector.update(cx, |pane, cx| {
            pane.set_snapshot(input, cx);
        });
    });
}

#[cfg(test)]
pub(crate) fn held_keys_of(
    view: &gpui::Entity<LotusWindow>,
    cx: &gpui::App,
) -> std::collections::BTreeSet<String> {
    view.read(cx).workspace.read(cx).held_keys().clone()
}
