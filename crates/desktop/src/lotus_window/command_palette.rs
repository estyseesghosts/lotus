use gpui::{Entity, Subscription};
use silvestris::controls::{Button, ControlSize, PopUpButton, TextField, TextFieldEvent};

use super::{
    div, px, relative, session_tree, small_button_helper, theme, AnyElement, Context, LotusWindow,
    Panel, SessionTarget, SharedString, Tone, Window, D,
};
use crate::debugger_palette::{self as palette, Field, Kind, Operation};
use lotus_session::supervisor::debug_requires_control;

use gpui::prelude::FluentBuilder;
use gpui::{
    AppContext, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
};

pub(super) struct CommandPalette {
    search: Entity<TextField>,
    raw_json: Entity<TextField>,
    raw: bool,
    browsing: bool,
    selected: Option<&'static Operation>,
    fields: Vec<Argument>,
    prepared: Result<Prepared, String>,
    preview: bool,
    _search_subscription: Subscription,
    _raw_subscription: Subscription,
}

struct Prepared {
    operation: &'static Operation,
    command: D,
    json: String,
}

enum Argument {
    Text {
        entity: Entity<TextField>,
        _subscription: Subscription,
    },
    Choice(usize),
}

pub(super) fn field(
    window: &mut Window,
    cx: &mut Context<LotusWindow>,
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

fn choices(field: &Field) -> &[String] {
    static BOOLEAN: std::sync::OnceLock<[String; 2]> = std::sync::OnceLock::new();
    match &field.kind {
        Kind::Boolean => BOOLEAN.get_or_init(|| ["true".into(), "false".into()]),
        Kind::Choice(choices) => choices,
        _ => &[],
    }
}

impl CommandPalette {
    fn new(target: &SessionTarget, window: &mut Window, cx: &mut Context<LotusWindow>) -> Self {
        let search = field(window, cx, "Search commands", "Search commands", true);
        let raw_json = field(
            window,
            cx,
            "Command JSON",
            r#"{"operation":"status"}"#,
            false,
        );
        let search_subscription = cx.subscribe(&search, |_, _, _, cx| cx.notify());
        let raw_subscription = Self::observe_arguments(target, &raw_json, cx);
        Self {
            search,
            raw_json,
            raw: false,
            browsing: true,
            selected: None,
            fields: Vec::new(),
            prepared: Err("Choose a command".into()),
            preview: false,
            _search_subscription: search_subscription,
            _raw_subscription: raw_subscription,
        }
    }

    fn observe_arguments(
        target: &SessionTarget,
        entity: &Entity<TextField>,
        cx: &mut Context<LotusWindow>,
    ) -> Subscription {
        let target = target.clone();
        cx.subscribe(entity, move |view, _, event: &TextFieldEvent, cx| {
            if *event == TextFieldEvent::Changed {
                if let Some(palette) = view.command_palettes.get_mut(&target) {
                    palette.prepare(cx);
                    cx.notify();
                }
            }
        })
    }

    fn select(
        &mut self,
        target: &SessionTarget,
        operation: &'static Operation,
        window: &mut Window,
        cx: &mut Context<LotusWindow>,
    ) {
        self.selected = Some(operation);
        self.browsing = false;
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
                let subscription = Self::observe_arguments(target, &entity, cx);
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
}

impl LotusWindow {
    pub(super) fn ensure_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.inspection_panel == Panel::Commands {
            if let Some(target) = self.inspection_target() {
                self.command_palettes
                    .entry(target.clone())
                    .or_insert_with(|| CommandPalette::new(&target, window, cx));
            }
        }
    }

    fn palette_block(&self, target: &SessionTarget, prepared: &Prepared) -> Option<String> {
        let operation = prepared.operation;
        if operation.route == "external only" || operation.route == "unavailable" {
            return Some(operation.note.to_owned());
        }
        let Some(summary) = target.resolve(&self.sessions) else {
            return Some("Session or guest changed".into());
        };
        if !summary.telemetry.state.is_active() {
            return Some("The worker is inactive".into());
        }
        if debug_requires_control(&prepared.command) && !self.control {
            return Some("Control is disabled for this host".into());
        }
        if prepared.command.mutates() && summary.telemetry.desktop_debug_lease_blocked {
            return Some("A different client holds the debugger lease".into());
        }
        if matches!(&prepared.command,
            D::Load { asset } | D::LoadSymbols { asset } | D::AssetMount { asset, .. }
            | D::InstallCia { asset } | D::ContentTransform { asset, .. }
            if !self.assets.contains(asset))
        {
            return Some("Choose an asset approved for this host".into());
        }
        prepared.command.required_feature().and_then(|feature| {
            (!summary.telemetry.worker_features.contains(feature))
                .then(|| format!("Unsupported · worker does not advertise {feature}"))
        })
    }

    fn run_palette(&mut self, target: &SessionTarget, window: &mut Window, cx: &mut Context<Self>) {
        if self.inspection_panel != Panel::Commands
            || self.inspection_target().as_ref() != Some(target)
        {
            return;
        }
        if let Some(prepared) = self
            .command_palettes
            .get(target)
            .and_then(|palette| palette.prepared.as_ref().ok())
            .filter(|prepared| self.palette_block(target, prepared).is_none())
        {
            self.dispatch_inspector_command(
                target,
                Panel::Commands,
                prepared.command.clone(),
                window,
                cx,
            );
        }
    }

    pub(super) fn render_command_palette(
        &self,
        target: &SessionTarget,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let state = self.command_palettes.get(target)?;
        let summary = target.resolve(&self.sessions)?;
        let theme = theme::palette(cx);
        let control = if !self.control {
            "Host read-only"
        } else if summary.telemetry.desktop_debug_lease_blocked {
            "Debugger lease held by another client"
        } else {
            "Host control enabled"
        };
        let toggle_target = target.clone();
        let mut form = div()
            .id(if state.raw {
                "palette-raw-form"
            } else if state.browsing {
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
            .border_color(theme.border)
            .child(
                div()
                    .text_size(px(theme.small_size))
                    .text_color(theme.text_secondary)
                    .child(format!(
                        "{} {} · {} · guest epoch {}",
                        self.session_name(&target.id),
                        session_tree::short_id(&target.id),
                        summary.telemetry.backend_name,
                        target.epoch,
                    )),
            )
            .child(
                div()
                    .text_size(px(theme.small_size))
                    .text_color(theme.text_secondary)
                    .child(control),
            )
            .child(
                div().flex().justify_end().child(
                    small_button_helper(
                        "palette-mode",
                        if state.raw {
                            "Command form"
                        } else {
                            "Raw JSON"
                        },
                        Tone::Plain,
                        true,
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if let Some(palette) = view.command_palettes.get_mut(&toggle_target) {
                            palette.raw = !palette.raw;
                            palette.prepare(cx);
                            cx.notify();
                        }
                    })),
                ),
            );
        if state.raw {
            form = form.child(div().flex_none().child(state.raw_json.clone()));
        } else if state.browsing {
            return Some(
                form.child(
                    div()
                        .id("palette-search-input")
                        .debug_selector(|| "palette-search-input".to_string())
                        .flex_none()
                        .child(state.search.clone()),
                )
                .child(self.render_palette_search(state, target, cx))
                .into_any_element(),
            );
        } else if let Some(op) = state.selected {
            form = form.child(self.render_palette_arguments(state, op, target, cx));
        }

        let ready = state.prepared.as_ref();
        let blocked = ready
            .ok()
            .and_then(|prepared| self.palette_block(target, prepared));
        let external = !state.raw && state.selected.is_some_and(|op| op.route == "external only");
        let status = blocked
            .as_ref()
            .or_else(|| ready.err().filter(|_| !external));
        form = form.when_some(status, |form, message| {
            form.child(
                div()
                    .text_size(px(theme.small_size))
                    .text_color(theme.text_secondary)
                    .child(message.clone()),
            )
        });
        if let Ok(prepared) = ready {
            if debug_requires_control(&prepared.command) {
                let message = if prepared.command.mutates() {
                    "Requires control. Running this command can change guest or session state."
                } else {
                    "Requires control of this host service."
                };
                form = form.child(
                    div()
                        .text_size(px(theme.small_size))
                        .text_color(theme.warning)
                        .child(message),
                );
            }
            if let Some(feature) = prepared.command.required_feature() {
                form = form.child(
                    div()
                        .text_size(px(theme.small_size))
                        .child(format!("Worker feature · {feature}")),
                );
            }
            if state.preview || state.raw {
                form = form.child(
                    div()
                        .id("palette-json-preview")
                        .max_h(crate::ui_scale::ui_px(96.0, cx))
                        .overflow_scroll()
                        .font_family(theme.mono)
                        .text_size(px(theme.mono_size))
                        .child(prepared.json.clone()),
                );
            }
        }
        let run_target = target.clone();
        let toggle_target = target.clone();
        Some(
            form.child(
                div()
                    .flex()
                    .gap_2()
                    .when(!state.raw && ready.is_ok(), |row| {
                        row.child(
                            small_button_helper(
                                "palette-preview",
                                if state.preview {
                                    "Hide JSON"
                                } else {
                                    "Preview JSON"
                                },
                                Tone::Plain,
                                true,
                            )
                            .on_click(cx.listener(
                                move |view, _, _, cx| {
                                    if let Some(palette) =
                                        view.command_palettes.get_mut(&toggle_target)
                                    {
                                        palette.preview = !palette.preview;
                                        cx.notify();
                                    }
                                },
                            )),
                        )
                    })
                    .child(
                        small_button_helper(
                            "palette-run",
                            "Run command",
                            Tone::Primary,
                            ready.is_ok() && blocked.is_none(),
                        )
                        .on_click(cx.listener(
                            move |view, _, window, cx| {
                                view.run_palette(&run_target, window, cx);
                                cx.notify();
                            },
                        )),
                    ),
            )
            .into_any_element(),
        )
    }

    fn render_palette_search(
        &self,
        state: &CommandPalette,
        target: &SessionTarget,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let query = state.search.read(cx).text().to_ascii_lowercase();
        let theme = theme::palette(cx);
        let mut list = div().flex().flex_col().items_start().gap_1();
        let mut group = None;
        for op in palette::catalogue().iter().filter(|op| op.matches(&query)) {
            if group != Some(op.group) {
                group = Some(op.group);
                list = list.child(
                    div()
                        .pt_1()
                        .text_size(px(theme.small_size))
                        .text_color(theme.text_secondary)
                        .child(op.group),
                );
            }
            let target = target.clone();
            list = list.child(
                Button::new(format!("palette-op-{}", op.name), op.name.replace('_', " "))
                    .size(ControlSize::Small)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        if let Some(palette) = view.command_palettes.get_mut(&target) {
                            palette.select(&target, op, window, cx);
                            cx.notify();
                        }
                    })),
            );
        }
        if group.is_none() {
            list = list.child("No matching commands");
        }
        list
    }

    fn render_palette_arguments(
        &self,
        state: &CommandPalette,
        op: &'static Operation,
        target: &SessionTarget,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = theme::palette(cx);
        let browse_target = target.clone();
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
                            .text_size(px(theme.ui_size))
                            .child(op.name.replace('_', " ")),
                    )
                    .child(
                        small_button_helper("palette-find", "Find command", Tone::Plain, true)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                if let Some(palette) = view.command_palettes.get_mut(&browse_target)
                                {
                                    palette.browsing = true;
                                    window.refresh();
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .child(
                div()
                    .text_size(px(theme.small_size))
                    .text_color(theme.text_secondary)
                    .child(format!("{} · {}", op.group, op.permission)),
            );
        if op.feature != "-" {
            form = form.child(
                div()
                    .text_size(px(theme.small_size))
                    .child(format!("Feature requirement · {}", op.feature)),
            );
        }
        if op.route == "external only" {
            return form.child(div().text_size(px(theme.small_size)).child(op.note));
        }
        for (index, (spec, field)) in op.fields.iter().zip(&state.fields).enumerate() {
            let label = format!(
                "{}{}",
                spec.name.replace('_', " "),
                if spec.required { "" } else { " (optional)" }
            );
            let mut row = div()
                .flex()
                .flex_col()
                .gap_1()
                .text_size(px(theme.small_size))
                .child(label.clone());
            if !spec.description.is_empty() {
                row = row.child(
                    div()
                        .text_color(theme.text_secondary)
                        .child(spec.description.clone()),
                );
            }
            match field {
                Argument::Text { entity, .. } if spec.name == "asset" => {
                    if self.assets.is_empty() {
                        row = row.child("No approved assets are available");
                    } else {
                        let assets = self.assets.clone();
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
                                        input.update(cx, |input, cx| {
                                            input.set_text(asset.clone(), cx)
                                        });
                                    }
                                },
                            )),
                        );
                    }
                }
                Argument::Text { entity, .. } => row = row.child(entity.clone()),
                Argument::Choice(selected) => {
                    let target = target.clone();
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
                            move |view, choice: &usize, _, cx| {
                                if let Some(state) = view.command_palettes.get_mut(&target) {
                                    if state.selected.is_some_and(|active| active.name == op.name) {
                                        if let Some(Argument::Choice(selected)) =
                                            state.fields.get_mut(index)
                                        {
                                            *selected = *choice;
                                            state.prepare(cx);
                                            cx.notify();
                                        }
                                    }
                                }
                            },
                        )),
                    );
                }
            }
            form = form.child(row);
        }
        form
    }
}

