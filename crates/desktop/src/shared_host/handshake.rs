//! Versioned connection handshake (E3): one JSON line each way before
//! any MCP byte moves. Pure over `AsyncBufRead`/`AsyncWrite` so both
//! transports share it and tests drive it over `tokio::io::duplex`.
//!
//! Wire shape (one line, at most 4 KiB, 5-second reads):
//! - host → client: `{"lotus":2,"instance":"…","pid":N,"state":"ready","policy":"<hex>"}`
//! - client → host: `{"intent":"bridge","policy":"<hex>"}`,
//!   `{"intent":"activate"}` or `{"intent":"probe"}`
//! - replies: `{"ok":true}` or `{"error":"incompatible","detail":"…"}`
//!
//! The bridge intent carries only the digest. A refused bridge names the
//! first differing setting from the host policy it read from the state
//! file, in `check_compatible`'s words.

use std::fmt;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

use super::request_policy::{check_compatible, Blocked, PolicyDigest, RequestPolicy};
use super::state_document::{current_instance, InstanceId, StateDocument};
use super::{HANDSHAKE_VERSION, STATE_VERSION};

/// Longest accepted handshake line.
pub(crate) const MAX_LINE: usize = 4 * 1024;
/// Read/write bound for one handshake exchange.
pub(crate) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// One handshake failure. `Restarted` is the bridge's cue that the host
/// it connected to is not the instance its state file named.
#[derive(Debug)]
pub(crate) enum HandshakeError {
    Io(io::Error),
    Timeout,
    TooLong,
    Malformed(String),
    Incompatible(String),
    Restarted,
}

impl fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::Timeout => f.write_str("handshake timed out"),
            Self::TooLong => f.write_str("handshake line exceeds 4 KiB"),
            Self::Malformed(detail) => write!(f, "malformed handshake: {detail}"),
            Self::Incompatible(detail) => f.write_str(detail),
            Self::Restarted => f.write_str("host instance changed during connect"),
        }
    }
}

impl std::error::Error for HandshakeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<HandshakeError> for io::Error {
    fn from(error: HandshakeError) -> Self {
        match error {
            HandshakeError::Io(inner) => inner,
            HandshakeError::Incompatible(detail) => {
                io::Error::new(io::ErrorKind::InvalidInput, detail)
            }
            other => io::Error::other(other.to_string()),
        }
    }
}

/// The host's opening line: protocol version, instance identity, and
/// the policy digest a bridge must match.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Hello {
    pub(crate) lotus: u32,
    pub(crate) instance: InstanceId,
    pub(crate) pid: u32,
    pub(crate) state: String,
    pub(crate) policy: PolicyDigest,
}

impl Hello {
    #[must_use]
    pub(crate) fn ready(policy: &RequestPolicy) -> Self {
        Self {
            lotus: HANDSHAKE_VERSION,
            instance: current_instance(),
            pid: std::process::id(),
            state: "ready".to_string(),
            policy: policy.digest(),
        }
    }
}

/// What a client asks for. `Bridge` carries the digest of the request
/// policy; the host compares it with its own policy's digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Intent {
    Bridge { digest: PolicyDigest },
    Activate,
    Probe,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reply {
    Ok,
    Incompatible(String),
}

/// What the host decided for one connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostOutcome {
    /// Policy matched: hand the stream to the MCP server.
    Bridge,
    /// Intent handled (activate/probe); close the connection.
    Done,
}

#[derive(Debug, Serialize, Deserialize)]
struct IntentWire {
    intent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    policy: Option<PolicyDigest>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ReplyWire {
    #[serde(default)]
    ok: Option<bool>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    detail: Option<String>,
}

async fn read_line<R: AsyncBufRead + Unpin>(reader: &mut R) -> Result<String, HandshakeError> {
    // fill_buf/consume loop so the 4 KiB cap bites mid-line, not only
    // once a newline (or EOF) finally arrives.
    let read = tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
        let mut buf: Vec<u8> = Vec::new();
        loop {
            let (take, newline) = {
                let available = reader.fill_buf().await.map_err(HandshakeError::Io)?;
                if available.is_empty() {
                    return Err(HandshakeError::Malformed(
                        "eof before handshake line".into(),
                    ));
                }
                let take = available
                    .iter()
                    .position(|byte| *byte == b'\n')
                    .map_or(available.len(), |index| index + 1);
                buf.extend_from_slice(&available[..take]);
                (take, available[take - 1] == b'\n')
            };
            reader.consume(take);
            if buf.len() > MAX_LINE {
                return Err(HandshakeError::TooLong);
            }
            if newline {
                break;
            }
        }
        let text =
            String::from_utf8(buf).map_err(|error| HandshakeError::Malformed(error.to_string()))?;
        Ok::<String, HandshakeError>(text.trim_end_matches(['\r', '\n']).to_string())
    });
    match read.await {
        Ok(result) => result,
        Err(_) => Err(HandshakeError::Timeout),
    }
}

