//! The States inspector view: rewind, checkpoints and movies.
//!
//! The form is created on demand from the worker's reported values and the
//! saved debugger defaults; the panel then only renders and emits intents.
//! Destructive commands (SaveState, LoadState) go through the window's
//! confirmation sheet as before.

use gpui::{
    div, px, Context, Div, EventEmitter, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Window,
};
use lotus_protocol::capabilities::feature;
use lotus_protocol::debug::DebugCommand;
use lotus_session::settings_store::DebugDefaults;
use serde_json::Value;

use super::inspector_intent::InspectorIntent;
use super::panel_input::PanelInput;
use crate::inspection::{Panel, SessionTarget};
use crate::inspector::Input;
use crate::theme;

/// Interval, compression level and queue the rewind form starts from: the
/// worker's active configuration while rewind runs, otherwise the saved
/// debugger defaults (lotus#56), then the worker's reported values, then the
/// worker defaults (`DebugCommand::RewindConfigure`).
pub(crate) fn rewind_fields(status: &Value, defaults: DebugDefaults) -> [String; 3] {
    let active = status["enabled"] == true;
    let value = |key: &str, saved: Option<i64>, fallback: i64| {
        saved
            .filter(|_| !active)
            .or_else(|| status[key].as_i64())
            .unwrap_or(fallback)
            .to_string()
    };
    [
        value(
            "interval_frames",
            defaults.rewind_interval_frames.map(i64::from),
            1,
        ),
        value(
            "compression_level",
            defaults.rewind_compression_level.map(i64::from),
            3,
        ),
        value(
            "compression_queue",
            defaults.rewind_compression_queue.map(i64::from),
            1,
        ),
    ]
}

/// The rewind/movie form. Created once per target.
/// Whether a rewind configure call enables or disables rewind.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RewindOp {
    Enable,
    Disable,
}

pub(crate) struct SnapshotForm {
    capacity: Input,
    budget: Input,
    interval: Input,
    level: Input,
    queue: Input,
    core: Input,
    checkpoint: Input,
    movie: Input,
}

impl SnapshotForm {
    pub(crate) fn new(
        window: &mut Window,
        cx: &mut gpui::App,
        status: &Value,
        defaults: DebugDefaults,
    ) -> Self {
        let budget = status["budget_bytes"].as_u64().unwrap_or(128 << 20) >> 20;
        let capacity = status["capacity"].as_i64().unwrap_or(64).to_string();
        let [interval, level, queue] = rewind_fields(status, defaults);
        let mut field = |label, text| Input::new(window, cx, label, text);
        Self {
            capacity: field("Capacity", capacity),
            budget: field("Budget", budget.max(16).to_string()),
            interval: field("Checkpoint interval", interval),
            level: field("Compression level", level),
            queue: field("Compression queue", queue),
            core: field("Core", "0".into()),
            checkpoint: field("Checkpoint name", String::new()),
            movie: field("Movie name", String::new()),
        }
    }

    fn configure(
        &self,
        op: RewindOp,
        queue_control: bool,
        cx: &gpui::App,
    ) -> Result<DebugCommand, String> {
        let enabled = op == RewindOp::Enable;
        let compression_level =
            crate::debugger_palette::parse_integer(self.level.text(cx).trim(), true)
                .ok()
                .and_then(|value| value.as_i64())
                .and_then(|level| i8::try_from(level).ok())
                .ok_or("Compression level requires a signed integer")?;
        let command = DebugCommand::RewindConfigure {
            enabled,
            capacity: self.capacity.number("Capacity", cx)?,
            budget_mib: self.budget.number("Budget", cx)?,
            interval_frames: Some(self.interval.number("Interval", cx)?),
            compression_level: Some(compression_level),
            compression_queue: queue_control
                .then(|| self.queue.number("Compression queue", cx))
                .transpose()?,
        };
        command.validate().map_err(str::to_owned)?;
        Ok(command)
    }
}

