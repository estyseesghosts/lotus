//! Shared native operations used by desktop, CLI and MCP.
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use lotus_protocol::control::{Method, Reply, Status};
use serde_json::Value;

use crate::controlled_worker::ControlledWorker;
use crate::{SessionState, WorkerSpec};

mod frame;
mod preview;
mod profile;

pub use frame::{Frame, FrameLease, InputState, ScreenRegion};

/// Owns one private native worker. Each command completes at an emulation safe point.
#[derive(Debug)]
pub struct NativeSession {
    worker: ControlledWorker,
    root: PathBuf,
    profile_hash: String,
    settings_values: BTreeMap<String, Value>,
    startup_defaults: BTreeMap<String, Value>,
    identity: Value,
    /// Set by [`Self::prefer_vulkan`]: a typed Vulkan failure at load falls back to software.
    vulkan_fallback_armed: bool,
    /// Worker-local movie setup that must survive a renderer fallback before boot.
    prepared_movie: Option<lotus_protocol::debug::DebugCommand>,
    /// Worker accepts `settings_set` (`debug_api` in its hello reply).
    settings_api: bool,
    /// Why this session runs on software after Vulkan was preferred.
    renderer_fallback: Option<String>,
    /// Worker executable, kept to replace the process on a Vulkan fallback.
    executable: PathBuf,
    /// Every setting applied through [`Self::apply_profile`], replayed on a replacement.
    applied: std::collections::BTreeMap<String, lotus_protocol::debug::SettingValue>,
    /// Optional control features the worker listed in its hello reply (lotus#42).
    features: std::collections::BTreeSet<String>,
    /// Worker serves `preview` from shared memory (`preview: shared_memory_v1` in hello).
    shared_preview: bool,
    /// The mapped ring, reopened whenever the worker reports a different section.
    preview_ring: Option<crate::preview_ring::Mapping>,
    /// Shared with the supervisor; follows the process across a Vulkan fallback replacement.
    kill: std::sync::Arc<std::sync::Mutex<crate::controlled_worker::KillSwitch>>,
    /// Frame count at which the current `run` pauses itself, from its reply.
    run_target: Option<u64>,
    /// Live preview counters for telemetry.
    preview_metrics: crate::telemetry::PreviewMetrics,
    breakpoint_configuration: BreakpointConfiguration,
    scan_generation: u64,
    scan_map: Option<(u64, Value)>,
    /// Content the worker loads on `load` and re-reads from disk on `reset`.
    content_path: Option<PathBuf>,
    /// [`content_identity`] of that file, taken right after each load or reset.
    content: Value,
}

/// Content files hashed for build identity; larger titles report their size only.
const CONTENT_HASH_LIMIT: u64 = 64 << 20;

/// SHA-256 and size of a content file, read after the worker loaded it.
async fn content_identity(path: PathBuf) -> Value {
    tokio::task::spawn_blocking(move || {
        use sha2::{Digest, Sha256};
        let size = fs::metadata(&path).map(|m| m.len()).ok();
        let sha256 = size
            .filter(|size| *size <= CONTENT_HASH_LIMIT)
            .and_then(|_| fs::read(&path).ok())
            .map(|bytes| format!("{:x}", Sha256::digest(bytes)));
        serde_json::json!({"bytes": size, "sha256": sha256,
            "hash_limit": CONTENT_HASH_LIMIT})
    })
    .await
    .unwrap_or(Value::Null)
}

/// The pinned worker lists breakpoint identity and hits, but omits settings
/// sent via BreakpointConfigure. Track acknowledgments in the same worker lock.
#[derive(Debug, Default)]
struct BreakpointConfiguration {
    epoch: u64,
    entries: BTreeMap<u64, Value>,
}

