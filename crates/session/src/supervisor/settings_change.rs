use serde::{Deserialize, Serialize};

/// What a settings read or change addresses (lotus#51).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "target", rename_all = "snake_case")]
pub enum SettingsTarget {
    /// Saved global defaults.
    Global,
    /// A primary card's saved overrides.
    Card { card: String },
    /// A running session: read for any, change for a secondary only.
    Session { session: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingStatus {
    Applied,
    Pending,
    Rejected,
}

#[derive(Debug, Serialize)]
pub struct SettingChange {
    pub key: String,
    pub session: Option<String>,
    pub status: SettingStatus,
    pub reason: Option<String>,
}
