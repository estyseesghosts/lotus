//! The Timeline and IPC inspector views: event pages and capture controls.
//!
//! The form (search text, category filter, raw selection) is per target and
//! panel. The panel renders a pure `TimelineView` and asks through intents:
//! page changes become `SelectInspection`, capture toggles become `Debug`.

use gpui::{
    div, px, AnyElement, Context, Div, EventEmitter, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window,
};
use lotus_protocol::capabilities::feature;
use lotus_protocol::debug::DebugCommand;
use lotus_protocol::debug::EventCategory;
use serde_json::Value;

use super::inspector_intent::InspectorIntent;
use super::panel_input::PanelInput;
use crate::desktop_controller::DebugRequest;
use crate::inspection::{self, Panel, SessionTarget};
use crate::inspector::Input;
use crate::theme;

const CATEGORIES: [(&str, &str, EventCategory); 6] = [
    ("stopped", "Stops", EventCategory::Stopped),
    ("log", "Guest logs", EventCategory::Log),
    ("native_log", "Native logs", EventCategory::NativeLog),
    ("svc", "SVC", EventCategory::Svc),
    ("ipc", "IPC", EventCategory::Ipc),
    ("pica", "PICA", EventCategory::Pica),
];

fn category_of(kind: &str) -> &str {
    match kind {
        "guest_log" | "hio_stdout" | "logpoint" => "log",
        "svc_enter" | "svc_exit" => "svc",
        "stopped" | "stop" => "stopped",
        other => other,
    }
}

/// The per-target form state.
pub(crate) struct TimelineForm {
    query: Input,
    filter: usize,
    selected: Option<u64>,
    capture: bool,
}

impl TimelineForm {
    pub(crate) fn new(window: &mut Window, cx: &mut gpui::App) -> Self {
        Self {
            query: Input::new(window, cx, "Search this page", String::new()),
            filter: 0,
            selected: None,
            capture: false,
        }
    }
}

/// One timeline row: guest event sequence and its rendered text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TimelineRow {
    pub(crate) sequence: u64,
    pub(crate) text: String,
}

/// What a timeline page shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TimelineView {
    pub(crate) offset: u64,
    pub(crate) latest: u64,
    pub(crate) next: Option<u64>,
    pub(crate) lost_total: String,
    pub(crate) pending_lost_total: String,
    pub(crate) history_gap: bool,
    pub(crate) gaps: usize,
    pub(crate) rows: Vec<TimelineRow>,
    pub(crate) selected_raw: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) loading: bool,
}

