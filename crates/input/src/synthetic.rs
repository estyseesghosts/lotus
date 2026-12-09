//! Scripted backend for tests: no hardware, deterministic event order.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, SystemTime};

use crate::{Axis, Button, ControllerBackend, DeviceInfo, InputSnapshot, RawEvent};

/// Backend half; give it to [`crate::ControllerService::start`].
pub struct Synthetic {
    events: Receiver<RawEvent>,
}

/// Script half; events are delivered in the order they are sent.
#[derive(Clone)]
pub struct Script {
    events: Sender<RawEvent>,
}

impl Synthetic {
    #[must_use]
    /// Create a backend and its script half.
    pub fn new() -> (Self, Script) {
        let (sender, receiver) = channel();
        (Self { events: receiver }, Script { events: sender })
    }
}

impl Script {
    /// Script a device connection.
    pub fn connect(&self, handle: usize, info: DeviceInfo, state: InputSnapshot) {
        self.send(RawEvent::Connected {
            handle,
            info,
            state,
        });
    }

    /// Script a disconnection.
    pub fn disconnect(&self, handle: usize) {
        self.send(RawEvent::Disconnected { handle });
    }

    /// Script a button state.
    pub fn button(&self, handle: usize, button: Button, pressed: bool) {
        let time = SystemTime::now();
        self.send(RawEvent::Button {
            handle,
            button,
            pressed,
            time,
        });
    }

    /// Script an axis value.
    pub fn axis(&self, handle: usize, axis: Axis, value: f32) {
        let time = SystemTime::now();
        self.send(RawEvent::Axis {
            handle,
            axis,
            value,
            time,
        });
    }

    fn send(&self, event: RawEvent) {
        if self.events.send(event).is_err() {
            tracing::debug!("scripted input receiver is gone; dropping the event");
        }
    }
}

impl ControllerBackend for Synthetic {
    /// Scripted connects arrive as ordinary events, so nothing is listed up front.
    fn connected(&mut self) -> Vec<RawEvent> {
        Vec::new()
    }

    fn next(&mut self, timeout: Duration) -> Option<RawEvent> {
        match self.events.recv_timeout(timeout) {
            Ok(event) => Some(event),
            // A timeout is "no scripted event yet"; a disconnect ends the script.
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => None,
        }
    }
}
