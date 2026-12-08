//! The Breakpoints inspector view: the breakpoint manager and its forms.
//!
//! The panel holds the selected entry, the pending location and the open
//! form for the current target. Commands validate against the retained
//! list and leave through `Debug` intents, except Open in Memory, which
//! asks the window to jump the sibling memory panel.

use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, AnyElement, Context, Div, Entity, EventEmitter, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Window,
};
use lotus_protocol::debug::{BreakpointKind, Condition, DebugCommand as D};
use silvestris::controls::{ControlSize, PopUpButton, TextField};

use super::inspector_intent::InspectorIntent;
use super::panel_input::PanelInput;
use crate::desktop_controller::DebugStatus;
use crate::inspection::{BreakpointEntry, BreakpointList, Panel, SessionTarget};
use crate::lotus_window::command_palette;
use crate::theme;

const KINDS: [BreakpointKind; 4] = [
    BreakpointKind::Execute,
    BreakpointKind::Read,
    BreakpointKind::Write,
    BreakpointKind::Access,
];

fn kind_name(kind: BreakpointKind) -> &'static str {
    match kind {
        BreakpointKind::Execute => "Execute",
        BreakpointKind::Read => "Read",
        BreakpointKind::Write => "Write",
        BreakpointKind::Access => "Access",
    }
}

/// A pending breakpoint location, named for its fields (S19 discipline).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BreakpointLocation {
    pub(crate) address: u32,
    pub(crate) length: u32,
    pub(crate) kind: BreakpointKind,
}

/// Why breakpoint commands are blocked now, in check order.
pub(crate) fn breakpoint_block(
    summary: Option<&lotus_session::supervisor::SessionSummary>,
    controlled: bool,
    running: bool,
) -> Option<&'static str> {
    let Some(summary) = summary else {
        return Some("Session or guest changed");
    };
    if !controlled {
        Some("Control is disabled for this host")
    } else if summary.telemetry.desktop_debug_lease_blocked {
        Some("A different client holds the debugger lease")
    } else if !summary.telemetry.state.is_active() {
        Some("The worker is inactive")
    } else if running {
        Some("Waiting for the breakpoint command")
    } else {
        None
    }
}

/// One labelled text field. Shared by the inspector forms.
pub(crate) struct Input {
    field: Entity<TextField>,
    _subscription: Subscription,
}

impl Input {
    pub(crate) fn new(window: &mut Window, cx: &mut gpui::App, label: &str, text: String) -> Self {
        let field = command_palette::field(window, cx, label, "", false);
        field.update(cx, |field, cx| field.set_text(text, cx));
        Self {
            field,
            _subscription: Subscription::new(|| {}),
        }
    }

    pub(crate) fn field_entity(&self) -> Entity<TextField> {
        self.field.clone()
    }

    pub(crate) fn text<'a>(&self, cx: &'a gpui::App) -> &'a str {
        self.field.read(cx).text()
    }

    pub(crate) fn number<T: TryFrom<u64>>(&self, label: &str, cx: &gpui::App) -> Result<T, String> {
        crate::debugger_palette::parse_integer(self.text(cx).trim(), false)
            .ok()
            .and_then(|result| result.as_u64())
            .and_then(|n| T::try_from(n).ok())
            .ok_or_else(|| {
                format!("{label} requires an in-range decimal or 0x hexadecimal integer")
            })
    }

    pub(crate) fn render(&self, label: &str, cx: &gpui::App) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .text_color(theme::palette(cx).text_secondary)
            .child(label.to_owned())
            .child(self.field.clone())
    }
}

enum Form {
    Add {
        kind: BreakpointKind,
        address: Input,
        length: Input,
    },
    Edit(Box<Edit>),
    Remove {
        id: u64,
    },
}

struct Edit {
    id: u64,
    condition_kind: usize,
    process: Input,
    hit_after: Input,
    reference: Input,
    value: Input,
    mask_or_width: Input,
    log: Input,
}

