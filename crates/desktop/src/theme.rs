//! Lotus-owned semantic palette adapter. The default build resolves every
//! render from the active Silvestris theme; only the rollback renderer keeps a
//! fixed Lotus-owned palette.
#[cfg(not(feature = "silvestris-ui"))]
use gpui::rgb;
use gpui::{App, Rgba};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub canvas: Rgba,
    pub window: Rgba,
    /// Source-list surface.
    pub sidebar: Rgba,
    /// Inspector surface (`colors.inspector`); Aqua maps it to the window.
    pub inspector: Rgba,
    /// Document surface under the window chrome (`colors.content`).
    pub content: Rgba,
    /// Pointer-hover material for interactive rows and cells.
    pub action_hover: Rgba,
    /// Pressed or selected material for those rows.
    pub action_pressed: Rgba,
    /// Custom focus rings; Silvestris controls resolve their own.
    pub focus_ring: Rgba,
    pub border: Rgba,
    pub border_strong: Rgba,
    pub text: Rgba,
    pub text_secondary: Rgba,
    pub text_muted: Rgba,
    pub info: Rgba,
    pub success: Rgba,
    pub warning: Rgba,
    pub error: Rgba,
    pub primary_fill: Rgba,
    pub primary_text: Rgba,
    pub ui_size: f32,
    /// Small, mini and monospaced sizes resolved through the font scale, not
    /// the interface scale. Components use these instead of GPUI's fixed
    /// `text_xs`/`text_sm` defaults.
    pub small_size: f32,
    pub mini_size: f32,
    pub mono_size: f32,
    /// Gauge figure and its absolute line height.
    pub figure_size: f32,
    pub figure_line: f32,
    /// Resolved faces for headings, table headers and medium actions.
    pub heading_weight: gpui::FontWeight,
    pub workspace_heading_weight: gpui::FontWeight,
    pub table_header_weight: gpui::FontWeight,
    pub medium_weight: gpui::FontWeight,
    pub font: &'static str,
    pub mono: &'static str,
}

/// Fixed pre-adoption palette. The rollback renderer keeps this contract; it
/// is not a claim about the current Silvestris presentation.
#[cfg(not(feature = "silvestris-ui"))]
pub fn legacy() -> Palette {
    Palette {
        canvas: rgb(0x000000),
        window: rgb(0x000000),
        sidebar: rgb(0x1a1a1a),
        inspector: rgb(0x1a1a1a),
        content: rgb(0x1a1a1a),
        action_hover: rgb(0x1f1f1f),
        action_pressed: rgb(0x292929),
        focus_ring: rgb(0x0095ff),
        border: rgb(0x2e2e2e),
        border_strong: rgb(0x454545),
        text: rgb(0xededed),
        text_secondary: rgb(0xa1a1a1),
        text_muted: rgb(0x878787),
        info: rgb(0x0095ff),
        success: rgb(0x279447),
        warning: rgb(0xd99327),
        error: rgb(0xe34646),
        primary_fill: rgb(0xededed),
        primary_text: rgb(0x000000),
        ui_size: 14.,
        small_size: 11.,
        mini_size: 10.5,
        mono_size: 12.,
        figure_size: 20.,
        figure_line: 24.,
        heading_weight: gpui::FontWeight::BOLD,
        workspace_heading_weight: gpui::FontWeight::SEMIBOLD,
        table_header_weight: gpui::FontWeight::NORMAL,
        medium_weight: gpui::FontWeight::MEDIUM,
        font: "Segoe UI",
        mono: "Consolas",
    }
}

