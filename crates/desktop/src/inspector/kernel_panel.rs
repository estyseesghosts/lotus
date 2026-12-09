//! The Threads inspector view (kernel objects).
//!
//! One entity per target selection lives in `KernelPanel` state; the panel
//! renders processes, threads, thread registers and handles, and asks the
//! window through intents. `SelectThread` below replaces the closure that
//! used to take `&mut LotusWindow` (H1 step 2.5).

use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, AnyElement, Context, Div, EventEmitter, InteractiveElement, IntoElement,
    ParentElement, Render, StatefulInteractiveElement, Styled, Window,
};
use lotus_protocol::debug::DebugCommand;
use serde_json::Value;

use super::inspector_intent::InspectorIntent;
use super::kernel_view::{kernel_view_model, KernelState, KernelView};
use super::panel_input::PanelInput;
use crate::desktop_controller::Command;
use crate::inspection::{self, CpuAddress, Panel, SessionTarget};
use crate::inspector::Input;
use crate::theme;

/// The Threads inspector panel.
#[derive(Default)]
pub(crate) struct KernelPanel {
    input: PanelInput,
    view: KernelView,
    state: KernelState,
    snapshot: Option<inspection::InspectionSnapshot>,
    bound_target: Option<SessionTarget>,
}

/// Register-edit permissions for the selected thread.
#[derive(Clone, Copy)]
struct RegisterAccess {
    permitted: bool,
    paused: bool,
}

impl KernelPanel {
    /// Push the current input, summary, reply and history.
    pub(crate) fn set_snapshot(
        &mut self,
        input: &PanelInput,
        summary: Option<&lotus_session::supervisor::SessionSummary>,
        snapshot: &Option<inspection::InspectionSnapshot>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.bound_target != input.target {
            self.bound_target = input.target.clone();
            self.state = KernelState::default();
        }
        let target = input.target.clone();
        self.input = input.clone();
        self.snapshot = snapshot.clone();
        self.view = match (&target, summary) {
            (Some(target), Some(summary)) => kernel_view_model(
                target,
                summary,
                snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.view.data.as_deref()),
                &input.history.iter().cloned().collect::<Vec<_>>(),
                &self.state,
            ),
            _ => KernelView::default(),
        };
        cx.notify();
    }

    fn select_process(&mut self, process: u32, cx: &mut Context<'_, Self>) {
        self.state = KernelState {
            process: Some(process),
            ..KernelState::default()
        };
        cx.notify();
    }

    fn select_thread(&mut self, thread: u32, cx: &mut Context<'_, Self>) {
        self.state.thread = Some(thread);
        self.state.edit = None;
        if self
            .view
            .flags
            .contains(crate::inspector::kernel_view::KernelFlags::ADVANCED)
        {
            if let (Some(target), Some(process)) = (self.input.target.clone(), self.view.process) {
                cx.emit(InspectorIntent::Controller(Command::KernelAt {
                    target,
                    process,
                    thread,
                    command: DebugCommand::ThreadRegisters { thread },
                }));
            }
        }
        cx.notify();
    }

    fn kernel_at(&self, command: DebugCommand, cx: &mut Context<'_, Self>) {
        if self.view.running {
            return;
        }
        if let (Some(target), Some(process), Some(thread)) = (
            self.input.target.clone(),
            self.view.process,
            self.view.thread,
        ) {
            cx.emit(InspectorIntent::Controller(Command::KernelAt {
                target,
                process,
                thread,
                command,
            }));
        }
    }

    fn button(
        &self,
        id: &'static str,
        label: &'static str,
        permitted: bool,
        cx: &mut Context<'_, Self>,
        command: DebugCommand,
    ) -> silvestris::controls::Button {
        let enabled = permitted && !self.view.running;
        crate::lotus_window::small_button_helper(
            id,
            label,
            crate::lotus_window::Tone::Plain,
            enabled,
        )
        .on_click(cx.listener(move |panel, _, _, cx| {
            if enabled {
                panel.kernel_at(command.clone(), cx);
            }
        }))
    }
}

impl EventEmitter<InspectorIntent> for KernelPanel {}

