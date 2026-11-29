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

/// Pair a Silvestris pictogram with a real Geist command role. Without the
/// Geist half the framework falls back to a text-only label in that family.
pub(crate) fn dual(pictorial: PictorialImage, geist: GeistCommandIcon) -> ToolbarPictorial {
    DualThemeArtwork::new(
        ConsumerArtwork::with_state(pictorial.role(), move |state, _, _| {
            pictorial.element(state)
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
        ConsumerArtwork::with_state(label, move |state, _, _| owned_element(image, state)),
        geist,
    )
    .into()
}

fn owned_element(image: &LazyLock<Arc<Image>>, state: PictorialState) -> AnyElement {
    let opacity = if !state.enabled {
        0.55
    } else if !state.active_window {
        0.3
    } else {
        1.0
    };
    img(Arc::clone(image))
        .size(gpui::px(32.0))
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
