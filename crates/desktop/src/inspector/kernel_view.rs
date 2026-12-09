//! The kernel view model: processes, threads, registers, frames,
//! handles and deadlock cycles resolved from one Threads reply.

use lotus_protocol::debug::DebugCommand;
use serde_json::Value;

use crate::inspector::Input;

use crate::desktop_controller::{DebugRequest, DebugStatus};
use crate::inspection::{self, Panel, SessionTarget};

/// Boolean kernel-view facts packed into one flags word.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct KernelFlags(u8);

impl KernelFlags {
    /// The CITnLO worker (the advanced register/frame views apply).
    pub(crate) const ADVANCED: Self = Self(1 << 0);
    /// The handles reply was truncated by the worker.
    pub(crate) const HANDLES_TRUNCATED: Self = Self(1 << 1);

    pub(crate) fn contains(self, flag: Self) -> bool {
        self.0 & flag.0 != 0
    }

    fn insert(&mut self, flag: Self) {
        self.0 |= flag.0;
    }
}

/// A process, thread or handle row: numeric id and display text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NamedRow {
    pub(crate) id: u32,
    pub(crate) name: String,
}

/// What the kernel view shows for the current selection.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct KernelView {
    pub(crate) flags: KernelFlags,
    pub(crate) paused: bool,
    pub(crate) running: bool,
    pub(crate) processes: Vec<NamedRow>,
    pub(crate) threads: Vec<NamedRow>,
    pub(crate) process: Option<u32>,
    pub(crate) thread: Option<u32>,
    pub(crate) thread_line: Option<String>,
    pub(crate) edges: Vec<String>,
    pub(crate) registers: Option<Value>,
    pub(crate) register_line: Option<String>,
    pub(crate) core: Option<u32>,
    pub(crate) frames: Vec<FrameRow>,
    pub(crate) handles: Vec<NamedRow>,
    pub(crate) handle_objects: std::collections::BTreeMap<u32, u64>,
    pub(crate) selected_handle: Option<u64>,
    pub(crate) selected_object: Option<u64>,
    pub(crate) deadlock_scope: Option<String>,
    pub(crate) deadlock_cycles: Vec<String>,
    pub(crate) deadlock_raw: Option<String>,
}

/// One backtrace frame row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FrameRow {
    pub(crate) index: usize,
    pub(crate) pc: u32,
    pub(crate) thumb: bool,
    pub(crate) core: Option<u32>,
}

pub(crate) fn id(row: &Value, key: &str) -> Option<u32> {
    row[key]
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
}

pub(crate) fn status_label(value: &Value) -> &'static str {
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

/// Process and thread rows resolved against the retained selection.
struct ProcessThreadRows {
    processes: Vec<NamedRow>,
    selected_process: Option<u32>,
    threads: Vec<NamedRow>,
}