impl BreakpointConfiguration {
    fn observe(
        &mut self,
        epoch: u64,
        command: &lotus_protocol::debug::DebugCommand,
        result: &mut Value,
    ) {
        use lotus_protocol::debug::DebugCommand as D;
        if self.epoch != epoch {
            self.epoch = epoch;
            self.entries.clear();
        }
        match command {
            D::BreakpointSet { .. } if self.entries.len() < 64 => {
                if let Some(id) = result["id"].as_u64() {
                    self.entries.insert(
                        id,
                        serde_json::json!({
                            "process": null, "hit_after": 0, "condition": null, "log": null,
                        }),
                    );
                }
            }
            D::BreakpointConfigure {
                id,
                process,
                hit_after,
                condition,
                log,
            } if result["configured"].as_u64() == Some(*id) => {
                if self.entries.len() < 64 || self.entries.contains_key(id) {
                    self.entries.insert(*id, serde_json::json!({
                        "process": process, "hit_after": hit_after, "condition": condition, "log": log,
                    }));
                }
            }
            D::BreakpointRemove { id } => {
                self.entries.remove(id);
            }
            D::Breakpoints => {
                if let Some(entries) = result["breakpoints"].as_array_mut() {
                    self.entries.retain(|id, _| {
                        entries
                            .iter()
                            .any(|entry| entry["id"].as_u64() == Some(*id))
                    });
                    for entry in entries {
                        if let Some(settings) =
                            entry["id"].as_u64().and_then(|id| self.entries.get(&id))
                        {
                            entry["host_configuration"] = settings.clone();
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// Frames one `run` advances before the worker pauses itself (`run` accepts 1-600,
/// `ctr_worker/control.h`). Bounded runs keep a host that stops supervising from leaving a
/// worker running; the supervision task continues them.
pub const RUN_BUDGET: u64 = 600;

impl NativeSession {
    pub async fn spawn(executable: &Path, root: &Path) -> io::Result<Self> {
        fs::create_dir_all(root)?;
        let root = native_path(root)?;
        let mut worker =
            ControlledWorker::spawn(&WorkerSpec::new(executable, &root), Duration::from_secs(30))
                .await?;
        let reply = worker.status().await?;
        if reply.backend != "azahar_native_software" {
            worker.stop().await?;
            return Err(io::Error::other("worker lacks native software capability"));
        }
        fs::write(
            root.join("native-manifest.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "protocol": lotus_protocol::protocol_id(), "backend": reply.backend,
                "source": reply.data["source"], "backend_name": reply.data["backend_name"],
                "session": reply.session, "pid": worker.pid(), "epoch": reply.epoch,
                "lifecycle": "active", "features": reply.data["features"],
                "profile": "old3ds/software/hle/dsp-muted/ticks-0/time-2000-01-01",
            }))
            .map_err(io::Error::other)?,
        )?;
        let mut session = Self {
            worker,
            root,
            profile_hash: String::new(),
            settings_values: BTreeMap::new(),
            startup_defaults: BTreeMap::new(),
            identity: serde_json::json!({"source":reply.data["source"], "backend":reply.data["backend_name"],
            "worker_sha256":file_hash(executable)?}),
            vulkan_fallback_armed: false,
            prepared_movie: None,
            settings_api: reply.data["debug_api"] == true,
            features: reply.data["features"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|feature| feature.as_str().map(str::to_string))
                .collect(),
            renderer_fallback: None,
            executable: executable.to_path_buf(),
            applied: std::collections::BTreeMap::new(),
            shared_preview: reply.data["preview"] == "shared_memory_v1",
            preview_ring: None,
            kill: std::sync::Arc::default(),
            run_target: None,
            preview_metrics: crate::telemetry::PreviewMetrics::default(),
            breakpoint_configuration: BreakpointConfiguration::default(),
            scan_generation: 0,
            scan_map: None,
            content_path: None,
            content: Value::Null,
        };
        *session
            .kill
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = session.worker.kill_switch();
        if reply.data["debug_api"] == true {
            session.refresh_profile().await?;
            session.startup_defaults = session.settings_values.clone();
        }
        Ok(session)
    }

    /// Features the worker advertised.
    #[must_use]
    pub fn features(&self) -> &std::collections::BTreeSet<String> {
        &self.features
    }

    /// `Unsupported` naming `feature` when the worker did not advertise it.
    pub fn require(&self, feature: &str) -> io::Result<()> {
        if self.features.contains(feature) {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "worker {} does not support {feature}; it advertises [{}]",
                self.identity["backend"].as_str().unwrap_or("?"),
                self.features.iter().cloned().collect::<Vec<_>>().join(", ")
            ),
        ))
    }

    pub async fn debug(
        &mut self,
        command: &lotus_protocol::debug::DebugCommand,
    ) -> io::Result<Value> {
        use lotus_protocol::debug::DebugCommand as D;
        command.validate().map_err(io::Error::other)?;
        if matches!(command, D::AudioFocus { enabled: true }) && self.state() == SessionState::Idle
        {
            // An idle worker latches focus and opens the host audio device during boot.
            // Request playback after boot so device availability cannot block loading.
            return Err(io::Error::new(
                io::ErrorKind::ResourceBusy,
                "Load content before requesting audio focus",
            ));
        }
        if let Some(feature) = command.required_feature() {
            self.require(feature)?;
        }
        if matches!(
            command,
            lotus_protocol::debug::DebugCommand::SaveState { .. }
        ) {
            self.refresh_profile().await?;
        }
        let transactional_scan = self
            .features
            .contains(lotus_protocol::capabilities::feature::TRANSACTIONAL_MEMORY_SCAN);
        let replaces_scan = matches!(command, D::Scan { .. } | D::ScanNarrow { .. });
        let scan_map = match command {
            D::Scan { .. } | D::ScanNarrow { .. } | D::ScanResults { .. }
                if self.backend_name() != "AZAHAR" =>
            {
                let map = self
                    .operation(
                        Method::Debug,
                        serde_json::json!({
                            "operation": "memory_map"
                        }),
                    )
                    .await?;
                let map = (self.epoch(), map["regions"].clone());
                if !matches!(command, D::Scan { .. }) && self.scan_map.as_ref() != Some(&map) {
                    self.scan_map = None;
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Start a new scan after the guest or its memory map changes",
                    ));
                }
                if replaces_scan && !transactional_scan {
                    self.scan_generation += 1;
                    self.scan_map = None;
                }
                Some(map)
            }
            _ => None,
        };
        let mut result = self
            .operation(
                Method::Debug,
                serde_json::to_value(command).map_err(io::Error::other)?,
            )
            .await?;
        match command {
            D::MovieRecord { .. } | D::MoviePlay { .. } => {
                self.prepared_movie = Some(command.clone());
            }
            D::MovieStop => self.prepared_movie = None,
            _ => {}
        }
        if matches!(
            command,
            lotus_protocol::debug::DebugCommand::SettingsSet { .. }
                | lotus_protocol::debug::DebugCommand::InputState { .. }
                | lotus_protocol::debug::DebugCommand::AssetMount { .. }
                | lotus_protocol::debug::DebugCommand::SystemRegenerate { .. }
        ) {
            self.refresh_profile().await?;
        }
        result["profile_hash"] = self.profile_hash.clone().into();
        self.breakpoint_configuration
            .observe(self.worker.epoch(), command, &mut result);
        if let Some(map) = scan_map {
            if replaces_scan && transactional_scan {
                self.scan_generation += 1;
            }
            self.scan_map = Some(map);
            result["scan_generation"] = self.scan_generation.into();
        }
        Ok(result)
    }

    pub(crate) fn check_scan_generation(&self, generation: u64) -> io::Result<()> {
        if self.scan_map.is_none() || generation != self.scan_generation {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "This scan was replaced. Start a new scan.",
            ));
        }
        Ok(())
    }

    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<Value> {
        self.worker.subscribe()
    }

    pub async fn load(&mut self, path: &Path) -> io::Result<Value> {
        let loaded = self.load_content(path).await?;
        self.prepared_movie = None;
        self.content_path = Some(path.to_path_buf());
        self.content = content_identity(path.to_path_buf()).await;
        self.observe_boot_settings().await;
        Ok(loaded)
    }

    /// Size and SHA-256 of the content file, hashed after the latest load or reset.
    pub fn content_identity(&self) -> &Value {
        &self.content
    }

    async fn load_content(&mut self, path: &Path) -> io::Result<Value> {
        let params = serde_json::json!({"path": native_path(path)?});
        if !self.vulkan_fallback_armed {
            return self.operation(Method::Load, params).await;
        }
        let reply = self.worker.command(Method::Load, params.clone()).await?;
        if reply.status != Status::Unsupported {
            return self.finish(Method::Load, reply);
        }
        // Only reached with graphics_api = Vulkan chosen by prefer_vulkan, never an explicit one.
        let reason = reply.data["reason"]
            .as_str()
            .unwrap_or("Vulkan renderer unavailable")
            .to_string();
        // A second load in the same worker after a failed Vulkan load trips a kernel assertion
        // (core/hle/kernel/kernel.cpp, KernelSystem::SetCPUs; verified emulator), so replace
        // the process: same root, same applied settings, software renderer.
        let mut profile = self.applied.clone();
        profile.insert(
            "graphics_api".to_string(),
            lotus_protocol::debug::SettingValue::Integer(0),
        );
        self.stop().await?;
        let mut replacement = Self::spawn(&self.executable, &self.root).await?;
        replacement.renderer_fallback = Some(reason);
        if let Err(error) = replacement.apply_profile(&profile).await {
            let _ = replacement.stop().await;
            return Err(error);
        }
        *self
            .kill
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = replacement.worker.kill_switch();
        replacement.kill = self.kill.clone();
        let prepared_movie = self.prepared_movie.take();
        *self = replacement;
        if let Some(command) = prepared_movie {
            self.debug(&command).await?;
        }
        self.operation(Method::Load, params).await
    }

    /// Advance 1–600 presented frames, with a native 20s and supervisor 30s deadline.
    pub async fn advance(&mut self, frames: u16) -> io::Result<Value> {
        if frames == 0 || frames > 600 {
            return Err(io::Error::other("frame batch must be in 1..=600"));
        }
        self.operation(Method::RunUntil, serde_json::json!({"frames": frames}))
            .await
    }

    pub async fn run(&mut self) -> io::Result<Value> {
        let reply = self
            .operation(Method::Run, serde_json::json!({"frames": RUN_BUDGET}))
            .await?;
        self.run_target = reply["frames"].as_u64().map(|frames| frames + RUN_BUDGET);
        Ok(reply)
    }

    /// Counters of this session's live previews.
    #[must_use]
    /// Frame count at which the last `run` pauses itself, if its reply reported frames.
    pub fn run_target(&self) -> Option<u64> {
        self.run_target
    }

    pub async fn pause(&mut self) -> io::Result<Value> {
        self.operation(Method::Pause, Value::Null).await
    }

    pub async fn reset(&mut self) -> io::Result<Value> {
        let reset = self.operation(Method::Reset, Value::Null).await?;
        if let Some(path) = self.content_path.clone() {
            self.content = content_identity(path).await;
        }
        self.observe_boot_settings().await;
        Ok(reset)
    }

    /// Make the card on disk match the guest's writes; requires a paused worker. Fails with
    /// `ResourceBusy` while a guest FS operation is pending on a host thread, and with
    /// `Unsupported` on workers without `flush_storage`. An idle worker has no open guest files.
    pub async fn flush_storage(&mut self) -> io::Result<()> {
        if self.state() == SessionState::Idle {
            return Ok(());
        }
        self.require(lotus_protocol::capabilities::feature::FLUSH_STORAGE)?;
        let reply = self
            .worker
            .command(Method::FlushStorage, Value::Null)
            .await?;
        match (reply.status, reply.data["reason"].as_str()) {
            (Status::Ok, _) => Ok(()),
            (Status::NotReady, Some(reason)) => Err(io::Error::new(
                io::ErrorKind::ResourceBusy,
                format!("guest storage is not quiescent: {reason}"),
            )),
            _ => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "worker cannot flush guest storage (flush_storage); update the worker",
            )),
        }
    }

    pub async fn input(&mut self, state: InputState, owner: &str) -> io::Result<Value> {
        state.validate()?;
        let mut params = serde_json::to_value(state).map_err(io::Error::other)?;
        if !self
            .features
            .contains(lotus_protocol::capabilities::feature::ANALOG_INPUT)
        {
            // Older workers ignore unknown fields, so a moved stick would be lost silently.
            if state.analog() {
                self.require(lotus_protocol::capabilities::feature::ANALOG_INPUT)?;
            }
            if let Some(fields) = params.as_object_mut() {
                fields.remove("circle_pad");
                fields.remove("c_stick");
            }
        }
        params["owner"] = owner.into();
        self.operation(Method::Input, params).await
    }

    pub async fn status(&mut self) -> io::Result<Value> {
        self.operation(Method::Status, Value::Null).await
    }

    /// Collect GPU budget telemetry on demand. A software session returns null.
    pub async fn refresh_gpu_memory(&mut self) -> io::Result<Value> {
        self.require(lotus_protocol::capabilities::feature::GPU_MEMORY_REFRESH)?;
        let result = self
            .operation(Method::GpuMemoryRefresh, Value::Null)
            .await?;
        Ok(result["gpu_memory"].clone())
    }

    pub async fn registers(&mut self, core: u32) -> io::Result<Value> {
        self.operation(Method::Registers, serde_json::json!({"core": core}))
            .await
    }

    pub async fn memory(&mut self, address: u32, length: u16) -> io::Result<Value> {
        self.operation(
            Method::ReadMemory,
            serde_json::json!({"address": address, "length": length}),
        )
        .await
    }

    pub async fn stop(&mut self) -> io::Result<()> {
        let result = self.worker.stop().await;
        if result.is_err() {
            self.worker.abort().await;
        }
        self.mark_closed(if result.is_ok() { "closed" } else { "crashed" })?;
        result
    }

    /// Explicit failure injection and emergency termination, limited to this job.
    pub async fn abort(&mut self) {
        self.worker.abort().await;
        let _ = self.mark_closed("crashed");
    }

    fn mark_closed(&self, lifecycle: &str) -> io::Result<()> {
        let path = self.root.join("native-manifest.json");
        let mut manifest: Value =
            serde_json::from_slice(&fs::read(&path)?).map_err(io::Error::other)?;
        manifest["lifecycle"] = lifecycle.into();
        manifest["pid"] = Value::Null;
        fs::write(
            path,
            serde_json::to_vec_pretty(&manifest).map_err(io::Error::other)?,
        )
    }

    /// Terminates whichever process currently backs this session, without its lock.
    #[must_use]
    pub fn kill_switch(
        &self,
    ) -> std::sync::Arc<std::sync::Mutex<crate::controlled_worker::KillSwitch>> {
        self.kill.clone()
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn failure(&self) -> Option<&crate::failure::FailureReport> {
        self.worker.failure()
    }

    #[must_use]
    pub fn state(&self) -> SessionState {
        self.worker.state()
    }

    #[must_use]
    pub fn epoch(&self) -> u64 {
        self.worker.epoch()
    }

    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.worker.pid()
    }

    #[must_use]
    pub fn working_set(&self) -> Option<u64> {
        self.worker.working_set()
    }

    async fn operation(&mut self, method: Method, params: Value) -> io::Result<Value> {
        let reply = self.worker.command(method, params).await?;
        self.finish(method, reply)
    }

    fn finish(&mut self, method: Method, reply: Reply) -> io::Result<Value> {
        let Reply {
            status, mut data, ..
        } = reply;
        if status != Status::Ok {
            let kind = match status {
                Status::PermissionDenied => io::ErrorKind::PermissionDenied,
                Status::Unsupported => io::ErrorKind::Unsupported,
                _ => io::ErrorKind::Other,
            };
            return Err(io::Error::new(
                kind,
                format!("{method:?}: {status:?}: {data}"),
            ));
        }
        if data.is_object() {
            data["profile_hash"] = self.profile_hash.clone().into();
            data["identity"] = self.identity.clone();
            data["epoch"] = self.epoch().into();
            self.decorate(&mut data);
        }
        Ok(data)
    }
}

