//! The bridge's stdio relay (E4): stdin → host stream, host stream →
//! stdout, with the drain behavior a plain `select!` over two copies
//! lacked. When stdin reaches EOF, the write half is shut down (Unix
//! sockets) so the host sees the last request complete, and the reply
//! direction keeps draining until the host closes or the drain limit
//! passes — the last response is never cut off by an exit on EOF.
use std::io;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

/// How long the reply direction may run after stdin EOF.
pub(crate) const DRAIN_LIMIT: Duration = Duration::from_secs(10);

/// What happens to the host stream's write half at stdin EOF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HalfClose {
    /// Shut the write half down so the host reads EOF after the last
    /// request (Unix sockets support this cleanly).
    ShutdownWrite,
    /// Leave the write half open and just drain replies (Windows named
    /// pipes have no true half-close; the server closing or the drain
    /// limit ends the bridge instead).
    #[cfg_attr(
        not(windows),
        expect(
            dead_code,
            reason = "the Windows named-pipe bridge is its only constructor"
        )
    )]
    KeepOpen,
}

/// Relay process stdin/stdout to one connected host stream (E4): copy
/// stdin to the stream, and on stdin EOF half-close where the transport
/// supports it, then drain the replies.
pub(crate) async fn pipe_stdio<S>(stream: S) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (read, write) = tokio::io::split(stream);
    // Named pipes have no true half-close (E4 trap; K2 verifies), so the
    // Windows bridge keeps the write side open and drains instead.
    #[cfg(windows)]
    let half_close = HalfClose::KeepOpen;
    #[cfg(not(windows))]
    let half_close = HalfClose::ShutdownWrite;
    relay_stdio(
        tokio::io::stdin(),
        tokio::io::stdout(),
        read,
        write,
        half_close,
    )
    .await
}

/// The relay core, generic over all four ends so tests drive it over
/// duplex pairs. Upload errors abort the download; after a clean
/// upload EOF, download runs to host EOF or `DRAIN_LIMIT`.
pub(crate) async fn relay_stdio<I, O, R, W>(
    input: I,
    output: O,
    stream_read: R,
    stream_write: W,
    half_close: HalfClose,
) -> io::Result<()>
where
    I: AsyncRead + Unpin,
    O: AsyncWrite + Unpin,
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut input = input;
    let mut output = output;
    let mut read = stream_read;
    let mut write = stream_write;
    let upload = async {
        let result = tokio::io::copy(&mut input, &mut write).await;
        if half_close == HalfClose::ShutdownWrite {
            drop(write.shutdown().await);
        }
        result
    };
    tokio::pin!(upload);
    let download = tokio::io::copy(&mut read, &mut output);
    tokio::pin!(download);
    let mut upload_done = false;
    let mut drain_deadline: Option<tokio::time::Instant> = None;
    loop {
        tokio::select! {
            result = &mut upload, if !upload_done => {
                upload_done = true;
                result?;
                drain_deadline = Some(tokio::time::Instant::now() + DRAIN_LIMIT);
            }
            result = &mut download => {
                return result.map(|_| ());
            }
            () = async {
                match drain_deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending().await,
                }
            }, if upload_done => {
                // Drain limit reached with the host still holding the
                // stream open; the caller drops the runtime.
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{duplex, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    use super::{relay_stdio, HalfClose};

    /// E4 drain: stdin EOFs right after the request; the host replies
    /// 200 ms later; the reply still reaches stdout (the old select!
    /// bridge exited on input EOF and lost it).
    #[tokio::test]
    async fn stdin_eof_still_delivers_the_reply() {
        let (client, host) = duplex(8192);
        let (client_read, client_write) = tokio::io::split(client);
        let (host_read, mut host_write) = tokio::io::split(host);
        let (stdin, mut stdin_write) = duplex(4096);
        let (mut stdout_read, stdout) = duplex(4096);
        let relay = tokio::spawn(relay_stdio(
            stdin,
            stdout,
            client_read,
            client_write,
            HalfClose::ShutdownWrite,
        ));
        stdin_write
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n")
            .await
            .expect("write request");
        stdin_write.shutdown().await.expect("stdin eof");
        // Host reads the request, waits, replies, then closes.
        let mut host_read = BufReader::new(host_read);
        let mut line = String::new();
        host_read.read_line(&mut line).await.expect("read request");
        assert!(line.contains("initialize"), "host got the request: {line}");
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        host_write
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\n")
            .await
            .expect("write reply");
        host_write.shutdown().await.expect("host close");
        let mut captured = String::new();
        stdout_read
            .read_to_string(&mut captured)
            .await
            .expect("read stdout");
        assert!(
            captured.contains("\"result\""),
            "reply survived stdin EOF: {captured}"
        );
        let relay_result = relay.await.expect("relay task");
        assert!(relay_result.is_ok(), "relay clean: {relay_result:?}");
    }
}
