//! One RSP connection: the accept loop, packet dispatch to the shared
//! debug lease, and cleanup on disconnect.

use std::collections::BTreeMap;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use lotus_protocol::debug::BreakpointKind;
use lotus_protocol::debug::DebugCommand;
use lotus_protocol::envelope::SessionUuid;
use lotus_session::supervisor::release_debug_lease_at;
use lotus_session::supervisor::subscribe;
use serde_json::Value;
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;
use tokio::net::TcpStream;

use super::packet::{
    bad, disconnected, escape_xml, hex, number, pair, read_packet, stop_reply, unhex, write_packet,
};
use super::server::Lifetime;
use super::target::{register_bytes, register_range, target_xml};

pub(super) async fn listen(
    listener: TcpListener,
    mut lifetime: Lifetime,
    leased: Arc<AtomicBool>,
) -> io::Result<()> {
    loop {
        let (socket, _) = tokio::select! {
            biased;
            _ = lifetime.ended() => return Ok(()),
            accepted = listener.accept() => accepted?,
        };
        let owner = format!("gdb:{}", SessionUuid::generate());
        if lifetime
            .debug(
                DebugCommand::LeaseAcquire {
                    owner: owner.clone(),
                },
                &owner,
            )
            .await
            .is_err()
        {
            continue;
        }
        leased.store(true, Ordering::Release);
        let mut connection = Connection {
            socket,
            lifetime: lifetime.clone(),
            owner,
            no_ack: false,
            thread: None,
            core: 0,
            breakpoints: BTreeMap::new(),
            last_stop: "S05".into(),
        };
        let detach = connection.serve().await.ok().flatten();
        let cleanup = connection.cleanup(detach.is_some()).await;
        leased.store(false, Ordering::Release);
        let written = match &detach {
            Some(reply) => {
                connection
                    .write(if cleanup.is_ok() { reply } else { b"E01" })
                    .await
            }
            None => Ok(()),
        };
        cleanup.and(written)?;
    }
}

/// One GDB breakpoint as the protocol states it: kind, address and byte length.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct BreakpointKey {
    kind: u32,
    address: u32,
    length: u32,
}

struct Connection {
    socket: TcpStream,
    lifetime: Lifetime,
    owner: String,
    no_ack: bool,
    thread: Option<u32>,
    core: u32,
    breakpoints: BTreeMap<BreakpointKey, u64>,
    last_stop: String,
}

impl Connection {
    async fn cleanup(&mut self, resume: bool) -> io::Result<()> {
        let mut result = Ok(());
        if self.lifetime.current() {
            result = self.debug(DebugCommand::Pause).await.map(|_| ());
            for id in self.breakpoints.values().copied() {
                result = result.and(
                    self.debug(DebugCommand::BreakpointRemove { id })
                        .await
                        .map(|_| ()),
                );
            }
            result = result.and(
                self.debug(DebugCommand::HioForward { enabled: false })
                    .await
                    .map(|_| ()),
            );
            if resume {
                result = result.and(self.debug(DebugCommand::Continue).await.map(|_| ()));
            }
        }
        let released = release_debug_lease_at(
            self.lifetime.host.session_registry(),
            &self.lifetime.binding.session,
            self.lifetime.binding.created_unix_ms,
            &self.owner,
        )
        .await;
        if self.lifetime.current() {
            result.and(released)
        } else {
            Ok(())
        }
    }

    async fn debug(&self, command: DebugCommand) -> io::Result<Value> {
        self.lifetime.debug(command, &self.owner).await
    }

    // Only interrupt network/event waits. Dropping an issued worker exchange
    // can leave replies queued in IPC ahead of the next command.
    async fn read(&mut self) -> io::Result<Vec<u8>> {
        if !self.lifetime.current() {
            return Err(disconnected());
        }
        tokio::select! {
            biased;
            _ = self.lifetime.ended() => Err(disconnected()),
            packet = read_packet(&mut self.socket, self.no_ack) => packet,
        }
    }

