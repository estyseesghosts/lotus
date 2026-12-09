//! Inspector polling and cancellation. A result is applied only while its
//! target, request generation and reply epoch still match the view.

use std::io;

use crate::inspection;

use super::debug::dispatch_debug;
use super::operation::begin;
use super::operation::lock;
use super::operation::timed;
use super::update::tick;
use super::update::wake_window;
use super::Arc;
use super::CpuQuery;
use super::DebugCommand;
use super::Duration;
use super::Inspection;
use super::InspectionSelection;
use super::InspectionSnapshot;
use super::Instant;
use super::Mutex;
use super::Ordering;
use super::Panel;
use super::SessionState;
use super::SessionTarget;
use super::Value;
use crate::inspection::CpuAddress;

use lotus_session::supervisor::Supervisor;

use super::debug::ActiveDebug;
use super::operation::OperationSlots;
use super::Update;

/// One inspector view: the session, the selected panel/frame and the
/// worker frame generation it was requested at.
#[derive(Clone, PartialEq, Eq)]
struct InspectionRequest {
    target: SessionTarget,
    selection: InspectionSelection,
    generation: u64,
}

/// Inspector refresh keys, updated by the poll's own tasks.
pub(super) struct InspectorKeys {
    registers: Option<(SessionTarget, u64)>,
    inspection: Option<InspectionRequest>,
    inspected_at: Instant,
    last_view: Option<(InspectionReply, Arc<Inspection>)>,
    cpu_model: Option<(SessionTarget, u32)>,
}

type InspectionReply = Result<Value, (io::ErrorKind, String)>;

/// How often live inspector panels refresh.
pub(super) const INSPECT_PERIOD: Duration = Duration::from_millis(500);

/// Owns inspector polling for the inspected session while the panel is
/// open; results apply only while target, generation and epoch match.
#[derive(Clone)]
pub(super) struct InspectorPoller {
    pub(super) host: Arc<Supervisor>,
    pub(super) published: Arc<Mutex<Update>>,
    pub(super) window_updates: tokio::sync::watch::Sender<()>,
    pub(super) preview_visible: Arc<std::sync::atomic::AtomicBool>,
    pub(super) inspected: tokio::sync::watch::Receiver<String>,
    pub(super) inspection_selection: tokio::sync::watch::Receiver<InspectionSelection>,
    pub(super) generation: Arc<std::sync::atomic::AtomicU64>,
    pub(super) active_debug: Arc<Mutex<ActiveDebug>>,
    pub(super) inspector: Arc<std::sync::atomic::AtomicBool>,
    pub(super) slots: OperationSlots,
}

impl InspectorPoller {
    /// Whether a result's target and request generation still match the view.
    pub(super) fn current(&self, target: &SessionTarget, generation: u64) -> bool {
        let current = *self.inspected.borrow() == target.id
            && self.generation.load(Ordering::Acquire) == generation
            && self
                .host
                .session_registry()
                .summary(&target.id)
                .is_ok_and(|summary| target.resolve(std::slice::from_ref(&summary)).is_some());
        if !current {
            lock(
                &self.slots.metrics,
                "slots.metrics mutex poisoned: a thread panicked while holding it",
            )
            .stale_dropped += 1;
        }
        current
    }

    pub(super) fn current_reply(
        &self,
        target: &SessionTarget,
        generation: u64,
        value: &Value,
    ) -> bool {
        if !target.accepts_reply(value) {
            lock(
                &self.slots.metrics,
                "slots.metrics mutex poisoned: a thread panicked while holding it",
            )
            .stale_dropped += 1;
            return false;
        }
        self.current(target, generation)
    }

    /// Spawn one registers poll for the paused target.
    fn spawn_registers_poll(
        &self,
        state: &Arc<Mutex<InspectorKeys>>,
        selected: &str,
        target: &SessionTarget,
        key: &Option<(SessionTarget, u64)>,
        generation: u64,
    ) {
        if !begin(&self.slots, "registers", selected) {
            return;
        }
        let (loops, state, selected, key) = (
            self.clone(),
            state.clone(),
            selected.to_string(),
            key.clone(),
        );
        let target = target.clone();
        tokio::spawn(async move {
            let result = timed(
                &loops.slots,
                "registers",
                &selected,
                loops.host.session_registry().registers(&selected, 0),
            )
            .await;
            if let Ok(value) = result {
                let mut update = lock(
                    &loops.published,
                    "loops.published mutex poisoned: a thread panicked while holding it",
                );
                if loops.current_reply(&target, generation, &value)
                    && target.is_current(&update.inspected, &update.sessions)
                {
                    update.registers = Some(super::RegisterSnapshot {
                        target,
                        registers: Arc::new(value),
                    });
                    lock(
                        &state,
                        "state mutex poisoned: a thread panicked while holding it",
                    )
                    .registers = key;
                }
            }
        });
    }

