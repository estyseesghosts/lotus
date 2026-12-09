//! The Commands inspector view: the debugger command palette.
//!
//! The palette resolves an operation form (or raw JSON) into a prepared
//! command, checks it against the session, and runs it through the
//! window's inspector dispatch (confirmation included).

use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, relative, AnyElement, AppContext, Context, Div, Entity, EventEmitter,
    InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window,
};
use lotus_protocol::debug::DebugCommand;
use silvestris::controls::{Button, ControlSize, PopUpButton, TextField, TextFieldEvent};

use super::inspector_intent::InspectorIntent;
use super::panel_input::PanelInput;
use crate::debugger_palette::{self as palette, Field, Kind, Operation};
use crate::inspection::{Panel, SessionTarget};
use crate::session_tree;
use crate::theme;

/// A labelled text field, as the inspector forms use.
pub(crate) fn field(
    window: &mut Window,
    cx: &mut gpui::App,
    label: &str,
    hint: &str,
    search: bool,
) -> Entity<TextField> {
    let label = label.to_owned();
    let hint = hint.to_owned();
    cx.new(|cx| {
        let mut field = TextField::new(window, cx);
        field.set_size(ControlSize::Small, cx);
        field.set_label(label, cx);
        field.set_placeholder(hint, cx);
        field.set_search(search, cx);
        field
    })
}

/// One argument slot in the selected operation's form.
enum Argument {
    Text {
        entity: Entity<TextField>,
        _subscription: Subscription,
    },
    Choice(usize),
}

/// A prepared command ready to run.
struct Prepared {
    operation: &'static Operation,
    command: DebugCommand,
    json: String,
}

fn choices(field: &Field) -> &[String] {
    static BOOLEAN: std::sync::OnceLock<[String; 2]> = std::sync::OnceLock::new();
    match &field.kind {
        Kind::Boolean => BOOLEAN.get_or_init(|| ["true".into(), "false".into()]),
        Kind::Choice(choices) => choices,
        _ => &[],
    }
}

/// Why a prepared command cannot run, in check order.
pub(crate) fn palette_block(
    operation: &Operation,
    command: &DebugCommand,
    summary: Option<&lotus_session::supervisor::SessionSummary>,
    control: super::panel_input::ControlState,
    assets: &[String],
) -> Option<String> {
    if operation.route == "external only" || operation.route == "unavailable" {
        return Some(operation.note.to_owned());
    }
    let Some(summary) = summary else {
        return Some("Session or guest changed".into());
    };
    if !summary.telemetry.state.is_active() {
        return Some("The worker is inactive".into());
    }
    if lotus_session::supervisor::debug_requires_control(command)
        && matches!(control, super::panel_input::ControlState::Denied)
    {
        return Some("Control is disabled for this host".into());
    }
    if command.mutates()
        && (summary.telemetry.desktop_debug_lease_blocked
            || matches!(control, super::panel_input::ControlState::LeaseBlocked))
    {
        return Some("A different client holds the debugger lease".into());
    }
    if matches!(
        command,
        DebugCommand::Load { asset } | DebugCommand::LoadSymbols { asset } | DebugCommand::AssetMount { asset, .. }
            | DebugCommand::InstallCia { asset } | DebugCommand::ContentTransform { asset, .. }
            if !assets.iter().any(|approved| approved == asset)
    ) {
        return Some("Choose an asset approved for this host".into());
    }
    command.required_feature().and_then(|feature| {
        (!summary.telemetry.worker_features.contains(feature))
            .then(|| format!("Unsupported · worker does not advertise {feature}"))
    })
}

/// Which surface the palette shows: the command list or one command's form.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PaletteSurface {
    Browsing,
    Form,
}

/// The debugger command palette panel.
pub(crate) struct CommandPalette {
    input: PanelInput,
    search: Entity<TextField>,
    raw_json: Entity<TextField>,
    raw: bool,
    surface: PaletteSurface,
    selected: Option<&'static Operation>,
    fields: Vec<Argument>,
    prepared: Result<Prepared, String>,
    preview: bool,
    _search_subscription: Subscription,
    _raw_subscription: Subscription,
    bound_target: Option<SessionTarget>,
    assets: std::sync::Arc<[String]>,
}

