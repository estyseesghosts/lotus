//! Descriptor vocabulary and the descriptor itself: groups, owners, apply
//! classes, scopes, value kinds, branches, availability and presentation
//! are the field types of `Descriptor`.

use serde::Serialize;
use serde_json::Value;

use super::azahar;
use super::setting_error::SettingError;

/// Settings groups by what a person wants to change, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    /// Everyday host and window settings.
    General,
    /// Where sessions and their data live.
    SessionsStorage,
    /// Core emulation behavior.
    Emulation,
    /// GPU, renderer and screens.
    GraphicsDisplay,
    /// Audio output and device input.
    AudioDevices,
    /// Keyboard, controller and touch input.
    Controls,
    /// Debugger defaults and tracing.
    DebuggingTracing,
    /// MCP server and automation.
    McpAutomation,
    /// Rich Presence.
    Discord,
    /// Worker and host internals.
    Advanced,
}

impl Group {
    /// Every group in display order.
    pub const ALL: [Group; 10] = [
        Group::General,
        Group::SessionsStorage,
        Group::Emulation,
        Group::GraphicsDisplay,
        Group::AudioDevices,
        Group::Controls,
        Group::DebuggingTracing,
        Group::McpAutomation,
        Group::Discord,
        Group::Advanced,
    ];

    #[must_use]
    /// Name shown in the Settings window.
    pub fn label(self) -> &'static str {
        match self {
            Group::General => "General",
            Group::SessionsStorage => "Sessions & Storage",
            Group::Emulation => "Emulation",
            Group::GraphicsDisplay => "Graphics & Display",
            Group::AudioDevices => "Audio & Devices",
            Group::Controls => "Controls",
            Group::DebuggingTracing => "Debugging & Tracing",
            Group::McpAutomation => "MCP & Automation",
            Group::Discord => "Discord",
            Group::Advanced => "Advanced",
        }
    }
}

/// Who reads the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Owner {
    /// The emulator worker, through `settings_set`.
    Azahar,
    /// The supervisor's host configuration; used by the desktop, `lotus-mcp` and `ctr-cli`.
    Host,
    /// The desktop window only (`desktop.json`); headless frontends never read it.
    Desktop,
    /// A session's input layout (lotus#63). Layered like worker settings (global, card,
    /// secondary runtime) but applied by the desktop's input router, never sent to a worker.
    Input,
    /// Debugger defaults (lotus#56): saved at global and card scope like worker settings, read
    /// by the supervisor to fill fields a debugger request omits; never sent as a setting.
    Debugger,
}

impl Owner {
    /// Stored in the saved global and card settings files (`lotus_session::settings_store`).
    #[must_use]
    pub fn saved_in_layers(self) -> bool {
        matches!(self, Owner::Azahar | Owner::Input | Owner::Debugger)
    }
}

/// When a new value takes effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Apply {
    /// Azahar: applied on a running session (`System::ApplySettings` or read per request).
    Live,
    /// Azahar: fixed when the session's renderer is created.
    Renderer,
    /// Azahar: read while the system or a service initializes.
    Boot,
    /// Azahar: written to the console's CFG savedata block.
    CfgSavedata,
    /// Azahar: no consumer in core, video_core or audio_core.
    Inert,
    /// Lotus host: read when the host starts.
    HostStart,
    /// Lotus host: read when each session is created.
    SessionCreate,
    /// Desktop: applied by the window at once.
    Immediate,
    /// Input layout: applied to the session's input routing when it changes, while running.
    Routing,
    /// Debugger default: read by the next debugger request that omits the value.
    DebugRequest,
}

impl Apply {
    pub(super) fn parse(class: &str) -> Option<Self> {
        Some(match class {
            "live" => Apply::Live,
            "renderer" => Apply::Renderer,
            "boot" => Apply::Boot,
            "cfg-savedata" => Apply::CfgSavedata,
            "inert" => Apply::Inert,
            _ => return None,
        })
    }
}

/// Where a setting may be set (resolution layers, lotus#51).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each scope is an independent toggle"
)]
pub struct Scopes {
    /// Settable as a global default.
    pub global: bool,
    /// Settable on a primary card.
    pub primary: bool,
    /// Settable on a running secondary.
    pub secondary_runtime: bool,
}

