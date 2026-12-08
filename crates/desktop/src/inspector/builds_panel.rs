//! The Builds inspector view: build profiles and their jobs.
//!
//! A pure view model (`builds_view_model`) turns the reply JSON into rows;
//! the panel renders rows and emits `Debug` intents. It holds no state of
//! its own beyond the last input.

use gpui::{
    div, px, AnyElement, Context, EventEmitter, InteractiveElement, IntoElement, ParentElement,
    Render, StatefulInteractiveElement, Styled, Window,
};
use lotus_protocol::debug::DebugCommand as D;
use serde_json::Value;

use super::inspector_intent::InspectorIntent;
use super::panel_input::PanelInput;
use crate::inspection::Panel;
use crate::theme;

/// What one profile row offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProfileRow {
    pub(crate) name: String,
}

/// What one job row offers. `compare_with` is the newer succeeded job this
/// job can be compared against, if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct JobRow {
    pub(crate) id: u64,
    pub(crate) profile: String,
    pub(crate) state: String,
    pub(crate) loaded: bool,
    pub(crate) can_relaunch: bool,
    pub(crate) compare_with: Option<u64>,
    pub(crate) sha256: Option<String>,
    pub(crate) reason: Option<String>,
}

/// The Builds view, ready to draw. `profiles` is empty until the reply
/// arrives; `no_profiles` is true once a reply lists none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct BuildsView {
    pub(crate) profiles: Vec<ProfileRow>,
    pub(crate) jobs: Vec<JobRow>,
    pub(crate) no_profiles: bool,
}

/// Parse one Builds reply into rows. A missing or non-array field reads as
/// empty; a job without a numeric id is dropped.
pub(crate) fn builds_view_model(data: &Value) -> BuildsView {
    let profiles: Vec<ProfileRow> = data["profiles"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|profile| profile["name"].as_str())
        .map(|name| ProfileRow {
            name: name.to_owned(),
        })
        .collect();
    let no_profiles = data["profiles"].as_array().is_some_and(Vec::is_empty);
    let mut previous: Option<u64> = None;
    let mut jobs = Vec::new();
    for job in data["jobs"].as_array().into_iter().flatten().rev() {
        let Some(id) = job["job"].as_u64() else {
            continue;
        };
        let state = job["state"].as_str().unwrap_or_default().to_owned();
        let profile = job["profile"].as_str().unwrap_or_default().to_owned();
        let loaded = job["build"]["output"]["asset"].is_string()
            && job["build"]["output"]["asset"] == data["active_asset"];
        let can_relaunch = state == "succeeded" && job["build"]["kind"] == "3dsx";
        let compare_with = if state == "succeeded" { previous } else { None };
        if state == "succeeded" {
            previous = Some(id);
        }
        jobs.push(JobRow {
            id,
            profile,
            state,
            loaded,
            can_relaunch,
            compare_with,
            sha256: job["build"]["output"]["sha256"].as_str().map(str::to_owned),
            reason: job["reason"].as_str().map(str::to_owned),
        });
    }
    BuildsView {
        profiles,
        jobs,
        no_profiles,
    }
}

impl BuildsView {
    /// Whether `command` may run under this view's control state: a
    /// mutating command needs control, a read does not.
    fn permits(&self, command: &D, input: &PanelInput) -> bool {
        input.control.permits_mutation() || !command.mutates()
    }
}

/// The Builds inspector panel. Holds the pushed input and the last reply.
pub(crate) struct BuildsPanel {
    input: PanelInput,
    data: Option<Value>,
}

impl BuildsPanel {
    pub(crate) fn new() -> Self {
        Self {
            input: PanelInput::empty(),
            data: None,
        }
    }

    /// Push the current input. `cx.notify()`s when the view changes.
    pub(crate) fn set_input(&mut self, input: PanelInput, cx: &mut Context<Self>) {
        let changed = self.input.target != input.target
            || self.input.control != input.control
            || !std::sync::Arc::ptr_eq(&self.input.sessions, &input.sessions);
        self.input = input;
        if changed {
            cx.notify();
        }
    }

    /// Push the newest Builds reply. The caller keeps the retained snapshot.
    pub(crate) fn set_data(&mut self, data: Option<Value>, cx: &mut Context<Self>) {
        if self.data != data {
            self.data = data;
            cx.notify();
        }
    }

    fn command_button(
        &self,
        id: String,
        label: &'static str,
        command: D,
        cx: &mut Context<Self>,
    ) -> silvestris::controls::Button {
        let target = self.input.target.clone();
        let permitted = self.view().permits(&command, &self.input);
        crate::lotus_window::small_button_helper(
            id,
            label,
            crate::lotus_window::Tone::Plain,
            permitted,
        )
        .on_click(cx.listener(move |panel, _, _, cx| {
            let _ = panel;
            if let Some(target) = &target {
                cx.emit(InspectorIntent::Debug {
                    target: target.clone(),
                    panel: Panel::Builds,
                    command: command.clone(),
                });
            }
        }))
    }

    fn view(&self) -> BuildsView {
        self.data
            .as_ref()
            .map_or_else(BuildsView::default, builds_view_model)
    }
}

impl EventEmitter<InspectorIntent> for BuildsPanel {}

