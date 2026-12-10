//! Action dispatch. Every surface (toolbar, shortcut, menu, palette, overflow)
//! invokes the same command; this module decides what an enabled command does
//! without touching the window. The root applies the returned `RootAction` and
//! owns the window-bound handlers. Popup menus are built by `SharedCommands`.

use gpui::App;

use super::command_inputs::CommandInputs;
use super::routing::RootAction;
use super::{GlobalCommand, SessionCommand};
use crate::inspection::SessionTarget;
use crate::workspace_pane::WorkspacePane;
use lotus_session::supervisor::SessionSummary;
use lotus_session::workspace::Axis;
use lotus_session::workspace::Operation;

/// Gate a global command and return its action (`None` when disabled).
pub(crate) fn global_action(command: GlobalCommand, inputs: &CommandInputs) -> Option<RootAction> {
    command
        .descriptor(inputs)
        .enabled
        .then(|| super::routing::route_global(command))
}

/// Gate a session command for `target` and return its action.
pub(crate) fn session_action(
    command: SessionCommand,
    inputs: &CommandInputs,
    target: Option<&SessionTarget>,
    sessions: &[SessionSummary],
) -> Option<RootAction> {
    if !command.descriptor(inputs, target).enabled {
        return None;
    }
    let action = super::routing::route_session(command, target, sessions);
    (!matches!(action, RootAction::None)).then_some(action)
}

/// The workspace operation a split command names, against the acknowledged
/// layout. `None` when there is no split or the command is not a split one.
pub(crate) fn split_operation(
    workspace: &WorkspacePane,
    command: GlobalCommand,
) -> Option<(Operation, u64)> {
    let ack = workspace.acknowledged();
    let lotus_session::workspace::Layout::Split {
        first,
        second,
        ratio,
        ..
    } = &ack.layout
    else {
        return None;
    };
    let (first, second, ratio) = (first.clone(), second.clone(), *ratio);
    let clamped = |value: f32| {
        value.clamp(
            lotus_session::workspace::RATIO_MIN,
            lotus_session::workspace::RATIO_MAX,
        )
    };
    let operation = match command {
        GlobalCommand::SplitColumns => Operation::SetAxis {
            axis: Axis::Horizontal,
        },
        GlobalCommand::SplitRows => Operation::SetAxis {
            axis: Axis::Vertical,
        },
        GlobalCommand::SplitSwap => Operation::Swap,
        GlobalCommand::SplitUntileUnfocused => Operation::Untile {
            keep: Some(match ack.focused_viewport {
                lotus_session::workspace::Viewport::First => first,
                lotus_session::workspace::Viewport::Second => second,
            }),
        },
        GlobalCommand::SplitShrink => Operation::SetRatio {
            ratio: clamped(ratio - 0.05),
        },
        GlobalCommand::SplitGrow => Operation::SetRatio {
            ratio: clamped(ratio + 0.05),
        },
        GlobalCommand::SplitEqualize => Operation::SetRatio {
            ratio: lotus_session::workspace::RATIO_DEFAULT,
        },
        _ => return None,
    };
    Some((operation, ack.revision))
}

/// `app.quit` (E2.4): drive the lifecycle coordinator installed by
/// `run_window`. On Deferred, await the shutdown task, then finish the
/// quit; a 45-second timer (the startup wait bound) forces the issue if
/// the sequence is stuck. Without a coordinator (tests, previews) this
/// is a plain quit.
pub(crate) fn request_quit(cx: &mut App) {
    use silvestris::lifecycle::QuitStep;

    use crate::lotus_app::QuitCoordinatorGlobal;

    let Some(coordinator) = cx
        .try_global::<QuitCoordinatorGlobal>()
        .map(|global| global.0.clone())
    else {
        cx.quit();
        return;
    };
    let step = coordinator.borrow_mut().request_quit(cx);
    let deferred = match step {
        QuitStep::Terminate => {
            cx.quit();
            return;
        }
        QuitStep::Deferred => coordinator.borrow_mut().take_deferred(),
        _ => return,
    };
    let timer_coordinator = coordinator.clone();
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(std::time::Duration::from_secs(45))
            .await;
        cx.update(|cx| {
            if timer_coordinator.borrow_mut().timeout_elapsed() == QuitStep::Terminate {
                cx.quit();
            }
        });
    })
    .detach();
    cx.spawn(async move |cx| {
        if let Some(task) = deferred {
            task.await;
        }
        cx.update(|cx| {
            if coordinator.borrow_mut().deferred_finished(cx) == QuitStep::Terminate {
                cx.quit();
            }
        });
    })
    .detach();
}
