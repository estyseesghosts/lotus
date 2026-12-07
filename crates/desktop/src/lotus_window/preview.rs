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
    view.inspection_panel = Panel::Cpu;
    view.recent = Pane::Sessions;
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
    view.read(cx).error.clone()
}

#[cfg(test)]
pub(crate) fn control_of(view: &gpui::Entity<LotusWindow>, cx: &gpui::App) -> bool {
    view.read(cx).control
}

#[cfg(test)]
pub(crate) fn set_control(view: &gpui::Entity<LotusWindow>, cx: &mut gpui::App, control: bool) {
    view.update(cx, |view, _| view.control = control);
}

#[cfg(test)]
pub(crate) fn workspace_of(
    view: &gpui::Entity<LotusWindow>,
    cx: &gpui::App,
) -> lotus_session::workspace::Snapshot {
    view.read(cx).workspace.clone()
}

#[cfg(test)]
pub(crate) fn sessions_of(
    view: &gpui::Entity<LotusWindow>,
    cx: &gpui::App,
) -> Vec<lotus_session::supervisor::SessionSummary> {
    view.read(cx).sessions.as_ref().clone()
}

/// Seed one paused session in a single workspace with host control on.
#[cfg(test)]
pub(crate) fn seed_one_session(view: &gpui::Entity<LotusWindow>, cx: &mut gpui::App) {
    use lotus_session::supervisor::SessionInfo;
    use lotus_session::supervisor::SessionKind;
    use lotus_session::supervisor::SessionSummary;
    use lotus_session::telemetry::Telemetry;
    view.update(cx, |view, _| {
        let mut telemetry = Telemetry::new();
        telemetry.state = lotus_session::SessionState::Paused;
        telemetry.epoch = 1;
        view.sessions = std::sync::Arc::new(vec![SessionSummary {
            info: SessionInfo {
                id: "a".into(),
                kind: SessionKind::Secondary { parent: None },
                asset: Some("fixture.3dsx".into()),
                created_unix_ms: 1,
            },
            telemetry,
        }]);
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
        view.workspace = workspace.snapshot();
        view.selection.select("a");
        view.control = true;
    });
}