async fn write_line<W: AsyncWrite + Unpin>(
    writer: &mut W,
    line: &str,
) -> Result<(), HandshakeError> {
    let mut bytes = line.as_bytes().to_vec();
    bytes.push(b'\n');
    match tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
        writer.write_all(&bytes).await?;
        writer.flush().await
    })
    .await
    {
        Ok(result) => Ok(result.map_err(HandshakeError::Io)?),
        Err(_) => Err(HandshakeError::Timeout),
    }
}

fn parse<T: serde::de::DeserializeOwned>(line: &str, what: &str) -> Result<T, HandshakeError> {
    serde_json::from_str(line)
        .map_err(|error| HandshakeError::Malformed(format!("{what}: {error}")))
}

/// Write the host hello.
pub(crate) async fn write_hello<W: AsyncWrite + Unpin>(
    writer: &mut W,
    hello: &Hello,
) -> Result<(), HandshakeError> {
    let line = serde_json::to_string(hello).expect("Hello is a plain serde struct");
    write_line(writer, &line).await
}

/// Read and validate the host hello (protocol version must match).
pub(crate) async fn read_hello<R: AsyncBufRead + Unpin>(
    reader: &mut R,
) -> Result<Hello, HandshakeError> {
    let hello: Hello = parse(&read_line(reader).await?, "hello")?;
    if hello.lotus != HANDSHAKE_VERSION {
        return Err(HandshakeError::Malformed(format!(
            "host speaks handshake v{}, this bridge speaks v{HANDSHAKE_VERSION}",
            hello.lotus
        )));
    }
    Ok(hello)
}

/// Write a client intent.
pub(crate) async fn write_intent<W: AsyncWrite + Unpin>(
    writer: &mut W,
    intent: &Intent,
) -> Result<(), HandshakeError> {
    let wire = match intent {
        Intent::Bridge { digest } => IntentWire {
            intent: "bridge".to_string(),
            policy: Some(*digest),
        },
        Intent::Activate => IntentWire {
            intent: "activate".to_string(),
            policy: None,
        },
        Intent::Probe => IntentWire {
            intent: "probe".to_string(),
            policy: None,
        },
    };
    let line = serde_json::to_string(&wire).expect("BridgeIntent is a plain serde struct");
    write_line(writer, &line).await
}

/// Read a client intent.
pub(crate) async fn read_intent<R: AsyncBufRead + Unpin>(
    reader: &mut R,
) -> Result<Intent, HandshakeError> {
    let wire: IntentWire = parse(&read_line(reader).await?, "intent")?;
    match wire.intent.as_str() {
        "bridge" => {
            let digest = wire.policy.ok_or_else(|| {
                HandshakeError::Malformed("bridge intent without a policy digest".into())
            })?;
            Ok(Intent::Bridge { digest })
        }
        "activate" => Ok(Intent::Activate),
        "probe" => Ok(Intent::Probe),
        other => Err(HandshakeError::Malformed(format!(
            "unknown intent {other:?}"
        ))),
    }
}

/// Write an ok reply.
pub(crate) async fn write_ok<W: AsyncWrite + Unpin>(writer: &mut W) -> Result<(), HandshakeError> {
    write_line(writer, "{\"ok\":true}").await
}

/// Write an incompatible reply naming the first differing setting.
pub(crate) async fn write_incompatible<W: AsyncWrite + Unpin>(
    writer: &mut W,
    detail: &str,
) -> Result<(), HandshakeError> {
    let line = serde_json::to_string(&ReplyWire {
        ok: None,
        error: Some("incompatible".to_string()),
        detail: Some(detail.to_string()),
    })
    .expect("HandshakeReply is a plain serde struct");
    write_line(writer, &line).await
}