impl Form {
    fn command(&self, list: &BreakpointList, cx: &gpui::App) -> Result<D, String> {
        let command = match self {
            Self::Add {
                kind,
                address,
                length,
            } => Self::add_command(*kind, address, length, list, cx)?,
            Self::Edit(edit) => Self::edit_command(edit, cx)?,
            Self::Remove { id } => D::BreakpointRemove { id: *id },
        };
        if let D::BreakpointConfigure { id, .. } | D::BreakpointRemove { id } = &command {
            if !list.breakpoints.iter().any(|entry| entry.id == *id) {
                return Err("This breakpoint is no longer listed".into());
            }
        }
        command.validate().map_err(str::to_owned)?;
        Ok(command)
    }

    fn add_command(
        kind: BreakpointKind,
        address: &Input,
        length: &Input,
        list: &BreakpointList,
        cx: &gpui::App,
    ) -> Result<D, String> {
        if kind != BreakpointKind::Execute && list.watchpoints.is_none() {
            return Err("The worker does not report watchpoint support".into());
        }
        if list
            .maximum
            .is_some_and(|max| list.breakpoints.len() >= max)
        {
            return Err("The worker's breakpoint list is full".into());
        }
        let address: u32 = address.number("Address", cx)?;
        let length = length.number("Length", cx)?;
        if kind == BreakpointKind::Execute {
            if !matches!(length, 2 | 4) || !address.is_multiple_of(length) {
                return Err(
                    "Use a 2-byte aligned Thumb address or a 4-byte aligned ARM address".into(),
                );
            }
        } else if u64::from(address) + u64::from(length) >= 1 << 32 {
            return Err("Watchpoint crosses the guest address boundary".into());
        }
        Ok(D::BreakpointSet {
            address,
            kind,
            length,
        })
    }

    fn edit_command(edit: &Edit, cx: &gpui::App) -> Result<D, String> {
        let condition = match edit.condition_kind {
            0 => None,
            1 => Some(Condition::RegisterEquals {
                register: edit.reference.number("Register", cx)?,
                value: edit.value.number("Value", cx)?,
                mask: if edit.mask_or_width.text(cx).trim().is_empty() {
                    u32::MAX
                } else {
                    edit.mask_or_width.number("Mask", cx)?
                },
            }),
            _ => {
                let width: u32 = edit.mask_or_width.number("Width", cx)?;
                let value: u64 = edit.value.number("Value", cx)?;
                if matches!(width, 1 | 2 | 4) && value >= (1_u64 << (8 * width)) {
                    return Err("Value does not fit the selected width".into());
                }
                Some(Condition::MemoryEquals {
                    address: edit.reference.number("Memory address", cx)?,
                    width,
                    value,
                })
            }
        };
        let log = edit.log.text(cx);
        if log.len() > 512 {
            return Err("Log text exceeds 512 bytes".into());
        }
        Ok(D::BreakpointConfigure {
            id: edit.id,
            process: (!edit.process.text(cx).trim().is_empty())
                .then(|| edit.process.number("Process ID", cx))
                .transpose()?,
            hit_after: edit.hit_after.number("Hit threshold", cx)?,
            condition,
            log: (!log.is_empty()).then(|| log.to_owned()),
        })
    }
}

/// The fields of an open edit form, for the mounted tests.
#[cfg(test)]
pub(crate) struct EditFields {
    pub(crate) hit_after: Entity<TextField>,
    pub(crate) reference: Entity<TextField>,
    pub(crate) value: Entity<TextField>,
    pub(crate) mask_or_width: Entity<TextField>,
    pub(crate) condition_kind: usize,
}

/// The Breakpoints inspector panel.
pub(crate) struct BreakpointsPanel {
    input: PanelInput,
    list: Option<BreakpointList>,
    snapshot_error: Option<String>,
    selected: Option<u64>,
    location: Option<BreakpointLocation>,
    form: Option<Form>,
    bound_target: Option<SessionTarget>,
}

