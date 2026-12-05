//! Scale authored Lotus measurements at their owners.
//!
//! Interface lengths (gaps, paddings, control sizes) follow the UI percentage;
//! explicit glyph sizes and absolute line heights follow the font percentage.
//! Measured window and pointer coordinates never pass through here. The
//! rollback renderer has one baseline scale, so both helpers are identity.
use gpui::{px, App, Pixels};

pub(crate) fn ui_length(value: f32, cx: &App) -> f32 {
    #[cfg(feature = "silvestris-ui")]
    {
        silvestris::scaling::effective(cx).ui_length(value)
    }
    #[cfg(not(feature = "silvestris-ui"))]
    {
        let _ = cx;
        value
    }
}

pub(crate) fn ui_px(value: f32, cx: &App) -> Pixels {
    px(ui_length(value, cx))
}

/// A measured logical length back to the baseline units a preference stores.
pub(crate) fn baseline_length(value: f32, cx: &App) -> f32 {
    #[cfg(feature = "silvestris-ui")]
    {
        silvestris::scaling::effective(cx).baseline_length(value)
    }
    #[cfg(not(feature = "silvestris-ui"))]
    {
        let _ = cx;
        value
    }
}

pub(crate) fn font_length(value: f32, cx: &App) -> f32 {
    #[cfg(feature = "silvestris-ui")]
    {
        silvestris::scaling::effective(cx).font_length(value)
    }
    #[cfg(not(feature = "silvestris-ui"))]
    {
        let _ = cx;
        value
    }
}

pub(crate) fn font_px(value: f32, cx: &App) -> Pixels {
    px(font_length(value, cx))
}

#[cfg(all(test, feature = "silvestris-ui"))]
mod tests {
    use super::*;
    use silvestris::core::scale_preferences::{ScalePercent, ScalePreferences};

    #[test]
    fn interface_and_font_lengths_resolve_independently() {
        let app = gpui::TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
                cx,
            );
            let scale = ScalePreferences::default()
                .with_ui_percent(ScalePercent::try_from(150).unwrap())
                .with_font_percent(ScalePercent::try_from(100).unwrap());
            silvestris::scaling::set_preferences(scale, cx);
            assert_eq!(ui_length(24.0, cx), 36.0);
            assert_eq!(font_length(13.0, cx), 13.0);
            assert_eq!(ui_px(12.0, cx), px(18.0));
            assert_eq!(font_px(11.0, cx), px(11.0));
        });
    }

    /// Independent extremes resolve on separate axes: UI 75 with font 200 and
    /// UI 200 with font 75 must not average, clamp or fall back to one value.
    #[test]
    fn independent_extremes_never_share_one_multiplier() {
        let app = gpui::TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
                cx,
            );
            let percent = |value| ScalePercent::try_from(value).unwrap();
            for (ui, font, authored, glyph) in [(75, 200, 18.0, 26.0), (200, 75, 48.0, 9.75)] {
                let scale = ScalePreferences::default()
                    .with_ui_percent(percent(ui))
                    .with_font_percent(percent(font));
                silvestris::scaling::set_preferences(scale, cx);
                assert_eq!(ui_length(24.0, cx), authored, "UI {ui}%");
                assert_eq!(font_length(13.0, cx), glyph, "font {font}%");
                assert_eq!(silvestris::scaling::effective(cx).ui_length(24.0), authored);
            }
        });
    }

    /// UI 150% and font 100% on a 1.25 device scale: authored geometry follows
    /// the interface, glyph size follows the font, and the guest-touch
    /// transform still maps the displayed rectangle to 320x240 guest pixels.
    /// Device scale belongs to the pointer, not to either preference.
    #[test]
    fn a_125_device_scale_does_not_compound_interface_or_guest_geometry() {
        use crate::screen_geometry::TouchTransform;

        let app = gpui::TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
                cx,
            );
            let scale = ScalePreferences::default()
                .with_ui_percent(ScalePercent::try_from(150).unwrap())
                .with_font_percent(ScalePercent::try_from(100).unwrap());
            silvestris::scaling::set_preferences(scale, cx);
            assert_eq!(ui_length(24.0, cx), 36.0);
            assert_eq!(font_length(13.0, cx), 13.0);

            // The same logical rectangle the window draws, at DPI 1.25.
            let dpi = 1.25_f32;
            let transform = TouchTransform {
                left: 100.0,
                top: 50.0,
                width: 320.0,
                height: 240.0,
            };
            for (x, y) in [(0_u16, 0_u16), (319, 0), (0, 239), (319, 239), (160, 120)] {
                let host_x = (transform.left + f32::from(x) + 0.5) * dpi;
                let host_y = (transform.top + f32::from(y) + 0.5) * dpi;
                assert_eq!(transform.map_physical(host_x, host_y, dpi), Some((x, y)));
            }
        });
    }
}
