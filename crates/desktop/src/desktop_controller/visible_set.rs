/// What the mounted workspace reports as actually drawn. Until the first
/// measured layout, previews follow the committed logical workspace so the
/// first capture does not wait for a frame. `generation` changes whenever the
/// set changes, so a late worker reply can be matched to its request.
#[derive(Debug, Clone, Default)]
pub(crate) struct VisibleSet {
    pub(super) sessions: Vec<String>,
    pub(super) generation: u64,
    pub(super) measured: bool,
}

impl VisibleSet {
    pub(crate) fn update(&mut self, sessions: Vec<String>) {
        if self.measured && self.sessions == sessions {
            return;
        }
        self.sessions = sessions;
        self.generation += 1;
        self.measured = true;
    }
}
