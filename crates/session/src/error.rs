//! Recoverable failure categories carried through `io::Error`.
//!
//! Host operations return `io::Error`, so a caller that only sees the kind cannot tell a busy
//! storage root from a stale workspace revision, or a missing session from a denied asset.
//! [`categorized`] attaches a [`FailureCategory`] to the error's payload; presentation layers
//! read it with [`category`] and keep showing the unchanged message. Errors without a payload
//! keep their existing text and kind.

use std::fmt;
use std::io;

/// A recoverable host failure a client can act on without reading the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureCategory {
    /// The workspace changed since the caller read its revision; read it again.
    StaleRevision,
    /// The session was replaced, reset or reloaded since the caller captured its epoch.
    StaleEpoch,
    /// The session handle does not name a session of this host.
    MissingSession,
    /// No native host is configured for the server.
    UnavailableHost,
    /// Another host owns the canonical storage root.
    BusyRoot,
    /// The asset handle is not approved or its directory was revoked.
    AssetDenied,
    /// An approved asset directory is currently missing.
    AssetUnavailable,
}

impl FailureCategory {
    /// Stable wire name (`stale_revision`, `missing_session`, ...).
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::StaleRevision => "stale_revision",
            Self::StaleEpoch => "stale_epoch",
            Self::MissingSession => "missing_session",
            Self::UnavailableHost => "unavailable_host",
            Self::BusyRoot => "busy_root",
            Self::AssetDenied => "asset_denied",
            Self::AssetUnavailable => "asset_unavailable",
        }
    }
}

#[derive(Debug)]
struct Categorized {
    category: FailureCategory,
    message: String,
}

impl fmt::Display for Categorized {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for Categorized {}

/// `error` with its existing kind and text, plus a category presentation layers can read.
pub fn categorized(
    kind: io::ErrorKind,
    category: FailureCategory,
    message: impl Into<String>,
) -> io::Error {
    io::Error::new(
        kind,
        Categorized {
            category,
            message: message.into(),
        },
    )
}

/// The category [`categorized`] attached to `error`, if any.
#[must_use]
pub fn category(error: &io::Error) -> Option<FailureCategory> {
    error
        .get_ref()?
        .downcast_ref::<Categorized>()
        .map(|categorized| categorized.category)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_category_keeps_the_kind_and_message() {
        let error = categorized(
            io::ErrorKind::ResourceBusy,
            FailureCategory::BusyRoot,
            "storage root is in use",
        );
        assert_eq!(error.kind(), io::ErrorKind::ResourceBusy);
        assert_eq!(error.to_string(), "storage root is in use");
        assert_eq!(category(&error), Some(FailureCategory::BusyRoot));
        assert_eq!(FailureCategory::StaleEpoch.name(), "stale_epoch");
    }

    #[test]
    fn an_uncategorized_error_reports_no_category() {
        let error = io::Error::new(io::ErrorKind::NotFound, "plain");
        assert_eq!(category(&error), None);
    }
}
