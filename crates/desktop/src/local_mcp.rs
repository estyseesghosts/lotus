//! Windows transport for the shared desktop host (phase 4.4).
//!
//! One current-user named pipe per canonical storage root. The pipe DACL grants only the
//! user's logon SID and remote clients are rejected. Endpoint discovery is the root and
//! user identity; whether a peer may attach is decided by [`crate::shared_host`].

use lotus_session::supervisor::HostConfig;
use rmcp::ServiceExt;
use sha2::Digest;
use sha2::Sha256;
use std::ffi::c_void;
use std::ffi::OsString;
use std::fs;
use std::fs::File;
use std::io;
use std::os::windows::io::FromRawHandle;
use std::os::windows::io::OwnedHandle;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::path::PathBuf;
use std::process::Child;
use std::process::Command;
use std::process::Stdio;
use std::time::Duration;
use tokio::net::windows::named_pipe::ClientOptions;
use tokio::net::windows::named_pipe::NamedPipeClient;
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::net::windows::named_pipe::ServerOptions;
use windows::core::PCWSTR;
use windows::core::PWSTR;
use windows::Win32::Foundation::LocalFree;
use windows::Win32::Foundation::ERROR_ACCESS_DENIED;
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::Foundation::ERROR_PIPE_BUSY;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Foundation::HLOCAL;
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows::Win32::Security::Authorization::SDDL_REVISION_1;
use windows::Win32::Security::GetTokenInformation;
use windows::Win32::Security::TokenLogonSid;
use windows::Win32::Security::PSECURITY_DESCRIPTOR;
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::Security::TOKEN_GROUPS;
use windows::Win32::Security::TOKEN_QUERY;
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::System::Threading::OpenProcessToken;
use windows::Win32::System::Threading::CREATE_BREAKAWAY_FROM_JOB;
use windows::Win32::System::Threading::DETACHED_PROCESS;

use crate::shared_host;
use crate::shared_host::handshake::HandshakeError;
use crate::shared_host::handshake::HostOutcome;
use crate::shared_host::handshake::Intent;
use crate::shared_host::RequestPolicy;

pub struct Endpoint {
    root: PathBuf,
    name: String,
    logon_sid: String,
}

