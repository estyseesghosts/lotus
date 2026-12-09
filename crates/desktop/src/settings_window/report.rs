//! The loaded settings report and the state derived from it.

use lotus_session::supervisor::Supervisor;
use lotus_settings::{Availability, Descriptor};
use serde_json::Value;

use super::Target;

/// The loaded settings report and the lists that arrive with it. `generation`
/// is the stale-report guard: a load for a previous target is dropped.
#[derive(Default)]
pub(super) struct ReportState {
    pub(super) report: Option<Value>,
    pub(super) report_error: Option<String>,
    pub(super) generation: u64,
    pub(super) cards: Vec<String>,
    pub(super) presets: Vec<String>,
}

impl ReportState {
    pub(super) fn clear(&mut self) {
        self.report = None;
        self.report_error = None;
    }

    /// Apply a loaded report only if it belongs to the target still selected.
    /// A response for the previous target is dropped rather than painted.
    pub(super) fn apply(
        &mut self,
        generation: u64,
        report: Result<Value, std::io::Error>,
        cards: Result<Vec<String>, std::io::Error>,
        presets: Vec<String>,
    ) -> bool {
        if self.generation != generation {
            return false;
        }
        match report {
            Ok(report) => {
                self.report = Some(report);
                self.report_error = None;
            }
            Err(error) => {
                self.report = None;
                self.report_error = Some(error.to_string());
            }
        }
        if let Ok(cards) = cards {
            self.cards = cards;
        }
        self.presets = presets;
        true
    }

    /// Whether the saved settings file for `target` cannot be read.
    pub(super) fn saved_read_only(&self, target: &Target) -> bool {
        let name = match target {
            Target::Global => "global.json",
            Target::Card(_) => "lotus-settings.json",
            Target::Secondary(_) => return false,
        };
        self.report
            .as_ref()
            .and_then(|report| report["read_only"].as_array())
            .is_some_and(|paths| {
                paths.iter().filter_map(Value::as_str).any(|path| {
                    std::path::Path::new(path)
                        .file_name()
                        .is_some_and(|file| file == name)
                })
            })
    }

    pub(super) fn saved_editable(&self, target: &Target, control: bool) -> bool {
        control && self.report.is_some() && !self.saved_read_only(target)
    }

    /// A branch-only setting the mounted worker does not list.
    pub(super) fn unavailable_on_mounted_worker(&self, descriptor: &Descriptor) -> bool {
        matches!(descriptor.availability, Availability::BranchOnly { .. })
            && self
                .report
                .as_ref()
                .and_then(|report| report["effective_settings"].as_object())
                .is_some_and(|settings| {
                    !settings.is_empty() && !settings.contains_key(&descriptor.key)
                })
    }

    /// Pending restarts for saved settings, and the limit in effect for an
    /// unset or zero host budget, which the field alone cannot show
    /// (`Policy::budget`, lotus#56).
    pub(super) fn pending_note(&self, host: Option<&Supervisor>, key: &str) -> Option<String> {
        if let Some(note) = host.and_then(|host| budget_note(host, key)) {
            return Some(note);
        }
        let report = self.report.as_ref()?;
        if let Some(cards) = report["pending_cards"][key].as_array() {
            return Some(if cards.len() == 1 {
                "Restart required on one mounted card.".into()
            } else {
                format!("Restart required on {} mounted cards.", cards.len())
            });
        }
        let details = &report["pending_details"][key];
        if details["status"] != "pending" {
            return None;
        }
        let effective = &details["effective"];
        if effective.is_null() {
            Some("Applies at the next start.".into())
        } else if details["apply"] == "live" {
            Some(format!("Saved. Current worker value is {effective}."))
        } else {
            Some(format!(
                "Restart required. Current worker value is {effective}."
            ))
        }
    }
}

/// The limit the supervisor enforces for an optional host budget
/// (`lotus_session::policy::Policy`), as reported under `policy` by `lotus_status`.
fn budget_note(host: &Supervisor, key: &str) -> Option<String> {
    let policy = &host.config().policy;
    let limit = match key.strip_prefix("lotus.host.policy.")? {
        "rewind_sessions" => policy.rewind_limit(),
        "rewind_memory_mib" => policy.rewind_memory_limit(),
        "gpu_capture_sessions" => policy.gpu_capture_limit(),
        "snapshot_slots" => policy.snapshot_limit(),
        _ => return None,
    };
    Some(limit.map_or_else(
        || "In effect: unlimited.".into(),
        |limit| format!("In effect: {limit}."),
    ))
}
