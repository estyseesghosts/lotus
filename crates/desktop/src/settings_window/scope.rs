//! Scope selection for the settings panes.

use gpui::div;
use gpui::App;
use gpui::{IntoElement, ParentElement, SharedString, Styled};
use silvestris::controls::PopUpButton;
use silvestris::preferences::{self as prefs};
use silvestris::ActiveTheme;

use super::controllers::Panel;
use super::Target;

/// The target pop-up. It only reads the target lists; choosing one is handed
/// back to the caller, which owns the window state.
pub(super) fn scope_popup(
    target: &Target,
    cards: &[String],
    controllers: &Panel,
    cx: &mut App,
    on_choose: impl Fn(Target, &mut App) + 'static,
) -> impl IntoElement {
    let mut targets: Vec<Target> = std::iter::once(Target::Global)
        .chain(cards.iter().cloned().map(Target::Card))
        .chain(
            controllers
                .secondaries
                .iter()
                .cloned()
                .map(Target::Secondary),
        )
        .collect();
    if !targets.contains(target) && matches!(target, Target::Secondary(_)) {
        targets.push(target.clone());
    }
    let items = targets
        .iter()
        .map(|t| match t {
            Target::Global => SharedString::from("All Cards (Global)"),
            Target::Card(card) => SharedString::from(format!("Card {card}")),
            Target::Secondary(id) => SharedString::from(
                controllers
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
    let selected = targets.iter().position(|t| t == target);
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
                        on_choose(target, cx);
                    }
                }),
        )
}
