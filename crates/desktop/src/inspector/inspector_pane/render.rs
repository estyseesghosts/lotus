//! Inspector pane rendering: the heading, action rows, request status,
//! pagination, status text and the retained-row tables.

use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, StyledImage,
};

use super::inspector_pane::InspectorPane;
use crate::desktop_controller::{Command, DebugStatus};
use crate::inspection::InspectionError;
use crate::inspection::{self, InspectionSnapshot, Panel, SessionTarget};
use crate::inspector::inspector_intent::InspectorIntent;
use crate::lotus_window::Tone;
use crate::theme;
use lotus_protocol::debug::DebugCommand;

pub(super) fn render_inspector(
    pane: &mut InspectorPane,
    cx: &mut Context<'_, InspectorPane>,
) -> AnyElement {
    let palette = theme::palette(cx);
    let target = pane.input.target.clone();
    let current = pane.tab;
    let mut panel = div()
        .id("inspector")
        .relative()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(pane.width))
        .h_full()
        .bg(palette.inspector)
        .child(header(pane, current, cx));
    if current == Panel::Commands && target.is_some() {
        panel = panel.child(pane.panels.palette.clone());
    }
    if current == Panel::Gdb {
        panel = panel.child(pane.panels.gdb.clone());
    }
    if current == Panel::Gpu && target.is_some() {
        panel = panel.child(pane.panels.gpu.clone());
    }
    panel = panel.child(actions_row(pane, current, &target, cx));
    panel = panel.child(request_status(pane, current, &target, cx));
    let snapshot = filtered_snapshot(pane, current, &target);
    if current == Panel::Cpu && target.is_some() {
        panel = panel.child(pane.panels.cpu.clone());
    }
    if current == Panel::Memory && target.is_some() {
        return panel.child(pane.panels.memory.clone()).into_any_element();
    }
    let body = specialized_body(pane, current, &target, snapshot.as_ref(), cx);
    if let Some(body) = body {
        return panel.child(body).into_any_element();
    }
    if current == Panel::Gpu {
        if let Some(target) = &target {
            panel = panel.children(super::render_draws::render_draw_comparison_controls(
                pane,
                target,
                snapshot
                    .as_ref()
                    .and_then(|snap| snap.view.draw_artifact.as_ref()),
                cx,
            ));
        }
        if let Some(snap) = &snapshot {
            panel = panel.children(super::render_draws::render_saved_textures(
                pane, &snap.view, cx,
            ));
        }
    }
    if current == Panel::Breakpoints && target.is_some() {
        return panel
            .child(pane.panels.breakpoints.clone())
            .into_any_element();
    }
    panel = panel.child(pagination_row(
        pane,
        current,
        &target,
        snapshot.as_ref(),
        cx,
    ));
    if current == Panel::Builds && target.is_some() {
        panel = panel.child(pane.panels.builds.clone());
    }
    status_or_rows(pane, panel, current, &target, snapshot, cx)
}

fn header(_pane: &InspectorPane, current: Panel, cx: &mut Context<'_, InspectorPane>) -> Div {
    let items = Panel::MENU
        .iter()
        .map(|p| SharedString::from(p.label()))
        .collect();
    let selected = Panel::MENU.iter().position(|p| *p == current);
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .h(px(52.0))
        .pl_4()
        .pr_2()
        .border_b_1()
        .border_color(theme::palette(cx).border)
        .child(
            div().flex_1().min_w_0().child(
                silvestris::controls::PopUpButton::new("inspector-view", "Inspector view", items)
                    .selected(selected)
                    .size(silvestris::controls::ControlSize::Small)
                    .min_width(140.0)
                    .on_choose(cx.listener(|pane, index: &usize, _, cx| {
                        if let Some(panel) = Panel::MENU.get(*index) {
                            pane.show(*panel, cx);
                        }
                    })),
            ),
        )
        .child(
            crate::lotus_window::small_button_helper(
                "inspector-utility",
                "Inspector utilities",
                Tone::Plain,
                true,
            )
            .on_click(cx.listener(|_, event: &gpui::ClickEvent, _, cx| {
                cx.emit(InspectorIntent::OpenUtilities(event.position()));
            })),
        )
}

