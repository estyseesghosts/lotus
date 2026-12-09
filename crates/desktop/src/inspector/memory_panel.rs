//! The Memory inspector view: hex viewer, regions, edit and scan.
//!
//! `MemoryPanel` holds the per-target presentation state (cursor, edit form,
//! search form); the reply arrives each update. Writes go through
//! `Controller(PatchMemory)`, jumps through `SelectInspection` + `ShowPanel`.

use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, Context, Div, EventEmitter, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Window,
};
use lotus_protocol::debug::DebugCommand;

use super::inspector_intent::InspectorIntent;
use super::memory_search::SearchForm;
use super::panel_input::{EditGate, PanelInput};
use crate::desktop_controller::{Command, DebugStatus};
use crate::inspection::{self, Panel, SessionTarget};
use crate::inspector::Input;
use crate::theme;

/// Why a memory write is blocked, in check order.
pub(crate) fn memory_edit_block(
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
    } else if summary.telemetry.backend_name == "AZAHAR" {
        Some("Memory writes require CITnLO")
    } else if summary.telemetry.playing
        || summary.telemetry.state != lotus_session::SessionState::Paused
    {
        Some("Pause the guest to edit memory")
    } else if matches!(gate, EditGate::Busy) {
        Some("Waiting for memory write and readback")
    } else {
        None
    }
}

pub(crate) fn parse_bytes(text: &str, maximum: usize) -> Result<Vec<u8>, &'static str> {
    let mut bytes = Vec::new();
    for value in text.split_ascii_whitespace() {
        if value.len() != 2 || bytes.len() == maximum {
            return Err("Enter up to 16 two-digit hex bytes within the loaded page");
        }
        bytes.push(u8::from_str_radix(value, 16).map_err(|_| "Use two-digit hexadecimal bytes")?);
    }
    if bytes.is_empty() {
        return Err("Enter at least one byte");
    }
    Ok(bytes)
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn ascii(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&byte| {
            if (b' '..=b'~').contains(&byte) {
                char::from(byte)
            } else {
                '.'
            }
        })
        .collect()
}

/// The pending hex-edit state.
pub(crate) struct MemoryEdit {
    address: u32,
    original: Vec<u8>,
    input: Input,
}

/// The Memory inspector panel.
#[derive(Default)]
pub(crate) struct MemoryPanel {
    pub(super) input: PanelInput,
    pub(super) snapshot: Option<inspection::InspectionSnapshot>,
    /// Inspector offset for the current panel state (address + 1 encoding).
    pub(super) offset: u64,
    pub(super) search: Option<SearchForm>,
    pub(super) searching: bool,
    pub(super) address: Option<Input>,
    pub(super) edit: Option<MemoryEdit>,
    pub(super) cursor: Option<u32>,
    pub(super) show_regions: bool,
    pub(super) bound_target: Option<SessionTarget>,
}

impl MemoryPanel {
    /// Push the current update.
    pub(crate) fn set_snapshot(
        &mut self,
        input: PanelInput,
        snapshot: Option<inspection::InspectionSnapshot>,
        offset: u64,
        cx: &mut Context<'_, Self>,
    ) {
        if self.bound_target != input.target {
            self.bound_target = input.target.clone();
            self.search = None;
            self.searching = false;
            self.address = None;
            self.edit = None;
            self.cursor = None;
            self.show_regions = false;
        }
        self.input = input;
        self.snapshot = snapshot;
        self.offset = offset;
        cx.notify();
    }

    /// Retained state for `jump_to_memory` from another panel.
    pub(crate) fn jump_to(&mut self, address: Option<u32>, cx: &mut Context<'_, Self>) {
        self.address = None;
        self.edit = None;
        self.cursor = address;
        self.show_regions = false;
        self.searching = false;
        if let Some(target) = self.input.target.clone() {
            let selection = inspection::InspectionSelection::with_offset(
                Panel::Memory,
                &target,
                address.map_or(0, |address| u64::from(address) + 1),
            );
            cx.emit(InspectorIntent::SelectInspection(selection));
            cx.emit(InspectorIntent::ShowPanel(Panel::Memory));
        }
        cx.notify();
    }

    pub(super) fn summary(&self) -> Option<lotus_session::supervisor::SessionSummary> {
        let target = self.input.target.as_ref()?;
        target.resolve(&self.input.sessions).cloned()
    }

