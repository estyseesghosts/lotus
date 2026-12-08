//! Immutable host snapshot for one poll: the session/card/asset lists
//! and controller state every child reads. Built once per `Update` and
//! shared read-only as one `Arc` (see the `exceptions.toml` entry).

use std::sync::Arc;

use lotus_session::supervisor::SessionSummary;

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
