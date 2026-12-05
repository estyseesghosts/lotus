//! Silvestris adapter for the desktop.
use gpui::App;

/// Open the application preferences, register bundled fonts, install the
/// shared theme and apply the saved interface scale before the first window.
pub fn initialize(initial_theme: Option<silvestris::ThemeId>, cx: &mut App) -> Result<(), String> {
    let preferences = crate::desktop_preferences::install(crate::preferences::default_path(), cx);
    let (theme, side, scale) = {
        let prefs = preferences.read(cx);
        let ui = prefs.ui();
        (
            initial_theme.unwrap_or_else(|| ui.theme_id()),
            ui.window_control_side,
            ui.scale,
        )
    };
    silvestris::init(silvestris::ThemePreference::explicit(theme), cx)
        .map_err(|error| format!("{error:#}"))?;
    // The side is a consumer preference, not part of the theme: reapply it
    // after init so a saved Geist choice survives restarts and Aqua intervals.
    silvestris::theme::set_window_control_side(side, cx);
    // Load once, before a window can render at the wrong size. Every later
    // window observes the framework's one runtime scale.
    silvestris::scaling::set_preferences(scale, cx);
    // Flush the newest document from every real Quit path, including the
    // Windows shared-host `QuitSharedHost` action that calls `cx.quit()`.
    cx.on_app_quit(|cx| {
        crate::desktop_preferences::flush_on_quit(cx);
        async {}
    })
    .detach();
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
