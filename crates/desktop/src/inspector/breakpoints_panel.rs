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
use lotus_protocol::debug::{BreakpointKind, Condition};
use silvestris::controls::{ControlSize, PopUpButton, TextField};

use super::breakpoints_form::{Edit, Form};
use super::inspector_intent::InspectorIntent;
use super::panel_input::{EditGate, PanelInput};
use crate::desktop_controller::DebugStatus;
use crate::inspection::{BreakpointEntry, BreakpointList, Panel, SessionTarget};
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
    gate: EditGate,
) -> Option<&'static str> {
    let Some(summary) = summary else {
        return Some("Session or guest changed");
    };
    if matches!(gate, EditGate::Denied) {
        Some("Control is disabled for this host")
    } else if summary.telemetry.desktop_debug_lease_blocked {
        Some("A different client holds the debugger lease")
    } else if !summary.telemetry.state.is_active() {
        Some("The worker is inactive")
    } else if matches!(gate, EditGate::Busy) {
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
        let field = super::field(window, cx, label, "", false);
        field.update(cx, |field, cx| field.set_text(text, cx));
        Self {
            field,
            _subscription: Subscription::new(|| {}),
        }
    }

    #[cfg(test)]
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
#[derive(Default)]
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
    /// Push the current update. State bound to another target is dropped.
    pub(crate) fn set_snapshot(
        &mut self,
        input: PanelInput,
        list: Option<BreakpointList>,
        snapshot_error: Option<String>,
        cx: &mut Context<'_, Self>,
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
        cx: &mut Context<'_, Self>,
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
            self.input.control.gate(self.running()),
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
        cx: &mut Context<'_, Self>,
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

    fn apply_form(&mut self, cx: &mut Context<'_, Self>) {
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

impl EventEmitter<InspectorIntent> for BreakpointsPanel {}

impl Render for BreakpointsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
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
    fn manager_toolbar(
        &self,
        _list: &BreakpointList,
        blocked: Option<&'static str>,
        full: bool,
        cx: &mut Context<'_, Self>,
    ) -> Div {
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
        toolbar
    }

    fn manager_rows(
        &self,
        list: &BreakpointList,
        cx: &mut Context<'_, Self>,
    ) -> gpui::Stateful<Div> {
        let palette = theme::palette(cx);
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
        rows
    }

    fn render_manager(&mut self, list: &BreakpointList, cx: &mut Context<'_, Self>) -> AnyElement {
        let palette = theme::palette(cx);
        let blocked = self.blocked();
        let full = list
            .maximum
            .is_some_and(|max| list.breakpoints.len() >= max);
        let toolbar = self.manager_toolbar(list, blocked, full, cx);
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
        let rows = self.manager_rows(list, cx);
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(body)
            .child(rows)
            .into_any_element()
    }

    fn add_fields(
        &self,
        mut body: gpui::Stateful<Div>,
        kind: BreakpointKind,
        address: &Input,
        length: &Input,
        list: &BreakpointList,
        cx: &mut Context<'_, Self>,
    ) -> (gpui::Stateful<Div>, &'static str) {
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
                .selected(kinds.iter().position(|value| *value == kind))
                .on_choose(cx.listener(move |panel, index: &usize, _, cx| {
                    if let Some(Form::Add {
                        kind: form_kind, ..
                    }) = panel.form.as_mut()
                    {
                        if let Some(value) = KINDS.get(*index) {
                            *form_kind = *value;
                            cx.notify();
                        }
                    }
                })),
            )
            .child(address.render("Virtual address", cx))
            .child(length.render(
                if kind == BreakpointKind::Execute {
                    "Instruction width (2 or 4 bytes)"
                } else {
                    "Watch length (1–65,536 bytes)"
                },
                cx,
            ))
            .when(
                kind != BreakpointKind::Execute
                    && list.watchpoints.as_deref() == Some("instruction_step_when_armed"),
                |body| body.child("The worker instruction-steps while a watchpoint is armed."),
            );
        (body, "Create")
    }

    fn edit_form_fields(
        &self,
        edit: &Edit,
        mut body: gpui::Stateful<Div>,
        list: &BreakpointList,
        cx: &mut Context<'_, Self>,
    ) -> (gpui::Stateful<Div>, &'static str) {
        let known = list
            .breakpoints
            .iter()
            .find(|entry| entry.id == edit.id)
            .and_then(|entry| entry.host_configuration.as_ref())
            .is_some();
        body = body
            .child(format!("Configure breakpoint #{}", edit.id))
            .when(!known, |body| {
                body.child(
                    "Previous settings unavailable. Apply replaces the entire configuration.",
                )
            })
            .child(edit.process.render("Process ID (blank for any)", cx))
            .child(edit.hit_after.render("Hit threshold (0 for every hit)", cx))
            .child(
                PopUpButton::new(
                    "breakpoint-condition",
                    "Condition",
                    ["Always", "Register equals", "Memory equals"]
                        .map(SharedString::from)
                        .to_vec(),
                )
                .size(ControlSize::Small)
                .selected(Some(edit.condition_kind))
                .on_choose(cx.listener(move |panel, index: &usize, _, cx| {
                    if let Some(Form::Edit(edit)) = panel.form.as_mut() {
                        if edit.condition_kind != *index && *index < 3 {
                            edit.condition_kind = *index;
                            for input in [&edit.reference, &edit.value, &edit.mask_or_width] {
                                input
                                    .field
                                    .update(cx, |field, cx| field.set_text(String::new(), cx));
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
        (body, "Apply")
    }

    fn form_footer(&self, submit: &'static str, allowed: bool, cx: &mut Context<'_, Self>) -> Div {
        div()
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
            )
    }

    fn render_form(&mut self, form: &Form, cx: &mut Context<'_, Self>) -> AnyElement {
        let palette = theme::palette(cx);
        let list = self.list.clone().unwrap_or_else(|| BreakpointList {
            breakpoints: Vec::new(),
            execution_mode: None,
            watchpoints: None,
            maximum: None,
        });
        let blocked = self.blocked();
        let body = div()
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
        let (body, submit) = match form {
            Form::Add {
                kind,
                address,
                length,
            } => self.add_fields(body, *kind, address, length, &list, cx),
            Form::Edit(edit) => self.edit_form_fields(edit, body, &list, cx),
            Form::Remove { id } => (body.child(format!("Remove breakpoint #{id}?")), "Remove"),
        };
        let command = form.command(&list, cx);
        let allowed = blocked.is_none() && command.is_ok();
        let footer = self.form_footer(submit, allowed, cx);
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

    fn summary(playing: bool) -> lotus_session::supervisor::SessionSummary {
        let mut telemetry = lotus_session::telemetry::Telemetry::new();
        telemetry.state = if playing {
            lotus_session::SessionState::Running
        } else {
            lotus_session::SessionState::Paused
        };
        telemetry.playing = playing;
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
            breakpoint_block(None, EditGate::Allowed),
            Some("Session or guest changed")
        );
        assert_eq!(
            breakpoint_block(Some(&summary(false)), EditGate::Denied),
            Some("Control is disabled for this host")
        );
        assert_eq!(
            breakpoint_block(Some(&summary(false)), EditGate::Busy),
            Some("Waiting for the breakpoint command")
        );
        assert_eq!(
            breakpoint_block(Some(&summary(false)), EditGate::Allowed),
            None,
            "a controlled session may set breakpoints"
        );
    }

    #[test]
    fn a_watchpoint_location_matches_a_covering_entry() {
        let list = BreakpointList {
            breakpoints: vec![BreakpointEntry {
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
            ..BreakpointsPanel::default()
        };
        let entry = panel.selected_entry().expect("covering watchpoint");
        assert_eq!(entry.id, 5, "an access at +2 lands in the write watchpoint");
    }

    #[test]
    fn an_execute_location_needs_exact_address_and_kind() {
        let list = BreakpointList {
            breakpoints: vec![BreakpointEntry {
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
            ..BreakpointsPanel::default()
        };
        assert!(
            panel.selected_entry().is_none(),
            "an execute at a watchpoint address is not a match"
        );
    }
}
