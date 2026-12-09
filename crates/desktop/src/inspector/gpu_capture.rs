//! The GPU inspector view: capture configuration and activity.
//!
//! Frozen captures stay detached from live actions (H1 regression trap):
//! the requested/accepted lines read the retained reply and the summary's
//! accepted configuration, and every command is re-checked against the
//! current target before it is emitted.

use std::collections::BTreeSet;

use gpui::{
    div, px, AnyElement, Context, Div, Entity, EventEmitter, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Window,
};
use lotus_protocol::capabilities::feature::GPU_CAPTURE_LEVELS;
use lotus_protocol::debug::{DebugCommand, GpuCapture};

use super::inspector_intent::InspectorIntent;
use super::panel_input::{EditGate, PanelInput};
use crate::desktop_controller::{DebugRequest, DebugStatus, Update};
use crate::inspection::{GpuActivity, Panel, SessionTarget};
use crate::theme;

const MODES: [Mode; 5] = [
    Mode(Some(GpuCapture::Counters)),
    Mode(Some(GpuCapture::Events)),
    Mode(Some(GpuCapture::Draws)),
    Mode(Some(GpuCapture::Full)),
    Mode(None),
];

// Pica::DebugContext::Event order in video_core/debug_utils/debug_utils.h.
const EVENTS: [&str; 8] = [
    "PICA command loaded",
    "PICA command processed",
    "Primitive batch begins",
    "Primitive batch ends",
    "Vertex shader invocation",
    "Display transfer begins",
    "GSP command processed",
    "Buffer swapped",
];

/// One capture level choice.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Mode(Option<GpuCapture>);

impl Mode {
    pub(crate) fn label(self) -> &'static str {
        match self.0 {
            Some(GpuCapture::Counters) => "Counters",
            Some(GpuCapture::Events) => "Events",
            Some(GpuCapture::Draws) => "Draws",
            Some(GpuCapture::Full) => "Full",
            None => "Disabled",
        }
    }

    fn cost(self) -> &'static str {
        match self.0 {
            Some(GpuCapture::Counters) => "Collects counters on the batched PICA path.",
            Some(GpuCapture::Events) => "Per-command events and draw metadata add CPU work.",
            Some(GpuCapture::Draws) => "Snapshots register and shader state. Copying resources adds memory and readback cost.",
            Some(GpuCapture::Full) => "Snapshots every draw with resources. This has the highest CPU, memory and readback cost.",
            None => "Restores the batched PICA path.",
        }
    }

    fn takes_events(self) -> bool {
        self.0
            .is_some_and(|capture| capture != GpuCapture::Counters)
    }

    /// Build the configure command for this mode, validating as the worker
    /// would. Fields that do not apply to the mode are left out.
    pub(crate) fn command(
        self,
        first: &str,
        last: &str,
        budget: &str,
        resources: bool,
        events: &BTreeSet<u32>,
    ) -> Result<DebugCommand, &'static str> {
        let draws = self.0 == Some(GpuCapture::Draws);
        let draw_range = if draws && !(first.trim().is_empty() && last.trim().is_empty()) {
            let parse_id = |text: &str| {
                text.trim()
                    .parse::<u64>()
                    .map_err(|_| "Enter both draw IDs as unsigned 64-bit integers")
            };
            Some([parse_id(first)?, parse_id(last)?])
        } else {
            None
        };
        let max_draws = if draws && !budget.trim().is_empty() {
            Some(
                budget
                    .trim()
                    .parse::<u32>()
                    .map_err(|_| "Snapshot budget must be 1–4096")?,
            )
        } else {
            None
        };
        let command = DebugCommand::GpuConfigure {
            enabled: self.0.is_some(),
            capture: Some(self.0.unwrap_or(GpuCapture::Counters)),
            draw_range,
            max_draws,
            resources: draws.then_some(resources),
            stop_events: if self.takes_events() {
                events.iter().copied().collect()
            } else {
                vec![]
            },
        };
        command.validate()?;
        Ok(command)
    }
}