/// File identity and version information used by [`file_hash`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: Option<std::time::SystemTime>,
    version: FileVersion,
}

#[cfg(windows)]
type FileVersion = (u64, [u8; 16], i64);
#[cfg(unix)]
type FileVersion = (u64, u64, i64, i64);

#[cfg(windows)]
fn file_version(file: &File) -> Option<FileVersion> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileBasicInfo, FileIdInfo, GetFileInformationByHandleEx, FILE_BASIC_INFO, FILE_ID_INFO,
    };
    let mut basic = FILE_BASIC_INFO::default();
    let mut id = FILE_ID_INFO::default();
    // The File owns the handle, and each query receives the matching output structure.
    let available = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            (&raw mut basic).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        ) != 0
            && GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                (&raw mut id).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            ) != 0
    };
    (available && basic.ChangeTime != 0 && id.FileId.Identifier != [0; 16]).then_some((
        id.VolumeSerialNumber,
        id.FileId.Identifier,
        basic.ChangeTime,
    ))
}

#[cfg(unix)]
fn file_version(metadata: &fs::Metadata) -> FileVersion {
    use std::os::unix::fs::MetadataExt;
    (
        metadata.dev(),
        metadata.ino(),
        metadata.ctime(),
        metadata.ctime_nsec(),
    )
}

