//! Source-level breakpoints, stepping and excerpts over a verified ELF binding (lotus#77).
//!
//! Source breakpoints are kept by the host as `file:line` and expanded into worker
//! execute breakpoints (`breakpoint_set`, run under the JIT) at every statement start of
//! that line in the bound build. A new binding re-arms them at the new build's
//! addresses; a guest epoch change retires the worker breakpoints of the old build, so a
//! stale executable address never stays armed. The worker clears its breakpoints on
//! `load` and `reset` (`ctr_worker/control.h`, `debug.Clear()`) but keeps them across
//! `load_state` and replay, which is why the host removes them itself.
//!
//! Source stepping runs single-instruction `step` requests inside the current line and
//! stops at the first `is_stmt` row start of another line. In `over` mode a call runs to
//! its return address with `run_to` (a temporary JIT breakpoint) instead of being
//! stepped. Every result reports the instruction count, the stop's statement status and
//! inline depth; a thread switch, another stop reason or an exhausted budget ends the
//! step with that reason instead of a guessed line.
use crate::debug_image::{validate, DebugImage, SymbolSlot};
use crate::native_session::NativeSession;
use lotus_debugger::symbols::ReturnAddress;
use lotus_protocol::debug::{BreakpointKind, DebugCommand as D, SourceStepMode};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::poison::lock;

const REGISTRY: &str = "DebugSourceRegistry.entries";
const SLOT: &str = "DebugSourceSlot.image";

#[derive(Debug, Clone)]
struct Site {
    address: u32,
    thumb: bool,
    breakpoint: u64,
}

#[derive(Debug, Clone)]
struct Armed {
    epoch: u64,
    generation: u64,
    path: String,
    sites: Vec<Site>,
}

#[derive(Debug)]
struct SourceBreakpoint {
    file: String,
    line: u32,
    armed: Option<Armed>,
    /// Why the breakpoint is not armed.
    pending: Option<String>,
    /// Restored investigations stay pinned to the recorded executable.
    expected_hashes: Option<(String, String)>,
}

/// One session's source breakpoints.
#[derive(Debug, Default)]
pub(crate) struct SourceBreakpoints {
    next: u64,
    entries: BTreeMap<u64, SourceBreakpoint>,
}

