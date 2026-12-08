//! The window status model: error banner state, MCP link state and the
//! bottom status bar. Plain data owned by the composition root; host
//! facts arrive as `&HostView` and the focused session as a borrow, so
//! this module never names `LotusWindow`.

use std::sync::Arc;

use gpui::{App, Div, Stateful};
use lotus_session::supervisor::SessionSummary;
use silvestris::bottom_bar::{BottomBar, BottomBarItem, BottomBarStatus};

use super::host_view::HostView;
use crate::desktop_controller::{McpLink, Update};
use crate::{gauges, theme};

/// Status and error state for one window.
#[derive(Default)]
pub(crate) struct StatusModel {
    pub(crate) error: String,
    dismissed_error: String,
    pub(crate) mcp: McpLink,
    pub(crate) pending: usize,
    pub(crate) waiting: Vec<String>,
    pub(crate) artifacts: Option<lotus_session::artifacts::Usage>,
    pub(crate) gauges_expanded: bool,
    startup_error: String,
}

impl StatusModel {
    /// A failed start has no controller to publish over; show its cause
    /// in the same banner slot controller errors use.
    pub(crate) fn new(startup_error: String) -> Self {
        Self {
            error: startup_error.clone(),
            startup_error,
            ..Self::default()
        }
    }

    /// Copy the status fields of one poll. A dismissed error stays
    /// dismissed until a distinct error replaces it.
    pub(crate) fn apply(&mut self, update: &Update) {
        self.mcp = update.mcp;
        self.pending = update.pending;
        self.waiting.clone_from(&update.waiting);
        self.artifacts.clone_from(&update.artifacts);
        if update.error != self.error {
            self.error = update.error.clone();
        }
    }

    /// Replace the current error (local refusals and controller errors).
    pub(crate) fn report_error(&mut self, message: String) {
        self.error = message;
    }

    /// Dismiss the current error; the same text stays hidden.
    pub(crate) fn dismiss_error(&mut self) {
        self.dismissed_error = self.error.clone();
    }

    /// The error the banner should show, if any.
    pub(crate) fn visible_error(&self) -> Option<&str> {
        if self.error.is_empty() || self.error == self.dismissed_error {
            None
        } else {
            Some(&self.error)
        }
    }

    /// Cause when the controller failed to start; empty when it started.
    pub(crate) fn startup_error(&self) -> &str {
        &self.startup_error
    }

    /// MCP state for Settings → MCP & Automation: transport and how to enable it.
    pub(crate) fn mcp_line(&self) -> &'static str {
        super::mcp_line(self.mcp)
    }

    /// The compact bottom bar: session count, host state, the focused
    /// session's figures and the MCP link. `toggle_details` flips the
    /// telemetry panel for the focused session.
    pub(crate) fn render(
        &self,
        host: &HostView,
        focused: Option<&SessionSummary>,
        toggle_details: Arc<dyn Fn(&mut App) + Send + Sync>,
        cx: &App,
    ) -> BottomBar {
        let mcp = match self.mcp {
            McpLink::Attached => "MCP attached",
            McpLink::Shared => "Shared MCP ready",
            McpLink::Closed => "MCP disconnected",
            McpLink::Off => "MCP off",
        };
        let host_label = if !host.connected {
            "No host connected"
        } else if host.control {
            "Control enabled"
        } else {
            "Read-only host"
        };
        let palette = theme::palette(cx);
        let figures: Vec<String> = focused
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
                    host.sessions.len(),
                    if host.sessions.len() == 1 { "" } else { "s" }
                ),
            )),
            BottomBarItem::status(BottomBarStatus::new("status-host", host_label)),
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
        if focused.is_some() {
            items.push(BottomBarItem::status(
                BottomBarStatus::new(
                    "telemetry-details",
                    if self.gauges_expanded {
                        "Hide details"
                    } else {
                        "Details"
                    },
                )
                .help("Show or hide session telemetry")
                .on_activate(move |_: &mut gpui::Window, cx: &mut App| {
                    toggle_details(cx);
                }),
            ));
        }
        BottomBar::new("lotus-status", "Lotus status", items)
    }
}

/// One telemetry value in a console's detail panel.
pub(crate) fn status_value(index: usize, gauge: gauges::Gauge, cx: &App) -> Stateful<Div> {
    silvestris::controls::status::value(
        (gauge.label, index),
        gauge.label,
        gauge.value,
        gauge.detail,
        gauge.colour,
        cx,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_error_is_visible_until_dismissed() {
        let mut status = StatusModel::new("no host".into());
        assert_eq!(status.visible_error(), Some("no host"));
        assert_eq!(status.startup_error(), "no host");
        status.dismiss_error();
        assert_eq!(status.visible_error(), None);
    }

    #[test]
    fn distinct_error_reappears_after_dismiss() {
        let mut status = StatusModel::default();
        status.report_error("first".into());
        status.dismiss_error();
        assert_eq!(status.visible_error(), None);
        status.report_error("second".into());
        assert_eq!(status.visible_error(), Some("second"));
    }

    #[test]
    fn apply_copies_update_status_fields() {
        let mut status = StatusModel::default();
        let update = Update {
            mcp: McpLink::Attached,
            pending: 3,
            waiting: vec!["worker".into()],
            error: "boom".into(),
            ..Update::default()
        };
        status.apply(&update);
        assert_eq!(status.mcp, McpLink::Attached);
        assert_eq!(status.pending, 3);
        assert_eq!(status.waiting, ["worker"]);
        assert_eq!(status.visible_error(), Some("boom"));
        // Re-applying the same poll does not resurrect a dismissed error.
        status.dismiss_error();
        status.apply(&update);
        assert_eq!(status.visible_error(), None);
    }
}
