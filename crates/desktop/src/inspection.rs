//! Owned inspector rows. Parsing, formatting and trace loading run off the
//! GPUI thread.
//!
//! Leaves: [`target`] keeps session identity and the current selection,
//! [`panel`] the view catalog, [`state`] the retained per-target pages,
//! [`decode`] turns replies into bounded rows, [`gpu`] decodes draws and
//! artifacts, and [`trace`] reads imported traces.

mod decode;
mod gpu;
mod panel;
mod state;
mod target;
mod trace;

use std::sync::Arc;

pub use decode::{Inspection, Row};
pub use gpu::{DrawArtifact, DrawHeader, GpuActivity, GpuCounters};
use lotus_session::supervisor::SessionSummary;
pub use panel::Panel;
pub use target::{InspectionSelection, SessionTarget};

pub(crate) use decode::{
    instruction_address, json_preview, BreakpointEntry, BreakpointList, BreakpointSettings,
};
pub(crate) use state::{
    memory_address, memory_length, InspectorState, MemoryInspection, MemoryPage, PanelState,
    MEMORY_PAGE_BYTES,
};
pub(crate) use target::CpuQuery;

#[derive(Clone, Debug)]
pub struct InspectionSnapshot {
    /// Imported traces have no worker target.
    pub target: Option<SessionTarget>,
    pub panel: Panel,
    /// Present only for background polls. Explicit results have their own request ID.
    pub offset: Option<u64>,
    pub view: Arc<Inspection>,
    pub(crate) cpu: CpuQuery,
}

pub fn snapshot_current(
    snapshot: &InspectionSnapshot,
    inspected: &str,
    sessions: &[SessionSummary],
) -> bool {
    snapshot
        .target
        .as_ref()
        .is_none_or(|target| target.is_current(inspected, sessions))
}

#[cfg(test)]
mod tests {
    use super::decode::{DRAW_ROW_CAP, EVENT_PAGE_SIZE};
    use super::*;
    use lotus_protocol::debug::DebugCommand as D;
    use std::io;
    #[test]
    fn native_reply_epochs_override_a_lagging_telemetry_snapshot() {
        let target = SessionTarget {
            id: "a".into(),
            created_unix_ms: 1,
            epoch: 4,
        };
        assert!(target.accepts_reply(&serde_json::json!({"epoch":4})));
        assert!(target.accepts_reply(&serde_json::json!({"host_metadata":true})));
        for reply in [
            serde_json::json!({"epoch":5}),
            serde_json::json!({"epoch":null}),
            serde_json::json!({"epoch":"4"}),
            serde_json::json!({"epoch":4,"disassembly":{"epoch":5}}),
        ] {
            assert!(!target.accepts_reply(&reply), "{reply}");
        }
    }
    #[test]
    fn rail_and_overflow_cover_every_panel_once() {
        let ids: std::collections::BTreeSet<_> = Panel::ALL.into_iter().map(Panel::id).collect();
        assert_eq!(ids.len(), Panel::ALL.len());
        for panel in Panel::ALL {
            assert_eq!(Panel::from_id(panel.id()), Some(panel));
        }
        assert_eq!(Panel::from_id("future"), None);
        let mut seen: Vec<Panel> = Panel::RAIL.into_iter().chain(Panel::OVERFLOW).collect();
        assert_eq!(seen.len(), Panel::ALL.len());
        seen.sort_by_key(|p| *p as usize);
        assert_eq!(seen, Panel::ALL);
        assert_eq!(Panel::Cpu.cycle(false), Panel::Result);
        assert_eq!(Panel::Result.cycle(true), Panel::Cpu);
    }
    #[test]
    fn large_trace_is_bounded_and_preserves_lanes() {
        let line = b"{\"kind\":\"ipc\",\"guest_ticks\":123,\"sequence\":4}\n";
        let mut data = Vec::new();
        for _ in 0..100001 {
            data.extend_from_slice(line);
        }
        let trace = Inspection::parse_trace(io::Cursor::new(data)).unwrap();
        assert_eq!(trace.rows.len(), 100000);
        assert_eq!(trace.lost, 1);
        assert_eq!(trace.rows[0].lane, "kernel");
    }
    #[test]
    fn live_inspections_bound_retained_rows_and_json_previews() {
        let draw = serde_json::json!({"draw": 42, "command": 11, "vertices": 8});
        let gpu = Inspection::from_value(
            &serde_json::json!({"draws": vec![draw; DRAW_ROW_CAP + 1], "lost_draws": 3}),
            Panel::Gpu,
        );
        let draws = gpu.draws.unwrap();
        assert_eq!(draws.len(), DRAW_ROW_CAP);
        assert_eq!(gpu.lost, 4);
        assert_eq!(draws[0].draw, 42);
        assert_eq!(draws[0].status(), "Unknown");

        let event = serde_json::json!({"sequence": u64::from(u32::MAX) + 1});
        let events = Inspection::from_value(
            &serde_json::json!({"events": vec![event; 1024], "next": u64::from(u32::MAX) + 1}),
            Panel::Timeline,
        );
        assert_eq!(events.rows.len(), EVENT_PAGE_SIZE);
        assert_eq!(events.lost, (1024 - EVENT_PAGE_SIZE) as u64);
        assert_eq!(events.next, Some(u64::from(u32::MAX) + 1));
        assert_eq!(json_preview(&serde_json::json!("αβ"), 4), "\"α…");
        assert_eq!(json_preview(&serde_json::json!("αβ"), 6), "\"αβ\"");
    }
    #[test]
    fn a_frozen_resource_cannot_open_a_live_surface() {
        let view = Inspection::from_value(
            &serde_json::json!({"capture":{"draw": 42, "resources": [{
                "address": 1234, "width": 8, "height": 8, "format": 0, "data_hex": "abc123"
            }]}}),
            Panel::Result,
        );
        assert!(view.rows.iter().all(|row| row.action.is_none()));
        assert!(view.rows.iter().any(|row| row.value == "3 encoded bytes"));
    }
    #[test]
    fn shader_trace_actions_identify_each_retained_input() {
        let view = Inspection::from_value(
            &serde_json::json!({"capture":{"draw": 42, "vertices": [
                {"input_f32_bits": [[1, 2, 3, 4]]},
                {},
                {"input_f32_bits": [[4, 3, 2, 1]]}
            ]}}),
            Panel::Result,
        );
        let vertices: Vec<_> = view
            .rows
            .iter()
            .filter_map(|row| match row.action {
                Some(D::ShaderTrace { draw: 42, vertex }) => Some(vertex),
                _ => None,
            })
            .collect();
        assert_eq!(vertices, [0, 2]);
    }
    #[test]
    fn settings_only_offer_typed_boolean_edits() {
        let view = Inspection::from_value(
            &serde_json::json!({"settings":[{"name":"use_cpu_jit","value":true}]}),
            Panel::Settings,
        );
        assert!(matches!(view.rows[0].action, Some(D::SettingsSet { .. })));
    }
    #[test]
    fn draw_diff_uses_content_and_registers_instead_of_capture_versions() {
        let a = serde_json::json!({"registers":[1,2],"resources":[{"address":16,"content_xxh3_64":5,"version":1}]});
        let b = serde_json::json!({"registers":[1,3],"resources":[{"address":16,"content_xxh3_64":5,"version":2}]});
        let changes = Inspection::draw_diff(&a, &b);
        assert!(changes[0].starts_with("registers[1]"));
        assert!(changes
            .iter()
            .any(|change| change == "swizzle: Unavailable for A and B"));
        assert!(!changes.iter().any(|change| change.starts_with("resources")));
    }
}
