//! Pure helpers and input records shared by the settings editors.

use super::Descriptor;
use super::Group;
use super::Kind;
use super::Owner;
use super::Target;
use super::Value;
use gpui::div;
use gpui::AnyElement;
use gpui::App;
use gpui::{IntoElement, ParentElement, Styled};
use silvestris::ActiveTheme;

/// Rich Presence connection text for a root-pushed status snapshot.
pub(super) fn presence_text(status: &crate::presence::Status) -> String {
    match status {
        crate::presence::Status::Off => "Starting\u{2026}".to_string(),
        crate::presence::Status::Waiting(_) => "Discord not reachable; retrying".to_string(),
        crate::presence::Status::Shown(None) => "Connected \u{b7} nothing loaded".to_string(),
        crate::presence::Status::Shown(Some(activity)) => {
            format!("Connected \u{b7} {}", activity.details)
        }
    }
}

/// Step, bounds and integer-ness of a numeric setting.
pub(super) fn stepper(kind: &Kind) -> Option<StepSpec> {
    match kind {
        Kind::Integer {
            min,
            max,
            choices: None,
            ..
        } => Some(StepSpec {
            step: 1.0,
            min: min.map(|v| v as f64),
            max: max.map(|v| v as f64),
            integer: true,
        }),
        Kind::Float { min, max } => {
            let step = match (min, max) {
                (Some(low), Some(high)) => nice_step((high - low) / 100.0),
                _ => 0.1,
            };
            Some(StepSpec {
                step,
                min: *min,
                max: *max,
                integer: false,
            })
        }
        _ => None,
    }
}

/// Step, bounds and integer-ness of a numeric setting.
#[derive(Clone, Copy)]
pub(super) struct StepSpec {
    pub(super) step: f64,
    pub(super) min: Option<f64>,
    pub(super) max: Option<f64>,
    pub(super) integer: bool,
}

/// `raw` rounded up to 1, 2 or 5 times a power of ten.
pub(super) fn nice_step(raw: f64) -> f64 {
    if raw <= 0.0 || !raw.is_finite() {
        return 0.1;
    }
    let power = 10f64.powf(raw.log10().floor());
    let mantissa = raw / power;
    let nice = if mantissa <= 1.0 {
        1.0
    } else if mantissa <= 2.0 {
        2.0
    } else if mantissa <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice * power
}

pub(super) fn choices(kind: &Kind) -> Option<Vec<Value>> {
    let (nullable, list): (bool, Vec<Value>) = match kind {
        Kind::Integer {
            choices: Some(list),
            nullable,
            ..
        } => (*nullable, list.iter().map(|c| Value::from(*c)).collect()),
        Kind::String {
            choices: Some(list),
            nullable,
            ..
        } => (
            *nullable,
            list.iter().map(|c| Value::from(c.clone())).collect(),
        ),
        _ => return None,
    };
    Some(
        nullable
            .then_some(Value::Null)
            .into_iter()
            .chain(list)
            .collect(),
    )
}

/// Label of a choice; null on a debugger default leaves the request field to the worker.
pub(super) fn choice_text(descriptor: &Descriptor, value: &Value) -> String {
    if value.is_null() {
        return if descriptor.owner == Owner::Debugger {
            "Worker default".into()
        } else {
            "Unset".into()
        };
    }
    descriptor
        .choice_label(value)
        .map_or_else(|| display(value), str::to_string)
}

pub(super) fn display(value: &Value) -> String {
    match value {
        Value::Bool(true) => "On".into(),
        Value::Bool(false) => "Off".into(),
        Value::Null => "—".into(),
        Value::String(text) if text.is_empty() => "(empty)".into(),
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        other => {
            let text = other.to_string();
            if text.len() > 48 {
                format!("{}…", &text[..text.floor_char_boundary(47)])
            } else {
                text
            }
        }
    }
}

pub(super) fn reset_label(target: &Target, descriptor: &Descriptor) -> &'static str {
    match (target, descriptor.owner) {
        (_, Owner::Desktop) => "Reset to default",
        (Target::Global, _) => "Reset to default",
        (Target::Card(_), _) => "Reset to Global",
        (Target::Secondary(_), _) => "Use inherited binding",
    }
}

/// One pane's visible rows and how they are grouped.
pub(super) struct PaneRows {
    pub(super) tabbed: bool,
    pub(super) tab: &'static str,
    pub(super) grouped: bool,
    pub(super) rows: Vec<&'static Descriptor>,
}

/// The window facts the status lines report.
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is an independent condition read separately by the notes"
)]
pub(super) struct StatusFacts<'a> {
    pub(super) target: &'a Target,
    pub(super) error: Option<&'a str>,
    pub(super) report_error: Option<&'a str>,
    pub(super) host_present: bool,
    pub(super) report_present: bool,
    pub(super) control: bool,
    pub(super) preferences_writable: bool,
    pub(super) mcp_status: &'a str,
    pub(super) presence_status: &'a crate::presence::Status,
    pub(super) discord_presence: bool,
    pub(super) saved_read_only: bool,
}

/// Status and error lines above a pane's rows.
pub(super) fn status_notes(group: Group, facts: &StatusFacts<'_>, cx: &mut App) -> Vec<AnyElement> {
    let theme = cx.theme().clone();
    let note = |text: String, color| {
        div()
            .text_size(crate::ui_scale::font_px(cx.theme().type_.size_small, cx))
            .text_color(silvestris::convert::hsla(color))
            .child(text)
            .into_any_element()
    };
    let c = &theme.colors;
    let mut out = vec![note(
        match facts.target {
            Target::Global => {
                "Defaults for cards and new secondary sessions. Live settings update \
                mounted cards that inherit the value. Other worker settings apply at the next start."
                    .into()
            }
            Target::Card(card) => format!(
                "Overrides for card {card}. Unset values inherit Global. Live settings update \
                 the mounted worker. Other worker settings apply at the next start."
            ),
            Target::Secondary(_) =>
                "Changes apply to this secondary session and expire when it stops.".into(),
        },
        c.text_secondary,
    )];
    if let Some(error) = facts.error {
        out.push(note(error.to_string(), c.error));
    }
    if let Some(error) = facts.report_error {
        let context = if matches!(facts.target, Target::Secondary(_)) {
            "Could not read temporary settings."
        } else {
            "Could not read saved settings."
        };
        out.push(note(format!("{context} {error}"), c.error));
    } else if facts.host_present && !facts.report_present {
        out.push(note("Loading saved settings…".into(), c.text_secondary));
    }
    if facts.saved_read_only {
        out.push(note(
            "The saved settings file could not be read. Its values are read-only.".into(),
            c.warning,
        ));
    }
    if !facts.host_present {
        out.push(note(
            "No host configuration: only desktop preferences can be changed.".into(),
            c.warning,
        ));
    } else if !facts.control {
        out.push(note(
            "This host is read-only (allow_control is off): only desktop preferences can be changed.".into(),
            c.warning,
        ));
    }
    if !facts.preferences_writable {
        out.push(note(
            "desktop.json has no location or could not be read: preference changes last until Lotus closes."
                .into(),
            c.warning,
        ));
    }
    if group == Group::McpAutomation && !facts.mcp_status.is_empty() {
        out.push(note(facts.mcp_status.to_string(), c.text_secondary));
    }
    if group == Group::Discord && facts.discord_presence {
        out.push(note(presence_text(facts.presence_status), c.text_secondary));
    }
    out
}