fn actions_row(
    pane: &InspectorPane,
    current: Panel,
    target: &Option<SessionTarget>,
    cx: &mut Context<'_, InspectorPane>,
) -> Div {
    let palette = theme::palette(cx);
    let commands = super::inspector_pane::panel_commands(current);
    if commands.is_empty() {
        return div();
    }
    let mut actions = div()
        .flex()
        .flex_none()
        .flex_wrap()
        .gap_1()
        .px_2()
        .py_2()
        .border_b_1()
        .border_color(palette.border);
    for super::inspector_pane::PanelCommand {
        label,
        command,
        disruptive,
    } in commands
    {
        let target = target.clone();
        let tone = if disruptive {
            Tone::Danger
        } else {
            Tone::Plain
        };
        actions = actions.child(
            crate::lotus_window::small_button_helper(
                format!("debug-{label}"),
                label,
                tone,
                pane.input.control,
            )
            .on_click(cx.listener(move |pane, _, _, cx| {
                if pane.input.control {
                    if let Some(target) = &target {
                        cx.emit(InspectorIntent::DebugConfirm {
                            target: target.clone(),
                            panel: current,
                            command: command.clone(),
                        });
                    }
                }
            })),
        );
    }
    actions
}

fn filtered_snapshot(
    pane: &InspectorPane,
    current: Panel,
    target: &Option<SessionTarget>,
) -> Option<InspectionSnapshot> {
    let offset = pane.inspection_offset(target.as_ref(), current);
    pane.inspection
        .as_ref()
        .filter(|snapshot| {
            snapshot.panel == current
                && snapshot
                    .target
                    .as_ref()
                    .is_none_or(|owner| Some(owner) == target.as_ref())
                && snapshot.offset.is_none_or(|page| page == offset)
                && (current != Panel::Cpu
                    || snapshot.offset.is_none()
                    || target
                        .as_ref()
                        .is_some_and(|target| snapshot.cpu == pane.cpu_query(target)))
        })
        .cloned()
}

fn specialized_body(
    pane: &InspectorPane,
    current: Panel,
    target: &Option<SessionTarget>,
    _snapshot: Option<&InspectionSnapshot>,
    _cx: &mut Context<'_, InspectorPane>,
) -> Option<AnyElement> {
    if target.is_none() {
        return None;
    }
    let detail_hidden = pane.debug_request.as_ref().is_some_and(|request| {
        request.target
            == *target
                .as_ref()
                .expect("the target was checked as some just above")
            && pane.debug_details_visible(request)
    });
    if detail_hidden {
        return None;
    }
    match current {
        Panel::States => Some(pane.panels.snapshots.clone().into_any_element()),
        Panel::Timeline | Panel::Ipc => Some(pane.panels.timeline.clone().into_any_element()),
        Panel::Threads => Some(pane.panels.kernel.clone().into_any_element()),
        _ => None,
    }
}

fn pagination_row(
    pane: &InspectorPane,
    current: Panel,
    target: &Option<SessionTarget>,
    snapshot: Option<&InspectionSnapshot>,
    cx: &mut Context<'_, InspectorPane>,
) -> Div {
    let Some(target) = target else {
        return div();
    };
    if current == Panel::Result || snapshot.is_some_and(|snapshot| snapshot.offset.is_none()) {
        return div();
    }
    let offset = pane.inspection_offset(Some(target), current);
    let next = snapshot
        .and_then(|snapshot| snapshot.view.next)
        .filter(|next| *next > offset);
    if offset == 0 && next.is_none() {
        return div();
    }
    let mut row = div().flex().justify_end().gap_1().px_2().py_1();
    if offset != 0 {
        let target = target.clone();
        row = row.child(
            crate::lotus_window::small_button_helper(
                "inspect-previous",
                "Previous page",
                Tone::Plain,
                true,
            )
            .on_click(cx.listener(move |pane, _, _, cx| {
                pane.change_inspection_page(&target, current, offset, None, cx);
                cx.notify();
            })),
        );
    }
    if let Some(next) = next {
        let target = target.clone();
        row = row.child(
            crate::lotus_window::small_button_helper(
                "inspect-next",
                "Next page",
                Tone::Plain,
                true,
            )
            .on_click(cx.listener(move |pane, _, _, cx| {
                pane.change_inspection_page(&target, current, offset, Some(next), cx);
                cx.notify();
            })),
        );
    }
    row
}