fn stamp(file: &File) -> io::Result<Option<Stamp>> {
    let metadata = file.metadata()?;
    #[cfg(windows)]
    let Some(version) = file_version(file) else {
        return Ok(None);
    };
    #[cfg(unix)]
    let version = file_version(&metadata);
    Ok(Some(Stamp {
        len: metadata.len(),
        modified: metadata.modified().ok(),
        version,
    }))
}

type HashCache = std::sync::Mutex<std::collections::HashMap<PathBuf, (Stamp, String)>>;

/// Worker hashes keyed by canonical path. A cache hit also requires the file ID,
/// length, modification time and filesystem change time to match (#30).
fn hash_cache() -> &'static HashCache {
    static CACHE: std::sync::OnceLock<HashCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(HashCache::default)
}

/// SHA-256 of a worker executable, cached per [`hash_cache`].
pub(crate) fn worker_hash(path: &Path) -> io::Result<String> {
    file_hash(path)
}

pub(crate) fn file_hash(path: &Path) -> io::Result<String> {
    let canonical = path.canonicalize()?;
    let mut file = File::open(&canonical)?;
    let Some(before) = stamp(&file)? else {
        // A filesystem without the version information is safe to read uncached.
        return hash_open_file(&mut file);
    };
    if let Some((cached, hash)) = hash_cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&canonical)
    {
        if *cached == before {
            return Ok(hash.clone());
        }
    }
    let hash = hash_open_file(&mut file)?;
    if stamp(&file)? != Some(before) || stamp(&File::open(&canonical)?)? != Some(before) {
        return Err(io::Error::other("worker executable changed while hashing"));
    }
    hash_cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(canonical, (before, hash.clone()));
    Ok(hash)
}

