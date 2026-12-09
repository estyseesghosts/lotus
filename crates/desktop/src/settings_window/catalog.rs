//! Pane catalog, category navigation and settings search.

use super::shared::{category_artwork, group_from, group_id, BANDS};
use super::ClickEvent;
use super::Context;
use super::Group;
use super::SharedString;
use super::Window;
use gpui::{div, AnyElement, AppContext, Entity, StatefulInteractiveElement};
use gpui::{InteractiveElement, IntoElement, ParentElement, Styled};
use silvestris::controls::{Button, ControlSize, TextField, TextFieldEvent};
use silvestris::preferences::{PreferenceCategory, PreferencePane};
use silvestris::ActiveTheme;

use super::SettingsWindow;

impl SettingsWindow {
    pub(super) fn categories(&self) -> Vec<PreferenceCategory> {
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

    pub(super) fn show_group(
        &mut self,
        group: Group,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let host = self.preferences_host.clone();
        host.update(cx, |host, cx| {
            host.select(Some(group_id(group).into()), window, cx);
        });
        self.after_navigation(cx);
    }

    fn after_navigation(&mut self, cx: &mut Context<'_, Self>) {
        self.cancel_binding_capture(cx);
        self.prefs.pane_scroll = gpui::ScrollHandle::new();
        self.prefs.reveal = None;
        if let Some(search) = &self.prefs.search {
            search.update(cx, |field, cx| field.set_text("", cx));
        }
        self.sync_selected_group(cx);
        cx.notify();
    }

    pub(super) fn sync_selected_group(&mut self, cx: &mut Context<'_, Self>) {
        let host = self.preferences_host.clone();
        let current = host.read(cx).current().cloned();
        if let Some(group) = current.as_deref().and_then(group_from) {
            self.group = group;
            if group == Group::Controls {
                self.refresh_controllers(cx);
            }
        }
    }

    pub(super) fn search_field(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Entity<TextField> {
        self.prefs
            .search
            .get_or_insert_with(|| {
                let field = cx.new(|cx| {
                    let mut field = TextField::new(window, cx);
                    field.set_label("Search Settings", cx);
                    field.set_placeholder("Search Settings", cx);
                    field.set_size(ControlSize::Small, cx);
                    field.set_search(true, cx);
                    field
                });
                cx.subscribe(&field, |_, _, event, cx| {
                    if matches!(event, TextFieldEvent::Changed) {
                        cx.notify();
                    }
                })
                .detach();
                field
            })
            .clone()
    }

    pub(super) fn render_search(&self, query: &str, cx: &mut Context<'_, Self>) -> AnyElement {
        let words: Vec<_> = query.split_whitespace().collect();
        let rows: Vec<_> = BANDS
            .iter()
            .flat_map(|(_, groups)| groups.iter().copied())
            .flat_map(|group| self.rows(group))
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
                        .on_click(cx.listener(
                            move |view, _: &ClickEvent, window, cx| {
                                view.show_group(setting.group, window, cx);
                                view.prefs.tabs.insert(setting.group, setting.subgroup);
                                view.prefs.reveal = Some(setting);
                            },
                        )),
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

    pub(super) fn subgroups(&self, group: Group) -> Vec<&'static str> {
        let mut out: Vec<&'static str> = Vec::new();
        for d in self.rows(group) {
            if !out.contains(&d.subgroup) {
                out.push(d.subgroup);
            }
        }
        out
    }
}
