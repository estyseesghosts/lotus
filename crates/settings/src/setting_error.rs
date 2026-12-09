//! Errors raised while validating or applying a setting.

use super::descriptor::Scope;

#[derive(Debug, Clone, PartialEq)]
/// Why a setting could not be read or changed.
pub enum SettingError {
    /// No descriptor has this key.
    Unknown {
        /// The unknown key.
        key: String,
    },
    /// The value failed the descriptor's type or bounds.
    Invalid {
        /// The setting key.
        key: String,
        /// What failed.
        reason: String,
    },
    /// The setting is not usable on this worker.
    Unavailable {
        /// Why not.
        reason: String,
    },
    /// The target scope is not allowed for this setting.
    Scope {
        /// The setting key.
        key: String,
        /// The refused scope.
        scope: Scope,
    },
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
