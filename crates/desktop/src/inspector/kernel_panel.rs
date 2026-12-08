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
use lotus_protocol::debug::DebugCommand as D;
use serde_json::Value;

use super::inspector_intent::InspectorIntent;
use super::panel_input::PanelInput;
use crate::desktop_controller::{Command, DebugRequest, DebugStatus};
use crate::inspection::{self, Panel, SessionTarget};
use crate::lotus_window::breakpoints::Input;
use crate::theme;

/// What the kernel view shows for the current selection.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct KernelView {
    pub(crate) advanced: bool,
    pub(crate) paused: bool,
    pub(crate) running: bool,
    pub(crate) processes: Vec<(u32, String)>,
    pub(crate) threads: Vec<(u32, String)>,
    pub(crate) process: Option<u32>,
    pub(crate) thread: Option<u32>,
    pub(crate) thread_line: Option<String>,
    pub(crate) edges: Vec<String>,
    pub(crate) registers: Option<Value>,
    pub(crate) register_line: Option<String>,
    pub(crate) core: Option<u32>,
    pub(crate) frames: Vec<FrameRow>,
    pub(crate) handles: Vec<(u32, String)>,
    pub(crate) handles_truncated: bool,
    pub(crate) selected_handle: Option<u64>,
    pub(crate) selected_object: Option<u64>,
    pub(crate) deadlock_scope: Option<String>,
    pub(crate) deadlock_cycles: Vec<String>,
    pub(crate) deadlock_raw: Option<String>,
    pub(crate) no_processes: bool,
    pub(crate) no_threads: bool,
}

/// One backtrace frame row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FrameRow {
    pub(crate) index: usize,
    pub(crate) pc: u32,
    pub(crate) thumb: bool,
    pub(crate) core: Option<u32>,
}

fn id(row: &Value, key: &str) -> Option<u32> {
    row[key]
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
}

fn status_label(value: &Value) -> &'static str {
    // Kernel::ThreadStatus from the pinned workers' thread.h.
    match value.as_u64() {
        Some(0) => "Running",
        Some(1) => "Ready",
        Some(2) => "Address arbiter",
        Some(3) => "Sleeping",
        Some(4) => "IPC",
        Some(5) => "Wait any",
        Some(6) => "Wait all",
        Some(7) => "HLE event",
        Some(8) => "Dormant",
        Some(9) => "Dead",
        _ => "Unknown",
    }
}

fn reply_data(request: &DebugRequest) -> Option<&Value> {
    match &request.status {
        DebugStatus::Finished { view, .. } => view.data.as_deref(),
        _ => None,
    }
}

fn panel_history<'a>(
    history: &'a [DebugRequest],
    target: &'a SessionTarget,
    panel: Panel,
) -> impl Iterator<Item = &'a DebugRequest> + 'a {
    history
        .iter()
        .rev()
        .filter(move |request| request.panel == panel && &request.target == target)
}

