/// The platform transport listener a shared host serves.
#[cfg(windows)]
pub(super) type LocalHost = (
    crate::local_mcp::Endpoint,
    tokio::net::windows::named_pipe::NamedPipeServer,
);
#[cfg(unix)]
pub(super) type LocalHost = (crate::local_socket::Endpoint, tokio::net::UnixListener);
