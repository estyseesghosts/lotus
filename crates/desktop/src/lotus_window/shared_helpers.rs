//! Window-free helpers shared across the shell: authored metrics, screen
//! arrangements, session-state colours and small controls. Nothing here
//! names `LotusWindow`; the root and panes call these with pushed facts.

use gpui::{div, px, AnyElement, App, Div, IntoElement, ParentElement, Rgba, SharedString, Styled};
use lotus_session::supervisor::SessionSummary;
use lotus_session::workspace;
use serde_json::Value;

use crate::desktop_controller::{McpLink, OpenTarget};
use crate::icons::{icon, Icon};
use crate::layout;
use crate::session_tree;
use crate::theme;

/// A modal Open result can arrive after a reset, stop or session replacement.
/// Re-resolve the intended target by id/creation/epoch and require that its
/// session is still active before dispatching Load. A panel opened with no
/// session target is a general content load and stays valid until the host
/// control check in the caller.
pub(crate) fn open_target_is_current(target: &OpenTarget, sessions: &[SessionSummary]) -> bool {
    match target {
        OpenTarget::New => true,
        OpenTarget::Existing(expected) => expected
            .resolve(sessions)
            .is_some_and(|summary| summary.telemetry.state.is_active()),
    }
}

pub(super) const SCREEN_GAP: f32 = 12.0;
pub(super) const CONTENT_PADDING: f32 = 24.0;
/// Session name, controller and layout controls above each tile of a split.
pub(super) const TILE_HEADER: f32 = 28.0;
/// Space between the two tiles of a split.
pub(super) const TILE_GAP: f32 = 12.0;
/// Width of a tile's gauge column on the outer edge of a left/right split (lotus#70).
pub(super) const GAUGE_COLUMN: f32 = 112.0;
/// Height of a tile's gauge row on the outer edge of a top/bottom split (lotus#70).
pub(super) const GAUGE_ROW: f32 = layout::PILL_HEIGHT + 2.0 * layout::PILL_GAP;
/// Space between a tile and its gauges.
pub(super) const GAUGE_GAP: f32 = 6.0;
/// Hit width of a pane divider, inside the pane's edge.
pub(super) const DIVIDER_WIDTH: f32 = 6.0;

/// Lotus-authored content measurements in logical pixels. Framework-owned
/// metrics (WindowFrame, Shell pane widths, toolbar, rem base) are resolved by
/// Silvestris and are not multiplied again here. Guest frame sizes, DPI and
/// measured pointer bounds stay in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Metrics {
    pub(crate) screen_gap: f32,
    pub(crate) content_padding: f32,
    pub(crate) tile_header: f32,
    pub(crate) tile_gap: f32,
    pub(crate) gauge_column: f32,
    pub(crate) gauge_row: f32,
    pub(crate) gauge_gap: f32,
    pub(crate) telemetry_details: f32,
    pub(crate) split_grip: f32,
    /// Authored small gap in compact rows (8 px baseline).
    pub(crate) gap: f32,
    /// Each expanded telemetry value's column (120 px baseline).
    pub(crate) detail_column: f32,
    pub(crate) text_regular: f32,
    pub(crate) text_small: f32,
    pub(crate) text_mini: f32,
    pub(crate) text_meta: f32,
    pub(crate) text_mono: f32,
}

impl Metrics {
    #[cfg(test)]
    pub(crate) fn baseline() -> Self {
        Self {
            screen_gap: SCREEN_GAP,
            content_padding: CONTENT_PADDING,
            tile_header: TILE_HEADER,
            tile_gap: TILE_GAP,
            gauge_column: GAUGE_COLUMN,
            gauge_row: GAUGE_ROW,
            gauge_gap: GAUGE_GAP,
            telemetry_details: 64.0,
            split_grip: 32.0,
            gap: 8.0,
            detail_column: 120.0,
            text_regular: 13.0,
            text_small: 11.0,
            text_mini: 10.0,
            text_meta: 11.0,
            text_mono: 12.0,
        }
    }

