//! Window layout authority (lotus#67).
//!
//! Lock order: the session registry is taken before `workspace`, never
//! after it, and the registry lock is released before any await
//! (Phase doc 3.3.2). A windowed frontend must call
//! [`WorkspaceAuthority::enable_workspace`] before changes are accepted;
//! headless hosts refuse them.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use crate::telemetry::Actor;

use super::lock;
use super::SessionRegistry;

/// Window layout state: the committed snapshot, the window's last
/// reported `Auto` resolution, and whether a window has enabled it.
#[derive(Default)]
pub struct WorkspaceAuthority {
    pub(super) workspace: Mutex<crate::workspace::Workspace>,
    pub(super) workspace_resolved: Mutex<Option<crate::workspace::Resolved>>,
    pub(super) workspace_available: AtomicBool,
}

impl WorkspaceAuthority {
    /// Called once by a windowed frontend; workspace changes are refused until then.
    pub fn enable_workspace(&self, defaults: crate::workspace::SplitDefaults) {
        lock(&self.workspace, "WorkspaceAuthority.workspace").set_defaults(defaults);
        self.workspace_available.store(true, Ordering::Release);
    }

    /// Window layout for `lotus_status` and `lotus_workspace get`.
    #[must_use]
    pub fn workspace(&self) -> crate::workspace::Status {
        let workspace = lock(&self.workspace, "WorkspaceAuthority.workspace");
        let snapshot = workspace.snapshot();
        let resolved = lock(
            &self.workspace_resolved,
            "WorkspaceAuthority.workspace_resolved",
        )
        .filter(|resolved| resolved.revision == snapshot.revision);
        crate::workspace::Status {
            available: self.workspace_available.load(Ordering::Acquire),
            resolved: resolved
                .filter(|_| matches!(snapshot.layout, crate::workspace::Layout::Split { .. })),
            snapshot,
            defaults: workspace.defaults(),
        }
    }

    /// The window reports how it resolved `Auto` for the current revision (lotus#69).
    /// Display only: never changes the workspace revision, a worker or renderer settings.
    pub fn report_workspace_resolved(&self, resolved: crate::workspace::Resolved) {
        *lock(
            &self.workspace_resolved,
            "WorkspaceAuthority.workspace_resolved",
        ) = Some(resolved);
    }

    /// Commits one workspace operation atomically or refuses it. MCP needs control
    /// permission. Never touches a worker, the inspector target or audio focus.
    pub fn update_workspace(
        &self,
        operation: &crate::workspace::Operation,
        expected_revision: Option<u64>,
        actor: Actor,
        sessions: &SessionRegistry,
        allow_control: bool,
    ) -> io::Result<crate::workspace::Snapshot> {
        if !self.workspace_available.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "no LOTUS window: workspace layout exists only in lotus-desktop",
            ));
        }
        if actor == Actor::Mcp && !allow_control {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "host has not enabled control for this client",
            ));
        }
        let registry = lock(&sessions.registry, "SessionRegistry.registry");
        let result = lock(&self.workspace, "WorkspaceAuthority.workspace").apply(
            operation,
            expected_revision,
            |id| registry.sessions.contains_key(id),
        );
        drop(registry);
        result.map_err(|error| {
            let (kind, category) = match error {
                crate::workspace::WorkspaceError::Stale { .. } => (
                    io::ErrorKind::ResourceBusy,
                    crate::error::FailureCategory::StaleRevision,
                ),
                crate::workspace::WorkspaceError::UnknownSession(_) => (
                    io::ErrorKind::NotFound,
                    crate::error::FailureCategory::MissingSession,
                ),
                _ => return io::Error::new(io::ErrorKind::InvalidInput, error.to_string()),
            };
            crate::error::categorized(kind, category, error.to_string())
        })
    }
}