    async fn write(&mut self, reply: &[u8]) -> io::Result<()> {
        if !self.lifetime.current() {
            return Err(disconnected());
        }
        tokio::select! {
            biased;
            _ = self.lifetime.ended() => Err(disconnected()),
            sent = write_packet(&mut self.socket, reply) => sent,
        }
    }

    async fn serve(&mut self) -> io::Result<Option<Vec<u8>>> {
        self.debug(DebugCommand::Pause).await?;
        self.debug(DebugCommand::HioForward { enabled: true })
            .await?;
        loop {
            let packet = self.read().await?;
            let detach = packet == b"DebugCommand" || packet.starts_with(b"DebugCommand;");
            let kill = packet == b"k" || packet.starts_with(b"vKill;");
            let reply = self
                .handle(&packet)
                .await
                .unwrap_or_else(|_| b"E01".to_vec());
            if kill {
                let stopped = self.debug(DebugCommand::Stop).await;
                if packet.starts_with(b"vKill;") {
                    let reply = if stopped.is_ok() {
                        reply.as_slice()
                    } else {
                        b"E01"
                    };
                    tokio::time::timeout(
                        std::time::Duration::from_secs(1),
                        write_packet(&mut self.socket, reply),
                    )
                    .await??;
                }
                return Ok(None);
            }
            if detach {
                return Ok(Some(reply));
            }
            self.write(&reply).await?;
            if packet == b"QStartNoAckMode" {
                self.no_ack = true;
            }
        }
    }
    async fn handle(&mut self, packet: &[u8]) -> io::Result<Vec<u8>> {
        // Binary X packets must be handled before interpreting UTF-8.
        if packet.first() == Some(&b'X') {
            return self.write_binary(packet).await;
        }
        let p = std::str::from_utf8(packet).map_err(|_| bad())?;
        if let Some(reply) = self.handle_identity(p).await? {
            return Ok(reply);
        }
        if let Some(reply) = self.handle_threads(p).await? {
            return Ok(reply);
        }
        if p.starts_with("qXfer:") {
            return self.transfer(p).await;
        }
        if let Some(reply) = self.handle_read_registers(p).await? {
            return Ok(reply);
        }
        if let Some(reply) = self.handle_write_registers(p).await? {
            return Ok(reply);
        }
        if let Some(reply) = self.handle_memory(p).await? {
            return Ok(reply);
        }
        if let Some(reply) = self.handle_breakpoints(p).await? {
            return Ok(reply);
        }
        if let Some(reply) = self.handle_monitor(p).await? {
            return Ok(reply);
        }
        self.handle_execution(p).await
    }

    /// Binary `X` write-memory packets, handled before UTF-8 interpretation.
    async fn write_binary(&mut self, packet: &[u8]) -> io::Result<Vec<u8>> {
        let split = packet.iter().position(|b| *b == b':').ok_or_else(bad)?;
        let (address, length) = pair(
            std::str::from_utf8(&packet[1..split]).map_err(|_| bad())?,
            ',',
        )?;
        if packet.len() - split - 1 != length as usize {
            return Err(bad());
        }
        if length == 0 {
            return Ok(b"OK".to_vec());
        }
        self.debug(DebugCommand::WriteMemory {
            address,
            bytes: packet[split + 1..].to_vec(),
        })
        .await?;
        Ok(b"OK".to_vec())
    }

    async fn handle_identity(&mut self, p: &str) -> io::Result<Option<Vec<u8>>> {
        let out: String = if p.starts_with("qSupported") {
            "PacketSize=4000;QStartNoAckMode+;qXfer:features:read+;qXfer:threads:read+;qXfer:osdata:read+;vContSupported+;swbreak+;hwbreak+;ReverseStep+;ReverseContinue+".into()
        } else if p == "QStartNoAckMode" || p == "!" {
            "OK".into()
        } else if p == "qAttached" {
            "1".into()
        } else {
            return Ok(None);
        };
        Ok(Some(out.into_bytes()))
    }