#[cfg(test)]
fn palette_prepare(
    entity: &Entity<LotusWindow>,
    cx: &mut gpui::VisualTestContext,
    target: &SessionTarget,
    operation: &str,
    args: &[(&str, &str)],
) {
    let op = palette::catalogue()
        .iter()
        .find(|op| op.name == operation)
        .unwrap();
    cx.update(|window, cx| {
        entity.update(cx, |view, cx| {
            let palette = view.command_palettes.get_mut(target).unwrap();
            palette.select(target, op, window, cx);
            for (field, input) in op.fields.iter().zip(palette.fields.iter_mut()) {
                let Some((_, value)) = args.iter().find(|(name, _)| *name == field.name) else {
                    continue;
                };
                match input {
                    Argument::Text { entity, .. } => {
                        entity.update(cx, |field, cx| field.set_text((*value).to_owned(), cx));
                    }
                    Argument::Choice(index) => {
                        *index = choices(field)
                            .iter()
                            .position(|choice| choice == value)
                            .unwrap()
                            + 1;
                    }
                }
            }
            palette.prepare(cx);
            assert!(
                palette.prepared.is_ok(),
                "{operation}: {:?}",
                palette.prepared.as_ref().err()
            );
            cx.notify();
        });
    });
}

#[cfg(test)]
fn palette_click(cx: &mut gpui::VisualTestContext, id: &'static str) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let bounds = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing {id}"));
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
}