impl SourceBreakpoints {
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl SourceBreakpoint {
    fn describe(&self, id: u64) -> Value {
        let mut value = json!({"id": id, "file": self.file, "line": self.line});
        match (&self.armed, &self.pending) {
            (Some(armed), _) => {
                value["state"] = "armed".into();
                value["path"] = armed.path.clone().into();
                value["epoch"] = armed.epoch.into();
                value["generation"] = armed.generation.into();
                value["sites"] = armed
                    .sites
                    .iter()
                    .map(|s| json!({"address": s.address, "thumb": s.thumb, "breakpoint": s.breakpoint}))
                    .collect();
                value["ambiguous"] = (armed.sites.len() > 1).into();
            }
            (None, reason) => {
                value["state"] = "pending".into();
                value["reason"] = reason.clone().into();
            }
        }
        value
    }
}

/// Set worker execute breakpoints at every statement start of `file:line`.
async fn arm(
    native: &mut NativeSession,
    image: (&lotus_debugger::symbols::Symbols, u64, u64),
    file: &str,
    line: u32,
) -> io::Result<Armed> {
    let (index, epoch, generation) = image;
    let (source, statements) = index.source_statements(file, line)?;
    let path = source.path.clone();
    let mut sites = Vec::new();
    for (address, thumb) in statements {
        let set = native
            .debug(&D::BreakpointSet {
                address,
                length: if thumb { 2 } else { 4 },
                kind: BreakpointKind::Execute,
            })
            .await;
        match set.and_then(|reply| {
            reply["id"]
                .as_u64()
                .ok_or_else(|| io::Error::other("breakpoint_set reply has no id"))
        }) {
            Ok(breakpoint) => sites.push(Site {
                address,
                thumb,
                breakpoint,
            }),
            Err(error) => {
                disarm(native, &sites).await;
                return Err(error);
            }
        }
    }
    Ok(Armed {
        epoch,
        generation,
        path,
        sites,
    })
}

/// Remove worker breakpoints; ones the worker already dropped (load, reset, manual
/// removal) are ignored.
async fn disarm(native: &mut NativeSession, sites: &[Site]) {
    for site in sites {
        let _ = native
            .debug(&D::BreakpointRemove {
                id: site.breakpoint,
            })
            .await;
    }
}

fn image_parts(image: &DebugImage) -> (&lotus_debugger::symbols::Symbols, u64, u64) {
    (&image.index, image.epoch, image.generation())
}

/// The validated binding, or why there is none. The caller holds the native lock, so
/// the binding cannot change; the `Arc` lets awaits run without the slot lock.
pub(crate) async fn bound(
    slot: &Mutex<SymbolSlot>,
    native: &mut NativeSession,
) -> io::Result<Arc<DebugImage>> {
    validate(slot, native).await?;
    let slot = lock(slot, SLOT);
    slot.image.clone().ok_or_else(|| slot.missing())
}

pub(crate) async fn set(
    slot: &Mutex<SymbolSlot>,
    registry: &Mutex<SourceBreakpoints>,
    native: &mut NativeSession,
    file: &str,
    line: u32,
) -> io::Result<Value> {
    let image = bound(slot, native).await?;
    set_bound(registry, native, &image, file, line, None).await
}

pub(crate) async fn restore(
    slot: &Mutex<SymbolSlot>,
    registry: &Mutex<SourceBreakpoints>,
    native: &mut NativeSession,
    saved: &crate::investigation::SavedBreakpoint,
) -> io::Result<Value> {
    let image = bound(slot, native).await?;
    if !image.matches_hashes(&saved.content_sha256, &saved.elf_sha256) {
        return Err(investigation_image_mismatch());
    }
    set_bound(
        registry,
        native,
        &image,
        &saved.location.file,
        saved.location.line,
        Some((saved.content_sha256.clone(), saved.elf_sha256.clone())),
    )
    .await
}

fn investigation_image_mismatch() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "bound content or ELF hash differs from the saved investigation breakpoint",
    )
}

async fn set_bound(
    registry: &Mutex<SourceBreakpoints>,
    native: &mut NativeSession,
    image: &DebugImage,
    file: &str,
    line: u32,
    expected_hashes: Option<(String, String)>,
) -> io::Result<Value> {
    let armed = arm(native, image_parts(image), file, line).await?;
    let mut registry = lock(registry, REGISTRY);
    registry.next += 1;
    let id = registry.next;
    let entry = SourceBreakpoint {
        file: file.to_string(),
        line,
        armed: Some(armed),
        pending: None,
        expected_hashes,
    };
    let mut reply = entry.describe(id);
    reply["image"] = image.describe();
    registry.entries.insert(id, entry);
    Ok(reply)
}

pub(crate) async fn remove(
    registry: &Mutex<SourceBreakpoints>,
    native: &mut NativeSession,
    id: u64,
) -> io::Result<Value> {
    let entry = lock(registry, REGISTRY)
        .entries
        .remove(&id)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "unknown source breakpoint"))?;
    if let Some(armed) = entry.armed.filter(|armed| armed.epoch == native.epoch()) {
        disarm(native, &armed.sites).await;
    }
    Ok(json!({"removed": id}))
}

pub(crate) async fn list(
    registry: &Mutex<SourceBreakpoints>,
    native: &mut NativeSession,
) -> io::Result<Value> {
    let worker = native.debug(&D::Breakpoints).await?;
    let present: Vec<u64> = worker["breakpoints"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|bp| bp["id"].as_u64())
        .collect();
    let epoch = native.epoch();
    let registry = lock(registry, REGISTRY);
    let entries: Vec<Value> = registry
        .entries
        .iter()
        .map(|(id, entry)| {
            let mut value = entry.describe(*id);
            if let Some(armed) = &entry.armed {
                let missing = armed
                    .sites
                    .iter()
                    .filter(|site| armed.epoch != epoch || !present.contains(&site.breakpoint))
                    .count();
                if missing > 0 {
                    value["state"] = "incomplete".into();
                    value["missing_sites"] = missing.into();
                }
            }
            value
        })
        .collect();
    Ok(json!({"source_breakpoints": entries, "epoch": epoch}))
}