/// Read a host reply to a bridge intent.
pub(crate) async fn read_reply<R: AsyncBufRead + Unpin>(
    reader: &mut R,
) -> Result<Reply, HandshakeError> {
    let wire: ReplyWire = parse(&read_line(reader).await?, "reply")?;
    if wire.ok == Some(true) {
        return Ok(Reply::Ok);
    }
    match (wire.error.as_deref(), wire.detail) {
        (Some("incompatible"), Some(detail)) => Ok(Reply::Incompatible(detail)),
        (Some(other), detail) => Err(HandshakeError::Malformed(format!(
            "host reply error {other:?}: {}",
            detail.unwrap_or_default()
        ))),
        _ => Err(HandshakeError::Malformed("reply without ok/error".into())),
    }
}

/// The first differing setting between the host policy and a bridge's
/// request, in `check_compatible`'s words. The wire carries only the
/// digest, so the bridge enriches a refusal with this using the host
/// policy it read from the state file.
fn first_difference(
    host: &RequestPolicy,
    requested: &RequestPolicy,
    root: &Path,
) -> Option<String> {
    let document = StateDocument {
        version: STATE_VERSION,
        instance: current_instance(),
        pid: std::process::id(),
        state: super::state_document::HostState::Ready,
        error: None,
        storage_root: root.to_path_buf(),
        policy_digest: host.digest(),
        policy: host.clone(),
    };
    match check_compatible(&document, requested, root) {
        Err(Blocked::Incompatible(message)) => Some(message),
        _ => None,
    }
}

/// Host side of one connection: write hello, read intent, decide.
/// `Bridge` means the caller hands the stream to the MCP server;
/// `Done` means an activate/probe was answered and the caller closes.
/// A refused bridge writes the incompatible reply and returns
/// `Err(Incompatible)` before any MCP byte is exchanged.
pub(crate) async fn host_handshake<S>(
    stream: &mut S,
    policy: &RequestPolicy,
    activation: &AtomicU64,
) -> Result<HostOutcome, HandshakeError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);
    write_hello(&mut write_half, &Hello::ready(policy)).await?;
    match read_intent(&mut reader).await? {
        Intent::Activate => {
            activation.fetch_add(1, Ordering::SeqCst);
            write_ok(&mut write_half).await?;
            Ok(HostOutcome::Done)
        }
        Intent::Probe => {
            write_ok(&mut write_half).await?;
            Ok(HostOutcome::Done)
        }
        Intent::Bridge { digest } => {
            if digest != policy.digest() {
                let detail = format!(
                    "host policy {} differs from bridge policy {digest}",
                    policy.digest()
                );
                write_incompatible(&mut write_half, &detail).await?;
                Err(HandshakeError::Incompatible(detail))
            } else {
                write_ok(&mut write_half).await?;
                Ok(HostOutcome::Bridge)
            }
        }
    }
}

/// Client side of the bridge exchange: read the hello, verify it names
/// the instance in the state file just read (`Restarted` when the host
/// changed under us), send the bridge intent, and require an ok reply.
/// Returns the split halves ready for `pipe_stdio`.
pub(crate) async fn client_bridge<'a, S>(
    stream: &'a mut S,
    policy: &RequestPolicy,
    root: &Path,
) -> Result<
    (
        tokio::io::ReadHalf<&'a mut S>,
        tokio::io::WriteHalf<&'a mut S>,
    ),
    HandshakeError,
>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);
    let hello = read_hello(&mut reader).await?;
    let document = match super::state_document::live_state(root) {
        Some(document) if document.instance == hello.instance => document,
        _ => return Err(HandshakeError::Restarted),
    };
    write_intent(
        &mut write_half,
        &Intent::Bridge {
            digest: policy.digest(),
        },
    )
    .await?;
    // The reply arrives on the buffered reader; anything already read
    // past the hello line stays queued there for the copy loop by
    // handing the BufReader's buffer to the split half's caller via
    // the reader itself when it wraps the half. The host sends nothing
    // between hello and reply, so the buffer holds at most the reply.
    match read_reply(&mut reader).await? {
        Reply::Ok => {}
        Reply::Incompatible(detail) => {
            // The wire carries only the digest, so name the first
            // differing setting here from the host policy we just read.
            let detail = first_difference(&document.policy, policy, root).unwrap_or(detail);
            return Err(HandshakeError::Incompatible(detail));
        }
    }
    Ok((reader.into_inner(), write_half))
}

