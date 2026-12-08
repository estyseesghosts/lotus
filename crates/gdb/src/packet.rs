//! RSP packet codec: framing, checksum retry, hex and number parsing,
//! and the stop-reply mapping.

use std::io;

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

pub(super) const MAX_PACKET: usize = 16_384;

pub(super) fn stop_reply(stop: &Value) -> String {
    let mut packet = match stop["reason"].as_str().unwrap_or("") {
        "exception" => "T0b".into(),
        "manual" => "T02".into(),
        _ => String::from("T05"),
    };
    if let Some(thread) = stop["thread"].as_u64() {
        packet += &format!("thread:{thread:x};");
    }
    if stop["reason"] == "watchpoint" {
        let field = if stop["write"] == true {
            "watch"
        } else {
            "rwatch"
        };
        if let Some(address) = stop["address"].as_u64() {
            packet += &format!("{field}:{address:x};");
        }
    }
    packet
}

pub(super) fn number(s: &str) -> io::Result<u32> {
    u32::from_str_radix(s, 16).map_err(|_| bad())
}
pub(super) fn pair(s: &str, separator: char) -> io::Result<(u32, u32)> {
    let (a, b) = s.split_once(separator).ok_or_else(bad)?;
    Ok((number(a)?, number(b)?))
}
pub(super) fn bad() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid or unsupported RSP request",
    )
}
pub(super) fn disconnected() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotConnected,
        "GDB listener stopped or target changed",
    )
}
pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
pub(super) fn unhex(s: &str) -> io::Result<Vec<u8>> {
    if !s.is_ascii() || !s.len().is_multiple_of(2) || s.len() > 8192 {
        return Err(bad());
    }
    s.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| {
            u8::from_str_radix(std::str::from_utf8(b).map_err(|_| bad())?, 16).map_err(|_| bad())
        })
        .collect()
}
pub(super) fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub(super) async fn read_packet(socket: &mut TcpStream, no_ack: bool) -> io::Result<Vec<u8>> {
    loop {
        let start = socket.read_u8().await?;
        if start == 3 {
            return Ok(vec![3]);
        }
        if start != b'$' {
            continue;
        }
        let mut payload = Vec::new();
        let mut checksum = 0u8;
        let mut escaped = false;
        loop {
            let byte = socket.read_u8().await?;
            if byte == b'#' && !escaped {
                break;
            }
            checksum = checksum.wrapping_add(byte);
            if escaped {
                payload.push(byte ^ 0x20);
                escaped = false;
            } else if byte == b'}' {
                escaped = true;
            } else {
                payload.push(byte);
            }
            if payload.len() > MAX_PACKET {
                return Err(bad());
            }
        }
        let mut check = [0u8; 2];
        socket.read_exact(&mut check).await?;
        if unhex(std::str::from_utf8(&check).map_err(|_| bad())?)? != [checksum] {
            if !no_ack {
                socket.write_all(b"-").await?;
            }
            continue;
        }
        if !no_ack {
            socket.write_all(b"+").await?;
        }
        return Ok(payload);
    }
}
pub(super) async fn write_packet(socket: &mut TcpStream, payload: &[u8]) -> io::Result<()> {
    let mut packet = vec![b'$'];
    let mut checksum = 0u8;
    for &b in payload {
        if matches!(b, b'$' | b'#' | b'}' | b'*') {
            packet.push(b'}');
            packet.push(b ^ 0x20);
            checksum = checksum.wrapping_add(b'}').wrapping_add(b ^ 0x20);
        } else {
            packet.push(b);
            checksum = checksum.wrapping_add(b);
        }
    }
    packet.extend_from_slice(format!("#{checksum:02x}").as_bytes());
    socket.write_all(&packet).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn packets_escape_binary_and_retry_bad_checksum() {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let p = read_packet(&mut s, false).await.unwrap();
            assert_eq!(p, b"X:$#}*\x00");
            write_packet(&mut s, &p).await.unwrap();
        });
        let mut socket = TcpStream::connect(address).await.unwrap();
        socket.write_all(b"$bad#00").await.unwrap();
        assert_eq!(socket.read_u8().await.unwrap(), b'-');
        write_packet(&mut socket, b"X:$#}*\x00").await.unwrap();
        assert_eq!(socket.read_u8().await.unwrap(), b'+');
        assert_eq!(read_packet(&mut socket, true).await.unwrap(), b"X:$#}*\x00");
        task.await.unwrap();
    }
}
