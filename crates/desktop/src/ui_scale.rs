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
}
