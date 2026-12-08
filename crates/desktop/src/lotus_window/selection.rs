//! The inspector's target as published by the controller. The sidebar
//! selection itself moved to `NavigationPane` in H3; row IDs are
//! navigation identity and may outlive the worker they name, so every
//! consumer resolves the id against the current snapshot before acting.
//! The floating tile inspector target moved to `ShellLayout` in H4.

#[derive(Default)]
pub(super) struct Selection {
    /// Session the inspector targets, as published by the controller.
    inspected: String,
}

impl Selection {
    pub(super) fn inspected(&self) -> &str {
        &self.inspected
    }

    /// Records the inspector target the controller published.
    pub(super) fn publish_inspected(&mut self, id: &str) {
        self.inspected.clear();
        self.inspected.push_str(id);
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
}
