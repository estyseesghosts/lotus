//! GPU draw and artifact decoding: headers, textures, activity and counters.
use std::sync::Arc;

use lotus_protocol::debug::DebugCommand;
use serde::Deserialize;
use serde_json::Value;

use super::decode::DRAW_ROW_CAP;
use super::{Panel, Row, SessionTarget};

/// An immutable artifact from a completed GpuDraw request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrawArtifact {
    pub(crate) target: SessionTarget,
    pub(crate) draw: u64,
    pub(crate) uri: String,
}

#[derive(Debug, Clone)]
pub(crate) struct DrawTexture {
    pub(crate) index: usize,
    pub(crate) label: String,
    pub(crate) unavailable: Option<String>,
}

#[derive(Debug, Clone, serde::Deserialize)]
/// Header of one captured GPU draw.
pub struct DrawHeader {
    /// Draw ID.
    pub draw: u64,
    /// Command-list position.
    pub command: Option<u64>,
    /// Number of retained vertex inputs reported by GpuDraws.
    pub vertices: Option<u32>,
    /// Whether a snapshot was kept.
    pub snapshot: Option<bool>,
}

impl DrawHeader {
    pub(crate) fn status(&self) -> &'static str {
        match self.snapshot {
            Some(true) => "Snapshot",
            Some(false) => "Metadata only",
            None => "Unknown",
        }
    }
}

#[derive(Debug, Clone, serde::Deserialize)]
/// Capture activity reported by the worker.
pub struct GpuActivity {
    /// Command path captured.
    pub command_path: String,
    /// Capture level.
    pub capture: lotus_protocol::debug::GpuCapture,
    /// Fast-path counters.
    pub counters: Option<GpuCounters>,
    /// Draws the worker dropped.
    pub lost_draws: Option<u64>,
    /// Vertices dropped.
    pub lost_vertices: Option<u64>,
    /// Resource versions dropped.
    pub lost_resource_versions: Option<u64>,
    /// Draw snapshots kept.
    pub snapshots_taken: Option<u64>,
    /// Draw snapshots skipped by the budget.
    pub snapshots_skipped_budget: Option<u64>,
}

#[derive(Debug, Clone, serde::Deserialize)]
/// PicaCore fast-path counters.
pub struct GpuCounters {
    /// Commands on the fast path.
    pub fast_path_commands: u64,
    /// Command lists submitted.
    pub command_lists: u64,
    /// Draw calls submitted.
    pub draw_calls: u64,
}

/// Rows for one captured draw: shader trace, primitive counts, uniforms and
/// retained vertices. A captured address is metadata; surface reads guest
/// memory when it runs, so a capture never links to a live read.
pub(crate) fn capture_rows(value: &Value, rows: &mut Vec<Row>) {
    // A captured address is metadata. Surface reads guest memory at the
    // time it runs, so a capture must never link to that operation.
    let capture = &value["capture"];
    capture_summary_rows(capture, rows);
    capture_vertex_rows(capture, rows);
}

