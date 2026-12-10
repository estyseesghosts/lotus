//! The navigation pane: the session source list, its row model and
//! row actions. The root pushes host facts in `NavigationInput` and
//! answers `NavigationIntent`s; the pane never reaches for the window
//! or the workspace pane.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, AnyElement, App, AppContext, ClickEvent, Context, Entity, EventEmitter,
    InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString,
    StatefulInteractiveElement, Styled,
};
use lotus_session::supervisor::{SessionKind, SessionSummary};
use lotus_session::workspace::Operation;
use silvestris::controls::{Button, ButtonStyle, ControlSize, SourceList, SourceListEvent};
use silvestris::core::source_list::SourceRow;
use silvestris::icons::{GeistCommandIcon, PictorialImage, PictorialState};
use silvestris::ThemeFamily;

use super::navigation_intent::NavigationIntent;
use super::source_context::SourceContext;
use crate::command_glyph::CommandGlyph;
use crate::input_routing::Controllers;
use crate::inspection::SessionTarget;
use crate::lotus_window::shared_commands::SessionCommand;
use crate::lotus_window::state_dot;
use crate::navigation::{Navigation, Target as NavigationTarget};
use crate::session_tree;
use crate::theme;
use crate::toolbar_artwork as art;

/// Host facts pushed by the root each poll.
#[derive(Default)]
pub(crate) struct NavigationInput {
    pub(crate) sessions: Arc<[SessionSummary]>,
    pub(crate) cards: Arc<[String]>,
    pub(crate) controllers: Controllers,
    pub(crate) control: bool,
    /// The acknowledged workspace revision (sync context).
    pub(crate) revision: u64,
    /// Placed view ids by session, for sidebar drag candidates.
    pub(crate) drag_views: BTreeMap<String, silvestris::tiling::model::ViewInstanceId>,
    /// The mounted widget's own revision, for placed drag sources.
    /// Tile operations available per session (workspace-computed).
    pub(crate) tile_ops: BTreeMap<String, Operation>,
    /// A framework drag is hovering the sidebar.
    pub(crate) sidebar_hover: bool,
}

/// The sidebar navigation pane.
pub(crate) struct NavigationPane {
    source_list: Entity<SourceList>,
    rows: Navigation,
    branches: BTreeSet<String>,
    selected: String,
    context: SourceContext,
    input: NavigationInput,
}

/// Nominal row-art size in baseline units.
const STATUS_ART_SLOT: f32 = 18.0;

#[derive(Clone)]
pub(crate) enum SourceAction {
    Settings(String),
    Start(String),
    Fork {
        expected: SessionTarget,
        card: String,
        asset: Option<String>,
    },
    Tile {
        expected: SessionTarget,
        revision: u64,
        operation: Operation,
    },
    Stop(SessionTarget),
}

/// Aqua status artwork for a row. Geist uses a neutral dot instead, and the
/// textual badge remains authoritative in both families.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    clippy::enum_variant_names,
    reason = "names mirror the artwork files one-to-one"
)]
pub(crate) enum StatusArtwork {
    PowerOnGreen,
    PowerOnAmber,
    PowerOnRed,
    PowerOff,
}

impl StatusArtwork {
    pub(crate) fn for_summary(summary: Option<&SessionSummary>) -> Self {
        let Some(summary) = summary else {
            return Self::PowerOff; // offline card
        };
        if summary.telemetry.playing {
            return Self::PowerOnGreen;
        }
        match session_tree::session_status(summary) {
            "running" => Self::PowerOnGreen,
            "starting" | "idle" | "paused" => Self::PowerOnAmber,
            "crashed" => Self::PowerOnRed,
            _ => Self::PowerOff,
        }
    }
}

#[derive(Clone)]
pub(crate) struct RowAction {
    pub(crate) key: &'static str,
    pub(crate) label: &'static str,
    pub(crate) icon: CommandGlyph,
    pub(crate) action: SourceAction,
}

impl RowAction {
    pub(crate) fn new(
        key: &'static str,
        label: &'static str,
        icon: CommandGlyph,
        action: SourceAction,
    ) -> Self {
        Self {
            key,
            label,
            icon,
            action,
        }
    }
}

impl NavigationPane {
    /// Store the latest pushed host facts.
    pub(crate) fn set_input(&mut self, input: NavigationInput) {
        self.input = input;
    }

