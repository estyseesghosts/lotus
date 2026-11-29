//! Silvestris adapter for the desktop.
use gpui::App;

/// Register bundled fonts and install the shared theme before the first window.
pub fn initialize(initial_theme: Option<silvestris::ThemeId>, cx: &mut App) -> Result<(), String> {
    let store = crate::preferences::Store::load(crate::preferences::default_path());
    let theme = initial_theme.unwrap_or_else(|| store.ui.theme_id());
    silvestris::init(silvestris::ThemePreference::explicit(theme), cx)
        .map_err(|error| format!("{error:#}"))?;
    // The side is a consumer preference, not part of the theme: reapply it
    // after init so a saved Geist choice survives restarts and Aqua intervals.
    silvestris::theme::set_window_control_side(store.ui.window_control_side, cx);
    Ok(())
}

pub fn parse_theme(value: &str) -> Option<silvestris::ThemeId> {
    match value {
        "aqua-light" => Some(silvestris::ThemeId::AQUA_LIGHT),
        "aqua-dark" => Some(silvestris::ThemeId::AQUA_DARK),
        "geist-light" => Some(silvestris::ThemeId::GEIST_LIGHT),
        "geist-dark" => Some(silvestris::ThemeId::GEIST_DARK),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn theme_arguments_are_explicit() {
        let args = ["aqua-light", "aqua-dark", "geist-light", "geist-dark"];
        for (arg, expected) in args.into_iter().zip(silvestris::ThemeId::ALL) {
            assert_eq!(super::parse_theme(arg), Some(expected));
        }
        assert_eq!(super::parse_theme("unknown"), None);
    }
}