/// Shader-trace completion and the draw's saved state.
fn capture_summary_rows(capture: &Value, rows: &mut Vec<Row>) {
    if let (Some(draw), Some(vertex)) = (capture["draw"].as_u64(), capture["vertex"].as_u64()) {
        let instruction_count = capture["instructions"].as_array().map_or(0, Vec::len);
        let status = match capture["truncated"].as_bool() {
            Some(true) => "truncated by the worker",
            Some(false) => "worker trace complete",
            None => "completion unknown",
        };
        rows.push(Row {
            lane: "shader",
            key: format!("Draw {draw} · vertex {vertex}"),
            value: format!("{instruction_count} instructions · {status}"),
            action: None,
        });
    }
    if let Some(draw) = capture["draw"]
        .as_u64()
        .filter(|_| capture.get("vertex").is_none())
    {
        let vertex_count = capture["vertex_count"].as_u64().map_or_else(
            || "Primitive vertex count unknown".into(),
            |count| format!("{count} primitive vertices"),
        );
        rows.push(Row {
            lane: "GPU",
            key: format!("Draw {draw}"),
            value: vertex_count,
            action: None,
        });
        for (name, field) in [
            ("Registers", "registers"),
            ("Float uniforms", "uniforms_f32_bits"),
            ("Boolean uniforms", "bool_uniforms"),
            ("Vertex program", "vertex_program"),
            ("Swizzle words", "swizzle"),
            ("Saved resources", "resources"),
        ] {
            let value = capture[field].as_array().map_or_else(
                || "Unavailable in this capture".into(),
                |values| format!("{} entries", values.len()),
            );
            rows.push(Row {
                lane: "GPU",
                key: name.into(),
                value,
                action: None,
            });
        }
        if capture["resource_budget_exhausted"] == true {
            rows.push(Row {
                lane: "GPU",
                key: "Resources incomplete".into(),
                value: "The worker exhausted the resource capture budget".into(),
                action: None,
            });
        }
    }
}

/// Retained vertex inputs, with a trace action when the worker kept them.
fn capture_vertex_rows(capture: &Value, rows: &mut Vec<Row>) {
    if let (Some(draw), Some(vertices)) = (capture["draw"].as_u64(), capture["vertices"].as_array())
    {
        // The worker retains at most eight shader inputs per draw.
        for (index, input) in vertices.iter().take(8).enumerate() {
            if input["input_f32_bits"].is_array() {
                rows.push(Row {
                    lane: "shader",
                    key: format!("Vertex {index}"),
                    value: "Trace captured vertex input".into(),
                    action: Some(DebugCommand::ShaderTrace {
                        draw,
                        vertex: index as u32,
                    }),
                });
            }
        }
        if !rows.iter().any(|row| row.action.is_some()) && capture["registers"].is_array() {
            rows.push(Row {
                lane: "shader",
                key: "Vertex inputs".into(),
                value: "Unavailable · capture with hardware shaders disabled".into(),
                action: None,
            });
        }
    }
}

/// The capture's retained textures, capped at the worker's own backlog.
pub(crate) fn draw_textures(value: &Value) -> Vec<DrawTexture> {
    if !value["capture"]["registers"].is_array() {
        return Vec::new();
    }
    value["capture"]["resources"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .take(32)
        .filter(|(_, resource)| resource["kind"] == "texture")
        .map(|(index, resource)| DrawTexture {
            index,
            label: format!(
                "Texture {} · {}×{}",
                crate::lotus_window::hex_string(&resource["address"]),
                resource["width"],
                resource["height"]
            ),
            unavailable: crate::pica_texture::Layout::from_resource(resource)
                .and_then(|layout| layout.checked_hex(resource))
                .err()
                .map(|err| err.to_string()),
        })
        .collect()
}

/// Decoded draw headers and how many were dropped by the row cap.
pub(crate) fn draw_headers(value: &Value) -> Option<(Arc<[DrawHeader]>, u64)> {
    let draws = value["draws"].as_array()?;
    let headers: Vec<_> = draws
        .iter()
        .take(DRAW_ROW_CAP)
        .filter_map(|draw| DrawHeader::deserialize(draw).ok())
        .collect();
    let lost = draws.len().saturating_sub(headers.len()) as u64;
    Some((Arc::from(headers), lost))
}

/// Decode the GPU activity for the GPU panel. The draw table stays
/// usable without it, so a malformed payload is logged, not raised.
pub(crate) fn activity(value: &Value, panel: Panel) -> Option<GpuActivity> {
    if panel != Panel::Gpu {
        return None;
    }
    match GpuActivity::deserialize(value) {
        Ok(activity) => Some(activity),
        Err(error) => {
            tracing::debug!(%error, "cannot decode GPU activity");
            None
        }
    }
}
