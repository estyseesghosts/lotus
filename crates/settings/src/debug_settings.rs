//! `lotus.debug.*` descriptors: debugger request defaults (lotus#56).

use serde_json::Value;

use crate::{Apply, Availability, Descriptor, Group, Kind, Owner, Scopes};

/// `lotus.debug.*` (lotus#56): global and card defaults the supervisor fills into a
/// `rewind_configure` or `gpu_configure` request that omits the field, for every frontend
/// (`lotus_session::supervisor::Supervisor::debug_defaults`). Unset leaves the field out, so
/// the worker keeps its own default. Bounds are `DebugCommand::validate`'s
/// (`lotus-protocol/src/debug.rs`); worker defaults are cited from the field docs there.
pub(crate) fn descriptors() -> Vec<Descriptor> {
    let source = "lotus_session::supervisor::Supervisor::debug_defaults";
    let debug = |key: &str,
                 subgroup: &'static str,
                 label: &str,
                 description: &str,
                 kind: Kind,
                 keywords: &[&'static str]| Descriptor {
        key: key.to_string(),
        owner: Owner::Debugger,
        group: Group::DebuggingTracing,
        subgroup,
        label: label.to_string(),
        description: description.to_string(),
        kind,
        default: Value::Null,
        scopes: Scopes::SAVED,
        apply: Apply::DebugRequest,
        availability: Availability::Available,
        sources: vec![source.to_string()],
        keywords: keywords.to_vec(),
    };
    let optional = |min: i64, max: i64| Kind::Integer {
        min: Some(min),
        max: Some(max),
        choices: None,
        nullable: true,
    };
    vec![
        debug(
            "lotus.debug.rewind.interval_frames",
            "Rewind Defaults",
            "Checkpoint interval",
            "Frames between rewind checkpoints when enabling rewind does not name one. Larger              values cut savestate cost; reverse steps then re-execute longer windows. Input              changes always force a checkpoint. Unset: the worker default, 1.",
            optional(1, 60),
            &["rewind", "checkpoint", "cadence", "interval"],
        ),
        debug(
            "lotus.debug.rewind.compression_level",
            "Rewind Defaults",
            "Checkpoint compression level",
            "zstd level of stored rewind checkpoints when the request does not name one. Every              level restores the same state; lower levels trade memory for checkpoint time.              Unset: the worker default, 3.",
            optional(-7, 19),
            &["rewind", "zstd", "compression", "memory"],
        ),
        debug(
            "lotus.debug.rewind.compression_queue",
            "Rewind Defaults",
            "Background compression queue",
            "Checkpoints compressed off the emulation thread at once when the request does not              name a count; 0 compresses on the emulation thread. Used only by workers that              report rewind_compression_queue (CITnLO). Unset: the worker default, 1.",
            optional(0, 4),
            &["rewind", "compression", "queue", "thread"],
        ),
        debug(
            "lotus.debug.gpu.capture",
            "GPU Capture Defaults",
            "GPU capture level",
            "Capture level when enabling GPU capture does not name one: counters, events,              draws or full. Used only by workers that report gpu_capture_levels (CITnLO).              Counters accepts no stop events, so a request with stop events keeps the worker              default. Unset: the worker default, full.",
            Kind::String {
                max_len: 8,
                choices: Some(
                    ["counters", "events", "draws", "full"]
                        .iter()
                        .map(|c| c.to_string())
                        .collect(),
                ),
                nullable: true,
                exact_len: None,
                hex: false,
            },
            &["gpu", "pica", "capture", "trace"],
        ),
    ]
}