/// Re-arm every source breakpoint for a new binding. Called with the guest paused.
pub(crate) async fn rearm(
    slot: &Mutex<SymbolSlot>,
    registry: &Mutex<SourceBreakpoints>,
    native: &mut NativeSession,
) -> Value {
    let Some(image) = lock(slot, SLOT).image.clone() else {
        return Value::Array(Vec::new());
    };
    let ids: Vec<u64> = lock(registry, REGISTRY).entries.keys().copied().collect();
    let mut results = Vec::new();
    for id in ids {
        let Some((file, line, previous, matching_image)) =
            lock(registry, REGISTRY).entries.get_mut(&id).map(|entry| {
                let matching = entry
                    .expected_hashes
                    .as_ref()
                    .is_none_or(|(content, elf)| image.matches_hashes(content, elf));
                (entry.file.clone(), entry.line, entry.armed.take(), matching)
            })
        else {
            continue;
        };
        if let Some(previous) = previous.filter(|p| p.epoch == native.epoch()) {
            disarm(native, &previous.sites).await;
        }
        let armed = if matching_image {
            arm(native, image_parts(&image), &file, line).await
        } else {
            Err(investigation_image_mismatch())
        };
        let mut registry = lock(registry, REGISTRY);
        let Some(entry) = registry.entries.get_mut(&id) else {
            continue;
        };
        match armed {
            Ok(armed) => {
                entry.armed = Some(armed);
                entry.pending = None;
            }
            Err(error) => entry.pending = Some(error.to_string()),
        }
        results.push(entry.describe(id));
    }
    Value::Array(results)
}

/// After a guest epoch change: remove the old build's worker breakpoints and mark every
/// source breakpoint pending until the next binding.
pub(crate) async fn retire(registry: &Mutex<SourceBreakpoints>, native: &mut NativeSession) {
    let epoch = native.epoch();
    let stale: Vec<Site> = {
        let mut registry = lock(registry, REGISTRY);
        let mut stale = Vec::new();
        for entry in registry.entries.values_mut() {
            if entry
                .armed
                .as_ref()
                .is_some_and(|armed| armed.epoch != epoch)
            {
                let armed = entry.armed.take().expect("checked");
                stale.extend(armed.sites);
                entry.pending = Some(format!(
                    "guest epoch {epoch} replaced the armed build; load the matching ELF to re-arm"
                ));
            }
        }
        stale
    };
    disarm(native, &stale).await;
}

/// Record why unarmed source breakpoints stay pending.
pub(crate) fn defer(registry: &Mutex<SourceBreakpoints>, reason: &str) {
    for entry in lock(registry, REGISTRY).entries.values_mut() {
        if entry.armed.is_none() {
            entry.pending = Some(reason.to_string());
        }
    }
}

/// ARM ARM (DDI 0100I) A4.1.10 BL, A4.1.12 BLX(1) and BLX(2); Thumb BL/BLX pairs and
/// BLX(2) (A7.1.18, A7.1.25). Returns the return address of a call at `pc`.
fn call_return(pc: u32, thumb: bool, bytes: &[u8]) -> Option<u32> {
    let word = u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?);
    if thumb {
        let first = word & 0xffff;
        let second = word >> 16;
        if first & 0xf800 == 0xf000 && matches!(second & 0xd000, 0xd000 | 0xc000) {
            return Some(pc + 4);
        }
        (first & 0xff87 == 0x4780).then_some(pc + 2)
    } else {
        let bl = word >> 28 != 0xf && word & 0x0f00_0000 == 0x0b00_0000;
        let blx_immediate = word & 0xfe00_0000 == 0xfa00_0000;
        let blx_register = word >> 28 != 0xf && word & 0x0fff_fff0 == 0x012f_ff30;
        (bl || blx_immediate || blx_register).then_some(pc + 4)
    }
}

