//! Validated operations shared by every debugger surface.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::debug_types::{default_true, inspect_depth, settings_page_size, state_hash_chunk_kib};
pub use crate::debug_types::{
    AssetKind, BreakpointKind, Condition, EventCategory, GpuCapture, MatrixProfile,
    PeripheralInput, Predicate, ScanMode, SettingValue, SourceStepMode, StorageArea,
};
use crate::debug_validation;

/// A worker setting value; its JSON shape is the tag.
/// Unknown operations and fields fail before reaching a worker.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum DebugCommand {
    /// Current worker status, gauges and pending stop.
    Status,
    /// Load approved content.
    Load {
        /// Approved content handle.
        asset: String,
    },
    /// Reset the guest.
    Reset,
    /// Stop the worker.
    Stop,
    /// Page through the worker's settings.
    SettingsList {
        /// First entry to return.
        #[serde(default)]
        offset: u32,
        /// Most entries to return.
        #[serde(default = "settings_page_size")]
        limit: u32,
    },
    /// Read one worker setting.
    SettingsGet {
        /// Registry key.
        name: String,
    },
    /// Write one worker setting.
    SettingsSet {
        /// Registry key.
        name: String,
        /// New value, checked against the registry type.
        value: SettingValue,
    },
    /// Settings that differ from the worker's startup defaults.
    SettingsDiff,
    /// Read the core's registers.
    Registers {
        /// CPU core.
        core: u32,
    },
    /// Write one core register.
    WriteRegister {
        /// CPU core.
        core: u32,
        /// Register number.
        register: u32,
        /// New value.
        value: u32,
    },
    /// Read guest memory.
    ReadMemory {
        /// Guest address.
        address: u32,
        /// Bytes to read.
        length: u32,
    },
    /// Write guest memory.
    WriteMemory {
        /// Guest address.
        address: u32,
        /// Bytes to write.
        bytes: Vec<u8>,
    },
    /// Step instructions.
    Step {
        /// CPU core.
        core: u32,
        /// Instructions to step.
        count: u32,
    },
    /// Run to an address.
    RunTo {
        /// CPU core.
        core: u32,
        /// Guest address to stop at.
        address: u32,
    },
    /// Step over the next call.
    StepOver {
        /// CPU core.
        core: u32,
    },
    /// Run out of the current function.
    StepOut {
        /// CPU core.
        core: u32,
    },
    /// List the process's kernel handles.
    Handles,
    /// Disassemble guest code.
    Disassemble {
        /// Guest address.
        address: u32,
        /// Range length, in the worker's unit for the mode.
        length: u32,
        /// Decode as Thumb.
        thumb: bool,
    },
    /// Configure GPU capture.
    GpuConfigure {
        /// Whether capture runs.
        enabled: bool,
        /// PICA event IDs that stop the capture.
        stop_events: Vec<u32>,
        /// Emulation-thread cost of capture (worker default `full`). `counters` keeps the
        /// batched PICA command path and accepts no stop events.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capture: Option<GpuCapture>,
        /// Inclusive `[first, last]` draw ids snapshotted in `draws` mode.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        draw_range: Option<[u64; 2]>,
        /// Snapshot budget in `draws` mode (1..=4096, worker default 8); later draws are
        /// counted as `snapshots_skipped_budget`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_draws: Option<u32>,
        /// Copy texture/index/vertex bytes into `draws` snapshots (always on in `full`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resources: Option<bool>,
    },
    /// List captured GPU draws.
    GpuDraws,
    /// Start a CiTrace recording.
    CitraceStart,
    /// Stop the CiTrace recording.
    CitraceStop,
    /// Report CiTrace state.
    CitraceStatus,
    /// Replay the last CiTrace capture.
    CitraceReplay,
    /// Inspect one captured draw.
    GpuDraw {
        /// Draw ID.
        draw: u64,
    },
    /// Trace one vertex of a draw's shader.
    ShaderTrace {
        /// Draw ID.
        draw: u64,
        /// Vertex index.
        vertex: u32,
    },
    /// Inspect a GPU surface.
    Surface {
        /// Guest address of the surface.
        address: u32,
        /// Surface width.
        width: u32,
        /// Surface height.
        height: u32,
        /// Pixel format.
        format: u32,
    },
    /// Bind an approved ELF to this session.
    LoadSymbols {
        /// Approved ELF handle.
        asset: String,
    },
    /// Symbolize addresses from the bound ELF.
    Symbolize {
        /// Addresses to resolve.
        addresses: Vec<u32>,
    },
    /// Resolve a symbol name or address query.
    ResolveSymbol {
        /// Name or address text.
        query: String,
    },
    /// Execute breakpoints at every statement start of `file:line` in the bound ELF.
    /// The host keeps the source location and re-resolves it for each new binding.
    SourceBreakpointSet {
        /// Source file path relative to an approved root.
        file: String,
        /// One-based source line.
        line: u32,
    },
    /// Remove a host-kept source breakpoint.
    SourceBreakpointRemove {
        /// Breakpoint ID from `source_breakpoint_set`.
        id: u64,
    },
    /// List host-kept source breakpoints.
    SourceBreakpoints,
    /// Step to the next statement start of a different line, within an instruction budget.
    SourceStep {
        /// CPU core.
        core: u32,
        /// Step direction.
        mode: SourceStepMode,
        /// Instruction budget.
        max_instructions: u32,
    },
    /// Lines of a bound ELF's source file, read only below a configured source root.
    SourceExcerpt {
        /// Source file path.
        file: String,
        /// One-based source line.
        line: u32,
        /// Lines of context on each side.
        context: u32,
    },
    /// Parameters and locals of a stopped frame from the bound ELF's DWARF, or one
    /// variable by name (a local in scope, else a global). Read-only (lotus#78).
    InspectVariable {
        /// CPU core.
        core: u32,
        /// Frame index; 0 is innermost.
        #[serde(default)]
        frame: u32,
        /// Variable name; all parameters and locals when omitted.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// Maximum expansion depth.
        #[serde(default = "inspect_depth")]
        depth: u32,
    },
    /// A restricted typed expression over variables: names, `.`, `->`, `[n]`, unary `*`
    /// and `&`, and parentheses. Nothing is executed in the host or the guest.
    InspectExpression {
        /// CPU core.
        core: u32,
        /// Frame index; 0 is innermost.
        #[serde(default)]
        frame: u32,
        /// Restricted typed expression.
        expression: String,
        /// Maximum expansion depth.
        #[serde(default = "inspect_depth")]
        depth: u32,
    },
    /// Run a configured build profile (lotus#79). Clients name a profile only; the
    /// program, arguments and paths come from host configuration.
    Build {
        /// Configured build profile name.
        profile: String,
    },
    /// Profiles and build jobs, or one job with its log from line `log_from`.
    BuildStatus {
        /// Build job ID; the latest job when omitted.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        job: Option<u64>,
        /// First log line to return.
        #[serde(default)]
        log_from: u64,
    },
    /// Cancel a build job.
    BuildCancel {
        /// Build job ID.
        job: u64,
    },
    /// Load a successful build's 3DSX into this session and bind its ELF.
    RelaunchBuild {
        /// Build job whose 3DSX is loaded.
        job: u64,
    },
    /// Output and ELF identity of two builds, with function and section differences.
    CompareBuilds {
        /// First build job ID.
        a: u64,
        /// Second build job ID.
        b: u64,
    },
    /// Report process/thread wait edges and mutex cycles.
    Deadlocks,
    /// Report the last crash of a core.
    CrashReport {
        /// CPU core.
        core: u32,
    },
    /// Start a memory scan.
    Scan {
        /// First guest address.
        address: u32,
        /// Bytes to scan.
        length: u32,
        /// Value width in bytes.
        width: u32,
        /// Value to find.
        value: u64,
    },
    /// Narrow the previous scan.
    ScanNarrow {
        /// Narrowing comparison.
        mode: ScanMode,
        /// Exact value, for exact mode.
        value: Option<u64>,
        /// Upper bound, for range mode.
        upper: Option<u64>,
    },
    /// Page through the last scan's results.
    ScanResults {
        /// First result to return.
        offset: u32,
        /// Most results to return.
        limit: u32,
    },
    /// Resolve a pointer chain.
    PointerChain {
        /// Base guest address.
        base: u32,
        /// Signed offsets applied in order.
        offsets: Vec<i32>,
    },
    /// Change one breakpoint's condition, log or hit count.
    BreakpointConfigure {
        /// Breakpoint ID.
        id: u64,
        /// Process to match; any process when omitted.
        process: Option<u32>,
        /// Hits to skip before stopping.
        hit_after: u64,
        /// Extra stop condition.
        condition: Option<Condition>,
        /// Log message instead of stopping.
        log: Option<String>,
    },
    /// List guest threads.
    Threads,
    /// Read one thread's registers.
    ThreadRegisters {
        /// Thread ID.
        thread: u32,
    },
    /// Write one thread register.
    WriteThreadRegister {
        /// Thread ID.
        thread: u32,
        /// Register number.
        register: u32,
        /// New value.
        value: u32,
    },
    /// Enable or disable HIO forwarding.
    HioForward {
        /// Whether HIO requests are forwarded.
        enabled: bool,
    },
    /// Answer the pending HIO request.
    HioReply {
        /// Value to return to the guest.
        value: i64,
        /// Error number to return.
        errno: u32,
        /// Whether the call reports interruption.
        interrupted: bool,
    },
    /// List guest processes.
    Processes,
    /// List the guest memory map.
    MemoryMap,
    /// Suspend or resume threads.
    Suspend {
        /// Thread ID; every thread when omitted.
        thread: Option<u32>,
        /// Whether to suspend.
        suspended: bool,
    },
    /// Backtrace a core.
    Backtrace {
        /// CPU core.
        core: u32,
        /// Maximum frames.
        limit: u32,
    },
    /// Set a breakpoint.
    BreakpointSet {
        /// Guest address.
        address: u32,
        /// What to break on.
        kind: BreakpointKind,
        /// Bytes covered.
        length: u32,
    },
    /// Remove a breakpoint.
    BreakpointRemove {
        /// Breakpoint ID.
        id: u64,
    },
    /// List breakpoints.
    Breakpoints,
    /// Save a guest state under `name`.
    SaveState {
        /// State name.
        name: String,
    },
    /// Load a saved guest state.
    LoadState {
        /// State name.
        name: String,
    },
    /// List saved states.
    States,
    /// Page through the worker log.
    Logs {
        /// First sequence number to return.
        after: u64,
        /// Most lines to return.
        limit: u32,
    },
    /// Page through worker events.
    Events {
        /// First sequence number to return.
        after: u64,
        /// Most events to return.
        limit: u32,
    },
    /// Report performance counters.
    Perf,
    /// Give or take audio focus.
    AudioFocus {
        /// Whether this session owns audio.
        enabled: bool,
    },
    /// Start or stop WAV capture.
    AudioCapture {
        /// Whether capture runs.
        enabled: bool,
    },
    /// Deliver a peripheral input state.
    InputState {
        /// Input owner.
        owner: String,
        /// Complete peripheral state.
        state: PeripheralInput,
    },
    /// Mount an approved asset directory as a kind.
    AssetMount {
        /// Approved handle.
        asset: String,
        /// What the asset is.
        kind: AssetKind,
    },
    /// Remove the NFC tag.
    NfcRemove,
    /// Inspect DSP state.
    DspInspect,
    /// Load the configured DSP firmware.
    DspLoadFirmware,
    /// Fork the session into `count` children.
    Fork {
        /// Number of children.
        count: u8,
        /// Settings overridden in the children.
        #[serde(default)]
        overrides: std::collections::BTreeMap<String, SettingValue>,
    },
    /// Configure rewind checkpoints.
    RewindConfigure {
        /// Whether rewind keeps checkpoints.
        enabled: bool,
        /// Checkpoints kept.
        capacity: u32,
        /// Memory budget in MiB.
        budget_mib: u32,
        /// Frames between continuous-run checkpoints (1..=60, default 1). Larger values cut
        /// savestate cost; reverse replay then re-executes longer windows. Input changes
        /// always force a checkpoint.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interval_frames: Option<u32>,
        /// zstd level of stored checkpoints (-7..=19, worker default 3). Every level restores
        /// the same state; lower levels trade memory for checkpoint time.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        compression_level: Option<i8>,
        /// Checkpoints waiting for or undergoing background compression (0..=4, worker default
        /// 1). Each holds its serialized state until compressed. A full queue makes the next
        /// checkpoint wait. 0 compresses on the emulation thread.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(range(max = 4))]
        compression_queue: Option<u8>,
    },
    /// Report rewind state.
    RewindStatus,
    /// Step one instruction backwards.
    ReverseStep {
        /// CPU core.
        core: u32,
    },
    /// Run backwards to the previous checkpoint.
    ReverseContinue,
    /// Run until a predicate, a frame count or a timeout.
    RunUntil {
        /// Stop condition.
        predicate: Predicate,
        /// Frame budget.
        frames: u16,
        /// Host millisecond deadline.
        timeout_ms: u32,
    },
    /// Capture both screens at a scale.
    CaptureScaled {
        /// Scale factor, 1-4.
        scale: u32,
    },
    /// Record a movie.
    MovieRecord {
        /// Movie name.
        name: String,
    },
    /// Play a movie.
    MoviePlay {
        /// Movie name.
        name: String,
        /// Do not write guest changes back.
        read_only: bool,
    },
    /// Stop the movie.
    MovieStop,
    /// Report movie state.
    MovieStatus,
    /// Run a profile matrix.
    Matrix {
        /// Profiles to run.
        profiles: Vec<MatrixProfile>,
        /// Frames per run.
        frames: u16,
        /// Frames to checkpoint at.
        checkpoints: Vec<u16>,
        /// Repeats per profile.
        repeats: u8,
    },
    /// Browse guest storage.
    StorageBrowse {
        /// NAND or SDMC.
        area: StorageArea,
        /// Directory path inside the area.
        path: String,
        /// First entry to return.
        offset: u32,
        /// Most entries to return.
        limit: u32,
    },
    /// Install an approved CIA.
    InstallCia {
        /// Approved CIA handle.
        asset: String,
    },
    /// Compress or decompress an approved content file.
    ContentTransform {
        /// Approved handle.
        asset: String,
        /// Compress when true, decompress otherwise.
        compress: bool,
    },
    /// Boot the home menu.
    BootHomeMenu {
        /// Region code.
        region: u32,
    },
    /// List installed titles.
    Titles {
        /// Media type.
        media: u32,
        /// First entry to return.
        offset: u32,
        /// Most entries to return.
        limit: u32,
    },
    /// Regenerate system files.
    SystemRegenerate {
        /// Regenerate the console ID.
        console_id: bool,
        /// Regenerate the MAC address.
        mac: bool,
    },
    /// List cheats.
    Cheats,
    /// Add a cheat.
    CheatAdd {
        /// Cheat name.
        name: String,
        /// Cheat code.
        code: String,
        /// Free-text notes.
        comments: String,
        /// Whether it is enabled.
        enabled: bool,
    },
    /// Enable or disable a cheat.
    CheatEnable {
        /// Cheat index.
        index: u32,
        /// Whether it is enabled.
        enabled: bool,
    },
    /// Remove a cheat.
    CheatRemove {
        /// Cheat index.
        index: u32,
    },
    /// Resume running.
    Continue,
    /// Pause the worker.
    Pause,
    /// Advance a frame count.
    Advance {
        /// Frames to advance.
        frames: u16,
    },
    /// Take the debugger mutation lease.
    LeaseAcquire {
        /// Lease owner name.
        owner: String,
    },
    /// Release the mutation lease.
    LeaseRelease {
        /// Lease owner name.
        owner: String,
    },
    /// Turn instruction tracing on or off.
    Trace {
        /// Whether tracing runs.
        enabled: bool,
    },
    /// Which event categories the worker pushes as notifications and keeps for `events`/`logs`
    /// (CITnLO, lotus#26). An omitted field keeps the worker's current set; stops are always
    /// kept. Unsubscribed categories are not built at all.
    /// Configure pushed event categories.
    EventsConfigure {
        /// Categories pushed as notifications.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        notify: Option<Vec<EventCategory>>,
        /// Categories kept for `events`/`logs`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        history: Option<Vec<EventCategory>>,
    },
    /// Hashes of physical memory, per-core context and ticks, and (when no async HLE work is
    /// pending) each `System::serialize` section, for finding where two sessions diverge
    /// (CITnLO, lotus#29). Paused only. `dump` also writes the serialized bytes and section
    /// offsets to `<root>/state-dumps/<dump>.bin` and `.json`.
    /// Hash the guest state for divergence hunting.
    StateHash {
        /// Chunk size in KiB.
        #[serde(default = "state_hash_chunk_kib")]
        chunk_kib: u32,
        /// Whether to hash serialized sections.
        #[serde(default = "default_true")]
        sections: bool,
        /// Write the serialized bytes under this name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dump: Option<String>,
    },
}

