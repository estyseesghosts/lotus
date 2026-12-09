//! Appearance editors, which are global regardless of the selected session.

use super::Context;
use silvestris::controls::{Segment, SegmentedControl};
use silvestris::preferences::{FormRow, FormRowLayout};

use super::SettingsWindow;

impl SettingsWindow {
    pub(super) fn appearance_rows(&self, cx: &mut Context<'_, Self>) -> Vec<FormRow> {
        use silvestris::{Appearance, ThemeFamily, ThemeId};
        let id = self.preferences.read(cx).theme_id();
        let family_owner = self.preferences.clone();
        let appearance_owner = self.preferences.clone();
        let side = self.preferences.read(cx).ui().window_control_side;
        let side_sender = self.control_side.tx.clone();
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
                    family_owner.update(cx, |prefs, cx| {
                        let appearance = prefs.theme_id().appearance;
                        prefs.set_theme(cx, ThemeId::new(family, appearance));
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
                    appearance_owner.update(cx, |prefs, cx| {
                        let family = prefs.theme_id().family;
                        prefs.set_theme(cx, ThemeId::new(family, appearance));
                    });
                }),
            )
            .id("appearance-mode"),
            FormRow::new(
                "Window controls",
                silvestris::prefs::WindowControlsSetting::new(side, move |side| {
                    if side_sender.send(side).is_err() {
                        tracing::debug!("window controls receiver is gone");
                    }
                }),
            )
            .layout(FormRowLayout::Compact)
            .id("appearance-window-controls"),
        ]
    }
}