/// Resolve the kernel view from a Threads reply, the pending selection and
/// the panel history. `state` is the retained per-target selection.
fn process_thread_rows(
    processes: &[Value],
    threads: &[Value],
    state: &KernelState,
) -> ProcessThreadRows {
    let process_rows: Vec<NamedRow> = processes
        .iter()
        .filter_map(|row| {
            Some(NamedRow {
                id: id(row, "id")?,
                name: format!(
                    "PID {} · {} · status {}",
                    row["id"], row["name"], row["status"]
                ),
            })
        })
        .collect();
    let process = state
        .process
        .filter(|pid| processes.iter().any(|row| id(row, "id") == Some(*pid)));
    let thread_rows: Vec<NamedRow> = threads
        .iter()
        .filter(|row| process.is_some() && id(row, "process") == process)
        .filter_map(|row| {
            Some(NamedRow {
                id: id(row, "id")?,
                name: format!(
                    "TID {} · {} · core {} · priority {} · {}",
                    row["id"],
                    row["name"],
                    row["core"],
                    row["priority"],
                    status_label(&row["status"])
                ),
            })
        })
        .collect();
    ProcessThreadRows {
        processes: process_rows,
        selected_process: process,
        threads: thread_rows,
    }
}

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
    let mut flags = KernelFlags::default();
    if advanced {
        flags.insert(KernelFlags::ADVANCED);
    }
    let Some(data) = data else {
        return KernelView {
            flags,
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
    let ProcessThreadRows {
        processes: process_rows,
        selected_process: process,
        threads: thread_rows,
    } = process_thread_rows(processes, threads, state);
    let thread = state
        .thread
        .filter(|tid| thread_rows.iter().any(|row| row.id == *tid));
    let ThreadDetail {
        thread_line,
        edge_lines,
        registers,
        register_line,
        core,
        frames,
    } = thread_view(process, thread, threads, data, history, target);
    let HandlesView {
        rows: handle_rows,
        objects: handle_objects,
        truncated: handles_truncated,
    } = handles_view(process, history, target);
    let DeadlockView {
        scope: deadlock_scope,
        cycles: deadlock_cycles,
        raw: deadlock_raw,
    } = deadlock_view(history, target);
    if handles_truncated {
        flags.insert(KernelFlags::HANDLES_TRUNCATED);
    }
    KernelView {
        flags,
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
        handle_objects,
        selected_handle: state.object.map(|selection| selection.handle),
        selected_object: state.object.map(|selection| selection.object),
        deadlock_scope,
        deadlock_cycles,
        deadlock_raw,
    }
}

fn registers_frames(
    process: u32,
    thread: u32,
    history: &[DebugRequest],
    target: &SessionTarget,
) -> RegisterFrames {
    let mut frames = Vec::new();
    let mut register_line: Option<String> = None;
    let mut core: Option<u32> = None;
    let is_selected = |request: &&DebugRequest| matches!(&*request.action, crate::desktop_controller::DebugAction::KernelAt(_, pid, tid) if *pid == process && *tid == thread);
    let registers = panel_history(history, target, Panel::Threads)
        .filter(is_selected)
        .find(|request| {
            matches!(
                request.native_command(),
                Some(
                    DebugCommand::ThreadRegisters { .. } | DebugCommand::WriteThreadRegister { .. }
                )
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
            .find(|request| {
                matches!(
                    request.native_command(),
                    Some(DebugCommand::Backtrace { .. })
                )
            })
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

    RegisterFrames {
        registers,
        register_line,
        core,
        frames,
    }
}

/// Register and frame data for the selected thread.
struct RegisterFrames {
    registers: Option<Value>,
    register_line: Option<String>,
    core: Option<u32>,
    frames: Vec<FrameRow>,
}

/// Thread detail resolved for one selected thread.
#[derive(Default)]
struct ThreadDetail {
    thread_line: Option<String>,
    edge_lines: Vec<String>,
    registers: Option<Value>,
    register_line: Option<String>,
    core: Option<u32>,
    frames: Vec<FrameRow>,
}

fn thread_view(
    process: Option<u32>,
    thread: Option<u32>,
    threads: &[Value],
    data: &Value,
    history: &[DebugRequest],
    target: &SessionTarget,
) -> ThreadDetail {
    let (Some(process), Some(thread)) = (process, thread) else {
        return ThreadDetail::default();
    };
    let mut edge_lines = Vec::new();
    let mut thread_line = None;
    let _core: Option<u32> = None;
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
    let RegisterFrames {
        registers,
        register_line,
        core,
        frames,
    } = registers_frames(process, thread, history, target);
    ThreadDetail {
        thread_line,
        edge_lines,
        registers,
        register_line,
        core,
        frames,
    }
}

/// Handles resolved for the selected process.
struct HandlesView {
    rows: Vec<NamedRow>,
    objects: std::collections::BTreeMap<u32, u64>,
    truncated: bool,
}

fn handles_view(
    process: Option<u32>,
    history: &[DebugRequest],
    target: &SessionTarget,
) -> HandlesView {
    let handles_reply = panel_history(history, target, Panel::Threads)
        .find(|request| matches!(request.native_command(), Some(DebugCommand::Handles)))
        .and_then(reply_data);
    let mut handle_rows = Vec::new();
    let mut handle_objects = std::collections::BTreeMap::new();
    let mut handles_truncated = false;
    if let (Some(process), Some(handles_data)) = (process, handles_reply) {
        handles_truncated = handles_data["truncated"] == true;
        if let Some(rows) = handles_data["handles"].as_array() {
            for row in rows {
                if let (Some(handle), Some(object)) = (id(row, "handle"), row["object"].as_u64()) {
                    handle_objects.insert(handle, object);
                }
            }
        }
        handle_rows = handles_data["handles"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter(|row| id(row, "process") == Some(process))
            .take(256)
            .filter_map(|row| {
                Some(NamedRow {
                    id: id(row, "handle")?,
                    name: format!(
                        "{} · {} · {}",
                        crate::lotus_window::hex_string(&row["handle"]),
                        row["type"],
                        row["name"]
                    ),
                })
            })
            .collect();
    }
    HandlesView {
        rows: handle_rows,
        objects: handle_objects,
        truncated: handles_truncated,
    }
}

/// Deadlock information resolved for the selected target.
struct DeadlockView {
    scope: Option<String>,
    cycles: Vec<String>,
    raw: Option<String>,
}

fn deadlock_view(history: &[DebugRequest], target: &SessionTarget) -> DeadlockView {
    let deadlocks = panel_history(history, target, Panel::Threads)
        .find(|request| matches!(request.native_command(), Some(DebugCommand::Deadlocks)))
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
    DeadlockView {
        scope: deadlock_scope,
        cycles: deadlock_cycles,
        raw: deadlock_raw,
    }
}

/// Retained per-target kernel selection.
#[derive(Default)]
pub(crate) struct KernelState {
    pub(crate) process: Option<u32>,
    pub(crate) thread: Option<u32>,
    pub(crate) object: Option<ObjectSelection>,
    pub(crate) edit: Option<EditFields>,
}

/// A selected kernel object: its handle and the object it names.
#[derive(Clone, Copy, Default)]
pub(crate) struct ObjectSelection {
    pub(crate) handle: u64,
    pub(crate) object: u64,
}

/// The register edit form's index and value inputs.
pub(crate) struct EditFields {
    pub(crate) index: Input,
    pub(crate) value: Input,
}

impl KernelState {
    pub(crate) fn edit(&self) -> Option<&EditFields> {
        self.edit.as_ref()
    }
}
