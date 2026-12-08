use serde_json::Value;

use super::Arc;
use super::AtomicBool;
use super::InputRouting;

/// The host's controller service; one per desktop process, independent of selection.
pub(super) struct Controllers {
    service: Arc<lotus_input::ControllerService>,
    routing: Arc<InputRouting>,
}

impl Controllers {
    /// Starts the device service and the `lotus-input-router` thread that applies its events
    /// until `shutdown`.
    pub(super) fn start(
        routing: Arc<InputRouting>,
        shutdown: Arc<AtomicBool>,
    ) -> Option<Arc<Self>> {
        use lotus_input::gilrs_backend::GilrsBackend;
        let (service, events) = match lotus_input::ControllerService::start(GilrsBackend::new) {
            Ok(started) => started,
            Err(error) => {
                tracing::warn!(%error, "controller service not started");
                return None;
            }
        };
        let service = Arc::new(service);
        let thread_service = service.clone();
        let thread_routing = routing.clone();
        let spawned = std::thread::Builder::new()
            .name("lotus-input-router".into())
            .spawn(move || thread_routing.run(&thread_service, &events, &shutdown));
        if let Err(error) = spawned {
            tracing::warn!(%error, "controller routing not started");
            return None;
        }
        Some(Arc::new(Self { service, routing }))
    }

    /// Devices, service counters and routing for `frontend_metrics.controllers`.
    pub(super) fn status(&self) -> Value {
        serde_json::json!({
            "devices": self.service.devices(),
            "diagnostics": self.service.diagnostics(),
            "routing": self.routing.status(),
        })
    }
}