fn status_or_rows(
    pane: &InspectorPane,
    panel: gpui::Stateful<Div>,
    current: Panel,
    target: &Option<SessionTarget>,
    snapshot: Option<InspectionSnapshot>,
    cx: &mut Context<'_, InspectorPane>,
) -> AnyElement {
    let palette = theme::palette(cx);
    let status = match &snapshot {
        None if matches!(current, Panel::Commands | Panel::Gdb) => {
            return panel.into_any_element();
        }
        None if current == Panel::Result => Some("No command or imported trace to display".into()),
        None if target.is_none() => Some("Select a session to inspect".into()),
        None => Some(format!("Loading {}…", current.label())),
        Some(snapshot) => match &snapshot.view.error {
            Some(InspectionError {
                kind: std::io::ErrorKind::Unsupported,
                message,
            }) => Some(format!("Unsupported · {message}")),
            Some(InspectionError {
                kind: std::io::ErrorKind::PermissionDenied,
                message,
            }) => Some(format!("Read-only · {message}")),
            Some(error) => Some(error.message.clone()),
            None if snapshot.view.rows.is_empty()
                && snapshot
                    .view
                    .draws
                    .as_ref()
                    .is_none_or(|draws| draws.is_empty())
                && snapshot.view.lost == 0 =>
            {
                Some("No entries on this page".into())
            }
            None => None,
        },
    };
    if let Some(status) = status {
        return panel
            .child(
                div()
                    .p_3()
                    .text_size(px(palette.ui_size))
                    .text_color(palette.text_secondary)
                    .child(status),
            )
            .into_any_element();
    }
    let snapshot = snapshot.expect("a populated inspector view has a snapshot");
    let view = &snapshot.view;
    if let (Some(draws), Some(target)) = (&view.draws, target) {
        return panel
            .child(render_draw_table(
                pane,
                draws.clone(),
                view.lost,
                target,
                cx,
            ))
            .into_any_element();
    }
    rows_body(pane, panel, current, target, &snapshot, cx)
}

fn rows_header(
    panel: gpui::Stateful<Div>,
    pane: &InspectorPane,
    snapshot: &InspectionSnapshot,
    cx: &mut Context<'_, InspectorPane>,
) -> gpui::Stateful<Div> {
    let palette = theme::palette(cx);
    let view = &snapshot.view;
    let mut panel = panel
        .child(
            div()
                .px_2()
                .pt_2()
                .text_size(px(palette.small_size))
                .text_color(palette.text_muted)
                .truncate()
                .child(view.source.clone()),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .px_2()
                .pb_1()
                .text_size(px(palette.small_size))
                .child(format!("{} rows · {} lost", view.rows.len(), view.lost)),
        );
    if let Some(image) = &pane.surface_image {
        panel = panel.child(
            gpui::img(image.clone())
                .w_full()
                .h(crate::ui_scale::ui_px(180.0, cx))
                .object_fit(gpui::ObjectFit::Contain),
        );
    }
    panel
}

fn jump_row(
    line: gpui::Stateful<Div>,
    jump: Option<(u32, u32)>,
    target: &Option<SessionTarget>,
    weak: gpui::WeakEntity<InspectorPane>,
    palette: theme::Palette,
) -> gpui::Stateful<Div> {
    if let (Some((address, length)), Some(target)) = (jump, target.as_ref()) {
        let target = target.clone();
        return line
            .debug_selector(move || format!("instruction-{address:08x}"))
            .cursor_pointer()
            .hover(|style| style.bg(palette.action_hover))
            .on_click(move |_, _, cx| {
                weak.update(cx, |pane, cx| {
                    let location = crate::inspector::breakpoints_panel::BreakpointLocation {
                        address,
                        length,
                        kind: lotus_protocol::debug::BreakpointKind::Execute,
                    };
                    let panel = pane.panels.breakpoints.clone();
                    panel.update(cx, |panel, cx| panel.jump_to(&target, location, cx));
                    cx.notify();
                })
                .ok();
            });
    }
    line
}

