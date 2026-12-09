//! Flatten a JSON snapshot into inspector rows within the display budget.

use serde_json::Value;

use super::decode::{clipped, json_preview, Row, SNAPSHOT_ROW_CAP};

pub(super) fn flatten(
    value: &Value,
    key: &str,
    rows: &mut Vec<Row>,
    budget: &mut usize,
    depth: u32,
) {
    if rows.len() >= SNAPSHOT_ROW_CAP || *budget < 2048 {
        return;
    }
    if depth < 10 {
        match value {
            Value::Object(map) => {
                for (name, value) in map {
                    if rows.len() >= SNAPSHOT_ROW_CAP || *budget < 2048 {
                        break;
                    }
                    flatten(
                        value,
                        &format!("{key}.{}", clipped(name, 256)),
                        rows,
                        budget,
                        depth + 1,
                    );
                }
                return;
            }
            Value::Array(values) => {
                for (i, value) in values.iter().enumerate() {
                    if rows.len() >= SNAPSHOT_ROW_CAP || *budget < 2048 {
                        break;
                    }
                    flatten(value, &format!("{key}[{i}]"), rows, budget, depth + 1);
                }
                return;
            }
            _ => {}
        }
    }
    let key = clipped(key, 256);
    let text = if key.contains("registers[") || key.ends_with(".cpsr") {
        crate::lotus_window::hex_string(value)
    } else if key.starts_with(".capture.resources[") && key.ends_with(".data_hex") {
        value.as_str().map_or_else(
            || "Unavailable".into(),
            |hex| format!("{} encoded bytes", hex.len() / 2),
        )
    } else {
        json_preview(value, 1024)
    };
    *budget -= key.len() + text.len();
    rows.push(Row {
        lane: "state",
        key,
        value: text,
        action: None,
    });
}
