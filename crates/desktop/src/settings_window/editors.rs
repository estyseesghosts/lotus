//! Setting editors: typed fields, validation feedback, status notes and the
//! card reset control.
//!
//! [`PreferencesState`] is the one owner of the mounted editor fields, their
//! drafts and errors, the selected tab and the pending reveals. Control
//! callbacks only queue [`PreferenceIntent`]s; the window drains them and
//! applies them through this type.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};

use super::intents::Intents;
use super::shared::field_text;
use super::Descriptor;
use super::Group;
use super::Kind;
use super::SharedString;
use super::Target;
use super::Value;
use super::Window;
use crate::lotus_window::with_tooltip;
use gpui::prelude::FluentBuilder;
use gpui::{div, px};
use gpui::{AnyElement, App, AppContext, Div, Entity, Focusable};
use gpui::{InteractiveElement, IntoElement, ParentElement, Styled};
use silvestris::controls::{
    Button, CheckState, Checkbox, ControlSize, PopUpButton, Stepper, TextField, TextFieldEvent,
};
use silvestris::preferences::{self as prefs, FormRow};
use silvestris::ActiveTheme;

/// One request from the preference editors to the window.
pub(super) enum PreferenceIntent {
    /// A field's text changed.
    Changed(String),
    /// A field's text was submitted or blurred.
    Submitted {
        key: String,
        text: String,
        field: Entity<TextField>,
    },
    /// Save (`Some`) or remove (`None`) one setting.
    Write {
        descriptor: &'static Descriptor,
        value: Option<Value>,
    },
    /// Turn the inherited value into a card override.
    Override(&'static Descriptor),
    /// Ask before clearing the card's overrides.
    ConfirmResetCard(Target),
    /// Close the reset confirmation.
    CancelResetCard,
    /// The card reset was confirmed.
    ResetCard,
}

/// The preferences editors' state: mounted fields, drafts, errors, the
/// selected tab and the reveal target.
#[derive(Default)]
pub(super) struct PreferencesState {
    pub(super) tabs: HashMap<Group, &'static str>,
    pub(super) fields: HashMap<String, Entity<TextField>>,
    pub(super) field_errors: HashMap<String, String>,
    /// Fields whose text changed but has not been submitted. Quit commits
    /// these before the preferences writer flushes.
    pub(super) dirty: HashSet<String>,
    pub(super) search: Option<Entity<TextField>>,
    pub(super) reset_card: Option<Target>,
    /// Last local-approval failure, shown with the asset list.
    pub(super) asset_error: Option<String>,
    pub(super) pane_scroll: gpui::ScrollHandle,
    pub(super) reveal: Option<&'static Descriptor>,
    intents: Intents<PreferenceIntent>,
}

/// What one row needs from outside the preference editors.
pub(super) struct RowInput<'a> {
    pub(super) descriptor: &'static Descriptor,
    pub(super) state: RowState,
    pub(super) presets: &'a [String],
    pub(super) bindings: &'a super::bindings::Editor,
    pub(super) facts: RowFacts<'a>,
}

/// The window facts a row's help text reports.
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is an independent condition read separately by the row"
)]
pub(super) struct RowFacts<'a> {
    pub(super) target: &'a Target,
    pub(super) host_present: bool,
    pub(super) control: bool,
    pub(super) report_present: bool,
    pub(super) pending: Option<String>,
}

/// What one settings row shows before its control is built.
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is an independent row condition, read separately by the control and its note"
)]
pub(super) struct RowState {
    pub(super) value: Value,
    pub(super) editable: Result<(), &'static str>,
    pub(super) binding: bool,
    pub(super) ready: bool,
    pub(super) overridden: bool,
    pub(super) card_value: bool,
    pub(super) enabled: bool,
}

impl PreferencesState {
    /// The descriptors shown in a pane, filtered to the selected tab when tabbed.
    pub(super) fn pane_rows(&self, group: Group, rows: Vec<&'static Descriptor>) -> PaneRows {
        let mut subgroups: Vec<&'static str> = Vec::new();
        for descriptor in &rows {
            if !subgroups.contains(&descriptor.subgroup) {
                subgroups.push(descriptor.subgroup);
            }
        }
        let tabbed = (2..=super::shared::MAX_TABS).contains(&subgroups.len());
        let tab = self
            .tabs
            .get(&group)
            .copied()
            .filter(|t| subgroups.contains(t))
            .or_else(|| subgroups.first().copied())
            .unwrap_or("");
        let rows: Vec<&'static Descriptor> = rows
            .into_iter()
            .filter(|descriptor| !tabbed || descriptor.subgroup == tab)
            .collect();
        PaneRows {
            tabbed,
            tab,
            grouped: !tabbed && subgroups.len() > 1,
            rows,
        }
    }

