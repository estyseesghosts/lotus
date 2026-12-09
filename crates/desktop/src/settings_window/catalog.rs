//! Pane catalog, category navigation and settings search.

use super::shared::{category_artwork, group_id, BANDS};
use super::ClickEvent;
use super::Descriptor;
use super::Group;
use super::SharedString;
use gpui::{div, AnyElement, App, InteractiveElement, StatefulInteractiveElement, Window};
use gpui::{IntoElement, ParentElement, Styled};
use silvestris::controls::{Button, ControlSize};
use silvestris::preferences::{PreferenceCategory, PreferencePane};
use silvestris::ActiveTheme;

pub(super) fn categories() -> Vec<PreferenceCategory> {
    BANDS
        .iter()
        .filter_map(|(label, groups)| {
            // Declare every group once. Scope filtering lives in `rows()`;
            // a host that drops and re-adds panes would lose selection on
            // a target switch.
            let panes: Vec<_> = groups
                .iter()
                .map(|g| {
                    let group = *g;
                    PreferencePane::new(group_id(group), group.label())
                        .icon(move |_, cx| category_artwork(group, cx))
                })
                .collect();
            (!panes.is_empty()).then(|| PreferenceCategory::new(*label, panes))
        })
        .collect()
}

/// Search results for `query` over `rows`. Choosing a result is the caller's
/// job, so this module owns no window state.
pub(super) fn render_search(
    rows: &[&'static Descriptor],
    query: &str,
    on_find: impl Fn(&'static Descriptor, &mut Window, &mut App) + 'static,
    cx: &mut App,
) -> AnyElement {
    let words: Vec<_> = query.split_whitespace().collect();
    let on_find = std::rc::Rc::new(on_find);
    let rows: Vec<_> = rows
        .iter()
        .copied()
        .filter(|setting| {
            let haystack = format!(
                "{} {} {} {} {} {}",
                setting.key,
                setting.label,
                setting.subgroup,
                setting.group.label(),
                setting.description,
                setting.keywords.join(" "),
            )
            .to_lowercase();
            words.iter().all(|word| haystack.contains(word))
        })
        .collect();
    let theme = cx.theme().clone();
    let mut results = div()
        .id("settings-search-results")
        .debug_selector(|| "settings-search-results".into())
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .p(crate::ui_scale::ui_px(16.0, cx));
    if rows.is_empty() {
        results = results.child(
            div()
                .text_color(silvestris::convert::hsla(theme.colors.text_secondary))
                .child("No settings match your search."),
        );
    } else {
        results = results.children(rows.into_iter().map(|setting| {
            div()
                .flex()
                .items_start()
                .gap(crate::ui_scale::ui_px(12.0, cx))
                .py(crate::ui_scale::ui_px(5.0, cx))
                .child(
                    Button::new(
                        SharedString::from(format!("find-{}", setting.key)),
                        setting.label.clone(),
                    )
                    .size(ControlSize::Small)
                    .on_click({
                        let on_find = on_find.clone();
                        move |_: &ClickEvent, window, cx| on_find(setting, window, cx)
                    }),
                )
                .child(
                    div()
                        .text_size(crate::ui_scale::font_px(cx.theme().type_.size_small, cx))
                        .text_color(silvestris::convert::hsla(theme.colors.text_secondary))
                        .child(format!("{} · {}", setting.group.label(), setting.subgroup)),
                )
        }));
    }
    results.into_any_element()
}

/// Groups declared by the catalog in display order.
pub(super) fn groups() -> impl Iterator<Item = Group> {
    BANDS.iter().flat_map(|(_, groups)| groups.iter().copied())
}