impl Endpoint {
    pub fn for_config(config: &HostConfig) -> io::Result<Self> {
        fs::create_dir_all(&config.storage_root)?;
        let root = fs::canonicalize(&config.storage_root)?;
        let logon_sid = logon_sid()?;
        // Endpoint identity is the storage root and the local user. Configuration is
        // compared by the versioned state handshake, so approving catalog content later
        // does not rename the pipe a bridge is connected to.
        let mut hash = Sha256::new();
        hash.update(root.as_os_str().as_encoded_bytes());
        hash.update(b"\0");
        hash.update(logon_sid.as_bytes());
        let digest = hash.finalize();
        let short: String = digest
            .iter()
            .take(8)
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Ok(Self {
            root,
            name: format!(
                r"\\.\pipe\lotus-mcp-v{}-{short}",
                shared_host::HANDSHAKE_VERSION
            ),
            logon_sid,
        })
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Whether a live host currently accepts on this endpoint and answers
    /// a probe intent (E3).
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
                let mut pipe = self.connect().ok()??;
                match shared_host::handshake::client_exchange(&mut pipe, &Intent::Probe).await {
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
    /// nonce file).
    pub fn activate(&self) -> io::Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let mut pipe = self.connect_ready().await?;
            shared_host::handshake::client_exchange(&mut pipe, &Intent::Activate).await?;
            Ok(())
        })
    }

    fn connect(&self) -> io::Result<Option<NamedPipeClient>> {
        match ClientOptions::new().open(&self.name) {
            Ok(pipe) => Ok(Some(pipe)),
            Err(error)
                if matches!(
                    error.raw_os_error(),
                    Some(code) if code == ERROR_FILE_NOT_FOUND.0 as i32 || code == ERROR_PIPE_BUSY.0 as i32
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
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
                let mut stream = self.connect_ready().await?;
                match shared_host::handshake::client_bridge(&mut stream, &policy, &root).await {
                    Ok((read, write)) => {
                        // No true half-close on named pipes: after stdin
                        // EOF keep draining until the server closes or
                        // the drain limit passes (E4 trap; K2 verifies).
                        return shared_host::bridge::pipe_stdio(
                            read,
                            write,
                            shared_host::bridge::HalfClose::KeepOpen,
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

    async fn connect_ready(&self) -> io::Result<NamedPipeClient> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(pipe) = self.connect()? {
                return Ok(pipe);
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "the shared LOTUS desktop for {} is ready but its pipe is unavailable",
                        self.root.display()
                    ),
                ));
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub(crate) fn listen(&self, instance: PipeInstance) -> io::Result<NamedPipeServer> {
        listen_pipe(&self.name, &self.logon_sid, instance)
    }

    pub(crate) async fn serve(
        self,
        listener: NamedPipeServer,
        server: lotus_mcp::LotusServer,
        policy: RequestPolicy,
        activation: std::sync::Arc<std::sync::atomic::AtomicU64>,
        shutdown: shared_host::serve::ShutdownSignal,
        published: &std::sync::Arc<std::sync::Mutex<crate::desktop_controller::Update>>,
    ) -> io::Result<()> {
        shared_host::serve::serve_connections(
            PipeListener {
                current: listener,
                name: self.name.clone(),
                logon_sid: self.logon_sid.clone(),
            },
            &server,
            &policy,
            &self.root,
            &activation,
            &shutdown,
            published,
        )
        .await
    }
}

/// Which named-pipe instance to create (E4.5): the first instance only
/// the host that claimed the root may create; additional instances keep
/// the name available while a connected client is being served.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PipeInstance {
    First,
    Additional,
}

fn listen_pipe(name: &str, logon_sid: &str, instance: PipeInstance) -> io::Result<NamedPipeServer> {
    let sddl: Vec<u16> = format!("D:P(A;;GA;;;{})", logon_sid)
        .encode_utf16()
        .chain([0])
        .collect();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: SDDL is terminated and the returned descriptor is valid until freed with
    // LocalFree after CreateNamedPipe copies it.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )?;
        let mut attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        let result = ServerOptions::new()
            .first_pipe_instance(instance == PipeInstance::First)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(
                name,
                (&mut attributes as *mut SECURITY_ATTRIBUTES).cast(),
            );
        LocalFree(Some(HLOCAL(descriptor.0)));
        result
    }
}

/// `LocalListener` over the named-pipe server. `accept` connects the
/// current instance and creates the next one *before* handing the
/// connected instance out — otherwise a second client sees
/// ERROR_PIPE_BUSY (E4 regression trap).
struct PipeListener {
    current: NamedPipeServer,
    name: String,
    logon_sid: String,
}

impl shared_host::serve::LocalListener for PipeListener {
    type Stream = NamedPipeServer;

    async fn accept(&mut self) -> io::Result<Self::Stream> {
        self.current.connect().await?;
        let next = listen_pipe(&self.name, &self.logon_sid, PipeInstance::Additional)?;
        Ok(std::mem::replace(&mut self.current, next))
    }
}

fn spawn_host(executable: &Path, arguments: &[OsString], log: &Path) -> io::Result<Child> {
    let stderr = File::options().create(true).append(true).open(log)?;
    let mut command = Command::new(executable);
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr);
    match command
        .creation_flags(DETACHED_PROCESS.0 | CREATE_BREAKAWAY_FROM_JOB.0)
        .spawn()
    {
        // A bridge already inside a job that forbids breakaway may still start the host
        // detached; only escape the job when Windows permits it.
        Err(error) if error.raw_os_error() == Some(ERROR_ACCESS_DENIED.0 as i32) => {
            command.creation_flags(DETACHED_PROCESS.0).spawn()
        }
        result => result,
    }
}

fn logon_sid() -> io::Result<String> {
    let mut token = HANDLE::default();
    let mut bytes = 0;
    let mut sid = PWSTR::null();
    // SAFETY: The token is process-owned. Use an aligned buffer for the returned
    // TOKEN_GROUPS and keep it alive through SID conversion.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let _token = OwnedHandle::from_raw_handle(token.0);
        // The first call is expected to fail with ERROR_INSUFFICIENT_BUFFER and
        // only reports the required size in `bytes`.
        if GetTokenInformation(token, TokenLogonSid, None, 0, &mut bytes).is_ok() {
            return Err(io::Error::other(
                "GetTokenInformation returned a logon SID without a buffer",
            ));
        }
        let mut groups = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
        GetTokenInformation(
            token,
            TokenLogonSid,
            Some(groups.as_mut_ptr().cast::<c_void>()),
            bytes,
            &mut bytes,
        )?;
        let groups = &*groups.as_ptr().cast::<TOKEN_GROUPS>();
        if groups.GroupCount != 1 {
            return Err(io::Error::other("expected one Windows logon SID"));
        }
        ConvertSidToStringSidW(groups.Groups[0].Sid, &mut sid)?;
        let text = sid.to_string();
        LocalFree(Some(HLOCAL(sid.0.cast())));
        text.map_err(io::Error::other)
    }
}