fn list(
    title: &'static str,
    rows: &[super::kernel_view::NamedRow],
    selected: Option<u32>,
    cx: &mut Context<'_, KernelPanel>,
    on_select: impl Fn(&mut KernelPanel, u32, &mut Context<'_, KernelPanel>) + 'static,
) -> AnyElement {
    let visible = rows.len().clamp(1, 6) as f32;
    let theme = theme::palette(cx);
    let rows = rows.to_vec();
    let select = std::rc::Rc::new(on_select);
    let weak = cx.entity().downgrade();
    silvestris::controls::table::virtual_table(title, rows.len(), move |range, _, cx| {
        let weak = weak.clone();
        let _selected2 = selected;
        range
            .map(|index| {
                let row = &rows[index];
                let (id, text) = (row.id, row.name.clone());
                let select = select.clone();
                let select = select.clone();
                let weak = weak.clone();
                silvestris::controls::table::code_row((title, index), 26.0, cx)
                    .when(Some(id) == selected, |row| row.bg(theme.action_pressed))
                    .hover(|row| row.bg(theme.action_hover))
                    .cursor_pointer()
                    .child(text.clone())
                    .on_click(move |_, _, cx| {
                        weak.update(cx, |panel, cx| {
                            select(panel, id, cx);
                        })
                        .ok();
                    })
            })
            .collect()
    })
    .h(crate::ui_scale::ui_px(visible * 26.0, cx))
    .flex_none()
    .into_any_element()
}

impl KernelPanel {
    fn process_section(
        &self,
        mut body: gpui::Stateful<Div>,
        view: &KernelView,
        cx: &mut Context<'_, Self>,
    ) -> gpui::Stateful<Div> {
        if view.processes.is_empty() {
            body = body.child("No guest processes.");
        } else {
            body = body.child("Processes").child(list(
                "kernel-processes",
                &view.processes,
                view.process,
                cx,
                |panel, id, cx| {
                    panel.select_process(id, cx);
                },
            ));
        }
        body
    }

    fn thread_section(
        &mut self,
        mut body: gpui::Stateful<Div>,
        view: &KernelView,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> gpui::Stateful<Div> {
        if view.threads.is_empty() {
            body = body.child("No threads in this process.");
        } else {
            body = body.child("Threads").child(list(
                "kernel-threads",
                &view.threads,
                view.thread,
                cx,
                |panel, id, cx| {
                    panel.select_thread(id, cx);
                },
            ));
        }
        if !view
            .flags
            .contains(crate::inspector::kernel_view::KernelFlags::ADVANCED)
        {
            body = body.child("This worker exposes process and thread snapshots. Thread registers, suspension, handles and cycle reports require CITnLO.");
        }
        if let Some(line) = &view.thread_line {
            body = body.child(line.clone());
        }
        for edge in &view.edges {
            body = body.child(edge.clone());
        }
        if view
            .flags
            .contains(crate::inspector::kernel_view::KernelFlags::ADVANCED)
            && view.thread.is_some()
        {
            body = body.child(self.thread_details(window, cx));
        }
        body.child(self.handles_section(cx))
    }

    fn deadlock_section(
        &self,
        mut body: gpui::Stateful<Div>,
        view: &KernelView,
        cx: &mut Context<'_, Self>,
    ) -> gpui::Stateful<Div> {
        if let Some(scope) = &view.deadlock_scope {
            body = body.child(format!("Scope · {scope}"));
            if view.deadlock_cycles.is_empty() {
                body = body.child("The worker reported no mutex cycles.");
            }
            for cycle in &view.deadlock_cycles {
                body = body.child(cycle.clone());
            }
        }
        if let Some(raw) = &view.deadlock_raw {
            body = body.child(
                div()
                    .id("kernel-deadlock-raw")
                    .max_h(crate::ui_scale::ui_px(120.0, cx))
                    .overflow_y_scroll()
                    .font_family(theme::palette(cx).mono)
                    .child(raw.clone()),
            );
        }
        body
    }
}

impl Render for KernelPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let mut body = div()
            .id("kernel-panel")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_2()
            .p_2()
            .text_size(px(theme::palette(cx).small_size))
            .overflow_y_scroll();
        let Some(target) = self.input.target.clone() else {
            return div()
                .child("Select a session to inspect")
                .into_any_element();
        };
        body = body.child(format!("{} · epoch {}", target.id, target.epoch));
        if let Some(error) = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.view.error.as_ref())
        {
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(body.child(error.message.clone()))
                .into_any_element();
        }
        let Some(_data) = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.view.data.as_deref())
        else {
            return div()
                .child("Loading processes and threads…")
                .into_any_element();
        };
        let view = self.view.clone();
        body = self.process_section(body, &view, cx);
        if view.process.is_some() {
            body = self.thread_section(body, &view, window, cx);
        }
        let can_read = view
            .flags
            .contains(crate::inspector::kernel_view::KernelFlags::ADVANCED)
            && !view.running;
        body = body.child(self.action_button(
            "kernel-deadlocks",
            "Inspect wait cycles",
            DebugCommand::Deadlocks,
            can_read,
            cx,
        ));
        body = self.deadlock_section(body, &view, cx);
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(body)
            .into_any_element()
    }
}