impl CommandPalette {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<'_, Self>) -> Self {
        let search = field(window, cx, "Search commands", "Search commands", true);
        let raw_json = field(
            window,
            cx,
            "Command JSON",
            r#"{"operation":"status"}"#,
            false,
        );
        let search_subscription = cx.subscribe(&search, |_, _, _, cx| cx.notify());
        let raw_subscription = cx.subscribe(&raw_json, |panel, _, event: &TextFieldEvent, cx| {
            if *event == TextFieldEvent::Changed {
                panel.prepare(cx);
                cx.notify();
            }
        });
        Self {
            input: PanelInput::empty(),
            search,
            raw_json,
            raw: false,
            surface: PaletteSurface::Browsing,
            selected: None,
            fields: Vec::new(),
            prepared: Err("Choose a command".into()),
            preview: false,
            _search_subscription: search_subscription,
            _raw_subscription: raw_subscription,
            bound_target: None,
            assets: std::sync::Arc::default(),
        }
    }

    /// Push the current update, with the host's approved asset handles.
    pub(crate) fn set_input_with_assets(
        &mut self,
        input: PanelInput,
        assets: std::sync::Arc<[String]>,
        cx: &mut Context<'_, Self>,
    ) {
        self.assets = assets;
        self.set_input(input, cx);
    }

    /// Push the current update.
    pub(crate) fn set_input(&mut self, input: PanelInput, cx: &mut Context<'_, Self>) {
        if self.bound_target != input.target {
            self.bound_target = input.target.clone();
            self.selected = None;
            self.fields.clear();
            self.surface = PaletteSurface::Browsing;
            self.raw = false;
            self.preview = false;
            self.prepared = Err("Choose a command".into());
        }
        self.input = input;
        cx.notify();
    }

    fn summary(&self) -> Option<lotus_session::supervisor::SessionSummary> {
        let target = self.input.target.as_ref()?;
        target.resolve(&self.input.sessions).cloned()
    }

    fn select(
        &mut self,
        operation: &'static Operation,
        _target: &SessionTarget,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.selected = Some(operation);
        self.surface = PaletteSurface::Form;
        self.fields = operation
            .fields
            .iter()
            .map(|spec| {
                if !choices(spec).is_empty() {
                    return Argument::Choice(0);
                }
                let hint = spec
                    .default
                    .as_ref()
                    .map_or_else(|| spec.hint().into(), |value| format!("Default {value}"));
                let entity = field(window, cx, &spec.name, &hint, false);
                let subscription = cx.subscribe(&entity, |panel, _, event: &TextFieldEvent, cx| {
                    if *event == TextFieldEvent::Changed {
                        panel.prepare(cx);
                        cx.notify();
                    }
                });
                Argument::Text {
                    entity,
                    _subscription: subscription,
                }
            })
            .collect();
        self.prepare(cx);
    }

    fn prepare(&mut self, cx: &gpui::App) {
        let command = if self.raw {
            palette::parse_json(self.raw_json.read(cx).text())
        } else if let Some(op) = self.selected {
            let args = op
                .fields
                .iter()
                .zip(&self.fields)
                .map(|(field, arg)| match arg {
                    Argument::Choice(index) => choices(field)
                        .get(index.wrapping_sub(1))
                        .map(String::as_str)
                        .unwrap_or_default(),
                    Argument::Text { entity, .. } => entity.read(cx).text(),
                })
                .collect::<Vec<_>>();
            op.parse(&args)
        } else {
            Err("Choose a command".into())
        };
        self.prepared = command.and_then(|command| {
            let operation = self
                .selected
                .filter(|_| !self.raw)
                .or_else(|| palette::operation(&command))
                .ok_or("Unknown debugger operation")?;
            let json = serde_json::to_string_pretty(&command).map_err(|error| error.to_string())?;
            Ok(Prepared {
                operation,
                command,
                json,
            })
        });
    }

    fn blocked(&self, prepared: &Prepared) -> Option<String> {
        palette_block(
            prepared.operation,
            &prepared.command,
            self.summary().as_ref(),
            self.input.control,
            &self.assets,
        )
    }

    fn run(&self, cx: &mut Context<'_, Self>) {
        if let (Some(target), Ok(prepared)) = (&self.input.target, &self.prepared) {
            if self.blocked(prepared).is_none() {
                cx.emit(InspectorIntent::Debug {
                    target: target.clone(),
                    panel: Panel::Commands,
                    command: prepared.command.clone(),
                });
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn search_field(&self) -> Entity<TextField> {
        self.search.clone()
    }

    #[cfg(test)]
    pub(crate) fn prepared_command(&self) -> Option<DebugCommand> {
        self.prepared
            .as_ref()
            .ok()
            .map(|prepared| prepared.command.clone())
    }

    #[cfg(test)]
    pub(crate) fn prepared_blocked(&self) -> Option<String> {
        self.prepared
            .as_ref()
            .ok()
            .and_then(|prepared| self.blocked(prepared))
    }

    #[cfg(test)]
    pub(crate) fn selected_name(&self) -> Option<&'static str> {
        self.selected.map(|op| op.name.as_str())
    }

    #[cfg(test)]
    pub(crate) fn prepare_for_test(&mut self, cx: &gpui::App) {
        self.prepare(cx);
    }

    #[cfg(test)]
    pub(crate) fn prepared_is_err(&self) -> bool {
        self.prepared.is_err()
    }

    #[cfg(test)]
    pub(crate) fn raw_field(&self) -> Entity<TextField> {
        self.raw_json.clone()
    }

    #[cfg(test)]
    pub(crate) fn text_fields(&self) -> Vec<Entity<TextField>> {
        self.fields
            .iter()
            .filter_map(|arg| match arg {
                Argument::Text { entity, .. } => Some(entity.clone()),
                Argument::Choice(_) => None,
            })
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn select_for_test(
        &mut self,
        operation: &'static Operation,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let target = self.input.target.clone().expect("palette bound");
        self.select(operation, &target, window, cx);
    }
}

impl EventEmitter<InspectorIntent> for CommandPalette {}

impl Render for CommandPalette {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let Some(target) = self.input.target.clone() else {
            return div()
                .child("Select a session to inspect")
                .into_any_element();
        };
        let Some(summary) = self.summary() else {
            return div().into_any_element();
        };
        let _palette = theme::palette(cx);
        let control = if !self.input.control.permits_mutation() {
            "Host read-only"
        } else if summary.telemetry.desktop_debug_lease_blocked {
            "Debugger lease held by another client"
        } else {
            "Host control enabled"
        };
        let mut form = self.palette_header(&target, &summary, control, cx);
        if self.raw {
            form = form.child(div().flex_none().child(self.raw_json.clone()));
        } else if self.surface == PaletteSurface::Browsing {
            return form
                .child(
                    div()
                        .id("palette-search-input")
                        .debug_selector(|| "palette-search-input".to_string())
                        .flex_none()
                        .child(self.search.clone()),
                )
                .child(self.render_search(cx))
                .into_any_element();
        } else if let Some(op) = self.selected {
            form = form.child(self.render_arguments(op, cx));
        }
        self.palette_footer(form, cx)
    }
}

impl CommandPalette {
    fn palette_footer(
        &self,
        mut form: gpui::Stateful<Div>,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let palette = theme::palette(cx);
        let ready = &self.prepared;
        let blocked = ready
            .as_ref()
            .ok()
            .and_then(|prepared| self.blocked(prepared));
        let external = !self.raw && self.selected.is_some_and(|op| op.route == "external only");
        let status = blocked
            .clone()
            .or_else(|| ready.as_ref().err().filter(|_| !external).cloned());
        form = form.when_some(status, |form, message| {
            form.child(
                div()
                    .text_size(px(palette.small_size))
                    .text_color(palette.text_secondary)
                    .child(message.clone()),
            )
        });
        form = self.prepared_notes(form, cx);
        form.child(
            div()
                .flex()
                .gap_2()
                .when(!self.raw && ready.is_ok(), |row| {
                    row.child(
                        crate::lotus_window::small_button_helper(
                            "palette-preview",
                            if self.preview {
                                "Hide JSON"
                            } else {
                                "Preview JSON"
                            },
                            crate::lotus_window::Tone::Plain,
                            true,
                        )
                        .on_click(cx.listener(move |panel, _, _, cx| {
                            panel.preview = !panel.preview;
                            cx.notify();
                        })),
                    )
                })
                .child(
                    crate::lotus_window::small_button_helper(
                        "palette-run",
                        "Run command",
                        crate::lotus_window::Tone::Primary,
                        ready.is_ok() && blocked.is_none(),
                    )
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        panel.run(cx);
                        cx.notify();
                    })),
                ),
        )
        .into_any_element()
    }
}