    async fn handle_threads(&mut self, p: &str) -> io::Result<Option<Vec<u8>>> {
        let out: String = if p == "qC" {
            let r = self
                .debug(DebugCommand::Registers { core: self.core })
                .await?;
            let mut id = self
                .thread
                .unwrap_or(r["thread"].as_u64().unwrap_or(0) as u32);
            if id == 0 {
                let threads = self.debug(DebugCommand::Threads).await?;
                id = threads["threads"]
                    .as_array()
                    .and_then(|ts| ts.first())
                    .and_then(|t| t["id"].as_u64())
                    .ok_or_else(bad)? as u32;
                self.thread = Some(id);
            }
            format!("QC{id:x}")
        } else if p == "?" {
            self.last_stop.clone()
        } else if p == "\u{3}" {
            self.debug(DebugCommand::Pause).await?;
            self.last_stop = "S02".into();
            self.last_stop.clone()
        } else if p == "qfThreadInfo" {
            let r = self.debug(DebugCommand::Threads).await?;
            format!(
                "m{}",
                r["threads"]
                    .as_array()
                    .ok_or_else(bad)?
                    .iter()
                    .filter_map(|t| t["id"].as_u64())
                    .map(|id| format!("{id:x}"))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        } else if p == "qsThreadInfo" {
            "l".into()
        } else if p.starts_with('H') || p.starts_with('T') {
            let text = if p.starts_with('H') {
                p.get(2..).ok_or_else(bad)?
            } else {
                &p[1..]
            };
            if text == "-1" || text == "0" {
                self.thread = None;
            } else {
                let id = number(text)?;
                let r = self.debug(DebugCommand::Threads).await?;
                let thread = r["threads"]
                    .as_array()
                    .ok_or_else(bad)?
                    .iter()
                    .find(|t| t["id"] == id)
                    .ok_or_else(bad)?;
                if p.starts_with('H') {
                    self.thread = Some(id);
                    self.core = thread["core"].as_u64().unwrap_or(0).min(3) as u32;
                }
            }
            "OK".into()
        } else {
            return Ok(None);
        };
        Ok(Some(out.into_bytes()))
    }

    async fn handle_read_registers(&mut self, p: &str) -> io::Result<Option<Vec<u8>>> {
        let out: String = if p == "g" || p.starts_with('p') {
            let r = self
                .debug(match self.thread {
                    Some(thread) => DebugCommand::ThreadRegisters { thread },
                    None => DebugCommand::Registers { core: self.core },
                })
                .await?;
            let registers = register_bytes(&r)?;
            if p == "g" {
                hex(&registers)
            } else {
                let (start, length) = register_range(number(&p[1..])?)?;
                hex(&registers[start..start + length])
            }
        } else {
            return Ok(None);
        };
        Ok(Some(out.into_bytes()))
    }

    async fn handle_write_registers(&mut self, p: &str) -> io::Result<Option<Vec<u8>>> {
        let out: String = if p.starts_with('G') || p.starts_with('P') {
            let mut writes = Vec::new();
            if let Some(text) = p.strip_prefix('G') {
                let bytes = unhex(text)?;
                if bytes.len() != 332 {
                    return Err(bad());
                }
                for i in 0..51 {
                    let (offset, length) = register_range(i)?;
                    writes.push((i, bytes[offset..offset + length].to_vec()));
                }
            } else {
                let (index, bytes) = p[1..].split_once('=').ok_or_else(bad)?;
                let index = number(index)?;
                let bytes = unhex(bytes)?;
                if bytes.len() != register_range(index)?.1 {
                    return Err(bad());
                }
                writes.push((index, bytes));
            }
            for (reg, bytes) in writes {
                let index = if reg < 17 {
                    reg
                } else if reg < 49 {
                    17 + (reg - 17) * 2
                } else {
                    81 + reg - 49
                };
                for (i, value) in bytes.as_chunks::<4>().0.iter().enumerate() {
                    let value = u32::from_le_bytes(*value);
                    self.debug(match self.thread {
                        Some(thread) => DebugCommand::WriteThreadRegister {
                            thread,
                            register: index + i as u32,
                            value,
                        },
                        None => DebugCommand::WriteRegister {
                            core: self.core,
                            register: index + i as u32,
                            value,
                        },
                    })
                    .await?;
                }
            }
            "OK".into()
        } else {
            return Ok(None);
        };
        Ok(Some(out.into_bytes()))
    }

    async fn handle_memory(&mut self, p: &str) -> io::Result<Option<Vec<u8>>> {
        let out: String = if let Some(text) = p.strip_prefix('m') {
            let (address, length) = pair(text, ',')?;
            let r = self
                .debug(DebugCommand::ReadMemory { address, length })
                .await?;
            let bytes: Vec<u8> =
                serde_json::from_value(r["bytes"].clone()).map_err(io::Error::other)?;
            hex(&bytes)
        } else if let Some(text) = p.strip_prefix('M') {
            let (range, bytes) = text.split_once(':').ok_or_else(bad)?;
            let (address, length) = pair(range, ',')?;
            let bytes = unhex(bytes)?;
            if length as usize != bytes.len() {
                return Err(bad());
            }
            self.debug(DebugCommand::WriteMemory { address, bytes })
                .await?;
            "OK".into()
        } else {
            return Ok(None);
        };
        Ok(Some(out.into_bytes()))
    }

    async fn handle_breakpoints(&mut self, p: &str) -> io::Result<Option<Vec<u8>>> {
        let out: String = if p.starts_with('Z') || p.starts_with('z') {
            let mut parts = p[1..].split(',');
            let kind = number(parts.next().ok_or_else(bad)?)?;
            let address = number(parts.next().ok_or_else(bad)?)?;
            let length = number(parts.next().ok_or_else(bad)?)?;
            if parts.next().is_some() {
                return Err(bad());
            }
            let key = BreakpointKey {
                kind,
                address,
                length,
            };
            let bp = match kind {
                0 | 1 => BreakpointKind::Execute,
                2 => BreakpointKind::Write,
                3 => BreakpointKind::Read,
                4 => BreakpointKind::Access,
                _ => return Ok(Some(Vec::new())),
            };
            if p.starts_with('Z') {
                if !self.breakpoints.contains_key(&key) {
                    let r = self
                        .debug(DebugCommand::BreakpointSet {
                            address,
                            kind: bp,
                            length,
                        })
                        .await?;
                    self.breakpoints
                        .insert(key, r["id"].as_u64().ok_or_else(bad)?);
                }
            } else if let Some(id) = self.breakpoints.remove(&key) {
                self.debug(DebugCommand::BreakpointRemove { id }).await?;
            }
            "OK".into()
        } else {
            return Ok(None);
        };
        Ok(Some(out.into_bytes()))
    }

    async fn handle_monitor(&mut self, p: &str) -> io::Result<Option<Vec<u8>>> {
        let out: String = if let Some(encoded) = p.strip_prefix("qRcmd,") {
            let bytes = unhex(encoded)?;
            let command = std::str::from_utf8(&bytes).map_err(|_| bad())?;
            let result = match command {
                "rewind on" => {
                    self.debug(DebugCommand::RewindConfigure {
                        enabled: true,
                        capacity: 64,
                        budget_mib: 128,
                        interval_frames: None,
                        compression_level: None,
                        compression_queue: None,
                    })
                    .await?
                }
                "rewind off" => {
                    self.debug(DebugCommand::RewindConfigure {
                        enabled: false,
                        capacity: 64,
                        budget_mib: 128,
                        interval_frames: None,
                        compression_level: None,
                        compression_queue: None,
                    })
                    .await?
                }
                "rewind status" => self.debug(DebugCommand::RewindStatus).await?,
                _ => return Err(bad()),
            };
            self.write(format!("O{}", hex(format!("{result}\n").as_bytes())).as_bytes())
                .await?;
            "OK".into()
        } else {
            return Ok(None);
        };
        Ok(Some(out.into_bytes()))
    }

    async fn handle_execution(&mut self, p: &str) -> io::Result<Vec<u8>> {
        let out: String = if p == "bs" {
            let result = self
                .debug(DebugCommand::ReverseStep { core: self.core })
                .await?;
            self.last_stop = stop_reply(&result["stop"]);
            self.last_stop.clone()
        } else if p == "bc" {
            let events = self.subscribe().await?;
            let result = self.debug(DebugCommand::ReverseContinue).await?;
            if result["resume_requested"] == true {
                return self.wait_for_stop(events).await;
            }
            self.last_stop = stop_reply(&result["stop"]);
            self.last_stop.clone()
        } else if p == "vCont?" {
            "vCont;c;C;s;S;t".into()
        } else if p == "s" || p.starts_with("vCont;s") || p.starts_with("vCont;S") {
            self.select_action_thread(p).await?;
            let r = self
                .debug(DebugCommand::Step {
                    core: self.core,
                    count: 1,
                })
                .await?;
            self.last_stop = stop_reply(&r["stop"]);
            self.last_stop.clone()
        } else if p == "c" || p.starts_with("vCont;c") || p.starts_with("vCont;C") {
            self.select_action_thread(p).await?;
            return self.continue_until_stop().await;
        } else if p.starts_with('s') || p.starts_with('c') {
            self.debug(DebugCommand::WriteRegister {
                core: self.core,
                register: 15,
                value: number(&p[1..])?,
            })
            .await?;
            if p.starts_with('s') {
                let r = self
                    .debug(DebugCommand::Step {
                        core: self.core,
                        count: 1,
                    })
                    .await?;
                self.last_stop = stop_reply(&r["stop"]);
                self.last_stop.clone()
            } else {
                return self.continue_until_stop().await;
            }
        } else if p.starts_with("vCont;t") {
            self.debug(DebugCommand::Pause).await?;
            self.last_stop.clone()
        } else if p == "DebugCommand" || p.starts_with("DebugCommand;") {
            let ids: Vec<_> = self.breakpoints.values().copied().collect();
            for id in ids {
                self.debug(DebugCommand::BreakpointRemove { id }).await?;
            }
            self.breakpoints.clear();
            "OK".into()
        } else if p == "k" || p.starts_with("vKill;") {
            "OK".into()
        } else {
            String::new()
        };
        Ok(out.into_bytes())
    }

    async fn select_action_thread(&mut self, p: &str) -> io::Result<()> {
        if let Some((_, id)) = p.split_once(':') {
            let id = number(id.split(';').next().ok_or_else(bad)?)?;
            let r = self.debug(DebugCommand::Threads).await?;
            let thread = r["threads"]
                .as_array()
                .ok_or_else(bad)?
                .iter()
                .find(|t| t["id"] == id)
                .ok_or_else(bad)?;
            self.core = thread["core"].as_u64().ok_or_else(bad)? as u32;
            self.thread = Some(id);
        }
        if let Some(thread) = self.thread {
            let r = self
                .debug(DebugCommand::Registers { core: self.core })
                .await?;
            if (p == "s" || p.starts_with("vCont;s") || p.starts_with("vCont;S"))
                && r["thread"]
                    .as_u64()
                    .is_some_and(|id| id != 0 && id != u64::from(thread))
            {
                return Err(io::Error::other(
                    "selected thread is not scheduled on this core",
                ));
            }
        }
        Ok(())
    }
    async fn continue_until_stop(&mut self) -> io::Result<Vec<u8>> {
        let events = self.subscribe().await?;
        self.debug(DebugCommand::Continue).await?;
        self.wait_for_stop(events).await
    }

    async fn subscribe(&self) -> io::Result<tokio::sync::broadcast::Receiver<Value>> {
        subscribe(
            self.lifetime.host.session_registry(),
            &self.lifetime.binding.session,
        )
        .await
    }

    async fn wait_for_stop(
        &mut self,
        mut events: tokio::sync::broadcast::Receiver<Value>,
    ) -> io::Result<Vec<u8>> {
        loop {
            tokio::select! {
                biased;
                _ = self.lifetime.ended() => return Err(disconnected()),
                event = events.recv() => {
                    let event = match event {
                        Ok(event) => event,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            let status=self.debug(DebugCommand::Status).await?;
                            if status["state"]!="paused" || !status["stop"].is_object() { continue; }
                            let mut stop=status["stop"].clone();stop["kind"]="stopped".into();
                            serde_json::json!({"data":stop})
                        },
                        Err(error) => return Err(io::Error::other(error)),
                    };
                    if event["data"]["kind"] != "stopped" { continue; }
                    let stop = &event["data"];
                    if stop["reason"] == "frame" { continue; }
                    if stop["reason"] == "hio" {
                        self.write(stop["packet"].as_str().ok_or_else(bad)?.as_bytes()).await?;
                        loop {
                            let request = self.read().await?;
                            if request.first() == Some(&b'F') {
                                let s = std::str::from_utf8(&request[1..]).map_err(|_| bad())?;
                                let mut fields = s.split(',');
                                let result = fields.next().ok_or_else(bad)?;
                                let value = if let Some(v) = result.strip_prefix('-') { -(i64::from_str_radix(v,16).map_err(|_| bad())?) } else { i64::from_str_radix(result,16).map_err(|_| bad())? };
                                let errno = fields.next().map(number).transpose()?.unwrap_or(0);
                                self.debug(DebugCommand::HioReply { value, errno, interrupted: fields.next() == Some("C") }).await?;
                                break;
                            }
                            let reply = Box::pin(self.handle(&request)).await.unwrap_or_else(|_| b"E01".to_vec());
                            self.write(&reply).await?;
                        }
                        self.debug(DebugCommand::Continue).await?;
                        continue;
                    }
                    self.last_stop = stop_reply(stop);
                    return Ok(self.last_stop.as_bytes().to_vec());
                }
                byte = self.socket.read_u8() => {
                    match byte? { 3 => { self.debug(DebugCommand::Pause).await?; self.last_stop = "S02".into(); return Ok(b"S02".to_vec()); }, b'+'|b'-' => {}, _ => return Err(bad()) }
                }
            }
        }
    }
    async fn transfer(&self, p: &str) -> io::Result<Vec<u8>> {
        let fields: Vec<_> = p.split(':').collect();
        if fields.len() != 5 || fields[2] != "read" {
            return Ok(Vec::new());
        }
        let (offset, length) = pair(fields[4], ',')?;
        if length == 0 || length > 4096 {
            return Err(bad());
        }
        let document = match fields[1] {
            "features" if fields[3] == "target.xml" => target_xml(),
            "threads" => {
                let r = self.debug(DebugCommand::Threads).await?;
                let mut xml = String::from("<threads>");
                for t in r["threads"].as_array().ok_or_else(bad)? {
                    xml += &format!(
                        "<thread id=\"{:x}\" core=\"{}\" name=\"{}\"/>",
                        t["id"].as_u64().ok_or_else(bad)?,
                        t["core"],
                        escape_xml(t["name"].as_str().unwrap_or(""))
                    );
                }
                xml.push_str("</threads>");
                xml
            }
            "osdata" => {
                if fields[3].is_empty() {
                    "<osdata type=\"types\"><item><column name=\"Type\">processes</column><column name=\"Description\">Processes</column></item></osdata>".into()
                } else if fields[3] == "processes" {
                    let r = self.debug(DebugCommand::Processes).await?;
                    let mut xml = String::from("<osdata type=\"processes\">");
                    for t in r["processes"].as_array().ok_or_else(bad)? {
                        xml += &format!("<item><column name=\"pid\">{}</column><column name=\"command\">{}</column></item>", t["id"], escape_xml(t["name"].as_str().unwrap_or("")));
                    }
                    xml.push_str("</osdata>");
                    xml
                } else {
                    return Ok(Vec::new());
                }
            }
            _ => return Ok(Vec::new()),
        };
        let bytes = document.as_bytes();
        let start = (offset as usize).min(bytes.len());
        let end = start.saturating_add(length as usize).min(bytes.len());
        let mut reply = vec![if end == bytes.len() { b'l' } else { b'm' }];
        reply.extend_from_slice(&bytes[start..end]);
        Ok(reply)
    }
}