    pub(super) fn running(&self) -> bool {
        let Some(target) = self.input.target.as_ref() else {
            return false;
        };
        self.input.history.iter().any(|request| {
            request.panel == Panel::Memory
                && &request.target == target
                && matches!(request.status, DebugStatus::Running)
        })
    }

    pub(super) fn control(&self) -> bool {
        self.input.control.permits_mutation()
    }

    pub(super) fn edit_block(&self) -> Option<&'static str> {
        memory_edit_block(
            self.summary().as_ref(),
            self.input.control.gate(self.running()),
        )
    }

    #[cfg(test)]
    pub(crate) fn edit_is_open(&self) -> bool {
        self.edit.is_some()
    }

    #[cfg(test)]
    pub(crate) fn searching(&self) -> bool {
        self.searching
    }

    #[cfg(test)]
    pub(crate) fn edit_field(&self) -> Option<gpui::Entity<silvestris::controls::TextField>> {
        self.edit.as_ref().map(|edit| edit.input.field_entity())
    }

    #[cfg(test)]
    pub(crate) fn search_fields(
        &self,
    ) -> Option<(
        gpui::Entity<silvestris::controls::TextField>,
        gpui::Entity<silvestris::controls::TextField>,
        gpui::Entity<silvestris::controls::TextField>,
    )> {
        self.search.as_ref().map(|search| {
            (
                search.width.field_entity(),
                search.length.field_entity(),
                search.value.field_entity(),
            )
        })
    }

    fn button(
        &self,
        id: &'static str,
        label: &'static str,
        enabled: bool,
        tone: crate::lotus_window::Tone,
    ) -> silvestris::controls::Button {
        crate::lotus_window::small_button_helper(id, label, tone, enabled)
    }
}

impl EventEmitter<InspectorIntent> for MemoryPanel {}

impl Render for MemoryPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let mut body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .p_2()
            .gap_1()
            .text_size(px(theme::palette(cx).small_size));
        let Some(target) = self.input.target.clone() else {
            return div()
                .child("Select a session to inspect")
                .into_any_element();
        };
        body = body.child(format!("{} · epoch {}", target.id, target.epoch));
        let address = inspection::memory_address(self.offset);
        let cursor = self.cursor.or(address);
        let memory = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.view.memory.clone());
        body = body.child(self.toolbar(window, cx, address, cursor, memory.is_some()));
        if self.searching {
            if self.search.is_none() {
                self.search = Some(SearchForm::new(window, cx, cursor));
            }
            let form = self.search.take().expect("search ensured above");
            let body = super::memory_search::search_body(self, &form, cx);
            self.search = Some(form);
            return body.into_any_element();
        }
        body = self.address_entry(body, cx);
        if let Some(error) = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.view.error.as_ref())
        {
            let label = if error.kind == std::io::ErrorKind::Unsupported {
                "Unsupported · "
            } else {
                ""
            };
            return body
                .child(format!("{label}{}", error.message))
                .into_any_element();
        }
        let Some(memory) = memory else {
            return body.child("Loading memory…").into_any_element();
        };
        if address.is_none() || self.show_regions {
            return body
                .child(self.regions_view(&memory, cx))
                .into_any_element();
        }
        if let Some(error) = &memory.error {
            return body.child(error.clone()).into_any_element();
        }
        let Some(page) = memory
            .page
            .as_ref()
            .filter(|page| Some(page.address) == address)
            .cloned()
        else {
            return body
                .child("The worker returned no data for this address")
                .into_any_element();
        };
        let Some(cursor) = cursor else {
            return body.into_any_element();
        };
        self.page_body(body, &page, cursor, cx).into_any_element()
    }
}

impl MemoryPanel {
    /// The guest-address entry row, when the address form is open.
    fn address_entry(&self, mut body: Div, cx: &mut Context<'_, Self>) -> Div {
        let Some(input) = &self.address else {
            return body;
        };
        let next = input.number::<u32>("Address", cx);
        body = body
            .child(input.render("Guest address", cx))
            .children(next.as_ref().err().cloned())
            .child(
                self.button(
                    "memory-go",
                    "Go",
                    next.is_ok(),
                    crate::lotus_window::Tone::Plain,
                )
                .on_click(cx.listener(move |panel, _, _, cx| {
                    if let Ok(address) = next {
                        panel.jump_to(Some(address), cx);
                    }
                })),
            );
        body
    }

