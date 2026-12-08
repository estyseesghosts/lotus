//! Status values for the window-wide bottom bar. Computation of session,
//! host, telemetry and MCP state remains Lotus-owned; Silvestris owns bar
//! height, truncation, alignment and resize-grip clearance.
use super::{gauges, theme, LotusWindow, McpLink};
use gpui::{Context, Window};
use silvestris::bottom_bar::{BottomBar, BottomBarItem, BottomBarStatus};

/// Build the compact status strip for one main window.
pub(super) fn status(view: &LotusWindow, cx: &mut Context<'_, LotusWindow>) -> BottomBar {
    let mcp = match view.mcp {
        McpLink::Attached => "MCP attached",
        McpLink::Shared => "Shared MCP ready",
        McpLink::Closed => "MCP disconnected",
        McpLink::Off => "MCP off",
    };
    let host = if view.controller.is_none() {
        "No host connected"
    } else if view.control {
        "Control enabled"
    } else {
        "Read-only host"
    };
    let palette = theme::palette(cx);
    let session = view
        .focused_summary(cx)
        .filter(|summary| summary.info.asset.is_some());
    let figures: Vec<String> = session
        .as_ref()
        .map(|summary| {
            gauges::gauges(palette, &summary.telemetry)
                .into_iter()
                .take(3)
                .map(|gauge| format!("{}: {}", gauge.label, gauge.value))
                .collect()
        })
        .unwrap_or_default();

    let mut items = vec![
        BottomBarItem::status(BottomBarStatus::new(
            "status-sessions",
            format!(
                "{} session{}",
                view.sessions.len(),
                if view.sessions.len() == 1 { "" } else { "s" }
            ),
        )),
        BottomBarItem::status(BottomBarStatus::new("status-host", host)),
    ];
    for (index, figure) in figures.into_iter().enumerate() {
        items.push(BottomBarItem::status(BottomBarStatus::new(
            format!("status-gauge-{index}"),
            figure,
        )));
    }
    items.push(BottomBarItem::status(BottomBarStatus::new(
        "status-mcp",
        mcp,
    )));
    if session.is_some() {
        let owner = cx.entity().downgrade();
        items.push(BottomBarItem::status(
            BottomBarStatus::new(
                "telemetry-details",
                if view.gauges_expanded {
                    "Hide details"
                } else {
                    "Details"
                },
            )
            .help("Show or hide session telemetry")
            .on_activate(move |_: &mut Window, cx: &mut gpui::App| {
                let _ = owner.update(cx, |view, cx| {
                    view.gauges_expanded = !view.gauges_expanded;
                    cx.notify();
                });
            }),
        ));
    }
    BottomBar::new("lotus-status", "Lotus status", items)
}
