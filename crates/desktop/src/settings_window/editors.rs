//! Setting editors: typed fields, validation feedback, status notes and the
//! card reset control.

use super::shared::{field_text, parse_field};
use super::ClickEvent;
use super::Context;
use super::Descriptor;
use super::Group;
use super::Kind;
use super::Owner;
use super::Registry;
use super::SharedString;
use super::Target;
use super::Value;
use super::Window;
use super::{choice_text, choices, display, reset_label};
use crate::lotus_window::with_tooltip;
use gpui::prelude::FluentBuilder;
use gpui::{div, px, AnyElement, AppContext, Div, Entity, Focusable};
use gpui::{InteractiveElement, IntoElement, ParentElement, Styled};
use silvestris::controls::{
    Button, CheckState, Checkbox, ControlSize, PopUpButton, Stepper, TextField, TextFieldEvent,
};
use silvestris::preferences::{self as prefs, FormRow};
use silvestris::ActiveTheme;

use super::SettingsWindow;

/// Step, bounds and integer-ness of a numeric setting.
pub(super) fn stepper(kind: &Kind) -> Option<StepSpec> {
    match kind {
        Kind::Integer {
            min,
            max,
            choices: None,
            ..
        } => Some(StepSpec {
            step: 1.0,
            min: min.map(|v| v as f64),
            max: max.map(|v| v as f64),
            integer: true,
        }),
        Kind::Float { min, max } => {
            let step = match (min, max) {
                (Some(low), Some(high)) => nice_step((high - low) / 100.0),
                _ => 0.1,
            };
            Some(StepSpec {
                step,
                min: *min,
                max: *max,
                integer: false,
            })
        }
        _ => None,
    }
}

/// Step, bounds and integer-ness of a numeric setting.
#[derive(Clone, Copy)]
pub(super) struct StepSpec {
    pub(super) step: f64,
    pub(super) min: Option<f64>,
    pub(super) max: Option<f64>,
    pub(super) integer: bool,
}

/// `raw` rounded up to 1, 2 or 5 times a power of ten.
pub(super) fn nice_step(raw: f64) -> f64 {
    if raw <= 0.0 || !raw.is_finite() {
        return 0.1;
    }
    let power = 10f64.powf(raw.log10().floor());
    let mantissa = raw / power;
    let nice = if mantissa <= 1.0 {
        1.0
    } else if mantissa <= 2.0 {
        2.0
    } else if mantissa <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice * power
}

use crate::settings_window::settings_window::{saved_editable, saved_read_only};

/// Rich Presence connection text for a root-pushed status snapshot.
fn presence_text(status: &crate::presence::Status) -> String {
    match status {
        crate::presence::Status::Off => "Starting\u{2026}".to_string(),
        crate::presence::Status::Waiting(_) => "Discord not reachable; retrying".to_string(),
        crate::presence::Status::Shown(None) => "Connected \u{b7} nothing loaded".to_string(),
        crate::presence::Status::Shown(Some(activity)) => {
            format!("Connected \u{b7} {}", activity.details)
        }
    }
}

/// What one settings row shows before its control is built.
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is an independent row condition, read separately by the control and its note"
)]
struct RowState {
    value: Value,
    editable: Result<(), &'static str>,
    binding: bool,
    ready: bool,
    overridden: bool,
    card_value: bool,
    enabled: bool,
}