    fn page_body(
        &self,
        mut body: Div,
        page: &inspection::MemoryPage,
        cursor: u32,
        cx: &mut Context<'_, Self>,
    ) -> Div {
        body = body.child(format!(
            "0x{:08X} · {} of {} bytes · {}",
            page.address,
            page.bytes.len(),
            inspection::memory_length(page.address),
            if page.paused {
                "Paused safe point"
            } else {
                "Live safe-point sample"
            }
        ));
        let index = cursor.saturating_sub(page.address) as usize;
        if let Some(tail) = page.bytes.get(index..).filter(|slice| !slice.is_empty()) {
            if let Some(word) = tail
                .get(..4)
                .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
            {
                body = body.child(format!(
                    "0x{cursor:08X} · u32 LE {:08X} · BE {:08X}",
                    u32::from_le_bytes(word),
                    u32::from_be_bytes(word)
                ));
            }
            let (actions, blocked) = self.cursor_actions(page, tail, cursor, cx);
            body = body.child(actions).children(blocked);
            if let Some(edit) = &self.edit {
                body = body.child(self.edit_view(edit, cx));
            }
        }
        body.child(self.bytes_view(page, cursor, cx))
    }

    /// Edit/watchpoint/copy actions for the cursor word, plus the block
    /// reason shown beside them.
    fn cursor_actions(
        &self,
        page: &inspection::MemoryPage,
        tail: &[u8],
        cursor: u32,
        cx: &mut Context<'_, Self>,
    ) -> (Div, Option<&'static str>) {
        let blocked = self.edit_block();
        let can_edit = page.paused && blocked.is_none();
        let original = tail[..tail.len().min(16)].to_vec();
        let mut actions = div().flex().flex_wrap().gap_1();
        actions = actions.child(
            self.button(
                "memory-edit",
                "Edit bytes",
                can_edit,
                crate::lotus_window::Tone::Plain,
            )
            .on_click(cx.listener(move |panel, _, window, cx| {
                if can_edit && panel.edit_block().is_none() {
                    panel.edit = Some(MemoryEdit {
                        address: cursor,
                        original: original.clone(),
                        input: Input::new(window, cx, "Replacement hex bytes", hex(&original[..1])),
                    });
                    cx.notify();
                }
            })),
        );
        let watch_target = self.input.target.clone().expect("page body target");
        actions = actions.child(
            self.button(
                "memory-watch",
                "Watchpoint",
                true,
                crate::lotus_window::Tone::Plain,
            )
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(InspectorIntent::SetWatchpoint {
                    target: watch_target.clone(),
                    address: cursor,
                });
            })),
        );
        for (id, label, text) in [
            (
                "memory-copy-address",
                "Copy address",
                format!("0x{cursor:08x}"),
            ),
            ("memory-copy-hex", "Copy hex", hex(&page.bytes)),
            ("memory-copy-ascii", "Copy ASCII", ascii(&page.bytes)),
        ] {
            actions = actions.child(
                crate::lotus_window::small_button_helper(
                    id,
                    label,
                    crate::lotus_window::Tone::Plain,
                    true,
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                })),
            );
        }
        (actions, blocked)
    }
}