    /// Inspector data for the inspected session while the inspector is open. Live panels
    /// refresh every 500 ms; on-change panels ([`Panel::live`]) only when the view or the
    /// paused frame changes. Registers and inspection each run as their own task, one per
    /// session at a time, so a worker stalled on the previous selection never delays the
    /// new one (#45) and a slow worker never piles requests up.
    pub(super) async fn run(self, _shutdown: Arc<std::sync::atomic::AtomicBool>) {
        let state = Arc::new(Mutex::new(InspectorKeys {
            registers: None,
            inspection: None,
            inspected_at: Instant::now(),
            last_view: None,
            cpu_model: None,
        }));
        let mut ticker = tick();
        let mut inspection_rx = self.inspection_selection.clone();
        loop {
            if !self.wait_for_work(&mut ticker, &mut inspection_rx).await {
                break;
            }
            if !self.inspector.load(Ordering::Acquire) {
                continue;
            }
            let selected = self.inspected.borrow().clone();
            // New inspector polls yield to explicit commands on this worker.
            if self.explicit_debug_busy(&selected) {
                continue;
            }
            self.poll_selected(&state, &selected, &inspection_rx);
        }
    }

    /// Whether an explicit debug command is using this worker.
    fn explicit_debug_busy(&self, selected: &str) -> bool {
        lock(
            &self.active_debug,
            "active_debug mutex poisoned: a thread panicked while holding it",
        )
        .values()
        .any(|(target, _)| target.id == selected)
    }

    /// Poll one selected session: registers now, and the panel's inspection
    /// command when its view or paused frame changed. Each runs as its own task.
    fn poll_selected(
        &self,
        state: &Arc<Mutex<InspectorKeys>>,
        selected: &str,
        inspection_rx: &tokio::sync::watch::Receiver<InspectionSelection>,
    ) {
        let generation = self.generation.load(Ordering::Acquire);
        let Ok(summary) = self.host.session_registry().summary(selected) else {
            return;
        };
        let target = SessionTarget::from_summary(&summary);
        let telemetry = &summary.telemetry;
        let paused = telemetry.state == SessionState::Paused && !telemetry.playing;
        let key = paused.then(|| (target.clone(), telemetry.frames));
        self.poll_registers(state, selected, &target, &key, generation);
        let selection = inspection_rx.borrow().clone();
        let panel = selection.panel;
        let offset = selection.offset_for(&target);
        let cpu = selection.cpu_for(&target);
        let view_key = InspectionRequest {
            target: target.clone(),
            selection,
            generation: telemetry.frames,
        };
        if !inspection_due(state, &target, &view_key, panel, offset, paused) {
            return;
        }
        let command = if panel == Panel::Cpu {
            Some(DebugCommand::Registers { core: cpu.core })
        } else {
            panel.command(offset)
        };
        let Some(command) = command else {
            let mut keys = lock(
                state,
                "state mutex poisoned: a thread panicked while holding it",
            );
            keys.inspection = Some(view_key);
            keys.last_view = None;
            return;
        };
        if !begin(&self.slots, "inspection", selected) {
            return;
        }
        tokio::spawn(inspect_once(
            self.clone(),
            state.clone(),
            InspectRequest {
                target,
                panel,
                offset,
                cpu,
                command,
                view_key,
                generation,
            },
        ));
    }

    /// Wait for the next tick or selection change; false when the channel closed.
    async fn wait_for_work(
        &self,
        ticker: &mut tokio::time::Interval,
        inspection_rx: &mut tokio::sync::watch::Receiver<InspectionSelection>,
    ) -> bool {
        // Wake promptly on a selection change (F4) as well as on the
        // periodic tick that drives live-panel refreshes.
        tokio::select! {
            _ = ticker.tick() => {}
            changed = inspection_rx.changed() => {
                if changed.is_err() {
                    return false;
                }
            }
        }
        true
    }