impl SettingsWindow {
    pub(super) fn status_notes(&self, group: Group, cx: &mut Context<'_, Self>) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let note = |text: String, color| {
            div()
                .text_size(crate::ui_scale::font_px(cx.theme().type_.size_small, cx))
                .text_color(silvestris::convert::hsla(color))
                .child(text)
                .into_any_element()
        };
        let c = &theme.colors;
        let mut out = vec![note(
            match &self.target {
                Target::Global => {
                    "Defaults for cards and new secondary sessions. Live settings update \
                    mounted cards that inherit the value. Other worker settings apply at the next start."
                        .into()
                }
                Target::Card(card) => format!(
                    "Overrides for card {card}. Unset values inherit Global. Live settings update \
                     the mounted worker. Other worker settings apply at the next start."
                ),
                Target::Secondary(_) =>
                    "Changes apply to this secondary session and expire when it stops.".into(),
            },
            c.text_secondary,
        )];
        if let Some(error) = self.error.clone() {
            out.push(note(error, c.error));
        }
        if let Some(error) = &self.report_state.report_error {
            let context = if matches!(self.target, Target::Secondary(_)) {
                "Could not read temporary settings."
            } else {
                "Could not read saved settings."
            };
            out.push(note(format!("{context} {error}"), c.error));
        } else if self.host.is_some() && self.report_state.report.is_none() {
            out.push(note("Loading saved settings…".into(), c.text_secondary));
        }
        if saved_read_only(self) {
            out.push(note(
                "The saved settings file could not be read. Its values are read-only.".into(),
                c.warning,
            ));
        }
        if self.host.is_none() {
            out.push(note(
                "No host configuration: only desktop preferences can be changed.".into(),
                c.warning,
            ));
        } else if !self.control {
            out.push(note(
                "This host is read-only (allow_control is off): only desktop preferences can be changed.".into(),
                c.warning,
            ));
        }
        if !self.preferences.read(cx).writable() {
            out.push(note(
                "desktop.json has no location or could not be read: preference changes last until Lotus closes."
                    .into(),
                c.warning,
            ));
        }
        if group == Group::McpAutomation && !self.root_status.mcp_status.as_str().is_empty() {
            out.push(note(
                self.root_status.mcp_status.as_str().to_string(),
                c.text_secondary,
            ));
        }
        if group == Group::Discord && self.preferences.read(cx).values().discord_presence {
            out.push(note(
                presence_text(&self.root_status.presence_status),
                c.text_secondary,
            ));
        }
        out
    }

    pub(super) fn card_reset_control(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let target = self.target.clone();
        let confirm = self.prefs.reset_card.as_ref() == Some(&target);
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(crate::ui_scale::ui_px(prefs::CONTROL_GAP, cx))
            .when(!confirm, |row| {
                row.child(
                    Button::new("reset-card-overrides", "Reset Card Overrides…")
                        .disabled(!saved_editable(self))
                        .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                            if view.target == target {
                                view.prefs.reset_card = Some(target.clone());
                                cx.notify();
                            }
                        })),
                )
            })
            .when(confirm, |row| {
                row.child("Clear all saved overrides for this card?")
                    .child(
                        Button::new("cancel-reset-card", "Cancel").on_click(cx.listener(
                            |view, _: &ClickEvent, _, cx| {
                                view.prefs.reset_card = None;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        Button::new("confirm-reset-card", "Reset to Global")
                            .disabled(!saved_editable(self))
                            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                if let Some(target) = view.prefs.reset_card.take() {
                                    view.reset_card(target, cx);
                                }
                                cx.notify();
                            })),
                    )
            })
    }

    /// One registry setting as a form row. Checkboxes carry their own label
    /// (HIG p. 348: checkboxes left-aligned in the control column).
    pub(super) fn form_row(
        &mut self,
        descriptor: &'static Descriptor,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> FormRow {
        let state = row_state(self, descriptor, cx);
        let key = descriptor.key.clone();
        let (control, labelled) = row_control(self, descriptor, &state, window, cx);
        let control = reveal_control(self, &key, control);
        let control = decorate_control(self, descriptor, &key, control, cx);
        let mut row = if labelled {
            FormRow::new(descriptor.label.clone(), control)
        } else {
            FormRow::control(control)
        };
        let note = row_note(self, descriptor, &state, &key);
        if !note.trim().is_empty() {
            row = row.note(note);
        }
        row.id(SharedString::from(format!("row-{key}")))
    }

    /// Text, numeric and structured values share the same editor lifecycle.
    fn value_field(
        &mut self,
        descriptor: &'static Descriptor,
        value: &Value,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Entity<TextField> {
        let shown = field_text(descriptor, value);
        let field = match self.prefs.fields.get(&descriptor.key) {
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
                let dirty = std::cell::Cell::new(false);
                let target = self.target.clone();
                cx.subscribe(&field, move |view, field, event: &TextFieldEvent, cx| {
                    if view.target != target
                        || view.prefs.fields.get(&descriptor.key) != Some(&field)
                    {
                        return;
                    }
                    if *event == TextFieldEvent::Changed {
                        dirty.set(true);
                        view.prefs.dirty.insert(descriptor.key.clone());
                        if view.prefs.field_errors.remove(&descriptor.key).is_some() {
                            cx.notify();
                        }
                        return;
                    }
                    if !dirty.replace(false) {
                        return;
                    }
                    view.prefs.dirty.remove(&descriptor.key);
                    let (current, source) = view.value(descriptor, cx);
                    if view.editable(descriptor, &source).is_err() {
                        return;
                    }
                    let input = field.read(cx).text();
                    match parse_field(descriptor, input) {
                        Ok(next) if next != current => view.write(descriptor, Some(next), cx),
                        Ok(_) => {}
                        Err(error) => {
                            view.prefs
                                .field_errors
                                .insert(descriptor.key.clone(), error);
                            cx.notify();
                        }
                    }
                })
                .detach();
                self.prefs
                    .fields
                    .insert(descriptor.key.clone(), field.clone());
                field
            }
        };
        let focused = field.read(cx).focus_handle(cx).is_focused(window);
        let invalid = self.prefs.field_errors.contains_key(&descriptor.key);
        field.update(cx, |f, cx| {
            if (!focused && !invalid || !enabled) && f.text() != shown {
                f.set_text(shown, cx);
            }
            f.set_disabled(!enabled, window, cx);
        });
        field
    }

    /// Publish every field whose text changed but whose submit or blur never
    /// ran. Quit calls this before the preferences queues flush, so the last
    /// typed value is not replaced by the previous committed one.
    pub(super) fn commit_pending(&mut self, cx: &mut Context<'_, Self>) {
        let dirty: Vec<String> = self.prefs.dirty.drain().collect();
        for key in dirty {
            let Some(descriptor) = Registry::builtin().get(&key) else {
                continue;
            };
            let Some(field) = self.prefs.fields.get(&key).cloned() else {
                continue;
            };
            let (current, source) = self.value(descriptor, cx);
            if self.editable(descriptor, &source).is_err() {
                continue;
            }
            match parse_field(descriptor, field.read(cx).text()) {
                Ok(next) if next != current => self.write(descriptor, Some(next), cx),
                Ok(_) => {}
                Err(error) => {
                    self.prefs.field_errors.insert(key, error);
                }
            }
        }
        cx.notify();
    }
}

