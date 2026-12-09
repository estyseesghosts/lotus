//! The GDB listener: owns the TCP listener, the debug lease binding and
//! the lifetime that retires it when its target changes.

use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use lotus_protocol::debug::DebugCommand;
use lotus_session::supervisor::debug_as_at;
use lotus_session::supervisor::debug_at;
use lotus_session::supervisor::debug_target_current;
use lotus_session::supervisor::Supervisor;
use serde_json::Value;
use tokio::net::TcpListener;

use super::connection::listen;
use super::packet::bad;
use super::target::Target;

/// One session's GDB listener and its lease binding.
pub struct Server {
    /// Bound TCP address.
    pub address: SocketAddr,
    shutdown: tokio::sync::watch::Sender<bool>,
    done: tokio::sync::watch::Receiver<Option<Result<(), Failure>>>,
    leased: Arc<AtomicBool>,
    binding: Arc<Binding>,
}

#[derive(Clone)]
struct Failure(io::ErrorKind, String);

impl Server {
    /// Listen for a session on `port`; 0 picks a free port.
    pub async fn start(host: Arc<Supervisor>, session: String, port: u16) -> io::Result<Self> {
        let target = Target::resolve(&host, &session)?;
        Self::start_at(host, target, port).await
    }
    pub(super) async fn start_at(
        host: Arc<Supervisor>,
        target: Target,
        port: u16,
    ) -> io::Result<Self> {
        host.config().require_control()?;
        target.check(&host)?;
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
        let address = listener.local_addr()?;
        // The current workers do not advertise RSP separately. Probe the
        // operation that distinguishes CITnLO from the stock backend.
        if let Err(error) = debug_at(
            &host,
            &target.session,
            target.created_unix_ms,
            target.epoch,
            &DebugCommand::HioForward { enabled: false },
            lotus_session::telemetry::Actor::Host,
        )
        .await
        {
            return Err(if error.kind() == io::ErrorKind::Unsupported {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("GDB remote requires the CITnLO backend: {error}"),
                )
            } else {
                error
            });
        }
        target.check(&host)?;
        let (shutdown, stopping) = tokio::sync::watch::channel(false);
        let (finished, done) = tokio::sync::watch::channel(None);
        let leased = Arc::new(AtomicBool::new(false));
        let binding = Arc::new(Binding {
            session: target.session,
            created_unix_ms: target.created_unix_ms,
            epoch: AtomicU64::new(target.epoch),
        });
        let lifetime = Lifetime {
            host,
            binding: binding.clone(),
            stopping,
        };
        let connection_leased = leased.clone();
        tokio::spawn(async move {
            let result = listen(listener, lifetime, connection_leased).await;
            finished.send_replace(Some(
                result.map_err(|error| Failure(error.kind(), error.to_string())),
            ));
        });
        Ok(Self {
            address,
            shutdown,
            done,
            leased,
            binding,
        })
    }

    /// Stop the listener and wait for its tasks.
    ///
    /// # Panics
    ///
    /// If the completion slot is empty; `wait_for` returns only after it is set.
    pub async fn stop(&self) -> io::Result<()> {
        self.shutdown.send_replace(true);
        self.done
            .clone()
            .wait_for(Option::is_some)
            .await
            .map_err(|_| io::Error::other("GDB listener exited without reporting cleanup"))?
            .as_ref()
            .expect("completion was checked")
            .clone()
            .map_err(|Failure(kind, message)| io::Error::new(kind, message))
    }

    pub(super) fn finished(&self) -> bool {
        self.done.borrow().is_some() || self.done.has_changed().is_err()
    }

    pub(super) fn failure(&self) -> Option<String> {
        match &*self.done.borrow() {
            Some(Err(Failure(_, message))) => Some(message.clone()),
            None if self.done.has_changed().is_err() => {
                Some("GDB listener exited without reporting cleanup".into())
            }
            _ => None,
        }
    }

    pub(super) fn leased(&self) -> bool {
        self.leased.load(Ordering::Acquire)
    }

    pub(super) fn matches(&self, target: &Target) -> bool {
        self.binding.session == target.session
            && self.binding.revision() == (target.created_unix_ms, target.epoch)
    }
}

pub(super) struct Binding {
    pub(super) session: String,
    pub(super) created_unix_ms: u64,
    epoch: AtomicU64,
}

impl Binding {
    fn revision(&self) -> (u64, u64) {
        (self.created_unix_ms, self.epoch.load(Ordering::Acquire))
    }
}

#[derive(Clone)]
pub(super) struct Lifetime {
    pub(super) host: Arc<Supervisor>,
    pub(super) binding: Arc<Binding>,
    stopping: tokio::sync::watch::Receiver<bool>,
}

impl Lifetime {
    pub(super) fn current(&self) -> bool {
        debug_target_current(&self.host, &self.binding.session, self.binding.revision())
    }

    pub(super) async fn ended(&mut self) {
        let mut poll = tokio::time::interval(std::time::Duration::from_millis(100));
        loop {
            tokio::select! {
                _ = self.stopping.wait_for(|stopping| *stopping) => return,
                _ = poll.tick() => {}
            }
            if !self.current() {
                return;
            }
        }
    }

    pub(super) async fn debug(&self, command: DebugCommand, owner: &str) -> io::Result<Value> {
        let result = debug_as_at(
            &self.host,
            &self.binding.session,
            self.binding.revision(),
            &command,
            owner,
        )
        .await?;
        // Native rewind moves the guest to a new epoch as part of this
        // client's own lease-protected operation. Other epoch changes retire
        // the listener and never update its binding.
        if matches!(
            command,
            DebugCommand::ReverseStep { .. } | DebugCommand::ReverseContinue
        ) {
            let epoch = result["epoch"].as_u64().ok_or_else(bad)?;
            self.binding.epoch.store(epoch, Ordering::Release);
        }
        Ok(result)
    }
}