impl Render for BuildsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let colors = theme::palette(cx);
        let mut content = div()
            .id("build-jobs")
            .flex()
            .flex_col()
            .min_h_0()
            .overflow_y_scroll()
            .gap_2()
            .p_3()
            .text_size(px(colors.ui_size));
        let view = self.view();
        if view.no_profiles {
            content = content.child("Configure a build profile in the Lotus host configuration.");
        }
        for profile in &view.profiles {
            content = content.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(profile.name.clone())
                    .child(self.command_button(
                        format!("build-{}", profile.name),
                        "Build",
                        D::Build {
                            profile: profile.name.clone().into(),
                        },
                        cx,
                    )),
            );
        }
        for job in &view.jobs {
            let mut actions = div().flex().flex_wrap().gap_1().child(self.command_button(
                format!("build-log-{}", job.id),
                "Log",
                D::BuildStatus {
                    job: Some(job.id),
                    log_from: 0,
                },
                cx,
            ));
            if job.state == "running" {
                actions = actions.child(self.command_button(
                    format!("build-cancel-{}", job.id),
                    "Cancel",
                    D::BuildCancel { job: job.id },
                    cx,
                ));
            }
            if job.state == "succeeded" {
                if job.can_relaunch {
                    actions = actions.child(self.command_button(
                        format!("build-relaunch-{}", job.id),
                        "Relaunch",
                        D::RelaunchBuild { job: job.id },
                        cx,
                    ));
                }
                if let Some(newer) = job.compare_with {
                    actions = actions.child(self.command_button(
                        format!("build-compare-{}", job.id),
                        "Compare with next",
                        D::CompareBuilds {
                            a: job.id,
                            b: newer,
                        },
                        cx,
                    ));
                }
            }
            content = content.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .border_t_1()
                    .border_color(colors.border)
                    .pt_2()
                    .child(format!(
                        "#{} {} / {}",
                        job.id,
                        job.profile,
                        if job.loaded {
                            "loaded"
                        } else {
                            job.state.as_str()
                        }
                    ))
                    .children(job.sha256.clone())
                    .children(job.reason.clone())
                    .child(actions),
            );
        }
        content.into_any_element()
    }
}

impl Default for BuildsPanel {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(jobs: serde_json::Value) -> Value {
        serde_json::json!({
            "profiles": [{"name": "ci"}, {"name": "dev"}],
            "active_asset": "loaded.3dsx",
            "jobs": jobs,
        })
    }

    #[test]
    fn jobs_keep_newest_first_and_compare_against_the_next_succeeded() {
        let view = builds_view_model(&serde_json::json!({
            "profiles": [],
            "active_asset": "loaded.3dsx",
            "jobs": [
                {"job": 1, "state": "succeeded", "profile": "ci",
                 "build": {"kind": "3dsx", "output": {"asset": "loaded.3dsx", "sha256": "aa"}}},
                {"job": 2, "state": "running", "profile": "dev",
                 "build": {"kind": "3dsx", "output": {}}},
                {"job": 3, "state": "succeeded", "profile": "ci",
                 "build": {"kind": "elf", "output": {}}},
                {"job": 4, "state": "failed", "profile": "ci", "reason": "boom",
                 "build": {"kind": "3dsx", "output": {}}},
            ],
        }));
        assert!(
            view.no_profiles,
            "an empty profiles array is the no-profiles note"
        );
        let ids: Vec<u64> = view.jobs.iter().map(|job| job.id).collect();
        assert_eq!(ids, vec![4, 3, 2, 1], "jobs are newest first");
        let job1 = &view.jobs[3];
        assert!(job1.loaded, "job 1 produced the active asset");
        assert!(job1.can_relaunch, "job 1 is a succeeded 3dsx");
        assert_eq!(
            job1.compare_with,
            Some(3),
            "job 1 compares with newer job 3"
        );
        assert_eq!(job1.sha256.as_deref(), Some("aa"));
        let job3 = &view.jobs[1];
        assert!(!job3.can_relaunch, "job 3 is an elf, not relaunchable");
        assert_eq!(job3.compare_with, None, "job 3 has no newer succeeded job");
    }

    #[test]
    fn a_job_without_an_id_is_dropped_and_missing_fields_read_empty() {
        let view = builds_view_model(&data(serde_json::json!([
            {"state": "queued"},
            {"job": 7},
        ])));
        assert_eq!(view.profiles.len(), 2, "both profiles are listed");
        assert_eq!(view.jobs.len(), 1, "the id-less job is dropped");
        let job = &view.jobs[0];
        assert_eq!(job.id, 7);
        assert_eq!(job.state, "", "a missing state reads as empty");
        assert_eq!(job.compare_with, None, "an unsucceeded job never compares");
        assert!(!job.can_relaunch, "an unsucceeded job cannot relaunch");
    }

    #[test]
    fn a_mutating_command_needs_control_and_a_read_does_not() {
        use crate::inspector::ControlState;
        let mut input = PanelInput::empty();
        let view = BuildsView::default();
        assert!(
            view.permits(
                &D::BuildStatus {
                    job: None,
                    log_from: 0
                },
                &input
            ),
            "BuildStatus is a read and always permitted"
        );
        assert!(
            !view.permits(
                &D::Build {
                    profile: "ci".into()
                },
                &input
            ),
            "Build mutates and control is denied"
        );
        input.control = ControlState::Allowed;
        assert!(
            view.permits(
                &D::Build {
                    profile: "ci".into()
                },
                &input
            ),
            "Build is permitted once control is allowed"
        );
    }
}
