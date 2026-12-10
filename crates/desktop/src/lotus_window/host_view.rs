//! Immutable host snapshot for one poll: the session/card/asset lists
//! and controller state every child reads. Built once per `Update` and
//! shared read-only as one `Arc` (see the `exceptions.toml` entry).

use std::sync::Arc;

use lotus_session::supervisor::SessionSummary;

use crate::desktop_controller::Update;
use crate::input_routing::Controllers;

/// One poll's host facts, shared read-only by the child panes.
#[derive(Clone, Default)]
pub(crate) struct HostView {
    pub(crate) sessions: Arc<[SessionSummary]>,
    pub(crate) cards: Arc<[String]>,
    pub(crate) assets: Arc<[String]>,
    pub(crate) max_sessions: usize,
    /// Whether a controller (and thus the supervisor) started.
    pub(crate) connected: bool,
    pub(crate) control: bool,
    pub(crate) controllers: Controllers,
}

impl HostView {
    /// Snapshot one poll's host facts.
    pub(crate) fn from_update(update: &Update, controllers: Controllers, connected: bool) -> Self {
        Self {
            sessions: Arc::from(update.sessions.as_slice()),
            cards: Arc::from(update.cards.as_slice()),
            assets: Arc::from(update.assets.as_slice()),
            max_sessions: update.max_sessions,
            connected,
            control: update.control,
            controllers,
        }
    }

    /// Whether a primary session already mounts `name`.
    pub(crate) fn card_is_mounted(&self, name: &str) -> bool {
        self.sessions.iter().any(|summary| {
            matches!(&summary.info.kind, lotus_session::supervisor::SessionKind::Primary { card } if card == name)
        })
    }
}
