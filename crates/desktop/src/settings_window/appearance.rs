//! Appearance editors, which are global regardless of the selected session.

use super::Context;
use silvestris::controls::{Segment, SegmentedControl};
use silvestris::preferences::{FormRow, FormRowLayout};

use super::SettingsWindow;

impl SettingsWindow {
    pub(super) fn appearance_rows(&self, cx: &mut Context<Self>) -> Vec<FormRow> {
        use silvestris::{Appearance, ThemeFamily, ThemeId};
        let id = self
            .lotus
            .read_with(cx, |view, cx| view.ui_theme(cx))
            .unwrap_or(ThemeId::GEIST_DARK);
        let family_owner = self.lotus.clone();
        let appearance_owner = self.lotus.clone();
        let side = self
            .lotus
            .read_with(cx, |view, cx| view.window_control_side(cx))
            .unwrap_or_default();
        let side_sender = self.control_side_tx.clone();
        vec![
            FormRow::new(
                "Style",
                SegmentedControl::new(
                    "theme-family",
                    "Style",
                    vec![Segment::new("aqua", "Aqua"), Segment::new("geist", "Geist")],
                )
                .selected(if id.family == ThemeFamily::Aqua {
                    "aqua"
                } else {
                    "geist"
                })
                .on_select(move |id, _, cx| {
                    let family = match id.as_ref() {
                        "aqua" => ThemeFamily::Aqua,
                        "geist" => ThemeFamily::Geist,
                        _ => return,
                    };
                    let _ = family_owner.update(cx, |view, cx| {
                        view.set_ui_theme(ThemeId::new(family, view.ui_theme(cx).appearance), cx)
                    });
                }),
            )
            .id("appearance-style"),
            FormRow::new(
                "Appearance",
                SegmentedControl::new(
                    "theme-appearance",
                    "Appearance",
                    vec![Segment::new("light", "Light"), Segment::new("dark", "Dark")],
                )
                .selected(if id.appearance == Appearance::Light {
                    "light"
                } else {
                    "dark"
                })
                .on_select(move |id, _, cx| {
                    let appearance = match id.as_ref() {
                        "light" => Appearance::Light,
                        "dark" => Appearance::Dark,
                        _ => return,
                    };
                    let _ = appearance_owner.update(cx, |view, cx| {
                        view.set_ui_theme(ThemeId::new(view.ui_theme(cx).family, appearance), cx)
                    });
                }),
            )
            .id("appearance-mode"),
            FormRow::new(
                "Window controls",
                silvestris::prefs::WindowControlsSetting::new(side, move |side| {
                    let _ = side_sender.send(side);
                }),
            )
            .layout(FormRowLayout::Compact)
            .id("appearance-window-controls"),
        ]
    }
}