impl Scopes {
    /// Global defaults only.
    pub const GLOBAL: Scopes = Scopes {
        global: true,
        primary: false,
        secondary_runtime: false,
    };
    /// Every scope.
    pub const ALL: Scopes = Scopes {
        global: true,
        primary: true,
        secondary_runtime: true,
    };
    /// Saved global defaults and primary-card overrides; a secondary inherits its parent's.
    pub const SAVED: Scopes = Scopes {
        global: true,
        primary: true,
        secondary_runtime: false,
    };
    /// No scope.
    pub const NONE: Scopes = Scopes {
        global: false,
        primary: false,
        secondary_runtime: false,
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
/// Resolution layer of a setting.
pub enum Scope {
    /// Saved global defaults.
    Global,
    /// A primary card's saved overrides.
    Primary,
    /// A running secondary's in-memory overrides.
    SecondaryRuntime,
}

impl Scopes {
    #[must_use]
    /// Whether this scope set permits `scope`.
    pub fn allows(self, scope: Scope) -> bool {
        match scope {
            Scope::Global => self.global,
            Scope::Primary => self.primary,
            Scope::SecondaryRuntime => self.secondary_runtime,
        }
    }
}

/// Value type and bounds.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Kind {
    /// On or off.
    Boolean,
    /// An integer with optional bounds and choices.
    Integer {
        /// Smallest allowed value.
        min: Option<i64>,
        /// Largest allowed value.
        max: Option<i64>,
        /// Allowed values when the setting is an enum.
        choices: Option<Vec<i64>>,
        /// Whether null is allowed.
        nullable: bool,
    },
    /// A floating-point value with optional bounds.
    Float {
        /// Smallest allowed value.
        min: Option<f64>,
        /// Largest allowed value.
        max: Option<f64>,
    },
    /// A text value.
    String {
        /// Longest allowed string.
        max_len: usize,
        /// Allowed values when the setting is a named choice.
        choices: Option<Vec<String>>,
        /// Whether null is allowed.
        nullable: bool,
        /// Exact length for fixed-size hex blobs (CFG blocks).
        exact_len: Option<usize>,
        /// Whether the value is hexadecimal text.
        hex: bool,
    },
    /// Structured Azahar values (arrays, objects); validated by the worker.
    Json {
        /// Largest encoded value.
        max_bytes: usize,
    },
    /// One input action's binding list (`lotus_input::layout::Binding`), or null to keep the
    /// preset's.
    Bindings {
        /// Most bindings kept.
        max: usize,
    },
}

/// Worker build a setting exists in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Branch {
    /// AZAHAR worker (`integration` branch).
    Integration,
    /// CITnLO worker (`experimental` branch).
    Experimental,
}

impl Branch {
    /// From a worker's `hello.flavor`.
    #[must_use]
    pub fn from_flavor(flavor: &str) -> Option<Self> {
        match flavor {
            "AZAHAR" => Some(Branch::Integration),
            "CITnLO" => Some(Branch::Experimental),
            _ => None,
        }
    }
}

/// Whether a person can use the setting, and why not.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Availability {
    /// Usable on every worker.
    Available,
    /// Present in one worker build only.
    BranchOnly {
        /// The one build it exists in.
        branch: Branch,
    },
    /// Never offered as a control; `reason` says why, with a citation.
    Excluded {
        /// Why it is excluded, with a citation.
        reason: String,
    },
}

/// Settings window coverage for a registry entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Presentation {
    /// Shown in the main list.
    Standard,
    /// Shown under Advanced.
    Expert,
    /// Not offered; a reason exists.
    Excluded,
    /// Filtered out of the window.
    Internal,
}

impl Presentation {
    #[must_use]
    /// Whether the window shows a row for it.
    pub fn has_row(self) -> bool {
        matches!(self, Self::Standard | Self::Expert)
    }
}

/// `desktop.json` key for the Settings window's last position and size.
pub const SETTINGS_BOUNDS_KEY: &str = "lotus.desktop.settings_bounds";

#[derive(Debug, Clone, PartialEq, Serialize)]
/// One registered setting: its key, who reads it and how it may be set.
pub struct Descriptor {
    /// Registry key.
    pub key: String,
    /// Who reads the value.
    pub owner: Owner,
    /// Settings group.
    pub group: Group,
    /// Subgroup inside the group, for ordering.
    pub subgroup: &'static str,
    /// Short name.
    pub label: String,
    /// One-sentence explanation.
    pub description: String,
    /// Value type and bounds.
    pub kind: Kind,
    /// Value when nothing is saved.
    pub default: Value,
    /// Where it may be set.
    pub scopes: Scopes,
    /// Apply class; Azahar settings carry one per branch (they agree for every key today).
    pub apply: Apply,
    /// Whether it is usable.
    pub availability: Availability,
    /// Consumer citations (Azahar) or the Rust item that reads the value (Lotus).
    pub sources: Vec<String>,
    /// Extra search words.
    pub keywords: Vec<&'static str>,
}

impl Descriptor {
    #[must_use]
    /// How the Settings window covers this entry.
    pub fn presentation(&self) -> Presentation {
        if matches!(self.availability, Availability::Excluded { .. }) {
            Presentation::Excluded
        } else if self.key == SETTINGS_BOUNDS_KEY {
            Presentation::Internal
        } else if self.group == Group::Advanced || self.apply == Apply::CfgSavedata {
            Presentation::Expert
        } else {
            Presentation::Standard
        }
    }

