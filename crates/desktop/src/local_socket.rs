//! Linux transport for the shared desktop host (phase 4.5).
//!
//! One user-owned Unix-domain socket per canonical storage root. The socket lives in a
//! private runtime directory, never inside the storage root, so it can be removed without
//! touching user data and stays short enough for `sockaddr_un`. Endpoint discovery is the
//! root identity; whether a peer may attach is decided by [`crate::shared_host`].

use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use lotus_session::supervisor::HostConfig;
use sha2::{Digest, Sha256};
use tokio::net::{UnixListener, UnixStream};

use crate::platform::process_identity::effective_uid;
use crate::shared_host::handshake::{HandshakeError, Intent};
use crate::shared_host::{self, RequestPolicy};

#[derive(Debug, Clone)]
/// One per-user endpoint: its root directory and socket path.
pub struct Endpoint {
    root: PathBuf,
    name: String,
}

impl Endpoint {
    /// The endpoint for a host configuration.
    pub fn for_config(config: &HostConfig) -> io::Result<Self> {
        fs::create_dir_all(&config.storage_root)?;
        let root = fs::canonicalize(&config.storage_root)?;
        let uid = effective_uid();
        let mut hash = Sha256::new();
        hash.update(root.as_os_str().as_encoded_bytes());
        hash.update(b"\0");
        hash.update(uid.to_string().as_bytes());
        let digest = hash.finalize();
        let short: String = digest
            .iter()
            .take(8)
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Ok(Self {
            root,
            name: format!("lotus-mcp-v{}-{short}", shared_host::HANDSHAKE_VERSION),
        })
    }

    #[must_use]
    /// Directory that holds the socket.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Path of the Unix socket.
    pub fn socket_path(&self) -> io::Result<PathBuf> {
        Ok(runtime_directory()?.join(format!("{}-{}.sock", self.name, effective_uid())))
    }

    /// Whether a live host currently accepts on this endpoint and answers
    /// a probe intent (E3). A recorded state is not proof by itself: a
    /// recycled PID can leave a document naming a process that never
    /// served this root.
    #[must_use]
    pub fn probe(&self) -> bool {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return false;
        };
        runtime
            .block_on(async {
                let mut stream = UnixStream::connect(self.socket_path().ok()?).await.ok()?;
                match shared_host::handshake::client_exchange(&mut stream, &Intent::Probe).await {
                    Ok(()) => Some(()),
                    Err(error) => {
                        tracing::debug!(%error, "the endpoint did not answer the probe");
                        None
                    }
                }
            })
            .is_some()
    }

    /// Ask the running host to activate its window (E3; replaces the
    /// nonce file). Connects, handshakes, sends the activate intent.
    pub fn activate(&self) -> io::Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let mut stream = self.connect().await?;
            shared_host::handshake::client_exchange(&mut stream, &Intent::Activate).await?;
            Ok(())
        })
    }

    /// Bind the per-user socket. A stale path may only be removed by a process that owns
    /// the root, because the ownership lock proves no live host can be using it; callers
    /// must hold the root (the controller asserts `owns_root` at its listen site).
    pub fn listen(&self) -> io::Result<UnixListener> {
        let path = self.socket_path()?;
        crate::cleanup::remove_if_present(&path)?;
        let listener = UnixListener::bind(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        Ok(listener)
    }

    /// Serve every connection with its own investigation selection over the shared host.
    /// Each connection handshakes first (E3): only a policy-matching bridge
    /// intent reaches the MCP server; activate/probe are answered inline.
    pub async fn serve(
        &self,
        listener: UnixListener,
        server: lotus_mcp::LotusServer,
        policy: RequestPolicy,
        activation: std::sync::Arc<std::sync::atomic::AtomicU64>,
        shutdown: shared_host::serve::ShutdownSignal,
        published: &std::sync::Arc<std::sync::Mutex<crate::desktop_controller::Update>>,
    ) -> io::Result<()> {
        shared_host::serve::serve_connections(
            UnixListenerAdapter { listener },
            &server,
            &policy,
            &self.root,
            &activation,
            &shutdown,
            published,
        )
        .await
    }

    /// Bridge stdin/stdout to the shared host, starting a detached host when needed.
    /// The handshake completes (and the instance is verified against the
    /// state file) before stdin is read, so an MCP client's opening
    /// `initialize` simply waits in the pipe (E3).
    pub fn bridge(
        &self,
        config: &HostConfig,
        executable: &Path,
        arguments: &[OsString],
        backend_kind: shared_host::BackendKind,
    ) -> io::Result<()> {
        let policy = RequestPolicy::of(config, backend_kind);
        let log = self.root.join("desktop-mcp.log");
        shared_host::wait_or_spawn(&self.root, &policy, || {
            spawn_host(executable, arguments, &log)
        })?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let root = self.root.clone();
        let executable = executable.to_path_buf();
        let arguments = arguments.to_vec();
        let log = log.clone();
        let result = runtime.block_on(async move {
            let mut retried = false;
            loop {
                let mut stream = self.connect().await?;
                match shared_host::handshake::client_bridge(&mut stream, &policy, &root).await {
                    Ok((read, write)) => {
                        return shared_host::bridge::pipe_stdio(
                            read,
                            write,
                            shared_host::bridge::HalfClose::ShutdownWrite,
                        )
                        .await;
                    }
                    Err(HandshakeError::Restarted) if !retried => {
                        // The host restarted between the state read and the
                        // connect: re-wait (spawning if needed) once, then
                        // reconnect and re-verify the new instance.
                        retried = true;
                        let root = root.clone();
                        let policy = policy.clone();
                        let executable = executable.clone();
                        let arguments = arguments.clone();
                        let log = log.clone();
                        tokio::task::spawn_blocking(move || {
                            shared_host::wait_or_spawn(&root, &policy, || {
                                spawn_host(&executable, &arguments, &log)
                            })
                        })
                        .await
                        .map_err(io::Error::other)??;
                    }
                    Err(error) => return Err(error.into()),
                }
            }
        });
        // Stdin is a blocking read; the desktop must still let the bridge exit when its
        // client holds the pipe open.
        runtime.shutdown_background();
        result
    }

    async fn connect(&self) -> io::Result<UnixStream> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            match UnixStream::connect(self.socket_path()?).await {
                Ok(stream) => return Ok(stream),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) && tokio::time::Instant::now() < deadline =>
                {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(error) => return Err(error),
            }
        }
    }
}