fn register_row(
    line: gpui::Stateful<Div>,
    row: &inspection::Row,
    target: &Option<SessionTarget>,
    cpu_core: Option<u32>,
    current: Panel,
    weak: gpui::WeakEntity<InspectorPane>,
) -> gpui::Stateful<Div> {
    if let (Some(target), Some(core), Some((register, text))) = (
        target.as_ref(),
        cpu_core.filter(|_| current == Panel::Cpu && matches!(row.lane, "CPU" | "VFP")),
        crate::inspector::cpu_panel::register_index(&row.key).and_then(|index| {
            let first = row.value.split_whitespace().next()?;
            let text = first.strip_prefix("0x").unwrap_or(first);
            u32::from_str_radix(text, 16).ok()?;
            Some((index, text.to_owned()))
        }),
    ) {
        let _target = target.clone();
        return line
            .debug_selector(move || format!("cpu-register-{register}"))
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                weak.update(cx, |pane, cx| {
                    let panel = pane.panels.cpu.clone();
                    panel.update(cx, |panel, cx| {
                        panel.open_register(core, register, &text, window, cx)
                    });
                })
                .ok();
            });
    }
    line
}

/// Per-row context for the inspection table, shared by every row closure.
struct RowContext<'a> {
    weak: &'a gpui::WeakEntity<InspectorPane>,
    target: &'a Option<SessionTarget>,
    control: bool,
    instruction_width: Option<u32>,
    cpu_core: Option<u32>,
    current: Panel,
    show_lane: bool,
    key_width: f32,
    palette: theme::Palette,
}

fn inspection_row(
    row: &inspection::Row,
    index: usize,
    ctx: &RowContext<'_>,
    cx: &mut gpui::App,
) -> gpui::Stateful<Div> {
    let weak = ctx.weak.clone();
    let target = ctx.target.clone();
    let palette = ctx.palette;
    let current = ctx.current;
    let action = row
        .action
        .clone()
        .filter(|command| ctx.control || !command.mutates());
    let tooltip = format!("{}\n{}", row.key, row.value);
    let jump = (current == Panel::Cpu && row.key == "instruction")
        .then(|| inspection::instruction_address(&row.value).zip(ctx.instruction_width))
        .flatten();
    let line = silvestris::controls::table::code_row(("inspection-row", index), 28.0, cx);
    let line = crate::lotus_window::with_tooltip(
        line.when(
            current == Panel::Cpu && matches!(row.lane, "PC" | "Line"),
            |line| line.bg(palette.action_pressed),
        )
        .when(ctx.show_lane, |line| {
            line.child(
                div()
                    .w(px(48.0))
                    .flex_none()
                    .text_color(palette.text_muted)
                    .child(row.lane),
            )
        })
        .child(
            div()
                .w(px(ctx.key_width))
                .flex_none()
                .truncate()
                .child(row.key.clone()),
        )
        .child(div().flex_1().min_w_0().truncate().child(row.value.clone())),
        tooltip,
    );
    let line = jump_row(line, jump, &target, weak.clone(), palette);
    let line = register_row(line, row, &target, ctx.cpu_core, current, weak.clone());
    line.when_some(action, |element, command| {
        element
            .cursor_pointer()
            .hover(|style| style.bg(palette.action_hover))
            .on_click(move |_, _, cx| {
                weak.update(cx, |_pane, cx| {
                    if let Some(target) = &target {
                        cx.emit(InspectorIntent::DebugConfirm {
                            target: target.clone(),
                            panel: current,
                            command: command.clone(),
                        });
                    }
                })
                .ok();
            })
    })
}

