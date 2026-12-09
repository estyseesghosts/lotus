//! One listener per session, shared by every adapter of the host.
use crate::Server;
use crate::Target;
use lotus_session::supervisor::Supervisor;
use std::collections::BTreeMap;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::Mutex;

type Slot = tokio::sync::Mutex<Option<Server>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Listener state for one session.
pub enum State {
    /// No listener.
    Stopped,
    /// Starting or stopping.
    Changing,
    /// Accepting GDB connections.
    Listening,
}

impl State {
    /// Lowercase name for status JSON.
    pub fn name(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Changing => "changing",
            Self::Listening => "listening",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// Listener status for one session.
pub struct Status {
    /// Current listener state.
    pub state: State,
    /// Bound address while listening.
    pub address: Option<SocketAddr>,
    /// A connected RSP client holds the target's exclusive mutation lease.
    pub leased: bool,
    /// Worker backend name.
    pub backend: String,
    /// Last start or stop error.
    pub error: Option<String>,
}

impl Status {
    /// Known worker branches are identifiable from their handshake. Workers
    /// without a recognized branch are checked by the native probe on Start.
    pub fn backend_support(&self) -> Option<bool> {
        match self.backend.as_str() {
            "CITnLO" => Some(true),
            "AZAHAR" => Some(false),
            _ => None,
        }
    }
}

/// A host service, independent of any individual MCP client or desktop window.
/// The registry lock only covers slot lookup. Worker IPC and listener shutdown
/// serialize per session so a stalled target cannot delay another.
pub struct Manager {
    host: Arc<Supervisor>,
    registry: Mutex<Registry>,
    runtime: Option<tokio::runtime::Handle>,
}

#[derive(Default)]
struct Registry {
    closed: bool,
    slots: BTreeMap<String, Arc<Slot>>,
}

impl Manager {
    /// Manager for a host, using the current Tokio runtime if any.
    pub fn new(host: Arc<Supervisor>) -> Self {
        Self {
            host,
            registry: Mutex::default(),
            runtime: tokio::runtime::Handle::try_current().ok(),
        }
    }

    /// Manager for a host on an explicit runtime.
    pub fn with_runtime(host: Arc<Supervisor>, runtime: tokio::runtime::Handle) -> Self {
        Self {
            runtime: Some(runtime),
            ..Self::new(host)
        }
    }

    /// The supervisor it serves.
    #[must_use]
    pub fn host(&self) -> &Arc<Supervisor> {
        &self.host
    }

    /// Listener status for a target.
    pub fn status(&self, target: &Target) -> io::Result<Status> {
        target.check(&self.host)?;
        let mut status = Status {
            state: State::Stopped,
            address: None,
            leased: false,
            backend: self
                .host
                .session_registry()
                .summary(&target.session)?
                .telemetry
                .backend_name,
            error: None,
        };
        if let Some(slot) = self.slot(&target.session) {
            match slot.try_lock() {
                Ok(entry) => {
                    if let Some(server) = &*entry {
                        if server.matches(target) {
                            if server.finished() {
                                status.error = server.failure();
                            } else {
                                status.state = State::Listening;
                                status.address = Some(server.address);
                                status.leased = server.leased();
                            }
                        } else if !server.finished() {
                            status.state = State::Changing;
                        }
                    }
                }
                Err(_) => status.state = State::Changing,
            }
        }
        target.check(&self.host)?;
        Ok(status)
    }

    /// Start or move the listener for a target on `port`; 0 picks a free port.
    ///
    /// # Panics
    ///
    /// If the registry mutex is poisoned: a thread panicked while holding it.
    pub async fn start(&self, target: Target, port: u16) -> io::Result<Status> {
        self.host.config().require_control()?;
        target.check(&self.host)?;
        let mut entry = {
            let mut registry = self
                .registry
                .lock()
                .expect("Manager.registry mutex poisoned: a thread panicked while holding it");
            if registry.closed {
                return Err(crate::packet::disconnected());
            }
            registry.slots.retain(|id, slot| {
                Arc::strong_count(slot) > 1 || self.host.session_registry().summary(id).is_ok()
            });
            registry
                .slots
                .entry(target.session.clone())
                .or_default()
                .clone()
                .try_lock_owned()
                .map_err(|_| changing())?
        };
        let host = self.host.clone();
        let bound = target.clone();
        // Once assigned, let the operation drain even if the originating MCP
        // request is cancelled or its transport disconnects during the probe.
        self.runtime()?
            .spawn(async move {
                bound.check(&host)?;
                if let Some(server) = &*entry {
                    if !server.finished() {
                        return Err(if server.matches(&bound) {
                            io::Error::new(
                                io::ErrorKind::AlreadyExists,
                                format!("GDB server already started at {}", server.address),
                            )
                        } else {
                            changing()
                        });
                    }
                }
                *entry = None;
                *entry = Some(Server::start_at(host, bound, port).await?);
                Ok(())
            })
            .await
            .map_err(io::Error::other)??;
        self.status(&target)
    }

    /// Stop the listener for a target.
    pub async fn stop(&self, target: &Target) -> io::Result<()> {
        self.host.config().require_control()?;
        target.check(&self.host)?;
        if let Some(slot) = self.slot(&target.session) {
            let mut entry = slot.try_lock_owned().map_err(|_| changing())?;
            if let Some(server) = &*entry {
                if !server.matches(target) {
                    return if server.finished() {
                        Ok(())
                    } else {
                        Err(changing())
                    };
                }
                let host = self.host.clone();
                let target = target.clone();
                self.runtime()?
                    .spawn(async move {
                        target.check(&host)?;
                        stop(&mut entry).await
                    })
                    .await
                    .map_err(io::Error::other)??;
            }
        }
        target.check(&self.host)
    }

    /// Drain all active listeners before a host-owned runtime exits.
    ///
    /// # Panics
    ///
    /// If the registry mutex is poisoned: a thread panicked while holding it.
    pub async fn close(&self) {
        let slots = {
            let mut registry = self
                .registry
                .lock()
                .expect("Manager.registry mutex poisoned: a thread panicked while holding it");
            registry.closed = true;
            std::mem::take(&mut registry.slots)
        };
        let mut tasks = tokio::task::JoinSet::new();
        for (id, slot) in slots {
            tasks.spawn(async move {
                let mut entry = slot.lock().await;
                (id, stop(&mut entry).await)
            });
        }
        while let Some(result) = tasks.join_next().await {
            match result {
                Ok((id, Err(error))) => eprintln!("GDB stop on {id}: {error}"),
                Err(error) => eprintln!("GDB listener cleanup: {error}"),
                Ok((_, Ok(()))) => {}
            }
        }
    }

    fn slot(&self, session: &str) -> Option<Arc<Slot>> {
        self.registry
            .lock()
            .expect("Manager.registry mutex poisoned: a thread panicked while holding it")
            .slots
            .get(session)
            .cloned()
    }

    fn runtime(&self) -> io::Result<tokio::runtime::Handle> {
        self.runtime.clone().map_or_else(
            || tokio::runtime::Handle::try_current().map_err(io::Error::other),
            Ok,
        )
    }
}

fn changing() -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        "GDB listener is starting or stopping",
    )
}

async fn stop(entry: &mut Option<Server>) -> io::Result<()> {
    if let Some(server) = entry {
        let result = server.stop().await;
        *entry = None;
        result?;
    }
    Ok(())
}