impl BreakpointsPanel {
    pub(crate) fn new() -> Self {
        Self {
            input: PanelInput::empty(),
            list: None,
            snapshot_error: None,
            selected: None,
            location: None,
            form: None,
            bound_target: None,
        }
    }

    /// Push the current update. State bound to another target is dropped.
    pub(crate) fn set_snapshot(
        &mut self,
        input: PanelInput,
        list: Option<BreakpointList>,
        snapshot_error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.bound_target != input.target {
            self.bound_target = input.target.clone();
            self.selected = None;
            self.location = None;
            self.form = None;
        }
        self.input = input;
        self.list = list;
        self.snapshot_error = snapshot_error;
        cx.notify();
    }

    /// Jump to a breakpoint/watchpoint location (from CPU or Memory panels).
    pub(crate) fn jump_to(
        &mut self,
        target: &SessionTarget,
        location: BreakpointLocation,
        cx: &mut Context<Self>,
    ) {
        if self.input.target.as_ref() != Some(target) {
            return;
        }
        self.location = Some(location);
        self.selected = None;
        self.form = None;
        cx.emit(InspectorIntent::ShowPanel(Panel::Breakpoints));
        cx.notify();
    }

    fn summary(&self) -> Option<lotus_session::supervisor::SessionSummary> {
        let target = self.input.target.as_ref()?;
        target.resolve(&self.input.sessions).cloned()
    }

    fn running(&self) -> bool {
        let Some(target) = self.input.target.as_ref() else {
            return false;
        };
        self.input.history.iter().any(|request| {
            &request.target == target
                && request.panel == Panel::Breakpoints
                && matches!(request.status, DebugStatus::Running)
        })
    }