fn rows_body(
    pane: &InspectorPane,
    panel: gpui::Stateful<Div>,
    current: Panel,
    target: &Option<SessionTarget>,
    snapshot: &InspectionSnapshot,
    cx: &mut Context<'_, InspectorPane>,
) -> AnyElement {
    let palette = theme::palette(cx);
    let view = &snapshot.view;
    let panel = rows_header(panel, pane, snapshot, cx);
    // Key column scales with the panel; the lane column goes first when narrow.
    let width = pane.width;
    let show_lane = width >= 360.0;
    let key_width = (width * 0.36).clamp(90.0, 220.0);
    let rows = view.rows.clone();
    let instruction_width = view.instruction_width;
    let cpu_core = snapshot.offset.map(|_| snapshot.cpu.core);
    let weak = cx.entity().downgrade();
    let control = pane.input.control;
    let target = target.clone();
    use silvestris::controls::table::virtual_table as inspection_list;
    panel
        .child(
            inspection_list("inspection-rows", rows.len(), move |range, _, cx| {
                range
                    .map(|index| {
                        let row = &rows[index];
                        let row_ctx = RowContext {
                            weak: &weak,
                            target: &target,
                            control,
                            instruction_width,
                            cpu_core,
                            current,
                            show_lane,
                            key_width,
                            palette,
                        };
                        inspection_row(row, index, &row_ctx, cx)
                    })
                    .collect()
            })
            .flex_1()
            .min_h_0(),
        )
        .into_any_element()
}

fn request_status(
    pane: &InspectorPane,
    current: Panel,
    target: &Option<SessionTarget>,
    cx: &mut Context<'_, InspectorPane>,
) -> Div {
    let palette = theme::palette(cx);
    let Some(request) = pane
        .debug_request
        .as_ref()
        .filter(|request| request.panel == current && Some(&request.target) == target.as_ref())
    else {
        return div();
    };
    let mut status = div()
        .flex()
        .items_center()
        .justify_between()
        .px_2()
        .py_1()
        .gap_2()
        .text_size(px(palette.small_size))
        .text_color(palette.text_secondary)
        .child(div().min_w_0().child(request_message(request)));
    if matches!(request.status, DebugStatus::Running) {
        let id = request.id;
        status = status.child(
            crate::lotus_window::small_button_helper("cancel-debug", "Cancel", Tone::Plain, true)
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(InspectorIntent::Controller(Command::CancelDebug(id)));
                })),
        );
    }
    if current != Panel::Result && matches!(request.status, DebugStatus::Finished { .. }) {
        let id = request.id;
        let label = if pane.debug_details_visible(request) {
            if current == Panel::Gpu {
                "Show draws"
            } else {
                "Show panel"
            }
        } else {
            "Show result"
        };
        status = status.child(
            crate::lotus_window::small_button_helper("debug-details", label, Tone::Plain, true)
                .on_click(cx.listener(move |pane, _, _, cx| {
                    if !pane.toggled_debug_details.remove(&id) {
                        pane.toggled_debug_details.insert(id);
                    }
                    cx.notify();
                })),
        );
    }
    status
}

fn request_message(request: &crate::desktop_controller::DebugRequest) -> String {
    use std::io::ErrorKind;
    let message = match &request.status {
        DebugStatus::Running => "Running debugger command…".into(),
        DebugStatus::Finished { .. }
            if matches!(
                *request.action,
                crate::desktop_controller::DebugAction::PatchMemory(..)
            ) =>
        {
            "Write verified by readback".into()
        }
        DebugStatus::Finished { .. } => "Command completed".into(),
        DebugStatus::Failed { kind, message } => match kind {
            ErrorKind::PermissionDenied => format!("Control unavailable · {message}"),
            ErrorKind::Unsupported => format!("Unsupported · {message}"),
            _ => message.clone(),
        },
        DebugStatus::Cancelled { dispatched: false } => "Cancelled before dispatch".into(),
        DebugStatus::Cancelled { dispatched: true } if request.requires_control => {
            "Cancelled display. The issued command may still change the session.".into()
        }
        DebugStatus::Cancelled { dispatched: true } => {
            "Cancelled display. The worker may still finish the command.".into()
        }
        DebugStatus::Expired => "Session or guest changed".into(),
    };
    if request.operation.is_empty() {
        message
    } else {
        format!("{} · {message}", request.operation.replace('_', " "))
    }
}

