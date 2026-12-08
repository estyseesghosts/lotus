//! The inspector's target as published by the controller, and the tile
//! whose floating inspector is open. The sidebar selection itself moved
//! to `NavigationPane` in H3; row IDs are navigation identity and may
//! outlive the worker they name, so every consumer resolves the id
//! against the current snapshot before acting.

#[derive(Default)]
pub(super) struct Selection {
    /// Session the inspector targets, as published by the controller.
    inspected: String,
    /// Tile session whose floating inspector is open in a split; `None` when
    /// closed. Cleared whenever the inspector pane closes.
    inspect_tile: Option<String>,
}

impl Selection {
    pub(super) fn inspected(&self) -> &str {
        &self.inspected
    }

    pub(super) fn inspect_tile(&self) -> Option<&str> {
        self.inspect_tile.as_deref()
    }

    pub(super) fn is_inspecting(&self, session: &str) -> bool {
        self.inspect_tile.as_deref() == Some(session)
    }

    /// Records the inspector target the controller published.
    pub(super) fn publish_inspected(&mut self, id: &str) {
        self.inspected.clear();
        self.inspected.push_str(id);
    }

    pub(super) fn set_inspect_tile(&mut self, session: Option<String>) {
        self.inspect_tile = session;
    }

    /// Closes the floating inspector; returns whether it was open.
    pub(super) fn close_inspect_tile(&mut self) -> bool {
        self.inspect_tile.take().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::Selection;

    #[test]
    fn the_inspector_follows_the_published_target() {
        let mut selection = Selection::default();
        selection.publish_inspected("b");
        assert_eq!(selection.inspected(), "b");
        selection.publish_inspected("b");
        assert_eq!(selection.inspected(), "b");
    }

    #[test]
    fn closing_the_inspector_pane_forgets_the_floating_target() {
        let mut selection = Selection::default();
        selection.set_inspect_tile(Some("a".into()));
        assert!(selection.is_inspecting("a"));
        assert!(selection.close_inspect_tile());
        assert!(!selection.close_inspect_tile());
        assert!(!selection.is_inspecting("a"));
    }
}