impl DebugCommand {
    /// The worker feature ([`crate::capabilities::feature`]) this command needs beyond the base
    /// debug API, if any. `gpu_configure` without `capture` is the base full capture.
    #[must_use]
    pub fn required_feature(&self) -> Option<&'static str> {
        use crate::capabilities::feature;
        match self {
            Self::GpuConfigure {
                capture: Some(_), ..
            } => Some(feature::GPU_CAPTURE_LEVELS),
            Self::RewindConfigure {
                compression_queue: Some(_),
                ..
            } => Some(feature::REWIND_COMPRESSION_QUEUE),
            Self::EventsConfigure { .. } => Some(feature::EVENT_SUBSCRIPTIONS),
            Self::StateHash { .. } => Some(feature::STATE_HASH),
            Self::SettingsSet { name, .. } if name == "deterministic_async_operations" => {
                Some(feature::DETERMINISTIC_ASYNC)
            }
            _ => None,
        }
    }
}

impl DebugCommand {
    /// Check the command's limits; the error names the refused bound.
    #[rustfmt::skip]
    pub fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::BootHomeMenu { .. } | Self::Titles { .. } | Self::StorageBrowse { .. }
            | Self::CheatAdd { .. } | Self::Matrix { .. } => debug_validation::validate_content(self),
            Self::CaptureScaled { .. } | Self::RunUntil { .. } | Self::RewindConfigure { .. }
            | Self::ReverseStep { .. } => debug_validation::validate_capture(self),
            Self::Fork { .. } | Self::InputState { .. } | Self::ScanNarrow { .. }
            | Self::SettingsList { .. } | Self::SettingsSet { .. } => debug_validation::validate_host(self),
            Self::GpuConfigure { .. } | Self::Surface { .. } => debug_validation::validate_gpu(self),
            Self::Symbolize { .. } | Self::SourceBreakpointSet { .. }
            | Self::SourceExcerpt { .. } | Self::SourceStep { .. } => debug_validation::validate_source(self),
            Self::InspectVariable { .. } | Self::InspectExpression { .. } | Self::Build { .. }
            | Self::ResolveSymbol { .. } => debug_validation::validate_inspection(self),
            Self::RunTo { .. } | Self::StepOver { .. } | Self::StepOut { .. }
            | Self::CrashReport { .. } | Self::Scan { .. } | Self::ScanResults { .. }
            | Self::PointerChain { .. } | Self::BreakpointConfigure { .. } => debug_validation::validate_memory(self),
            Self::Advance { .. } | Self::Disassemble { .. } | Self::ReadMemory { .. }
            | Self::WriteMemory { .. } | Self::Step { .. } | Self::Registers { .. }
            | Self::WriteRegister { .. } | Self::Backtrace { .. }
            | Self::WriteThreadRegister { .. } => debug_validation::validate_execution(self),
            Self::BreakpointSet { .. } => debug_validation::validate_breakpoints(self),
            Self::SaveState { .. } | Self::LoadState { .. } | Self::MovieRecord { .. }
            | Self::MoviePlay { .. } | Self::Events { .. } | Self::Logs { .. } => debug_validation::validate_state(self),
            Self::EventsConfigure { .. } | Self::StateHash { .. } => debug_validation::validate_streams(self),
            Self::Status | Self::Load { .. } | Self::Reset | Self::Stop
            | Self::SettingsGet { .. } | Self::SettingsDiff | Self::Handles | Self::GpuDraws
            | Self::CitraceStart | Self::CitraceStop | Self::CitraceStatus | Self::CitraceReplay
            | Self::GpuDraw { .. } | Self::ShaderTrace { .. } | Self::LoadSymbols { .. }
            | Self::SourceBreakpointRemove { .. } | Self::SourceBreakpoints
            | Self::BuildStatus { .. } | Self::BuildCancel { .. } | Self::RelaunchBuild { .. }
            | Self::CompareBuilds { .. } | Self::Deadlocks | Self::Threads
            | Self::ThreadRegisters { .. } | Self::HioForward { .. } | Self::HioReply { .. }
            | Self::Processes | Self::MemoryMap | Self::Suspend { .. }
            | Self::BreakpointRemove { .. } | Self::Breakpoints | Self::States | Self::Perf
            | Self::AudioFocus { .. } | Self::AudioCapture { .. } | Self::AssetMount { .. }
            | Self::NfcRemove | Self::DspInspect | Self::DspLoadFirmware | Self::RewindStatus
            | Self::ReverseContinue | Self::MovieStop | Self::MovieStatus
            | Self::InstallCia { .. } | Self::ContentTransform { .. }
            | Self::SystemRegenerate { .. } | Self::Cheats | Self::CheatEnable { .. }
            | Self::CheatRemove { .. } | Self::Continue | Self::Pause
            | Self::LeaseAcquire { .. } | Self::LeaseRelease { .. } | Self::Trace { .. } => Ok(()),
        }
    }

    /// Whether the command changes guest or worker state.
    pub fn mutates(&self) -> bool {
        matches!(
            self,
            Self::CitraceStart
                | Self::CitraceStop
                | Self::CitraceReplay
                | Self::GpuConfigure { .. }
                | Self::ShaderTrace { .. }
                | Self::Surface { .. }
                | Self::LoadSymbols { .. }
                | Self::SourceBreakpointSet { .. }
                | Self::SourceBreakpointRemove { .. }
                | Self::Build { .. }
                | Self::BuildCancel { .. }
                | Self::RelaunchBuild { .. }
                | Self::SourceStep { .. }
                | Self::RunTo { .. }
                | Self::StepOver { .. }
                | Self::StepOut { .. }
                | Self::BreakpointConfigure { .. }
                | Self::Scan { .. }
                | Self::ScanNarrow { .. }
                | Self::WriteThreadRegister { .. }
                | Self::HioForward { .. }
                | Self::HioReply { .. }
                | Self::SettingsSet { .. }
                | Self::WriteRegister { .. }
                | Self::DspLoadFirmware
                | Self::InstallCia { .. }
                | Self::ContentTransform { .. }
                | Self::BootHomeMenu { .. }
                | Self::SystemRegenerate { .. }
                | Self::CheatAdd { .. }
                | Self::CheatEnable { .. }
                | Self::CheatRemove { .. }
                | Self::Load { .. }
                | Self::Reset
                | Self::Stop
                | Self::Matrix { .. }
                | Self::MovieRecord { .. }
                | Self::MoviePlay { .. }
                | Self::MovieStop
                | Self::RunUntil { .. }
                | Self::RewindConfigure { .. }
                | Self::ReverseStep { .. }
                | Self::ReverseContinue
                | Self::Fork { .. }
                | Self::AssetMount { .. }
                | Self::NfcRemove
                | Self::InputState { .. }
                | Self::WriteMemory { .. }
                | Self::Step { .. }
                | Self::Suspend { .. }
                | Self::BreakpointSet { .. }
                | Self::BreakpointRemove { .. }
                | Self::LoadState { .. }
                | Self::SaveState { .. }
                | Self::Trace { .. }
                | Self::EventsConfigure { .. }
                | Self::StateHash { dump: Some(_), .. }
                | Self::Continue
                | Self::Pause
                | Self::Advance { .. }
                | Self::LeaseAcquire { .. }
                | Self::LeaseRelease { .. }
        )
    }
}