#[cfg(test)]
fn palette_result(
    entity: &Entity<LotusWindow>,
    cx: &mut gpui::VisualTestContext,
    target: &SessionTarget,
    operation: &str,
    key: &str,
    expected: &str,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let done = cx.update(|_, cx| {
            entity.update(cx, |view, cx| {
                view.poll(cx);
                let Some(request) = &view.debug_request else {
                    return false;
                };
                if request.operation != operation || request.target != *target {
                    return false;
                }
                match &request.status {
                    crate::desktop_controller::DebugStatus::Finished { view, .. } => {
                        assert!(
                            view.rows
                                .iter()
                                .any(|row| row.key == key && row.value.contains(expected)),
                            "{operation} missing {key} = {expected}: {:?}",
                            view.rows
                        );
                        true
                    }
                    crate::desktop_controller::DebugStatus::Failed { message, .. } => {
                        panic!("{operation}: {message}")
                    }
                    _ => false,
                }
            })
        });
        if done {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{operation} timed out"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[cfg(test)]
pub(super) fn exercise_guest_tools(
    entity: &Entity<LotusWindow>,
    cx: &mut gpui::VisualTestContext,
    target: &SessionTarget,
) {
    cx.update(|window, cx| {
        entity.update(cx, |view, cx| {
            view.show_panel(Panel::Commands, cx);
            view.ensure_command_palette(window, cx);
        });
    });
    palette_prepare(
        entity,
        cx,
        target,
        "cheat_add",
        &[
            ("name", "Lotus acceptance"),
            ("code", "00100000 00000000"),
            ("comments", "Owned paused fixture"),
            ("enabled", "false"),
        ],
    );
    palette_click(cx, "palette-run");
    palette_result(
        entity,
        cx,
        target,
        "cheat_add",
        ".cheats[0].name",
        "Lotus acceptance",
    );

    palette_prepare(entity, cx, target, "cheats", &[]);
    palette_click(cx, "palette-run");
    palette_result(entity, cx, target, "cheats", "#0", "Disabled");

    palette_prepare(
        entity,
        cx,
        target,
        "cheat_enable",
        &[("index", "0"), ("enabled", "true")],
    );
    palette_click(cx, "palette-run");
    palette_result(
        entity,
        cx,
        target,
        "cheat_enable",
        ".cheats[0].enabled",
        "true",
    );

    palette_prepare(entity, cx, target, "cheat_remove", &[("index", "0")]);
    palette_click(cx, "palette-run");
    assert!(
        cx.debug_bounds("silvestris-alert").is_some(),
        "remove confirmation sheet is open"
    );
    cx.update(|_, cx| {
        assert_eq!(
            entity.read(cx).debug_request.as_ref().unwrap().operation,
            "cheat_enable",
            "no remove request while the sheet is open"
        );
    });
    cx.simulate_keystrokes("escape");
    assert!(
        cx.debug_bounds("silvestris-alert").is_none(),
        "Escape dismisses the confirmation"
    );
    palette_click(cx, "palette-run");
    palette_click(cx, "confirm");
    palette_result(entity, cx, target, "cheat_remove", ".total", "0");

    palette_prepare(
        entity,
        cx,
        target,
        "storage_browse",
        &[
            ("area", "nand"),
            ("path", "\"\""),
            ("offset", "0"),
            ("limit", "16"),
        ],
    );
    palette_click(cx, "palette-run");
    palette_result(entity, cx, target, "storage_browse", ".area", "nand");
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::lotus_window::*;
    use gpui::{Focusable, TestAppContext};
    use lotus_session::{supervisor::SessionInfo, telemetry::Telemetry};

    /// Detached mounted-palette fixture (G3): one paused CITnLO session
    /// at epoch 2 with the debugger command palette invoked.
    fn open_mounted_palette() -> (
        Entity<LotusWindow>,
        &'static mut gpui::VisualTestContext,
        SessionTarget,
    ) {
        let app: &'static mut TestAppContext = Box::leak(Box::new(TestAppContext::single()));
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::GEIST_DARK),
                cx,
            )
        });
        let (view, cx) = app.add_window_view(|window, cx| {
            let mut view = test_preview(window, cx);
            let mut telemetry = Telemetry::new();
            telemetry.state = SessionState::Paused;
            telemetry.epoch = 2;
            telemetry.backend_name = "CITnLO".into();
            view.sessions = Arc::new(vec![SessionSummary {
                info: SessionInfo {
                    id: "fixture".into(),
                    kind: SessionKind::Secondary { parent: None },
                    asset: Some("fixture.3dsx".into()),
                    created_unix_ms: 1,
                },
                telemetry,
            }]);
            view.selection.select("fixture");
            view.selection.publish_inspected("fixture");
            view.invoke_global(shared_commands::GlobalCommand::DebuggerCommands, window, cx);
            view
        });
        cx.simulate_resize(gpui::size(px(1400.), px(900.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let old_target = cx.update(|_, cx| view.read(cx).inspection_target().unwrap());
        (view, cx, old_target)
    }

    /// Click the filtered read_memory entry, assert the form state, then
    /// type address 0x10000 and length 16 into its fields.
    fn open_read_memory_form(
        view: &Entity<LotusWindow>,
        cx: &mut gpui::VisualTestContext,
        old_target: &SessionTarget,
    ) {
        let item = cx
            .debug_bounds("palette-op-read_memory")
            .expect("filtered command");
        cx.simulate_click(item.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let fields = cx.update(|_, cx| {
            let state = &view.read(cx).command_palettes[old_target];
            assert_eq!(
                state.selected.unwrap().name,
                "read_memory",
                "read_memory is the selected operation"
            );
            assert!(state.prepared.is_err(), "blank form is not prepared");
            state
                .fields
                .iter()
                .map(|argument| match argument {
                    Argument::Text { entity, .. } => entity.clone(),
                    Argument::Choice(_) => panic!("both read arguments are numeric"),
                })
                .collect::<Vec<_>>()
        });
        cx.update(|window, cx| {
            window.focus(&fields[0].read(cx).focus_handle(cx), cx);
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("0 x 1 0 0 0 0");
        cx.update(|window, cx| {
            window.focus(&fields[1].read(cx).focus_handle(cx), cx);
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("1 6");
        cx.run_until_parked();
    }

    /// Switch to raw JSON mode, paste the gpu_configure document, and let
    /// the palette prepare it.
    fn prepare_gpu_configure(
        view: &Entity<LotusWindow>,
        cx: &mut gpui::VisualTestContext,
        old_target: &SessionTarget,
    ) {
        let raw_mode = cx.debug_bounds("palette-mode").unwrap();
        cx.simulate_click(raw_mode.center(), gpui::Modifiers::default());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let raw = view.read(cx).command_palettes[old_target].raw_json.clone();
            window.focus(&raw.read(cx).focus_handle(cx), cx);
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                r#"{"operation":"gpu_configure","enabled":true,"stop_events":[],"capture":"draws"}"#.into(),
            ));
        });
        cx.simulate_keystrokes("ctrl-v");
    }

    #[test]
    fn palette_search_filters_op_and_focuses_search_input() {
        let (view, cx, old_target) = open_mounted_palette();
        let search_bounds = cx.debug_bounds("palette-search-input").unwrap();
        assert!(
            search_bounds.size.height > px(0.),
            "search input has a positive height"
        );
        cx.simulate_click(search_bounds.center(), gpui::Modifiers::default());
        cx.update(|window, cx| {
            let search = view.read(cx).command_palettes[&old_target].search.clone();
            assert!(
                search.read(cx).focus_handle(cx).is_focused(window),
                "search click makes it the input target"
            );
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("r e a d");
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert_eq!(
                view.read(cx).command_palettes[&old_target]
                    .search
                    .read(cx)
                    .text(),
                "read",
                "typed query is in the search field"
            );
        });
        assert!(
            cx.debug_bounds("palette-op-write_memory").is_none(),
            "write_memory is filtered out by the read query"
        );
        open_read_memory_form(&view, cx, &old_target);
    }

    #[test]
    fn palette_form_typing_prepares_read_memory_without_guest_input() {
        let (view, cx, old_target) = open_mounted_palette();
        let search_bounds = cx.debug_bounds("palette-search-input").unwrap();
        cx.simulate_click(search_bounds.center(), gpui::Modifiers::default());
        cx.simulate_keystrokes("r e a d");
        cx.run_until_parked();
        open_read_memory_form(&view, cx, &old_target);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            let ready = view.command_palettes[&old_target]
                .prepared
                .as_ref()
                .unwrap();
            assert!(
                matches!(
                    ready.command,
                    D::ReadMemory {
                        address: 0x10000,
                        length: 16
                    }
                ),
                "typed form prepares read_memory at 0x10000 for 16 bytes"
            );
            assert!(
                view.palette_block(&old_target, ready).is_none(),
                "prepared read is not blocked"
            );
            assert!(
                view.input.held_keys().is_empty(),
                "typing must not reach guest input"
            );
        });
    }

    #[test]
    fn palette_raw_gpu_configure_blocks_on_control_feature_and_lease() {
        let (view, cx, old_target) = open_mounted_palette();
        let search_bounds = cx.debug_bounds("palette-search-input").unwrap();
        cx.simulate_click(search_bounds.center(), gpui::Modifiers::default());
        cx.simulate_keystrokes("r e a d");
        cx.run_until_parked();
        open_read_memory_form(&view, cx, &old_target);
        prepare_gpu_configure(&view, cx, &old_target);
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                let ready = view.command_palettes[&old_target]
                    .prepared
                    .as_ref()
                    .unwrap();
                assert!(
                    matches!(
                        ready.command,
                        D::GpuConfigure {
                            capture: Some(GpuCapture::Draws),
                            ..
                        }
                    ),
                    "raw JSON prepares gpu_configure with draws capture"
                );
                assert!(
                    view.palette_block(&old_target, ready)
                        .unwrap()
                        .contains("Control is disabled"),
                    "blocked while control is disabled"
                );
                view.control = true;
                assert!(
                    view.palette_block(&old_target, ready)
                        .unwrap()
                        .contains("gpu_capture_levels"),
                    "blocked on the missing worker feature"
                );
                Arc::make_mut(&mut view.sessions)[0]
                    .telemetry
                    .worker_features = Arc::new(BTreeSet::from(["gpu_capture_levels".into()]));
                assert!(
                    view.palette_block(&old_target, ready).is_none(),
                    "unblocked once the feature is present"
                );
                Arc::make_mut(&mut view.sessions)[0]
                    .telemetry
                    .desktop_debug_lease_blocked = true;
                assert!(
                    view.palette_block(&old_target, ready)
                        .unwrap()
                        .contains("lease"),
                    "blocked while the debug lease is held elsewhere"
                );
            });
        });
    }

    #[test]
    fn palette_epoch_change_isolates_old_target_form() {
        let (view, cx, old_target) = open_mounted_palette();
        let search_bounds = cx.debug_bounds("palette-search-input").unwrap();
        cx.simulate_click(search_bounds.center(), gpui::Modifiers::default());
        cx.simulate_keystrokes("r e a d");
        cx.run_until_parked();
        open_read_memory_form(&view, cx, &old_target);
        prepare_gpu_configure(&view, cx, &old_target);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                Arc::make_mut(&mut view.sessions)[0].telemetry.epoch += 1;
                view.ensure_command_palette(window, cx);
                let current = view.inspection_target().unwrap();
                assert!(
                    view.command_palettes[&current].selected.is_none(),
                    "new epoch starts with no palette selection"
                );
                assert!(
                    view.palette_block(
                        &old_target,
                        view.command_palettes[&old_target]
                            .prepared
                            .as_ref()
                            .unwrap()
                    )
                    .is_some(),
                    "old epoch form is blocked from acting"
                );
            });
        });
    }
}
