//! The one serve loop for both transports (E4). The platform listeners
//! differ (Unix socket vs named pipe), so accepting is a small generic
//! trait; everything after accept — peer check, handshake, client bound,
//! error classification — is shared.
use std::io;
use std::path::Path;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Duration;

use rmcp::ServiceExt;
use tokio::io::{AsyncRead, AsyncWrite};

use super::handshake::{host_handshake, HostOutcome};
use super::request_policy::RequestPolicy;
use super::state_document::HostState;
use crate::desktop_controller::Update;

/// Concurrent bridge cap (one copy; both transports used to keep their own).
pub(crate) const MAX_CLIENTS: usize = 64;

/// Why a peer was refused. Both variants refuse: a peer whose credentials
/// cannot be read is not trusted by default (fail closed, E4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub(crate) enum PeerRefusal {
    /// The kernel reports a different uid than ours.
    OtherUser,
    /// The kernel would not report credentials at all.
    Unreadable,
}

/// Unix peer authorization: accept only our own uid. A mismatch and a
/// read failure are both refusals (the old check failed open on error).
/// Takes the kernel-reported uid because std's `UCred` type name is
/// unstable to spell; callers map `peer_cred()` to its uid, preserving
/// the same fail-closed boundary.
pub(crate) fn authorize_peer(
    credentials: &io::Result<u32>,
    expected_uid: u32,
) -> Result<(), PeerRefusal> {
    match credentials {
        Ok(uid) if *uid == expected_uid => Ok(()),
        Ok(_) => Err(PeerRefusal::OtherUser),
        Err(_) => Err(PeerRefusal::Unreadable),
    }
}

/// One-shot shutdown signal for the serve loop: `shutdown()` ends
/// `serve_connections` cleanly (E2 step 2.2), interrupting a pending
/// accept rather than aborting the task.
#[derive(Clone)]
pub struct ShutdownSignal {
    changed: tokio::sync::watch::Sender<bool>,
}

impl ShutdownSignal {
    pub fn new() -> Self {
        Self {
            changed: tokio::sync::watch::channel(false).0,
        }
    }

    pub fn shutdown(&self) {
        self.changed.send_replace(true);
    }

    #[must_use]
    pub fn is_shutdown(&self) -> bool {
        *self.changed.borrow()
    }

    pub async fn wait(&self) {
        let mut receiver = self.changed.subscribe();
        loop {
            if *receiver.borrow() {
                return;
            }
            if receiver.changed().await.is_err() {
                return;
            }
        }
    }
}

/// A platform listener: accept one connected stream at a time. The
/// Windows implementation creates the next pipe instance inside
/// `accept` (before handing the connected one out), as its transport
/// requires.
pub(crate) trait LocalListener {
    type Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static;

    fn accept(&mut self) -> impl std::future::Future<Output = io::Result<Self::Stream>> + Send;

    /// Refuse a connected peer before the handshake. Windows pipes are
    /// already scoped by DACL + no-remote-clients; Unix checks the uid.
    fn authorize_peer(&self, _stream: &Self::Stream) -> Result<(), PeerRefusal> {
        Ok(())
    }
}

/// Transient accept failures: log, back off, keep serving. Anything else
/// is fatal: publish Failed state and stop (E4.2).
fn is_transient(error: &io::Error) -> bool {
    use io::ErrorKind;
    matches!(
        error.kind(),
        ErrorKind::Interrupted
            | ErrorKind::ConnectionAborted
            | ErrorKind::ConnectionReset
            | ErrorKind::WouldBlock
    ) || transient_os_error(error)
}

#[cfg(unix)]
fn transient_os_error(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(code) if code == libc::EMFILE || code == libc::ENFILE || code == libc::ENOBUFS || code == libc::ENOMEM
    )
}

#[cfg(windows)]
fn transient_os_error(error: &io::Error) -> bool {
    use windows::Win32::Foundation::{ERROR_NO_DATA, ERROR_PIPE_CONNECTED};
    matches!(
        error.raw_os_error(),
        Some(code) if code == ERROR_NO_DATA.0 as i32 || code == ERROR_PIPE_CONNECTED.0 as i32
    )
}

#[cfg(not(any(unix, windows)))]
fn transient_os_error(_error: &io::Error) -> bool {
    false
}

/// Fatal accept path: tell bridges via the state document (checked
/// write, logged on failure), tell the window via `Update`.
fn publish_fatal(
    root: &Path,
    policy: &RequestPolicy,
    error: &io::Error,
    published: &Arc<std::sync::Mutex<Update>>,
) {
    if let Err(write_error) =
        super::state_document::write_state(root, policy, HostState::Failed, Some(error.to_string()))
    {
        tracing::error!(
            "cannot publish the failed state at {}: {write_error}",
            super::state_document::state_path(root).display()
        );
    }
    let mut update = published
        .lock()
        .expect("published update mutex poisoned: a thread panicked while holding it");
    update.error = format!("Local MCP stopped: {error}");
    update.mcp = crate::desktop_controller::McpLink::Closed;
    drop(update);
}