/// Boolean States-view facts packed into one flags word.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct StatesFlags(u8);

impl StatesFlags {
    pub(crate) const PAUSED: Self = Self(1 << 0);
    pub(crate) const IDLE: Self = Self(1 << 1);
    pub(crate) const QUEUE_CONTROL: Self = Self(1 << 2);

    pub(crate) fn contains(self, flag: Self) -> bool {
        self.0 & flag.0 != 0
    }

    fn insert(&mut self, flag: Self) {
        self.0 |= flag.0;
    }
}

/// How far rewind support goes for the current target.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RewindReadiness {
    /// The reply carries no rewind object.
    #[default]
    Unsupported,
    /// Rewind exists but holds no checkpoints.
    Supported,
    /// Checkpoints exist to rewind to.
    Available,
    /// Rewind is currently enabled.
    Enabled,
}

impl RewindReadiness {
    /// Checkpoints exist to rewind to (the old `rewind_available`).
    pub(crate) fn is_available(self) -> bool {
        matches!(self, Self::Available)
    }
}

/// What the States view shows for the current target.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StatesView {
    pub(crate) target: Option<SessionTarget>,
    pub(crate) flags: StatesFlags,
    pub(crate) rewind: RewindReadiness,
    pub(crate) lines_top: Vec<String>,
    pub(crate) policy_note: String,
    pub(crate) rewind_error: Option<String>,
    pub(crate) movie_mode: Option<String>,
    pub(crate) movie_prepared: Option<String>,
    pub(crate) checkpoints: Vec<String>,
    pub(crate) checkpoints_error: Option<String>,
}

/// Resolve the States view from a reply and the summary. `paused` and `idle`
/// come from telemetry; the rest from the reply JSON.
fn policy_and_movie_lines(
    view: &mut StatesView,
    data: Option<&Value>,
    _rewind: &Value,
    movie: &Value,
    idle: bool,
) {
    if let Some(policy) = data.map(|data| &data["rewind_policy"]) {
        view.lines_top.push(format!(
            "Host rewind limit · {}",
            policy["memory_limit_mib"]
                .as_u64()
                .map_or_else(|| "unlimited".into(), |cap| format!("{cap} MiB"))
        ));
        if let Some(owners) = policy["memory_reserved_mib"].as_object() {
            for (owner, budget) in owners {
                view.lines_top
                    .push(format!("{owner} · {budget} MiB reserved"));
            }
        }
    }
    if let Some(error) = movie["error"].as_str() {
        view.movie_mode = Some(format!("Movie · {error}"));
    } else if let Some(mode) = movie["mode"].as_u64() {
        let label = match mode {
            1 => "Recording",
            2 => "Playing",
            3 => "Finished",
            _ => "Inactive",
        };
        view.movie_mode = Some(format!(
            "Movie {label} · {} · {}/{} inputs · {} dropped",
            movie["name"], movie["input_index"], movie["total_inputs"], movie["dropped_inputs"]
        ));
        if movie["prepared"]
            .as_str()
            .is_some_and(|plan| !plan.is_empty())
            && idle
        {
            view.movie_prepared = movie["prepared"]
                .as_str()
                .map(|plan| format!("Prepared to {plan}. Open the guest content in this session."));
        }
    }
}

