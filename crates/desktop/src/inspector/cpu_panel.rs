//! The CPU inspector controls: core selection, address navigation and
//! execution commands. The register rows themselves render in the pane's
//! row table; this panel owns the controls above them and the two forms.

use gpui::{
    div, px, Context, Div, EventEmitter, IntoElement, ParentElement, Render, Styled, Window,
};
use lotus_protocol::debug::{DebugCommand, SourceStepMode};

use super::inspector_intent::InspectorIntent;
use super::panel_input::{EditGate, PanelInput};
use crate::desktop_controller::DebugStatus;
use crate::inspection::{self, CpuAddress, Panel, SessionTarget};
use crate::theme;

/// The open CPU form.
/// Which CPU form the submit button belongs to (its label differs).
#[derive(Clone, Copy, PartialEq, Eq)]
enum FormKind {
    Address,
    Register,
}

pub(crate) enum CpuForm {
    Address {
        input: super::Input,
        thumb: bool,
    },
    Register {
        input: super::Input,
        core: u32,
        register: u32,
    },
}

/// Row key to register index, for the pane's clickable register rows.
pub(crate) fn register_index(key: &str) -> Option<u32> {
    match key {
        "CPSR" => Some(16),
        "FPSCR" => Some(81),
        "FPEXC" => Some(82),
        _ => {
            let (prefix, digits) = key.split_at_checked(1)?;
            let index = digits.parse::<u32>().ok()?;
            match prefix {
                "r" if index < 16 => Some(index),
                "s" if index < 64 => Some(index + 17),
                _ => None,
            }
        }
    }
}

fn register_name(index: u32) -> String {
    match index {
        0..=15 => format!("r{index}"),
        16 => "CPSR".into(),
        17..=80 => format!("s{}", index - 17),
        81 => "FPSCR".into(),
        _ => "FPEXC".into(),
    }
}

/// Why CPU execution controls are blocked, in check order.
pub(crate) fn cpu_edit_block(
    summary: Option<&lotus_session::supervisor::SessionSummary>,
    gate: EditGate,
) -> Option<&'static str> {
    let Some(summary) = summary else {
        return Some("Session or guest changed");
    };
    if matches!(gate, EditGate::Denied) {
        Some("Control is disabled for this host")
    } else if summary.telemetry.desktop_debug_lease_blocked {
        Some("A different client holds the debugger lease")
    } else if summary.telemetry.backend_name == "AZAHAR" {
        Some("CPU execution controls and register edits require CITnLO")
    } else if summary.telemetry.playing
        || summary.telemetry.state != lotus_session::SessionState::Paused
    {
        Some("Pause the guest to use CPU execution controls or edit registers")
    } else if matches!(gate, EditGate::Busy) {
        Some("Waiting for the CPU command")
    } else {
        None
    }
}

/// The CPU inspector panel.
#[derive(Default)]
pub(crate) struct CpuPanel {
    input: PanelInput,
    snapshot: Option<inspection::InspectionSnapshot>,
    query: inspection::CpuQuery,
    offset: u64,
    form: Option<CpuForm>,
    bound_target: Option<SessionTarget>,
}

impl CpuPanel {
    /// Push the current update.
    pub(crate) fn set_snapshot(
        &mut self,
        input: PanelInput,
        snapshot: Option<inspection::InspectionSnapshot>,
        query: inspection::CpuQuery,
        offset: u64,
        cx: &mut Context<'_, Self>,
    ) {
        if self.bound_target != input.target {
            self.bound_target = input.target.clone();
            self.form = None;
        }
        self.input = input;
        self.snapshot = snapshot;
        self.query = query;
        self.offset = offset;
        cx.notify();
    }

    /// Open the register-edit form for a clicked register row.
    pub(crate) fn open_register(
        &mut self,
        core: u32,
        register: u32,
        text: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.query.core != core || self.edit_block().is_some() {
            return;
        }
        self.form = Some(CpuForm::Register {
            input: super::Input::new(window, cx, "Register value", format!("0x{text}")),
            core,
            register,
        });
        cx.notify();
    }

    fn summary(&self) -> Option<lotus_session::supervisor::SessionSummary> {
        let target = self.input.target.as_ref()?;
        target.resolve(&self.input.sessions).cloned()
    }