/// Resolve one timeline page into rows. `filter` is the form's category
/// index (5 is forced for IPC by the caller); `search` is the query text.
pub(crate) fn timeline_view_model(
    snapshot: Option<&inspection::InspectionSnapshot>,
    filter: usize,
    search: &str,
) -> TimelineView {
    let Some(snapshot) = snapshot else {
        return TimelineView {
            loading: true,
            ..TimelineView::default()
        };
    };
    if let Some(error) = &snapshot.view.error {
        return TimelineView {
            error: Some(error.message.clone()),
            ..TimelineView::default()
        };
    }
    let Some(data) = snapshot.view.data.as_ref() else {
        return TimelineView {
            loading: true,
            ..TimelineView::default()
        };
    };
    let events = data["events"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let search = search.trim().to_lowercase();
    let rows = events
        .iter()
        .filter_map(|event| {
            let kind = event["kind"].as_str().unwrap_or("unknown");
            let group = category_of(kind);
            let matched = match filter {
                0 => true,
                1..=6 => CATEGORIES[filter - 1].0 == group,
                _ => !CATEGORIES.iter().any(|(key, _, _)| *key == group),
            };
            if !matched
                || (!search.is_empty()
                    && !inspection::json_preview(event, 48_000)
                        .to_lowercase()
                        .contains(&search))
            {
                return None;
            }
            let context = event["frame"].as_u64().map_or_else(
                || format!("tick {}", event["guest_ticks"]),
                |frame| format!("frame {frame} · tick {}", event["guest_ticks"]),
            );
            Some(TimelineRow {
                sequence: event["sequence"].as_u64()?,
                text: format!("#{} · {} · {context}", event["sequence"], kind),
            })
        })
        .collect::<Vec<_>>();
    let gaps = events
        .windows(2)
        .filter(|pair| {
            pair[0]["sequence"]
                .as_u64()
                .zip(pair[1]["sequence"].as_u64())
                .is_some_and(|(a, b)| b > a.saturating_add(1))
        })
        .count();
    TimelineView {
        offset: snapshot.offset.unwrap_or(0),
        latest: data["latest"].as_u64().unwrap_or(0),
        next: snapshot.view.next,
        lost_total: data["lost_total"].to_string(),
        pending_lost_total: data["pending_lost_total"].to_string(),
        history_gap: data["history_gap"] == true,
        gaps,
        rows,
        ..TimelineView::default()
    }
}

/// The Timeline/IPC inspector panel. One entity serves both panels; the
/// current panel rides in `PanelInput`'s history and the snapshot.
#[derive(Default)]
pub(crate) struct EventTimelinePanel {
    input: PanelInput,
    snapshot: Option<inspection::InspectionSnapshot>,
    form: Option<TimelineForm>,
    panel: Panel,
    paused: bool,
    subscriptions: bool,
    history: Vec<DebugRequest>,
    bound_target: Option<SessionTarget>,
}

impl EventTimelinePanel {
    /// Push the current input and snapshot.
    pub(crate) fn set_snapshot(
        &mut self,
        input: PanelInput,
        panel: Panel,
        snapshot: Option<inspection::InspectionSnapshot>,
        summary: Option<&lotus_session::supervisor::SessionSummary>,
        history: Vec<DebugRequest>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.bound_target != input.target || self.panel != panel {
            self.bound_target = input.target.clone();
            self.form = None;
        }
        self.input = input;
        self.panel = panel;
        self.snapshot = snapshot;
        self.history = history;
        if let Some(summary) = summary {
            self.paused = !summary.telemetry.playing
                && summary.telemetry.state == lotus_session::SessionState::Paused;
            self.subscriptions = summary
                .telemetry
                .worker_features
                .contains(feature::EVENT_SUBSCRIPTIONS);
        } else {
            self.paused = false;
            self.subscriptions = false;
        }
        cx.notify();
    }

    fn control(&self) -> bool {
        self.input.control.permits_mutation()
    }

    fn view(&self, cx: &gpui::App) -> TimelineView {
        let filter = if self.panel == Panel::Ipc {
            5
        } else {
            self.form.as_ref().map_or(0, |form| form.filter)
        };
        let search = self.form.as_ref().map_or("", |form| form.query.text(cx));
        let mut view = timeline_view_model(self.snapshot.as_ref(), filter, search);
        if let Some(selected) = self.form.as_ref().and_then(|form| form.selected) {
            if let Some(data) = self.snapshot.as_ref().and_then(|s| s.view.data.as_ref()) {
                if let Some(raw) = data["events"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default()
                    .iter()
                    .find(|event| event["sequence"].as_u64() == Some(selected))
                {
                    view.selected_raw = Some(inspection::json_preview(raw, 48_000));
                }
            }
        }
        view
    }

    fn page_button(
        &self,
        id: &'static str,
        label: &'static str,
        enabled: bool,
        offset: u64,
        next: Option<u64>,
        cx: &mut Context<'_, Self>,
    ) -> silvestris::controls::Button {
        let target = self.input.target.clone();
        let panel = self.panel;
        crate::lotus_window::small_button_helper(
            id,
            label,
            crate::lotus_window::Tone::Plain,
            enabled,
        )
        .on_click(cx.listener(move |_, _, _, cx| {
            if enabled {
                if let Some(target) = &target {
                    cx.emit(InspectorIntent::ChangeInspectionPage {
                        target: target.clone(),
                        panel,
                        offset,
                        next,
                    });
                }
            }
        }))
    }

    fn action(
        &self,
        id: &'static str,
        label: &'static str,
        command: DebugCommand,
        permitted: bool,
        cx: &mut Context<'_, Self>,
    ) -> silvestris::controls::Button {
        let target = self.input.target.clone();
        let panel = self.panel;
        let enabled = permitted && command.validate().is_ok();
        crate::lotus_window::small_button_helper(
            id,
            label,
            crate::lotus_window::Tone::Plain,
            enabled,
        )
        .on_click(cx.listener(move |_, _, _, cx| {
            if enabled {
                if let Some(target) = &target {
                    cx.emit(InspectorIntent::Debug {
                        target: target.clone(),
                        panel,
                        command: command.clone(),
                    });
                }
            }
        }))
    }
}

impl EventEmitter<InspectorIntent> for EventTimelinePanel {}

impl EventTimelinePanel {
    fn timeline_header(
        &self,
        mut body: Div,
        target: &SessionTarget,
        cx: &mut Context<'_, Self>,
    ) -> Div {
        body = body.child(format!("{} · epoch {}", target.id, target.epoch));
        body = body.child(
            crate::lotus_window::small_button_helper(
                "event-filters",
                "Search and capture controls",
                crate::lotus_window::Tone::Plain,
                true,
            )
            .on_click(cx.listener(move |panel, _, window, cx| {
                if panel.form.is_none() {
                    panel.form = Some(TimelineForm::new(window, cx));
                }
                if let Some(form) = &mut panel.form {
                    form.capture = !form.capture;
                }
                cx.notify();
            })),
        );
        body
    }

    fn search_section(
        &self,
        mut body: Div,
        view: &TimelineView,
        data: &Value,
        cx: &mut Context<'_, Self>,
    ) -> Div {
        let palette = theme::palette(cx);
        if let Some(form) = &self.form {
            body = body.child(form.query.render("Search raw fields on this page", cx));
            if self.panel == Panel::Timeline {
                let categories = [
                    "All",
                    "Stops",
                    "Guest logs",
                    "Native logs",
                    "SVC",
                    "IPC",
                    "PICA",
                    "Other",
                ];
                body = body.child(
                    silvestris::controls::PopUpButton::new(
                        "event-category",
                        "Event category",
                        categories.map(SharedString::from).to_vec(),
                    )
                    .selected(Some(form.filter))
                    .size(silvestris::controls::ControlSize::Small)
                    .on_choose(cx.listener(
                        move |panel, index: &usize, _, cx| {
                            if let Some(form) = &mut panel.form {
                                form.filter = *index;
                            }
                            cx.notify();
                        },
                    )),
                );
            }
            if form.capture {
                body = body.child(self.capture_section(data, cx));
            }
        }
        if view.gaps > 0 {
            body = body.child(format!("{} sequence gaps in this page", view.gaps));
        }
        if let Some(raw) = &view.selected_raw {
            body = body.child(
                div()
                    .id("event-raw")
                    .max_h(crate::ui_scale::ui_px(130.0, cx))
                    .overflow_y_scroll()
                    .font_family(palette.mono)
                    .child(raw.clone()),
            );
        }
        body
    }

    fn rows_section(
        &self,
        body: Div,
        view: &TimelineView,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let palette = theme::palette(cx);
        let rows = std::rc::Rc::new(view.rows.clone());
        let hover = palette.action_hover;
        let weak_panel = cx.entity().downgrade();
        body.child(
            silvestris::controls::table::virtual_table(
                "event-page",
                rows.len(),
                move |range, _, cx| {
                    let weak_panel = weak_panel.clone();
                    range
                        .map(|index| {
                            let TimelineRow {
                                sequence: seq,
                                text,
                            } = rows[index].clone();
                            let weak_panel_row = weak_panel.clone();
                            silvestris::controls::table::code_row(("event", index), 26.0, cx)
                                .cursor_pointer()
                                .hover(move |row| row.bg(hover))
                                .child(text)
                                .on_click(move |_, window, cx| {
                                    let seq = seq;
                                    weak_panel_row
                                        .update(cx, |panel, cx| {
                                            ensure_form(panel, window, cx);
                                            if let Some(form) = &mut panel.form {
                                                form.selected =
                                                    (form.selected != Some(seq)).then_some(seq);
                                            }
                                            cx.notify();
                                        })
                                        .ok();
                                })
                        })
                        .collect()
                },
            )
            .flex_1()
            .min_h_0(),
        )
        .into_any_element()
    }
}

impl Render for EventTimelinePanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let mut body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_1()
            .p_2()
            .text_size(px(palette.small_size));
        let Some(target) = self.input.target.clone() else {
            return div()
                .child("Select a session to inspect")
                .into_any_element();
        };
        body = self.timeline_header(body, &target, cx);
        let view = self.view(cx);
        if view.loading {
            return body.child("Loading events…").into_any_element();
        }
        if let Some(error) = &view.error {
            return body.child(error.clone()).into_any_element();
        }
        let Some(data) = self.snapshot.as_ref().and_then(|s| s.view.data.clone()) else {
            return body.into_any_element();
        };
        let mut pages = div().flex().flex_wrap().gap_1();
        pages = pages
            .child(self.page_button(
                "event-previous",
                "Previous",
                view.offset > 0,
                view.offset,
                None,
                cx,
            ))
            .child(
                self.page_button(
                    "event-next",
                    "Next",
                    view.next
                        .is_some_and(|n| n > view.offset && n < view.latest),
                    view.offset,
                    view.next,
                    cx,
                ),
            )
            .child(self.page_button(
                "event-latest",
                "Latest page",
                view.latest.saturating_sub(64) > view.offset,
                view.offset,
                Some(view.latest.saturating_sub(64)),
                cx,
            ));
        body = body.child(pages).child(format!(
            "After #{} · latest #{} · {} history evictions · {} pending drops",
            view.offset, view.latest, view.lost_total, view.pending_lost_total
        ));
        if view.history_gap {
            body = body.child("The worker reports a history gap before this page.");
        }
        body = self.search_section(body, &view, &data, cx);
        if view.rows.is_empty() {
            return body.child("No events match this page.").into_any_element();
        }
        self.rows_section(body, &view, cx).into_any_element()
    }
}