    /// Start a registers poll when the paused frame changed.
    fn poll_registers(
        &self,
        state: &Arc<Mutex<InspectorKeys>>,
        selected: &str,
        target: &SessionTarget,
        key: &Option<(SessionTarget, u64)>,
        generation: u64,
    ) {
        let registers_due = {
            let mut keys = lock(
                state,
                "state mutex poisoned: a thread panicked while holding it",
            );
            if key.is_none() {
                keys.registers = None;
            }
            key.is_some() && key != &keys.registers
        };
        if registers_due {
            self.spawn_registers_poll(state, selected, target, key, generation);
        }
    }

    pub(super) async fn inspect(
        &self,
        target: &SessionTarget,
        panel: Panel,
        offset: u64,
        cpu: CpuQuery,
        command: &DebugCommand,
    ) -> io::Result<Value> {
        let mut value = dispatch_debug(&self.host, target, command).await?;
        self.stream_fields(target, panel, &mut value).await?;
        self.state_fields(target, panel, &mut value).await?;
        self.cpu_fields(target, panel, cpu, &mut value).await?;
        self.memory_fields(target, panel, offset, &mut value)
            .await?;
        Ok(value)
    }

    /// Worker status and trace stream for the stream panels.
    async fn stream_fields(
        &self,
        target: &SessionTarget,
        panel: Panel,
        value: &mut Value,
    ) -> io::Result<()> {
        if !matches!(panel, Panel::Timeline | Panel::Ipc) {
            return Ok(());
        }
        let status = dispatch_debug(&self.host, target, &DebugCommand::Status).await?;
        if !target.accepts_reply(&status) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "Guest changed"));
        }
        value["subscriptions"] = status["events"].clone();
        if panel == Panel::Timeline {
            value["citrace"] =
                match dispatch_debug(&self.host, target, &DebugCommand::CitraceStatus).await {
                    Ok(reply) if target.accepts_reply(&reply) => reply,
                    Ok(_) => {
                        return Err(io::Error::new(io::ErrorKind::Interrupted, "Guest changed"))
                    }
                    Err(error) => serde_json::json!({"error": error.to_string()}),
                };
        }
        Ok(())
    }

    /// Movie, rewind and checkpoint state for the States panel.
    async fn state_fields(
        &self,
        target: &SessionTarget,
        panel: Panel,
        value: &mut Value,
    ) -> io::Result<()> {
        if panel != Panel::States {
            return Ok(());
        }
        let paused = value["paused"] == true && value["state"] != "idle";
        for (key, command) in [
            ("movie", DebugCommand::MovieStatus),
            ("rewind", DebugCommand::RewindStatus),
            ("checkpoints", DebugCommand::States),
        ] {
            if key == "checkpoints" && !paused {
                continue;
            }
            match dispatch_debug(&self.host, target, &command).await {
                Ok(reply) if target.accepts_reply(&reply) => value[key] = reply,
                Ok(_) => return Err(io::Error::new(io::ErrorKind::Interrupted, "Guest changed")),
                Err(error) => value[key] = serde_json::json!({"error": error.to_string()}),
            }
        }
        value["rewind_policy"] = self.host.policy_status()["rewind"].clone();
        Ok(())
    }

    /// Disassembly, source and stopped-frame variables for the CPU panel.
    async fn cpu_fields(
        &self,
        target: &SessionTarget,
        panel: Panel,
        cpu: CpuQuery,
        value: &mut Value,
    ) -> io::Result<()> {
        if panel != Panel::Cpu {
            return Ok(());
        }
        let pc = value["registers"][15]
            .as_u64()
            .and_then(|pc| u32::try_from(pc).ok());
        let location = cpu.address.or_else(|| {
            pc.map(|pc| CpuAddress {
                address: pc,
                thumb: value["cpsr"].as_u64().unwrap_or(0) & 32 != 0,
            })
        });
        if let Some(CpuAddress { address, thumb }) = location {
            // Keep the automatic preview inside the guest page containing
            // the PC. The neighboring page may not be mapped.
            const PAGE_SIZE: u32 = 4096;
            let command = DebugCommand::Disassemble {
                address,
                length: 64.min(PAGE_SIZE - address % PAGE_SIZE),
                thumb,
            };
            match dispatch_debug(&self.host, target, &command).await {
                Ok(assembly) => value["disassembly"] = assembly,
                Err(error) => {
                    value["disassembly_error"] = format!("0x{address:08x} · {error}").into();
                }
            }
        } else {
            value["disassembly_error"] = "The worker did not return a program counter".into();
        }
        // The source around the shown code's DWARF line (#77), with the source
        // breakpoints so the inspector can mark and toggle lines.
        let source = &value["disassembly"]["source"];
        let location = source["file"].as_str().map(str::to_owned).zip(
            source["line"]
                .as_u64()
                .and_then(|line| u32::try_from(line).ok()),
        );
        if let Some((file, line)) = location {
            let excerpt = DebugCommand::SourceExcerpt {
                file,
                line,
                context: 6,
            };
            for (key, command) in [
                ("source_excerpt", excerpt),
                ("source_breakpoints", DebugCommand::SourceBreakpoints),
            ] {
                match dispatch_debug(&self.host, target, &command).await {
                    Ok(reply) if target.accepts_reply(&reply) => value[key] = reply,
                    Ok(_) => {
                        return Err(io::Error::new(io::ErrorKind::Interrupted, "Guest changed"))
                    }
                    Err(error) => value[format!("{key}_error")] = error.to_string().into(),
                }
            }
        }
        // The stopped frame's DWARF variables (#78); the worker refuses while running.
        if value["paused"] == true && !value["disassembly"]["source"].is_null() {
            let command = DebugCommand::InspectVariable {
                core: cpu.core,
                frame: 0,
                name: None,
                depth: 1,
            };
            match dispatch_debug(&self.host, target, &command).await {
                Ok(reply) if target.accepts_reply(&reply) => value["variables"] = reply,
                Ok(_) => return Err(io::Error::new(io::ErrorKind::Interrupted, "Guest changed")),
                Err(error) => value["variables_error"] = error.to_string().into(),
            }
        }
        Ok(())
    }

    /// One page of guest memory for the Memory panel.
    async fn memory_fields(
        &self,
        target: &SessionTarget,
        panel: Panel,
        offset: u64,
        value: &mut Value,
    ) -> io::Result<()> {
        if panel != Panel::Memory {
            return Ok(());
        }
        let Some(address) = inspection::memory_address(offset) else {
            return Ok(());
        };
        let command = DebugCommand::ReadMemory {
            address,
            length: inspection::memory_length(address),
        };
        match dispatch_debug(&self.host, target, &command).await {
            Ok(bytes) if target.accepts_reply(&bytes) => value["memory_page"] = bytes,
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "Guest changed during memory read",
                ))
            }
            Err(error) => value["memory_error"] = format!("0x{address:08x} · {error}").into(),
        }
        Ok(())
    }
}

