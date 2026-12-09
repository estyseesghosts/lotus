//! Silvestris adapter for the desktop.
use gpui::App;

/// Open the application preferences, register bundled fonts, install the
/// shared theme and apply the saved interface scale before the first window.
pub fn initialize(initial_theme: Option<silvestris::ThemeId>, cx: &mut App) -> Result<(), String> {
    initialize_with(
        crate::preferences::platform_default_path(),
        initial_theme,
        cx,
    )
}

/// [`initialize`] against an explicit document location; tests use it to
/// prove the saved scale is applied before a window opens.
pub fn initialize_with(
    path: Option<std::path::PathBuf>,
    initial_theme: Option<silvestris::ThemeId>,
    cx: &mut App,
) -> Result<(), String> {
    let preferences = crate::desktop_preferences::install(path, cx);
    let (theme, side, scale) = {
        let prefs = preferences.read(cx);
        let ui = prefs.ui();
        (
            startup_theme(initial_theme, ui.theme_id()),
            ui.window_control_side,
            ui.scale,
        )
    };
    silvestris::init(silvestris::ThemePreference::explicit(theme), cx)
        .map_err(|error| format!("{error:#}"))?;
    apply_saved(side, scale, cx);
    // Guard for quit paths that bypass the coordinator (E2.5): the
    // Shutdown sequence flushes preferences as its first step.
    cx.on_app_quit(|cx| {
        // Guard only (E2.5): the coordinator path flushes as its step 1.
        // If quit reached us without it, flush synchronously and say so;
        // never try to stop workers from here.
        match cx.try_global::<crate::shutdown::ShutdownGlobal>() {
            Some(global) if global.0.borrow().is_done() => {}
            Some(global) => {
                tracing::warn!(
                    "quit bypassed the quit coordinator at phase {:?}; flushing preferences synchronously",
                    global.0.borrow().phase()
                );
                crate::desktop_preferences::flush_on_quit(cx);
            }
            None => crate::desktop_preferences::flush_on_quit(cx),
        }
        async {}
    })
    .detach();
    Ok(())
}

/// A command-line theme is an explicit choice for this run; otherwise the
/// saved theme family and appearance are the start-up theme.
fn startup_theme(
    initial: Option<silvestris::ThemeId>,
    saved: silvestris::ThemeId,
) -> silvestris::ThemeId {
    initial.unwrap_or(saved)
}

/// Apply the saved consumer preferences after `silvestris::init`. The side is
/// not part of the theme, and the scale must be set before the first window so
/// every later window observes the framework's one runtime scale.
fn apply_saved(
    side: silvestris::core::presentation::WindowControlSide,
    scale: silvestris::core::scale_preferences::ScalePreferences,
    cx: &mut App,
) {
    silvestris::theme::set_window_control_side(side, cx);
    silvestris::scaling::set_preferences(scale, cx);
}

/// Parse a theme name into a theme ID.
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
    use silvestris::core::scale_preferences::{FontScaleMode, ScalePercent};

    #[test]
    fn theme_arguments_are_explicit() {
        let args = ["aqua-light", "aqua-dark", "geist-light", "geist-dark"];
        for (arg, expected) in args.into_iter().zip(silvestris::ThemeId::ALL) {
            assert_eq!(super::parse_theme(arg), Some(expected));
        }
        assert_eq!(super::parse_theme("unknown"), None);
    }

    /// A CLI theme is an explicit override; without one the saved family and
    /// appearance are used.
    #[test]
    fn a_cli_theme_wins_and_the_saved_theme_is_the_default() {
        use silvestris::ThemeId;
        assert_eq!(
            super::startup_theme(Some(ThemeId::AQUA_LIGHT), ThemeId::GEIST_DARK),
            ThemeId::AQUA_LIGHT
        );
        assert_eq!(
            super::startup_theme(None, ThemeId::GEIST_DARK),
            ThemeId::GEIST_DARK
        );
    }

    /// Start-up applies the saved linked and independent percentages before
    /// any window can open, and records them in the one preferences entity.
    #[test]
    fn saved_scale_is_applied_before_a_window_opens() {
        let path =
            std::env::temp_dir().join(format!("lotus-init-scale-{}.json", std::process::id()));
        std::fs::write(
            &path,
            br#"{"silvestris":{"window_control_side":"Left","scale":{"ui_percent":150,"font":{"mode":"independent","percent":120}}}}"#,
        )
        .unwrap();
        let app = gpui::TestAppContext::single();
        app.update(|cx| {
            // The GPUI test harness has a no-op text system, so it cannot run
            // `silvestris::init`'s font registration. This exercises the same
            // post-init path production uses, against the same document.
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
                cx,
            );
            let preferences = crate::desktop_preferences::install(Some(path.clone()), cx);
            let (side, stored) = {
                let prefs = preferences.read(cx);
                (prefs.ui().window_control_side, prefs.ui().scale)
            };
            super::apply_saved(side, stored, cx);
            let scale = silvestris::scaling::preferences(cx);
            assert_eq!(scale.ui_percent(), ScalePercent::try_from(150).unwrap());
            assert_eq!(
                scale.font_mode(),
                FontScaleMode::Independent(ScalePercent::try_from(120).unwrap())
            );
            assert_eq!(
                scale.effective().font_percent(),
                ScalePercent::try_from(120).unwrap()
            );
            assert_eq!(
                silvestris::theme::window_control_side(cx),
                silvestris::core::presentation::WindowControlSide::Left,
                "the saved control side is applied with the scale"
            );
            let persisted = crate::desktop_preferences::get(cx)
                .unwrap()
                .read(cx)
                .ui()
                .scale;
            assert_eq!(persisted, scale);
        });
        crate::cleanup::remove_if_present(path).expect("remove the test file");
    }
}