#[derive(Clone)]
struct Pc {
    pc: u32,
    sp: u32,
    lr: u32,
    thumb: bool,
    thread: Value,
}

async fn pc(native: &mut NativeSession, core: u32) -> io::Result<Pc> {
    let registers = native.debug(&D::Registers { core }).await?;
    let pc = registers["registers"][15]
        .as_u64()
        .ok_or_else(|| io::Error::other("registers reply has no pc"))? as u32;
    let cpsr = registers["cpsr"]
        .as_u64()
        .ok_or_else(|| io::Error::other("registers reply has no cpsr"))?;
    let sp = registers["registers"][13]
        .as_u64()
        .ok_or_else(|| io::Error::other("registers reply has no sp"))? as u32;
    let lr = registers["registers"][14]
        .as_u64()
        .ok_or_else(|| io::Error::other("registers reply has no lr"))? as u32;
    Ok(Pc {
        pc,
        sp,
        lr,
        thumb: cpsr & 0x20 != 0,
        thread: registers["thread"].clone(),
    })
}

/// Wait for the worker's next `stopped` notification after a resume.
async fn stopped(
    events: &mut tokio::sync::broadcast::Receiver<Value>,
    native: &mut NativeSession,
) -> io::Result<Value> {
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(remaining, events.recv()).await {
            Err(_) => {
                native.pause().await?;
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "guest did not stop within 25 s; paused it",
                ));
            }
            Ok(Ok(event)) if event["data"]["kind"] == "stopped" => {
                native.status().await?;
                return Ok(event["data"].clone());
            }
            Ok(Ok(_)) => {}
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                let status = native.status().await?;
                if status["paused"] == true && status["stop"].is_object() {
                    return Ok(status["stop"].clone());
                }
            }
            Ok(Err(error)) => return Err(io::Error::other(error)),
        }
    }
}

/// What a stop shows. At the entry of inlined subroutines the inlined frames are hidden
/// and the stop is shown at their call site in the caller, like gdb's
/// `skip_inline_frames`; `hidden` says how many are hidden.
#[derive(Debug, Clone)]
struct View {
    file: String,
    line: u32,
    column: u32,
    depth: usize,
    hidden: u32,
    statement: bool,
}

/// The view at `pc`, hiding `hidden` inlined frames (default: all that begin at `pc`).
fn view(
    index: &lotus_debugger::symbols::Symbols,
    pc: u32,
    hidden: Option<u32>,
) -> io::Result<Option<View>> {
    let hidden = hidden.unwrap_or_else(|| index.inline_entries_at(pc));
    let Some((file, at)) = index.line_row(pc) else {
        return Ok(None);
    };
    if hidden == 0 {
        return Ok(Some(View {
            file: file.path.clone(),
            line: at.line,
            column: at.column,
            depth: index.inline_depth(pc)?,
            hidden,
            statement: at.statement_start,
        }));
    }
    // A call site is where execution of its line's inlined call begins.
    Ok(index.frame_view(pc, hidden)?.map(|frame| View {
        file: frame.file,
        line: frame.line,
        column: frame.column,
        depth: frame.depth,
        hidden,
        statement: true,
    }))
}