    fn running(&self) -> bool {
        let Some(target) = self.input.target.as_ref() else {
            return false;
        };
        self.input.history.iter().any(|request| {
            &request.target == target
                && request.panel == Panel::Cpu
                && matches!(request.status, DebugStatus::Running)
        })
    }

    fn edit_block(&self) -> Option<&'static str> {
        cpu_edit_block(
            self.summary().as_ref(),
            self.input.control.gate(self.running()),
        )
    }

    fn cpu_view(&self) -> Option<&inspection::InspectionSnapshot> {
        self.snapshot
            .as_ref()
            .filter(|snap| snap.offset.is_some() && snap.view.error.is_none())
    }

    fn select_query(&self, query: inspection::CpuQuery, cx: &mut Context<'_, Self>) {
        if let Some(target) = &self.input.target {
            let selection =
                inspection::InspectionSelection::with_offset(Panel::Cpu, target, self.offset)
                    .with_cpu(target, query);
            cx.emit(InspectorIntent::SelectInspection(selection));
        }
    }

    fn debug(&self, command: DebugCommand, cx: &mut Context<'_, Self>) {
        if let Some(target) = &self.input.target {
            cx.emit(InspectorIntent::Debug {
                target: target.clone(),
                panel: Panel::Cpu,
                command,
            });
        }
    }

    #[cfg(test)]
    pub(crate) fn address_field(&self) -> Option<gpui::Entity<silvestris::controls::TextField>> {
        match &self.form {
            Some(CpuForm::Address { input, .. }) => Some(input.field_entity()),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn register_form(
        &self,
    ) -> Option<(gpui::Entity<silvestris::controls::TextField>, u32, u32)> {
        match &self.form {
            Some(CpuForm::Register {
                input,
                core,
                register,
            }) => Some((input.field_entity(), *core, *register)),
            _ => None,
        }
    }
}

impl EventEmitter<InspectorIntent> for CpuPanel {}

impl CpuPanel {
    fn navigation_row(
        &self,
        mut controls: Div,
        query: inspection::CpuQuery,
        cx: &mut Context<'_, Self>,
    ) -> Div {
        if let Some(CpuAddress { address, thumb }) = query.address {
            let span = 64.min(4096 - address % 4096);
            let mut navigation = div().flex().flex_wrap().gap_1();
            for (id, label, destination) in [
                ("cpu-previous", "Previous", address.checked_sub(64)),
                ("cpu-next", "Next", address.checked_add(span)),
            ] {
                navigation = navigation.child(
                    crate::lotus_window::small_button_helper(
                        id,
                        label,
                        crate::lotus_window::Tone::Plain,
                        destination.is_some(),
                    )
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        if let Some(destination) = destination {
                            let mut next = panel.query;
                            next.address = Some(CpuAddress {
                                address: destination,
                                thumb,
                            });
                            panel.select_query(next, cx);
                            cx.notify();
                        }
                    })),
                );
            }
            controls = controls.child(navigation);
        }
        controls
    }

    fn actions_row(
        &self,
        mut controls: Div,
        target: &SessionTarget,
        cpu_view: &Option<inspection::InspectionSnapshot>,
        thumb: Option<bool>,
        query: inspection::CpuQuery,
        cx: &mut Context<'_, Self>,
    ) -> Div {
        let blocked = self.edit_block();
        let executable = cpu_view.is_some() && blocked.is_none();
        let (commands, note) = step_commands(cpu_view, executable, thumb, query);
        if note {
            controls =
                controls.child("Run to address requires the core's current instruction mode");
        }
        let mut actions = div().flex().flex_wrap().gap_1();
        for StepCommand {
            label,
            command,
            enabled,
        } in commands
        {
            let query_at_render = query;
            actions = actions.child(
                crate::lotus_window::small_button_helper(
                    format!("debug-{label}"),
                    label,
                    crate::lotus_window::Tone::Plain,
                    enabled,
                )
                .on_click(cx.listener(move |panel, _, _, cx| {
                    if enabled
                        && panel.query == query_at_render
                        && (!command.mutates() || panel.edit_block().is_none())
                    {
                        panel.debug(command.clone(), cx);
                    }
                })),
            );
        }
        if let Some(button) = self.open_memory_button(target, cpu_view, query, cx) {
            actions = actions.child(button);
        }
        controls.child(actions).children(blocked.map(str::to_owned))
    }

    /// "Open in Memory" for the query address, else the current PC (r15).
    fn open_memory_button(
        &self,
        target: &SessionTarget,
        cpu_view: &Option<inspection::InspectionSnapshot>,
        query: inspection::CpuQuery,
        cx: &mut Context<'_, Self>,
    ) -> Option<silvestris::controls::Button> {
        let address = query.address.map(|location| location.address).or_else(|| {
            cpu_view.as_ref().and_then(|snap| {
                snap.view
                    .rows
                    .iter()
                    .find(|row| row.key == "r15")
                    .and_then(|row| u32::from_str_radix(&row.value, 16).ok())
            })
        })?;
        let target = target.clone();
        Some(
            crate::lotus_window::small_button_helper(
                "cpu-open-memory",
                "Open in Memory",
                crate::lotus_window::Tone::Plain,
                true,
            )
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(InspectorIntent::JumpToMemory {
                    target: target.clone(),
                    address,
                });
            })),
        )
    }
    fn core_popup(
        &self,
        core_count: u32,
        query: inspection::CpuQuery,
        cx: &mut Context<'_, Self>,
    ) -> silvestris::controls::PopUpButton {
        silvestris::controls::PopUpButton::new(
            "cpu-core",
            "CPU core",
            (0..core_count)
                .map(|i| format!("ARM11 {i}").into())
                .collect(),
        )
        .size(silvestris::controls::ControlSize::Small)
        .selected(Some(query.core as usize))
        .on_choose(cx.listener(move |panel, index: &usize, _, cx| {
            if *index < core_count as usize {
                let mut next = panel.query;
                next.core = *index as u32;
                if matches!(panel.form, Some(CpuForm::Register { .. })) {
                    panel.form = None;
                }
                panel.select_query(next, cx);
                cx.notify();
            }
        }))
    }

    fn header_row(
        &self,
        core_count: u32,
        thumb: Option<bool>,
        query: inspection::CpuQuery,
        cx: &mut Context<'_, Self>,
    ) -> Div {
        let seg = div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_1()
            .p_2()
            .text_size(px(theme::palette(cx).small_size))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child(self.core_popup(core_count, query, cx))
                    .child(
                        crate::lotus_window::small_button_helper(
                            "cpu-open-address",
                            "Go to address",
                            crate::lotus_window::Tone::Plain,
                            true,
                        )
                        .on_click(cx.listener(
                            move |panel, _, window, cx| {
                                let (text, thumb) = panel.query.address.map_or_else(
                                    || (String::new(), thumb.unwrap_or(false)),
                                    |CpuAddress { address, thumb }| {
                                        (format!("0x{address:08x}"), thumb)
                                    },
                                );
                                panel.form = Some(CpuForm::Address {
                                    input: super::Input::new(window, cx, "Guest address", text),
                                    thumb,
                                });
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        crate::lotus_window::small_button_helper(
                            "cpu-follow-pc",
                            "Follow PC",
                            crate::lotus_window::Tone::Plain,
                            query.address.is_some(),
                        )
                        .on_click(cx.listener(move |panel, _, _, cx| {
                            let mut next = panel.query;
                            next.address = None;
                            panel.form = None;
                            panel.select_query(next, cx);
                            cx.notify();
                        })),
                    ),
            )
            .child(query.address.map_or_else(
                || "Following PC".into(),
                |CpuAddress { address, thumb }| {
                    format!("0x{address:08x} · {}", if thumb { "Thumb" } else { "ARM" })
                },
            ));
        seg
    }
}

/// One CPU action button, with whether it can run now.
struct StepCommand {
    label: &'static str,
    command: DebugCommand,
    enabled: bool,
}

/// The step-family commands for the actions row, plus whether the query
/// address's instruction mode disagrees with the core's current mode.
fn step_commands(
    cpu_view: &Option<inspection::InspectionSnapshot>,
    executable: bool,
    thumb: Option<bool>,
    query: inspection::CpuQuery,
) -> (Vec<StepCommand>, bool) {
    let core = query.core;
    let mut commands = vec![
        (
            "Backtrace",
            DebugCommand::Backtrace { core, limit: 32 },
            cpu_view.is_some(),
        ),
        ("Step", DebugCommand::Step { core, count: 1 }, executable),
        ("Over", DebugCommand::StepOver { core }, executable),
        ("Out", DebugCommand::StepOut { core }, executable),
        ("Back", DebugCommand::ReverseStep { core }, executable),
    ];
    // Source-line steps (#77) need a bound ELF, which the ELF symbol row shows.
    let symbols = cpu_view
        .as_ref()
        .is_some_and(|snap| snap.view.rows.iter().any(|row| row.key == "ELF symbol"));
    for (label, mode) in [
        ("Step line", SourceStepMode::Into),
        ("Over line", SourceStepMode::Over),
        ("Out line", SourceStepMode::Out),
    ] {
        commands.push((
            label,
            DebugCommand::SourceStep {
                core,
                mode,
                max_instructions: 10_000,
            },
            executable && symbols,
        ));
    }
    let mut mismatched = false;
    if let Some(CpuAddress {
        address,
        thumb: address_thumb,
    }) = query.address
    {
        commands.push((
            "Run to address",
            DebugCommand::RunTo { core, address },
            executable && thumb == Some(address_thumb),
        ));
        mismatched = thumb.is_some_and(|current| current != address_thumb);
    }
    (
        commands
            .into_iter()
            .map(|(label, command, enabled)| StepCommand {
                label,
                command,
                enabled,
            })
            .collect(),
        mismatched,
    )
}

impl Render for CpuPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let Some(target) = self.input.target.clone() else {
            return div()
                .child("Select a session to inspect")
                .into_any_element();
        };
        let cpu_view = self.cpu_view().cloned();
        let core_count = cpu_view
            .as_ref()
            .and_then(|snap| snap.view.arm11_cores)
            .unwrap_or(4);
        let thumb = cpu_view.as_ref().and_then(|snap| {
            snap.view
                .rows
                .iter()
                .find(|row| row.key == "CPSR")
                .map(|row| row.value.ends_with(" · Thumb"))
        });
        let query = self.query;
        let mut controls = self.header_row(core_count, thumb, query, cx);
        controls = self.navigation_row(controls, query, cx);
        if self.form.is_some() {
            let form = self.form.take().expect("form checked");
            controls = controls.child(self.render_form(&form, cx));
            self.form = Some(form);
        }
        let session_state = self.summary().map(|summary| {
            if summary.telemetry.playing {
                "Running".to_owned()
            } else {
                format!("{:?}", summary.telemetry.state)
            }
        });
        controls = controls.child(format!(
            "{} · epoch {}",
            session_state.as_deref().unwrap_or("Unavailable"),
            target.epoch
        ));
        let controls = self.actions_row(controls, &target, &cpu_view, thumb, query, cx);
        controls.into_any_element()
    }
}

