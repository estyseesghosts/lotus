use std::io;
use std::path::Path;
use std::sync::Arc;

use crate::card_store::ScratchEnd;
use crate::supervisor::session_handle::SessionHandle;
use crate::supervisor::{SessionKind, Supervisor};
use serde::{Deserialize, Serialize};

/// Where a settings read or change applies (lotus#51).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "target", rename_all = "snake_case")]
pub enum SettingsTarget {
    /// Saved global defaults.
    Global,
    /// A primary card's saved overrides.
    Card {
        /// Card ID.
        card: String,
    },
    /// A running session: read for any, change for a secondary only.
    Session {
        /// Session ID.
        session: String,
    },
}

/// Outcome of one setting change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingStatus {
    /// Saved and in effect.
    Applied,
    /// Saved but waiting for the worker to apply it.
    Pending,
    /// Refused; `reason` says why.
    Rejected,
}

/// One setting written through the supervisor.
#[derive(Debug, Serialize)]
pub struct SettingChange {
    /// Setting key.
    pub key: String,
    /// Session it applied to, when scoped.
    pub session: Option<String>,
    /// Outcome.
    pub status: SettingStatus,
    /// Why it was rejected.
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

/// The saved settings a new session starts from, or `None` when a seed supplies them.
pub(super) fn seeded_resolution(
    host: &Supervisor,
    kind: &SessionKind,
    has_seed: bool,
    root: &Path,
) -> io::Result<Option<crate::settings_store::Resolution>> {
    // Global, then the card's overrides (a primary's own card, a secondary's parent),
    // then the host profile. A secondary keeps this snapshot for its lifetime (lotus#51).
    if has_seed {
        return Ok(None);
    }
    let card = match kind {
        SessionKind::Primary { card } => Some(card.as_str()),
        SessionKind::Secondary { parent } => parent.as_deref(),
    };
    match host.settings_service.settings.resolve(card) {
        Ok(resolution) => Ok(Some(resolution)),
        Err(error) => {
            if matches!(kind, SessionKind::Secondary { .. }) {
                if let Err(error) = host.cards.discard_scratch(root, ScratchEnd::Abnormal) {
                    tracing::debug!(%error, "could not discard the scratch root of a failed session");
                }
            }
            Err(error)
        }
    }
}
