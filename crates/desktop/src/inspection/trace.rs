//! Trace-file parsing and the row cap shared with capture decoding.
use std::io;
use std::path::Path;
use std::sync::Arc;

use serde_json::Value;

use super::decode::{Inspection, ROW_CAP, TEXT_BUDGET};

impl Inspection {
    /// Load a trace file into a panel view.
    pub fn load_trace(path: &Path) -> io::Result<Self> {
        let file = std::fs::File::open(path)?;
        if file.metadata()?.len() > 64 << 20 {
            return Err(io::Error::other("trace exceeds 64 MiB"));
        }
        Self::parse_trace(std::io::BufReader::new(file))
    }
    pub(crate) fn parse_trace(reader: impl io::BufRead) -> io::Result<Self> {
        let mut rows = Vec::new();
        let mut bytes = 0;
        let mut lost = 0;
        for line in reader.lines() {
            let line = line?;
            if line.len() > 65536 {
                return Err(io::Error::other("trace row exceeds 64 KiB"));
            }
            if line.trim().is_empty() {
                continue;
            }
            let event: Value = serde_json::from_str(&line).map_err(io::Error::other)?;
            let event = event.get("data").unwrap_or(&event);
            let row = Self::event(event);
            bytes += row.key.len() + row.value.len();
            if rows.len() == ROW_CAP || bytes > TEXT_BUDGET {
                lost += 1;
                continue;
            }
            rows.push(row);
        }
        Ok(Self {
            source: "Imported JSONL · guest ticks kept separate from host timestamps".into(),
            data: None,
            rows: Arc::new(rows),
            next: None,
            lost,
            error: None,
            gpu: None,
            draws: None,
            draw_artifact: None,
            draw_textures: Vec::new(),
            breakpoints: None,
            instruction_width: None,
            arm11_cores: None,
            memory: None,
        })
    }
}
