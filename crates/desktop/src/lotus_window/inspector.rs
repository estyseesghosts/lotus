//! The inspector pane: its heading pop-up, the panel body, GPU draw tables
//! and comparison controls, and saved texture previews.
//!
//! Read-only over the retained [`crate::inspection`] model; actions go
//! through the same controller commands as every other surface.

use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::StyledImage;
use gpui::{
    div, px, AnyElement, ClickEvent, Context, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled,
};

use super::{
    cpu_panel, icon_button, inspection, small_button, theme, with_tooltip, Command, DebugStatus,
    Icon, LotusWindow, Pane, Panel, SessionTarget, Tone, D, TOOLBAR_HEIGHT,
};

impl LotusWindow {
    /// Legacy: icon, view name and group. Silvestris: a pop-up choosing the
    /// view, replacing the rail (HIG p. 341, pop-up instead of tabs).
    fn render_inspector_heading(&self, current: Panel, cx: &mut Context<Self>) -> AnyElement {
        {
            let items = Panel::MENU
                .iter()
                .map(|p| SharedString::from(p.label()))
                .collect();
            let selected = Panel::MENU.iter().position(|p| *p == current);
            div()
                .flex_1()
                .min_w_0()
                .child(
                    silvestris::controls::PopUpButton::new(
                        "inspector-view",
                        "Inspector view",
                        items,
                    )
                    .selected(selected)
                    .size(silvestris::controls::ControlSize::Small)
                    .min_width(140.0)
                    .on_choose(cx.listener(|view, index: &usize, _, cx| {
                        if let Some(panel) = Panel::MENU.get(*index) {
                            view.show_panel(*panel, cx);
                            cx.notify();
                        }
                    })),
                )
                .into_any_element()
        }
    }