impl CpuPanel {
    fn render_form(&mut self, form: &CpuForm, cx: &mut Context<'_, Self>) -> Div {
        let palette = theme::palette(cx);
        let mut body = div().flex().flex_col().gap_2().px_2().pb_2();
        let mut command = None;
        let mut jump = None;
        let validation = match form {
            CpuForm::Address { input, thumb } => {
                let (next_body, outcome) = self.address_fields(body, input, *thumb, cx);
                body = next_body;
                match outcome {
                    Ok(location) => {
                        jump = Some(location);
                        None
                    }
                    Err(error) => Some(error),
                }
            }
            CpuForm::Register {
                input,
                core,
                register,
            } => {
                body = body.child(input.render(
                    &format!("New value for core {core} {}", register_name(*register)),
                    cx,
                ));
                match input.number("Register value", cx) {
                    Ok(value) => {
                        command = Some(DebugCommand::WriteRegister {
                            core: *core,
                            register: *register,
                            value,
                        });
                        self.edit_block().map(str::to_owned)
                    }
                    Err(error) => Some(error),
                }
            }
        };
        if let Some(error) = &validation {
            body = body.child(
                div()
                    .text_color(palette.text_secondary)
                    .child(error.clone()),
            );
        }
        let kind = if matches!(form, CpuForm::Address { .. }) {
            FormKind::Address
        } else {
            FormKind::Register
        };
        body.child(self.form_buttons(jump, command, kind, validation.is_none(), cx))
    }