/// The `lotus.input.preset` picker: builtins plus the presets from the
/// loaded report, with a `(missing)` entry when the saved preset name is
/// unknown. Returns the control element. Never panics.
fn preset_row(
    descriptor: &'static Descriptor,
    value: &Value,
    presets: &[String],
    enabled: bool,
    cx: &mut Context<'_, SettingsWindow>,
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
    PopUpButton::new("input-preset", descriptor.label.clone(), items)
        .selected(selected)
        .disabled(!enabled)
        .min_width(140.0)
        .on_choose(cx.listener(move |view, index: &usize, _, cx| {
            if let Some(name) = presets.get(*index) {
                view.write(descriptor, Some(Value::String(name.clone())), cx);
            }
        }))
        .into_any_element()
}

/// Boolean editor: labelled checkbox carrying its own label, so the row
/// itself is unlabelled. Returns the control element. Never panics.
fn bool_row(
    descriptor: &'static Descriptor,
    value: &Value,
    enabled: bool,
    cx: &mut Context<'_, SettingsWindow>,
) -> AnyElement {
    let key = descriptor.key.clone();
    Checkbox::new(
        SharedString::from(format!("toggle-{key}")),
        descriptor.label.clone(),
    )
    .checked(value.as_bool().unwrap_or(false))
    .disabled(!enabled)
    .on_change(cx.listener(move |view, state: &CheckState, _, cx| {
        view.write(descriptor, Some(Value::Bool(*state == CheckState::On)), cx);
    }))
    .into_any_element()
}

