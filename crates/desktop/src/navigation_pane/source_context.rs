//! The nav pane's last-synced projection context, compared per poll.

/// What the last sync was built from; a change in any field resyncs
/// the source list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SourceContext {
    /// The acknowledged workspace revision.
    pub(crate) revision: u64,
    /// Host control (the compared fact behind the old tuple's second slot).
    pub(crate) control: bool,
    /// The highlighted session at sync time.
    pub(crate) selected: String,
}