    pub(crate) fn resolve(cx: &App) -> Self {
        use silvestris::ActiveTheme;
        let scale = silvestris::scaling::effective(cx);
        let type_ = &cx.theme().type_;
        Self {
            screen_gap: scale.ui_length(SCREEN_GAP),
            content_padding: scale.ui_length(CONTENT_PADDING),
            tile_header: scale.ui_length(TILE_HEADER),
            tile_gap: scale.ui_length(TILE_GAP),
            gauge_column: scale.ui_length(GAUGE_COLUMN),
            gauge_row: scale.ui_length(GAUGE_ROW),
            gauge_gap: scale.ui_length(GAUGE_GAP),
            telemetry_details: scale.ui_length(super::shared_shell::TELEMETRY_DETAILS_HEIGHT),
            split_grip: scale.ui_length(32.0),
            gap: scale.ui_length(8.0),
            detail_column: scale.ui_length(120.0),
            text_regular: scale.font_length(type_.size_regular),
            text_small: scale.font_length(type_.size_small),
            text_mini: scale.font_length(type_.size_mini),
            text_meta: scale.font_length(type_.size_metadata),
            text_mono: scale.font_length(type_.size_mono),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScreenLayout {
    Stacked,
    SideBySide,
}

impl ScreenLayout {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Stacked => "Stacked",
            Self::SideBySide => "Side by side",
        }
    }
    pub(crate) fn icon(self) -> Icon {
        match self {
            Self::Stacked => Icon::Stacked,
            Self::SideBySide => Icon::SideBySide,
        }
    }
    pub(crate) fn other(self) -> Self {
        match self {
            Self::Stacked => Self::SideBySide,
            Self::SideBySide => Self::Stacked,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Primary,
    Plain,
    Danger,
}

pub(crate) fn tile_message(_: theme::Palette, text: &'static str) -> AnyElement {
    silvestris::controls::Notice::new(text, "").into_any_element()
}

pub(crate) fn gauge_edge(vertical: bool, metrics: Metrics) -> f32 {
    metrics.gauge_gap
        + if vertical {
            metrics.gauge_row
        } else {
            metrics.gauge_column
        }
}

pub(crate) fn fit_scale(layout: ScreenLayout, width: f32, height: f32, metrics: Metrics) -> f32 {
    // Zero and non-finite content has no drawable or touchable console. Positive
    // space is never floored: a small console may clip rather than lie about
    // the pixels it covers.
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return 0.0;
    }
    let (needed_width, needed_height) = match layout {
        ScreenLayout::Stacked => (400.0, 480.0),
        ScreenLayout::SideBySide => (720.0, 240.0),
    };
    let gap_width = if layout == ScreenLayout::SideBySide {
        metrics.screen_gap
    } else {
        0.0
    };
    let gap_height = if layout == ScreenLayout::Stacked {
        metrics.screen_gap
    } else {
        0.0
    };
    let scale = ((width - gap_width) / needed_width).min((height - gap_height) / needed_height);
    if scale.is_finite() {
        scale.max(0.0)
    } else {
        0.0
    }
}

/// A controller shown in a tile's gauges.
pub(crate) fn state_name(summary: &SessionSummary) -> &'static str {
    session_tree::session_status(summary)
}

/// The wire spelling of a committed or painted screen arrangement.
pub(crate) fn screens_name(screens: workspace::ScreenLayout) -> &'static str {
    match screens {
        workspace::ScreenLayout::Auto => "auto",
        workspace::ScreenLayout::Stacked => "stacked",
        workspace::ScreenLayout::SideBySide => "side_by_side",
    }
}

pub(crate) fn state_colour(theme: theme::Palette, summary: &SessionSummary) -> Rgba {
    match state_name(summary) {
        "running" => theme.success,
        "paused" => theme.warning,
        "crashed" => theme.error,
        _ => theme.text_muted,
    }
}

/// Square dot for primaries, round for secondaries: shape, not only colour.
pub(crate) fn state_dot(
    theme: theme::Palette,
    summary: &SessionSummary,
    primary: bool,
    cx: &App,
) -> impl IntoElement {
    div()
        .flex_none()
        .size(crate::ui_scale::ui_px(8.0, cx))
        .rounded(crate::ui_scale::ui_px(if primary { 2.0 } else { 4.0 }, cx))
        .bg(state_colour(theme, summary))
}

pub(crate) fn section_label(
    theme: theme::Palette,
    text: &'static str,
    cx: &App,
) -> impl IntoElement {
    div()
        .text_size(crate::ui_scale::font_px(10.5, cx))
        .font_weight(theme.medium_weight)
        .text_color(theme.text_muted)
        .child(text)
}

pub(crate) fn icon_button(
    id: impl Into<SharedString>,
    glyph: Icon,
    description: impl Into<SharedString>,
) -> silvestris::controls::Button {
    let description = description.into();
    silvestris::controls::Button::new(id.into(), description.clone())
        .style(silvestris::controls::ButtonStyle::Gradient)
        .icon(move |ink| icon(glyph, 12.0, ink))
        .tooltip(description)
}

pub(crate) fn screen_frame(theme: theme::Palette, width: f32, height: f32) -> Div {
    div()
        .relative()
        .flex_none()
        .w(px(width))
        .h(px(height))
        .bg(theme.canvas)
        .border_1()
        .border_color(theme.border)
}

pub(crate) fn hex_string(value: &Value) -> String {
    value
        .as_u64()
        .map(|value| format!("{value:08x}"))
        .unwrap_or_else(|| "—".to_string())
}

/// MCP transport is chosen when the desktop starts.
pub(crate) fn mcp_line(link: McpLink) -> &'static str {
    match link {
        McpLink::Shared => "Local MCP clients share this window and its workers. Close minimizes the window; the host keeps serving. Use Quit Lotus or press Ctrl+Shift+Q to stop the host.",
        McpLink::Attached => "MCP is serving this window over stdio; a client is attached.",
        McpLink::Closed => {
            "MCP stopped: the stdio client disconnected or the transport failed. Restart Lotus to serve it again."
        }
        McpLink::Off => {
            "MCP is off in this window. Start lotus-desktop --mcp host.json              (launch.ps1 -Mode WindowedMCP) to serve it over stdio; there is no network port."
        }
    }
}
