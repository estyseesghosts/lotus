//! Per-family validation of `DebugCommand`: one function per command family.
//!
//! `DebugCommand::validate` routes every variant here; each family keeps the
//! original guard arms and returns `Ok(())` for the variants it does not check.

use crate::debug::{
    range, BreakpointKind, Condition, DebugCommand, EventCategory, GpuCapture, Predicate, ScanMode,
};

/// Content, titles and the capture matrix.
pub(super) fn validate_content(command: &DebugCommand) -> Result<(), &'static str> {
    match command {
        DebugCommand::BootHomeMenu { region } if *region > 6 => Err("HOME region 0..6"),
        DebugCommand::Titles { media, limit, .. } if *media > 2 || !(1..=128).contains(limit) => {
            Err("titles media 0..2, limit 1..128")
        }
        DebugCommand::StorageBrowse { path, limit, .. }
            if path.len() > 1024 || !(1..=128).contains(limit) =>
        {
            Err("storage path/page budget")
        }
        DebugCommand::CheatAdd {
            name,
            code,
            comments,
            ..
        } if name.is_empty()
            || name.len() > 128
            || code.is_empty()
            || code.len() > 8192
            || comments.len() > 1024 =>
        {
            Err("cheat name/code/comment budget")
        }
        DebugCommand::Matrix {
            profiles,
            frames,
            checkpoints,
            repeats,
        } => {
            if !(2..=8).contains(&profiles.len())
                || !(1..=3).contains(repeats)
                || !(1..=600).contains(frames)
                || checkpoints.is_empty()
                || checkpoints.len() > 32
                || checkpoints.iter().any(|f| *f == 0 || f > frames)
                || checkpoints.windows(2).any(|p| p[0] >= p[1])
            {
                return Err("matrix requires 2..8 profiles, 1..3 repeats, ordered checkpoints within 1..600 frames");
            }
            for profile in profiles {
                if profile.name.is_empty() || profile.name.len() > 64 || profile.settings.len() > 64
                {
                    return Err("matrix profile exceeds limits");
                }
                for (name, value) in &profile.settings {
                    DebugCommand::SettingsSet {
                        name: name.clone(),
                        value: value.clone(),
                    }
                    .validate()?;
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Capture, rewind and reverse execution.
pub(super) fn validate_capture(command: &DebugCommand) -> Result<(), &'static str> {
    match command {
        DebugCommand::CaptureScaled { scale } if !(1..=4).contains(scale) => {
            Err("capture scale 1..4")
        }
        DebugCommand::RunUntil {
            predicate,
            frames,
            timeout_ms,
        } => {
            if !(1..=600).contains(frames) || !(1..=20_000).contains(timeout_ms) {
                return Err("predicate run budget: 1..600 frames, 1..20000 host milliseconds");
            }
            match predicate {
                Predicate::Pc { core, .. } | Predicate::Memory { core, .. } if *core > 3 => {
                    Err("invalid predicate core")
                }
                Predicate::Memory { address, width, .. } if matches!(width, 1 | 2 | 4 | 8) => {
                    range(*address, *width, 8)
                }
                Predicate::Memory { .. } => Err("predicate memory width 1/2/4/8"),
                Predicate::Svc { id, .. } if *id > 255 => Err("invalid SVC predicate"),
                Predicate::Log { regex } if regex.is_empty() || regex.len() > 256 => {
                    Err("log regex length 1..256")
                }
                _ => Ok(()),
            }
        }
        DebugCommand::RewindConfigure {
            capacity,
            budget_mib,
            ..
        } if !(1..=128).contains(capacity) || !(16..=256).contains(budget_mib) => {
            Err("rewind capacity 1..128, memory budget 16..256 MiB")
        }
        DebugCommand::RewindConfigure {
            interval_frames: Some(interval),
            ..
        } if !(1..=60).contains(interval) => Err("rewind interval 1..60 frames"),
        DebugCommand::RewindConfigure {
            compression_level: Some(level),
            ..
        } if !(-7..=19).contains(level) => Err("rewind compression_level -7..19"),
        DebugCommand::RewindConfigure {
            compression_queue: Some(queue),
            ..
        } if *queue > 4 => Err("rewind compression_queue 0..4"),
        DebugCommand::ReverseStep { core } if *core > 3 => Err("invalid core"),
        _ => Ok(()),
    }
}

/// Fork, peripherals, scans and settings.
pub(super) fn validate_host(command: &DebugCommand) -> Result<(), &'static str> {
    match command {
        DebugCommand::Fork { count, overrides }
            if !(1..=3).contains(count) || overrides.len() > 32 =>
        {
            Err("fork requires 1..3 siblings and at most 32 overrides")
        }
        DebugCommand::InputState { owner, state } => {
            if owner != "live" && owner != "scenario" {
                return Err("input owner live or scenario");
            }
            if state.buttons >= (1 << 18)
                || state.x >= 320
                || state.y >= 240
                || state
                    .circle_pad
                    .iter()
                    .chain(state.c_stick.iter())
                    .any(|v| !v.is_finite() || v.abs() > 1.)
                || state
                    .acceleration
                    .iter()
                    .any(|v| !v.is_finite() || v.abs() > 16.)
                || state
                    .gyroscope
                    .iter()
                    .any(|v| !v.is_finite() || v.abs() > 4000.)
                || !state.slider_3d.is_finite()
                || !(0. ..=1.).contains(&state.slider_3d)
                || !state.volume.is_finite()
                || !(0. ..=1.).contains(&state.volume)
            {
                return Err("invalid peripheral input range");
            }
            Ok(())
        }
        DebugCommand::ScanNarrow { mode, value, upper } => match mode {
            ScanMode::Exact if value.is_none() => Err("exact scan requires value"),
            ScanMode::Range if value.is_none() || upper.is_none() || value > upper => {
                Err("scan requires ordered range")
            }
            _ => Ok(()),
        },
        DebugCommand::SettingsList { offset, limit }
            if *offset > 512 || !(1..=32).contains(limit) =>
        {
            Err("invalid settings page")
        }
        DebugCommand::SettingsSet { name, value }
            if name.len() > 128
                || serde_json::to_vec(value)
                    .map_err(|_| "invalid setting value")?
                    .len()
                    > 8192 =>
        {
            Err("setting name or value exceeds budget")
        }
        _ => Ok(()),
    }
}

/// GPU capture and texture surfaces.
pub(super) fn validate_gpu(command: &DebugCommand) -> Result<(), &'static str> {
    match command {
        DebugCommand::GpuConfigure { stop_events, .. }
            if stop_events.len() > 8 || stop_events.iter().any(|e| *e > 7) =>
        {
            Err("PICA events 0..7")
        }
        DebugCommand::GpuConfigure {
            capture: Some(GpuCapture::Counters),
            stop_events,
            ..
        } if !stop_events.is_empty() => Err("stop_events need capture events or more"),
        DebugCommand::GpuConfigure {
            draw_range: Some([first, last]),
            ..
        } if first > last => Err("draw_range: [first, last]"),
        DebugCommand::GpuConfigure {
            max_draws: Some(budget),
            ..
        } if !(1..=4096).contains(budget) => Err("max_draws 1..4096"),
        DebugCommand::Surface {
            width,
            height,
            format,
            ..
        } if *width == 0
            || *height == 0
            || *width > 1024
            || *height > 1024
            || width % 8 != 0
            || height % 8 != 0
            || *format > 13 =>
        {
            Err("invalid texture surface")
        }
        _ => Ok(()),
    }
}

/// Symbols and source-level debugging.
pub(super) fn validate_source(command: &DebugCommand) -> Result<(), &'static str> {
    match command {
        DebugCommand::Symbolize { addresses } if addresses.len() > 128 => Err("symbolize cap 128"),
        DebugCommand::SourceBreakpointSet { file, line }
        | DebugCommand::SourceExcerpt { file, line, .. }
            if file.is_empty() || file.len() > 1024 || *line == 0 =>
        {
            Err("source file 1..1024 bytes and line from 1")
        }
        DebugCommand::SourceExcerpt { context, .. } if *context > 32 => {
            Err("excerpt context 0..32")
        }
        DebugCommand::SourceStep {
            core,
            max_instructions,
            ..
        } if *core > 3 || !(1..=100_000).contains(max_instructions) => {
            Err("source step core 0..3, max_instructions 1..100000")
        }
        _ => Ok(()),
    }
}