fn ensure_form(
    panel: &mut EventTimelinePanel,
    window: &mut Window,
    cx: &mut Context<'_, EventTimelinePanel>,
) {
    if panel.form.is_none() {
        panel.form = Some(TimelineForm::new(window, cx));
    }
}

impl EventTimelinePanel {
    fn capture_section(&self, data: &Value, cx: &mut Context<'_, Self>) -> gpui::Stateful<Div> {
        let mut controls = div()
            .id("event-capture")
            .max_h(crate::ui_scale::ui_px(200.0, cx))
            .flex_none()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        controls = self.subscriptions_section(controls, data, cx);
        if self.panel == Panel::Timeline {
            controls = self.citrace_section(controls, data, cx);
        }
        controls
    }

    fn subscriptions_section(
        &self,
        mut controls: gpui::Stateful<Div>,
        data: &Value,
        cx: &mut Context<'_, Self>,
    ) -> gpui::Stateful<Div> {
        let status = &data["subscriptions"];
        let control = self.control();
        if self.subscriptions {
            for (field, label) in [
                ("history", "Worker history"),
                ("notify", "Worker notifications"),
            ] {
                controls = self.subscription_group(controls, field, label, status, control, cx);
            }
            controls = controls.child("MCP delivery subscriptions are managed by each client. PICA events also require GPU capture.");
        } else {
            controls = controls.child("The worker does not advertise event subscriptions.");
        }
        for (id, label, enabled) in [
            ("event-trace-on", "Enable SVC and IPC trace", true),
            ("event-trace-off", "Disable SVC and IPC trace", false),
        ] {
            controls = controls.child(self.action(
                id,
                label,
                DebugCommand::Trace { enabled },
                control,
                cx,
            ));
        }
        controls
    }