/// Where `pc` is in source. `certainty` says how much the line table supports: a
/// statement start, an inlined call site, an address inside a statement, or no line
/// information at all.
fn location(
    index: &lotus_debugger::symbols::Symbols,
    pc: u32,
    hidden: Option<u32>,
) -> io::Result<Value> {
    let row = index.line_row(pc);
    let shown = view(index, pc, hidden)?;
    let certainty = match (&shown, row) {
        (Some(shown), _) if shown.hidden > 0 => "inline_call_site",
        (_, Some((_, at))) if at.statement_start => "statement_start",
        (_, Some(_)) => "inside_statement",
        _ => "no_line_information",
    };
    Ok(json!({
        "pc": pc,
        "thumb": index.thumb_at(pc),
        "file": shown.as_ref().map(|v| v.file.clone()),
        "line": shown.as_ref().map(|v| v.line),
        "column": shown.as_ref().map(|v| v.column).filter(|column| *column != 0),
        "discriminator": row.map(|(_, at)| at.discriminator).filter(|d| *d != 0),
        "range": row.map(|(_, at)| [at.range.0, at.range.1]),
        "certainty": certainty,
        "function": index.function_at(pc).map(|(_, _, name)| name.to_string()),
        "inline_depth": shown.as_ref().map(|v| v.depth),
        "hidden_inline_frames": shown.as_ref().map_or(0, |v| v.hidden),
    }))
}

/// A stop's inline view, kept so the next source step starts from what was shown.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Presented {
    epoch: u64,
    pc: u32,
    /// The worker's stop sequence; any execution or new stop replaces it.
    sequence: Value,
    hidden: u32,
}

/// Inlined frames the last source step hid at this stop, so variable inspection counts
/// frames as that step's location showed them; 0 for any other stop.
pub(crate) fn presented_hidden(
    slot: &Mutex<SymbolSlot>,
    epoch: u64,
    pc: u32,
    sequence: &Value,
) -> u32 {
    lock(slot, SLOT)
        .presented
        .as_ref()
        .filter(|p| p.epoch == epoch && p.pc == pc && &p.sequence == sequence)
        .map_or(0, |p| p.hidden)
}

pub(crate) async fn step(
    slot: &Mutex<SymbolSlot>,
    native: &mut NativeSession,
    core: u32,
    mode: SourceStepMode,
    max_instructions: u32,
    check: &(dyn Fn() -> io::Result<()> + Sync),
) -> io::Result<Value> {
    let image = bound(slot, native).await?;
    let epoch = native.epoch();
    let before = native.status().await?["stop"]["sequence"].clone();
    let start = pc(native, core).await?;
    let shown = lock(slot, SLOT)
        .presented
        .as_ref()
        .filter(|p| p.epoch == epoch && p.pc == start.pc && p.sequence == before)
        .map(|p| p.hidden);
    let result = Walk::new(
        &image,
        native,
        core,
        mode,
        max_instructions,
        check,
        start,
        shown,
    )?
    .run()
    .await?;
    let after = native.status().await?["stop"]["sequence"].clone();
    let location = &result["location"];
    lock(slot, SLOT).presented = location["pc"].as_u64().map(|pc| Presented {
        epoch,
        pc: pc as u32,
        sequence: after,
        hidden: location["hidden_inline_frames"].as_u64().unwrap_or(0) as u32,
    });
    Ok(result)
}

/// One source-level step, with the context and counters it shares.
struct Walk<'a> {
    image: &'a DebugImage,
    index: &'a lotus_debugger::symbols::Symbols,
    native: &'a mut NativeSession,
    core: u32,
    mode: SourceStepMode,
    max_instructions: u32,
    check: &'a (dyn Fn() -> io::Result<()> + Sync),
    from: View,
    start: Pc,
    start_pc: u32,
    start_function: Option<(u32, u32)>,
    epoch: u64,
    instructions: u32,
    calls: u32,
}

/// What one instruction did: a stop to classify, or an already finished walk.
enum Executed {
    Stepped { call: Option<u32>, stop: Value },
    Finished(Value),
}