/// Variable inspection and build lookup.
pub(super) fn validate_inspection(command: &DebugCommand) -> Result<(), &'static str> {
    match command {
        DebugCommand::InspectVariable {
            core, frame, depth, ..
        }
        | DebugCommand::InspectExpression {
            core, frame, depth, ..
        } if *core > 3 || *frame > 63 || *depth > 8 => {
            Err("variable inspection core 0..3, frame 0..63, depth 0..8")
        }
        DebugCommand::InspectVariable {
            name: Some(name), ..
        } if name.is_empty() || name.len() > 256 => Err("variable name 1..256 bytes"),
        DebugCommand::InspectExpression { expression, .. }
            if expression.trim().is_empty() || expression.len() > 256 =>
        {
            Err("expression 1..256 bytes")
        }
        DebugCommand::Build { profile } if profile.is_empty() || profile.len() > 64 => {
            Err("build profile name 1..64 bytes")
        }
        DebugCommand::ResolveSymbol { query } if query.len() > 1024 => {
            Err("symbol query exceeds budget")
        }
        _ => Ok(()),
    }
}

/// Execution helpers that name memory.
pub(super) fn validate_memory(command: &DebugCommand) -> Result<(), &'static str> {
    match command {
        DebugCommand::RunTo { core, .. }
        | DebugCommand::StepOver { core }
        | DebugCommand::StepOut { core }
        | DebugCommand::CrashReport { core }
            if *core > 3 =>
        {
            Err("invalid core")
        }
        DebugCommand::Scan {
            address,
            length,
            width,
            ..
        } => {
            range(*address, *length, 1 << 20)?;
            if !matches!(width, 1 | 2 | 4 | 8) || length % width != 0 {
                return Err("invalid scan width");
            }
            Ok(())
        }
        DebugCommand::ScanResults { limit, .. } if !(1..=256).contains(limit) => {
            Err("invalid scan page")
        }
        DebugCommand::PointerChain { offsets, .. } if offsets.len() > 32 => {
            Err("pointer chain exceeds 32 hops")
        }
        DebugCommand::BreakpointConfigure { condition, log, .. } => {
            if log.as_ref().is_some_and(|s| s.len() > 512) {
                return Err("logpoint text exceeds budget");
            }
            match condition {
                Some(Condition::RegisterEquals { register, .. }) if *register > 16 => {
                    Err("condition register 0..16")
                }
                Some(Condition::MemoryEquals { address, width, .. })
                    if matches!(width, 1 | 2 | 4 | 8) =>
                {
                    range(*address, *width, 8)
                }
                Some(Condition::MemoryEquals { .. }) => Err("invalid condition width"),
                _ => Ok(()),
            }
        }
        _ => Ok(()),
    }
}

