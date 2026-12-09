/// A refused `WorkspaceAt`, reported so the bridge can drop its pending
/// proposal and restore the acknowledged projection. The sequence lets the
/// window ignore the same failure on later polls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceRejection {
    /// Workspace revision it rejected.
    pub sequence: u64,
    /// What was refused.
    pub message: String,
}
