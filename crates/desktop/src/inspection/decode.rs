//! Row decoding: registers, source, variables, memory, events, captures and
//! settings are turned into bounded rows here. Pure functions; no GPUI.
use lotus_protocol::debug::DebugCommand as D;
use serde::Deserialize;
use serde_json::Value;
use std::io;
use std::sync::Arc;

use super::gpu::{self, DrawArtifact, DrawHeader, DrawTexture, GpuActivity};
use super::{MemoryInspection, Panel};

#[derive(Debug, Clone)]
pub struct Row {
    pub lane: &'static str,
    pub key: String,
    pub value: String,
    pub action: Option<D>,
}

/// Parse the address prefix emitted by the host's LLVM decoder.
pub(crate) fn instruction_address(text: &str) -> Option<u32> {
    let (address, _) = text.trim_start().split_once(':')?;
    u32::from_str_radix(address, 16).ok()
}
#[derive(Debug, Clone)]
pub struct Inspection {
    pub data: Option<Arc<Value>>,
    pub rows: Arc<Vec<Row>>,
    pub source: String,
    pub next: Option<u64>,
    pub lost: u64,
    pub error: Option<(io::ErrorKind, String)>,
    pub gpu: Option<GpuActivity>,
    pub draws: Option<Arc<Vec<DrawHeader>>>,
    pub draw_artifact: Option<DrawArtifact>,
    pub(crate) draw_textures: Vec<DrawTexture>,
    pub(crate) breakpoints: Option<Arc<BreakpointList>>,
    pub(crate) instruction_width: Option<u32>,
    pub(crate) arm11_cores: Option<u32>,
    pub(crate) memory: Option<MemoryInspection>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct BreakpointList {
    pub(crate) breakpoints: Vec<BreakpointEntry>,
    pub(crate) execution_mode: Option<String>,
    pub(crate) watchpoints: Option<String>,
    pub(crate) maximum: Option<usize>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct BreakpointEntry {
    pub(crate) id: u64,
    pub(crate) address: u32,
    pub(crate) length: u32,
    pub(crate) kind: lotus_protocol::debug::BreakpointKind,
    pub(crate) hits: Option<u64>,
    pub(crate) host_configuration: Option<BreakpointSettings>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct BreakpointSettings {
    pub(crate) process: Option<u32>,
    pub(crate) hit_after: u64,
    pub(crate) condition: Option<lotus_protocol::debug::Condition>,
    pub(crate) log: Option<String>,
}

pub(crate) const ROW_CAP: usize = 100_000;
pub(crate) const TEXT_BUDGET: usize = 32 << 20;
const SNAPSHOT_ROW_CAP: usize = 8192;
pub const EVENT_PAGE_SIZE: usize = 128;
pub(crate) const DRAW_ROW_CAP: usize = 4096;
pub(crate) fn clipped(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// Whether a source breakpoint names `path`: its resolved path when armed, else the
/// file it was set with, matched as a path suffix like the host's `matching_files`.
fn names_file(breakpoint: &Value, path: &str) -> bool {
    let path = path.replace('\\', "/");
    let named = breakpoint["path"]
        .as_str()
        .or_else(|| breakpoint["file"].as_str())
        .map(|file| file.replace('\\', "/"));
    named.is_some_and(|file| {
        path == file
            || path
                .strip_suffix(&file)
                .is_some_and(|prefix| prefix.ends_with('/'))
    })
}

/// CPU rows for the source around the shown code (#77). "Line" marks the line of the
/// disassembled address, "● " a line with a source breakpoint; a row toggles it.
fn source_rows(value: &Value, rows: &mut Vec<Row>) {
    if let Some(error) = value["source_excerpt_error"].as_str() {
        rows.push(Row {
            lane: "Source",
            key: "Source unavailable".into(),
            value: clipped(error, 300),
            action: None,
        });
    }
    if let Some(error) = value["source_breakpoints_error"].as_str() {
        rows.push(Row {
            lane: "Source",
            key: "Breakpoints unavailable".into(),
            value: clipped(error, 300),
            action: None,
        });
    }
    let excerpt = &value["source_excerpt"];
    let (Some(path), Some(lines)) = (excerpt["file"].as_str(), excerpt["lines"].as_array()) else {
        return;
    };
    let current = excerpt["line"].as_u64();
    let breakpoints: Vec<&Value> = value["source_breakpoints"]["source_breakpoints"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|breakpoint| names_file(breakpoint, path))
        .collect();
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    rows.push(Row {
        lane: "Source",
        key: clipped(name, 120),
        value: match excerpt["checksum"].as_str() {
            Some("md5_verified") => "Matches the ELF's DWARF MD5".into(),
            _ => "The ELF records no MD5 for this file; contents are unverified".into(),
        },
        action: None,
    });
    for entry in lines.iter().take(65) {
        let Some(line) = entry["line"].as_u64().and_then(|l| u32::try_from(l).ok()) else {
            continue;
        };
        let set = breakpoints
            .iter()
            .find(|breakpoint| breakpoint["line"].as_u64() == Some(u64::from(line)))
            .and_then(|breakpoint| breakpoint["id"].as_u64());
        rows.push(Row {
            lane: if Some(u64::from(line)) == current {
                "Line"
            } else {
                "Source"
            },
            key: format!("{}{line}", if set.is_some() { "● " } else { "" }),
            value: clipped(entry["text"].as_str().unwrap_or(""), 512),
            action: Some(match set {
                Some(id) => D::SourceBreakpointRemove { id },
                None => D::SourceBreakpointSet {
                    file: path.to_owned(),
                    line,
                },
            }),
        });
    }
}

/// One variable node as `type = value`, or its state and reason (#78).
fn variable_text(node: &Value) -> String {
    let ty = node["type"].as_str().unwrap_or("?");
    if node["state"] != "ok" {
        return format!(
            "{ty} · {}: {}",
            node["state"].as_str().unwrap_or("unknown"),
            node["reason"].as_str().unwrap_or("")
        );
    }
    let mut text = match &node["value"] {
        Value::String(text) => text.clone(),
        Value::Null if node["children"].is_array() || node["truncated"] == true => "{…}".into(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    if let Some(symbol) = node["symbol"].as_str() {
        text += &format!(" <{symbol}>");
    }
    if let Some(string) = node["string"].as_str() {
        text += &format!(" {string:?}");
    }
    clipped(&format!("{ty} = {text}"), 300)
}

/// CPU rows for the stopped frame's parameters and locals, one level expanded.
fn variable_rows(value: &Value, rows: &mut Vec<Row>) {
    if let Some(error) = value["variables_error"].as_str() {
        rows.push(Row {
            lane: "Vars",
            key: "Variables unavailable".into(),
            value: clipped(error, 300),
            action: None,
        });
        return;
    }
    let reply = &value["variables"];
    let Some(variables) = reply["variables"].as_array() else {
        return;
    };
    let frame = &reply["frame"];
    rows.push(Row {
        lane: "Vars",
        key: "Frame 0".into(),
        value: format!(
            "{}{} · line {}",
            frame["function"].as_str().unwrap_or("?"),
            if frame["inline"] == true {
                " (inlined)"
            } else {
                ""
            },
            frame["line"]
        ),
        action: None,
    });
    for variable in variables.iter().take(64) {
        let name = variable["name"].as_str().unwrap_or("?");
        rows.push(Row {
            lane: "Vars",
            key: clipped(name, 80),
            value: variable_text(variable),
            action: None,
        });
        for child in variable["children"]
            .as_array()
            .into_iter()
            .flatten()
            .take(32)
        {
            rows.push(Row {
                lane: "Vars",
                key: clipped(
                    &format!("{name}.{}", child["name"].as_str().unwrap_or("?")),
                    120,
                ),
                value: variable_text(child),
                action: None,
            });
        }
    }
}

pub(crate) fn json_preview(value: &Value, limit: usize) -> String {
    // The slice writer stops serialization at the display limit, including
    // nested data in a capture. A whole artifact need not be encoded again.
    let mut buffer = vec![0; limit];
    let mut remaining = buffer.as_mut_slice();
    let truncated = serde_json::to_writer(&mut remaining, value).is_err();
    let written = limit - remaining.len();
    buffer.truncate(written);
    if !truncated {
        return String::from_utf8(buffer).expect("JSON is UTF-8");
    }
    if let Err(incomplete) = std::str::from_utf8(&buffer) {
        buffer.truncate(incomplete.valid_up_to());
    }
    let mut preview = String::from_utf8(buffer).expect("JSON preview ends at a UTF-8 boundary");
    preview.push('…');
    preview
}
pub(crate) fn lane(event: &Value) -> &'static str {
    match event["kind"].as_str().unwrap_or("") {
        "pica" => "GPU",
        "ipc" | "svc_enter" | "svc_exit" => "kernel",
        "guest_log" | "hio_stdout" | "native_log" => "log",
        _ => "CPU",
    }
}

impl Inspection {
    pub fn from_value(value: &Value, panel: Panel) -> Self {
        let mut rows = Vec::new();
        let mut draw_headers = None;
        let mut budget = TEXT_BUDGET;
        let mut omitted = 0;
        fn flatten(
            value: &Value,
            key: String,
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
                                format!("{key}.{}", clipped(name, 256)),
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
                            flatten(value, format!("{key}[{i}]"), rows, budget, depth + 1);
                        }
                        return;
                    }
                    _ => {}
                }
            }
            let key = clipped(&key, 256);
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
        if panel == Panel::Cpu {
            if let Some(registers) = value["registers"].as_array() {
                for (i, r) in registers.iter().enumerate() {
                    rows.push(Row {
                        lane: "CPU",
                        key: format!("r{i}"),
                        value: crate::lotus_window::hex_string(r),
                        action: None,
                    });
                }
            }
            if let Some(cpsr) = value["cpsr"].as_u64() {
                let mode = if cpsr & 32 != 0 { "Thumb" } else { "ARM" };
                rows.push(Row {
                    lane: "CPU",
                    key: "CPSR".into(),
                    value: format!("0x{cpsr:08x} · {mode}"),
                    action: None,
                });
            }
            let source = &value["disassembly"]["source"];
            if let Some(name) = source["symbol"].as_str() {
                let image = &value["disassembly"]["image"];
                let line = match (source["file"].as_str(), source["line"].as_u64()) {
                    (Some(file), Some(line)) => {
                        let file = file.rsplit(['/', '\\']).next().unwrap_or(file);
                        format!(" · {}:{line}", clipped(file, 120))
                    }
                    _ => String::new(),
                };
                rows.push(Row {
                    lane: "CPU",
                    key: "ELF symbol".into(),
                    value: format!(
                        "{} + {:#x}{line} · ELF {} verified in process {}",
                        clipped(name, 200),
                        source["offset"].as_u64().unwrap_or(0),
                        image["elf_sha256"].as_str().unwrap_or(""),
                        image["process"]
                    ),
                    action: None,
                });
            }
            if let Some(reason) = value["disassembly"]["symbols_unavailable"].as_str() {
                rows.push(Row {
                    lane: "CPU",
                    key: "ELF symbols".into(),
                    value: format!("Dropped: {}", clipped(reason, 200)),
                    action: None,
                });
            }
            if let Some(error) = value["disassembly_error"].as_str() {
                rows.push(Row {
                    lane: "CPU",
                    key: "Disassembly unavailable".into(),
                    value: error.into(),
                    action: None,
                });
            }
            source_rows(value, &mut rows);
            variable_rows(value, &mut rows);
            if let Some(assembly) = value["disassembly"]["assembly"].as_str() {
                let pc = value["registers"][15].as_u64();
                for line in assembly
                    .lines()
                    .filter(|line| !line.trim().is_empty())
                    .take(100)
                {
                    rows.push(Row {
                        lane: if instruction_address(line)
                            .map(u64::from)
                            .is_some_and(|address| Some(address) == pc)
                        {
                            "PC"
                        } else {
                            "CPU"
                        },
                        key: "instruction".into(),
                        value: line.into(),
                        action: None,
                    });
                }
            }
            for (index, register) in value["vfp"]
                .as_array()
                .into_iter()
                .flatten()
                .take(64)
                .enumerate()
            {
                rows.push(Row {
                    lane: "VFP",
                    key: format!("s{index}"),
                    value: crate::lotus_window::hex_string(register),
                    action: None,
                });
            }
            for (label, key) in [("FPSCR", "fpscr"), ("FPEXC", "fpexc")] {
                if value[key].is_u64() {
                    rows.push(Row {
                        lane: "VFP",
                        key: label.into(),
                        value: crate::lotus_window::hex_string(&value[key]),
                        action: None,
                    });
                }
            }
        }
        let breakpoints = (panel == Panel::Breakpoints)
            .then(|| {
                let entries = value["breakpoints"].as_array()?;
                if entries.len() > 64 {
                    return None;
                }
                BreakpointList::deserialize(value).ok().map(Arc::new)
            })
            .flatten();
        if matches!(panel, Panel::Timeline | Panel::Logs | Panel::Ipc) {
            if let Some(events) = value["events"].as_array() {
                for event in events.iter().take(EVENT_PAGE_SIZE) {
                    if panel == Panel::Ipc && event["kind"] != "ipc" {
                        continue;
                    }
                    rows.push(Self::event(event));
                }
                omitted = events.len().saturating_sub(EVENT_PAGE_SIZE) as u64;
            }
        } else if panel == Panel::Settings {
            if let Some(settings) = value["settings"].as_array() {
                for setting in settings {
                    let name = setting["name"].as_str().unwrap_or("");
                    let v = &setting["value"];
                    rows.push(Row {
                        lane: "setting",
                        key: name.into(),
                        value: format!(
                            "{} · {} · {}",
                            v, setting["apply"], setting["consumer_sources"]
                        ),
                        action: v.as_bool().map(|v| D::SettingsSet {
                            name: name.into(),
                            value: lotus_protocol::debug::SettingValue::Boolean(!v),
                        }),
                    });
                }
            }
        } else if panel == Panel::States {
            if let Some(names) = value["states"].as_array() {
                for name in names.iter().filter_map(Value::as_str) {
                    rows.push(Row {
                        lane: "snapshot",
                        key: name.into(),
                        value: "Restore checkpoint (pauses execution)".into(),
                        action: Some(D::LoadState { name: name.into() }),
                    });
                }
            }
        } else if panel == Panel::Gpu {
            if let Some((headers, lost)) = gpu::draw_headers(value) {
                omitted = lost;
                draw_headers = Some(headers);
            }
        } else {
            gpu::capture_rows(value, &mut rows);
            flatten(value, String::new(), &mut rows, &mut budget, 0);
            if rows.len() == SNAPSHOT_ROW_CAP || budget < 2048 {
                rows.insert(
                    0,
                    Row {
                        lane: "state",
                        key: "Display truncated".into(),
                        value: "The inspector reached its display limit".into(),
                        action: None,
                    },
                );
            }
        }
        let draw_textures = gpu::draw_textures(value);

        Self {
            rows: Arc::new(rows),
            data: matches!(
                panel,
                Panel::States
                    | Panel::Timeline
                    | Panel::Ipc
                    | Panel::Threads
                    | Panel::Builds
                    | Panel::Memory
            )
            .then(|| Arc::new(value.clone())),
            source: format!(
                "{} · pin {} · profile {} · epoch {} · paused {} · cache flush {}",
                value["identity"]["backend"],
                value["identity"]["source"],
                value["profile_hash"],
                value["epoch"],
                value["paused"],
                value["rasterizer_cache_flush"]
            ),
            next: value["next"].as_u64(),
            lost: value["lost_total"]
                .as_u64()
                .or_else(|| value["lost_draws"].as_u64())
                .unwrap_or(0)
                .saturating_add(omitted),
            error: None,
            gpu: if panel == Panel::Gpu {
                GpuActivity::deserialize(value).ok()
            } else {
                None
            },
            draws: draw_headers,
            draw_artifact: None,
            draw_textures,
            breakpoints,
            memory: if panel == Panel::Memory {
                MemoryInspection::from_value(value)
            } else {
                None
            },
            arm11_cores: value["arm11_cores"].as_u64().map(|count| count as u32),
            instruction_width: value["disassembly"]["thumb"].as_bool().map(|thumb| {
                if thumb {
                    2
                } else {
                    4
                }
            }),
        }
    }

    pub(crate) fn guest_actions(&mut self, command: &D, value: &Value) {
        let mut shortcuts = Vec::new();
        match command {
            D::Cheats | D::CheatAdd { .. } | D::CheatEnable { .. } | D::CheatRemove { .. } => {
                if let Some(entries) = value["cheats"].as_array() {
                    for cheat in entries.iter().take(64) {
                        let (Some(index), Some(name), Some(enabled)) = (
                            cheat["index"]
                                .as_u64()
                                .and_then(|index| u32::try_from(index).ok()),
                            cheat["name"].as_str(),
                            cheat["enabled"].as_bool(),
                        ) else {
                            continue;
                        };
                        shortcuts.push(Row {
                            lane: "cheats",
                            key: format!("#{index}"),
                            value: format!(
                                "{} · {}",
                                clipped(name, 128),
                                if enabled { "Enabled" } else { "Disabled" }
                            ),
                            action: None,
                        });
                    }
                }
            }
            D::StorageBrowse {
                area, path, limit, ..
            } => {
                let browse = |path, offset| {
                    Some(D::StorageBrowse {
                        area: *area,
                        path,
                        offset,
                        limit: *limit,
                    })
                };
                if !path.is_empty() {
                    let parent = path
                        .rsplit_once(['/', '\\'])
                        .map_or("", |(parent, _)| parent);
                    shortcuts.push(Row {
                        lane: "storage",
                        key: "Parent directory".into(),
                        value: parent.into(),
                        action: browse(parent.to_owned(), 0),
                    });
                }
                if let Some(entries) = value["entries"].as_array() {
                    for entry in entries.iter().take(128) {
                        if let Some(name) = entry["name"]
                            .as_str()
                            .filter(|_| entry["kind"] == "directory")
                        {
                            let child = if path.is_empty() {
                                name.to_owned()
                            } else {
                                format!("{path}/{name}")
                            };
                            let action =
                                browse(child, 0).filter(|command| command.validate().is_ok());
                            shortcuts.push(Row {
                                lane: "storage",
                                key: "Open directory".into(),
                                value: clipped(name, 128),
                                action,
                            });
                        }
                    }
                }
                if let Some(next) = value["next"].as_u64().and_then(|n| u32::try_from(n).ok()) {
                    shortcuts.push(Row {
                        lane: "storage",
                        key: "Next page".into(),
                        value: format!("Offset {next}"),
                        action: browse(path.clone(), next),
                    });
                }
            }
            _ => {}
        }
        if !shortcuts.is_empty() {
            let existing = Arc::make_mut(&mut self.rows);
            shortcuts.extend(existing.drain(..).take(SNAPSHOT_ROW_CAP - shortcuts.len()));
            *existing = shortcuts;
        }
    }

    pub(crate) fn failed(error: io::Error) -> Self {
        Self {
            rows: Arc::default(),
            data: None,
            source: String::new(),
            next: None,
            lost: 0,
            error: Some((error.kind(), error.to_string())),
            gpu: None,
            draws: None,
            draw_artifact: None,
            draw_textures: Vec::new(),
            breakpoints: None,
            instruction_width: None,
            arm11_cores: None,
            memory: None,
        }
    }
    pub(crate) fn compare_draws(first: &Value, second: &Value, epoch: u64) -> Self {
        let a = &first["draw"];
        let b = &second["draw"];
        let changes = Self::draw_diff(first, second);
        let mut rows = vec![Row {
            lane: "GPU",
            key: format!("A {a} → B {b}"),
            value: match changes.len() {
                0 => "No differences in available captured state".into(),
                128 => "Showing up to 128 changes and unavailable fields".into(),
                _ => "Captured state differences and unavailable fields".into(),
            },
            action: None,
        }];
        rows.extend(changes.into_iter().map(|change| {
            let (key, value) = change.split_once(": ").unwrap_or(("", &change));
            Row {
                lane: "diff",
                key: key.into(),
                value: value.into(),
                action: None,
            }
        }));
        Self {
            rows: Arc::new(rows),
            data: None,
            source: format!("Captured draws {a} and {b} · epoch {epoch}"),
            next: None,
            lost: 0,
            error: None,
            gpu: None,
            draws: None,
            draw_artifact: None,
            draw_textures: Vec::new(),
            breakpoints: None,
            instruction_width: None,
            arm11_cores: None,
            memory: None,
        }
    }

    pub fn draw_diff(before: &Value, after: &Value) -> Vec<String> {
        let mut changes = Vec::new();
        for key in [
            "registers",
            "uniforms_f32_bits",
            "bool_uniforms",
            "vertex_program",
            "swizzle",
            "resources",
        ] {
            let a = before[key].as_array();
            let b = after[key].as_array();
            if let (Some(a), Some(b)) = (a, b) {
                for i in 0..a.len().max(b.len()) {
                    let same = if key == "resources" {
                        a.get(i).zip(b.get(i)).is_some_and(|(a, b)| {
                            [
                                "address",
                                "bytes",
                                "kind",
                                "content_xxh3_64",
                                "format",
                                "width",
                                "height",
                                "stride",
                            ]
                            .iter()
                            .all(|key| a[*key] == b[*key])
                        })
                    } else {
                        a.get(i) == b.get(i)
                    };
                    if !same {
                        changes.push(format!(
                            "{key}[{i}]: {} -> {}",
                            json_preview(a.get(i).unwrap_or(&Value::Null), 256),
                            json_preview(b.get(i).unwrap_or(&Value::Null), 256)
                        ));
                        if changes.len() == 128 {
                            return changes;
                        }
                    }
                }
            } else {
                let missing = match (a, b) {
                    (None, None) => "A and B",
                    (None, Some(_)) => "A",
                    (Some(_), None) => "B",
                    (Some(_), Some(_)) => unreachable!(),
                };
                changes.push(format!("{key}: Unavailable for {missing}"));
                if changes.len() == 128 {
                    return changes;
                }
            }
        }
        changes
    }

    pub(crate) fn event(event: &Value) -> Row {
        Row {
            lane: lane(event),
            key: format!(
                "#{} · tick {}",
                json_preview(&event["sequence"], 24),
                json_preview(&event["guest_ticks"], 24)
            ),
            value: json_preview(event, 1024),
            action: None,
        }
    }
}
