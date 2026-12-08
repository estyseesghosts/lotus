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
    General,
    SessionsStorage,
    Emulation,
    GraphicsDisplay,
    AudioDevices,
    Controls,
    DebuggingTracing,
    McpAutomation,
    Discord,
    Advanced,
}

impl Group {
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
pub struct Scopes {
    pub global: bool,
    pub primary: bool,
    pub secondary_runtime: bool,
}

impl Scopes {
    pub const GLOBAL: Scopes = Scopes {
        global: true,
        primary: false,
        secondary_runtime: false,
    };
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
    pub const NONE: Scopes = Scopes {
        global: false,
        primary: false,
        secondary_runtime: false,
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Global,
    Primary,
    SecondaryRuntime,
}

impl Scopes {
    #[must_use]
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
    Boolean,
    Integer {
        min: Option<i64>,
        max: Option<i64>,
        /// Allowed values when the setting is an enum.
        choices: Option<Vec<i64>>,
        nullable: bool,
    },
    Float {
        min: Option<f64>,
        max: Option<f64>,
    },
    String {
        max_len: usize,
        /// Allowed values when the setting is a named choice.
        choices: Option<Vec<String>>,
        nullable: bool,
        /// Exact length for fixed-size hex blobs (CFG blocks).
        exact_len: Option<usize>,
        hex: bool,
    },
    /// Structured Azahar values (arrays, objects); validated by the worker.
    Json {
        max_bytes: usize,
    },
    /// One input action's binding list (`lotus_input::layout::Binding`), or null to keep the
    /// preset's.
    Bindings {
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
    Available,
    /// Present in one worker build only.
    BranchOnly {
        branch: Branch,
    },
    /// Never offered as a control; `reason` says why, with a citation.
    Excluded {
        reason: String,
    },
}

/// Settings window coverage for a registry entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Presentation {
    Standard,
    Expert,
    Excluded,
    Internal,
}

impl Presentation {
    #[must_use]
    pub fn has_row(self) -> bool {
        matches!(self, Self::Standard | Self::Expert)
    }
}

/// `desktop.json` key for the Settings window's last position and size.
pub const SETTINGS_BOUNDS_KEY: &str = "lotus.desktop.settings_bounds";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Descriptor {
    pub key: String,
    pub owner: Owner,
    pub group: Group,
    pub subgroup: &'static str,
    pub label: String,
    pub description: String,
    pub kind: Kind,
    pub default: Value,
    pub scopes: Scopes,
    /// Apply class; Azahar settings carry one per branch (they agree for every key today).
    pub apply: Apply,
    pub availability: Availability,
    /// Consumer citations (Azahar) or the Rust item that reads the value (Lotus).
    pub sources: Vec<String>,
    pub keywords: Vec<&'static str>,
}

impl Descriptor {
    #[must_use]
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
        let invalid = |reason: String| SettingError::Invalid {
            key: self.key.clone(),
            reason,
        };
        match &self.kind {
            Kind::Boolean => {
                if !value.is_boolean() {
                    return Err(invalid("expected true or false".into()));
                }
            }
            Kind::Integer {
                min,
                max,
                choices,
                nullable,
            } => {
                if value.is_null() && *nullable {
                    return Ok(());
                }
                let Some(number) = value.as_i64() else {
                    return Err(invalid("expected an integer".into()));
                };
                if min.is_some_and(|min| number < min) || max.is_some_and(|max| number > max) {
                    return Err(invalid(format!(
                        "{number} outside {}..={}",
                        min.map_or("".into(), |m| m.to_string()),
                        max.map_or("".into(), |m| m.to_string())
                    )));
                }
                if let Some(choices) = choices {
                    if !choices.contains(&number) {
                        return Err(invalid(format!("{number} is not one of {choices:?}")));
                    }
                }
            }
            Kind::Float { min, max } => {
                let Some(number) = value.as_f64().filter(|n| n.is_finite()) else {
                    return Err(invalid("expected a finite number".into()));
                };
                if min.is_some_and(|min| number < min) || max.is_some_and(|max| number > max) {
                    return Err(invalid(format!("{number} out of range")));
                }
            }
            Kind::String {
                max_len,
                choices,
                nullable,
                exact_len,
                hex,
            } => {
                if value.is_null() && *nullable {
                    return Ok(());
                }
                let Some(text) = value.as_str() else {
                    return Err(invalid("expected a string".into()));
                };
                if text.len() > *max_len {
                    return Err(invalid(format!("longer than {max_len} bytes")));
                }
                if exact_len.is_some_and(|len| text.len() != len) {
                    return Err(invalid(format!(
                        "expected exactly {} characters",
                        exact_len.unwrap_or_default()
                    )));
                }
                if *hex
                    && !text
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                {
                    return Err(invalid("expected lowercase hex".into()));
                }
                if let Some(choices) = choices {
                    if !choices.iter().any(|c| c == text) {
                        return Err(invalid(format!("{text} is not one of {choices:?}")));
                    }
                }
            }
            Kind::Json { max_bytes } => {
                if value.to_string().len() > *max_bytes {
                    return Err(invalid(format!("larger than {max_bytes} bytes")));
                }
            }
            Kind::Bindings { max } => {
                if value.is_null() {
                    return Ok(());
                }
                let Some(list) = value.as_array() else {
                    return Err(invalid("expected a list of bindings or null".into()));
                };
                if list.len() > *max {
                    return Err(invalid(format!("more than {max} bindings")));
                }
                // Any action parses the same bindings; the key names the action.
                let problems =
                    lotus_input::layout::parse_list(lotus_input::layout::Action::A, value)
                        .map_or_else(|p| vec![p], |(_, problems)| problems);
                if let Some((key, reason)) = problems.iter().find_map(|p| match p {
                    lotus_input::layout::Problem::ReservedKey { key, reason, .. } => {
                        Some((key, reason))
                    }
                    _ => None,
                }) {
                    return Err(invalid(format!(
                        "key '{key}' is reserved by the desktop ({reason})"
                    )));
                }
                if !problems.is_empty() {
                    return Err(invalid(format!(
                        "{} binding(s) this build cannot read",
                        problems.len()
                    )));
                }
            }
        }
        Ok(())
    }
}
