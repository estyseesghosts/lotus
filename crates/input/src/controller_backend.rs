//! A controller backend: gilrs now; another (SDL3) only if compatibility testing needs it.

use std::time::Duration;

use super::raw_event::RawEvent;

/// A controller backend: gilrs now; another (SDL3) only if compatibility testing needs it.
/// Constructed and used on the service thread only, so it need not be `Send`.
pub trait ControllerBackend {
    /// Devices connected now with their current state, as `Connected` events.
    fn connected(&mut self) -> Vec<RawEvent>;
    /// Next event, waiting at most `timeout`.
    fn next(&mut self, timeout: Duration) -> Option<RawEvent>;
}