impl CommandPalette {
    fn prepared_notes(
        &self,
        mut form: gpui::Stateful<Div>,
        cx: &mut Context<'_, Self>,
    ) -> gpui::Stateful<Div> {
        let palette = theme::palette(cx);
        let ready = &self.prepared;
        if let Ok(prepared) = ready {
            if lotus_session::supervisor::debug_requires_control(&prepared.command) {
                let message = if prepared.command.mutates() {
                    "Requires control. Running this command can change guest or session state."
                } else {
                    "Requires control of this host service."
                };
                form = form.child(
                    div()
                        .text_size(px(palette.small_size))
                        .text_color(palette.warning)
                        .child(message),
                );
            }
            if let Some(feature) = prepared.command.required_feature() {
                form = form.child(
                    div()
                        .text_size(px(palette.small_size))
                        .child(format!("Worker feature · {feature}")),
                );
            }
            if self.preview || self.raw {
                form = form.child(
                    div()
                        .id("palette-json-preview")
                        .max_h(crate::ui_scale::ui_px(96.0, cx))
                        .overflow_scroll()
                        .font_family(palette.mono)
                        .text_size(px(palette.mono_size))
                        .child(prepared.json.clone()),
                );
            }
        }
        form
    }

    fn palette_header(
        &self,
        target: &SessionTarget,
        summary: &lotus_session::supervisor::SessionSummary,
        control: &'static str,
        cx: &mut Context<'_, Self>,
    ) -> gpui::Stateful<Div> {
        let palette = theme::palette(cx);
        div()
            .id(if self.raw {
                "palette-raw-form"
            } else if self.surface == PaletteSurface::Browsing {
                "palette-command-search"
            } else {
                "palette-command-form"
            })
            .flex()
            .flex_col()
            .gap_2()
            .px_2()
            .py_2()
            .max_h(relative(0.65))
            .overflow_y_scroll()
            .border_b_1()
            .border_color(palette.border)
            .child(
                div()
                    .text_size(px(palette.small_size))
                    .text_color(palette.text_secondary)
                    .child(format!(
                        "{} {} · {} · guest epoch {}",
                        session_tree::session_label(&summary.info),
                        session_tree::short_id(&target.id),
                        summary.telemetry.backend_name,
                        target.epoch,
                    )),
            )
            .child(
                div()
                    .text_size(px(palette.small_size))
                    .text_color(palette.text_secondary)
                    .child(control),
            )
            .child(
                div().flex().justify_end().child(
                    crate::lotus_window::small_button_helper(
                        "palette-mode",
                        if self.raw { "Command form" } else { "Raw JSON" },
                        crate::lotus_window::Tone::Plain,
                        true,
                    )
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        panel.raw = !panel.raw;
                        panel.prepare(cx);
                        cx.notify();
                    })),
                ),
            )
    }

    fn argument_row(
        &self,
        op: &'static Operation,
        index: usize,
        spec: &Field,
        field: &Argument,
        cx: &mut Context<'_, Self>,
    ) -> Div {
        let palette = theme::palette(cx);

        let label = format!(
            "{}{}",
            spec.name.replace('_', " "),
            if spec.required { "" } else { " (optional)" }
        );
        let mut row = div()
            .flex()
            .flex_col()
            .gap_1()
            .text_size(px(palette.small_size))
            .child(label.clone());
        if !spec.description.is_empty() {
            row = row.child(
                div()
                    .text_color(palette.text_secondary)
                    .child(spec.description.clone()),
            );
        }
        match field {
            Argument::Text { entity, .. } if spec.name == "asset" => {
                let assets = self.assets.clone();
                if assets.is_empty() {
                    row = row.child("No approved assets are available");
                } else {
                    let input = entity.clone();
                    let selected = assets.iter().position(|a| a == input.read(cx).text());
                    row = row.child(
                        PopUpButton::new(
                            ("palette-asset", index),
                            "Approved asset",
                            assets.iter().cloned().map(SharedString::from).collect(),
                        )
                        .selected(selected)
                        .on_choose(cx.listener(
                            move |_, index: &usize, _, cx| {
                                if let Some(asset) = assets.get(*index) {
                                    input.update(cx, |input, cx| input.set_text(asset.clone(), cx));
                                }
                            },
                        )),
                    );
                }
            }
            Argument::Text { entity, .. } => row = row.child(entity.clone()),
            Argument::Choice(selected) => {
                let initial = if spec.required {
                    "Choose a value"
                } else {
                    "Unset"
                };
                row = row.child(
                    PopUpButton::new(
                        ("palette-option", index),
                        label,
                        std::iter::once(initial.into())
                            .chain(choices(spec).iter().map(SharedString::from))
                            .collect(),
                    )
                    .selected(Some(*selected))
                    .on_choose(cx.listener(
                        move |panel, choice: &usize, _, cx| {
                            if panel.selected.is_some_and(|active| active.name == op.name) {
                                if let Some(Argument::Choice(selected)) =
                                    panel.fields.get_mut(index)
                                {
                                    *selected = *choice;
                                    panel.prepare(cx);
                                    cx.notify();
                                }
                            }
                        },
                    )),
                );
            }
        }
        row
    }

    fn render_search(&self, cx: &mut Context<'_, Self>) -> Div {
        let query = self.search.read(cx).text().to_ascii_lowercase();
        let palette = theme::palette(cx);
        let mut list = div().flex().flex_col().items_start().gap_1();
        let mut group = None;
        for op in palette::catalogue().iter().filter(|op| op.matches(&query)) {
            if group != Some(op.group) {
                group = Some(op.group);
                list = list.child(
                    div()
                        .pt_1()
                        .text_size(px(palette.small_size))
                        .text_color(palette.text_secondary)
                        .child(op.group),
                );
            }
            list = list.child(
                Button::new(format!("palette-op-{}", op.name), op.name.replace('_', " "))
                    .size(ControlSize::Small)
                    .on_click(cx.listener(move |panel, _, window, cx| {
                        let target = panel.input.target.clone().expect("palette bound");
                        panel.select(op, &target, window, cx);
                        cx.notify();
                    })),
            );
        }
        if group.is_none() {
            list = list.child("No matching commands");
        }
        list
    }

    fn render_arguments(&self, op: &'static Operation, cx: &mut Context<'_, Self>) -> Div {
        let palette = theme::palette(cx);
        let mut form = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_size(px(palette.ui_size))
                            .child(op.name.replace('_', " ")),
                    )
                    .child(
                        crate::lotus_window::small_button_helper(
                            "palette-find",
                            "Find command",
                            crate::lotus_window::Tone::Plain,
                            true,
                        )
                        .on_click(cx.listener(move |panel, _, _, cx| {
                            panel.surface = PaletteSurface::Browsing;
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .text_size(px(palette.small_size))
                    .text_color(palette.text_secondary)
                    .child(format!("{} · {}", op.group, op.permission)),
            );
        if op.feature != "-" {
            form = form.child(
                div()
                    .text_size(px(palette.small_size))
                    .child(format!("Feature requirement · {}", op.feature)),
            );
        }
        if op.route == "external only" {
            return form.child(div().text_size(px(palette.small_size)).child(op.note));
        }
        for (index, (spec, field)) in op.fields.iter().zip(&self.fields).enumerate() {
            form = form.child(self.argument_row(op, index, spec, field, cx));
        }
        form
    }
}