impl KernelPanel {
    fn action_button(
        &self,
        id: &'static str,
        label: &'static str,
        command: DebugCommand,
        permitted: bool,
        cx: &mut Context<'_, Self>,
    ) -> silvestris::controls::Button {
        let target = self.input.target.clone();
        let enabled = permitted;
        crate::lotus_window::small_button_helper(
            id,
            label,
            crate::lotus_window::Tone::Plain,
            enabled,
        )
        .on_click(cx.listener(move |_, _, _, cx| {
            if enabled {
                if let Some(target) = &target {
                    cx.emit(InspectorIntent::Debug {
                        target: target.clone(),
                        panel: Panel::Threads,
                        command: command.clone(),
                    });
                }
            }
        }))
    }

    fn thread_details(&mut self, _window: &mut Window, cx: &mut Context<'_, Self>) -> Div {
        let _palette = theme::palette(cx);
        let thread = self.view.thread.expect("thread details need a thread");
        let paused = self.view.paused;
        let control = self.input.control.permits_mutation();
        let permitted = paused && control;
        let mut body = div().flex().flex_col().gap_1().child(
            div()
                .flex()
                .flex_wrap()
                .gap_1()
                .child(self.button(
                    "thread-refresh",
                    "Read registers",
                    true,
                    cx,
                    DebugCommand::ThreadRegisters { thread },
                ))
                .child(self.button(
                    "thread-suspend",
                    "Suspend",
                    permitted,
                    cx,
                    DebugCommand::Suspend {
                        thread: Some(thread),
                        suspended: true,
                    },
                ))
                .child(self.button(
                    "thread-resume",
                    "Resume",
                    permitted,
                    cx,
                    DebugCommand::Suspend {
                        thread: Some(thread),
                        suspended: false,
                    },
                )),
        );
        let Some(regs) = self.view.registers.clone() else {
            return body;
        };
        body = self.registers_section(
            &regs,
            body,
            RegisterAccess { permitted, paused },
            thread,
            cx,
        );
        body = self.frames_section(body, cx);
        body
    }

    fn registers_section(
        &self,
        regs: &Value,
        mut body: Div,
        access: RegisterAccess,
        thread: u32,
        cx: &mut Context<'_, Self>,
    ) -> Div {
        let palette = theme::palette(cx);
        if let Some(line) = &self.view.register_line {
            body = body.child(line.clone());
        }
        let mut registers = div().flex().flex_wrap().gap_2().font_family(palette.mono);
        if let Some(values) = regs["registers"].as_array() {
            for (index, value) in values.iter().enumerate().take(16) {
                registers = registers.child(format!(
                    "r{index} {}",
                    crate::lotus_window::hex_string(value)
                ));
            }
        }
        body = body.child(registers.child(format!(
            "CPSR {}",
            crate::lotus_window::hex_string(&regs["cpsr"])
        )));
        body = body.child(
            crate::lotus_window::small_button_helper(
                "thread-edit",
                "Edit register…",
                crate::lotus_window::Tone::Plain,
                access.permitted,
            )
            .on_click(cx.listener(move |panel, _, window, cx| {
                if access.permitted {
                    panel.state.edit = Some(super::kernel_view::EditFields {
                        index: Input::new(window, cx, "Register index", "0".into()),
                        value: Input::new(window, cx, "Register value", String::new()),
                    });
                    cx.notify();
                }
            })),
        );
        if let Some(edit) = self.state.edit() {
            let (index, value) = (&edit.index, &edit.value);
            body = body
                .child(index.render(
                    "Register index (0–15; 16 CPSR; 17–80 VFP; 81 FPSCR; 82 FPEXC)",
                    cx,
                ))
                .child(value.render("New value", cx));
            let command = index.number::<u32>("Index", cx).and_then(|register| {
                if register > 82 {
                    return Err("Register index must be 0–82".into());
                }
                Ok(DebugCommand::WriteThreadRegister {
                    thread,
                    register,
                    value: value.number("Value", cx)?,
                })
            });
            match command {
                Ok(command) => {
                    body = body.child(self.button(
                        "thread-write",
                        "Write register",
                        access.permitted,
                        cx,
                        command,
                    ));
                }
                Err(error) => body = body.child(error),
            }
        }
        if let Some(core) = self.view.core {
            body = body.child(self.button(
                "thread-backtrace",
                "Unwind active stack",
                access.paused,
                cx,
                DebugCommand::Backtrace { core, limit: 32 },
            ));
        } else {
            body = body.child("The pinned worker unwinds only an active core. This thread's saved PC is shown above.");
        }
        body
    }