    pub(super) fn set_wake(&mut self, wake: std::rc::Rc<dyn Fn(&mut App)>) {
        self.intents = Intents::new(wake);
    }

    pub(super) fn drain(&mut self) -> Vec<PreferenceIntent> {
        self.intents.drain()
    }

    /// The search field, created once so its focus survives re-renders.
    pub(super) fn search_field(&mut self, window: &mut Window, cx: &mut App) -> Entity<TextField> {
        let intents = self.intents.clone();
        self.search
            .get_or_insert_with(|| {
                let field = cx.new(|cx| {
                    let mut field = TextField::new(window, cx);
                    field.set_label("Search Settings", cx);
                    field.set_placeholder("Search Settings", cx);
                    field.set_size(ControlSize::Small, cx);
                    field.set_search(true, cx);
                    field
                });
                cx.subscribe(&field, move |_, event, cx| {
                    if matches!(event, TextFieldEvent::Changed) {
                        intents.wake(cx);
                    }
                })
                .detach();
                field
            })
            .clone()
    }

    /// Text, numeric and structured values share the same editor lifecycle.
    fn value_field(
        &mut self,
        descriptor: &'static Descriptor,
        value: &Value,
        enabled: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<TextField> {
        let shown = field_text(descriptor, value);
        let field = match self.fields.get(&descriptor.key) {
            Some(field) => field.clone(),
            None => {
                let field = cx.new(|cx| {
                    let mut f = TextField::new(window, cx);
                    f.set_size(ControlSize::Small, cx);
                    f.set_label(descriptor.label.clone(), cx);
                    if matches!(descriptor.kind, Kind::Json { .. }) {
                        f.set_placeholder("JSON value", cx);
                    }
                    f.set_text(shown.clone(), cx);
                    f
                });
                let dirty = Cell::new(false);
                let intents = self.intents.clone();
                cx.subscribe(&field, move |field, event: &TextFieldEvent, cx| {
                    if *event == TextFieldEvent::Changed {
                        dirty.set(true);
                        intents.send(PreferenceIntent::Changed(descriptor.key.clone()), cx);
                        return;
                    }
                    if !dirty.replace(false) {
                        return;
                    }
                    let text = field.read(cx).text().to_string();
                    intents.send(
                        PreferenceIntent::Submitted {
                            key: descriptor.key.clone(),
                            text,
                            field: field.clone(),
                        },
                        cx,
                    );
                })
                .detach();
                self.fields.insert(descriptor.key.clone(), field.clone());
                field
            }
        };
        let focused = field.read(cx).focus_handle(cx).is_focused(window);
        let invalid = self.field_errors.contains_key(&descriptor.key);
        field.update(cx, |f, cx| {
            if (!focused && !invalid || !enabled) && f.text() != shown {
                f.set_text(shown, cx);
            }
            f.set_disabled(!enabled, window, cx);
        });
        field
    }

    /// One registry setting as a form row.
    pub(super) fn form_row(
        &mut self,
        row: &RowInput<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> FormRow {
        let key = row.descriptor.key.clone();
        let (control, labelled) = self.row_control(row, window, cx);
        let control = self.reveal_control(&key, control);
        let control = self.decorate_control(row.descriptor, &key, control, cx);
        let mut form = if labelled {
            FormRow::new(row.descriptor.label.clone(), control)
        } else {
            FormRow::control(control)
        };
        let note = self.row_note(row);
        if !note.trim().is_empty() {
            form = form.note(note);
        }
        form.id(SharedString::from(format!("row-{key}")))
    }

    /// The control for one row, and whether its label is shown beside it.
    fn row_control(
        &mut self,
        row: &RowInput<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> (Div, bool) {
        let key = row.descriptor.key.clone();
        let mut control = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(crate::ui_scale::ui_px(prefs::CONTROL_GAP, cx));
        let mut labelled = true;
        match &row.descriptor.kind {
            _ if key == "lotus.input.preset" => {
                control = control.child(self.preset_row(
                    row.descriptor,
                    &row.state.value,
                    row.presets,
                    row.state.enabled,
                ));
            }
            Kind::Boolean => {
                labelled = false;
                control = control.child(self.bool_row(
                    row.descriptor,
                    &row.state.value,
                    row.state.enabled,
                    cx,
                ));
            }
            kind if choices(kind).is_some() => {
                control = control.child(self.enum_row(
                    row.descriptor,
                    &row.state.value,
                    row.state.enabled,
                    cx,
                ));
            }
            kind if stepper(kind).is_some() => {
                control = control.child(self.number_row(
                    row.descriptor,
                    &row.state.value,
                    row.state.enabled,
                    window,
                    cx,
                ));
            }
            Kind::Bindings { .. } => {
                control = control.child(row.bindings.binding_row(
                    row.descriptor,
                    row.state.enabled,
                    cx,
                ));
            }
            Kind::String { .. } | Kind::Json { .. } => {
                control = control.child(self.text_row(
                    row.descriptor,
                    &row.state.value,
                    row.state.enabled,
                    window,
                    cx,
                ));
            }
            _ => {
                control = control.child(div().child(display(&row.state.value)));
            }
        }
        let control = self.control_actions(row, &key, control, cx);
        (control, labelled)
    }

    /// Scroll the revealed setting into view, then clear the reveal.
    fn reveal_control(&mut self, key: &str, mut control: Div) -> Div {
        if !self.reveal.is_some_and(|setting| setting.key == key) {
            return control;
        }
        self.reveal = None;
        let scroll = self.pane_scroll.clone();
        control = control.relative().child(
            gpui::canvas(
                move |bounds, window, cx| {
                    let scroll = scroll.clone();
                    window.defer(cx, move |window, _| {
                        let offset = scroll.offset();
                        let y = (offset.y + scroll.bounds().top() - bounds.top())
                            .clamp(-scroll.max_offset().y, px(0.0));
                        scroll.set_offset(gpui::point(offset.x, y));
                        window.refresh();
                    });
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        );
        control
    }

    /// Add the field error below the control and the source citation as a help tag.
    fn decorate_control(
        &self,
        descriptor: &'static Descriptor,
        key: &str,
        mut control: Div,
        cx: &mut App,
    ) -> AnyElement {
        if let Some(error) = self.field_errors.get(key) {
            let error_id = format!("invalid-{key}");
            control = div()
                .flex()
                .flex_col()
                .w_full()
                .min_w_0()
                .gap(px(2.0))
                .child(control)
                .child(
                    div()
                        .id(SharedString::from(error_id.clone()))
                        .debug_selector(move || error_id.clone())
                        .text_size(crate::ui_scale::font_px(cx.theme().type_.size_small, cx))
                        .text_color(silvestris::convert::hsla(cx.theme().colors.error))
                        .child(error.clone()),
                );
        }
        // The consumer citation is a help tag, not body text (HIG p. 82 help tags).
        if descriptor.sources.is_empty() {
            control.into_any_element()
        } else {
            with_tooltip(
                control.id(SharedString::from(format!("help-{key}"))),
                format!("Read by {}", descriptor.sources.join(", ")),
            )
            .into_any_element()
        }
    }

    /// The row's help text: its description plus scope, pending and apply notes.
    fn row_note(&self, row: &RowInput<'_>) -> String {
        // Window-wide reasons (no host, read-only host) are stated once in
        // status_notes; rows add only their own.
        let window_wide = !row.facts.host_present || !row.facts.control;
        let mut note = match row.state.editable {
            Err(reason) if !(window_wide && row.descriptor.owner.saved_in_layers()) => {
                format!("{} {reason}", row.descriptor.description)
            }
            _ => row.descriptor.description.clone(),
        };
        if row.state.binding && row.bindings.layout.is_some() {
            let source = row.bindings.source(row.descriptor, row.facts.target);
            note = match row.state.editable {
                Err(reason) if !window_wide => format!("{source}. {reason}"),
                _ => source,
            };
        } else if row.state.card_value && row.facts.report_present {
            note.push_str(if row.state.overridden {
                " Overridden for this card."
            } else {
                " Inherited from Global."
            });
        }
        if let Some(pending) = &row.facts.pending {
            if !note.is_empty() {
                note.push(' ');
            }
            note.push_str(pending);
        } else if matches!(
            row.descriptor.apply,
            lotus_settings::Apply::Renderer
                | lotus_settings::Apply::Boot
                | lotus_settings::Apply::CfgSavedata
        ) {
            note.push_str(" Changes apply at the next start.");
        }
        note
    }

    /// Reset or override buttons for one row.
    fn control_actions(
        &mut self,
        row: &RowInput<'_>,
        key: &str,
        mut control: Div,
        _cx: &mut App,
    ) -> Div {
        if row.state.overridden && row.state.enabled {
            let intents = self.intents.clone();
            let descriptor = row.descriptor;
            control = control.child(
                Button::new(
                    SharedString::from(format!("reset-{key}")),
                    reset_label(row.facts.target, descriptor),
                )
                .size(ControlSize::Mini)
                .on_click(move |_, _, cx| {
                    intents.send(
                        PreferenceIntent::Write {
                            descriptor,
                            value: None,
                        },
                        cx,
                    );
                }),
            );
        } else if row.state.ready && row.state.card_value && row.state.editable.is_ok() {
            let intents = self.intents.clone();
            let descriptor = row.descriptor;
            control = control.child(
                Button::new(SharedString::from(format!("override-{key}")), "Override")
                    .size(ControlSize::Mini)
                    .on_click(move |_, _, cx| {
                        intents.send(PreferenceIntent::Override(descriptor), cx);
                    }),
            );
        }
        control
    }

    /// The card-wide override controls, shown above the rows for a card target.
    pub(super) fn card_reset_control(
        &mut self,
        target: &Target,
        saved_editable: bool,
        cx: &mut App,
    ) -> impl IntoElement {
        let confirm = self.reset_card.as_ref() == Some(target);
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(crate::ui_scale::ui_px(prefs::CONTROL_GAP, cx))
            .when(!confirm, |row| {
                let intents = self.intents.clone();
                let target = target.clone();
                row.child(
                    Button::new("reset-card-overrides", "Reset Card Overrides…")
                        .disabled(!saved_editable)
                        .on_click(move |_, _, cx| {
                            intents.send(PreferenceIntent::ConfirmResetCard(target.clone()), cx);
                        }),
                )
            })
            .when(confirm, |row| {
                let cancel = self.intents.clone();
                let reset = self.intents.clone();
                row.child("Clear all saved overrides for this card?")
                    .child(
                        Button::new("cancel-reset-card", "Cancel").on_click(move |_, _, cx| {
                            cancel.send(PreferenceIntent::CancelResetCard, cx);
                        }),
                    )
                    .child(
                        Button::new("confirm-reset-card", "Reset to Global")
                            .disabled(!saved_editable)
                            .on_click(move |_, _, cx| {
                                reset.send(PreferenceIntent::ResetCard, cx);
                            }),
                    )
            })
    }

    /// The `lotus.input.preset` picker: builtins plus the presets from the
    /// loaded report, with a `(missing)` entry when the saved preset name is
    /// unknown. Never panics.
    fn preset_row(
        &self,
        descriptor: &'static Descriptor,
        value: &Value,
        presets: &[String],
        enabled: bool,
    ) -> AnyElement {
        let current = value.as_str().unwrap_or(lotus_input::layout::BUILTIN);
        let mut presets: Vec<String> = lotus_input::layout::builtins()
            .into_iter()
            .map(|preset| preset.name)
            .chain(presets.iter().cloned())
            .collect();
        let missing = !presets.iter().any(|name| name == current);
        if missing {
            presets.push(current.to_string());
        }
        let selected = presets.iter().position(|name| name == current);
        let items = presets
            .iter()
            .map(|name| {
                if missing && name == current {
                    SharedString::from(format!("{name} (missing)"))
                } else {
                    SharedString::from(name.clone())
                }
            })
            .collect();
        let intents = self.intents.clone();
        PopUpButton::new("input-preset", descriptor.label.clone(), items)
            .selected(selected)
            .disabled(!enabled)
            .min_width(140.0)
            .on_choose(move |index: &usize, _, cx| {
                if let Some(name) = presets.get(*index) {
                    intents.send(
                        PreferenceIntent::Write {
                            descriptor,
                            value: Some(Value::String(name.clone())),
                        },
                        cx,
                    );
                }
            })
            .into_any_element()
    }

    /// Boolean editor: labelled checkbox carrying its own label, so the row
    /// itself is unlabelled. Never panics.
    fn bool_row(
        &self,
        descriptor: &'static Descriptor,
        value: &Value,
        enabled: bool,
        _cx: &mut App,
    ) -> AnyElement {
        let key = descriptor.key.clone();
        let intents = self.intents.clone();
        Checkbox::new(
            SharedString::from(format!("toggle-{key}")),
            descriptor.label.clone(),
        )
        .checked(value.as_bool().unwrap_or(false))
        .disabled(!enabled)
        .on_change(move |state: &CheckState, _, cx| {
            intents.send(
                PreferenceIntent::Write {
                    descriptor,
                    value: Some(Value::Bool(*state == CheckState::On)),
                },
                cx,
            );
        })
        .into_any_element()
    }

    /// Choice editor for kinds with a fixed value list. Never panics.
    fn enum_row(
        &self,
        descriptor: &'static Descriptor,
        value: &Value,
        enabled: bool,
        _cx: &mut App,
    ) -> AnyElement {
        let key = descriptor.key.clone();
        let options = choices(&descriptor.kind).unwrap_or_default();
        let items = options
            .iter()
            .map(|o| SharedString::from(choice_text(descriptor, o)))
            .collect();
        let selected = options.iter().position(|o| *o == *value);
        let intents = self.intents.clone();
        PopUpButton::new(
            SharedString::from(format!("choice-{key}")),
            descriptor.label.clone(),
            items,
        )
        .selected(selected)
        .disabled(!enabled)
        .min_width(140.0)
        .on_choose(move |index: &usize, _, cx| {
            if let Some(choice) = options.get(*index) {
                intents.send(
                    PreferenceIntent::Write {
                        descriptor,
                        value: Some(choice.clone()),
                    },
                    cx,
                );
            }
        })
        .into_any_element()
    }

    /// Numeric editor: the shared text field beside a stepper clamped to the
    /// kind's limits. Never panics.
    fn number_row(
        &mut self,
        descriptor: &'static Descriptor,
        value: &Value,
        enabled: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let key = descriptor.key.clone();
        let StepSpec {
            step,
            min,
            max,
            integer,
        } = stepper(&descriptor.kind).unwrap_or(StepSpec {
            step: 1.0,
            min: None,
            max: None,
            integer: true,
        });
        let current = value.as_f64().unwrap_or(0.0);
        let field = self.value_field(descriptor, value, enabled, window, cx);
        let clamp = move |next: f64| {
            let mut next = next;
            if let Some(min) = min {
                next = next.max(min);
            }
            if let Some(max) = max {
                next = next.min(max);
            }
            if integer {
                Value::from(next.round() as i64)
            } else {
                Value::from((next * 1e4).round() / 1e4)
            }
        };
        let intents = self.intents.clone();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(crate::ui_scale::ui_px(prefs::CONTROL_GAP, cx))
            .child(div().w(crate::ui_scale::ui_px(80.0, cx)).child(field))
            .child(
                Stepper::new(
                    SharedString::from(format!("stepper-{key}")),
                    descriptor.label.clone(),
                )
                .limits(
                    enabled && min.is_none_or(|m| current > m),
                    enabled && max.is_none_or(|m| current < m),
                )
                .on_step(move |dir: &i32, _, cx| {
                    let next = ((current + *dir as f64 * step) / step).round() * step;
                    intents.send(
                        PreferenceIntent::Write {
                            descriptor,
                            value: Some(clamp(next)),
                        },
                        cx,
                    );
                }),
            )
            .into_any_element()
    }

    /// Free-text and structured-value editor at the wide width. Never panics.
    fn text_row(
        &mut self,
        descriptor: &'static Descriptor,
        value: &Value,
        enabled: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let field = self.value_field(descriptor, value, enabled, window, cx);
        div()
            .w(crate::ui_scale::ui_px(260.0, cx))
            .child(field)
            .into_any_element()
    }
}

#[cfg(test)]
pub(super) fn form_row(
    view: &mut super::SettingsWindow,
    descriptor: &'static Descriptor,
    window: &mut Window,
    cx: &mut gpui::Context<'_, super::SettingsWindow>,
) -> FormRow {
    view.form_row(descriptor, window, cx)
}

/// Allowed values of a choice setting.
/// A nullable choice offers null ("unset") first.
pub(super) use super::row_support::{
    choice_text, choices, display, reset_label, status_notes, stepper, PaneRows, StatusFacts,
    StepSpec,
};