    /// Human-readable name for a known enum value. The stored value stays unchanged.
    #[must_use]
    pub fn choice_label(&self, value: &Value) -> Option<&'static str> {
        azahar::choice_label(&self.key, value.as_i64()?)
    }

    /// Offered as a control on a worker of `branch` (Lotus settings ignore the branch).
    pub fn available_on(&self, branch: Option<Branch>) -> Result<(), String> {
        match &self.availability {
            Availability::Available => Ok(()),
            Availability::BranchOnly { branch: only } => match branch {
                Some(b) if b == *only => Ok(()),
                _ => Err(format!(
                    "{} exists only in the {} worker",
                    self.key,
                    match only {
                        Branch::Integration => "AZAHAR",
                        Branch::Experimental => "CITnLO",
                    }
                )),
            },
            Availability::Excluded { reason } => Err(format!("{}: {reason}", self.key)),
        }
    }

    /// Check `value` against the type and bounds; returns it unchanged when valid.
    pub fn validate(&self, value: &Value) -> Result<(), SettingError> {
        let checked = match &self.kind {
            Kind::Boolean => validate_boolean(value),
            Kind::Integer {
                min,
                max,
                choices,
                nullable,
            } => validate_integer(value, *min, *max, choices.as_deref(), *nullable),
            Kind::Float { min, max } => validate_float(value, *min, *max),
            Kind::String {
                max_len,
                choices,
                nullable,
                exact_len,
                hex,
            } => validate_string(
                value,
                *max_len,
                choices.as_deref(),
                StringFlags {
                    nullable: *nullable,
                    exact_len: *exact_len,
                    hex: *hex,
                },
            ),
            Kind::Json { max_bytes } => validate_json(value, *max_bytes),
            Kind::Bindings { max } => validate_bindings(value, *max),
        };
        checked.map_err(|reason| SettingError::Invalid {
            key: self.key.clone(),
            reason,
        })
    }
}

fn validate_boolean(value: &Value) -> Result<(), String> {
    if value.is_boolean() {
        Ok(())
    } else {
        Err("expected true or false".into())
    }
}

fn validate_integer(
    value: &Value,
    min: Option<i64>,
    max: Option<i64>,
    choices: Option<&[i64]>,
    nullable: bool,
) -> Result<(), String> {
    if value.is_null() && nullable {
        return Ok(());
    }
    let Some(number) = value.as_i64() else {
        return Err("expected an integer".into());
    };
    if min.is_some_and(|min| number < min) || max.is_some_and(|max| number > max) {
        return Err(format!(
            "{number} outside {}..={}",
            min.map_or("".into(), |m| m.to_string()),
            max.map_or("".into(), |m| m.to_string())
        ));
    }
    if let Some(choices) = choices {
        if !choices.contains(&number) {
            return Err(format!("{number} is not one of {choices:?}"));
        }
    }
    Ok(())
}

fn validate_float(value: &Value, min: Option<f64>, max: Option<f64>) -> Result<(), String> {
    let Some(number) = value.as_f64().filter(|n| n.is_finite()) else {
        return Err("expected a finite number".into());
    };
    if min.is_some_and(|min| number < min) || max.is_some_and(|max| number > max) {
        return Err(format!("{number} out of range"));
    }
    Ok(())
}

/// String restrictions beyond the maximum length.
#[derive(Clone, Copy)]
struct StringFlags {
    nullable: bool,
    exact_len: Option<usize>,
    hex: bool,
}

fn validate_string(
    value: &Value,
    max_len: usize,
    choices: Option<&[String]>,
    flags: StringFlags,
) -> Result<(), String> {
    if value.is_null() && flags.nullable {
        return Ok(());
    }
    let Some(text) = value.as_str() else {
        return Err("expected a string".into());
    };
    if text.len() > max_len {
        return Err(format!("longer than {max_len} bytes"));
    }
    if let Some(len) = flags.exact_len {
        if text.len() != len {
            return Err(format!("expected exactly {len} characters"));
        }
    }
    if flags.hex
        && !text
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err("expected lowercase hex".into());
    }
    if let Some(choices) = choices {
        if !choices.iter().any(|c| c == text) {
            return Err(format!("{text} is not one of {choices:?}"));
        }
    }
    Ok(())
}

fn validate_json(value: &Value, max_bytes: usize) -> Result<(), String> {
    if value.to_string().len() > max_bytes {
        return Err(format!("larger than {max_bytes} bytes"));
    }
    Ok(())
}

fn validate_bindings(value: &Value, max: usize) -> Result<(), String> {
    if value.is_null() {
        return Ok(());
    }
    let Some(list) = value.as_array() else {
        return Err("expected a list of bindings or null".into());
    };
    if list.len() > max {
        return Err(format!("more than {max} bindings"));
    }
    // Any action parses the same bindings; the key names the action.
    let problems = lotus_input::layout::parse_list(lotus_input::layout::Action::A, value)
        .map_or_else(|p| vec![p], |(_, problems)| problems);
    if let Some((key, reason)) = problems.iter().find_map(|p| match p {
        lotus_input::layout::Problem::ReservedKey { key, reason, .. } => Some((key, reason)),
        _ => None,
    }) {
        return Err(format!("key '{key}' is reserved by the desktop ({reason})"));
    }
    if !problems.is_empty() {
        return Err(format!(
            "{} binding(s) this build cannot read",
            problems.len()
        ));
    }
    Ok(())
}