    /// One subscription category row group for `field`, appended to `controls`.
    fn subscription_group(
        &self,
        mut controls: gpui::Stateful<Div>,
        field: &str,
        label: &'static str,
        status: &Value,
        control: bool,
        cx: &mut Context<'_, Self>,
    ) -> gpui::Stateful<Div> {
        let selected = CATEGORIES
            .iter()
            .filter(|(key, _, _)| {
                status[field]
                    .as_array()
                    .is_some_and(|items| items.iter().any(|item| item == key))
            })
            .map(|(_, _, category)| *category)
            .collect::<Vec<_>>();
        let mut row = div().flex().flex_wrap().gap_1();
        for (key, name, category) in CATEGORIES {
            let enabled = selected.contains(&category);
            let mut changed = selected.clone();
            if enabled {
                changed.retain(|item| *item != category);
            } else {
                changed.push(category);
            }
            let command = if field == "notify" {
                DebugCommand::EventsConfigure {
                    notify: Some(changed),
                    history: None,
                }
            } else {
                DebugCommand::EventsConfigure {
                    notify: None,
                    history: Some(changed),
                }
            };
            let allowed = control && category != EventCategory::Stopped && status[field].is_array();
            row = row.child(
                crate::lotus_window::small_button_helper(
                    format!("event-{field}-{key}"),
                    name,
                    if enabled {
                        crate::lotus_window::Tone::Primary
                    } else {
                        crate::lotus_window::Tone::Plain
                    },
                    allowed,
                )
                .on_click(cx.listener(move |panel, _, _, cx| {
                    if allowed {
                        if let Some(target) = panel.input.target.clone() {
                            cx.emit(InspectorIntent::Debug {
                                target,
                                panel: panel.panel,
                                command: command.clone(),
                            });
                        }
                    }
                })),
            );
        }
        controls = controls.child(label).child(row);
        controls
    }

