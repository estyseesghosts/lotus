//! Errors raised while validating or applying a setting.

use super::descriptor::Scope;

#[derive(Debug, Clone, PartialEq)]
pub enum SettingError {
    Unknown { key: String },
    Invalid { key: String, reason: String },
    Unavailable { reason: String },
    Scope { key: String, scope: Scope },
}

impl std::fmt::Display for SettingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SettingError::Unknown { key } => write!(f, "unknown setting {key}"),
            SettingError::Invalid { key, reason } => write!(f, "invalid value for {key}: {reason}"),
            SettingError::Unavailable { reason } => write!(f, "{reason}"),
            SettingError::Scope { key, scope } => {
                write!(f, "{key} cannot be set at {scope:?} scope")
            }
        }
    }
}

impl std::error::Error for SettingError {}
