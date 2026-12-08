//! The GDB inspector view: listener state for one session.
//!
//! The controller owns the listener; this panel only reflects its
//! `Update::gdb_status` and asks for actions through intents. `field`
//! comes from the command palette module, which is extracted later in H1.

use std::io::ErrorKind;

use gpui::{
    div, px, AnyElement, Context, Entity, EventEmitter, InteractiveElement, IntoElement,
    ParentElement, Render, StatefulInteractiveElement, Styled, Subscription, Window,
};
use lotus_gdb::{State, Status};

use super::inspector_intent::InspectorIntent;
use super::panel_input::PanelInput;
use crate::desktop_controller::{Command, GdbAction, GdbFeedback, Update};
use crate::inspection::SessionTarget;
use crate::theme;

/// What the GDB view shows, resolved from one `Update`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GdbView {
    pub(crate) state: &'static str,
    pub(crate) backend: String,
    pub(crate) address: Option<std::net::SocketAddr>,
    pub(crate) error: Option<String>,
    /// Start is offered: stopped, supported, controlled.
    pub(crate) can_start: bool,
    /// Stop is offered: listening under control.
    pub(crate) can_stop: bool,
    pub(crate) busy: bool,
}

/// Parse the loopback port field. Empty means automatic (0).
pub(crate) fn parse_port(raw: &str) -> Option<u16> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Some(0);
    }
    raw.bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| raw.parse().ok())
        .flatten()
}

/// Resolve the view for the input's target from one update.
pub(crate) fn gdb_view_model(
    update: &Update,
    target: &SessionTarget,
    controlled: bool,
) -> Option<GdbView> {
    let status = update.gdb_status.get(target)?;
    let feedback = update.gdb_feedback.get(target);
    Some(view_from(status, feedback, controlled))
}

fn view_from(status: &Status, feedback: Option<&GdbFeedback>, controlled: bool) -> GdbView {
    let support = status.backend_support();
    let backend = match support {
        Some(true) => format!("{} supports GDB", status.backend),
        Some(false) => format!("Unsupported on {}. GDB requires CITnLO.", status.backend),
        None if status.backend.is_empty() => "Backend support is checked on Start.".into(),
        None => format!("{} support is checked on Start.", status.backend),
    };
    let state = match feedback {
        Some(GdbFeedback::Pending(GdbAction::Start { .. })) => "Starting…",
        Some(GdbFeedback::Pending(GdbAction::Stop)) => "Stopping…",
        _ => match status.state {
            State::Stopped => "Stopped",
            State::Changing => "Starting or stopping…",
            State::Listening if status.leased => "Client connected · Mutation lease held",
            State::Listening => "Listening · No client connected",
        },
    };
    let busy = status.state == State::Changing || matches!(feedback, Some(GdbFeedback::Pending(_)));
    let error = match feedback {
        Some(GdbFeedback::Failed { kind, message }) => Some(match kind {
            ErrorKind::Unsupported => format!("Unsupported · {message}"),
            ErrorKind::PermissionDenied => format!("Control unavailable · {message}"),
            _ => message.clone(),
        }),
        _ => status.error.clone(),
    };
    GdbView {
        state,
        backend,
        address: status.address,
        error,
        can_start: status.state == State::Stopped && support != Some(false) && controlled,
        can_stop: status.state == State::Listening && controlled,
        busy,
    }
}

/// The port field, bound to the target it was created for.
struct Port {
    target: SessionTarget,
    field: Entity<silvestris::controls::TextField>,
    _subscription: Subscription,
}

/// The GDB inspector panel.
pub(crate) struct GdbPanel {
    input: PanelInput,
    view: Option<GdbView>,
    port: Option<Port>,
}

impl GdbPanel {
    pub(crate) fn new() -> Self {
        Self {
            input: PanelInput::empty(),
            view: None,
            port: None,
        }
    }

    /// Push the current input; drops a port field bound to another target.
    pub(crate) fn set_input(&mut self, input: PanelInput, cx: &mut Context<Self>) {
        let target_changed = self.input.target != input.target;
        self.input = input;
        if target_changed {
            self.port = None;
        }
    }

    /// Create the port field for the current target, if missing. Render
    /// calls this because `field` needs a `&mut Window`.
    pub(crate) fn ensure_port(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.port.is_some() {
            return;
        }
        if let Some(target) = self.input.target.clone() {
            let field = crate::lotus_window::command_palette::field(
                window,
                cx,
                "Loopback port",
                "0 (automatic)",
                false,
            );
            let subscription = cx.subscribe(&field, |_, _, _, cx| cx.notify());
            self.port = Some(Port {
                target,
                field,
                _subscription: subscription,
            });
        }
    }

    /// Push the newest update, returning whether the view changed (the
    /// window polls for the Copy-address guard's sake).
    pub(crate) fn refresh(&mut self, update: &Update, cx: &mut Context<Self>) -> bool {
        let controlled = self.input.control.permits_mutation();
        let view = self
            .input
            .target
            .as_ref()
            .and_then(|target| gdb_view_model(update, target, controlled));
        let changed = self.view != view;
        self.view = view;
        if changed {
            cx.notify();
        }
        changed
    }

    fn command(&self, target: &SessionTarget, action: GdbAction, cx: &mut Context<Self>) {
        if !self.input.control.permits_mutation() && action != GdbAction::Status {
            return;
        }
        cx.emit(InspectorIntent::Controller(Command::Gdb {
            target: target.clone(),
            action,
        }));
    }
}

