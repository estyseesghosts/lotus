//! Memory scan and pointer-chain forms. Pure command builders plus a pure
//! view model over the panel history; rendering lives in `memory_panel`.

use gpui::App;
use lotus_protocol::debug::DebugCommand as D;
use lotus_protocol::debug::ScanMode;
use serde_json::Value;

use crate::desktop_controller::{DebugRequest, DebugStatus};
use crate::inspection::{Panel, SessionTarget};
use crate::lotus_window::breakpoints::Input;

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

    pub(crate) fn scan(&self, cx: &App) -> Result<D, String> {
        let width = self.width.number("Width", cx)?;
        if !matches!(width, 1 | 2 | 4 | 8) {
            return Err("Use a width of 1, 2, 4 or 8 bytes".into());
        }
        let command = D::Scan {
            address: self.address.number("Address", cx)?,
            length: self.length.number("Length", cx)?,
            width,
            value: Self::value(&self.value, width, cx)?,
        };
        command.validate().map_err(str::to_owned)?;
        Ok(command)
    }

    pub(crate) fn narrow(&self, mode: ScanMode, width: u32, cx: &App) -> Result<D, String> {
        let command = D::ScanNarrow {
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

    pub(crate) fn chain(&self, cx: &App) -> Result<D, String> {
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
        let command = D::PointerChain {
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
    pub(crate) matches: Vec<(u32, u64)>,
    pub(crate) failed: Option<String>,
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
            Some(D::Scan { .. } | D::ScanNarrow { .. } | D::ScanResults { .. })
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
        Some(D::ScanResults { offset, .. }) => u64::from(*offset),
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
                        Some((
                            u32::try_from(row["address"].as_u64()?).ok()?,
                            row["value"].as_u64()?,
                        ))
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
    let request = history_for(history, target)
        .find(|request| matches!(request.native_command(), Some(D::PointerChain { .. })))?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_controller::DebugAction;
    use std::sync::Arc;

    fn request(command: D, data: Value) -> DebugRequest {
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
                    &data,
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
            D::ScanResults {
                offset: 256,
                limit: 256,
            },
            serde_json::json!({
                "scan_generation": 7, "total": 900, "width": 4, "paused": true,
                "matches": [{"address": 4096, "value": 3}],
            }),
        )];
        let view = scan_view_model(&history, &target()).expect("a scan reply");
        assert_eq!(view.generation, 7);
        assert_eq!(view.total, 900);
        assert_eq!(view.offset, 256, "the page offset comes from the request");
        assert!(view.paused);
        assert_eq!(view.matches, vec![(4096, 3)]);
    }

    #[test]
    fn a_failed_scan_names_its_error() {
        let mut failed = request(
            D::Scan {
                address: 0,
                length: 256,
                width: 4,
                value: 0,
            },
            serde_json::json!({}),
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
            D::PointerChain {
                base: 16,
                offsets: vec![0],
            },
            serde_json::json!({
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