/// Serve connections until `shutdown` fires or accepting fails fatally.
/// A fatal accept error publishes `HostState::Failed` (checked write,
/// logged on failure) and the window-visible local-MCP error, then
/// returns the error.
pub(crate) async fn serve_connections<L: LocalListener>(
    mut listener: L,
    server: &lotus_mcp::LotusServer,
    policy: &RequestPolicy,
    root: &Path,
    activation: &Arc<AtomicU64>,
    shutdown: &ShutdownSignal,
    published: &Arc<std::sync::Mutex<Update>>,
) -> io::Result<()> {
    let mut clients = tokio::task::JoinSet::new();
    let mut failures: u64 = 0;
    let mut backoff = Duration::from_millis(50);
    loop {
        if shutdown.is_shutdown() {
            return Ok(());
        }
        while clients.len() >= MAX_CLIENTS {
            tokio::select! {
                _ = shutdown.wait() => return Ok(()),
                joined = clients.join_next() => {
                    match joined {
                        Some(_) | None => {}
                    }
                }
            }
        }
        let accepted = tokio::select! {
            _ = shutdown.wait() => return Ok(()),
            accepted = listener.accept() => accepted,
        };
        let mut stream = match accepted {
            Ok(stream) => {
                failures = 0;
                backoff = Duration::from_millis(50);
                stream
            }
            Err(error) if is_transient(&error) => {
                failures += 1;
                tracing::warn!(
                    failures,
                    error = %error,
                    "transient accept failure; backing off {backoff:?} and continuing"
                );
                tokio::select! {
                    _ = shutdown.wait() => return Ok(()),
                    () = tokio::time::sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(Duration::from_secs(1));
                continue;
            }
            Err(error) => {
                publish_fatal(root, policy, &error, published);
                return Err(error);
            }
        };
        if let Err(refusal) = listener.authorize_peer(&stream) {
            tracing::warn!("refusing local peer: {refusal:?}");
            continue;
        }
        match host_handshake(&mut stream, policy, root, activation).await {
            Ok(HostOutcome::Bridge) => {
                let server = server.for_connection();
                clients.spawn(async move {
                    if let Ok(service) = server.serve(stream).await {
                        drop(service.waiting().await);
                    }
                });
            }
            Ok(HostOutcome::Done) => {}
            Err(error) => {
                tracing::debug!("handshake refused: {error}");
            }
        }
        while clients.try_join_next().is_some() {}
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::sync::atomic::AtomicU64;
    use std::sync::Arc;

    use tokio::io::{duplex, AsyncWriteExt};

    use super::{authorize_peer, serve_connections, LocalListener, PeerRefusal, ShutdownSignal};
    use crate::desktop_controller::Update;
    use crate::shared_host::request_policy::{BackendKind, RequestPolicy};
    use crate::shared_host::state_document::HostState;

    fn policy(control: bool) -> RequestPolicy {
        let mut policy = RequestPolicy::of(
            &lotus_session::supervisor::HostConfig::new(
                "/packages/runtimes/citnlo/ctr-worker",
                "/tmp/lotus-serve-test",
            ),
            BackendKind::Citnlo,
        );
        policy.allow_control = control;
        policy
    }

    fn server() -> lotus_mcp::LotusServer {
        let root = std::env::temp_dir().join(format!(
            "lotus-serve-srv-{}",
            lotus_protocol::envelope::SessionUuid::generate()
        ));
        let asset = root.join("demo.3dsx");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::write(&asset, b"3DSX").expect("asset");
        let mut config =
            lotus_session::supervisor::HostConfig::new(crate::mock_native_worker(), &root);
        config.allow_control = true;
        let host = Arc::new(lotus_session::supervisor::Supervisor::new(config).expect("host"));
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let gdb = Arc::new(lotus_gdb::Manager::with_runtime(
            host,
            runtime.handle().clone(),
        ));
        std::mem::forget(runtime);
        lotus_mcp::LotusServer::with_gdb(
            gdb,
            lotus_mcp::server::Frontend::Windowed,
            std::collections::BTreeMap::new(),
        )
    }

    #[test]
    fn authorize_peer_accepts_only_our_uid() {
        assert_eq!(authorize_peer(&Ok(1000), 1000), Ok(()), "our uid accepted");
        assert_eq!(
            authorize_peer(&Ok(1001), 1000),
            Err(PeerRefusal::OtherUser),
            "other uid refused"
        );
        assert_eq!(
            authorize_peer(
                &Err(io::Error::new(io::ErrorKind::PermissionDenied, "no")),
                1000
            ),
            Err(PeerRefusal::Unreadable),
            "unreadable credentials refused (fail closed)"
        );
    }

    /// Accept script: yields queued results, then pends forever (the
    /// shutdown signal ends the loop, as with a real listener).
    struct FakeListener {
        script: std::collections::VecDeque<io::Result<tokio::io::DuplexStream>>,
    }

    impl LocalListener for FakeListener {
        type Stream = tokio::io::DuplexStream;

        async fn accept(&mut self) -> io::Result<Self::Stream> {
            match self.script.pop_front() {
                Some(result) => result,
                None => std::future::pending().await,
            }
        }
    }

    fn emfile() -> io::Error {
        #[cfg(unix)]
        {
            io::Error::from_raw_os_error(libc::EMFILE)
        }
        #[cfg(windows)]
        {
            io::Error::from_raw_os_error(windows::Win32::Foundation::ERROR_NO_DATA.0 as i32)
        }
        #[cfg(not(any(unix, windows)))]
        {
            io::Error::new(io::ErrorKind::ConnectionReset, "transient")
        }
    }

    #[tokio::test]
    async fn transient_accept_failure_is_tolerated() {
        // EMFILE once, then a client that connects and vanishes mid-
        // handshake (EOF), then shutdown: serving survives all of it.
        let (client_side, host_side) = duplex(4096);
        drop(client_side);
        let listener = FakeListener {
            script: std::collections::VecDeque::from([Err(emfile()), Ok(host_side)]),
        };
        let shutdown = ShutdownSignal::new();
        let signal = shutdown.clone();
        let srv = server();
        let pol = policy(true);
        let activation = Arc::new(AtomicU64::new(0));
        let task = tokio::spawn(async move {
            serve_connections(
                listener,
                &srv,
                &pol,
                std::path::Path::new("/tmp/lotus-serve-test"),
                &activation,
                &shutdown,
                &Arc::new(std::sync::Mutex::new(Update::default())),
            )
            .await
        });
        // Give the loop time to eat the EMFILE + EOF, then stop it.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        signal.shutdown();
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .expect("serve task finishes")
            .expect("task panicked");
        assert!(
            result.is_ok(),
            "transient accept did not end serving: {result:?}"
        );
    }

    #[tokio::test]
    async fn fatal_accept_failure_publishes_failed_state() {
        let root = std::env::temp_dir().join(format!(
            "lotus-serve-fatal-{}",
            lotus_protocol::envelope::SessionUuid::generate()
        ));
        std::fs::create_dir_all(&root).expect("root");
        let listener = FakeListener {
            script: std::collections::VecDeque::from([Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "listener exploded",
            ))]),
        };
        let published = Arc::new(std::sync::Mutex::new(Update::default()));
        let srv = server();
        let pol = policy(true);
        let result = serve_connections(
            listener,
            &srv,
            &pol,
            &root,
            &Arc::new(AtomicU64::new(0)),
            &ShutdownSignal::new(),
            &published,
        )
        .await;
        assert!(result.is_err(), "fatal accept ends serving");
        let document = crate::shared_host::read_state(&root).expect("failed state published");
        assert_eq!(document.state, HostState::Failed, "document says failed");
        assert!(
            document
                .error
                .as_deref()
                .is_some_and(|error| error.contains("listener exploded")),
            "document carries the cause: {:?}",
            document.error
        );
        let update = published.lock().expect("published lock");
        assert!(
            update.error.contains("Local MCP stopped"),
            "window update carries the stop: {}",
            update.error
        );
        drop(std::fs::remove_dir_all(&root));
    }

    /// A bridge intent that matches reaches the MCP server: after the
    /// handshake, an MCP `initialize` is answered by the server.
    #[tokio::test]
    async fn matching_bridge_reaches_the_server() {
        use tokio::io::AsyncBufReadExt;

        let root = std::env::temp_dir().join(format!(
            "lotus-serve-bridge-{}",
            lotus_protocol::envelope::SessionUuid::generate()
        ));
        std::fs::create_dir_all(&root).expect("root");
        crate::shared_host::write_state(&root, &policy(true), HostState::Ready, None)
            .expect("ready state");
        let (mut client, host_side) = duplex(8192);
        let listener = FakeListener {
            script: std::collections::VecDeque::from([Ok(host_side)]),
        };
        let shutdown = ShutdownSignal::new();
        let signal = shutdown.clone();
        let srv = server();
        let pol = policy(true);
        let activation = Arc::new(AtomicU64::new(0));
        let serve_root = root.clone();
        let task = tokio::spawn(async move {
            serve_connections(
                listener,
                &srv,
                &pol,
                &serve_root,
                &activation,
                &shutdown,
                &Arc::new(std::sync::Mutex::new(Update::default())),
            )
            .await
        });
        let (read, mut write) =
            crate::shared_host::handshake::client_bridge(&mut client, &policy(true), &root)
                .await
                .expect("bridge handshake");
        write
            .write_all(
                b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-03-26\",\"capabilities\":{},\"clientInfo\":{\"name\":\"t\",\"version\":\"1\"}}}\n",
            )
            .await
            .expect("write initialize");
        let mut reader = tokio::io::BufReader::new(read);
        let mut line = String::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            reader.read_line(&mut line),
        )
        .await
        .expect("initialize answered in time")
        .expect("read response");
        assert!(
            line.contains("\"id\":1") || line.contains("result"),
            "server answered initialize: {line}"
        );
        signal.shutdown();
        drop(tokio::time::timeout(std::time::Duration::from_secs(5), task).await);
        drop(std::fs::remove_dir_all(&root));
    }
}