    fn address_fields(
        &self,
        body: Div,
        input: &super::Input,
        thumb: bool,
        cx: &mut Context<'_, Self>,
    ) -> (Div, Result<CpuAddress, String>) {
        let body = body.child(input.render("Guest address", cx)).child(
            silvestris::controls::PopUpButton::new(
                "cpu-address-mode",
                "Instruction mode",
                vec!["ARM".into(), "Thumb".into()],
            )
            .size(silvestris::controls::ControlSize::Small)
            .selected(Some(usize::from(thumb)))
            .on_choose(cx.listener(move |panel, index: &usize, _, cx| {
                if let Some(CpuForm::Address { thumb, .. }) = &mut panel.form {
                    *thumb = *index == 1;
                    cx.notify();
                }
            })),
        );
        let outcome = match input.number::<u32>("Address", cx) {
            Ok(address) if address.is_multiple_of(if thumb { 2 } else { 4 }) => {
                Ok(CpuAddress { address, thumb })
            }
            Ok(_) => Err("Align the address to the selected instruction mode".into()),
            Err(error) => Err(error),
        };
        (body, outcome)
    }

    fn form_buttons(
        &self,
        jump: Option<CpuAddress>,
        command: Option<DebugCommand>,
        kind: FormKind,
        valid: bool,
        cx: &mut Context<'_, Self>,
    ) -> Div {
        div()
            .flex()
            .gap_1()
            .child(
                crate::lotus_window::small_button_helper(
                    "cpu-form-submit",
                    if jump.is_some() || (command.is_none() && kind == FormKind::Address) {
                        "Go"
                    } else {
                        "Write register"
                    },
                    crate::lotus_window::Tone::Plain,
                    valid,
                )
                .on_click(cx.listener(move |panel, _, _, cx| {
                    if let Some(location) = jump {
                        let mut next = panel.query;
                        next.address = Some(location);
                        panel.form = None;
                        panel.select_query(next, cx);
                    } else if let Some(command) =
                        command.as_ref().filter(|_| panel.edit_block().is_none())
                    {
                        panel.form = None;
                        panel.debug(command.clone(), cx);
                    } else {
                        return;
                    }
                    cx.notify();
                })),
            )
            .child(
                crate::lotus_window::small_button_helper(
                    "cpu-form-cancel",
                    "Cancel",
                    crate::lotus_window::Tone::Plain,
                    true,
                )
                .on_click(cx.listener(move |panel, _, _, cx| {
                    panel.form = None;
                    cx.notify();
                })),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(backend: &str, playing: bool) -> lotus_session::supervisor::SessionSummary {
        let mut telemetry = lotus_session::telemetry::Telemetry::new();
        telemetry.state = if playing {
            lotus_session::SessionState::Running
        } else {
            lotus_session::SessionState::Paused
        };
        telemetry.playing = playing;
        telemetry.backend_name = backend.into();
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
            cpu_edit_block(None, EditGate::Allowed),
            Some("Session or guest changed")
        );
        let citnlo = summary("CITnLO", false);
        assert_eq!(
            cpu_edit_block(Some(&citnlo), EditGate::Denied),
            Some("Control is disabled for this host")
        );
        let azahar = summary("AZAHAR", false);
        assert_eq!(
            cpu_edit_block(Some(&azahar), EditGate::Allowed),
            Some("CPU execution controls and register edits require CITnLO")
        );
        let running = summary("CITnLO", true);
        assert_eq!(
            cpu_edit_block(Some(&running), EditGate::Allowed),
            Some("Pause the guest to use CPU execution controls or edit registers")
        );
        assert_eq!(
            cpu_edit_block(Some(&citnlo), EditGate::Busy),
            Some("Waiting for the CPU command")
        );
        assert_eq!(
            cpu_edit_block(Some(&citnlo), EditGate::Allowed),
            None,
            "a paused controlled CITnLO session may step"
        );
    }

    #[test]
    fn register_indices_cover_gp_and_vfp_names() {
        assert_eq!(register_index("r0"), Some(0));
        assert_eq!(register_index("r15"), Some(15));
        assert_eq!(register_index("r16"), None);
        assert_eq!(register_index("CPSR"), Some(16));
        assert_eq!(register_index("s63"), Some(80));
        assert_eq!(register_index("s64"), None);
        assert_eq!(register_index("FPSCR"), Some(81));
        assert_eq!(register_index("FPEXC"), Some(82));
        assert_eq!(register_index("pc"), None);
        assert_eq!(register_name(3), "r3");
        assert_eq!(register_name(17), "s0");
        assert_eq!(register_name(82), "FPEXC");
    }
}