    fn blocked(&self) -> Option<&'static str> {
        breakpoint_block(
            self.summary().as_ref(),
            self.input.control.permits_mutation(),
            self.running(),
        )
    }

    fn selected_entry(&self) -> Option<&BreakpointEntry> {
        let list = self.list.as_ref()?;
        list.breakpoints
            .iter()
            .find(|entry| Some(entry.id) == self.selected)
            .or_else(|| {
                let location = self.location?;
                list.breakpoints.iter().find(|entry| {
                    if location.kind == BreakpointKind::Execute {
                        entry.kind == location.kind && entry.address == location.address
                    } else {
                        entry.kind != BreakpointKind::Execute
                            && location
                                .address
                                .checked_sub(entry.address)
                                .is_some_and(|offset| offset < entry.length)
                    }
                })
            })
    }

    fn open_form(
        &mut self,
        id: Option<u64>,
        remove: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.blocked().is_some() {
            return;
        }
        let Some(list) = self.list.clone() else {
            return;
        };
        let mut input = |label, text| Input::new(window, cx, label, text);
        let form = if let Some(id) = id {
            let Some(entry) = list.breakpoints.iter().find(|entry| entry.id == id) else {
                return;
            };
            if remove {
                Form::Remove { id }
            } else {
                let settings = entry.host_configuration.as_ref();
                let (condition_kind, reference, value, mask_or_width) =
                    match settings.and_then(|settings| settings.condition.as_ref()) {
                        Some(Condition::RegisterEquals {
                            register,
                            value,
                            mask,
                        }) => (
                            1,
                            register.to_string(),
                            format!("0x{value:x}"),
                            format!("0x{mask:x}"),
                        ),
                        Some(Condition::MemoryEquals {
                            address,
                            width,
                            value,
                        }) => (
                            2,
                            format!("0x{address:08x}"),
                            format!("0x{value:x}"),
                            width.to_string(),
                        ),
                        None => (0, String::new(), String::new(), String::new()),
                    };
                Form::Edit(Box::new(Edit {
                    id,
                    condition_kind,
                    process: input(
                        "Process ID",
                        settings
                            .and_then(|s| s.process)
                            .map_or_else(String::new, |p| p.to_string()),
                    ),
                    hit_after: input(
                        "Hit threshold",
                        settings.map_or(0, |s| s.hit_after).to_string(),
                    ),
                    reference: input("Register or memory address", reference),
                    value: input("Condition value", value),
                    mask_or_width: input("Register mask or memory width", mask_or_width),
                    log: input(
                        "Log text",
                        settings.and_then(|s| s.log.clone()).unwrap_or_default(),
                    ),
                }))
            }
        } else {
            let (address, length, kind) =
                self.location
                    .map_or((String::new(), 4, BreakpointKind::Execute), |location| {
                        (
                            format!("0x{:08x}", location.address),
                            location.length,
                            location.kind,
                        )
                    });
            Form::Add {
                kind,
                address: input("Address", address),
                length: input("Length", length.to_string()),
            }
        };
        self.form = Some(form);
        cx.notify();
    }

    fn apply_form(&mut self, cx: &mut Context<Self>) {
        if self.blocked().is_some() {
            return;
        }
        let Some(list) = self.list.clone() else {
            return;
        };
        let Some(command) = self
            .form
            .as_ref()
            .and_then(|form| form.command(&list, cx).ok())
        else {
            return;
        };
        self.form = None;
        if let Some(target) = self.input.target.clone() {
            cx.emit(InspectorIntent::Debug {
                target,
                panel: Panel::Breakpoints,
                command,
            });
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn bound_target(&self) -> Option<&SessionTarget> {
        self.bound_target.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn form_is_open(&self) -> bool {
        self.form.is_some()
    }

    #[cfg(test)]
    pub(crate) fn edit_fields(&self) -> Option<EditFields> {
        let Form::Edit(edit) = self.form.as_ref()? else {
            return None;
        };
        Some(EditFields {
            hit_after: edit.hit_after.field_entity(),
            reference: edit.reference.field_entity(),
            value: edit.value.field_entity(),
            mask_or_width: edit.mask_or_width.field_entity(),
            condition_kind: edit.condition_kind,
        })
    }
}

impl Default for BreakpointsPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl EventEmitter<InspectorIntent> for BreakpointsPanel {}

impl Render for BreakpointsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.form.is_some() {
            // Take the form out so listeners can mutate the panel.
            let form = self.form.take().expect("form checked");
            let element = self.render_form(&form, cx);
            self.form = Some(form);
            return element;
        }
        if self.input.target.is_none() {
            return div()
                .child("Select a session to inspect")
                .into_any_element();
        }
        if let Some(error) = &self.snapshot_error {
            return div().child(error.clone()).into_any_element();
        }
        let Some(list) = self.list.clone() else {
            return div().child("Loading breakpoints…").into_any_element();
        };
        self.render_manager(&list, cx)
    }
}