/// Choice editor for kinds with a fixed value list. Returns the control
/// element. Never panics.
fn enum_row(
    descriptor: &'static Descriptor,
    value: &Value,
    enabled: bool,
    cx: &mut Context<'_, SettingsWindow>,
) -> AnyElement {
    let key = descriptor.key.clone();
    let options = choices(&descriptor.kind).unwrap_or_default();
    let items = options
        .iter()
        .map(|o| SharedString::from(choice_text(descriptor, o)))
        .collect();
    let selected = options.iter().position(|o| *o == *value);
    PopUpButton::new(
        SharedString::from(format!("choice-{key}")),
        descriptor.label.clone(),
        items,
    )
    .selected(selected)
    .disabled(!enabled)
    .min_width(140.0)
    .on_choose(cx.listener(move |view, index: &usize, _, cx| {
        if let Some(choice) = options.get(*index) {
            view.write(descriptor, Some(choice.clone()), cx);
        }
    }))
    .into_any_element()
}

/// Numeric editor: the shared text field beside a stepper clamped to the
/// kind's limits. Returns the control element. `value_field` keeps one
/// field entity per key, so focus survives re-renders. Never panics.
fn number_row(
    view: &mut SettingsWindow,
    descriptor: &'static Descriptor,
    value: &Value,
    enabled: bool,
    window: &mut Window,
    cx: &mut Context<'_, SettingsWindow>,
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
    let field = view.value_field(descriptor, value, enabled, window, cx);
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
            .on_step(cx.listener(move |view, dir: &i32, _, cx| {
                let next = ((current + *dir as f64 * step) / step).round() * step;
                view.write(descriptor, Some(clamp(next)), cx);
            })),
        )
        .into_any_element()
}

/// Free-text and structured-value editor: the shared text field at the
/// wide width. Returns the control element. `value_field` keeps one
/// field entity per key, so focus survives re-renders. Never panics.
fn text_row(
    view: &mut SettingsWindow,
    descriptor: &'static Descriptor,
    value: &Value,
    enabled: bool,
    window: &mut Window,
    cx: &mut Context<'_, SettingsWindow>,
) -> AnyElement {
    let field = view.value_field(descriptor, value, enabled, window, cx);
    div()
        .w(crate::ui_scale::ui_px(260.0, cx))
        .child(field)
        .into_any_element()
}

/// The value, source and enablement of one row before its control is built.
fn row_state(
    view: &mut SettingsWindow,
    descriptor: &'static Descriptor,
    cx: &mut Context<'_, SettingsWindow>,
) -> RowState {
    let (value, source) = view.value(descriptor, cx);
    let editable = view.editable(descriptor, &source);
    let binding = matches!(descriptor.kind, Kind::Bindings { .. });
    let ready = !binding
        || (view.binding_editor.layout.is_some()
            && !view.binding_editor.pending.contains(&view.target));
    let overridden = match descriptor.owner {
        Owner::Desktop => value != descriptor.default,
        _ => source == view.target.layer(),
    };
    let card_value = matches!(view.target, Target::Card(_))
        && descriptor.owner.saved_in_layers()
        && source != "managed";
    let enabled = ready && editable.is_ok() && (!card_value || overridden);
    RowState {
        value,
        editable,
        binding,
        ready,
        overridden,
        card_value,
        enabled,
    }
}

