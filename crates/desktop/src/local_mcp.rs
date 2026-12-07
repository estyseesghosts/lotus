//! Windows transport for the shared desktop host (phase 4.4).
//!
//! One current-user named pipe per canonical storage root. The pipe DACL grants only the
//! user's logon SID and remote clients are rejected. Endpoint discovery is the root and
//! user identity; whether a peer may attach is decided by [`crate::shared_host`].

use lotus_session::supervisor::HostConfig;
use rmcp::ServiceExt;
use sha2::{Digest, Sha256};
use std::ffi::{c_void, OsString};
use std::fs::{self, File};
use std::io;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::{
    Foundation::{
        LocalFree, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, HANDLE, HLOCAL,
    },
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SDDL_REVISION_1,
        },
        GetTokenInformation, TokenLogonSid, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
        TOKEN_GROUPS, TOKEN_QUERY,
    },
    System::Threading::{
        GetCurrentProcess, OpenProcessToken, CREATE_BREAKAWAY_FROM_JOB, DETACHED_PROCESS,
    },
};

use crate::shared_host::handshake::{HandshakeError, HostOutcome, Intent};
use crate::shared_host::{self, RequestPolicy};

const MAX_CLIENTS: usize = 64;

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
                shared_host::handshake::client_exchange(&mut pipe, &Intent::Probe)
                    .await
                    .ok()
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

    pub(crate) fn listen(&self, first: bool) -> io::Result<NamedPipeServer> {
        let sddl: Vec<u16> = format!("D:P(A;;GA;;;{})", self.logon_sid)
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
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(
                    &self.name,
                    (&mut attributes as *mut SECURITY_ATTRIBUTES).cast(),
                );
            LocalFree(Some(HLOCAL(descriptor.0)));
            result
        }
    }

    pub(crate) async fn serve(
        self,
        mut listener: NamedPipeServer,
        server: lotus_mcp::LotusServer,
        policy: RequestPolicy,
        activation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    ) -> io::Result<()> {
        let mut clients = tokio::task::JoinSet::new();
        loop {
            while clients.len() >= MAX_CLIENTS {
                clients.join_next().await;
            }
            listener.connect().await?;
            // Keep an available instance named while another client connects.
            let next = self.listen(false)?;
            let mut connection = std::mem::replace(&mut listener, next);
            // Handshake before any MCP byte moves (E3).
            match shared_host::handshake::host_handshake(
                &mut connection,
                &policy,
                &self.root,
                &activation,
            )
            .await
            {
                Ok(HostOutcome::Bridge) => {
                    let server = server.for_connection();
                    clients.spawn(async move {
                        if let Ok(service) = server.serve(connection).await {
                            let _ = service.waiting().await;
                        }
                    });
                }
                Ok(HostOutcome::Done) | Err(_) => continue,
            }
            while clients.try_join_next().is_some() {}
        }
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
        let _ = GetTokenInformation(token, TokenLogonSid, None, 0, &mut bytes);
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