impl BreakpointsPanel {
    fn render_manager(&mut self, list: &BreakpointList, cx: &mut Context<Self>) -> AnyElement {
        let palette = theme::palette(cx);
        let blocked = self.blocked();
        let full = list
            .maximum
            .is_some_and(|max| list.breakpoints.len() >= max);
        let mut toolbar = div().flex().items_center().flex_wrap().gap_1().child(
            crate::lotus_window::small_button_helper(
                "breakpoint-add",
                "Add…",
                crate::lotus_window::Tone::Plain,
                blocked.is_none() && !full,
            )
            .on_click(
                cx.listener(move |panel, _, window, cx| panel.open_form(None, false, window, cx)),
            ),
        );
        if let Some(entry) = self.selected_entry().cloned() {
            let address = entry.address;
            let target = self.input.target.clone().expect("manager needs a target");
            toolbar = toolbar.child(
                crate::lotus_window::small_button_helper(
                    "breakpoint-open-memory",
                    "Open in Memory",
                    crate::lotus_window::Tone::Plain,
                    true,
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(InspectorIntent::JumpToMemory {
                        target: target.clone(),
                        address,
                    });
                })),
            );
            for (button, label, remove) in [
                ("breakpoint-configure", "Configure…", false),
                ("breakpoint-remove", "Remove…", true),
            ] {
                let id = entry.id;
                toolbar = toolbar.child(
                    crate::lotus_window::small_button_helper(
                        button,
                        label,
                        crate::lotus_window::Tone::Plain,
                        blocked.is_none(),
                    )
                    .on_click(cx.listener(move |panel, _, window, cx| {
                        panel.open_form(Some(id), remove, window, cx)
                    })),
                );
            }
        }
        let mut body = div()
            .flex()
            .flex_col()
            .gap_1()
            .px_2()
            .py_1()
            .text_size(px(palette.small_size))
            .child(toolbar)
            .child(format!(
                "{} breakpoints{}",
                list.breakpoints.len(),
                list.maximum
                    .map_or_else(String::new, |max| format!(" · capacity {max}"))
            ))
            .when_some(blocked, |body, message| body.child(message))
            .when_some(list.execution_mode.as_ref(), |body, mode| {
                body.child(format!("Worker execution · {}", mode.replace('_', " ")))
            })
            .child(match list.watchpoints.as_deref() {
                Some("instruction_step_when_armed") => {
                    "Watchpoints use instruction stepping while armed"
                }
                Some(_) => "Watchpoints available",
                None => "Watchpoint support unavailable",
            });
        if self.selected_entry().is_none() {
            if let Some(location) = self.location {
                let label = if location.kind == BreakpointKind::Execute {
                    "execute breakpoint"
                } else {
                    "watchpoint"
                };
                body = body.child(format!("No {label} at 0x{:08x}", location.address));
            }
        }
        if let Some(entry) = self.selected_entry() {
            body = body.child(breakpoint_details(entry));
        }
        let mut rows = div()
            .id("breakpoint-rows")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .text_size(px(palette.small_size));
        for entry in &list.breakpoints {
            let id = entry.id;
            let label = format!(
                "#{id} · 0x{:08x} · {} · {} bytes · {} hits",
                entry.address,
                kind_name(entry.kind),
                entry.length,
                entry
                    .hits
                    .map_or_else(|| "unknown".into(), |hits| hits.to_string())
            );
            let is_selected = self
                .selected_entry()
                .is_some_and(|selected| selected.id == id);
            rows = rows.child(
                div()
                    .id(("breakpoint", id as usize))
                    .debug_selector(move || format!("breakpoint-{id}"))
                    .px_2()
                    .py_1()
                    .font_family(palette.mono)
                    .cursor_pointer()
                    .when(is_selected, |row| row.bg(palette.action_pressed))
                    .hover(|row| row.bg(palette.action_hover))
                    .child(label)
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        panel.selected = Some(id);
                        panel.location = None;
                        cx.notify();
                    })),
            );
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(body)
            .child(rows)
            .into_any_element()
    }

    fn render_form(&mut self, form: &Form, cx: &mut Context<Self>) -> AnyElement {
        let palette = theme::palette(cx);
        let list = self.list.clone().unwrap_or_else(|| BreakpointList {
            breakpoints: Vec::new(),
            execution_mode: None,
            watchpoints: None,
            maximum: None,
        });
        let blocked = self.blocked();
        let mut body = div()
            .id("breakpoint-form")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap_2()
            .px_3()
            .py_2()
            .text_size(px(palette.ui_size));
        let submit = match form {
            Form::Add {
                kind,
                address,
                length,
            } => {
                let kinds = if list.watchpoints.is_some() {
                    &KINDS[..]
                } else {
                    &KINDS[..1]
                };
                body = body
                    .child(
                        PopUpButton::new(
                            "breakpoint-kind",
                            "Breakpoint kind",
                            kinds.iter().map(|kind| kind_name(*kind).into()).collect(),
                        )
                        .size(ControlSize::Small)
                        .selected(kinds.iter().position(|value| value == kind))
                        .on_choose(cx.listener(
                            move |panel, index: &usize, _, cx| {
                                if let Some(Form::Add { kind, .. }) = panel.form.as_mut() {
                                    if let Some(value) = KINDS.get(*index) {
                                        *kind = *value;
                                        cx.notify();
                                    }
                                }
                            },
                        )),
                    )
                    .child(address.render("Virtual address", cx))
                    .child(length.render(
                        if *kind == BreakpointKind::Execute {
                            "Instruction width (2 or 4 bytes)"
                        } else {
                            "Watch length (1–65,536 bytes)"
                        },
                        cx,
                    ))
                    .when(
                        *kind != BreakpointKind::Execute
                            && list.watchpoints.as_deref() == Some("instruction_step_when_armed"),
                        |body| {
                            body.child("The worker instruction-steps while a watchpoint is armed.")
                        },
                    );
                "Create"
            }
            Form::Edit(edit) => {
                let known = list
                    .breakpoints
                    .iter()
                    .find(|entry| entry.id == edit.id)
                    .and_then(|entry| entry.host_configuration.as_ref())
                    .is_some();
                body = body
                    .child(format!("Configure breakpoint #{}", edit.id))
                    .when(!known, |body| body.child("Previous settings unavailable. Apply replaces the entire configuration."))
                    .child(edit.process.render("Process ID (blank for any)", cx))
                    .child(edit.hit_after.render("Hit threshold (0 for every hit)", cx))
                    .child(
                        PopUpButton::new(
                            "breakpoint-condition",
                            "Condition",
                            ["Always", "Register equals", "Memory equals"].map(SharedString::from).to_vec(),
                        )
                        .size(ControlSize::Small)
                        .selected(Some(edit.condition_kind))
                        .on_choose(cx.listener(move |panel, index: &usize, _, cx| {
                            if let Some(Form::Edit(edit)) = panel.form.as_mut() {
                                if edit.condition_kind != *index && *index < 3 {
                                    edit.condition_kind = *index;
                                    for input in [&edit.reference, &edit.value, &edit.mask_or_width] {
                                        input.field.update(cx, |field, cx| field.set_text(String::new(), cx));
                                    }
                                    cx.notify();
                                }
                            }
                        })),
                    );
                if edit.condition_kind != 0 {
                    let register = edit.condition_kind == 1;
                    body = body
                        .child(edit.reference.render(
                            if register {
                                "Register index (0–16)"
                            } else {
                                "Memory address"
                            },
                            cx,
                        ))
                        .child(edit.value.render("Expected value", cx))
                        .child(edit.mask_or_width.render(
                            if register {
                                "Mask (blank for all bits)"
                            } else {
                                "Width (1, 2, 4 or 8 bytes)"
                            },
                            cx,
                        ));
                }
                body = body.child(edit.log.render("Log text (blank to stop on a match)", cx));
                "Apply"
            }
            Form::Remove { id } => {
                body = body.child(format!("Remove breakpoint #{id}?"));
                "Remove"
            }
        };
        let command = form.command(&list, cx);
        let allowed = blocked.is_none() && command.is_ok();
        let footer = div()
            .px_2()
            .py_2()
            .flex()
            .flex_wrap()
            .gap_1()
            .child(
                crate::lotus_window::small_button_helper(
                    "breakpoint-cancel",
                    "Cancel",
                    crate::lotus_window::Tone::Plain,
                    true,
                )
                .on_click(cx.listener(move |panel, _, _, cx| {
                    panel.form = None;
                    cx.notify();
                })),
            )
            .child(
                crate::lotus_window::small_button_helper(
                    "breakpoint-submit",
                    submit,
                    if submit == "Remove" {
                        crate::lotus_window::Tone::Danger
                    } else {
                        crate::lotus_window::Tone::Primary
                    },
                    allowed,
                )
                .on_click(cx.listener(move |panel, _, _, cx| panel.apply_form(cx))),
            );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(body)
            .when_some(
                blocked.map(str::to_owned).or_else(|| command.err()),
                |panel, message| {
                    panel.child(
                        div()
                            .px_2()
                            .text_size(px(palette.small_size))
                            .text_color(palette.text_secondary)
                            .child(message),
                    )
                },
            )
            .child(footer)
            .into_any_element()
    }
}