/// Stepping, registers and backtraces.
pub(super) fn validate_execution(command: &DebugCommand) -> Result<(), &'static str> {
    match command {
        DebugCommand::Advance { frames } if !(1..=600).contains(frames) => {
            Err("advance 1..600 frames")
        }
        DebugCommand::Disassemble {
            address, length, ..
        }
        | DebugCommand::ReadMemory { address, length } => range(*address, *length, 4096),
        DebugCommand::WriteMemory { address, bytes } => range(
            *address,
            bytes.len().try_into().map_err(|_| "write too large")?,
            4096,
        ),
        DebugCommand::Step { core, count } if *core > 3 || !(1..=100_000).contains(count) => {
            Err("step requires core 0..3 and count 1..100000")
        }
        DebugCommand::Registers { core }
        | DebugCommand::WriteRegister { core, .. }
        | DebugCommand::Backtrace { core, .. }
            if *core > 3 =>
        {
            Err("invalid core")
        }
        DebugCommand::WriteRegister { register, .. }
        | DebugCommand::WriteThreadRegister { register, .. }
            if *register > 82 =>
        {
            Err("invalid register")
        }
        DebugCommand::Backtrace { limit, .. } if !(1..=128).contains(limit) => {
            Err("backtrace limit 1..128")
        }
        _ => Ok(()),
    }
}

/// Breakpoint configuration.
pub(super) fn validate_breakpoints(command: &DebugCommand) -> Result<(), &'static str> {
    match command {
        DebugCommand::BreakpointSet {
            address,
            length,
            kind,
        } => {
            range(*address, *length, 65536)?;
            if *kind == BreakpointKind::Execute && !matches!(length, 2 | 4) {
                return Err("execution breakpoint length must be 2 or 4");
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Savestates and event/log streams.
pub(super) fn validate_state(command: &DebugCommand) -> Result<(), &'static str> {
    match command {
        DebugCommand::SaveState { name }
        | DebugCommand::LoadState { name }
        | DebugCommand::MovieRecord { name }
        | DebugCommand::MoviePlay { name, .. }
            if name.is_empty()
                || name.len() > 32
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') =>
        {
            Err("state name must be 1..32 letters, digits, '_' or '-'")
        }
        DebugCommand::Events { limit, .. } | DebugCommand::Logs { limit, .. }
            if !(1..=128).contains(limit) =>
        {
            Err("stream limit 1..128")
        }
        // Lotus's GDB server waits for pushed `stopped` notifications (crates/gdb wait_for_stop).
        _ => Ok(()),
    }
}

/// Event subscriptions and state hashes.
pub(super) fn validate_streams(command: &DebugCommand) -> Result<(), &'static str> {
    match command {
        DebugCommand::EventsConfigure {
            notify: Some(notify),
            ..
        } if !notify.contains(&EventCategory::Stopped) => {
            Err("notify must include stopped; Lotus's debugger waits for it")
        }
        DebugCommand::StateHash { chunk_kib, .. }
            if !(4..=65536).contains(chunk_kib) || !chunk_kib.is_power_of_two() =>
        {
            Err("chunk_kib must be a power of two, 4..65536")
        }
        DebugCommand::StateHash {
            dump: Some(name), ..
        } if name.is_empty()
            || name.len() > 32
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') =>
        {
            Err("dump name must be 1..32 letters, digits, '_' or '-'")
        }
        _ => Ok(()),
    }
}
