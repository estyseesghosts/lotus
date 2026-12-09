//! Appearance editors, which are global regardless of the selected session.

use gpui::{App, AppContext, Entity};
use silvestris::controls::{Segment, SegmentedControl};
use silvestris::core::presentation::WindowControlSide;
use silvestris::preferences::{FormRow, FormRowLayout};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::desktop_preferences::DesktopPreferences;

/// Apply and persist one scale edit from the Settings section. The section
/// owns no copy: this is the consumer half of its change callback.
pub(super) fn persist_scale(
    scale: silvestris::core::scale_preferences::ScalePreferences,
    cx: &mut App,
) {
    silvestris::scaling::set_preferences(scale, cx);
    if let Some(preferences) = crate::desktop_preferences::get(cx) {
        preferences.update(cx, |prefs, cx| {
            prefs.mutate(cx, |store| store.ui.scale = scale);
        });
    }
    if let Some(registry) = silvestris::command::application_registry(cx) {
        silvestris::scale_commands::refresh(&registry, cx);
    }
}

/// The retained scale section, reading the runtime scale every frame.
pub(super) fn scale_section(
    window: &mut gpui::Window,
    cx: &mut App,
) -> Entity<silvestris::preferences::ScaleSection> {
    cx.new(|cx| silvestris::preferences::ScaleSection::new(window, cx).on_change(persist_scale))
}

/// Bridge from the window-controls setting callback to the preferences entity.
pub(super) struct ControlSideBridge {
    pub(super) tx: UnboundedSender<WindowControlSide>,
    pub(super) rx: UnboundedReceiver<WindowControlSide>,
}

impl ControlSideBridge {
    pub(super) fn new() -> Self {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        Self { tx, rx }
    }

    pub(super) fn drain(&mut self, preferences: &Entity<DesktopPreferences>, cx: &mut App) {
        while let Ok(side) = self.rx.try_recv() {
            self.apply(side, preferences, cx);
        }
    }

    pub(super) fn apply(
        &self,
        side: WindowControlSide,
        preferences: &Entity<DesktopPreferences>,
        cx: &mut App,
    ) {
        preferences.update(cx, |prefs, cx| prefs.set_window_control_side(cx, side));
    }

    pub(super) fn appearance_rows(
        &self,
        preferences: &Entity<DesktopPreferences>,
        cx: &mut App,
    ) -> Vec<FormRow> {
        use silvestris::{Appearance, ThemeFamily, ThemeId};
        let id = preferences.read(cx).theme_id();
        let family_owner = preferences.clone();
        let appearance_owner = preferences.clone();
        let side = preferences.read(cx).ui().window_control_side;
        let side_sender = self.tx.clone();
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