    fn citrace_status(
        &self,
        mut controls: gpui::Stateful<Div>,
        trace: &Value,
        recording: bool,
    ) -> gpui::Stateful<Div> {
        let supported = trace["recording"].is_boolean();
        if supported {
            controls = controls
                .child(format!(
                    "CiTrace · {} · {} frames · {} elements · {} bytes · {} dropped",
                    if recording {
                        "Recording"
                    } else if trace["gpu_replay_view"] == true {
                        "Replay view"
                    } else {
                        "Idle"
                    },
                    trace["frames"],
                    trace["elements"],
                    trace["data_bytes"],
                    trace["dropped"]
                ))
                .child(format!(
                    "Worker pin {} · profile {}",
                    trace["identity"]["source"], trace["profile_hash"]
                ))
                .child("CiTrace scanning is opt-in and can slow emulation.");
            if trace["truncated"] == true {
                controls = controls.child("The recording is truncated.");
            }
        }
        controls
    }

    fn citrace_artifact(
        &self,
        mut controls: gpui::Stateful<Div>,
        cx: &mut Context<'_, Self>,
    ) -> gpui::Stateful<Div> {
        let artifact = self
            .history
            .iter()
            .rev()
            .find(|request| matches!(request.native_command(), Some(DebugCommand::CitraceStop)))
            .and_then(|request| match &request.status {
                crate::desktop_controller::DebugStatus::Finished { view, .. } => {
                    view.data.as_deref()
                }
                _ => None,
            })
            .map(|reply| &reply["artifacts"][0])
            .filter(|artifact| artifact["uri"].is_string());
        if let Some(artifact) = artifact {
            let uri = artifact["uri"].as_str().unwrap_or_default().to_owned();
            let export_uri = uri.clone();
            controls = controls
                .child(format!(
                    "Captured artifact · SHA-256 {}",
                    artifact["sha256"]
                ))
                .child(
                    crate::lotus_window::small_button_helper(
                        "citrace-export",
                        "Save trace as…",
                        crate::lotus_window::Tone::Plain,
                        true,
                    )
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        let target = panel.input.target.clone();
                        let uri = export_uri.clone();
                        let path = cx.prompt_for_new_path(
                            &std::path::PathBuf::new(),
                            Some("lotus-trace.ctf"),
                        );
                        cx.spawn(async move |this, cx| {
                            if let Ok(Ok(Some(path))) = path.await {
                                if let Some(target) = target {
                                    this.update(cx, |_panel, cx| {
                                        cx.emit(InspectorIntent::Controller(
                                            crate::desktop_controller::Command::ExportTrace {
                                                target,
                                                uri,
                                                path,
                                            },
                                        ));
                                    })
                                    .ok();
                                }
                            }
                        })
                        .detach();
                    })),
                )
                .child(
                    crate::lotus_window::small_button_helper(
                        "citrace-copy",
                        "Copy artifact URI",
                        crate::lotus_window::Tone::Plain,
                        true,
                    )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(uri.clone()));
                    })),
                );
        }
        controls
    }

    fn citrace_section(
        &self,
        mut controls: gpui::Stateful<Div>,
        data: &Value,
        cx: &mut Context<'_, Self>,
    ) -> gpui::Stateful<Div> {
        let control = self.control();
        if self.panel == Panel::Timeline {
            let trace = &data["citrace"];
            if let Some(error) = trace["error"].as_str() {
                controls = controls.child(format!("CiTrace · {error}"));
            }
            let supported = trace["recording"].is_boolean();
            let recording = trace["recording"] == true;
            controls = self.citrace_status(controls, trace, recording);
            for (id, label, command, permitted) in [
                (
                    "citrace-start",
                    "Record CiTrace",
                    DebugCommand::CitraceStart,
                    self.paused && !recording,
                ),
                (
                    "citrace-stop",
                    "Finish CiTrace",
                    DebugCommand::CitraceStop,
                    recording,
                ),
                (
                    "citrace-replay",
                    "Replay last CiTrace",
                    DebugCommand::CitraceReplay,
                    self.paused && !recording,
                ),
            ] {
                controls = controls.child(self.action(
                    id,
                    label,
                    command,
                    supported && control && permitted,
                    cx,
                ));
            }
            controls = self.citrace_artifact(controls, cx);
            controls = controls.child(
                crate::lotus_window::small_button_helper(
                    "events-import",
                    "Import event JSONL",
                    crate::lotus_window::Tone::Plain,
                    true,
                )
                .on_click(cx.listener(|_, _, _, cx| {
                    cx.emit(InspectorIntent::OpenTrace);
                })),
            );
        }
        controls
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(data: &Value) -> inspection::InspectionSnapshot {
        inspection::InspectionSnapshot {
            target: None,
            panel: Panel::Timeline,
            offset: Some(0),
            cpu: Default::default(),
            view: std::sync::Arc::new(inspection::Inspection::from_value(data, Panel::Timeline)),
        }
    }

    #[test]
    fn category_groups_match_the_worker_kinds() {
        assert_eq!(category_of("guest_log"), "log");
        assert_eq!(category_of("svc_enter"), "svc");
        assert_eq!(category_of("stopped"), "stopped");
        assert_eq!(category_of("bare_metal"), "bare_metal");
    }

    #[test]
    fn rows_filter_by_category_and_search() {
        let data = serde_json::json!({
            "latest": 100, "lost_total": 2, "pending_lost_total": 1,
            "events": [
                {"sequence": 1, "kind": "guest_log", "guest_ticks": 10},
                {"sequence": 2, "kind": "svc_enter", "guest_ticks": 11, "frame": 3},
                {"sequence": 5, "kind": "teleport_event", "guest_ticks": 12},
            ],
        });
        let snap = snapshot(&data);
        let all = timeline_view_model(Some(&snap), 0, "");
        assert_eq!(all.rows.len(), 3, "all events match the empty filter");
        assert_eq!(all.gaps, 1, "one sequence gap (2 -> 5)");
        assert!(
            all.rows[0].text.contains("tick 10"),
            "no frame names the tick"
        );
        assert!(
            all.rows[1].text.contains("frame 3"),
            "a frame names frame and tick"
        );
        let svc = timeline_view_model(Some(&snap), 4, "");
        assert_eq!(svc.rows.len(), 1, "the SVC filter keeps one row");
        assert_eq!(svc.rows[0].sequence, 2);
        let searched = timeline_view_model(Some(&snap), 0, "teleport");
        assert_eq!(
            searched.rows.len(),
            1,
            "search keeps the matching raw field"
        );
    }

    #[test]
    fn a_missing_snapshot_is_loading_not_empty() {
        let view = timeline_view_model(None, 0, "");
        assert!(view.loading, "no snapshot means loading");
        assert!(view.rows.is_empty());
    }
}