fn draw_columns(values: [String; 4]) -> Div {
    let mut row = div().h_full().w_full().px_2().flex().gap_2().items_center();
    for (index, value) in values.into_iter().enumerate() {
        row = row.child(crate::lotus_window::with_tooltip(
            div()
                .id(("draw-column", index))
                .flex_1()
                .min_w_0()
                .truncate()
                .child(value.clone()),
            value,
        ));
    }
    row
}

fn draw_table_header(
    count: usize,
    lost: u64,
    palette: theme::Palette,
    cx: &mut Context<'_, InspectorPane>,
) -> Vec<AnyElement> {
    vec![
        div()
            .py_1()
            .text_color(palette.text_secondary)
            .child(format!("{count} draws · {lost} lost"))
            .into_any_element(),
        div()
            .id("gpu-draw-columns")
            .h(crate::ui_scale::ui_px(24.0, cx))
            .flex_none()
            .text_color(palette.text_secondary)
            .child(draw_columns(
                ["Draw ID", "Command", "Saved inputs", "Capture"].map(str::to_owned),
            ))
            .into_any_element(),
    ]
}

fn render_draw_table(
    pane: &InspectorPane,
    draws: Arc<[inspection::DrawHeader]>,
    lost: u64,
    target: &SessionTarget,
    cx: &mut Context<'_, InspectorPane>,
) -> Div {
    let palette = theme::palette(cx);
    let target = target.clone();
    let selected = pane
        .inspector_state
        .panel(&target, Panel::Gpu)
        .and_then(|state| state.selected_draw);
    let weak = cx.entity().downgrade();
    use silvestris::controls::table::virtual_table as draw_list;
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .text_size(px(palette.small_size))
        .children(draw_table_header(draws.len(), lost, palette, cx))
        .child(
            draw_list("gpu-draw-table", draws.len(), move |range, _, _| {
                range
                    .map(|index| {
                        draw_row(
                            index,
                            &draws[index],
                            selected,
                            target.clone(),
                            weak.clone(),
                            palette,
                        )
                    })
                    .collect()
            })
            .flex_1()
            .min_h_0(),
        )
}

/// One virtual-table draw row: columns plus the selection click.
fn draw_row(
    index: usize,
    header: &inspection::DrawHeader,
    selected: Option<u64>,
    target: SessionTarget,
    weak: gpui::WeakEntity<InspectorPane>,
    palette: theme::Palette,
) -> gpui::Stateful<Div> {
    let draw = header.draw;
    div()
        .id(("gpu-draw", index))
        .debug_selector(move || format!("gpu-draw-{index}"))
        .h(px(28.0))
        .flex()
        .items_center()
        .font_family(palette.mono)
        .text_size(px(palette.small_size))
        .cursor_pointer()
        .when(selected != Some(draw), |row| {
            row.hover(|style| style.bg(palette.action_hover))
        })
        .child(
            draw_columns([
                draw.to_string(),
                header
                    .command
                    .map_or_else(|| "\u{2014}".into(), |id| id.to_string()),
                header
                    .vertices
                    .map_or_else(|| "\u{2014}".into(), |count| count.to_string()),
                header.status().into(),
            ])
            .when(selected == Some(draw), |cells| {
                cells.bg(palette.action_pressed)
            }),
        )
        .on_click(move |_, _, cx| {
            weak.update(cx, |pane, cx| {
                pane.inspector_state
                    .panel_mut(&target, Panel::Gpu)
                    .selected_draw = Some(draw);
                cx.emit(InspectorIntent::Debug {
                    target: target.clone(),
                    panel: Panel::Gpu,
                    command: DebugCommand::GpuDraw { draw },
                });
                cx.notify();
            })
            .ok();
        })
}