/// Resolve the kernel view from a Threads reply, the pending selection and
/// the panel history. `state` is the retained per-target selection.
pub(crate) fn kernel_view_model(
    target: &SessionTarget,
    summary: &lotus_session::supervisor::SessionSummary,
    data: Option<&Value>,
    history: &[DebugRequest],
    state: &KernelState,
) -> KernelView {
    let advanced = summary.telemetry.backend_name == "CITnLO";
    let paused = !summary.telemetry.playing
        && summary.telemetry.state == lotus_session::SessionState::Paused;
    let running = panel_history(history, target, Panel::Threads)
        .any(|request| matches!(request.status, DebugStatus::Running));
    let Some(data) = data else {
        return KernelView {
            advanced,
            paused,
            running,
            ..KernelView::default()
        };
    };
    let processes = data["processes"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let threads = data["threads"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let process_rows: Vec<(u32, String)> = processes
        .iter()
        .filter_map(|row| {
            Some((
                id(row, "id")?,
                format!(
                    "PID {} · {} · status {}",
                    row["id"], row["name"], row["status"]
                ),
            ))
        })
        .collect();
    let process = state
        .process
        .filter(|pid| processes.iter().any(|row| id(row, "id") == Some(*pid)));
    let thread_rows: Vec<(u32, String)> = threads
        .iter()
        .filter(|row| process.is_some() && id(row, "process") == process)
        .filter_map(|row| {
            Some((
                id(row, "id")?,
                format!(
                    "TID {} · {} · core {} · priority {} · {}",
                    row["id"],
                    row["name"],
                    row["core"],
                    row["priority"],
                    status_label(&row["status"])
                ),
            ))
        })
        .collect();
    let thread = state
        .thread
        .filter(|tid| thread_rows.iter().any(|row| row.0 == *tid));
    let mut edge_lines = Vec::new();
    let mut thread_line = None;
    let mut registers = None;
    let mut register_line = None;
    let mut core = None;
    let mut frames = Vec::new();
    if let (Some(process), Some(thread)) = (process, thread) {
        let _ = process;
        if let Some(row) = threads.iter().find(|row| id(row, "id") == Some(thread)) {
            thread_line = Some(format!(
                "TID {thread} · wait address {} · saved PC {} · scheduling {}",
                crate::lotus_window::hex_string(&row["wait_address"]),
                crate::lotus_window::hex_string(&row["pc_saved"]),
                if row["suspended"] == true {
                    "suspended"
                } else {
                    "allowed"
                }
            ));
        }
        if let Some(edges) = data["wait_edges"].as_array() {
            edge_lines = edges
                .iter()
                .filter(|edge| id(edge, "thread") == Some(thread))
                .take(16)
                .map(|edge| {
                    format!(
                        "Waiting on {} {} · object {} · owner TID {}",
                        edge["type"], edge["name"], edge["object"], edge["owner_thread"]
                    )
                })
                .collect();
        }
        let is_selected = |request: &&DebugRequest| matches!(&*request.action, crate::desktop_controller::DebugAction::KernelAt(_, pid, tid) if *pid == process && *tid == thread);
        registers = panel_history(history, target, Panel::Threads)
            .filter(is_selected)
            .find(|request| {
                matches!(
                    request.native_command(),
                    Some(D::ThreadRegisters { .. } | D::WriteThreadRegister { .. })
                )
            })
            .and_then(reply_data)
            .cloned();
        if let Some(regs) = &registers {
            register_line = Some(if regs["saved_context"] == true {
                "Saved thread register sample".into()
            } else {
                "Active thread register sample".into()
            });
            core = id(regs, "core");
            let trace = panel_history(history, target, Panel::Threads)
                .filter(is_selected)
                .find(|request| matches!(request.native_command(), Some(D::Backtrace { .. })))
                .and_then(reply_data);
            if let Some(frame_rows) = trace.and_then(|trace| trace["frames"].as_array()) {
                let first_thumb = regs["cpsr"].as_u64().is_some_and(|cpsr| cpsr & 32 != 0);
                frames = frame_rows
                    .iter()
                    .take(32)
                    .enumerate()
                    .filter_map(|(index, frame)| {
                        let pc = id(frame, "pc")?;
                        Some(FrameRow {
                            index,
                            pc,
                            thumb: if index == 0 { first_thumb } else { pc & 1 != 0 },
                            core,
                        })
                    })
                    .collect();
            }
        }
        let _ = process;
    }
    let handles_reply = panel_history(history, target, Panel::Threads)
        .find(|request| matches!(request.native_command(), Some(D::Handles)))
        .and_then(reply_data);
    let mut handle_rows = Vec::new();
    let mut handles_truncated = false;
    if let (Some(process), Some(handles_data)) = (process, handles_reply) {
        handles_truncated = handles_data["truncated"] == true;
        handle_rows = handles_data["handles"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter(|row| id(row, "process") == Some(process))
            .take(256)
            .filter_map(|row| {
                Some((
                    id(row, "handle")?,
                    format!(
                        "{} · {} · {}",
                        crate::lotus_window::hex_string(&row["handle"]),
                        row["type"],
                        row["name"]
                    ),
                ))
            })
            .collect();
    }
    let deadlocks = panel_history(history, target, Panel::Threads)
        .find(|request| matches!(request.native_command(), Some(D::Deadlocks)))
        .and_then(reply_data);
    let deadlock_scope = deadlocks.map(|data| {
        data["scope"]
            .as_str()
            .unwrap_or("Worker-reported wait edges")
            .to_owned()
    });
    let deadlock_raw = deadlocks.map(|data| inspection::json_preview(&data["wait_edges"], 16_384));
    let deadlock_cycles = deadlocks
        .and_then(|data| data["mutex_cycles"].as_array())
        .map(|cycles| {
            cycles
                .iter()
                .take(64)
                .map(|cycle| format!("Mutex cycle · {cycle}"))
                .collect()
        })
        .unwrap_or_default();
    KernelView {
        advanced,
        paused,
        running,
        processes: process_rows.clone(),
        threads: thread_rows,
        process,
        thread,
        thread_line,
        edges: edge_lines,
        registers,
        register_line,
        core,
        frames,
        handles: handle_rows,
        handles_truncated,
        selected_handle: state.object.map(|(handle, _)| handle),
        selected_object: state.object.map(|(_, object)| object),
        deadlock_scope,
        deadlock_cycles,
        deadlock_raw,
        no_processes: process_rows.is_empty(),
        no_threads: process.is_some() && state.thread.is_none(),
    }
}

/// Retained per-target kernel selection.
#[derive(Default)]
pub(crate) struct KernelState {
    pub(crate) process: Option<u32>,
    pub(crate) thread: Option<u32>,
    pub(crate) object: Option<(u64, u64)>,
    edit: Option<(Input, Input)>,
}

impl KernelState {
    fn edit(&self) -> Option<&(Input, Input)> {
        self.edit.as_ref()
    }
}

/// The Threads inspector panel.
pub(crate) struct KernelPanel {
    input: PanelInput,
    view: KernelView,
    state: KernelState,
    snapshot: Option<inspection::InspectionSnapshot>,
}

impl KernelPanel {
    pub(crate) fn new() -> Self {
        Self {
            input: PanelInput::empty(),
            view: KernelView::default(),
            state: KernelState::default(),
            snapshot: None,
        }
    }

    /// Push the current input, summary, reply and history.
    pub(crate) fn set_snapshot(
        &mut self,
        input: PanelInput,
        summary: Option<&lotus_session::supervisor::SessionSummary>,
        snapshot: Option<inspection::InspectionSnapshot>,
        cx: &mut Context<Self>,
    ) {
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

    /// The retained selection for the current target, if any.
    pub(crate) fn state(&self) -> &KernelState {
        &self.state
    }

    fn select_process(&mut self, process: u32, cx: &mut Context<Self>) {
        self.state = KernelState {
            process: Some(process),
            ..KernelState::default()
        };
        cx.notify();
    }

    fn select_thread(&mut self, thread: u32, cx: &mut Context<Self>) {
        self.state.thread = Some(thread);
        self.state.edit = None;
        if self.view.advanced {
            if let (Some(target), Some(process)) = (self.input.target.clone(), self.view.process) {
                cx.emit(InspectorIntent::Controller(Command::KernelAt {
                    target,
                    process,
                    thread,
                    command: D::ThreadRegisters { thread },
                }));
            }
        }
        cx.notify();
    }

    fn select_object(&mut self, handle: u32, identities: &std::collections::BTreeMap<u32, u64>) {
        self.state.object = identities
            .get(&handle)
            .map(|object| (u64::from(handle), *object));
    }

    fn kernel_at(&self, command: D, cx: &mut Context<Self>) {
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
        cx: &mut Context<Self>,
        command: D,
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

impl Default for KernelPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl EventEmitter<InspectorIntent> for KernelPanel {}

fn list(
    title: &'static str,
    rows: &[(u32, String)],
    selected: Option<u32>,
    cx: &mut Context<KernelPanel>,
    on_select: impl Fn(&mut KernelPanel, u32, &mut Context<KernelPanel>) + 'static,
) -> AnyElement {
    let visible = rows.len().clamp(1, 6) as f32;
    let theme = theme::palette(cx);
    let rows = rows.to_vec();
    let select = std::rc::Rc::new(on_select);
    let weak = cx.entity().downgrade();
    silvestris::controls::table::virtual_table(title, rows.len(), move |range, _, cx| {
        let weak = weak.clone();
        let selected2 = selected;
        let _ = selected2;
        range
            .map(|index| {
                let (id, text) = &rows[index];
                let (id, select) = (*id, select.clone());
                let select = select.clone();
                let weak = weak.clone();
                silvestris::controls::table::code_row((title, index), 26.0, cx)
                    .when(Some(id) == selected, |row| row.bg(theme.action_pressed))
                    .hover(|row| row.bg(theme.action_hover))
                    .cursor_pointer()
                    .child(text.clone())
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |panel, cx| {
                            select(panel, id, cx);
                        });
                    })
            })
            .collect()
    })
    .h(crate::ui_scale::ui_px(visible * 26.0, cx))
    .flex_none()
    .into_any_element()
}

impl Render for KernelPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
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
        if let Some((_, error)) = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.view.error.as_ref())
        {
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(body.child(error.clone()))
                .into_any_element();
        }
        let Some(data) = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.view.data.as_deref())
        else {
            return div()
                .child("Loading processes and threads…")
                .into_any_element();
        };
        let view = self.view.clone();
        if view.no_processes {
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
        if view.process.is_some() {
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
            if !view.advanced {
                body = body.child("This worker exposes process and thread snapshots. Thread registers, suspension, handles and cycle reports require CITnLO.");
            }
            if let Some(line) = &view.thread_line {
                body = body.child(line.clone());
            }
            for edge in &view.edges {
                body = body.child(edge.clone());
            }
            if view.advanced && view.thread.is_some() {
                body = body.child(self.thread_details(window, cx));
            }
            body = body.child(self.handles_section(cx));
        }
        let can_read = view.advanced && !view.running;
        body = body.child(self.action_button(
            "kernel-deadlocks",
            "Inspect wait cycles",
            D::Deadlocks,
            can_read,
            cx,
        ));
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
        command: D,
        permitted: bool,
        cx: &mut Context<Self>,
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

    fn thread_details(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let palette = theme::palette(cx);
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
                    D::ThreadRegisters { thread },
                ))
                .child(self.button(
                    "thread-suspend",
                    "Suspend",
                    permitted,
                    cx,
                    D::Suspend {
                        thread: Some(thread),
                        suspended: true,
                    },
                ))
                .child(self.button(
                    "thread-resume",
                    "Resume",
                    permitted,
                    cx,
                    D::Suspend {
                        thread: Some(thread),
                        suspended: false,
                    },
                )),
        );
        let Some(regs) = self.view.registers.clone() else {
            return body;
        };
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
                permitted,
            )
            .on_click(cx.listener(move |panel, _, window, cx| {
                if permitted {
                    panel.state.edit = Some((
                        Input::new(window, cx, "Register index", "0".into()),
                        Input::new(window, cx, "Register value", String::new()),
                    ));
                    cx.notify();
                }
            })),
        );
        if let Some((index, value)) = self.state.edit() {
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
                Ok(D::WriteThreadRegister {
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
                        permitted,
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
                paused,
                cx,
                D::Backtrace { core, limit: 32 },
            ));
        } else {
            body = body.child("The pinned worker unwinds only an active core. This thread's saved PC is shown above.");
        }
        let _ = window;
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
                                    crate::inspection::InspectionSelection::with_offset(
                                        Panel::Cpu,
                                        target,
                                        0,
                                    )
                                    .with_cpu(
                                        target,
                                        crate::inspection::CpuQuery {
                                            core: frame.core.unwrap_or(0),
                                            address: Some((frame.pc & !1, frame.thumb)),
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

    fn handles_section(&self, cx: &mut Context<Self>) -> Div {
        let mut body = div().flex().flex_col().gap_1().child(self.action_button(
            "kernel-handles",
            "Inspect handles",
            D::Handles,
            self.view.advanced && !self.view.running,
            cx,
        ));
        if self.view.handles.is_empty() {
            return body;
        }
        if self.view.handles_truncated {
            body = body.child("The worker capped the full handle snapshot at 256 entries.");
        }
        let selected = self.view.selected_handle.map(|handle| handle as u32);
        body = body.child(list(
            "kernel-objects",
            &self.view.handles,
            selected,
            cx,
            |panel, id, cx| {
                let _ = (panel, id, cx);
            },
        ));
        if let (Some(handle), Some(object)) = (self.view.selected_handle, self.view.selected_object)
        {
            let _ = (handle, object);
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(view.threads[0].0, 10);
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
                D::ThreadRegisters { thread: 10 },
                1,
                10,
            )),
            operation: String::new(),
            requires_control: false,
            status: DebugStatus::Finished {
                view: std::sync::Arc::new(crate::inspection::Inspection::from_value(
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
                D::Backtrace { core: 1, limit: 32 },
                1,
                10,
            )),
            operation: String::new(),
            requires_control: false,
            status: DebugStatus::Finished {
                view: std::sync::Arc::new(crate::inspection::Inspection::from_value(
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
