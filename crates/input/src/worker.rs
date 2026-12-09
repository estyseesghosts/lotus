//! The service-thread worker: folds raw backend events into device state
//! and forwards normalized events, counting drops.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use super::device::{Device, Devices};
use super::device_id::DeviceId;
use super::diagnostics::Counters;
use super::event::{Event, EventKind};
use super::raw_event::RawEvent;

/// A panicked holder leaves the device table inconsistent; there is no
/// safe value to recover.
const DEVICES_POISONED: &str = "Worker.devices mutex poisoned: a thread panicked while holding it";

pub(super) struct Worker {
    pub(super) devices: Arc<Mutex<Devices>>,
    pub(super) counters: Arc<Counters>,
    pub(super) sender: SyncSender<Event>,
}

impl Worker {
    pub(super) fn handle(&self, raw: RawEvent) {
        let mut devices = self.devices.lock().expect(DEVICES_POISONED);
        let (device, kind, time) = match raw {
            RawEvent::Connected {
                handle,
                info,
                state,
            } => {
                // A connect for a handle still listed means the backend missed the
                // disconnect: retire the old connection first so its state is released.
                if let Some(old) = devices.by_handle.remove(&handle) {
                    self.counters.disconnects.fetch_add(1, Ordering::Relaxed);
                    self.send(Event {
                        device: old.id,
                        kind: EventKind::Disconnected,
                        time: SystemTime::now(),
                    });
                }
                devices.next_id += 1;
                let id = DeviceId(devices.next_id);
                devices.by_handle.insert(
                    handle,
                    Device {
                        id,
                        info: info.clone(),
                        state: state.clone(),
                        events: 0,
                    },
                );
                self.counters.connects.fetch_add(1, Ordering::Relaxed);
                (id, EventKind::Connected { info, state }, SystemTime::now())
            }
            RawEvent::Disconnected { handle } => {
                let Some(old) = devices.by_handle.remove(&handle) else {
                    return;
                };
                self.counters.disconnects.fetch_add(1, Ordering::Relaxed);
                (old.id, EventKind::Disconnected, SystemTime::now())
            }
            RawEvent::Button {
                handle,
                button,
                pressed,
                time,
            } => {
                let Some(device) = devices.by_handle.get_mut(&handle) else {
                    return;
                };
                let held = &mut device.state.buttons;
                match (held.binary_search(&button), pressed) {
                    (Ok(_), true) | (Err(_), false) => return,
                    (Err(at), true) => held.insert(at, button),
                    (Ok(at), false) => {
                        held.remove(at);
                    }
                }
                device.events += 1;
                (device.id, EventKind::Button { button, pressed }, time)
            }
            RawEvent::Axis {
                handle,
                axis,
                value,
                time,
            } => {
                let Some(device) = devices.by_handle.get_mut(&handle) else {
                    return;
                };
                let value = value.clamp(-1.0, 1.0);
                if value == 0.0 {
                    device.state.axes.remove(&axis);
                } else {
                    device.state.axes.insert(axis, value);
                }
                device.events += 1;
                (device.id, EventKind::Axis { axis, value }, time)
            }
        };
        drop(devices);
        self.send(Event { device, kind, time });
    }

    /// Counts after the outcome, so `events` never runs ahead of `dropped`.
    fn send(&self, event: Event) {
        if let Err(TrySendError::Full(_)) = self.sender.try_send(event) {
            self.counters.dropped.fetch_add(1, Ordering::Release);
        }
        self.counters.events.fetch_add(1, Ordering::Release);
    }
}
