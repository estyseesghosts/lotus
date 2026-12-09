//! Memory scan and pointer-chain forms. Pure command builders plus a pure
//! view model over the panel history; rendering lives in `memory_panel`.

use gpui::App;
use lotus_protocol::debug::DebugCommand;
use lotus_protocol::debug::ScanMode;
use serde_json::Value;

use crate::desktop_controller::{DebugRequest, DebugStatus};
use crate::inspection::{Panel, SessionTarget};
use crate::inspector::Input;

pub(crate) const PAGE: u32 = 256;

/// The scan/chain form state.
pub(crate) struct SearchForm {
    pub(crate) address: Input,
    pub(crate) length: Input,
    pub(crate) width: Input,
    pub(crate) value: Input,
    pub(crate) upper: Input,
    pub(crate) base: Input,
    pub(crate) offsets: Input,
}

impl SearchForm {
    pub(crate) fn new(window: &mut gpui::Window, cx: &mut App, cursor: Option<u32>) -> Self {
        let base = cursor.map_or_else(String::new, |address| format!("0x{address:08x}"));
        let mut input = |label, text: String| Input::new(window, cx, label, text);
        Self {
            address: input("Scan address", base.clone()),
            length: input("Scan length", "256".into()),
            width: input("Value width", "4".into()),
            value: input("Value", String::new()),
            upper: input("Range maximum", String::new()),
            base: input("Pointer address", base),
            offsets: input("Signed offsets", "0".into()),
        }
    }

    fn value(input: &Input, width: u32, cx: &App) -> Result<u64, String> {
        let value = input.number("Value", cx)?;
        if width < 8 && value >= (1_u64 << (width * 8)) {
            return Err("Value does not fit the scan width".into());
        }
        Ok(value)
    }

    pub(crate) fn scan(&self, cx: &App) -> Result<DebugCommand, String> {
        let width = self.width.number("Width", cx)?;
        if !matches!(width, 1 | 2 | 4 | 8) {
            return Err("Use a width of 1, 2, 4 or 8 bytes".into());
        }
        let command = DebugCommand::Scan {
            address: self.address.number("Address", cx)?,
            length: self.length.number("Length", cx)?,
            width,
            value: Self::value(&self.value, width, cx)?,
        };
        command.validate().map_err(str::to_owned)?;
        Ok(command)
    }

    pub(crate) fn narrow(
        &self,
        mode: ScanMode,
        width: u32,
        cx: &App,
    ) -> Result<DebugCommand, String> {
        let command = DebugCommand::ScanNarrow {
            value: matches!(mode, ScanMode::Exact | ScanMode::Range)
                .then(|| Self::value(&self.value, width, cx))
                .transpose()?,
            upper: matches!(mode, ScanMode::Range)
                .then(|| Self::value(&self.upper, width, cx))
                .transpose()?,
            mode,
        };
        command.validate().map_err(str::to_owned)?;
        Ok(command)
    }

    pub(crate) fn chain(&self, cx: &App) -> Result<DebugCommand, String> {
        let offsets = self
            .offsets
            .text(cx)
            .split_ascii_whitespace()
            .take(33)
            .map(|text| {
                crate::debugger_palette::parse_integer(text, true)
                    .ok()
                    .and_then(|value| value.as_i64())
                    .and_then(|value| i32::try_from(value).ok())
                    .ok_or_else(|| format!("Invalid signed offset {text}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if offsets.is_empty() {
            return Err("Enter at least one signed offset".into());
        }
        let command = DebugCommand::PointerChain {
            base: self.base.number("Pointer address", cx)?,
            offsets,
        };
        command.validate().map_err(str::to_owned)?;
        Ok(command)
    }
}

/// What the scan view shows, resolved from the newest scan reply.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ScanView {
    pub(crate) generation: u64,
    pub(crate) total: u64,
    pub(crate) width: u32,
    pub(crate) offset: u64,
    pub(crate) paused: bool,
    pub(crate) matches: Vec<SearchMatch>,
    pub(crate) failed: Option<String>,
}

/// One scan hit: guest address and the value found there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SearchMatch {
    pub(crate) address: u32,
    pub(crate) value: u64,
}

/// What the pointer-chain view shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ChainView {
    pub(crate) hops: Vec<String>,
    pub(crate) resolved: String,
    pub(crate) failed: Option<String>,
}

fn reply_data(request: &DebugRequest) -> Option<&Value> {
    match &request.status {
        DebugStatus::Finished { view, .. } => view.data.as_deref(),
        _ => None,
    }
}