fn hash_open_file(file: &mut File) -> io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

impl Drop for NativeSession {
    fn drop(&mut self) {
        if self.worker.state().is_active() {
            let _ = self.mark_closed("crashed");
        }
    }
}

/// A stale sequence, reset epoch, malformed header or path cannot expose pixels.
fn native_path(path: &Path) -> io::Result<PathBuf> {
    let absolute = path.canonicalize()?;
    #[cfg(windows)]
    {
        let text = absolute
            .to_str()
            .ok_or_else(|| io::Error::other("native path must be UTF-8"))?;
        if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
            return Ok(PathBuf::from(format!(r"\\{unc}")));
        }
        if let Some(disk) = text.strip_prefix(r"\\?\") {
            return Ok(PathBuf::from(disk));
        }
    }
    Ok(absolute)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(screen: &str, width: u32) -> Frame {
        let bgra: Vec<u8> = (0..width * 240 * 4)
            .map(|byte| (byte % 251) as u8)
            .collect();
        Frame {
            lease: FrameLease {
                screen: screen.into(),
                path: String::new(),
                epoch: 1,
                sequence: 1,
                slot: 0,
                width,
                height: 240,
                stride: width * 4,
                format: "bgra8".into(),
                orientation: "top_left_row_major".into(),
                bytes: bgra.len(),
            },
            bgra,
        }
    }

    #[test]
    fn region_hashes_cover_only_their_rows_and_columns() {
        use sha2::{Digest, Sha256};
        let mut top = frame("top", 400);
        let whole = ScreenRegion {
            x: 0,
            y: 0,
            width: 400,
            height: 240,
        };
        assert_eq!(
            top.region_sha256(&whole).unwrap(),
            format!("{:x}", Sha256::digest(&top.bgra))
        );
        let corner = ScreenRegion {
            x: 390,
            y: 230,
            width: 10,
            height: 10,
        };
        let before = top.region_sha256(&corner).unwrap();
        // A pixel just left of the region does not change it; one inside does.
        top.bgra[(235 * 400 + 389) * 4] ^= 0xff;
        assert_eq!(top.region_sha256(&corner).unwrap(), before);
        top.bgra[(235 * 400 + 390) * 4] ^= 0xff;
        assert_ne!(top.region_sha256(&corner).unwrap(), before);

        let bottom = frame("bottom", 320);
        assert!(!corner.fits("bottom"));
        assert!(bottom.region_sha256(&corner).is_err());
        assert!(corner.fits("top"));
        assert!(!ScreenRegion { width: 0, ..corner }.fits("top"));
    }

    #[test]
    fn cached_hashes_follow_rewrites_of_the_same_length() {
        let path = std::env::temp_dir().join(format!(
            "lotus-hash-{}.bin",
            lotus_protocol::envelope::SessionUuid::generate()
        ));
        fs::write(&path, b"first build").expect("write");
        let first = file_hash(&path).expect("hash");
        assert_eq!(file_hash(&path).expect("cached"), first);
        assert_eq!(
            first,
            hash_open_file(&mut File::open(&path).expect("open")).expect("direct")
        );
        let modified = fs::metadata(&path)
            .expect("metadata")
            .modified()
            .expect("mtime");
        std::thread::sleep(Duration::from_millis(50));
        fs::write(&path, b"other build").expect("rebuild");
        File::options()
            .write(true)
            .open(&path)
            .expect("open for timestamp update")
            .set_modified(modified)
            .expect("restore mtime");
        let second = file_hash(&path).expect("rehash");
        assert_ne!(second, first);
        assert_eq!(
            second,
            hash_open_file(&mut File::open(&path).expect("open")).expect("direct")
        );

        let replacement = path.with_extension("replacement");
        fs::write(&replacement, b"third build").expect("write replacement");
        File::options()
            .write(true)
            .open(&replacement)
            .expect("open replacement")
            .set_modified(modified)
            .expect("reuse mtime");
        fs::rename(&replacement, &path).expect("replace executable");
        let third = file_hash(&path).expect("hash replacement");
        assert_ne!(third, second);
        assert_eq!(
            third,
            hash_open_file(&mut File::open(&path).expect("open")).expect("direct")
        );
        let _ = fs::remove_file(path);
    }
}