impl Default for GdbPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl EventEmitter<InspectorIntent> for GdbPanel {}

impl Render for GdbPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.ensure_port(window, cx);
        let palette = theme::palette(cx);
        let mut content = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .text_size(px(palette.ui_size));
        let Some(target) = self.input.target.clone() else {
            return content
                .child("Select a session to inspect")
                .into_any_element();
        };
        let Some(view) = self.view.clone() else {
            return content.child("Waiting for GDB status…").into_any_element();
        };
        content = content
            .child(
                div()
                    .font_weight(palette.workspace_heading_weight)
                    .child(view.state),
            )
            .child(
                div()
                    .text_color(palette.text_secondary)
                    .child(view.backend.clone()),
            );
        if !self.input.control.permits_mutation() {
            content = content.child("Host is read-only");
        }
        if let Some(address) = view.address {
            let bound = target.clone();
            let shown_address = address;
            content = content.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(address.to_string())
                    .child(
                        crate::lotus_window::small_button_helper(
                            "gdb-copy",
                            "Copy address",
                            crate::lotus_window::Tone::Plain,
                            !view.busy,
                        )
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                shown_address.to_string(),
                            ));
                        })),
                    ),
            );
            let _ = bound;
        }
        let mut actions = div().flex().flex_wrap().gap_1();
        if view.can_start {
            if let Some(port) = self.port.as_ref().filter(|port| port.target == target) {
                let raw = port.field.read(cx).text();
                let value = parse_port(raw);
                content = content.child(port.field.clone());
                if value.is_none() {
                    content = content.child("Enter a port from 0 to 65535");
                }
                let target = target.clone();
                actions = actions.child(
                    crate::lotus_window::small_button_helper(
                        "gdb-start",
                        "Start",
                        crate::lotus_window::Tone::Primary,
                        !view.busy && value.is_some(),
                    )
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        if let Some(port) = value {
                            panel.command(&target, GdbAction::Start { port }, cx);
                        }
                    })),
                );
            }
        } else if view.can_stop {
            let target = target.clone();
            actions = actions.child(
                crate::lotus_window::small_button_helper(
                    "gdb-stop",
                    "Stop",
                    crate::lotus_window::Tone::Danger,
                    !view.busy,
                )
                .on_click(cx.listener(move |panel, _, _, cx| {
                    panel.command(&target, GdbAction::Stop, cx);
                })),
            );
        }
        if let Some(error) = &view.error {
            content = content.child(error.clone());
        }
        let target = target.clone();
        actions = actions.child(
            crate::lotus_window::small_button_helper(
                "gdb-status",
                "Refresh status",
                crate::lotus_window::Tone::Plain,
                !view.busy,
            )
            .on_click(cx.listener(move |panel, _, _, cx| {
                panel.command(&target, GdbAction::Status, cx);
            })),
        );
        content.child(actions).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inspector::ControlState;

    fn update_with(status: Status, feedback: Option<GdbFeedback>) -> (Update, SessionTarget) {
        let target = SessionTarget {
            id: "fixture".into(),
            created_unix_ms: 1,
            epoch: 2,
        };
        let mut update = Update::default();
        update.gdb_status.insert(target.clone(), status);
        if let Some(feedback) = feedback {
            update.gdb_feedback.insert(target.clone(), feedback);
        }
        (update, target)
    }

    fn status(state: State, backend: &str) -> Status {
        Status {
            state,
            address: None,
            leased: false,
            backend: backend.into(),
            error: None,
        }
    }

    #[test]
    fn parse_port_accepts_empty_and_bounds_only() {
        assert_eq!(parse_port(""), Some(0), "empty means automatic");
        assert_eq!(
            parse_port(" 41009 "),
            Some(41009),
            "surrounding space is trimmed"
        );
        assert_eq!(parse_port("65535"), Some(65535), "the top port is valid");
        assert_eq!(parse_port("65536"), None, "above the top port is rejected");
        assert_eq!(parse_port("41x"), None, "a non-digit is rejected");
    }

    #[test]
    fn a_stopped_supported_session_can_start_only_under_control() {
        let (update, target) = update_with(status(State::Stopped, "CITnLO"), None);
        let denied = gdb_view_model(&update, &target, false).expect("a view");
        assert!(!denied.can_start, "read-only cannot start");
        let allowed = gdb_view_model(&update, &target, true).expect("a view");
        assert!(allowed.can_start, "controlled may start");
        assert_eq!(allowed.state, "Stopped");
        let unsupported = update_with(status(State::Stopped, "AZAHAR"), None);
        let (update, target) = unsupported;
        let view = gdb_view_model(&update, &target, true).expect("a view");
        assert!(!view.can_start, "an unsupported backend cannot start");
        assert!(
            view.backend.contains("Unsupported"),
            "the unsupported backend is named: {}",
            view.backend
        );
    }

    #[test]
    fn a_listening_session_can_stop_and_reports_the_lease() {
        let mut listening = status(State::Listening, "CITnLO");
        listening.leased = true;
        let (update, target) = update_with(listening, None);
        let view = gdb_view_model(&update, &target, true).expect("a view");
        assert!(view.can_stop, "a listening session can stop under control");
        assert_eq!(view.state, "Client connected · Mutation lease held");
        let pending = GdbFeedback::Pending(GdbAction::Stop);
        let (update, target) = update_with(status(State::Listening, "CITnLO"), Some(pending));
        let view = gdb_view_model(&update, &target, true).expect("a view");
        assert!(view.busy, "a pending stop is busy");
        assert_eq!(view.state, "Stopping…");
    }
}