impl MemoryPanel {
    fn toolbar(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
        address: Option<u32>,
        cursor: Option<u32>,
        has_memory: bool,
    ) -> Div {
        let mut toolbar = div().flex().flex_wrap().gap_1();
        toolbar = toolbar.child(
            self.button(
                "memory-open-address",
                "Go to address",
                true,
                crate::lotus_window::Tone::Plain,
            )
            .on_click(cx.listener(move |panel, _, window, cx| {
                panel.address = Some(Input::new(
                    window,
                    cx,
                    "Guest address",
                    cursor.map_or_else(String::new, |a| format!("0x{a:08x}")),
                ));
                cx.notify();
            })),
        );
        toolbar = toolbar.child(
            self.button(
                "memory-show-regions",
                "Mapped regions",
                has_memory,
                crate::lotus_window::Tone::Plain,
            )
            .on_click(cx.listener(move |panel, _, _, cx| {
                panel.show_regions = !panel.show_regions;
                cx.notify();
            })),
        );
        toolbar = toolbar.child(
            crate::lotus_window::small_button_helper(
                "memory-search-toggle",
                if self.searching {
                    "Hex viewer"
                } else {
                    "Search memory"
                },
                crate::lotus_window::Tone::Plain,
                true,
            )
            .on_click(cx.listener(move |panel, _, window, cx| {
                panel.searching = !panel.searching;
                if panel.searching && panel.search.is_none() {
                    panel.search = Some(SearchForm::new(window, cx, cursor));
                }
                cx.notify();
            })),
        );
        if let Some(address) = address {
            for (id, label, dest) in [
                (
                    "memory-prev",
                    "Previous",
                    address.checked_sub(inspection::MEMORY_PAGE_BYTES),
                ),
                (
                    "memory-next",
                    "Next",
                    address.checked_add(inspection::memory_length(address)),
                ),
            ] {
                toolbar = toolbar.child(
                    self.button(id, label, dest.is_some(), crate::lotus_window::Tone::Plain)
                        .on_click(cx.listener(move |panel, _, _, cx| {
                            panel.jump_to(dest, cx);
                        })),
                );
            }
        }
        toolbar
    }

    fn edit_view(&self, edit: &MemoryEdit, cx: &mut Context<'_, Self>) -> Div {
        let palette = theme::palette(cx);
        let result = parse_bytes(edit.input.text(cx), edit.original.len());
        let mut body = div().flex().flex_col().gap_1().child(
            edit.input
                .render(&format!("Hex bytes at 0x{:08x}", edit.address), cx),
        );
        match result {
            Ok(bytes) => {
                let original = edit.original[..bytes.len()].to_vec();
                let allowed = original != bytes && self.edit_block().is_none();
                let target = self.input.target.clone();
                let address = edit.address;
                body = body
                    .child(div().font_family(palette.mono).child(format!(
                        "{} → {}",
                        hex(&original),
                        hex(&bytes)
                    )))
                    .child(
                        crate::lotus_window::small_button_helper(
                            "memory-write",
                            "Commit write",
                            crate::lotus_window::Tone::Danger,
                            allowed,
                        )
                        .on_click(cx.listener(move |panel, _, _, cx| {
                            if allowed {
                                if let Some(target) = &target {
                                    cx.emit(InspectorIntent::Controller(Command::PatchMemory {
                                        target: target.clone(),
                                        command: DebugCommand::WriteMemory {
                                            address,
                                            bytes: bytes.clone(),
                                        },
                                        original: original.clone(),
                                    }));
                                }
                                panel.edit = None;
                                cx.notify();
                            }
                        })),
                    );
            }
            Err(error) => body = body.child(error),
        }
        body.child(
            crate::lotus_window::small_button_helper(
                "memory-discard",
                "Discard edit",
                crate::lotus_window::Tone::Plain,
                true,
            )
            .on_click(cx.listener(move |panel, _, _, cx| {
                panel.edit = None;
                cx.notify();
            })),
        )
    }

    fn regions_view(
        &self,
        memory: &inspection::MemoryInspection,
        cx: &mut Context<'_, Self>,
    ) -> Div {
        let theme = theme::palette(cx);
        let regions = Arc::new(memory.regions.clone());
        let weak = cx.entity().downgrade();
        let target = self.input.target.clone();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(format!(
                "Mapped regions · {} shown · {} omitted",
                regions.len(),
                memory.omitted_regions
            ))
            .child("Memory reads use the worker's current guest process.")
            .child(
                silvestris::controls::table::virtual_table(
                    "memory-regions",
                    regions.len(),
                    move |range, _, cx| {
                        range
                            .map(|index| {
                                let region = &regions[index];
                                let (weak, _target, address) =
                                    (weak.clone(), target.clone(), region.address);
                                silvestris::controls::table::code_row(
                                    ("memory-region", index),
                                    27.0,
                                    cx,
                                )
                                .child(format!(
                                    "PID {} · {:08X} +{:X} · perms {:X}",
                                    region.process, address, region.length, region.permissions
                                ))
                                .cursor_pointer()
                                .hover(|row| row.bg(theme.action_hover))
                                .on_click(move |_, _, cx| {
                                    weak.update(cx, |panel, cx| panel.jump_to(Some(address), cx))
                                        .ok();
                                })
                            })
                            .collect()
                    },
                )
                .flex_1()
                .min_h_0(),
            )
    }