    fn frames_section(&self, mut body: Div, cx: &mut Context<'_, Self>) -> Div {
        for frame in self.view.frames.clone() {
            let target = self.input.target.clone();
            body = body.child(
                div()
                    .flex()
                    .gap_2()
                    .child(format!("#{} · 0x{:08x}", frame.index, frame.pc))
                    .child(
                        crate::lotus_window::small_button_helper(
                            format!("thread-frame-{}", frame.index),
                            "Open CPU",
                            crate::lotus_window::Tone::Plain,
                            true,
                        )
                        .on_click(cx.listener(move |_, _, _, cx| {
                            if let Some(target) = &target {
                                cx.emit(InspectorIntent::SelectInspection(
                                    inspection::InspectionSelection::with_offset(
                                        Panel::Cpu,
                                        target,
                                        0,
                                    )
                                    .with_cpu(
                                        target,
                                        inspection::CpuQuery {
                                            core: frame.core.unwrap_or(0),
                                            address: Some(CpuAddress {
                                                address: frame.pc & !1,
                                                thumb: frame.thumb,
                                            }),
                                        },
                                    ),
                                ));
                                cx.emit(InspectorIntent::ShowPanel(Panel::Cpu));
                            }
                        })),
                    ),
            );
        }
        body
    }

    fn handles_section(&self, cx: &mut Context<'_, Self>) -> Div {
        let mut body = div().flex().flex_col().gap_1().child(
            self.action_button(
                "kernel-handles",
                "Inspect handles",
                DebugCommand::Handles,
                self.view
                    .flags
                    .contains(crate::inspector::kernel_view::KernelFlags::ADVANCED)
                    && !self.view.running,
                cx,
            ),
        );
        if self.view.handles.is_empty() {
            return body;
        }
        if self
            .view
            .flags
            .contains(crate::inspector::kernel_view::KernelFlags::HANDLES_TRUNCATED)
        {
            body = body.child("The worker capped the full handle snapshot at 256 entries.");
        }
        let selected = self.view.selected_handle.map(|handle| handle as u32);
        let objects = self.view.handle_objects.clone();
        body = body.child(list(
            "kernel-objects",
            &self.view.handles,
            selected,
            cx,
            move |panel, id, cx| {
                panel.state.object =
                    objects
                        .get(&id)
                        .map(|object| super::kernel_view::ObjectSelection {
                            handle: u64::from(id),
                            object: *object,
                        });
                cx.notify();
            },
        ));
        if let (Some(handle), Some(object)) = (self.view.selected_handle, self.view.selected_object)
        {
            body = body.child(format!("Handle {handle:08x} · object {object:08x}"));
            if let Some(text) = self
                .view
                .handles
                .iter()
                .find(|row| u64::from(row.id) == handle)
                .map(|row| row.name.clone())
            {
                body = body.child(text);
            }
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_controller::{DebugRequest, DebugStatus};
    use crate::inspector::kernel_view::status_label;

    fn summary() -> lotus_session::supervisor::SessionSummary {
        let mut telemetry = lotus_session::telemetry::Telemetry::new();
        telemetry.state = lotus_session::SessionState::Paused;
        telemetry.backend_name = "CITnLO".into();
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

    fn data() -> Value {
        serde_json::json!({
            "processes": [{"id": 1, "name": "app", "status": 0}],
            "threads": [
                {"id": 10, "process": 1, "name": "main", "core": 0, "priority": 24, "status": 0,
                 "wait_address": 0, "pc_saved": 4096, "suspended": false},
                {"id": 11, "process": 2, "name": "other", "core": 1, "priority": 25, "status": 4,
                 "wait_address": 0, "pc_saved": 0, "suspended": true},
            ],
            "wait_edges": [{"thread": 10, "type": "Mutex", "name": "m", "object": 99, "owner_thread": 11}],
        })
    }

    #[test]
    fn status_labels_match_thread_h() {
        assert_eq!(status_label(&serde_json::json!(0)), "Running");
        assert_eq!(status_label(&serde_json::json!(4)), "IPC");
        assert_eq!(status_label(&serde_json::json!(9)), "Dead");
        assert_eq!(status_label(&serde_json::json!(42)), "Unknown");
    }

    #[test]
    fn threads_are_filtered_to_the_selected_process() {
        let target = SessionTarget {
            id: "fixture".into(),
            created_unix_ms: 1,
            epoch: 1,
        };
        let state = KernelState {
            process: Some(1),
            thread: Some(10),
            object: None,
            edit: None,
        };
        let view = kernel_view_model(&target, &summary(), Some(&data()), &[], &state);
        assert_eq!(view.processes.len(), 1);
        assert_eq!(
            view.threads.len(),
            1,
            "only the selected process's thread shows"
        );
        assert_eq!(view.threads[0].id, 10);
        assert!(
            view.thread_line
                .as_deref()
                .is_some_and(|line| line.contains("TID 10")),
            "the thread line names the thread"
        );
        assert_eq!(view.edges.len(), 1, "one wait edge for the thread");
        let other = KernelState {
            process: Some(2),
            ..KernelState::default()
        };
        let view = kernel_view_model(&target, &summary(), Some(&data()), &[], &other);
        assert_eq!(
            view.process, None,
            "a process the reply lacks is not selectable"
        );
    }

    #[test]
    fn registers_reply_gives_the_core_and_the_first_frame_thumb() {
        let target = SessionTarget {
            id: "fixture".into(),
            created_unix_ms: 1,
            epoch: 1,
        };
        let state = KernelState {
            process: Some(1),
            thread: Some(10),
            ..KernelState::default()
        };
        let history = vec![DebugRequest {
            id: 1,
            target: target.clone(),
            panel: Panel::Threads,
            action: std::sync::Arc::new(crate::desktop_controller::DebugAction::KernelAt(
                DebugCommand::ThreadRegisters { thread: 10 },
                1,
                10,
            )),
            operation: String::new(),
            requires_control: false,
            status: DebugStatus::Finished {
                view: std::sync::Arc::new(inspection::Inspection::from_value(
                    &serde_json::json!({
                        "registers": [1, 2],
                        "cpsr": 32,
                        "core": 1,
                        "saved_context": false,
                    }),
                    Panel::Threads,
                )),
                image: None,
            },
        }];
        let trace = vec![DebugRequest {
            id: 2,
            target: target.clone(),
            panel: Panel::Threads,
            action: std::sync::Arc::new(crate::desktop_controller::DebugAction::KernelAt(
                DebugCommand::Backtrace { core: 1, limit: 32 },
                1,
                10,
            )),
            operation: String::new(),
            requires_control: false,
            status: DebugStatus::Finished {
                view: std::sync::Arc::new(inspection::Inspection::from_value(
                    &serde_json::json!({
                        "frames": [{"pc": 4097}, {"pc": 8192}],
                    }),
                    Panel::Threads,
                )),
                image: None,
            },
        }];
        let mut all = history;
        all.extend(trace);
        let view = kernel_view_model(&target, &summary(), Some(&data()), &all, &state);
        assert_eq!(view.core, Some(1), "the registers reply names the core");
        assert_eq!(view.frames.len(), 2, "both frames show");
        assert!(view.frames[0].thumb, "frame 0 thumb comes from CPSR bit 5");
        assert!(
            !view.frames[1].thumb,
            "later frames thumb from the pc low bit"
        );
    }
}
