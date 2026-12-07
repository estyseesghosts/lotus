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
use rmcp::ServiceExt;
use sha2::{Digest, Sha256};
use tokio::net::{UnixListener, UnixStream};

use crate::shared_host::handshake::{HandshakeError, HostOutcome, Intent};
use crate::shared_host::{self, RequestPolicy};

/// Matches the Windows transport's bound on concurrent bridges.
const MAX_CLIENTS: usize = 64;

#[derive(Debug, Clone)]
pub struct Endpoint {
    root: PathBuf,
    name: String,
}

impl Endpoint {
    pub fn for_config(config: &HostConfig) -> io::Result<Self> {
        fs::create_dir_all(&config.storage_root)?;
        let root = fs::canonicalize(&config.storage_root)?;
        let uid = shared_host::effective_uid();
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
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn socket_path(&self) -> PathBuf {
        runtime_directory().join(format!(
            "{}-{}.sock",
            self.name,
            shared_host::effective_uid()
        ))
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
                let mut stream = UnixStream::connect(self.socket_path()).await.ok()?;
                shared_host::handshake::client_exchange(&mut stream, &Intent::Probe)
                    .await
                    .ok()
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
    /// the root, because the ownership lock proves no live host can be using it.
    pub fn listen(&self, first: bool) -> io::Result<UnixListener> {
        let path = self.socket_path();
        if first {
            let _ = fs::remove_file(&path);
        }
        let listener = match UnixListener::bind(&path) {
            Ok(listener) if first => listener,
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{} is already bound by another host", path.display()),
                ))
            }
            Err(error) => return Err(error),
        };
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
    ) -> io::Result<()> {
        let mut clients = tokio::task::JoinSet::new();
        loop {
            while clients.len() >= MAX_CLIENTS {
                clients.join_next().await;
            }
            let (mut stream, _) = listener.accept().await?;
            // The directory and mode already restrict access; refuse a peer the kernel
            // reports as another user rather than trusting the path alone.
            let uid = shared_host::effective_uid();
            if stream
                .peer_cred()
                .is_ok_and(|credentials| credentials.uid() != uid)
            {
                continue;
            }
            match shared_host::handshake::host_handshake(
                &mut stream,
                &policy,
                &self.root,
                &activation,
            )
            .await
            {
                Ok(HostOutcome::Bridge) => {
                    let server = server.for_connection();
                    clients.spawn(async move {
                        if let Ok(service) = server.serve(stream).await {
                            let _ = service.waiting().await;
                        }
                    });
                }
                Ok(HostOutcome::Done) | Err(_) => continue,
            }
            while clients.try_join_next().is_some() {}
        }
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
                    Ok((mut read, mut write)) => {
                        let mut input = tokio::io::stdin();
                        let mut output = tokio::io::stdout();
                        tokio::select! {
                            result = tokio::io::copy(&mut input, &mut write) => result?,
                            result = tokio::io::copy(&mut read, &mut output) => result?,
                        };
                        return Ok(());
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
            match UnixStream::connect(self.socket_path()).await {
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

/// Private per-user runtime directory for sockets.
fn runtime_directory() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        let dir = PathBuf::from(dir);
        if owned_private(&dir) {
            return dir;
        }
    }
    let fallback = std::env::temp_dir().join(format!("lotus-{}", shared_host::effective_uid()));
    let _ = fs::create_dir_all(&fallback);
    let _ = fs::set_permissions(&fallback, fs::Permissions::from_mode(0o700));
    match fs::symlink_metadata(&fallback) {
        Ok(metadata)
            if metadata.is_dir()
                && metadata.uid() == shared_host::effective_uid()
                && metadata.mode() & 0o077 == 0 =>
        {
            fallback
        }
        // Refuse to place a socket in a directory another user could reach.
        _ => PathBuf::from("/nonexistent-lotus-runtime"),
    }
}

fn owned_private(dir: &Path) -> bool {
    fs::symlink_metadata(dir).is_ok_and(|metadata| {
        metadata.is_dir()
            && metadata.uid() == shared_host::effective_uid()
            && metadata.mode() & 0o077 == 0
    })
}
