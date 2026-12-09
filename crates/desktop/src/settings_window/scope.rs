//! Scope selection for the settings panes.

use super::Context;
use super::SharedString;
use super::Target;
use gpui::div;
use gpui::{IntoElement, ParentElement, Styled};
use silvestris::controls::PopUpButton;
use silvestris::preferences::{self as prefs};
use silvestris::ActiveTheme;

use super::SettingsWindow;

impl SettingsWindow {
    pub(super) fn scope_popup(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let mut targets: Vec<Target> = std::iter::once(Target::Global)
            .chain(self.report_state.cards.iter().cloned().map(Target::Card))
            .chain(
                self.controllers
                    .secondaries
                    .iter()
                    .cloned()
                    .map(Target::Secondary),
            )
            .collect();
        if !targets.contains(&self.target) && matches!(self.target, Target::Secondary(_)) {
            targets.push(self.target.clone());
        }
        let items = targets
            .iter()
            .map(|t| match t {
                Target::Global => SharedString::from("All Cards (Global)"),
                Target::Card(card) => SharedString::from(format!("Card {card}")),
                Target::Secondary(id) => SharedString::from(
                    self.controllers
                        .sessions
                        .iter()
                        .find(|(session, _)| session == id)
                        .map(|(_, label)| format!("{label} (temporary)"))
                        .unwrap_or_else(|| {
                            format!("Secondary {} (stopped)", crate::session_tree::short_id(id))
                        }),
                ),
            })
            .collect();
        let selected = targets.iter().position(|t| *t == self.target);
        let this = cx.entity().downgrade();
        div()
            .flex()
            .items_center()
            .gap(crate::ui_scale::ui_px(prefs::CONTROL_GAP, cx))
            .text_size(crate::ui_scale::font_px(cx.theme().type_.size_small, cx))
            .child("Settings for:")
            .child(
                PopUpButton::new("settings-scope", "Settings for", items)
                    .selected(selected)
                    .min_width(170.0)
                    .on_choose(move |index, _, cx| {
                        if let Some(target) = targets.get(*index).cloned() {
                            this.update(cx, |view, cx| view.set_target(target, cx)).ok();
                        }
                    }),
            )
    }
}