    /// Store the pushed input and rebuild the rows in one step.
    pub(crate) fn sync_sources(&mut self, input: NavigationInput, cx: &mut Context<'_, Self>) {
        self.input = input;
        self.sync(cx);
    }

    /// Follow the poll's selected session; returns whether it moved.
    pub(crate) fn sync_selection(&mut self, selected: &str) -> bool {
        if self.selected == selected {
            return false;
        }
        self.selected = selected.to_string();
        true
    }

    /// Refresh the row accessories when the controller assignment list
    /// changed. Returns whether it did.
    pub(crate) fn refresh_controllers(
        &mut self,
        controllers: &Controllers,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if *controllers == self.input.controllers {
            return false;
        }
        self.source_list.update(cx, |_, cx| cx.notify());
        true
    }

    /// The session the sidebar highlights.
    pub(crate) fn selected(&self) -> &str {
        &self.selected
    }

    /// Set the highlighted session (tests seed selection directly).
    #[cfg(test)]
    pub(crate) fn set_selected(&mut self, id: String) {
        self.selected = id;
    }

    /// The mounted source list entity.
    pub(crate) fn list_entity(&self) -> Entity<SourceList> {
        self.source_list.clone()
    }

    /// The sidebar as a drop target: a tile dragged here leaves the
    /// split, still running.
    pub(crate) fn render_drop_sidebar(
        &self,
        sidebar: AnyElement,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = theme::palette(cx);
        let root = div()
            .id("drop-sidebar")
            .relative()
            .flex()
            .flex_none()
            .h_full()
            .child(sidebar)
            .on_drag_move(cx.listener(
                |view, event: &gpui::DragMoveEvent<silvestris::tiling::TileDrag>, _, cx| {
                    let hover = event.bounds.contains(&event.event.position)
                        && event.drag(cx).source.is_some();
                    if view.input.sidebar_hover != hover {
                        cx.emit(NavigationIntent::SidebarHover(hover));
                    }
                },
            ))
            .on_drop(
                cx.listener(|_, drag: &silvestris::tiling::TileDrag, _, cx| {
                    cx.emit(NavigationIntent::ReturnTileToSidebar(drag.clone()));
                }),
            );
        root.when(self.input.sidebar_hover, |sidebar| {
            sidebar.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(crate::ui_scale::ui_px(8.0, cx))
                    .border_2()
                    .border_color(theme.info)
                    .bg(theme.info.opacity(0.12))
                    .text_color(theme.text)
                    .child("Return to sidebar (keeps running)"),
            )
        })
        .into_any_element()
    }

    pub(crate) fn new(cx: &mut Context<'_, Self>) -> Self {
        let sources =
            cx.new(|cx| SourceList::new(Vec::new(), cx).expect("an empty source list is valid"));
        let icons = cx.weak_entity();
        let accessories = cx.weak_entity();
        let decoration = cx.weak_entity();
        sources.update(cx, |list, cx| {
            list.set_icon_renderer(
                move |role, _, _, _, cx| {
                    use silvestris::ActiveTheme;
                    let family = cx.theme().id.family;
                    let slot = silvestris::scaling::effective(cx).ui_length(STATUS_ART_SLOT);
                    icons
                        .read_with(cx, |view, cx| {
                            view.shared_source_icon(theme::palette(cx), role, family, slot, cx)
                        })
                        .unwrap_or_else(|_| div().into_any_element())
                },
                cx,
            );
            list.set_row_accessory(
                move |row, _, cx| {
                    accessories
                        .update(cx, |view, cx| view.shared_source_actions(row, cx))
                        .unwrap_or_else(|_| div().into_any_element())
                },
                cx,
            );
            list.set_row_decorator(
                move |row, element, _, cx| match decoration.upgrade() {
                    // The element is moved exactly once: into the decorator when
                    // the owner is alive, otherwise back to the row unchanged.
                    Some(view) => {
                        view.update(cx, |view, cx| view.decorate_source_row(row, element, cx))
                    }
                    None => element,
                },
                cx,
            );
        });
        cx.subscribe(&sources, |view, _, event: &SourceListEvent, cx| {
            if let SourceListEvent::Selected(row) = event {
                if let Some(id) = view
                    .rows
                    .selection(row, &view.input.sessions)
                    .map(|s| s.info.id.clone())
                {
                    view.selected = id.clone();
                    cx.emit(NavigationIntent::Select(id));
                    cx.notify();
                }
            }
        })
        .detach();
        Self {
            source_list: sources,
            rows: Navigation::default(),
            branches: BTreeSet::new(),
            selected: String::new(),
            context: SourceContext::default(),
            input: NavigationInput::default(),
        }
    }

    /// Rebuild rows from the pushed input and refresh the list.
    pub(crate) fn sync(&mut self, cx: &mut Context<'_, Self>) {
        let navigation = Navigation::project(&self.input.cards, &self.input.sessions);
        let branches = navigation.expandable_rows();
        let first: Vec<_> = branches.difference(&self.branches).cloned().collect();
        self.branches = branches;
        let context = SourceContext {
            revision: self.input.revision,
            control: self.input.control,
            selected: self.selected.clone(),
        };
        let changed = self.rows.nodes != navigation.nodes
            || self.rows.targets != navigation.targets
            || self.context != context;
        let selected = navigation.selected_row(self.selected.as_str(), &self.input.sessions);
        self.rows = navigation;
        self.context = context;
        self.source_list.update(cx, |list, cx| {
            list.replace(self.rows.nodes.clone(), cx)
                .expect("source IDs are namespaced and unique");
            // Previously every copy was visible. Open newly introduced branches once;
            // later polling preserves explicit disclosure choices.
            for id in first {
                list.set_expanded(&id, true, cx);
            }
            if let Some(id) = selected {
                list.select(&id, cx);
            } else {
                list.clear_selection(cx);
            }
            // App-owned accessories depend on target epoch, permission and workspace.
            if changed {
                cx.notify();
            }
        });
    }

    pub(crate) fn source_session(&self, row: &str) -> Option<&SessionTarget> {
        match self.rows.targets.get(row)? {
            NavigationTarget::Card { primary, .. } => primary.as_ref(),
            NavigationTarget::Session(target) => Some(target),
        }
    }

    pub(crate) fn source_action_current(&self, target: &SessionTarget) -> bool {
        self.input.control && target.resolve(&self.input.sessions).is_some()
    }

    /// Row status uses a compact Aqua power pictogram; Geist keeps its neutral
    /// state dot so a monochrome strip never receives coloured rasters. The
    /// textual badge remains the authoritative status label in both families.
    fn shared_source_icon(
        &self,
        theme: theme::Palette,
        role: &str,
        family: ThemeFamily,
        slot: f32,
        cx: &App,
    ) -> AnyElement {
        let summary = role
            .strip_prefix("state:")
            .and_then(|row| self.source_session(row))
            .and_then(|target| target.resolve(&self.input.sessions));
        if family == ThemeFamily::Geist {
            let dot = if let Some(summary) = summary {
                state_dot(
                    theme,
                    summary,
                    matches!(summary.info.kind, SessionKind::Primary { .. }),
                    cx,
                )
                .into_any_element()
            } else {
                div()
                    .size(crate::ui_scale::ui_px(8.0, cx))
                    .rounded(crate::ui_scale::ui_px(2.0, cx))
                    .border_1()
                    .border_color(theme.border_strong)
                    .into_any_element()
            };
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(dot)
                .into_any_element();
        }
        let artwork = match StatusArtwork::for_summary(summary) {
            StatusArtwork::PowerOnGreen => {
                PictorialImage::PowerOn.sized_element(slot, PictorialState::normal())
            }
            StatusArtwork::PowerOnAmber => art::status_image(&art::POWER_AMBER, slot),
            StatusArtwork::PowerOnRed => art::status_image(&art::POWER_RED, slot),
            StatusArtwork::PowerOff => {
                PictorialImage::PowerOff.sized_element(slot, PictorialState::normal())
            }
        };
        let artwork = div()
            .flex_none()
            .debug_selector(|| "source-status-art".into())
            .child(artwork)
            .into_any_element();
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(artwork)
            .into_any_element()
    }

    fn decorate_source_row(
        &self,
        row: &SourceRow,
        element: AnyElement,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let id = row.id.clone();
        let actions = self.source_actions(row, cx);
        let drag = self
            .source_session(&row.id)
            .and_then(|target| target.resolve(&self.input.sessions))
            .filter(|summary| summary.info.asset.is_some() && summary.telemetry.state.is_active())
            .and_then(|summary| console_drag(self, &summary.info.id, cx));
        div()
            .id(SharedString::from(format!("source-drag-{id}")))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_view, _, _, cx| cx.emit(NavigationIntent::BeginRowGesture)),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|_view, _, _, cx| cx.emit(NavigationIntent::FinishRowGesture)),
            )
            .child(element)
            .when(!actions.is_empty(), |el| {
                el.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |_view, event: &gpui::MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        cx.emit(NavigationIntent::OpenRowMenu {
                            id: id.clone(),
                            actions: actions.clone(),
                            position: event.position,
                        });
                    }),
                )
            })
            .when_some(drag, |el, drag| {
                el.on_drag(drag, |drag: &silvestris::tiling::TileDrag, _, _, cx| {
                    cx.new(|_| silvestris::tiling::TileGhost::new(drag.title.clone()))
                })
            })
            .into_any_element()
    }

    pub(crate) fn source_actions(&self, row: &SourceRow, _cx: &App) -> Vec<RowAction> {
        let Some(target) = self.rows.targets.get(&row.id) else {
            return Vec::new();
        };
        let mut actions = Vec::new();
        if let NavigationTarget::Card {
            card,
            primary: None,
        } = target
        {
            actions.push(RowAction::new(
                "settings",
                "Card Settings",
                CommandGlyph::Geist(GeistCommandIcon::Settings),
                SourceAction::Settings(card.clone()),
            ));
            if self.input.control {
                actions.push(RowAction::new(
                    "start",
                    "Start Primary Session",
                    CommandGlyph::Geist(GeistCommandIcon::Play),
                    SourceAction::Start(card.clone()),
                ));
            }
            return actions;
        }
        let Some(expected) = self.source_session(&row.id).cloned() else {
            return actions;
        };
        let Some(summary) = expected.resolve(&self.input.sessions) else {
            return actions;
        };
        if let SessionKind::Primary { card } = &summary.info.kind {
            actions.push(RowAction::new(
                "settings",
                "Card Settings",
                CommandGlyph::Geist(GeistCommandIcon::Settings),
                SourceAction::Settings(card.clone()),
            ));
            if self.input.control {
                actions.push(RowAction::new(
                    "fork",
                    "Create Secondary from Card",
                    CommandGlyph::Add,
                    SourceAction::Fork {
                        expected: expected.clone(),
                        card: card.clone(),
                        asset: summary.info.asset.clone(),
                    },
                ));
            }
        }
        if let Some(operation) = self.input.tile_ops.get(&summary.info.id).cloned() {
            actions.push(RowAction::new(
                "tile",
                "Show Beside the Current View",
                CommandGlyph::Geist(GeistCommandIcon::ScreenLayout),
                SourceAction::Tile {
                    expected: expected.clone(),
                    revision: self.input.revision,
                    operation,
                },
            ));
        }
        if self.input.control {
            let label = if matches!(summary.info.kind, SessionKind::Primary { .. }) {
                "Stop (Card Data Is Kept)"
            } else {
                "Stop and Discard"
            };
            actions.push(RowAction::new(
                "stop",
                label,
                CommandGlyph::Stop,
                SourceAction::Stop(expected),
            ));
        }
        actions
    }

    pub(crate) fn apply_source_action(
        &mut self,
        action: &SourceAction,
        cx: &mut Context<'_, Self>,
    ) {
        match action {
            SourceAction::Settings(card)
                if self
                    .rows
                    .targets
                    .contains_key(&crate::navigation::card_row(card)) =>
            {
                cx.emit(NavigationIntent::OpenSettings(
                    crate::settings_window::Target::Card(card.clone()),
                ));
            }
            SourceAction::Start(card)
                if self.input.control
                    && matches!(
                        self.rows.targets.get(&crate::navigation::card_row(card)),
                        Some(NavigationTarget::Card { primary: None, .. }),
                    ) =>
            {
                cx.emit(NavigationIntent::StartCard(card.clone()));
            }
            SourceAction::Fork {
                expected,
                card,
                asset,
            } if self.source_action_current(expected) => {
                cx.emit(NavigationIntent::Fork {
                    expected: expected.clone(),
                    card: card.clone(),
                    asset: asset.clone(),
                });
            }
            SourceAction::Tile {
                expected,
                revision,
                operation,
            } if expected.resolve(&self.input.sessions).is_some()
                && self.input.revision == *revision =>
            {
                cx.emit(NavigationIntent::Tile {
                    expected: expected.clone(),
                    revision: *revision,
                    operation: operation.clone(),
                });
            }
            SourceAction::Stop(expected) if self.source_action_current(expected) => {
                cx.emit(NavigationIntent::RowCommand {
                    target: expected.clone(),
                    command: SessionCommand::Stop,
                });
            }
            _ => {}
        }
    }

    /// A compact Aqua row action: full-colour pictorial artwork in a 22 px hit
    /// target, with no persistent frame. Geist stays a small monochrome button.
    fn aqua_row_art(&self, key: &str, slot: f32) -> AnyElement {
        let pictorial = match key {
            "settings" => Some(PictorialImage::Preferences),
            "start" => Some(PictorialImage::PowerOn),
            "fork" => Some(PictorialImage::Add),
            "stop" => Some(PictorialImage::Remove),
            _ => None,
        };
        let artwork = pictorial
            .map(|image| image.sized_element(slot, PictorialState::normal()))
            .unwrap_or_else(|| art::status_image(&art::SCREENS, slot));
        div()
            .flex_none()
            .debug_selector(|| "aqua-row-art".into())
            .child(artwork)
            .into_any_element()
    }

    /// Controller badge for a session row, from the pushed controllers snapshot.
    fn paired_controller_badge(&self, session: &str, theme: theme::Palette) -> Option<AnyElement> {
        let pad = self
            .input
            .controllers
            .pads
            .iter()
            .find(|pad| pad.session.as_deref() == Some(session))?;
        Some(
            crate::lotus_window::with_tooltip(
                div()
                    .id(SharedString::from(format!("paired-{session}")))
                    .aria_label(format!("Controller {} ({})", pad.name, pad.id))
                    .flex_none()
                    .px(px(4.0))
                    .rounded(px(3.0))
                    .border_1()
                    .border_color(theme.border_strong)
                    .text_color(theme.text_secondary)
                    .text_size(px(10.0))
                    .child("Pad"),
                format!("{} ({})", pad.name, pad.id),
            )
            .into_any_element(),
        )
    }

    fn shared_source_actions(&self, row: &SourceRow, cx: &mut Context<'_, Self>) -> AnyElement {
        use silvestris::ActiveTheme;

        let theme = theme::palette(cx);
        let family = cx.theme().id.family;
        let art_slot = silvestris::scaling::effective(cx).ui_length(STATUS_ART_SLOT);
        let icon_size = crate::ui_scale::ui_length(16.0, cx);
        let mut container = div()
            .debug_selector(|| format!("source-actions-{}", row.id))
            .flex()
            .items_center()
            .flex_none()
            .gap(crate::ui_scale::ui_px(4.0, cx))
            .children(
                self.source_session(&row.id)
                    .and_then(|target| self.paired_controller_badge(&target.id, theme)),
            );
        for action in self.source_actions(row, cx) {
            let selector = format!("source-{}-{}", action.key, row.id);
            let id = SharedString::from(selector.clone());
            let invoke = action.action.clone();
            let label = action.label;
            let click = cx.listener(move |view: &mut Self, _: &ClickEvent, _window, cx| {
                cx.stop_propagation();
                view.apply_source_action(&invoke, cx);
                cx.notify();
            });
            if family == ThemeFamily::Geist {
                container = container.child(
                    Button::new(id, label)
                        .style(ButtonStyle::Push)
                        .size(ControlSize::Small)
                        .icon(move |ink| action.icon.element(family, ink, icon_size))
                        .tooltip(label)
                        .on_click(click),
                );
            } else {
                let focus = cx.focus_handle();
                let control = div()
                    .id(id)
                    .debug_selector(move || selector.clone())
                    .track_focus(&focus)
                    .tab_stop(true)
                    .focus(|style| style.opacity(1.0))
                    .flex_none()
                    .size(px(22.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(0.72)
                    .hover(|style| style.opacity(1.0))
                    .on_click(click)
                    .child(self.aqua_row_art(action.key, art_slot));
                container = container.child(silvestris::controls::tooltip::attach(control, label));
            }
        }
        container.into_any_element()
    }
}

/// A sidebar row drag candidate from the pushed drag facts.
fn console_drag(
    pane: &NavigationPane,
    session: &str,
    _cx: &App,
) -> Option<silvestris::tiling::TileDrag> {
    let view = pane.input.drag_views.get(session).copied()?;
    let title = SharedString::from(format!(
        "{} {}",
        session_tree::session_name(&pane.input.sessions, session),
        session_tree::short_id(session)
    ));
    Some(silvestris::tiling::TileDrag::candidate(view, title))
}

impl EventEmitter<NavigationIntent> for NavigationPane {}