/// `LocalListener` over the Unix listener, with the fail-closed peer
/// check (E4.3): credentials that cannot be read refuse the peer.
struct UnixListenerAdapter {
    listener: UnixListener,
}

impl shared_host::serve::LocalListener for UnixListenerAdapter {
    type Stream = UnixStream;

    async fn accept(&mut self) -> io::Result<Self::Stream> {
        Ok(self.listener.accept().await?.0)
    }

    fn authorize_peer(&self, stream: &Self::Stream) -> Result<(), shared_host::serve::PeerRefusal> {
        shared_host::serve::authorize_peer(
            &stream.peer_cred().map(|credentials| credentials.uid()),
            effective_uid(),
        )
    }
}

fn spawn_host(executable: &Path, arguments: &[OsString], log: &Path) -> io::Result<Child> {
    let stderr = File::options().create(true).append(true).open(log)?;
    Command::new(executable)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr)
        // Detach from the bridge's process group so a terminal signal reaches only the
        // client, and the host survives an abrupt client exit.
        .process_group(0)
        .spawn()
}

/// Private per-user runtime directory for sockets. Refusals name the
/// variable (or its absence), the fallback path, and which check failed
/// (owner uid or mode) — never a silently unusable placeholder (E4.6).
fn runtime_directory() -> io::Result<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        let dir = PathBuf::from(dir);
        if let Some(reason) = private_failure(&dir) {
            return Err(io::Error::other(format!(
                "XDG_RUNTIME_DIR {} is not usable: {reason}",
                dir.display()
            )));
        }
        return Ok(dir);
    }
    let fallback = std::env::temp_dir().join(format!("lotus-{}", effective_uid()));
    fs::create_dir_all(&fallback)?;
    fs::set_permissions(&fallback, fs::Permissions::from_mode(0o700))?;
    match private_failure(&fallback) {
        None => Ok(fallback),
        Some(reason) => Err(io::Error::other(format!(
            "XDG_RUNTIME_DIR is not set and the fallback {} failed its check: {reason}",
            fallback.display()
        ))),
    }
}

/// Why a directory is not a private per-user runtime dir, if it is not.
fn private_failure(dir: &Path) -> Option<&'static str> {
    let metadata = fs::symlink_metadata(dir).ok()?;
    if !metadata.is_dir() {
        return Some("it is not a directory");
    }
    if metadata.uid() != effective_uid() {
        return Some("it is owned by another user (owner uid check failed)");
    }
    if metadata.mode() & 0o077 != 0 {
        return Some("its mode is not 0700 (mode check failed)");
    }
    None
}