impl<'a> Walk<'a> {
    #[expect(
        clippy::too_many_arguments,
        reason = "walk threads the image, session and budgets through one recursion"
    )]
    fn new(
        image: &'a DebugImage,
        native: &'a mut NativeSession,
        core: u32,
        mode: SourceStepMode,
        max_instructions: u32,
        check: &'a (dyn Fn() -> io::Result<()> + Sync),
        start: Pc,
        shown: Option<u32>,
    ) -> io::Result<Self> {
        let index = &image.index;
        let Some(from) = view(index, start.pc, shown)? else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "no DWARF line information at {:#010x}; use instruction stepping",
                    start.pc
                ),
            ));
        };
        let start_function = index.function_at(start.pc).map(|(s, e, _)| (s, e));
        let start_pc = start.pc;
        let epoch = native.epoch();
        Ok(Self {
            image,
            index,
            native,
            core,
            mode,
            max_instructions,
            check,
            from,
            start,
            start_pc,
            start_function,
            epoch,
            instructions: 0,
            calls: 0,
        })
    }

    async fn run(mut self) -> io::Result<Value> {
        // Into from an inlined call site enters the inlined frame without executing, as
        // gdb's `step_into_inline_frame` does.
        if self.mode == SourceStepMode::Into && self.from.hidden > 0 {
            let hidden = Some(self.from.hidden - 1);
            return self.finish("entered_inline", &self.start, hidden, &Value::Null);
        }
        // Out of a concrete function runs to the return address that `.debug_frame` gives,
        // checking SP against the CFA; without call-frame information it uses the worker's
        // backtrace-based `step_out`. Out of an inlined frame steps until the depth drops.
        if self.mode == SourceStepMode::Out && self.from.depth == 0 {
            return self.step_out().await;
        }
        let mut current = self.start.clone();
        // Into stopped at a function entry: (post-prologue target, function start, end).
        let mut prologue: Option<(u32, u32, u32)> = None;
        loop {
            if let Some(result) = self.one(&mut current, &mut prologue).await? {
                return Ok(result);
            }
        }
    }

    /// Run out of the current concrete frame to its caller.
    async fn step_out(&mut self) -> io::Result<Value> {
        if let Some(rule) = self.index.frame_rule(self.start.pc)? {
            let registers = self.native.debug(&D::Registers { core: self.core }).await?;
            let register = |number: u16| {
                registers["registers"][usize::from(number)]
                    .as_u64()
                    .filter(|_| number < 16)
                    .map(|value| value as u32)
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::Unsupported,
                            format!("call-frame rule uses register {number}"),
                        )
                    })
            };
            let cfa = (i64::from(register(rule.cfa_register)?) + rule.cfa_offset) as u32;
            let target = match rule.return_address {
                ReturnAddress::Register(number) => register(number)?,
                ReturnAddress::Saved(offset) => {
                    let reply = self
                        .native
                        .debug(&D::ReadMemory {
                            address: (i64::from(cfa) + offset) as u32,
                            length: 4,
                        })
                        .await?;
                    let bytes: Vec<u8> =
                        serde_json::from_value(reply["bytes"].clone()).map_err(io::Error::other)?;
                    u32::from_le_bytes(bytes.get(..4).and_then(|b| b.try_into().ok()).ok_or_else(
                        || io::Error::other("short read of the saved return address"),
                    )?)
                }
            };
            let mut result = match return_to(self.native, self.core, target & !1, cfa).await? {
                Ok(stop) => {
                    let now = pc(self.native, self.core).await?;
                    self.finish("returned", &now, None, &stop)?
                }
                Err((at, stop)) => self.finish("stopped", &at, None, &stop)?,
            };
            result["unwind"] = "debug_frame".into();
            return Ok(result);
        }
        let mut events = self.native.subscribe();
        let reply = self.native.debug(&D::StepOut { core: self.core }).await?;
        let stop = stopped(&mut events, self.native).await?;
        let now = pc(self.native, self.core).await?;
        let reason = if stop["reason"] == "breakpoint"
            && stop["breakpoint"] == reply["temporary_breakpoint"]
        {
            "returned"
        } else {
            "stopped"
        };
        let mut result = self.finish(reason, &now, None, &stop)?;
        result["unwind"] = "worker_backtrace".into();
        Ok(result)
    }

    /// One instruction step; `Some` ends the walk.
    async fn one(
        &mut self,
        current: &mut Pc,
        prologue: &mut Option<(u32, u32, u32)>,
    ) -> io::Result<Option<Value>> {
        (self.check)()?;
        if self.instructions >= self.max_instructions {
            return Ok(Some(self.finish("budget", current, None, &Value::Null)?));
        }
        let (call, mut stop) = match self.execute(current).await? {
            Executed::Stepped { call, stop } => (call, stop),
            Executed::Finished(value) => return Ok(Some(value)),
        };
        let mut next = pc(self.native, self.core).await?;
        // gdb's `step` only enters functions that have line information.
        if let (SourceStepMode::Into, Some(address)) = (self.mode, call) {
            if next.thread == current.thread && self.index.line_at(next.pc).is_none() {
                next = follow_veneer(
                    self.native,
                    self.core,
                    self.index,
                    next,
                    current,
                    address,
                    &mut self.instructions,
                )
                .await?;
            }
            if next.thread == current.thread && self.index.line_at(next.pc).is_none() {
                self.calls += 1;
                stop = match return_to(self.native, self.core, address, current.sp).await? {
                    Ok(stop) => stop,
                    Err((at, stop)) => return Ok(Some(self.finish("stopped", &at, None, &stop)?)),
                };
                next = pc(self.native, self.core).await?;
            }
        }
        if next.thread != current.thread {
            return Ok(Some(self.finish("thread_switch", &next, None, &stop)?));
        }
        *current = next;
        self.classify(current, &stop, prologue)
    }

    /// Execute one instruction, stepping over calls in `Over` and `Out`.
    async fn execute(&mut self, current: &Pc) -> io::Result<Executed> {
        let bytes = self
            .native
            .debug(&D::ReadMemory {
                address: current.pc,
                length: 4,
            })
            .await
            .ok()
            .and_then(|r| serde_json::from_value::<Vec<u8>>(r["bytes"].clone()).ok())
            .unwrap_or_default();
        let call = call_return(current.pc, current.thumb, &bytes);
        self.instructions += 1;
        match (self.mode, call) {
            (SourceStepMode::Over | SourceStepMode::Out, Some(address)) => {
                self.calls += 1;
                match return_to(self.native, self.core, address, current.sp).await? {
                    Ok(stop) => Ok(Executed::Stepped { call, stop }),
                    Err((at, stop)) => Ok(Executed::Finished(
                        self.finish("stopped", &at, None, &stop)?,
                    )),
                }
            }
            _ => {
                let reply = self
                    .native
                    .debug(&D::Step {
                        core: self.core,
                        count: 1,
                    })
                    .await?;
                let stop = reply["stop"].clone();
                if stop["reason"] != "step" || reply["instructions"] != 1 {
                    let now = pc(self.native, self.core).await?;
                    return Ok(Executed::Finished(
                        self.finish("stopped", &now, None, &stop)?,
                    ));
                }
                Ok(Executed::Stepped { call, stop })
            }
        }
    }

    /// Decide whether the new position ends the walk, enters a prologue or continues.
    fn classify(
        &self,
        current: &Pc,
        stop: &Value,
        prologue: &mut Option<(u32, u32, u32)>,
    ) -> io::Result<Option<Value>> {
        let address = current.pc & !1;
        if let Some((target, low, high)) = *prologue {
            if address == target {
                return Ok(Some(self.finish("statement", current, None, stop)?));
            }
            if (low..high).contains(&address) {
                return Ok(None);
            }
            *prologue = None;
        }
        let Some(here) = view(self.index, current.pc, None)? else {
            return Ok(None);
        };
        if self.mode == SourceStepMode::Out {
            if here.depth < self.from.depth {
                return Ok(Some(self.finish("returned", current, None, stop)?));
            }
            return Ok(None);
        }
        if !here.statement {
            return Ok(None);
        }
        let same_line = here.file == self.from.file && here.line == self.from.line;
        let in_start = self
            .start_function
            .is_some_and(|(start, end)| address >= start && address < end);
        match self.mode {
            SourceStepMode::Into => {
                // Stepping from a call site into its inlined body shows the inlined frame.
                if here.hidden > 0 && same_line && in_start {
                    let hidden = Some(here.hidden - 1);
                    return Ok(Some(self.finish("statement", current, hidden, stop)?));
                }
                if same_line && in_start {
                    return Ok(None);
                }
                if let (Some(target), Some((low, high, _))) = (
                    self.index.after_prologue(current.pc),
                    self.index.function_at(current.pc),
                ) {
                    *prologue = Some((target, low, high));
                    return Ok(None);
                }
            }
            SourceStepMode::Over => {
                if in_start && (same_line || here.depth > self.from.depth) {
                    return Ok(None);
                }
            }
            SourceStepMode::Out => unreachable!("handled above"),
        }
        Ok(Some(self.finish("statement", current, None, stop)?))
    }

    /// The step result at `at`.
    fn finish(
        &self,
        reason: &str,
        at: &Pc,
        hidden: Option<u32>,
        stop: &Value,
    ) -> io::Result<Value> {
        let mut result = json!({
            "reason": reason, "mode": self.mode, "core": self.core, "thread": at.thread,
            "epoch": self.epoch,
            "start": {"file": self.from.file, "line": self.from.line, "pc": self.start_pc,
                      "inline_depth": self.from.depth},
            "instructions": self.instructions, "calls_stepped_over": self.calls,
            "stop": stop, "image": self.image.describe(),
        });
        result["location"] = location(self.index, at.pc, hidden)?;
        Ok(result)
    }
}

