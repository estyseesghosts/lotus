use lotus_session::native_session::Frame;

/// Newest screens of one session; `sequence` changes with every capture.
pub struct Preview {
    /// Session ID.
    pub session: String,
    /// Worker sequence number.
    pub sequence: u64,
    /// Captured screens.
    pub frames: Vec<Frame>,
}