pub(crate) fn states_view_model(
    target: &SessionTarget,
    summary: &lotus_session::supervisor::SessionSummary,
    data: Option<&Value>,
) -> StatesView {
    let telemetry = &summary.telemetry;
    let paused = !telemetry.playing && telemetry.state == lotus_session::SessionState::Paused;
    let idle = telemetry.state == lotus_session::SessionState::Idle;
    let queue_control = telemetry
        .worker_features
        .contains(feature::REWIND_COMPRESSION_QUEUE);
    let rewind = data.map(|data| &data["rewind"]).unwrap_or(&Value::Null);
    let movie = data.map(|data| &data["movie"]).unwrap_or(&Value::Null);
    let supported = rewind["enabled"].is_boolean();
    let available =
        rewind["enabled"] == true && rewind["snapshots"].as_u64().is_some_and(|depth| depth > 0);
    let enabled = rewind["enabled"] == true;
    let mut flags = StatesFlags::default();
    if paused {
        flags.insert(StatesFlags::PAUSED);
    }
    if idle {
        flags.insert(StatesFlags::IDLE);
    }
    if queue_control {
        flags.insert(StatesFlags::QUEUE_CONTROL);
    }
    let mut view = StatesView {
        target: Some(target.clone()),
        flags,
        rewind: if available {
            RewindReadiness::Available
        } else if enabled {
            RewindReadiness::Enabled
        } else if supported {
            RewindReadiness::Supported
        } else {
            RewindReadiness::Unsupported
        },
        rewind_error: rewind["error"].as_str().map(str::to_owned),
        policy_note: telemetry.policy_note.clone(),
        ..StatesView::default()
    };
    if supported {
        view.lines_top.push(format!(
            "Rewind {} · {} of {} checkpoints · {} lost · {} bytes stored, {} awaiting compression",
            if enabled { "enabled" } else { "disabled" },
            rewind["snapshots"],
            rewind["capacity"],
            rewind["lost_snapshots"],
            rewind["bytes"],
            rewind["compression_pending_bytes"]
        ));
        view.lines_top.push(format!(
            "Worker settings · {} MiB · every {} frames · zstd {} · queue {}",
            rewind["budget_bytes"].as_u64().unwrap_or(0) >> 20,
            rewind["interval_frames"],
            rewind["compression_level"],
            rewind["compression_queue"]
        ));
    }
    policy_and_movie_lines(&mut view, data, rewind, movie, idle);
    match data.and_then(|data| data["checkpoints"]["states"].as_array()) {
        Some(states) => {
            let mut names = states
                .iter()
                .filter_map(Value::as_str)
                .take(16)
                .map(str::to_owned)
                .collect::<Vec<_>>();
            names.sort_unstable();
            view.checkpoints = names;
        }
        None => {
            view.checkpoints_error = data
                .and_then(|data| data["checkpoints"]["error"].as_str())
                .map(str::to_owned);
        }
    }
    view
}

/// The States inspector panel.
#[derive(Default)]
pub(crate) struct SnapshotsPanel {
    input: PanelInput,
    view: StatesView,
    form: Option<SnapshotForm>,
    /// Saved debugger defaults for the form, supplied by the window because
    /// they come from the host.
    defaults: DebugDefaults,
    /// The worker's reported rewind object, for seeding the form.
    status: Value,
    /// The reply error line for this snapshot, if any.
    snapshot_error: Option<String>,
    bound_target: Option<SessionTarget>,
}

impl SnapshotsPanel {
    /// Push the current input and reply. `data` is the snapshot's data
    /// object; `snapshot_error` its error entry.
    pub(crate) fn set_snapshot(
        &mut self,
        input: PanelInput,
        summary: Option<&lotus_session::supervisor::SessionSummary>,
        data: Option<&Value>,
        snapshot_error: Option<String>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.bound_target != input.target {
            self.bound_target = input.target.clone();
            self.form = None;
        }
        let target = input.target.clone();
        self.input = input;
        self.snapshot_error = snapshot_error;
        if let (Some(target), Some(summary)) = (&target, summary) {
            self.view = states_view_model(target, summary, data);
            self.status = data
                .map(|data| data["rewind"].clone())
                .unwrap_or(Value::Null);
        } else {
            self.view = StatesView::default();
            self.status = Value::Null;
        }
        cx.notify();
    }

    /// The saved debugger defaults the form starts from.
    pub(crate) fn set_defaults(&mut self, defaults: DebugDefaults) {
        self.defaults = defaults;
    }