    pub(super) fn render_inspector(
        &self,
        width: f32,
        docked: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = theme::palette(cx);
        let target = self.inspection_target();
        let current = self.inspection_panel;
        let mut panel = div()
            .id("inspector")
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(width))
            .h_full()
            .bg(theme.inspector)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .h(px(TOOLBAR_HEIGHT))
                    .pl_4()
                    .pr_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(self.render_inspector_heading(current, cx))
                    .child(
                        icon_button(
                            theme,
                            "inspector-utility",
                            Icon::More,
                            "Inspector utilities",
                        )
                        .on_click(cx.listener(
                            |view, event: &ClickEvent, window, cx| {
                                view.open_inspector_utilities(event, window, cx);
                            },
                        )),
                    ),
            );
        let commands = Self::panel_commands(current);
        if current == Panel::Commands {
            panel = panel.children(
                target
                    .as_ref()
                    .and_then(|target| self.render_command_palette(target, cx)),
            );
        }
        if current == Panel::Gdb {
            panel = panel.child(self.render_gdb_panel(target.as_ref(), cx));
        }
        if current == Panel::Gpu {
            if let Some(target) = &target {
                if let Some(form) = self.render_gpu_capture_form(target, cx) {
                    return panel.child(form);
                }
                panel = panel.child(self.render_gpu_capture(target, cx));
            }
        }
        if !commands.is_empty() {
            let mut actions = div()
                .flex()
                .flex_none()
                .flex_wrap()
                .gap_1()
                .px_2()
                .py_2()
                .border_b_1()
                .border_color(theme.border);
            for (label, command, disruptive) in commands {
                let target = target.clone();
                let tone = if disruptive {
                    Tone::Danger
                } else {
                    Tone::Plain
                };
                actions = actions.child(
                    small_button(theme, format!("debug-{label}"), label, tone, self.control)
                        .on_click(cx.listener(move |view, _, _, _| {
                            if view.control {
                                view.debug_command(&target, current, command.clone());
                            }
                        })),
                );
            }
            panel = panel.child(actions);
        }
        if docked {
            panel = panel.child(self.divider(Pane::Inspector, cx));
        }
        // Popovers paint last so the row list never covers them.
        let utility: Option<gpui::Empty> = None;
        if let Some(request) = self
            .debug_request
            .as_ref()
            .filter(|request| request.panel == current && Some(&request.target) == target.as_ref())
        {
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
            let message = if request.operation.is_empty() {
                message
            } else {
                format!("{} · {message}", request.operation.replace('_', " "))
            };
            let mut status = div()
                .flex()
                .items_center()
                .justify_between()
                .px_2()
                .py_1()
                .gap_2()
                .text_size(px(theme.small_size))
                .text_color(theme.text_secondary)
                .child(div().min_w_0().child(message));
            if matches!(request.status, DebugStatus::Running) {
                let id = request.id;
                status = status.child(
                    small_button(theme, "cancel-debug", "Cancel", Tone::Plain, true).on_click(
                        cx.listener(move |view, _, _, _| view.send(Command::CancelDebug(id))),
                    ),
                );
            }
            if current != Panel::Result && matches!(request.status, DebugStatus::Finished { .. }) {
                let id = request.id;
                let label = if self.debug_details_visible(request) {
                    if current == Panel::Gpu {
                        "Show draws"
                    } else {
                        "Show panel"
                    }
                } else {
                    "Show result"
                };
                status = status.child(
                    small_button(theme, "debug-details", label, Tone::Plain, true).on_click(
                        cx.listener(move |view, _, _, cx| {
                            if !view.toggled_debug_details.remove(&id) {
                                view.toggled_debug_details.insert(id);
                            }
                            view.poll(cx);
                            cx.notify();
                        }),
                    ),
                );
            }
            panel = panel.child(status);
        }
        let offset = self.inspection_offset(target.as_ref(), current);
        let snapshot = self.inspection.as_ref().filter(|snapshot| {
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
                        .is_some_and(|target| snapshot.cpu == self.cpu_query(target)))
        });
        if let Some(target) = target.as_ref().filter(|_| current == Panel::Cpu) {
            panel = panel.child(self.render_cpu_controls(target, snapshot, cx));
        }
        if let Some(target) = target.as_ref().filter(|_| current == Panel::Memory) {
            return panel.child(self.render_memory_panel(target, snapshot, cx));
        }
        if let Some(target) = target.as_ref().filter(|target| {
            self.debug_request.as_ref().is_none_or(|request| {
                request.target != **target || !self.debug_details_visible(request)
            })
        }) {
            let specialized = match current {
                Panel::States => Some(self.render_snapshots_panel(target, snapshot, cx)),
                Panel::Timeline | Panel::Ipc => {
                    Some(self.render_event_timeline(target, current, snapshot, cx))
                }
                Panel::Threads => Some(self.render_kernel_panel(target, snapshot, cx)),
                _ => None,
            };
            if let Some(body) = specialized {
                return panel.child(body);
            }
        }
        if let Some(target) = target.as_ref().filter(|_| current == Panel::Gpu) {
            panel = panel.children(self.render_draw_comparison_controls(
                target,
                snapshot.and_then(|snap| snap.view.draw_artifact.as_ref()),
                cx,
            ));
            if let Some(snap) = snapshot {
                panel = panel.children(self.render_saved_textures(&snap.view, cx));
            }
        }
        if let Some(target) = target.as_ref().filter(|_| current == Panel::Breakpoints) {
            if let Some(manager) = snapshot
                .and_then(|snapshot| snapshot.view.breakpoints.as_deref())
                .map(|list| self.render_breakpoint_manager(target, list, cx))
            {
                return panel.child(manager);
            }
        }
        if let Some(target) = target.as_ref().filter(|_| {
            current != Panel::Result && snapshot.is_none_or(|snapshot| snapshot.offset.is_some())
        }) {
            let next = snapshot
                .and_then(|snapshot| snapshot.view.next)
                .filter(|next| *next > offset);
            if offset != 0 || next.is_some() {
                panel = panel.child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_1()
                        .px_2()
                        .py_1()
                        .when(offset != 0, |row| {
                            let target = target.clone();
                            row.child(
                                small_button(
                                    theme,
                                    "inspect-previous",
                                    "Previous page",
                                    Tone::Plain,
                                    true,
                                )
                                .on_click(cx.listener(
                                    move |view, _, _, cx| {
                                        view.change_inspection_page(&target, current, offset, None);
                                        cx.notify();
                                    },
                                )),
                            )
                        })
                        .when_some(next, |row, next| {
                            let target = target.clone();
                            row.child(
                                small_button(theme, "inspect-next", "Next page", Tone::Plain, true)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.change_inspection_page(
                                            &target,
                                            current,
                                            offset,
                                            Some(next),
                                        );
                                        cx.notify();
                                    })),
                            )
                        }),
                );
            }
        }
        if current == Panel::Builds {
            if let Some(target) = &target {
                panel = panel.child(self.render_builds(
                    target,
                    snapshot.and_then(|snapshot| snapshot.view.data.as_deref()),
                    cx,
                ));
            }
        }
        if current == Panel::Builds && snapshot.is_some_and(|snapshot| snapshot.view.data.is_some())
        {
            return panel.children(utility);
        }
        let status = match snapshot {
            None if matches!(current, Panel::Commands | Panel::Gdb) => {
                return panel.children(utility);
            }
            None if current == Panel::Result => {
                Some("No command or imported trace to display".into())
            }
            None if target.is_none() => Some("Select a session to inspect".into()),
            None => Some(format!("Loading {}…", current.label())),
            Some(snapshot) => match &snapshot.view.error {
                Some((std::io::ErrorKind::Unsupported, message)) => {
                    Some(format!("Unsupported · {message}"))
                }
                Some((std::io::ErrorKind::PermissionDenied, message)) => {
                    Some(format!("Read-only · {message}"))
                }
                Some((_, message)) => Some(message.clone()),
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
                        .text_size(px(theme.ui_size))
                        .text_color(theme.text_secondary)
                        .child(status),
                )
                .children(utility);
        }
        let view = &snapshot
            .expect("a populated inspector view has a snapshot")
            .view;
        if let (Some(draws), Some(target)) = (&view.draws, &target) {
            return panel
                .child(self.render_draw_table(draws.clone(), view.lost, target, cx))
                .children(utility);
        }
        panel = panel
            .child(
                div()
                    .px_2()
                    .pt_2()
                    .text_size(px(theme.small_size))
                    .text_color(theme.text_muted)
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
                    .text_size(px(theme.small_size))
                    .child(format!("{} rows · {} lost", view.rows.len(), view.lost)),
            );
        if let Some(image) = &self.surface_image {
            panel = panel.child(
                gpui::img(image.clone())
                    .w_full()
                    .h(crate::ui_scale::ui_px(180.0, cx))
                    .object_fit(gpui::ObjectFit::Contain),
            );
        }
        // Key column scales with the panel; the lane column goes first when narrow.
        let show_lane = width >= 360.0;
        let key_width = (width * 0.36).clamp(90.0, 220.0);
        let rows = view.rows.clone();
        let instruction_width = view.instruction_width;
        let cpu_core = snapshot
            .filter(|snapshot| snapshot.offset.is_some())
            .map(|snapshot| snapshot.cpu.core);
        let weak = cx.entity().downgrade();
        let control = self.control;
        use silvestris::controls::table::virtual_table as inspection_list;
        panel
            .child(
                inspection_list("inspection-rows", rows.len(), move |range, _, cx| {
                    range
                        .map(|index| {
                            let row = &rows[index];
                            let weak = weak.clone();
                            let target = target.clone();
                            let action = row
                                .action
                                .clone()
                                .filter(|command| control || !command.mutates());
                            let tooltip = format!("{}\n{}", row.key, row.value);
                            let jump = (current == Panel::Cpu && row.key == "instruction")
                                .then(|| {
                                    inspection::instruction_address(&row.value)
                                        .zip(instruction_width)
                                })
                                .flatten();
                            let line = silvestris::controls::table::code_row(
                                ("inspection-row", index),
                                28.0,
                                cx,
                            );
                            let line = with_tooltip(
                                line.when(
                                    current == Panel::Cpu && matches!(row.lane, "PC" | "Line"),
                                    |line| line.bg(theme.action_pressed),
                                )
                                .when(show_lane, |line| {
                                    line.child(
                                        div()
                                            .w(px(48.0))
                                            .flex_none()
                                            .text_color(theme.text_muted)
                                            .child(row.lane),
                                    )
                                })
                                .child(
                                    div()
                                        .w(px(key_width))
                                        .flex_none()
                                        .truncate()
                                        .child(row.key.clone()),
                                )
                                .child(
                                    div().flex_1().min_w_0().truncate().child(row.value.clone()),
                                ),
                                tooltip,
                            );
                            if let (Some((address, length)), Some(target)) = (jump, target.as_ref())
                            {
                                let target = target.clone();
                                return line
                                    .debug_selector(move || format!("instruction-{address:08x}"))
                                    .cursor_pointer()
                                    .hover(|style| style.bg(theme.action_hover))
                                    .on_click(move |_, _, cx| {
                                        let _ = weak.update(cx, |view, cx| {
                                            view.jump_to_breakpoint(&target, address, length, cx);
                                            cx.notify();
                                        });
                                    });
                            }
                            if let (Some(target), Some(core), Some((register, text))) = (
                                target.as_ref(),
                                cpu_core.filter(|_| {
                                    current == Panel::Cpu && matches!(row.lane, "CPU" | "VFP")
                                }),
                                cpu_panel::register_index(&row.key).and_then(|index| {
                                    let first = row.value.split_whitespace().next()?;
                                    let text = first.strip_prefix("0x").unwrap_or(first);
                                    u32::from_str_radix(text, 16).ok()?;
                                    Some((index, text.to_owned()))
                                }),
                            ) {
                                let target = target.clone();
                                return line
                                    .debug_selector(move || format!("cpu-register-{register}"))
                                    .cursor_pointer()
                                    .on_click(move |_, window, cx| {
                                        let _ = weak.update(cx, |view, cx| {
                                            view.open_cpu_register(
                                                &target,
                                                core,
                                                register,
                                                text.clone(),
                                                window,
                                                cx,
                                            );
                                        });
                                    });
                            }
                            line.when_some(action, |element, command| {
                                element
                                    .cursor_pointer()
                                    .hover(|style| style.bg(theme.action_hover))
                                    .on_click(move |_, window, cx| {
                                        let _ = weak.update(cx, |view, cx| {
                                            if let Some(target) = &target {
                                                view.dispatch_inspector_command(
                                                    target,
                                                    current,
                                                    command.clone(),
                                                    window,
                                                    cx,
                                                );
                                            }
                                        });
                                    })
                            })
                        })
                        .collect()
                })
                .flex_1()
                .min_h_0(),
            )
            .children(utility)
    }

    fn render_draw_table(
        &self,
        draws: Arc<Vec<inspection::DrawHeader>>,
        lost: u64,
        target: &SessionTarget,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        fn columns(values: [String; 4]) -> gpui::Div {
            let mut row = div().h_full().w_full().px_2().flex().gap_2().items_center();
            for (index, value) in values.into_iter().enumerate() {
                row = row.child(with_tooltip(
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
        let theme = theme::palette(cx);
        let target = target.clone();
        let selected = self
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
            .text_size(px(theme.small_size))
            .child(div().py_1().text_color(theme.text_secondary).child(format!(
                "{} draws · {} lost",
                draws.len(),
                lost
            )))
            .child(
                div()
                    .id("gpu-draw-columns")
                    .h(crate::ui_scale::ui_px(24.0, cx))
                    .flex_none()
                    .text_color(theme.text_secondary)
                    .child(columns(
                        ["Draw ID", "Command", "Saved inputs", "Capture"].map(str::to_owned),
                    )),
            )
            .child(
                draw_list("gpu-draw-table", draws.len(), move |range, _, _| {
                    range
                        .map(|index| {
                            let header = &draws[index];
                            let draw = header.draw;
                            let target = Some(target.clone());
                            let weak = weak.clone();
                            div()
                                .id(("gpu-draw", index))
                                .debug_selector(move || format!("gpu-draw-{index}"))
                                .h(px(28.0))
                                .flex()
                                .items_center()
                                .font_family(theme.mono)
                                .text_size(px(theme.small_size))
                                .cursor_pointer()
                                .when(selected != Some(draw), |row| {
                                    row.hover(|style| style.bg(theme.action_hover))
                                })
                                .child(
                                    columns([
                                        draw.to_string(),
                                        header
                                            .command
                                            .map_or_else(|| "—".into(), |id| id.to_string()),
                                        header
                                            .vertices
                                            .map_or_else(|| "—".into(), |count| count.to_string()),
                                        header.status().into(),
                                    ])
                                    .when(selected == Some(draw), |cells| {
                                        cells.bg(theme.action_pressed)
                                    }),
                                )
                                .on_click(move |_, _, cx| {
                                    let _ = weak.update(cx, |view, cx| {
                                        view.debug_command(
                                            &target,
                                            Panel::Gpu,
                                            D::GpuDraw { draw },
                                        );
                                        cx.notify();
                                    });
                                })
                        })
                        .collect()
                })
                .flex_1()
                .min_h_0(),
            )
    }

    fn render_draw_comparison_controls(
        &self,
        target: &SessionTarget,
        current: Option<&inspection::DrawArtifact>,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let baseline = self
            .inspector_state
            .panel(target, Panel::Gpu)
            .and_then(|state| state.draw_a.as_ref());
        if baseline.is_none() && current.is_none() {
            return None;
        }
        let theme = theme::palette(cx);
        let mut bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .text_size(px(theme.small_size))
            .child(baseline.map_or_else(
                || "Compare captured draws".into(),
                |a| format!("A · draw {}", a.draw),
            ));
        if let Some(a) = baseline {
            let a = a.clone();
            bar = bar.child(
                small_button(theme, "clear-draw-a", "Clear A", Tone::Plain, true).on_click(
                    cx.listener(move |view, _, _, cx| {
                        if view.inspection_target().as_ref() == Some(&a.target) {
                            view.inspector_state.panel_mut(&a.target, Panel::Gpu).draw_a = None;
                            cx.notify();
                        }
                    }),
                ),
            );
        }
        if let Some(b) = current.filter(|b| baseline.is_none_or(|a| a.draw != b.draw)) {
            let selected = b.clone();
            bar = bar.child(format!("Selected · draw {}", b.draw));
            bar = bar.child(
                small_button(theme, "set-draw-a", "Set as A", Tone::Plain, true).on_click(
                    cx.listener(move |view, _, _, cx| {
                        if view.inspection_target().as_ref() == Some(&selected.target) {
                            view.inspector_state
                                .panel_mut(&selected.target, Panel::Gpu)
                                .draw_a = Some(selected.clone());
                            cx.notify();
                        }
                    }),
                ),
            );
            if let Some(a) = baseline {
                let (a, b) = (a.clone(), b.clone());
                bar = bar.child(
                    small_button(theme, "compare-draws", "Compare as B", Tone::Primary, true)
                        .on_click(cx.listener(move |view, _, _, _| {
                            if view.inspection_target().as_ref() == Some(&b.target) {
                                view.send(Command::CompareGpuDraws {
                                    a: a.clone(),
                                    b: b.clone(),
                                });
                            }
                        })),
                );
            }
        }
        Some(bar)
    }

    fn render_saved_textures(
        &self,
        capture: &inspection::Inspection,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let draw = capture.draw_artifact.as_ref()?;
        if capture.draw_textures.is_empty() {
            return None;
        }
        let theme = theme::palette(cx);
        let mut rows = div().px_2().py_1().text_size(px(theme.small_size));
        for texture in &capture.draw_textures {
            let mut row = div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(texture.label.clone());
            if let Some(reason) = &texture.unavailable {
                row = row.child(div().text_color(theme.text_muted).child(reason.clone()));
            } else {
                let draw = draw.clone();
                let resource = texture.index;
                row = row.child(
                    small_button(
                        theme,
                        format!("preview-saved-texture-{resource}"),
                        "Preview",
                        Tone::Plain,
                        true,
                    )
                    .on_click(cx.listener(move |view, _, _, _| {
                        if view.inspection_target().as_ref() == Some(&draw.target) {
                            view.send(Command::PreviewGpuTexture {
                                draw: draw.clone(),
                                resource,
                            });
                        }
                    })),
                );
            }
            rows = rows.child(row);
        }
        Some(rows)
    }
}