/// One-shot client exchange (probe/activate): read hello, send intent,
/// require the ok reply.
pub(crate) async fn client_exchange<S>(
    stream: &mut S,
    intent: &Intent,
) -> Result<(), HandshakeError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);
    read_hello(&mut reader).await?;
    write_intent(&mut write_half, intent).await?;
    match read_reply(&mut reader).await? {
        Reply::Ok => Ok(()),
        Reply::Incompatible(detail) => Err(HandshakeError::Incompatible(detail)),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU64;

    use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt};

    use super::{
        client_bridge, client_exchange, host_handshake, read_hello, read_intent, read_reply,
        write_hello, write_intent, write_ok, HandshakeError, Hello, HostOutcome, Intent, Reply,
    };
    use crate::shared_host::request_policy::{BackendKind, PolicyDigest, RequestPolicy};
    use crate::shared_host::state_document::write_state;
    use lotus_session::supervisor::HostConfig;

    fn policy(control: bool) -> RequestPolicy {
        let mut policy = RequestPolicy::of(
            &HostConfig::new("/packages/runtimes/citnlo/ctr-worker", "/tmp/lotus-hs-test"),
            BackendKind::Citnlo,
        );
        policy.allow_control = control;
        policy
    }

    #[tokio::test]
    async fn hello_and_intents_round_trip() {
        let (client, host) = duplex(4096);
        let (client_read, mut client) = tokio::io::split(client);
        let mut client_read = tokio::io::BufReader::new(client_read);
        let (host_read, mut host) = tokio::io::split(host);
        let mut host_read = tokio::io::BufReader::new(host_read);
        let hello = Hello::ready(&policy(true));
        let expected_hello = hello.clone();
        let writer = tokio::spawn(async move {
            write_hello(&mut host, &hello).await.expect("write hello");
            let intent = read_intent(&mut host_read).await.expect("read intent");
            assert_eq!(
                intent,
                Intent::Bridge {
                    digest: policy(true).digest(),
                },
                "bridge intent round-trips"
            );
            write_ok(&mut host).await.expect("write ok");
        });
        let got = read_hello(&mut client_read).await.expect("read hello");
        assert_eq!(got, expected_hello, "hello round-trips");
        write_intent(
            &mut client,
            &Intent::Bridge {
                digest: policy(true).digest(),
            },
        )
        .await
        .expect("write intent");
        assert_eq!(
            read_reply(&mut client_read).await.expect("read reply"),
            Reply::Ok,
            "ok reply round-trips"
        );
        writer.await.expect("host task");
    }

    #[tokio::test]
    async fn malformed_and_oversized_lines_are_refused() {
        let (client, mut host) = duplex(8192);
        let (client_read, _) = tokio::io::split(client);
        let mut client = tokio::io::BufReader::new(client_read);
        host.write_all(b"not json\n").await.expect("write junk");
        let error = read_hello(&mut client).await.expect_err("junk refused");
        assert!(
            matches!(error, HandshakeError::Malformed(_)),
            "junk is malformed: {error:?}"
        );
        let (client, mut host) = duplex(8192);
        let (client_read, _) = tokio::io::split(client);
        let mut client = tokio::io::BufReader::new(client_read);
        let big = vec![b'x'; 5000];
        host.write_all(&big).await.expect("write big");
        let error = read_hello(&mut client).await.expect_err("oversize refused");
        assert!(
            matches!(error, HandshakeError::TooLong),
            "oversize is TooLong: {error:?}"
        );
    }

    #[tokio::test]
    async fn mismatched_bridge_policy_is_refused_before_serving() {
        // The host side refuses with the differing setting named, and
        // never reaches HostOutcome::Bridge (serve is never called).
        let (client, mut host) = duplex(8192);
        let (client_read, mut client) = tokio::io::split(client);
        let mut client_read = tokio::io::BufReader::new(client_read);
        let activation = AtomicU64::new(0);
        let host_policy = policy(false);
        let host_digest = host_policy.digest();
        let server =
            tokio::spawn(async move { host_handshake(&mut host, &host_policy, &activation).await });
        let hello = read_hello(&mut client_read).await.expect("hello");
        assert_eq!(hello.policy, host_digest, "hello carries digest");
        write_intent(
            &mut client,
            &Intent::Bridge {
                digest: policy(true).digest(),
            },
        )
        .await
        .expect("write intent");
        match read_reply(&mut client_read).await.expect("reply") {
            Reply::Incompatible(detail) => {
                assert!(
                    detail.contains("differs from bridge policy"),
                    "the host names both digests: {detail}"
                );
            }
            other => panic!("expected incompatible, got {other:?}"),
        }
        let outcome = server.await.expect("host task");
        assert!(
            matches!(outcome, Err(HandshakeError::Incompatible(_))),
            "host refused before Bridge outcome: {outcome:?}"
        );
    }

    #[tokio::test]
    async fn a_refused_bridge_names_the_first_differing_setting() {
        // The host sends only a digest refusal; the bridge names the
        // setting from the host policy in the state file.
        let root = std::env::temp_dir().join(format!("lotus-hs-named-{}", std::process::id()));
        std::fs::create_dir_all(&root).expect("root");
        let mut host_policy = RequestPolicy::of(
            &HostConfig::new("/packages/runtimes/citnlo/ctr-worker", &root),
            BackendKind::Citnlo,
        );
        host_policy.allow_control = false;
        let mut bridge_policy = host_policy.clone();
        bridge_policy.allow_control = true;
        write_state(
            &root,
            &host_policy,
            crate::shared_host::HostState::Ready,
            None,
        )
        .expect("write state");
        let (mut client, mut host) = duplex(8192);
        let activation = AtomicU64::new(0);
        let server_policy = host_policy.clone();
        let server =
            tokio::spawn(
                async move { host_handshake(&mut host, &server_policy, &activation).await },
            );
        let error = client_bridge(&mut client, &bridge_policy, &root)
            .await
            .expect_err("a differing policy is refused");
        match error {
            HandshakeError::Incompatible(detail) => assert!(
                detail.contains("allow_control"),
                "the bridge names the differing setting: {detail}"
            ),
            other => panic!("expected incompatible, got {other:?}"),
        }
        drop(server.await.expect("host task"));
        crate::cleanup::remove_dir_if_present(root).expect("remove the test directory");
    }

    #[tokio::test]
    async fn activate_and_probe_are_answered_and_counted() {
        let activation = std::sync::Arc::new(AtomicU64::new(0));
        for intent in [Intent::Activate, Intent::Activate, Intent::Probe] {
            let (client, mut host) = duplex(4096);
            let (client_read, mut client) = tokio::io::split(client);
            let mut client_read = tokio::io::BufReader::new(client_read);
            let counter = activation.clone();
            let server =
                tokio::spawn(
                    async move { host_handshake(&mut host, &policy(true), &counter).await },
                );
            read_hello(&mut client_read).await.expect("hello");
            let expected = intent.clone();
            write_intent(&mut client, &intent)
                .await
                .expect("write intent");
            assert_eq!(
                read_reply(&mut client_read).await.expect("reply"),
                Reply::Ok,
                "{expected:?} answered ok"
            );
            assert!(
                matches!(server.await.expect("host task"), Ok(HostOutcome::Done)),
                "{expected:?} handled and closed"
            );
        }
        assert_eq!(
            activation.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "two activates counted, probe is not"
        );
    }

    #[tokio::test]
    async fn client_exchange_probe_round_trips() {
        let (mut client, mut host) = duplex(4096);
        let counter = AtomicU64::new(0);
        let server =
            tokio::spawn(async move { host_handshake(&mut host, &policy(true), &counter).await });
        client_exchange(&mut client, &Intent::Probe)
            .await
            .expect("probe exchange");
        assert!(
            matches!(server.await.expect("host task"), Ok(HostOutcome::Done)),
            "probe handled"
        );
    }

    #[tokio::test]
    async fn bridge_exchange_requires_the_state_file_instance() {
        // No state file at the root: the hello cannot match, so the
        // bridge reports Restarted instead of piping bytes.
        let (mut client, mut host) = duplex(4096);
        let root = std::path::Path::new("/tmp/lotus-hs-no-such-root-xyz");
        let server = tokio::spawn(async move {
            write_hello(&mut host, &Hello::ready(&policy(true)))
                .await
                .expect("hello");
            let mut buf = [0u8; 1];
            drop(host.read(&mut buf).await);
        });
        let error = client_bridge(&mut client, &policy(true), root)
            .await
            .expect_err("no matching instance");
        assert!(
            matches!(error, HandshakeError::Restarted),
            "instance mismatch is Restarted: {error:?}"
        );
        drop(server);
    }

    #[test]
    fn digest_parses_round_trip() {
        let digest: PolicyDigest = policy(true).digest();
        assert_eq!(
            digest.to_string().parse::<PolicyDigest>(),
            Ok(digest),
            "digest hex round-trips"
        );
        assert!("zz".parse::<PolicyDigest>().is_err(), "junk digest refused");
    }
}
