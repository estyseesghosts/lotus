use std::sync::Arc;

use crate::supervisor::session_handle::SessionHandle;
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

/// One mounted session with its settings before and after the edit.
pub(super) struct Affected {
    pub(super) handle: Arc<SessionHandle>,
    pub(super) before: crate::settings_store::Resolution,
    pub(super) after: crate::settings_store::Resolution,
}

/// Keys the edit changed: the edited key, or every saved key whose entry changed on reset.
pub(super) fn affected_keys(
    edit: &Option<(&str, Option<serde_json::Value>)>,
    saved: &crate::settings_store::Resolution,
    previous: &crate::settings_store::Resolution,
) -> Vec<String> {
    match edit {
        Some((key, _)) => vec![(*key).to_string()],
        None => saved
            .settings
            .iter()
            .filter(|(key, entry)| previous.settings.get(*key) != Some(*entry))
            .map(|(key, _)| key.clone())
            .collect(),
    }
}
