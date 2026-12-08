//! GPU draw comparison controls and saved-texture previews.

use gpui::{div, px, Context, Div, ParentElement, Styled};

use super::inspector_pane::InspectorPane;
use crate::desktop_controller::Command;
use crate::inspection::{self, Panel, SessionTarget};
use crate::inspector::inspector_intent::InspectorIntent;
use crate::lotus_window::Tone;
use crate::theme;

pub(super) fn render_draw_comparison_controls(
    pane: &InspectorPane,
    target: &SessionTarget,
    current: Option<&inspection::DrawArtifact>,
    cx: &mut Context<'_, InspectorPane>,
) -> Option<Div> {
    let baseline = pane
        .inspector_state
        .panel(target, Panel::Gpu)
        .and_then(|state| state.draw_a.as_ref());
    if baseline.is_none() && current.is_none() {
        return None;
    }
    let palette = theme::palette(cx);
    let mut bar = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_1()
        .px_2()
        .py_1()
        .text_size(px(palette.small_size))
        .child(baseline.map_or_else(
            || "Compare captured draws".into(),
            |a| format!("A · draw {}", a.draw),
        ));
    if let Some(a) = baseline {
        let a = a.clone();
        bar = bar.child(
            crate::lotus_window::small_button_helper("clear-draw-a", "Clear A", Tone::Plain, true)
                .on_click(cx.listener(move |pane, _, _, cx| {
                    if pane.input.target.as_ref() == Some(&a.target) {
                        pane.inspector_state.panel_mut(&a.target, Panel::Gpu).draw_a = None;
                        cx.notify();
                    }
                })),
        );
    }
    if let Some(b) = current.filter(|b| baseline.is_none_or(|a| a.draw != b.draw)) {
        let selected = b.clone();
        bar = bar.child(format!("Selected · draw {}", b.draw));
        bar = bar.child(
            crate::lotus_window::small_button_helper("set-draw-a", "Set as A", Tone::Plain, true)
                .on_click(cx.listener(move |pane, _, _, cx| {
                    if pane.input.target.as_ref() == Some(&selected.target) {
                        pane.inspector_state
                            .panel_mut(&selected.target, Panel::Gpu)
                            .draw_a = Some(selected.clone());
                        cx.notify();
                    }
                })),
        );
        if let Some(a) = baseline {
            let (a, b) = (a.clone(), b.clone());
            bar = bar.child(
                crate::lotus_window::small_button_helper(
                    "compare-draws",
                    "Compare as B",
                    Tone::Primary,
                    true,
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(InspectorIntent::Controller(Command::CompareGpuDraws {
                        a: a.clone(),
                        b: b.clone(),
                    }));
                })),
            );
        }
    }
    Some(bar)
}

pub(super) fn render_saved_textures(
    _pane: &InspectorPane,
    capture: &inspection::Inspection,
    cx: &mut Context<'_, InspectorPane>,
) -> Option<Div> {
    let draw = capture.draw_artifact.as_ref()?;
    if capture.draw_textures.is_empty() {
        return None;
    }
    let palette = theme::palette(cx);
    let mut rows = div().px_2().py_1().text_size(px(palette.small_size));
    for texture in &capture.draw_textures {
        let mut row = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(texture.label.clone());
        if let Some(reason) = &texture.unavailable {
            row = row.child(div().text_color(palette.text_muted).child(reason.clone()));
        } else {
            let draw = draw.clone();
            let resource = texture.index;
            rows = rows.child(
                row.child(
                    crate::lotus_window::small_button_helper(
                        format!("preview-saved-texture-{resource}"),
                        "Preview",
                        Tone::Plain,
                        true,
                    )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(InspectorIntent::Controller(Command::PreviewGpuTexture {
                            draw: draw.clone(),
                            resource,
                        }));
                    })),
                ),
            );
            continue;
        }
        rows = rows.child(row);
    }
    Some(rows)
}
