//! Typed monochrome glyphs for the small Lotus-owned controls that are not
//! standard `Toolbar` items. Generic command roles use Silvestris's own
//! artwork in both theme families; only domain silhouettes with no honest
//! framework role remain Lotus-owned.

use gpui::{AnyElement, IntoElement, Rgba};
use silvestris::core::Rgba8;
use silvestris::icons::{GeistCommandIcon, TemplateImage, TemplateImageSlot};
use silvestris::ThemeFamily;

use crate::icons::{icon, Icon};

/// A small monochrome glyph in a Lotus-owned control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CommandGlyph {
    /// Add an item or create a session.
    Add,
    /// Stop a session.
    Stop,
    /// A Geist-only command symbol for a row action Aqua paints pictorially.
    Geist(GeistCommandIcon),
    /// A domain silhouette with no honest framework role. Kept for the
    /// rollback renderer and for controls that still need a Lotus icon.
    #[allow(dead_code)]
    Domain(Icon),
}

fn ink(ink: Rgba) -> Rgba8 {
    Rgba8 {
        r: (ink.r * 255.0).round().clamp(0.0, 255.0) as u8,
        g: (ink.g * 255.0).round().clamp(0.0, 255.0) as u8,
        b: (ink.b * 255.0).round().clamp(0.0, 255.0) as u8,
        a: (ink.a * 255.0).round().clamp(0.0, 255.0) as u8,
    }
}

impl CommandGlyph {
    /// Render the glyph in a host control's ink. Aqua uses the 13 px segmented
    /// template slot; Geist uses its 16 px command vocabulary. Full-colour
    /// pictorial artwork is never downscaled into either monochrome slot.
    #[must_use]
    pub(crate) fn element(self, family: ThemeFamily, colour: Rgba, size: f32) -> AnyElement {
        if let Self::Domain(glyph) = self {
            return icon(glyph, size, colour).into_any_element();
        }
        if let Self::Geist(geist) = self {
            return if family == ThemeFamily::Geist {
                geist.element(size, ink(colour))
            } else {
                gpui::div().into_any_element()
            };
        }
        let (aqua, geist): (TemplateImage, GeistCommandIcon) = match self {
            Self::Add => (TemplateImage::Add, GeistCommandIcon::Add),
            Self::Stop => (TemplateImage::Stop, GeistCommandIcon::Stop),
            Self::Geist(_) | Self::Domain(_) => unreachable!("handled above"),
        };
        let colour = ink(colour);
        if family == ThemeFamily::Geist {
            geist.element(size, colour)
        } else {
            aqua.element(TemplateImageSlot::Segmented, colour)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{px, ParentElement, Styled, TestAppContext, VisualTestContext};

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
    }

    /// Every generic role paints in both theme families; a domain silhouette
    /// stays Lotus-owned. This is the small-control half of the Task 7 matrix.
    #[test]
    fn command_glyphs_paint_in_both_theme_families() {
        struct Matrix(ThemeFamily);
        impl gpui::Render for Matrix {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                let colour = gpui::Rgba {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 1.0,
                };
                gpui::div().flex().children(
                    [
                        CommandGlyph::Add,
                        CommandGlyph::Stop,
                        CommandGlyph::Domain(Icon::Cpu),
                    ]
                    .into_iter()
                    .map(|glyph| glyph.element(self.0, colour, 12.0)),
                )
            }
        }
        for theme in silvestris::ThemeId::ALL {
            let mut app = TestAppContext::single();
            app.update(|cx| cx.set_reduce_motion(true));
            app.update(|cx| {
                silvestris::test_support::initialize(
                    silvestris::ThemePreference::explicit(theme),
                    cx,
                )
            });
            let (_, cx) = app.add_window_view(|_, _| Matrix(theme.family));
            cx.simulate_resize(gpui::size(px(400.), px(200.)));
            draw(cx);
        }
    }
}