    fn control(&self) -> bool {
        self.input.control.permits_mutation()
    }

    fn command_button(
        &self,
        id: &'static str,
        label: &'static str,
        command: DebugCommand,
        permitted: bool,
        cx: &mut Context<'_, Self>,
    ) -> silvestris::controls::Button {
        let target = self.input.target.clone();
        let enabled = permitted && command.validate().is_ok();
        crate::lotus_window::small_button_helper(
            id,
            label,
            crate::lotus_window::Tone::Plain,
            enabled,
        )
        .on_click(cx.listener(move |_panel, _, _, cx| {
            if enabled {
                if let Some(target) = &target {
                    cx.emit(InspectorIntent::Debug {
                        target: target.clone(),
                        panel: Panel::States,
                        command: command.clone(),
                    });
                }
            }
        }))
    }
}

impl EventEmitter<InspectorIntent> for SnapshotsPanel {}

impl SnapshotsPanel {
    fn header(&self, body: gpui::Stateful<Div>) -> gpui::Stateful<Div> {
        let mut body = body;
        let target = self
            .view
            .target
            .clone()
            .expect("the snapshots header is rendered only with a target");
        body = body.child(format!("{} · epoch {}", target.id, target.epoch));
        if let Some(message) = &self.snapshot_error {
            body = body.child(message.clone());
        }
        if let Some(error) = &self.view.rewind_error {
            body = body.child(format!("Rewind · {error}"));
        }
        for line in &self.view.lines_top {
            body = body.child(line.clone());
        }
        if !self.view.policy_note.is_empty() {
            body = body.child(self.view.policy_note.clone());
        }
        if let Some(mode) = &self.view.movie_mode {
            body = body.child(mode.clone());
        }
        if let Some(prepared) = &self.view.movie_prepared {
            body = body.child(prepared.clone());
        }
        body
    }

    fn rewind_section(
        &self,
        form: &SnapshotForm,
        mut body: gpui::Stateful<Div>,
        cx: &mut Context<'_, Self>,
    ) -> gpui::Stateful<Div> {
        if self.view.rewind == RewindReadiness::Unsupported {
            return body;
        }
        body = body.children([
            form.capacity.render("Capacity (1–128)", cx),
            form.budget.render("Worker budget (16–256 MiB)", cx),
            form.interval.render("Interval (1–60 frames)", cx),
            form.level.render("Compression level (−7 to 19)", cx),
        ]);
        if self.view.flags.contains(StatesFlags::QUEUE_CONTROL) {
            body = body
                .child(form.queue.render("Compression queue (0–4)", cx))
                .child("Each queued checkpoint holds serialized data in RAM. Zero compresses on the emulation thread.");
        } else {
            body = body.child("This worker does not advertise compression queue control.");
        }
        for (id, label, op) in [
            (
                "rewind-configure",
                "Enable or update rewind",
                RewindOp::Enable,
            ),
            ("rewind-disable", "Disable rewind", RewindOp::Disable),
        ] {
            match form.configure(op, self.view.flags.contains(StatesFlags::QUEUE_CONTROL), cx) {
                Ok(command) => {
                    body = body.child(self.command_button(id, label, command, self.control(), cx));
                }
                Err(error) if op == RewindOp::Enable => body = body.child(error),
                Err(_) => {}
            }
        }
        body = body.child(form.core.render("ARM11 core (0–3)", cx));
        match form.core.number("Core", cx) {
            Ok(core) => {
                body = body.child(self.command_button(
                    "rewind-step",
                    "Reverse step",
                    DebugCommand::ReverseStep { core },
                    self.view.rewind.is_available()
                        && self.control()
                        && self.view.flags.contains(StatesFlags::PAUSED),
                    cx,
                ));
            }
            Err(error) => body = body.child(error),
        }
        body.child(self.command_button(
            "rewind-continue",
            "Reverse continue",
            DebugCommand::ReverseContinue,
            self.view.rewind.is_available()
                && self.control()
                && self.view.flags.contains(StatesFlags::PAUSED),
            cx,
        ))
    }

