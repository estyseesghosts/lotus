//! The controller service: backend on its own thread, devices and counters
//! shared with consumers, events on a bounded channel.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use super::controller_backend::ControllerBackend;
use super::device::{Device, Devices};
use super::diagnostics::{Counters, Diagnostics};
use super::event::Event;
use super::worker::Worker;

/// Events queued for the consumer before new ones are dropped and counted.
pub const QUEUE: usize = 1024;
/// Longest the service thread waits for an event before checking for shutdown.
pub const WAIT: std::time::Duration = std::time::Duration::from_millis(50);

/// Owns the input thread and the connected devices.
pub struct ControllerService {
    devices: Arc<Mutex<Devices>>,
    counters: Arc<Counters>,
    running: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ControllerService {
    /// Starts the service thread. `backend` runs on it; if it fails, the service reports no
    /// devices and `running == false`. Events arrive on the returned bounded receiver.
    pub fn start<B, F>(backend: F) -> std::io::Result<(Self, Receiver<Event>)>
    where
        B: ControllerBackend,
        F: FnOnce() -> Result<B, String> + Send + 'static,
    {
        let (sender, receiver) = std::sync::mpsc::sync_channel(QUEUE);
        let devices = Arc::new(Mutex::new(Devices::default()));
        let counters = Arc::new(Counters::default());
        let running = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let worker = Worker {
            devices: devices.clone(),
            counters: counters.clone(),
            sender,
        };
        let (thread_running, thread_stop) = (running.clone(), stop.clone());
        let thread = std::thread::Builder::new()
            .name("lotus-input".into())
            .spawn(move || {
                let mut backend = match backend() {
                    Ok(backend) => backend,
                    Err(error) => {
                        tracing::warn!(%error, "no controller backend");
                        return;
                    }
                };
                thread_running.store(true, Ordering::Release);
                for event in backend.connected() {
                    worker.handle(event);
                }
                while !thread_stop.load(Ordering::Acquire) {
                    if let Some(event) = backend.next(WAIT) {
                        worker.handle(event);
                    }
                }
                thread_running.store(false, Ordering::Release);
            })?;
        Ok((
            Self {
                devices,
                counters,
                running,
                stop,
                thread: Some(thread),
            },
            receiver,
        ))
    }

    /// Currently connected devices, in connection order.
    ///
    /// # Panics
    ///
    /// If the devices mutex is poisoned: a thread panicked while holding it.
    #[must_use]
    pub fn devices(&self) -> Vec<Device> {
        let mut devices: Vec<_> = self
            .devices
            .lock()
            .expect("ControllerService.devices mutex poisoned: a thread panicked while holding it")
            .by_handle
            .values()
            .cloned()
            .collect();
        devices.sort_by_key(|device| device.id);
        devices
    }

    #[must_use]
    /// Counters of events, drops and connections.
    pub fn diagnostics(&self) -> Diagnostics {
        Diagnostics {
            events: self.counters.events.load(Ordering::Acquire),
            dropped: self.counters.dropped.load(Ordering::Acquire),
            connects: self.counters.connects.load(Ordering::Relaxed),
            disconnects: self.counters.disconnects.load(Ordering::Relaxed),
            running: self.running.load(Ordering::Acquire),
        }
    }
}

impl Drop for ControllerService {
    /// Joins the thread; bounded by one [`WAIT`] plus one event's handling.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            if let Err(panic) = thread.join() {
                tracing::error!("lotus-input thread panicked: {panic:?}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::axis::Axis;
    use crate::button::Button;
    use crate::device_id::DeviceId;
    use crate::device_info::DeviceInfo;
    use crate::event::EventKind;
    use crate::input_snapshot::InputSnapshot;
    use crate::synthetic::Synthetic;
    use std::time::Duration;

    fn info(name: &str) -> DeviceInfo {
        DeviceInfo {
            name: name.into(),
            model_uuid: "same-model".into(),
            vendor_id: Some(0x045e),
            product_id: Some(0x028e),
            mapped: true,
        }
    }

    fn recv(receiver: &Receiver<Event>) -> (DeviceId, EventKind) {
        let event = receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("event");
        (event.device, event.kind)
    }

    fn press(button: Button, pressed: bool) -> EventKind {
        EventKind::Button { button, pressed }
    }

    #[test]
    fn identical_pads_stay_distinct_and_reconnects_are_new_connections() {
        let (pad, script) = Synthetic::new();
        script.connect(0, info("Pad"), InputSnapshot::default());
        let (service, events) = ControllerService::start(move || Ok(pad)).unwrap();
        let (a, _) = recv(&events);
        script.connect(1, info("Pad"), InputSnapshot::default());
        let (b, _) = recv(&events);
        assert_ne!(a, b);

        script.button(0, Button::South, true);
        script.button(1, Button::East, true);
        script.axis(1, Axis::LeftX, 0.5);
        assert_eq!(recv(&events), (a, press(Button::South, true)));
        assert_eq!(recv(&events), (b, press(Button::East, true)));
        assert_eq!(
            recv(&events),
            (
                b,
                EventKind::Axis {
                    axis: Axis::LeftX,
                    value: 0.5
                }
            )
        );
        let devices = service.devices();
        assert_eq!(devices[0].state.buttons, [Button::South]);
        assert_eq!(devices[1].state.buttons, [Button::East]);

        script.disconnect(0);
        assert_eq!(recv(&events), (a, EventKind::Disconnected));
        // The same backend slot reconnecting, holding a button: new ID, state resynchronized.
        let held = InputSnapshot {
            buttons: vec![Button::Start],
            ..InputSnapshot::default()
        };
        script.connect(0, info("Pad"), held.clone());
        let (c, kind) = recv(&events);
        assert!(c != a && c != b);
        assert_eq!(
            kind,
            EventKind::Connected {
                info: info("Pad"),
                state: held
            }
        );
        let diagnostics = service.diagnostics();
        assert_eq!((diagnostics.connects, diagnostics.disconnects), (3, 1));
        assert!(diagnostics.running);
    }

    #[test]
    fn duplicate_edges_and_unknown_handles_are_ignored() {
        let (pad, script) = Synthetic::new();
        script.connect(0, info("Pad"), InputSnapshot::default());
        script.button(0, Button::North, true);
        script.button(0, Button::North, true);
        script.button(7, Button::North, true);
        script.disconnect(7);
        script.button(0, Button::North, false);
        let (service, events) = ControllerService::start(move || Ok(pad)).unwrap();
        let (a, _) = recv(&events);
        assert_eq!(recv(&events), (a, press(Button::North, true)));
        assert_eq!(recv(&events), (a, press(Button::North, false)));
        assert!(events.recv_timeout(WAIT * 3).is_err());
        assert_eq!(service.diagnostics().events, 3);
    }

    #[test]
    fn a_missed_disconnect_releases_the_old_connection() {
        let (pad, script) = Synthetic::new();
        script.connect(0, info("Pad"), InputSnapshot::default());
        script.connect(0, info("Pad"), InputSnapshot::default());
        let (service, events) = ControllerService::start(move || Ok(pad)).unwrap();
        let (a, _) = recv(&events);
        assert_eq!(recv(&events), (a, EventKind::Disconnected));
        let (b, _) = recv(&events);
        assert_ne!(a, b);
        assert_eq!(service.devices().len(), 1);
    }

    #[test]
    fn a_full_queue_drops_and_counts_instead_of_blocking() {
        let (pad, script) = Synthetic::new();
        script.connect(0, info("Pad"), InputSnapshot::default());
        for i in 0..QUEUE + 10 {
            script.button(0, Button::South, i % 2 == 0);
        }
        let (service, _events) = ControllerService::start(move || Ok(pad)).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while service.diagnostics().events < (QUEUE + 11) as u64 {
            assert!(
                std::time::Instant::now() < deadline,
                "{:?}",
                service.diagnostics()
            );
            std::thread::yield_now();
        }
        assert_eq!(service.diagnostics().dropped, 11);
    }

    #[test]
    fn shutdown_joins_and_a_failed_backend_reports_not_running() {
        let (pad, _script) = Synthetic::new();
        let (service, events) = ControllerService::start(move || Ok(pad)).unwrap();
        let started = std::time::Instant::now();
        drop(service);
        assert!(started.elapsed() < WAIT * 4);
        assert!(
            events.recv().is_err(),
            "the thread ended and dropped its sender"
        );

        let (service, _) =
            ControllerService::start(|| Err::<Synthetic, _>("no backend".to_string())).unwrap();
        std::thread::sleep(WAIT);
        assert!(!service.diagnostics().running);
        assert!(service.devices().is_empty());
    }
}