/// Why capture cannot be configured now, in check order.
pub(crate) fn gpu_block(
    summary: Option<&lotus_session::supervisor::SessionSummary>,
    gate: EditGate,
) -> Option<&'static str> {
    let Some(summary) = summary else {
        return Some("Session or guest changed");
    };
    if !summary.telemetry.state.is_active() {
        Some("The worker is inactive")
    } else if !summary
        .telemetry
        .worker_features
        .contains(GPU_CAPTURE_LEVELS)
    {
        Some("Unsupported · this worker does not advertise GPU capture levels")
    } else if matches!(gate, EditGate::Denied) {
        Some("Control is disabled for this host")
    } else if summary.telemetry.desktop_debug_lease_blocked {
        Some("A different client holds the debugger lease")
    } else if matches!(gate, EditGate::Busy) {
        Some("Applying capture configuration…")
    } else {
        None
    }
}

fn describe(
    mode: Mode,
    range: Option<[u64; 2]>,
    budget: Option<u32>,
    resources: bool,
    events: &[u32],
) -> String {
    let mut text = mode.label().to_owned();
    if mode.0 == Some(GpuCapture::Draws) {
        let range = range.map_or("any draw".into(), |[first, last]| {
            format!("IDs {first}–{last}")
        });
        text.push_str(&format!(
            " · {range} · {} snapshots · resources {}",
            budget.unwrap_or(8),
            if resources { "on" } else { "off" }
        ));
    }
    if !events.is_empty() && mode.takes_events() {
        text.push_str(&format!(
            " · stop events {}",
            events
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    text
}

/// The configure form, bound to one target.
struct CaptureForm {
    target: SessionTarget,
    mode: Mode,
    first: Entity<silvestris::controls::TextField>,
    last: Entity<silvestris::controls::TextField>,
    budget: Entity<silvestris::controls::TextField>,
    resources: bool,
    events: BTreeSet<u32>,
    _fields: [Subscription; 3],
}

/// The GPU inspector panel.
#[derive(Default)]
pub(crate) struct GpuPanel {
    input: PanelInput,
    form: Option<CaptureForm>,
    activity: Option<(SessionTarget, GpuActivity)>,
    request: Option<DebugRequest>,
}

impl GpuPanel {
    /// Push the current update; a form bound to a stale target is dropped.
    pub(crate) fn refresh(
        &mut self,
        update: &Update,
        input: PanelInput,
        cx: &mut Context<'_, Self>,
    ) {
        self.input = input;
        if self
            .form
            .as_ref()
            .is_some_and(|form| !form.target.is_current(&update.inspected, &update.sessions))
        {
            self.form = None;
        }
        self.activity = update.inspection.as_ref().and_then(|snapshot| {
            let target = snapshot.target.as_ref()?;
            let activity = snapshot.view.gpu.as_ref()?;
            target
                .is_current(&update.inspected, &update.sessions)
                .then(|| (target.clone(), activity.clone()))
        });
        self.request = update
            .debug_requests()
            .rev()
            .find(|request| {
                matches!(
                    request.native_command(),
                    Some(DebugCommand::GpuConfigure { .. })
                ) && request
                    .target
                    .is_current(&update.inspected, &update.sessions)
            })
            .cloned();
        cx.notify();
    }

    fn summary(&self) -> Option<lotus_session::supervisor::SessionSummary> {
        let target = self.input.target.as_ref()?;
        target.resolve(&self.input.sessions).cloned()
    }

    fn running(&self) -> bool {
        self.request
            .as_ref()
            .is_some_and(|request| matches!(request.status, DebugStatus::Running))
    }

    fn blocked(&self) -> Option<&'static str> {
        gpu_block(
            self.summary().as_ref(),
            self.input.control.gate(self.running()),
        )
    }

    fn apply(&mut self, command: DebugCommand, cx: &mut Context<'_, Self>) {
        if self.blocked().is_some() {
            return;
        }
        self.form = None;
        if let Some(target) = self.input.target.clone() {
            cx.emit(InspectorIntent::Debug {
                target,
                panel: Panel::Gpu,
                command,
            });
        }
        cx.notify();
    }

    fn open_form(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.blocked().is_some() {
            return;
        }
        let Some(target) = self.input.target.clone() else {
            return;
        };
        let accepted = self
            .summary()
            .and_then(|summary| summary.telemetry.gpu_capture.clone())
            .filter(|accepted| accepted.epoch == target.epoch);
        let first = crate::inspector::field(window, cx, "First draw ID", "Any", false);
        let last = crate::inspector::field(window, cx, "Last draw ID", "Any", false);
        let budget =
            crate::inspector::field(window, cx, "Snapshot budget", "8 (worker default)", false);
        if let Some(accepted) = &accepted {
            if let Some([low, high]) = accepted.draw_range {
                first.update(cx, |field, cx| field.set_text(low.to_string(), cx));
                last.update(cx, |field, cx| field.set_text(high.to_string(), cx));
            }
            if accepted.capture == GpuCapture::Draws {
                budget.update(cx, |field, cx| {
                    field.set_text(accepted.max_draws.to_string(), cx)
                });
            }
        }
        let fields =
            [&first, &last, &budget].map(|field| cx.subscribe(field, |_, _, _, cx| cx.notify()));
        self.form = Some(CaptureForm {
            target: target.clone(),
            mode: accepted
                .as_ref()
                .map_or(Mode(Some(GpuCapture::Draws)), |ack| {
                    Mode(ack.enabled.then_some(ack.capture))
                }),
            first,
            last,
            budget,
            resources: accepted
                .as_ref()
                .is_some_and(|ack| ack.capture == GpuCapture::Draws && ack.resources),
            events: accepted.as_ref().map_or_else(BTreeSet::new, |ack| {
                ack.stop_events.iter().copied().collect()
            }),
            _fields: fields,
        });
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn form_first_text(&self, cx: &gpui::App) -> Option<String> {
        self.form
            .as_ref()
            .map(|form| form.first.read(cx).text().to_owned())
    }

    #[cfg(test)]
    pub(crate) fn form_last_text(&self, cx: &gpui::App) -> Option<String> {
        self.form
            .as_ref()
            .map(|form| form.last.read(cx).text().to_owned())
    }

    #[cfg(test)]
    pub(crate) fn form_first_handle(&self, cx: &gpui::App) -> Option<gpui::FocusHandle> {
        use gpui::Focusable as _;
        self.form
            .as_ref()
            .map(|form| form.first.read(cx).focus_handle(cx))
    }

    #[cfg(test)]
    pub(crate) fn form_last_handle(&self, cx: &gpui::App) -> Option<gpui::FocusHandle> {
        use gpui::Focusable as _;
        self.form
            .as_ref()
            .map(|form| form.last.read(cx).focus_handle(cx))
    }
}

impl EventEmitter<InspectorIntent> for GpuPanel {}

impl GpuPanel {
    fn status_lines(&self, status: Div) -> Div {
        let status = self.requested_line(status);
        let status = self.accepted_line(status);
        self.activity_lines(status)
    }

    /// The pending/latest configure request line for the current target.
    fn requested_line(&self, mut status: Div) -> Div {
        let Some(request) = self
            .request
            .as_ref()
            .filter(|request| Some(&request.target) == self.input.target.as_ref())
        else {
            return status;
        };
        let Some(DebugCommand::GpuConfigure {
            enabled,
            stop_events,
            capture,
            draw_range,
            max_draws,
            resources,
        }) = request.native_command()
        else {
            return status;
        };
        let mode = Mode(enabled.then(|| capture.unwrap_or(GpuCapture::Full)));
        let outcome = match &request.status {
            DebugStatus::Running => "pending",
            DebugStatus::Finished { .. } => "acknowledged",
            DebugStatus::Failed { .. } => "refused",
            DebugStatus::Cancelled { .. } => "cancelled",
            DebugStatus::Expired => "expired",
        };
        status = status.child(format!(
            "Requested ({outcome}) · {}",
            describe(
                mode,
                *draw_range,
                *max_draws,
                resources.unwrap_or(false),
                stop_events
            )
        ));
        if let DebugStatus::Failed { message, .. } = &request.status {
            status = status.child(message.clone());
        }
        status
    }

    /// The last accepted capture mode from the worker summary.
    fn accepted_line(&self, status: Div) -> Div {
        let Some(ack) = self
            .summary()
            .and_then(|summary| summary.telemetry.gpu_capture.clone())
            .filter(|ack| {
                self.input
                    .target
                    .as_ref()
                    .is_some_and(|target| ack.epoch == target.epoch)
            })
        else {
            return status;
        };
        status.child(format!(
            "Last accepted · {}",
            describe(
                Mode(ack.enabled.then_some(ack.capture)),
                ack.draw_range,
                Some(ack.max_draws),
                ack.resources,
                &ack.stop_events
            )
        ))
    }

    /// The current worker activity and loss counters.
    fn activity_lines(&self, mut status: Div) -> Div {
        let Some((_, activity)) = self
            .activity
            .as_ref()
            .filter(|(owner, _)| Some(owner) == self.input.target.as_ref())
        else {
            return status;
        };
        status = status.child(match activity.command_path.as_str() {
            "per_command" => format!(
                "Current · {} on the per-command path",
                Mode(Some(activity.capture)).label()
            ),
            "batched" => "Current · Batched PICA path".into(),
            _ => "Current · Worker path unknown".into(),
        });
        if let Some(counters) = &activity.counters {
            status = status.child(format!(
                "{} lists · {} draws · {} fast-path commands",
                counters.command_lists, counters.draw_calls, counters.fast_path_commands
            ));
        }
        let measured = [
            (activity.snapshots_taken, "snapshots"),
            (activity.snapshots_skipped_budget, "skipped by budget"),
            (activity.lost_draws, "draws lost"),
            (activity.lost_vertices, "vertices lost"),
            (activity.lost_resource_versions, "resource versions lost"),
        ]
        .into_iter()
        .filter_map(|(count, label)| count.map(|count| format!("{count} {label}")))
        .collect::<Vec<_>>();
        if !measured.is_empty() {
            status = status.child(measured.join(" · "));
        }
        status
    }
}

impl Render for GpuPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        if self.form.is_some() {
            return self.render_form(window, cx);
        }
        let palette = theme::palette(cx);
        let blocked = self.blocked();
        let mut buttons = div().flex().flex_wrap().gap_1();
        for (index, mode) in MODES.into_iter().enumerate() {
            let command = mode
                .command("", "", "", false, &BTreeSet::new())
                .expect("valid GPU preset");
            buttons = buttons.child(
                crate::lotus_window::small_button_helper(
                    format!("gpu-preset-{index}"),
                    mode.label(),
                    crate::lotus_window::Tone::Plain,
                    blocked.is_none(),
                )
                .on_click(cx.listener(move |panel, _, _, cx| panel.apply(command.clone(), cx))),
            );
        }
        let mut status = div()
            .flex()
            .flex_none()
            .flex_col()
            .gap_1()
            .p_2()
            .text_size(px(palette.small_size))
            .border_b_1()
            .border_color(palette.border)
            .child(
                buttons.child(
                    crate::lotus_window::small_button_helper(
                        "gpu-configure",
                        "Configure…",
                        crate::lotus_window::Tone::Plain,
                        blocked.is_none(),
                    )
                    .on_click(cx.listener(move |panel, _, window, cx| panel.open_form(window, cx))),
                ),
            );
        if let Some(blocked) = blocked {
            status = status.child(blocked);
        }
        status = self.status_lines(status);
        status.into_any_element()
    }
}

impl GpuPanel {
    fn form_sections(
        &self,
        mode: Mode,
        mut body: gpui::Stateful<Div>,
        cx: &mut Context<'_, Self>,
    ) -> gpui::Stateful<Div> {
        let palette = theme::palette(cx);
        if mode.0 == Some(GpuCapture::Draws) {
            let (first, last, budget) = {
                let form = self.form.as_ref().expect("form checked");
                (form.first.clone(), form.last.clone(), form.budget.clone())
            };
            body = body
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(div().flex_1().min_w_0().child("First draw ID").child(first))
                        .child(div().flex_1().min_w_0().child("Last draw ID").child(last)),
                )
                .child(div().child("Snapshot budget (1–4096)").child(budget))
                .child(
                    silvestris::controls::Checkbox::new(
                        "gpu-copy-resources",
                        "Copy texture, index and vertex bytes",
                    )
                    .checked(self.form.as_ref().expect("form checked").resources)
                    .on_change(cx.listener(
                        move |panel, state: &silvestris::controls::CheckState, _, cx| {
                            if let Some(form) = &mut panel.form {
                                form.resources = *state == silvestris::controls::CheckState::On;
                                cx.notify();
                            }
                        },
                    )),
                );
        }
        if mode.takes_events() {
            body = body.child(
                div()
                    .font_weight(palette.workspace_heading_weight)
                    .child("Pause on PICA events"),
            );
            for (index, name) in EVENTS.into_iter().enumerate() {
                let id = index as u32;
                let checked = self
                    .form
                    .as_ref()
                    .expect("form checked")
                    .events
                    .contains(&id);
                body = body.child(
                    silvestris::controls::Checkbox::new(
                        format!("gpu-event-{id}"),
                        format!("{id} · {name}"),
                    )
                    .checked(checked)
                    .on_change(cx.listener(
                        move |panel, state: &silvestris::controls::CheckState, _, cx| {
                            if let Some(form) = &mut panel.form {
                                if *state == silvestris::controls::CheckState::On {
                                    form.events.insert(id);
                                } else {
                                    form.events.remove(&id);
                                }
                                cx.notify();
                            }
                        },
                    )),
                );
            }
        }
        body
    }

    fn render_form(&mut self, _window: &mut Window, cx: &mut Context<'_, Self>) -> AnyElement {
        let palette = theme::palette(cx);
        let mode = self.form.as_ref().expect("form checked").mode;
        let blocked = self.blocked();
        let command = {
            let form = self.form.as_ref().expect("form checked");
            mode.command(
                form.first.read(cx).text(),
                form.last.read(cx).text(),
                form.budget.read(cx).text(),
                form.resources,
                &form.events,
            )
        };
        let mut body = div()
            .id("gpu-capture-form")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .text_size(px(palette.ui_size))
            .child(
                silvestris::controls::PopUpButton::new(
                    "gpu-capture-mode",
                    "Capture level",
                    MODES.map(|mode| SharedString::from(mode.label())).to_vec(),
                )
                .selected(MODES.iter().position(|item| *item == mode))
                .size(silvestris::controls::ControlSize::Small)
                .on_choose(cx.listener(move |panel, index: &usize, _, cx| {
                    if let Some(form) = &mut panel.form {
                        if let Some(mode) = MODES.get(*index) {
                            form.mode = *mode;
                            cx.notify();
                        }
                    }
                })),
            )
            .child(div().text_color(palette.text_secondary).child(mode.cost()));
        body = self.form_sections(mode, body, cx);
        let error = blocked.or_else(|| command.as_ref().err().copied());
        let enabled = blocked.is_none() && command.is_ok();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(body)
            .child(self.form_footer(error, enabled, &command, cx))
            .into_any_element()
    }

    /// The form footer: the blocking/error line plus Apply/Cancel.
    fn form_footer(
        &self,
        error: Option<&'static str>,
        enabled: bool,
        command: &Result<DebugCommand, &'static str>,
        cx: &mut Context<'_, Self>,
    ) -> Div {
        let palette = theme::palette(cx);
        let command = command.clone();
        div()
            .flex_none()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(palette.border)
            .text_size(px(palette.ui_size))
            .children(error)
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        crate::lotus_window::small_button_helper(
                            "gpu-capture-apply",
                            "Apply",
                            crate::lotus_window::Tone::Primary,
                            enabled,
                        )
                        .on_click(cx.listener(move |panel, _, _, cx| {
                            if let Ok(command) = &command {
                                panel.apply(command.clone(), cx);
                            }
                        })),
                    )
                    .child(
                        crate::lotus_window::small_button_helper(
                            "gpu-capture-cancel",
                            "Cancel",
                            crate::lotus_window::Tone::Plain,
                            true,
                        )
                        .on_click(cx.listener(move |panel, _, _, cx| {
                            panel.form = None;
                            cx.notify();
                        })),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(
        state: lotus_session::SessionState,
        features: bool,
    ) -> lotus_session::supervisor::SessionSummary {
        let mut telemetry = lotus_session::telemetry::Telemetry::new();
        telemetry.state = state;
        if features {
            telemetry.worker_features =
                std::sync::Arc::new(BTreeSet::from([GPU_CAPTURE_LEVELS.into()]));
        }
        lotus_session::supervisor::SessionSummary {
            info: lotus_session::supervisor::SessionInfo {
                id: "fixture".into(),
                kind: lotus_session::supervisor::SessionKind::Secondary { parent: None },
                asset: Some("fixture.3dsx".into()),
                created_unix_ms: 1,
            },
            telemetry,
        }
    }

    #[test]
    fn block_reasons_follow_check_order() {
        assert_eq!(
            gpu_block(None, EditGate::Allowed),
            Some("Session or guest changed")
        );
        assert_eq!(
            gpu_block(
                Some(&summary(lotus_session::SessionState::Stopped, true)),
                EditGate::Allowed
            ),
            Some("The worker is inactive")
        );
        assert_eq!(
            gpu_block(
                Some(&summary(lotus_session::SessionState::Paused, false)),
                EditGate::Allowed
            ),
            Some("Unsupported · this worker does not advertise GPU capture levels")
        );
        assert_eq!(
            gpu_block(
                Some(&summary(lotus_session::SessionState::Paused, true)),
                EditGate::Denied
            ),
            Some("Control is disabled for this host")
        );
        assert_eq!(
            gpu_block(
                Some(&summary(lotus_session::SessionState::Paused, true)),
                EditGate::Busy
            ),
            Some("Applying capture configuration…")
        );
        assert_eq!(
            gpu_block(
                Some(&summary(lotus_session::SessionState::Paused, true)),
                EditGate::Allowed
            ),
            None,
            "a supported controlled session may configure"
        );
    }

    #[test]
    fn capture_form_sends_only_applicable_fields_and_validates_protocol_bounds() {
        let events = BTreeSet::from([0, 2, 7]);
        let draws = Mode(Some(GpuCapture::Draws));
        for (first, last, budget) in [
            ("1", "", ""),
            ("2", "1", ""),
            ("", "", "0"),
            ("", "", "4097"),
            ("0", "18446744073709551616", ""),
        ] {
            assert!(
                draws.command(first, last, budget, true, &events).is_err(),
                "{first}/{last}/{budget} is invalid"
            );
        }
        assert!(matches!(
            draws.command("0", "18446744073709551615", "4096", true, &events).unwrap(),
            DebugCommand::GpuConfigure { enabled: true, capture: Some(GpuCapture::Draws), draw_range: Some([0, u64::MAX]),
                max_draws: Some(4096), resources: Some(true), stop_events } if stop_events == [0, 2, 7]
        ));
        for mode in [Mode(None), Mode(Some(GpuCapture::Counters))] {
            assert!(matches!(
                mode.command("9", "1", "0", true, &events).unwrap(),
                DebugCommand::GpuConfigure { enabled, capture: Some(GpuCapture::Counters), draw_range: None,
                    max_draws: None, resources: None, stop_events } if enabled == mode.0.is_some() && stop_events.is_empty()
            ));
        }
    }

    #[test]
    fn mounted_capture_form_accepts_typed_draw_ids_and_discards_an_old_epoch() {
        use gpui::TestAppContext;
        use std::sync::Mutex;
        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let mut summary = summary(lotus_session::SessionState::Paused, true);
        summary.telemetry.epoch = 2;
        let detached_slot: std::rc::Rc<
            Mutex<Option<crate::desktop_controller::DetachedController>>,
        > = std::rc::Rc::new(Mutex::new(None));
        let slot = detached_slot.clone();
        let (view, cx) = app.add_window_view(move |window, cx| {
            let (mut view, detached) = crate::lotus_window::test_preview_detached(window, cx);
            *slot.lock().expect("slot") = Some(detached);
            crate::lotus_window::show_panel_of(&mut view, Panel::Gpu, cx);
            view
        });
        let detached = detached_slot
            .lock()
            .expect("slot")
            .take()
            .expect("detached ends");
        let publish = |epoch: u64| {
            let mut updated = summary.clone();
            updated.telemetry.epoch = epoch;
            detached.publish(Update {
                sessions: std::sync::Arc::new(vec![updated]),
                control: true,
                selected: "fixture".into(),
                inspected: "fixture".into(),
                ..Update::default()
            });
        };
        publish(2);
        cx.simulate_resize(gpui::size(px(1400.), px(900.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let configure = cx.debug_bounds("gpu-configure").expect("configure button");
        cx.simulate_click(configure.center(), gpui::Modifiers::default());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let handle = crate::lotus_window::gpu_form_first_handle(&view, cx).expect("form open");
            window.focus(&handle, cx);
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("1 0");
        cx.update(|window, cx| {
            assert_eq!(
                crate::lotus_window::gpu_form_first_text(&view, cx).as_deref(),
                Some("10")
            );
            let handle = crate::lotus_window::gpu_form_last_handle(&view, cx).expect("form open");
            window.focus(&handle, cx);
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("2 0");
        cx.update(|window, cx| {
            assert_eq!(
                crate::lotus_window::gpu_form_last_text(&view, cx).as_deref(),
                Some("20")
            );
            assert!(crate::lotus_window::held_keys_of(&view, cx).is_empty());
            publish(3);
            window.draw(cx).clear(cx);
        });
        assert!(
            cx.debug_bounds("gpu-capture-form").is_none(),
            "an old-epoch form is discarded"
        );
    }
}