    fn checkpoints_section(
        &self,
        target: &SessionTarget,
        form: &SnapshotForm,
        mut body: gpui::Stateful<Div>,
        cx: &mut Context<'_, Self>,
    ) -> gpui::Stateful<Div> {
        body = body.child(form.checkpoint.render("Checkpoint name", cx));
        let name = form.checkpoint.text(cx).trim().into();
        let save = DebugCommand::SaveState { name };
        body = body
            .children(save.validate().err())
            .child(self.command_button(
                "checkpoint-save",
                "Save state",
                save,
                self.control() && self.view.flags.contains(StatesFlags::PAUSED),
                cx,
            ));
        if self.view.checkpoints.is_empty() {
            body = body.child("No saved checkpoints.");
        }
        for (index, name) in self.view.checkpoints.iter().enumerate() {
            let owner = target.clone();
            let name = name.clone();
            body = body.child(
                div().flex().justify_between().child(name.clone()).child(
                    crate::lotus_window::small_button_helper(
                        format!("checkpoint-restore-{index}"),
                        "Restore",
                        crate::lotus_window::Tone::Plain,
                        self.control() && self.view.flags.contains(StatesFlags::PAUSED),
                    )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(InspectorIntent::Debug {
                            target: owner.clone(),
                            panel: Panel::States,
                            command: DebugCommand::LoadState { name: name.clone() },
                        });
                    })),
                ),
            );
        }
        if let Some(message) = &self.view.checkpoints_error {
            body = body.child(message.clone());
        } else if !self.view.flags.contains(StatesFlags::PAUSED)
            && self.view.checkpoints.is_empty()
            && !self.view.checkpoints.is_empty()
        {
            body = body.child("Pause the guest to browse or restore checkpoints.");
        }
        body
    }

    fn movie_section(
        &self,
        form: &SnapshotForm,
        mut body: gpui::Stateful<Div>,
        cx: &mut Context<'_, Self>,
    ) -> gpui::Stateful<Div> {
        body = body.child(form.movie.render("Movie name", cx))
            .child("Prepare a movie before opening guest content. To replay a saved movie, reopen its primary card without content and prepare read-only playback.")
            .child("Repeatable playback requires the recorded content, worker pin and deterministic profile.");
        let name = form.movie.text(cx).trim().to_owned();
        let record = DebugCommand::MovieRecord { name: name.clone() };
        let play = DebugCommand::MoviePlay {
            name,
            read_only: true,
        };
        body = body.children(record.validate().err());
        for (id, label, command, allowed) in [
            (
                "movie-record",
                "Prepare recording",
                record,
                self.view.flags.contains(StatesFlags::IDLE),
            ),
            (
                "movie-play",
                "Prepare read-only replay",
                play,
                self.view.flags.contains(StatesFlags::IDLE),
            ),
            (
                "movie-stop",
                "Stop movie",
                DebugCommand::MovieStop,
                self.view.target.is_some() && self.view.movie_mode.is_some(),
            ),
        ] {
            body =
                body.child(self.command_button(id, label, command, self.control() && allowed, cx));
        }
        body
    }
}