/// One inspection request spawned by the poll loop.
struct InspectRequest {
    target: SessionTarget,
    panel: Panel,
    offset: u64,
    cpu: CpuQuery,
    command: DebugCommand,
    view_key: InspectionRequest,
    generation: u64,
}

/// Whether the current view or frame makes another inspection due.
fn inspection_due(
    state: &Mutex<InspectorKeys>,
    target: &SessionTarget,
    view_key: &InspectionRequest,
    panel: Panel,
    offset: u64,
    paused: bool,
) -> bool {
    let keys = lock(
        state,
        "state mutex poisoned: a thread panicked while holding it",
    );
    match &keys.inspection {
        None => true,
        Some(request) => {
            (&request.target, &request.selection) != (target, &view_key.selection)
                || if panel.live() {
                    keys.inspected_at.elapsed() >= INSPECT_PERIOD
                } else {
                    paused
                        && (request.generation != view_key.generation
                            || panel == Panel::Memory
                                && offset != 0
                                && keys.inspected_at.elapsed() >= INSPECT_PERIOD)
                }
        }
    }
}

/// Run one inspection, then cache and publish it if it is still current.
async fn inspect_once(
    loops: InspectorPoller,
    state: Arc<Mutex<InspectorKeys>>,
    request: InspectRequest,
) {
    let result: io::Result<Value> = timed(
        &loops.slots,
        "inspection",
        &request.target.id,
        fetch(&loops, &state, &request),
    )
    .await;
    let reply = match result {
        Ok(value) if loops.current_reply(&request.target, request.generation, &value) => Ok(value),
        Ok(_) => return,
        Err(error) => Err((error.kind(), error.to_string())),
    };
    let view = cached_view(&state, &request, &reply).unwrap_or_else(|| {
        Arc::new(match &reply {
            Ok(value) => Inspection::from_value(value, request.panel),
            Err((kind, message)) => Inspection::failed(io::Error::new(*kind, message.clone())),
        })
    });
    publish_inspection(&loops, &state, &request, reply, view);
}