fn history_for<'a>(
    history: &'a [DebugRequest],
    target: &'a SessionTarget,
) -> impl Iterator<Item = &'a DebugRequest> + 'a {
    history
        .iter()
        .rev()
        .filter(move |request| request.panel == Panel::Memory && &request.target == target)
}

/// Resolve the scan view from the newest scan-family reply.
pub(crate) fn scan_view_model(
    history: &[DebugRequest],
    target: &SessionTarget,
) -> Option<ScanView> {
    let request = history_for(history, target).find(|request| {
        matches!(
            request.native_command(),
            Some(
                DebugCommand::Scan { .. }
                    | DebugCommand::ScanNarrow { .. }
                    | DebugCommand::ScanResults { .. }
            )
        )
    })?;
    if let DebugStatus::Failed { message, .. } = &request.status {
        return Some(ScanView {
            failed: Some(message.clone()),
            ..ScanView::default()
        });
    }
    let data = reply_data(request)?;
    let offset = match request.native_command() {
        Some(DebugCommand::ScanResults { offset, .. }) => u64::from(*offset),
        _ => 0,
    };
    Some(ScanView {
        generation: data["scan_generation"].as_u64().unwrap_or(0),
        total: data["total"].as_u64().unwrap_or(0),
        width: data["width"].as_u64().unwrap_or(0) as u32,
        offset,
        paused: data["paused"] == true,
        matches: data["matches"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| {
                        Some(SearchMatch {
                            address: u32::try_from(row["address"].as_u64()?).ok()?,
                            value: row["value"].as_u64()?,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default(),
        failed: None,
    })
}

/// Resolve the pointer-chain view from the newest chain reply.
pub(crate) fn chain_view_model(
    history: &[DebugRequest],
    target: &SessionTarget,
) -> Option<ChainView> {
    let request = history_for(history, target).find(|request| {
        matches!(
            request.native_command(),
            Some(DebugCommand::PointerChain { .. })
        )
    })?;
    if let DebugStatus::Failed { message, .. } = &request.status {
        return Some(ChainView {
            failed: Some(format!("Chain failed · {message}")),
            ..ChainView::default()
        });
    }
    let data = reply_data(request)?;
    let hops = data["hops"]
        .as_array()
        .map(|hops| {
            hops.iter()
                .take(32)
                .map(|hop| {
                    format!(
                        "[{}] = {} · offset {}",
                        crate::lotus_window::hex_string(&hop["address"]),
                        crate::lotus_window::hex_string(&hop["pointer"]),
                        hop["offset"]
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    Some(ChainView {
        hops,
        resolved: format!(
            "Resolved address {}",
            crate::lotus_window::hex_string(&data["address"])
        ),
        failed: None,
    })
}

use gpui::{
    div, px, AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled,
};

use super::inspector_intent::InspectorIntent;
use super::memory_panel::MemoryPanel;
use super::panel_input::EditGate;
use crate::desktop_controller::Command;

pub(super) fn search_body(
    panel: &MemoryPanel,
    form: &SearchForm,
    cx: &mut Context<'_, MemoryPanel>,
) -> Div {
    if panel
        .summary()
        .is_some_and(|summary| summary.telemetry.backend_name == "AZAHAR")
    {
        return div().child("Memory scans and pointer chains require the CITnLO worker.");
    }
    let target = panel
        .input
        .target
        .clone()
        .expect("the search form is shown only with a target");
    let history: Vec<_> = panel.input.history.iter().cloned().collect();
    let scan = scan_view_model(&history, &target);
    let chain = chain_view_model(&history, &target);
    let running = panel.running();
    let editable = panel.control()
        && panel
            .summary()
            .is_some_and(|summary| !summary.telemetry.desktop_debug_lease_blocked);
    let mut body = div()
        .id("memory-search")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .gap_1()
        .overflow_y_scroll()
        .child("Search little-endian values. Starting or narrowing a scan pauses the guest.")
        .children([
            form.address.render("Scan address", cx),
            form.length.render("Length (up to 1 MiB)", cx),
            form.width.render("Width (bytes)", cx),
            form.value.render("Value / range minimum", cx),
        ]);
    let initial = form.scan(cx);
    body = body
        .children(initial.as_ref().err().cloned())
        .child(scan_action(
            panel,
            "memory-new-scan",
            "New scan",
            initial.ok(),
            None,
            editable && !running,
            cx,
        ));
    let gate = match (editable, running) {
        (true, false) => EditGate::Allowed,
        (true, true) => EditGate::Busy,
        _ => EditGate::Denied,
    };
    body = scan_section(body, panel, form, scan.as_ref(), gate, running, cx);
    body = chain_section(body, panel, form, chain.as_ref(), running, cx);
    div().flex().flex_col().flex_1().min_h_0().child(body)
}

/// The current scan: failure line, or the narrowing controls and matches.
fn scan_section(
    mut body: gpui::Stateful<Div>,
    panel: &MemoryPanel,
    form: &SearchForm,
    scan: Option<&ScanView>,
    gate: EditGate,
    running: bool,
    cx: &mut Context<'_, MemoryPanel>,
) -> gpui::Stateful<Div> {
    let Some(scan) = scan else {
        return body;
    };
    if let Some(error) = &scan.failed {
        return body.child(error.clone());
    }
    if scan.width == 0 {
        return body;
    }
    body = body
        .child(format!(
            "Scan {} · {} matches · page {} · {}",
            scan.generation,
            scan.total,
            scan.offset / u64::from(PAGE) + 1,
            if scan.paused {
                "Paused safe point"
            } else {
                "Live safe-point sample"
            }
        ))
        .child(form.upper.render("Range maximum", cx));
    let mut filters = div().flex().flex_wrap().gap_1();
    for (id, label, mode) in [
        ("scan-exact", "Exact", ScanMode::Exact),
        ("scan-changed", "Changed", ScanMode::Changed),
        ("scan-unchanged", "Unchanged", ScanMode::Unchanged),
        ("scan-range", "Range", ScanMode::Range),
    ] {
        let command = form.narrow(mode, scan.width, cx).ok();
        filters = filters.child(scan_action(
            panel,
            id,
            label,
            command,
            Some(scan.generation),
            matches!(gate, EditGate::Allowed),
            cx,
        ));
    }
    body = body
        .child(filters)
        .children(form.narrow(ScanMode::Range, scan.width, cx).err());
    for (id, label, next) in [
        (
            "scan-previous",
            "Previous",
            scan.offset.checked_sub(u64::from(PAGE)),
        ),
        (
            "scan-next",
            "Next",
            scan.offset
                .checked_add(u64::from(PAGE))
                .filter(|n| *n < scan.total),
        ),
    ] {
        body = body.child(scan_action(
            panel,
            id,
            label,
            next.map(|offset| DebugCommand::ScanResults {
                offset: u32::try_from(offset).unwrap_or(u32::MAX),
                limit: PAGE,
            }),
            Some(scan.generation),
            !running,
            cx,
        ));
    }
    if !scan.matches.is_empty() {
        body = body.child(matches_view(panel, scan, cx));
    }
    body
}

/// The pointer-chain form and its resolved hops.
fn chain_section(
    mut body: gpui::Stateful<Div>,
    panel: &MemoryPanel,
    form: &SearchForm,
    chain: Option<&ChainView>,
    running: bool,
    cx: &mut Context<'_, MemoryPanel>,
) -> gpui::Stateful<Div> {
    let pointer = form.chain(cx);
    body = body
        .child(form.base.render("Pointer address", cx))
        .child(
            form.offsets
                .render("Signed offsets (space separated, up to 32)", cx),
        )
        .children(pointer.as_ref().err().cloned())
        .child(scan_action(
            panel,
            "pointer-resolve",
            "Resolve pointer chain",
            pointer.ok(),
            None,
            !running,
            cx,
        ));
    let Some(chain) = chain else {
        return body;
    };
    if let Some(error) = &chain.failed {
        return body.child(error.clone());
    }
    for hop in &chain.hops {
        body = body.child(hop.clone());
    }
    body.child(chain.resolved.clone())
}

pub(super) fn scan_action(
    panel: &MemoryPanel,
    id: &'static str,
    label: &'static str,
    command: Option<DebugCommand>,
    generation: Option<u64>,
    allowed: bool,
    cx: &mut Context<'_, MemoryPanel>,
) -> silvestris::controls::Button {
    let target = panel.input.target.clone();
    let enabled = command.is_some() && allowed;
    crate::lotus_window::small_button_helper(id, label, crate::lotus_window::Tone::Plain, enabled)
        .on_click(cx.listener(move |_, _, _, cx| {
            if enabled {
                if let (Some(target), Some(command)) = (&target, &command) {
                    match generation {
                        Some(generation) => cx.emit(InspectorIntent::Controller(Command::ScanAt {
                            target: target.clone(),
                            command: command.clone(),
                            generation,
                        })),
                        None => cx.emit(InspectorIntent::Debug {
                            target: target.clone(),
                            panel: Panel::Memory,
                            command: command.clone(),
                        }),
                    }
                }
            }
        }))
}

pub(super) fn matches_view(
    panel: &MemoryPanel,
    scan: &ScanView,
    cx: &mut Context<'_, MemoryPanel>,
) -> AnyElement {
    let matches = std::rc::Rc::new(scan.matches.clone());
    let weak = cx.entity().downgrade();
    let target = panel.input.target.clone();
    let matches_rc = matches.clone();
    silvestris::controls::table::virtual_table(
        "scan-matches",
        matches_rc.len(),
        move |range, _, cx| {
            let matches = matches_rc.clone();
            range
                .map(|index| {
                    let SearchMatch { address, value } = matches[index];
                    let (weak, _target_a, target_b) =
                        (weak.clone(), target.clone(), target.clone());
                    let weak_watch = weak.clone();
                    silvestris::controls::table::code_row(("scan-match", index), 30.0, cx)
                        .child(div().child(format!("0x{address:08x} · 0x{value:x}")))
                        .child(
                            crate::lotus_window::small_button_helper(
                                format!("scan-open-{index}"),
                                "Open",
                                crate::lotus_window::Tone::Plain,
                                true,
                            )
                            .on_click(move |_, _, cx| {
                                weak.update(cx, |panel, cx| {
                                    panel.jump_to(Some(address), cx);
                                })
                                .ok();
                            }),
                        )
                        .child(
                            crate::lotus_window::small_button_helper(
                                format!("scan-watch-{index}"),
                                "Watch",
                                crate::lotus_window::Tone::Plain,
                                true,
                            )
                            .on_click(move |_, _, cx| {
                                weak_watch
                                    .update(cx, |_panel, cx| {
                                        if let Some(target) = &target_b {
                                            cx.emit(InspectorIntent::SetWatchpoint {
                                                target: target.clone(),
                                                address,
                                            });
                                        }
                                    })
                                    .ok();
                            }),
                        )
                })
                .collect()
        },
    )
    .h(px((matches.len().clamp(1, 8) * 30) as f32))
    .flex_none()
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_controller::DebugAction;
    use std::sync::Arc;

    fn request(command: DebugCommand, data: &Value) -> DebugRequest {
        DebugRequest {
            id: 1,
            target: SessionTarget {
                id: "fixture".into(),
                created_unix_ms: 1,
                epoch: 1,
            },
            panel: Panel::Memory,
            action: Arc::new(DebugAction::Native(command)),
            operation: String::new(),
            status: DebugStatus::Finished {
                view: Arc::new(crate::inspection::Inspection::from_value(
                    data,
                    Panel::Memory,
                )),
                image: None,
            },
            requires_control: false,
        }
    }

    fn target() -> SessionTarget {
        SessionTarget {
            id: "fixture".into(),
            created_unix_ms: 1,
            epoch: 1,
        }
    }

    #[test]
    fn scan_view_reads_generation_matches_and_the_page_offset() {
        let history = vec![request(
            DebugCommand::ScanResults {
                offset: 256,
                limit: 256,
            },
            &serde_json::json!({
                "scan_generation": 7, "total": 900, "width": 4, "paused": true,
                "matches": [{"address": 4096, "value": 3}],
            }),
        )];
        let view = scan_view_model(&history, &target()).expect("a scan reply");
        assert_eq!(view.generation, 7);
        assert_eq!(view.total, 900);
        assert_eq!(view.offset, 256, "the page offset comes from the request");
        assert!(view.paused);
        assert_eq!(
            view.matches,
            vec![SearchMatch {
                address: 4096,
                value: 3
            }]
        );
    }

    #[test]
    fn a_failed_scan_names_its_error() {
        let mut failed = request(
            DebugCommand::Scan {
                address: 0,
                length: 256,
                width: 4,
                value: 0,
            },
            &serde_json::json!({}),
        );
        failed.status = DebugStatus::Failed {
            kind: std::io::ErrorKind::Other,
            message: "worker refused".into(),
        };
        let view = scan_view_model(&[failed], &target()).expect("a failed view");
        assert_eq!(view.failed.as_deref(), Some("worker refused"));
    }

    #[test]
    fn chain_view_formats_each_hop() {
        let history = vec![request(
            DebugCommand::PointerChain {
                base: 16,
                offsets: vec![0],
            },
            &serde_json::json!({
                "hops": [{"address": 16, "pointer": 32, "offset": 0}],
                "address": 32,
            }),
        )];
        let view = chain_view_model(&history, &target()).expect("a chain reply");
        assert_eq!(view.hops.len(), 1);
        assert!(
            view.resolved.contains("Resolved address"),
            "the resolved line names the address"
        );
    }
}