impl Render for SnapshotsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let body = div()
            .id("snapshots-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_2()
            .p_2()
            .text_size(px(theme::palette(cx).small_size))
            .overflow_y_scroll();
        let Some(target) = self.view.target.clone() else {
            return div()
                .child("Select a session to inspect")
                .into_any_element();
        };
        let body = self.header(body);
        if self.form.is_none() {
            let status = self.status.clone();
            let defaults = self.defaults;
            let body = body.child(
                crate::lotus_window::small_button_helper(
                    "snapshots-edit",
                    "Open history controls",
                    crate::lotus_window::Tone::Plain,
                    true,
                )
                .on_click(cx.listener(move |panel, _, window, cx| {
                    panel.form = Some(SnapshotForm::new(window, cx, &status, defaults));
                    cx.notify();
                })),
            );
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(body)
                .into_any_element();
        }
        let form = self
            .form
            .as_ref()
            .expect("the form was checked as some just above");
        let body = self.rewind_section(form, body, cx);
        let body = self.checkpoints_section(&target, form, body, cx);
        let body = self.movie_section(form, body, cx);
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(body)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(
        state: lotus_session::SessionState,
        epoch: u64,
    ) -> lotus_session::supervisor::SessionSummary {
        let mut telemetry = lotus_session::telemetry::Telemetry::new();
        telemetry.state = state;
        telemetry.epoch = epoch;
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

    fn target(epoch: u64) -> SessionTarget {
        SessionTarget {
            id: "fixture".into(),
            created_unix_ms: 1,
            epoch,
        }
    }

    #[test]
    fn rewind_lines_and_availability_follow_the_reply() {
        let data = serde_json::json!({
            "rewind": {"enabled": true, "snapshots": 3, "capacity": 64, "lost_snapshots": 1,
                "bytes": 2048, "compression_pending_bytes": 0, "budget_bytes": 134217728,
                "interval_frames": 60, "compression_level": 3, "compression_queue": 1},
            "checkpoints": {"states": ["b", "a"]},
        });
        let view = states_view_model(
            &target(2),
            &summary(lotus_session::SessionState::Paused, 2),
            Some(&data),
        );
        assert_eq!(
            view.rewind,
            RewindReadiness::Available,
            "rewind object present"
        );
        assert!(view.rewind.is_available(), "3 checkpoints available");
        assert!(view.flags.contains(StatesFlags::PAUSED), "a paused summary");
        assert_eq!(
            view.checkpoints,
            vec!["a".to_string(), "b".to_string()],
            "names sorted"
        );
        assert!(
            view.lines_top
                .iter()
                .any(|line| line.contains("3 of 64 checkpoints")),
            "the summary line names the depth: {:?}",
            view.lines_top
        );
    }

    #[test]
    fn a_disabled_rewind_is_supported_but_unavailable() {
        let data = serde_json::json!({
            "rewind": {"enabled": false, "snapshots": 0},
            "movie": {"mode": 1, "name": "m", "input_index": 4, "total_inputs": 10,
                "dropped_inputs": 1, "prepared": ""},
        });
        let view = states_view_model(
            &target(1),
            &summary(lotus_session::SessionState::Idle, 1),
            Some(&data),
        );
        assert_eq!(
            view.rewind,
            RewindReadiness::Supported,
            "the enabled flag is a boolean"
        );
        assert_ne!(
            view.rewind,
            RewindReadiness::Available,
            "no depth means unavailable"
        );
        assert!(view.flags.contains(StatesFlags::IDLE), "an idle summary");
        assert_eq!(
            view.movie_mode.as_deref(),
            Some("Movie Recording · \"m\" · 4/10 inputs · 1 dropped"),
            "the movie line names the mode"
        );
    }

    #[test]
    fn rewind_form_prefers_active_config_then_saved_defaults() {
        let defaults = DebugDefaults {
            rewind_interval_frames: Some(30),
            rewind_compression_level: Some(-3),
            ..DebugDefaults::default()
        };
        let idle = serde_json::json!({"enabled": false, "interval_frames": 1,
            "compression_level": 3, "compression_queue": 2});
        assert_eq!(rewind_fields(&idle, defaults), ["30", "-3", "2"]);
        let running = serde_json::json!({"enabled": true, "interval_frames": 4,
            "compression_level": 5, "compression_queue": 0});
        assert_eq!(rewind_fields(&running, defaults), ["4", "5", "0"]);
        assert_eq!(
            rewind_fields(&Value::Null, DebugDefaults::default()),
            ["1", "3", "1"]
        );
    }
}
