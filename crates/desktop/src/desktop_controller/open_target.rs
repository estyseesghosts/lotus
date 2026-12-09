use super::SessionTarget;

/// What an accepted file is for: a console captured when the panel opened, or
/// a new parentless secondary. Only the captured identity and epoch may authorize
/// replacing that console's content.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum OpenTarget {
    /// Open an existing session.
    Existing(SessionTarget),
    #[default]
    /// Open a new session.
    New,
}

impl OpenTarget {
    #[must_use]
    /// Open an existing target.
    pub fn existing(target: SessionTarget) -> Self {
        Self::Existing(target)
    }

    #[must_use]
    /// Open a new session.
    pub fn new() -> Self {
        Self::New
    }
}