/// Linker veneers (GNU ld `elf32-arm.c` stub templates, at most a few instructions)
/// forward a call without touching SP or LR. Follow such code from `next` into a callee
/// with line information; stop at anything that builds a frame or calls.
async fn follow_veneer(
    native: &mut NativeSession,
    core: u32,
    index: &lotus_debugger::symbols::Symbols,
    mut next: Pc,
    caller: &Pc,
    address: u32,
    instructions: &mut u32,
) -> io::Result<Pc> {
    for _ in 0..8 {
        if index.line_at(next.pc).is_some()
            || next.sp != caller.sp
            || next.lr & !1 != address & !1
            || next.thread != caller.thread
        {
            break;
        }
        let bytes = native
            .debug(&D::ReadMemory {
                address: next.pc,
                length: 4,
            })
            .await?;
        let bytes = serde_json::from_value::<Vec<u8>>(bytes["bytes"].clone()).unwrap_or_default();
        if call_return(next.pc, next.thumb, &bytes).is_some() {
            break;
        }
        let reply = native.debug(&D::Step { core, count: 1 }).await?;
        *instructions += 1;
        if reply["stop"]["reason"] != "step" || reply["instructions"] != 1 {
            break;
        }
        next = pc(native, core).await?;
    }
    Ok(next)
}

/// Resume until the call made with stack pointer `sp` returns to `address`. ARM `BL` and
/// `BLX` leave SP unchanged (ARM ARM A4.1.10, A4.1.12), so a hit with another SP is a
/// recursive activation and is resumed again. `Err` carries any other stop.
async fn return_to(
    native: &mut NativeSession,
    core: u32,
    address: u32,
    sp: u32,
) -> io::Result<Result<Value, (Pc, Value)>> {
    loop {
        let mut events = native.subscribe();
        let reply = native.debug(&D::RunTo { core, address }).await?;
        let stop = stopped(&mut events, native).await?;
        let now = pc(native, core).await?;
        if stop["reason"] != "breakpoint" || stop["breakpoint"] != reply["temporary_breakpoint"] {
            return Ok(Err((now, stop)));
        }
        if now.sp == sp {
            return Ok(Ok(stop));
        }
    }
}

/// A local source root and an optional build-time prefix it replaces.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SourceRoot {
    pub path: PathBuf,
    /// DWARF path prefix recorded at build time; replaced by `path`.
    #[serde(default)]
    pub from: Option<String>,
}

pub(crate) use crate::source_excerpt::excerpt;