    fn bytes_view(
        &self,
        page: &inspection::MemoryPage,
        cursor: u32,
        cx: &mut Context<'_, Self>,
    ) -> Div {
        const WIDTH: usize = 8;
        let palette = theme::palette(cx);
        let original = Arc::new(page.bytes.clone());
        let base = page.address;
        let weak = cx.entity().downgrade();
        div().flex().flex_col().flex_1().min_h_0().child(
            silvestris::controls::table::virtual_table(
                "memory-bytes",
                original.len().div_ceil(WIDTH),
                move |range, _, cx| {
                    range
                        .map(|index| {
                            let offset = index * WIDTH;
                            let bytes = &original[offset..original.len().min(offset + WIDTH)];
                            let address = base + offset as u32;
                            let mut row = silvestris::controls::table::code_row(
                                ("memory-row", index),
                                24.0,
                                cx,
                            )
                            .child(
                                div()
                                    .w(crate::ui_scale::ui_px(68.0, cx))
                                    .flex_none()
                                    .child(format!("{address:08X}")),
                            );
                            for (column, byte) in bytes.iter().enumerate() {
                                let weak = weak.clone();
                                let cell = address + column as u32;
                                row = row.child(
                                    div()
                                        .id(("memory-byte", column))
                                        .debug_selector(move || format!("memory-byte-{cell:08x}"))
                                        .w(crate::ui_scale::ui_px(19.0, cx))
                                        .flex_none()
                                        .text_center()
                                        .when(cursor == cell, |cell| {
                                            cell.bg(palette.action_pressed)
                                        })
                                        .hover(|cell| cell.bg(palette.action_hover))
                                        .cursor_pointer()
                                        .child(format!("{byte:02X}"))
                                        .on_click(move |_, _, cx| {
                                            weak.update(cx, |panel, cx| {
                                                panel.cursor = Some(cell);
                                                panel.edit = None;
                                                cx.notify();
                                            })
                                            .ok();
                                        }),
                                );
                            }
                            row.child(div().pl_2().child(ascii(bytes)))
                        })
                        .collect()
                },
            )
            .flex_1()
            .min_h_0(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(backend: &str, playing: bool) -> lotus_session::supervisor::SessionSummary {
        let mut telemetry = lotus_session::telemetry::Telemetry::new();
        telemetry.state = if playing {
            lotus_session::SessionState::Running
        } else {
            lotus_session::SessionState::Paused
        };
        telemetry.playing = playing;
        telemetry.backend_name = backend.into();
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
    fn edit_block_reasons_follow_check_order() {
        assert_eq!(
            memory_edit_block(None, EditGate::Allowed),
            Some("Session or guest changed")
        );
        let paused_citnlo = summary("CITnLO", false);
        assert_eq!(
            memory_edit_block(Some(&paused_citnlo), EditGate::Denied),
            Some("Control is disabled for this host")
        );
        let azahar = summary("AZAHAR", false);
        assert_eq!(
            memory_edit_block(Some(&azahar), EditGate::Allowed),
            Some("Memory writes require CITnLO")
        );
        let running_guest = summary("CITnLO", true);
        assert_eq!(
            memory_edit_block(Some(&running_guest), EditGate::Allowed),
            Some("Pause the guest to edit memory")
        );
        assert_eq!(
            memory_edit_block(Some(&paused_citnlo), EditGate::Busy),
            Some("Waiting for memory write and readback")
        );
        assert_eq!(
            memory_edit_block(Some(&paused_citnlo), EditGate::Allowed),
            None,
            "a paused controlled CITnLO session may edit"
        );
    }

    #[test]
    fn parse_bytes_bounds_and_hex() {
        assert_eq!(
            parse_bytes("de ad be ef", 4),
            Ok(vec![0xde, 0xad, 0xbe, 0xef])
        );
        assert_eq!(parse_bytes("", 4), Err("Enter at least one byte"));
        assert_eq!(parse_bytes("zz", 4), Err("Use two-digit hexadecimal bytes"));
        assert!(
            parse_bytes("aa bb cc", 2).is_err(),
            "over the page length is rejected"
        );
        assert_eq!(hex(&[0x0a, 0xff]), "0A FF");
        assert_eq!(ascii(&[b'a', 0]), "a.");
    }
}