pub fn palette(cx: &App) -> Palette {
    #[cfg(not(feature = "silvestris-ui"))]
    {
        let _ = cx;
        legacy()
    }
    #[cfg(feature = "silvestris-ui")]
    {
        use silvestris::ActiveTheme;
        let mut palette = from_theme(cx.theme());
        let scale = silvestris::scaling::effective(cx);
        palette.ui_size = scale.font_length(palette.ui_size);
        palette.small_size = scale.font_length(palette.small_size);
        palette.mini_size = scale.font_length(palette.mini_size);
        palette.mono_size = scale.font_length(palette.mono_size);
        palette.figure_size = scale.font_length(palette.figure_size);
        palette.figure_line = scale.font_length(palette.figure_line);
        palette
    }
}

#[cfg(feature = "silvestris-ui")]
pub fn from_theme(theme: &silvestris::core::Theme) -> Palette {
    fn rgba(c: silvestris::core::color::Rgba8) -> Rgba {
        gpui::rgba(
            (u32::from(c.r) << 24)
                | (u32::from(c.g) << 16)
                | (u32::from(c.b) << 8)
                | u32::from(c.a),
        )
    }
    let colors = &theme.colors;
    Palette {
        canvas: rgba(colors.canvas),
        window: rgba(colors.window),
        sidebar: rgba(colors.sidebar),
        inspector: rgba(colors.inspector),
        content: rgba(colors.content),
        // Row hover uses the hover bevel's body, not a push button's face.
        action_hover: rgba(theme.controls.hover.upper.from),
        action_pressed: rgba(theme.controls.push.pressed.upper.from),
        focus_ring: rgba(colors.focus_ring),
        border: rgba(colors.divider),
        // A structural border is neutral; Aqua's pressed button edge is blue.
        border_strong: rgba(theme.controls.field.border),
        text: rgba(colors.text),
        text_secondary: rgba(colors.text_secondary),
        // Explanatory text is not disabled UI: retain readable secondary contrast.
        text_muted: rgba(colors.text_secondary),
        info: rgba(colors.info),
        success: rgba(colors.success),
        warning: rgba(colors.warning),
        error: rgba(colors.error),
        // Legacy flat actions need the body under the glyph, not the glossy
        // upper highlight (white text on Dark Aqua's highlight lacks contrast).
        primary_fill: rgba(theme.controls.push_default.lower.from),
        primary_text: rgba(theme.controls.push_default.text),
        ui_size: theme.type_.size_regular,
        small_size: theme.type_.size_small,
        mini_size: theme.type_.size_mini,
        mono_size: theme.type_.size_mono,
        figure_size: 20.,
        figure_line: 24.,
        heading_weight: silvestris::theme::heading_font_weight(theme),
        workspace_heading_weight: silvestris::theme::workspace_heading_font_weight(theme),
        table_header_weight: silvestris::theme::table_header_font_weight(theme),
        medium_weight: silvestris::theme::medium_font_weight(theme),
        font: theme.type_.ui,
        mono: theme.type_.mono,
    }
}