/// Fetch the panel data, adding the ARM11 core count for CPU queries.
async fn fetch(
    loops: &InspectorPoller,
    state: &Mutex<InspectorKeys>,
    request: &InspectRequest,
) -> io::Result<Value> {
    let mut value = loops
        .inspect(
            &request.target,
            request.panel,
            request.offset,
            request.cpu,
            &request.command,
        )
        .await?;
    if request.panel == Panel::Cpu {
        let count = cpu_model_count(loops, state, &request.target).await;
        if let Some(count) = count {
            value["arm11_cores"] = count.into();
            lock(
                state,
                "state mutex poisoned: a thread panicked while holding it",
            )
            .cpu_model = Some((request.target.clone(), count));
        }
    }
    Ok(value)
}

/// ARM11 core count from the boot setting, cached per target.
async fn cpu_model_count(
    loops: &InspectorPoller,
    state: &Mutex<InspectorKeys>,
    target: &SessionTarget,
) -> Option<u32> {
    let known = lock(
        state,
        "state mutex poisoned: a thread panicked while holding it",
    )
    .cpu_model
    .as_ref()
    .filter(|(owner, _)| owner == target)
    .map(|(_, count)| *count);
    if let Some(count) = known {
        return Some(count);
    }
    let profile = dispatch_debug(
        &loops.host,
        target,
        &DebugCommand::SettingsGet {
            name: "is_new_3ds".into(),
        },
    )
    .await;
    profile
        .ok()
        .filter(|reply| target.accepts_reply(reply))
        .and_then(|reply| {
            // Both pinned workers use two or four ARM11 cores from this boot setting.
            reply["value"].as_bool().map(|new| if new { 4 } else { 2 })
        })
}

fn cached_view(
    state: &Mutex<InspectorKeys>,
    request: &InspectRequest,
    reply: &InspectionReply,
) -> Option<Arc<Inspection>> {
    let keys = lock(
        state,
        "state mutex poisoned: a thread panicked while holding it",
    );
    keys.inspection
        .as_ref()
        .filter(|request_key| {
            request_key.target == request.target
                && request_key.selection == request.view_key.selection
        })
        .and(keys.last_view.as_ref())
        .filter(|(previous, _)| previous == reply)
        .map(|(_, view)| view.clone())
}

fn publish_inspection(
    loops: &InspectorPoller,
    state: &Mutex<InspectorKeys>,
    request: &InspectRequest,
    reply: InspectionReply,
    view: Arc<Inspection>,
) {
    let mut update = lock(
        &loops.published,
        "loops.published mutex poisoned: a thread panicked while holding it",
    );
    let current = loops.inspection_selection.borrow();
    let already_published = update
        .inspection
        .as_ref()
        .is_some_and(|snapshot| Arc::ptr_eq(&snapshot.view, &view));
    let mut keys = lock(
        state,
        "state mutex poisoned: a thread panicked while holding it",
    );
    keys.inspected_at = Instant::now();
    if loops.current(&request.target, request.generation)
        && current.panel == request.panel
        && current.offset_for(&request.target) == request.offset
        && current.cpu_for(&request.target) == request.cpu
        && (already_published
            || update.publish_inspection(InspectionSnapshot {
                target: Some(request.target.clone()),
                panel: request.panel,
                offset: Some(request.offset),
                cpu: request.cpu,
                view: view.clone(),
            }))
    {
        keys.inspection = Some(request.view_key.clone());
        keys.last_view = Some((reply, view));
        if !already_published {
            wake_window(&loops.window_updates, &loops.preview_visible);
        }
    }
}