fn breakpoint_details(entry: &BreakpointEntry) -> Div {
    let Some(settings) = &entry.host_configuration else {
        return div().child("Conditions, process filter and log settings unavailable");
    };
    let condition = match &settings.condition {
        None => "Always".into(),
        Some(Condition::RegisterEquals {
            register,
            value,
            mask,
        }) => {
            format!("Register {register} & 0x{mask:08x} = 0x{value:08x}")
        }
        Some(Condition::MemoryEquals {
            address,
            width,
            value,
        }) => {
            format!("{width} bytes at 0x{address:08x} = 0x{value:x}")
        }
    };
    let process = settings
        .process
        .map_or_else(|| "any".into(), |id| id.to_string());
    div()
        .child(format!(
            "Process {process} · hit threshold {}",
            settings.hit_after
        ))
        .child(div().child(condition))
        .when_some(
            settings.log.as_ref().filter(|log| !log.is_empty()),
            |details, log| details.child(div().truncate().child(format!("Log · {log}"))),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(controlled: bool, playing: bool) -> lotus_session::supervisor::SessionSummary {
        let mut telemetry = lotus_session::telemetry::Telemetry::new();
        telemetry.state = if playing {
            lotus_session::SessionState::Running
        } else {
            lotus_session::SessionState::Paused
        };
        telemetry.playing = playing;
        let _ = controlled;
        lotus_session::supervisor::SessionSummary {
            info: lotus_session::supervisor::SessionInfo {
                id: "fixture".into(),
                kind: lotus_session::supervisor::SessionKind::Secondary { parent: None },
                asset: Some("fixture.3dsx".into()),
                created_unix_ms: 1,
            },
            telemetry,
        }
    }

    #[test]
    fn block_reasons_follow_check_order() {
        assert_eq!(
            breakpoint_block(None, true, false),
            Some("Session or guest changed")
        );
        assert_eq!(
            breakpoint_block(Some(&summary(false, false)), false, false),
            Some("Control is disabled for this host")
        );
        assert_eq!(
            breakpoint_block(Some(&summary(true, false)), true, true),
            Some("Waiting for the breakpoint command")
        );
        assert_eq!(
            breakpoint_block(Some(&summary(true, false)), true, false),
            None,
            "a controlled session may set breakpoints"
        );
    }

    #[test]
    fn a_watchpoint_location_matches_a_covering_entry() {
        let list = BreakpointList {
            breakpoints: vec![crate::inspection::BreakpointEntry {
                id: 5,
                address: 0x1000,
                length: 4,
                kind: BreakpointKind::Write,
                hits: None,
                host_configuration: None,
            }],
            maximum: None,
            execution_mode: None,
            watchpoints: Some("available".into()),
        };
        let panel = BreakpointsPanel {
            list: Some(list),
            location: Some(BreakpointLocation {
                address: 0x1002,
                length: 1,
                kind: BreakpointKind::Access,
            }),
            ..BreakpointsPanel::new()
        };
        let entry = panel.selected_entry().expect("covering watchpoint");
        assert_eq!(entry.id, 5, "an access at +2 lands in the write watchpoint");
    }

    #[test]
    fn an_execute_location_needs_exact_address_and_kind() {
        let list = BreakpointList {
            breakpoints: vec![crate::inspection::BreakpointEntry {
                id: 5,
                address: 0x1000,
                length: 4,
                kind: BreakpointKind::Write,
                hits: None,
                host_configuration: None,
            }],
            maximum: None,
            execution_mode: None,
            watchpoints: Some("available".into()),
        };
        let panel = BreakpointsPanel {
            list: Some(list),
            location: Some(BreakpointLocation {
                address: 0x1000,
                length: 4,
                kind: BreakpointKind::Execute,
            }),
            ..BreakpointsPanel::new()
        };
        assert!(
            panel.selected_entry().is_none(),
            "an execute at a watchpoint address is not a match"
        );
    }
}