pub(super) fn range(address: u32, length: u32, maximum: u32) -> Result<(), &'static str> {
    if length == 0 || length > maximum || u64::from(address) + u64::from(length) > 1u64 << 32 {
        Err("invalid or oversized guest range")
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_commands_are_rejected_before_transport() {
        assert!(DebugCommand::ReadMemory {
            address: u32::MAX,
            length: 2
        }
        .validate()
        .is_err());
        assert!(DebugCommand::LoadState {
            name: "../escape".into()
        }
        .validate()
        .is_err());
        assert!(serde_json::from_str::<DebugCommand>(
            r#"{"operation":"step","core":0,"count":1,"ignored":true}"#
        )
        .is_err());
        assert!(DebugCommand::ReadMemory {
            address: u32::MAX,
            length: 1
        }
        .validate()
        .is_ok());
        let rewind = |level| DebugCommand::RewindConfigure {
            enabled: true,
            capacity: 32,
            budget_mib: 128,
            interval_frames: None,
            compression_level: level,
            compression_queue: None,
        };
        assert!(rewind(Some(20)).validate().is_err());
        assert!(rewind(Some(-8)).validate().is_err());
        assert!(rewind(Some(-7)).validate().is_ok());
        assert!(rewind(None).validate().is_ok());
        let queue = |queue| DebugCommand::RewindConfigure {
            enabled: true,
            capacity: 32,
            budget_mib: 128,
            interval_frames: None,
            compression_level: None,
            compression_queue: queue,
        };
        assert!(queue(Some(0)).validate().is_ok());
        assert!(queue(Some(4)).validate().is_ok());
        assert!(queue(Some(5)).validate().is_err());
        let gpu = |capture, stop_events, draw_range, max_draws| DebugCommand::GpuConfigure {
            enabled: true,
            stop_events,
            capture,
            draw_range,
            max_draws,
            resources: None,
        };
        assert!(gpu(Some(GpuCapture::Counters), vec![2], None, None)
            .validate()
            .is_err());
        assert!(gpu(Some(GpuCapture::Events), vec![2], None, None)
            .validate()
            .is_ok());
        assert!(gpu(Some(GpuCapture::Draws), vec![], Some([5, 4]), None)
            .validate()
            .is_err());
        assert!(gpu(Some(GpuCapture::Draws), vec![], Some([4, 4]), Some(0))
            .validate()
            .is_err());
        assert!(gpu(None, vec![], None, Some(4096)).validate().is_ok());
        // Clients that omit the new fields keep sending the v0.0.3 request.
        assert_eq!(
            serde_json::to_value(gpu(None, vec![], None, None)).expect("json"),
            serde_json::json!({"operation": "gpu_configure", "enabled": true, "stop_events": []})
        );
    }

    #[test]
    fn events_configure_keeps_stops_and_omits_unset_fields() {
        let configure = |notify, history| DebugCommand::EventsConfigure { notify, history };
        assert!(configure(Some(vec![EventCategory::Log]), None)
            .validate()
            .is_err());
        assert!(configure(
            Some(vec![EventCategory::Stopped, EventCategory::Log]),
            Some(vec![])
        )
        .validate()
        .is_ok());
        assert_eq!(
            serde_json::to_value(configure(None, Some(vec![EventCategory::NativeLog])))
                .expect("json"),
            serde_json::json!({"operation": "events_configure", "history": ["native_log"]})
        );
        assert!(serde_json::from_value::<DebugCommand>(
            serde_json::json!({"operation": "events_configure", "notify": ["gpu"]})
        )
        .is_err());
    }

    #[test]
    fn state_hash_defaults_bounds_and_dump_mutation() {
        let parse = |value| serde_json::from_value::<DebugCommand>(value).expect("parse");
        let plain = parse(serde_json::json!({"operation": "state_hash"}));
        assert!(matches!(
            plain,
            DebugCommand::StateHash {
                chunk_kib: 1024,
                sections: true,
                dump: None
            }
        ));
        assert!(plain.validate().is_ok() && !plain.mutates());
        for chunk_kib in [0, 2, 1000, 131072] {
            let command =
                parse(serde_json::json!({"operation": "state_hash", "chunk_kib": chunk_kib}));
            assert!(command.validate().is_err(), "{chunk_kib}");
        }
        let dump = parse(serde_json::json!({"operation": "state_hash", "dump": "run-0"}));
        assert!(dump.validate().is_ok() && dump.mutates());
        for name in ["", "../x", "a b"] {
            let command = parse(serde_json::json!({"operation": "state_hash", "dump": name}));
            assert!(command.validate().is_err(), "{name:?}");
        }
    }
}