#[cfg(all(test, feature = "silvestris-ui"))]
mod tests {
    use super::*;
    fn luminance(c: Rgba) -> f32 {
        let linear = |v: f32| {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
    }
    fn contrast(a: Rgba, b: Rgba) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
    #[test]
    fn every_theme_takes_typography_directly_from_the_active_theme() {
        use silvestris::core::fonts::{GEIST_MONO, GEIST_SANS, INTER, SOURCE_CODE_PRO};
        for id in silvestris::ThemeId::ALL {
            let theme = silvestris::core::theme(id);
            let palette = from_theme(&theme);
            assert_eq!(palette.font, theme.type_.ui, "{id:?} UI font");
            assert_eq!(palette.mono, theme.type_.mono, "{id:?} mono font");
            assert_eq!(palette.ui_size, theme.type_.size_regular, "{id:?} UI size");
            let (ui, mono) = if id.family == silvestris::ThemeFamily::Geist {
                (GEIST_SANS, GEIST_MONO)
            } else {
                (INTER, SOURCE_CODE_PRO)
            };
            assert_eq!(palette.font, ui, "{id:?} must use its family's UI face");
            assert_eq!(palette.mono, mono, "{id:?} must use its family's mono");
        }
    }

    /// Every appearance must resolve a true 500 face from the pinned font
    /// table rather than letting the text system synthesise one. GPUI's test
    /// harness has a no-op text system, so actual family registration is
    /// covered by the live desktop launch; this checks the theme table.
    #[test]
    fn every_appearance_uses_a_true_medium_face() {
        for id in silvestris::ThemeId::ALL {
            let theme = silvestris::core::theme(id);
            assert!(
                silvestris::theme::medium_face_available(&theme),
                "{id:?} has no true medium face"
            );
            assert_eq!(
                silvestris::medium_font_weight(&theme),
                gpui::FontWeight::MEDIUM,
                "{id:?} medium role"
            );
            assert_eq!(
                theme.type_.size_regular,
                from_theme(&theme).ui_size,
                "{id:?} UI size"
            );
        }
    }

    /// The interactive states Lotus paints must remain distinguishable in both
    /// families and both appearances: hover and inactive selection use the
    /// hover material, active selection the pressed material, disabled text the
    /// muted role, and the focus ring its own colour.
    #[test]
    fn every_theme_keeps_selected_hover_disabled_and_focus_treatments_visible() {
        for id in silvestris::ThemeId::ALL {
            let palette = from_theme(&silvestris::core::theme(id));
            for (state, background) in [
                ("selected", palette.action_pressed),
                ("inactive selected", palette.action_hover),
                ("hover", palette.action_hover),
            ] {
                assert!(
                    contrast(palette.text, background) >= 3.0,
                    "{id:?} {state} row loses its label"
                );
            }
            for surface in [palette.sidebar, palette.inspector, palette.content] {
                assert!(
                    contrast(palette.text_muted, surface) >= 4.5,
                    "{id:?} disabled text disappears"
                );
                // Silvestris supplies the focus ring; Aqua's is translucent
                // over the window, so the bar is "still visible", not WCAG 3:1.
                assert!(
                    contrast(palette.focus_ring, surface) >= 2.0,
                    "{id:?} focus ring disappears"
                );
            }
        }
    }

    #[test]
    fn every_theme_keeps_text_readable_on_lotus_surfaces() {
        for id in silvestris::ThemeId::ALL {
            let palette = from_theme(&silvestris::core::theme(id));
            for background in [
                palette.window,
                palette.sidebar,
                palette.inspector,
                palette.content,
            ] {
                assert!(
                    contrast(palette.text, background) >= 4.5,
                    "{id:?} body text lost contrast"
                );
                assert!(
                    contrast(palette.text_muted, background) >= 4.5,
                    "{id:?} secondary text lost contrast"
                );
            }
            assert!(
                contrast(palette.primary_text, palette.primary_fill) >= 4.5,
                "{id:?} primary action text lost contrast"
            );
            // Legacy rows paint body text over the pressed and hover
            // materials without adopting their label colour. Dark Aqua's
            // pressed push face is a light button body, and Geist's hover
            // highlight is the theme accent, so these must stay permissive.
            let extreme = |root: Rgba, tint: Rgba, share: f32| Rgba {
                r: root.r * (1.0 - share) + tint.r * share,
                g: root.g * (1.0 - share) + tint.g * share,
                b: root.b * (1.0 - share) + tint.b * share,
                a: 1.0,
            };
            for (root, tints) in [
                (
                    palette.sidebar,
                    [palette.action_hover, palette.action_pressed],
                ),
                (
                    palette.inspector,
                    [palette.action_hover, palette.action_pressed],
                ),
                (
                    palette.content,
                    [palette.action_hover, palette.action_pressed],
                ),
            ] {
                for tint in tints {
                    for share in [0.15, 0.35] {
                        assert!(
                            contrast(palette.text, extreme(root, tint, share)) >= 3.0,
                            "{id:?} body text disappears under its own row tint"
                        );
                    }
                }
            }
        }
    }
}
