//! Lotus's toolbar artwork declarations.
//!
//! Generic actions use Silvestris pictograms through a `DualThemeArtwork`, so
//! Aqua gets the 32 px raster and Geist its 16 px monochrome command symbol.
//! Three slots have no honest built-in pictogram; their small Lotus-owned SVG
//! artwork follows the same front-facing style and lives beside the derived
//! amber/red power-on assets under `assets/pictograms`.

use std::sync::{Arc, LazyLock};

use gpui::{img, AnyElement, Image, ImageFormat, IntoElement, Styled};
use silvestris::icons::{
    ConsumerArtwork, DualThemeArtwork, GeistCommandIcon, PictorialImage, PictorialState,
};
use silvestris::toolbar::ToolbarPictorial;

pub(crate) static SIDEBAR: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        include_bytes!("../assets/pictograms/sidebar.svg").to_vec(),
    ))
});
pub(crate) static SCREENS: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        include_bytes!("../assets/pictograms/screens.svg").to_vec(),
    ))
});
pub(crate) static ZOOM: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        include_bytes!("../assets/pictograms/zoom.svg").to_vec(),
    ))
});

/// Nominal toolbar artwork size in baseline units. The framework sizes the
/// outer slot through the runtime scale; the consumer must paint its child at
/// that same resolved size.
const TOOLBAR_ART_SLOT: f32 = 32.0;

/// Pair a Silvestris pictogram with a real Geist command role. Without the
/// Geist half the framework falls back to a text-only label in that family.
pub(crate) fn dual(pictorial: PictorialImage, geist: GeistCommandIcon) -> ToolbarPictorial {
    DualThemeArtwork::new(
        ConsumerArtwork::with_state(pictorial.role(), move |state, _, cx| {
            let slot = silvestris::scaling::effective(cx).ui_length(TOOLBAR_ART_SLOT);
            art_child(pictorial.role(), pictorial.sized_element(slot, state))
        }),
        geist,
    )
    .into()
}

/// A Lotus-owned 32 px pictogram for a slot the framework does not illustrate.
pub(crate) fn owned(
    label: &'static str,
    image: &'static LazyLock<Arc<Image>>,
    geist: GeistCommandIcon,
) -> ToolbarPictorial {
    DualThemeArtwork::new(
        ConsumerArtwork::with_state(label, move |state, _, cx| {
            art_child(label, owned_element(image, state, cx))
        }),
        geist,
    )
    .into()
}

/// Mark the painted child so a test can measure it instead of the framework's
/// outer slot. Outside test builds this is the child element unchanged.
#[cfg(test)]
fn art_child(label: &'static str, element: AnyElement) -> AnyElement {
    use gpui::{div, InteractiveElement as _, ParentElement as _};
    div()
        .flex_none()
        .debug_selector(move || format!("toolbar-art-child-{label}"))
        .child(element)
        .into_any_element()
}

#[cfg(not(test))]
fn art_child(_label: &'static str, element: AnyElement) -> AnyElement {
    element
}

fn owned_element(
    image: &LazyLock<Arc<Image>>,
    state: PictorialState,
    cx: &gpui::App,
) -> AnyElement {
    let opacity = if !state.enabled {
        0.55
    } else if !state.active_window {
        0.3
    } else {
        1.0
    };
    let slot = silvestris::scaling::effective(cx).ui_length(TOOLBAR_ART_SLOT);
    img(Arc::clone(image))
        .size(gpui::px(slot))
        .opacity(opacity)
        .into_any_element()
}

/// The Aqua raster for a derived status pictogram, in an explicit compact slot.
pub(crate) fn status_image(image: &'static LazyLock<Arc<Image>>, size: f32) -> AnyElement {
    img(Arc::clone(image))
        .size(gpui::px(size))
        .into_any_element()
}

pub(crate) static POWER_AMBER: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Png,
        include_bytes!("../assets/pictograms/power-on-amber.png").to_vec(),
    ))
});
pub(crate) static POWER_RED: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Png,
        include_bytes!("../assets/pictograms/power-on-red.png").to_vec(),
    ))
});