/// The control for one row, and whether its label is shown beside it.
fn row_control(
    view: &mut SettingsWindow,
    descriptor: &'static Descriptor,
    state: &RowState,
    window: &mut Window,
    cx: &mut Context<'_, SettingsWindow>,
) -> (Div, bool) {
    let key = descriptor.key.clone();
    let mut control = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(crate::ui_scale::ui_px(prefs::CONTROL_GAP, cx));
    let mut labelled = true;
    match &descriptor.kind {
        _ if key == "lotus.input.preset" => {
            control = control.child(preset_row(
                descriptor,
                &state.value,
                &view.report_state.presets,
                state.enabled,
                cx,
            ));
        }
        Kind::Boolean => {
            labelled = false;
            control = control.child(bool_row(descriptor, &state.value, state.enabled, cx));
        }
        kind if choices(kind).is_some() => {
            control = control.child(enum_row(descriptor, &state.value, state.enabled, cx));
        }
        kind if stepper(kind).is_some() => {
            control = control.child(number_row(
                view,
                descriptor,
                &state.value,
                state.enabled,
                window,
                cx,
            ));
        }
        Kind::Bindings { .. } => {
            control = control.child(view.binding_row(descriptor, state.enabled, cx));
        }
        Kind::String { .. } | Kind::Json { .. } => {
            control = control.child(text_row(
                view,
                descriptor,
                &state.value,
                state.enabled,
                window,
                cx,
            ));
        }
        _ => {
            control = control.child(div().child(display(&state.value)));
        }
    }
    let control = control_actions(view, descriptor, state, &key, control, cx);
    (control, labelled)
}

/// Scroll the revealed setting into view, then clear the reveal.
fn reveal_control(view: &mut SettingsWindow, key: &str, mut control: Div) -> Div {
    if !view.prefs.reveal.is_some_and(|setting| setting.key == key) {
        return control;
    }
    view.prefs.reveal = None;
    let scroll = view.prefs.pane_scroll.clone();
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
    view: &mut SettingsWindow,
    descriptor: &'static Descriptor,
    key: &str,
    mut control: Div,
    cx: &mut Context<'_, SettingsWindow>,
) -> AnyElement {
    if let Some(error) = view.prefs.field_errors.get(key) {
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
fn row_note(
    view: &SettingsWindow,
    descriptor: &'static Descriptor,
    state: &RowState,
    key: &str,
) -> String {
    // Window-wide reasons (no host, read-only host) are stated once in
    // status_notes; rows add only their own.
    let window_wide = view.host.is_none() || !view.control;
    let mut note = match state.editable {
        Err(reason) if !(window_wide && descriptor.owner.saved_in_layers()) => {
            format!("{} {reason}", descriptor.description)
        }
        _ => descriptor.description.clone(),
    };
    if state.binding && view.binding_editor.layout.is_some() {
        let source = view.binding_source(descriptor);
        note = match state.editable {
            Err(reason) if !window_wide => format!("{source}. {reason}"),
            _ => source,
        };
    } else if state.card_value && view.report_state.report.is_some() {
        note.push_str(if state.overridden {
            " Overridden for this card."
        } else {
            " Inherited from Global."
        });
    }
    if let Some(pending) = view.pending_note(key) {
        if !note.is_empty() {
            note.push(' ');
        }
        note.push_str(&pending);
    } else if matches!(
        descriptor.apply,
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
    view: &mut SettingsWindow,
    descriptor: &'static Descriptor,
    state: &RowState,
    key: &str,
    mut control: Div,
    cx: &mut Context<'_, SettingsWindow>,
) -> Div {
    if state.overridden && state.enabled {
        control = control.child(
            Button::new(
                SharedString::from(format!("reset-{key}")),
                reset_label(&view.target, descriptor),
            )
            .size(ControlSize::Mini)
            .on_click(
                cx.listener(move |view, _: &ClickEvent, _, cx| view.write(descriptor, None, cx)),
            ),
        );
    } else if state.ready && state.card_value && state.editable.is_ok() {
        control = control.child(
            Button::new(SharedString::from(format!("override-{key}")), "Override")
                .size(ControlSize::Mini)
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    let (value, source) = view.value(descriptor, cx);
                    if matches!(view.target, Target::Card(_)) && source != view.target.layer() {
                        let value = if matches!(descriptor.kind, Kind::Bindings { .. }) {
                            serde_json::json!(view.bindings(descriptor))
                        } else {
                            value
                        };
                        view.write(descriptor, Some(value), cx);
                    }
                })),
        );
    }
    control
}
