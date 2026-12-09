//! Live test recording (lotus#95); data model in
//! [`crate::test_recording`]. Every operation takes the session's `native` lock, so a
//! start, mark or stop is ordered with the inputs and debugger commands around it.
use std::io;
use std::path::Path;

use sha2::{Digest, Sha256};

use super::asset_service::AssetService;
use super::debug_dispatch::rebind_source_breakpoints;
use super::debug_router::execution::check_lease;
use super::settings_service::SettingsService;
use super::supervisor::observe;
use super::SessionRegistry;
use super::{actor_client, lock, pause_if_running, unix_ms, SessionHandle, SessionInfo};
use crate::native_session::{InputState, NativeSession};
use crate::telemetry::Actor;
use crate::test_recording::{
    InputSource, Intervention, MarkRead, MarkRegion, MarkValue, RecordedInput, RecordedMark,
    RegionHash, TestRecording, MAX_MARKS, MAX_MARK_READS, MAX_MARK_REGIONS,
};

/// Settings a scenario profile states itself (`lotus_runner::Profile`, runner `prepare`).
const PROFILE_SETTINGS: [&str; 4] = [
    "is_new_3ds",
    "graphics_api",
    "deterministic_async_operations",
    "async_fs_operations",
];

/// Files both pinned workers (AZAHAR a78f7f3, CITnLO 638c9f4) create in an empty root when
/// content loads: the HLE system save data, CEC, news, certificate and MCU/MAC defaults.
/// Measured with the input fixture and t03; the runner's fresh root gets them too.
const BOOT_CREATED: [&str; 11] = [
    "nand/data/00000000000000000000000000000000/extdata/00048000/F000000B/metadata",
    "nand/data/00000000000000000000000000000000/extdata/00048000/F000000B/user/gamecoin.dat",
    "nand/data/00000000000000000000000000000000/sysdata/00010017/00000000/config",
    "nand/data/00000000000000000000000000000000/sysdata/00010026/00000000/CEC/MBoxList____",
    "nand/data/00000000000000000000000000000000/sysdata/00010026/00000000/eventlog.dat",
    "nand/data/00000000000000000000000000000000/sysdata/00010035/00000000/news.db",
    "nand/dbs/certs.db/Root-CA00000003-CP0000000b.cert",
    "nand/dbs/certs.db/Root-CA00000003-XS0000000c.cert",
    "nand/dbs/certs.db/Root-CA00000003.cert",
    "sysdata/mac.txt",
    "sysdata/mcu.dat",
];
/// Most storage paths named in a recording; the rest are counted.
const MAX_STORAGE_PATHS: usize = 16;

/// Guest files at the start that a fresh runner root would not have, as `/` paths.
fn guest_storage(root: &Path) -> (Vec<String>, u64) {
    let mut found = Vec::new();
    let mut extra = 0u64;
    let mut pending: Vec<std::path::PathBuf> = crate::card_store::GUEST_DIRS
        .iter()
        .map(|name| root.join(name))
        .collect();
    while let Some(directory) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => pending.push(path),
                Ok(kind) if kind.is_file() => {
                    let Ok(relative) = path.strip_prefix(root) else {
                        continue;
                    };
                    let relative = relative
                        .components()
                        .map(|part| part.as_os_str().to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("/");
                    if BOOT_CREATED.contains(&relative.as_str()) {
                        continue;
                    }
                    if found.len() < MAX_STORAGE_PATHS {
                        found.push(relative);
                    } else {
                        extra += 1;
                    }
                }
                _ => {}
            }
        }
    }
    found.sort();
    (found, extra)
}

fn renderer_name(value: &serde_json::Value) -> String {
    // Azahar `Settings::GraphicsAPI`: Software 0, OpenGL 1, Vulkan 2.
    match value.as_u64() {
        Some(0) => "software",
        Some(1) => "opengl",
        Some(2) => "vulkan",
        _ => "unknown",
    }
    .to_string()
}

fn not_recording() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "no test recording on this session; start one first",
    )
}

/// Record an input the worker accepted, at the frame boundary its reply names: the worker
/// installs it there (`ctr_worker/control.h` `input`, feature `input_boundary`).
pub(super) fn note_input(
    handle: &SessionHandle,
    native: &NativeSession,
    state: InputState,
    owner: &str,
    actor: Actor,
    reply: &serde_json::Value,
) {
    let mut recording = lock(&handle.recording, "SessionHandle.recording");
    let Some(recording) = recording.as_mut() else {
        return;
    };
    let Some(frame) = reply["input_frame"].as_u64() else {
        recording.invalid = Some("an input reply carried no input_frame".into());
        return;
    };
    recording.note_input(
        native.epoch(),
        RecordedInput {
            frame,
            state,
            owner: owner.to_string(),
            source: actor.into(),
        },
    );
}

/// Record a debugger command that changes the session while recording.
pub(super) fn note_intervention(
    handle: &SessionHandle,
    epoch: u64,
    command: &lotus_protocol::debug::DebugCommand,
    client: &str,
) {
    let mut recording = lock(&handle.recording, "SessionHandle.recording");
    let Some(recording) = recording.as_mut() else {
        return;
    };
    let operation = serde_json::to_value(command)
        .ok()
        .and_then(|value| value["operation"].as_str().map(str::to_string))
        .unwrap_or_else(|| "debug".into());
    let source = match client {
        "desktop" => InputSource::Desktop,
        "mcp" => InputSource::Mcp,
        _ => InputSource::Host,
    };
    let observed_frame = handle.telemetry().frames;
    recording.note_intervention(
        epoch,
        Intervention {
            observed_frame,
            operation,
            source,
        },
    );
}

/// The narrow host services a recording start drives: session lookup,
/// content resolution, recording budgets, revision bumps, and the
/// host itself for the load-with-admission / breakpoint-rebind
/// lifecycle steps that stay on `Supervisor`.
pub struct RecordingDeps<'a> {
    pub(super) host: &'a super::Supervisor,
    pub(super) sessions: &'a SessionRegistry,
    pub(super) allow_control: bool,
    pub(super) assets: &'a AssetService,
    pub(super) budgets: &'a crate::policy::Budgets,
    pub(super) settings: &'a SettingsService,
}

/// Session lookup plus control permission for recording reads and marks.
pub struct RecordingAccess<'a> {
    /// Registry to resolve session IDs.
    pub sessions: &'a SessionRegistry,
    /// Whether the caller may control sessions.
    pub allow_control: bool,
}

impl<'a> RecordingDeps<'a> {
    /// Dependencies for a recording operation on `host`.
    pub fn new(host: &'a super::Supervisor) -> Self {
        Self {
            host,
            sessions: &host.session_registry,
            allow_control: host.config.allow_control,
            assets: &host.asset_service,
            budgets: &host.budgets,
            settings: &host.settings_service,
        }
    }
}

/// Stateless live-test-recording operations over a host's sessions.
pub struct RecordingService;

fn require_control(allow_control: bool) -> io::Result<()> {
    if allow_control {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "host has not enabled control for this client",
        ))
    }
}

impl RecordingService {
    /// Reload the session's content and start recording from frame 0. Replaces a stopped
    /// or invalid recording; refuses while one is active.
    pub async fn record_test_start(
        &self,
        deps: &RecordingDeps<'_>,
        id: &str,
        actor: Actor,
    ) -> io::Result<TestRecording> {
        require_control(deps.allow_control)?;
        let handle = deps.sessions.handle(id)?;
        let info = handle.info();
        let asset = info
            .asset
            .clone()
            .ok_or_else(|| io::Error::other("load approved content before recording a test"))?;
        let content = deps.assets.resolve_asset(&asset)?;
        let mut native = handle.native.lock().await;
        check_lease(&handle, actor_client(actor))?;
        // Without it an input lands between CPU slices, mid-frame, and cannot be replayed at
        // a frame (lotus#95).
        native.require(lotus_protocol::capabilities::feature::INPUT_BOUNDARY)?;
        if lock(&handle.recording, "SessionHandle.recording")
            .as_ref()
            .is_some_and(TestRecording::is_active)
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "a test recording is already active on this session",
            ));
        }
        handle.set_playing(false);
        pause_if_running(&mut native).await?;
        handle.cancel_input(true);
        let status = deps
            .host
            .load_with_gpu_admission(&mut native, &content)
            .await?;
        observe(&handle, &native, &status);
        rebind_source_breakpoints(deps.assets, &handle, &mut native).await;
        deps.budgets.clear_recordings(id);
        deps.settings.bump_revision();
        // Release everything at frame 0, as the runner does before its first frame. A
        // scenario owner keeps the worker's input until the next load, so try live first.
        let released = native.input(InputState::default(), "live").await;
        let owner = match released {
            Ok(_) => "live",
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                native.input(InputState::default(), "scenario").await?;
                "scenario"
            }
            Err(error) => return Err(error),
        };
        let status = native.status().await?;
        observe(&handle, &native, &status);
        if status["frames"].as_u64() != Some(0) {
            return Err(io::Error::other(
                "the reloaded guest did not start at frame 0",
            ));
        }
        let recording =
            recording_snapshot(&info, asset, &content, &handle.root, &native, owner, actor);
        *lock(&handle.recording, "SessionHandle.recording") = Some(recording.clone());
        handle.record(actor, "record_test_start");
        Ok(recording)
    }

    /// Pause at a frame boundary and keep a checkpoint: both screen hashes and `reads`.
    /// A playing session continues afterwards.
    pub async fn record_test_mark(
        &self,
        access: &RecordingAccess<'_>,
        id: &str,
        label: &str,
        reads: &[MarkRead],
        regions: &[MarkRegion],
        actor: Actor,
    ) -> io::Result<RecordedMark> {
        require_control(access.allow_control)?;
        let label = label.trim();
        if label.is_empty() || label.chars().count() > 64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a mark needs a label of 1 to 64 characters",
            ));
        }
        if reads.len() > MAX_MARK_READS || reads.iter().any(|read| !matches!(read.width, 1 | 2 | 4))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("a mark reads at most {MAX_MARK_READS} values of 1, 2 or 4 bytes"),
            ));
        }
        if regions.len() > MAX_MARK_REGIONS
            || regions
                .iter()
                .any(|region| !region.region.fits(&region.screen))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "a mark hashes at most {MAX_MARK_REGIONS} non-empty regions inside the top (400x240) or bottom (320x240) screen"
                ),
            ));
        }
        let handle = access.sessions.handle(id)?;
        let mut native = handle.native.lock().await;
        check_lease(&handle, actor_client(actor))?;
        // Scope the recording guard so it ends before take_mark awaits.
        let _recording_checked: bool = {
            let mut guard = lock(&handle.recording, "SessionHandle.recording");
            let recording = guard.as_mut().ok_or_else(not_recording)?;
            if !recording.same_guest(native.epoch()) || !recording.is_active() {
                return Err(io::Error::other(
                    recording
                        .invalid
                        .clone()
                        .unwrap_or_else(|| "the test recording has stopped".into()),
                ));
            }
            if recording.marks.len() >= MAX_MARKS {
                return Err(io::Error::other(format!(
                    "a recording holds at most {MAX_MARKS} marks"
                )));
            }
            true
        };
        let playing = handle.is_playing();
        handle.set_playing(false);
        let mark = Self::take_mark(&handle, &mut native, label, reads, regions, actor).await;
        // A playing session resumes whether or not the mark was taken; the mark's own
        // error is reported first.
        let resumed = if playing {
            let resumed = native.run().await;
            handle.set_playing(resumed.is_ok());
            resumed.map(drop)
        } else {
            Ok(())
        };
        let mark = mark?;
        resumed?;
        handle.record(actor, "record_test_mark");
        Ok(mark)
    }

    async fn take_mark(
        handle: &SessionHandle,
        native: &mut NativeSession,
        label: &str,
        reads: &[MarkRead],
        regions: &[MarkRegion],
        actor: Actor,
    ) -> io::Result<RecordedMark> {
        pause_if_running(native).await?;
        let status = native.status().await?;
        observe(handle, native, &status);
        let frame = status["frames"]
            .as_u64()
            .ok_or_else(|| io::Error::other("status carried no frame count"))?;
        let mut top = None;
        let mut bottom = None;
        let mut hashes = Vec::with_capacity(regions.len());
        for captured in crate::native_session::capture(native).await? {
            let hash = format!("{:x}", Sha256::digest(&captured.bgra));
            for region in regions
                .iter()
                .filter(|region| region.screen == captured.lease.screen)
            {
                hashes.push(RegionHash {
                    screen: region.screen.clone(),
                    region: region.region,
                    sha256: captured.region_sha256(&region.region)?,
                });
            }
            match captured.lease.screen.as_str() {
                "top" => top = Some(hash),
                "bottom" => bottom = Some(hash),
                _ => {}
            }
        }
        let (Some(top_sha256), Some(bottom_sha256)) = (top, bottom) else {
            return Err(io::Error::other("capture lacked a top or bottom screen"));
        };
        let mut memory = Vec::with_capacity(reads.len());
        for read in reads {
            let reply = native.memory(read.address, u16::from(read.width)).await?;
            let bytes: Vec<u8> = serde_json::from_value(reply["bytes"].clone())
                .map_err(|_| io::Error::other("read_memory reply has no bytes"))?;
            if bytes.len() != usize::from(read.width) {
                return Err(io::Error::other(format!(
                    "0x{:08X} is not readable for {} bytes",
                    read.address, read.width
                )));
            }
            let value = bytes
                .iter()
                .rev()
                .fold(0u32, |value, byte| (value << 8) | u32::from(*byte));
            memory.push(MarkValue {
                address: read.address,
                width: read.width,
                value,
            });
        }
        let mark = RecordedMark {
            frame,
            label: label.to_string(),
            top_sha256,
            bottom_sha256,
            regions: hashes,
            memory,
            source: actor.into(),
        };
        let mut guard = lock(&handle.recording, "SessionHandle.recording");
        let recording = guard.as_mut().ok_or_else(not_recording)?;
        if recording
            .marks
            .last()
            .is_some_and(|last| last.frame > frame)
        {
            return Err(io::Error::other("marks must not go back in time"));
        }
        recording.marks.push(mark.clone());
        drop(guard);
        Ok(mark)
    }

    /// Pause and end the recording at the current frame. The session stays paused.
    pub async fn record_test_stop(
        &self,
        access: &RecordingAccess<'_>,
        id: &str,
        actor: Actor,
    ) -> io::Result<TestRecording> {
        require_control(access.allow_control)?;
        let handle = access.sessions.handle(id)?;
        let mut native = handle.native.lock().await;
        check_lease(&handle, actor_client(actor))?;
        if lock(&handle.recording, "SessionHandle.recording").is_none() {
            return Err(not_recording());
        }
        handle.set_playing(false);
        pause_if_running(&mut native).await?;
        let status = native.status().await?;
        observe(&handle, &native, &status);
        let mut recording = lock(&handle.recording, "SessionHandle.recording");
        let recording = recording.as_mut().ok_or_else(not_recording)?;
        if recording.same_guest(native.epoch()) && recording.stopped_at_frame.is_none() {
            recording.stopped_at_frame = status["frames"].as_u64();
        }
        handle.record(actor, "record_test_stop");
        Ok(recording.clone())
    }

    /// The session's current or last recording.
    pub fn record_test(
        &self,
        sessions: &SessionRegistry,
        id: &str,
    ) -> io::Result<Option<TestRecording>> {
        let handle = sessions.handle(id)?;
        let epoch = handle.telemetry().epoch;
        let mut recording = lock(&handle.recording, "SessionHandle.recording");
        if let Some(recording) = recording.as_mut() {
            if recording.is_active() {
                recording.same_guest(epoch);
            }
        }
        Ok(recording.clone())
    }

    /// Discard the session's recording.
    pub fn record_test_discard(&self, access: &RecordingAccess<'_>, id: &str) -> io::Result<()> {
        require_control(access.allow_control)?;
        *lock(
            &access.sessions.handle(id)?.recording,
            "SessionHandle.recording",
        ) = None;
        Ok(())
    }
}

/// Snapshot the recording metadata and frame-0 state for a started recording.
fn recording_snapshot(
    info: &SessionInfo,
    asset: String,
    content: &Path,
    root: &Path,
    native: &NativeSession,
    owner: &str,
    actor: Actor,
) -> TestRecording {
    let values = crate::native_session::settings_values(native);
    let defaults = crate::native_session::startup_defaults(native);
    let other_settings = values
        .iter()
        .filter(|(name, value)| {
            !PROFILE_SETTINGS.contains(&name.as_str()) && defaults.get(*name) != Some(value)
        })
        .map(|(name, value)| {
            (
                name.clone(),
                serde_json::json!({"default": defaults.get(name), "value": value}),
            )
        })
        .collect();
    let metadata = crate::native_session::metadata(native);
    let (card_storage, card_storage_more) = guest_storage(root);
    let recording = TestRecording {
        id: lotus_protocol::envelope::SessionUuid::generate().to_string(),
        session: info.id.clone(),
        session_created_unix_ms: info.created_unix_ms,
        epoch: native.epoch(),
        started_unix_ms: unix_ms(),
        content_name: content
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        asset,
        content: native.content_identity().clone(),
        worker: serde_json::json!({
            "source": metadata["identity"]["source"],
            "backend": metadata["identity"]["backend"],
            "worker_sha256": metadata["identity"]["worker_sha256"],
        }),
        model: if values.get("is_new_3ds") == Some(&serde_json::Value::Bool(true)) {
            "new3ds".into()
        } else {
            "old3ds".into()
        },
        renderer: renderer_name(&metadata["identity"]["renderer"]),
        determinism: values.get("deterministic_async_operations")
            == Some(&serde_json::Value::Bool(true))
            && values.get("async_fs_operations") == Some(&serde_json::Value::Bool(false)),
        other_settings,
        card_storage,
        card_storage_more,
        inputs: vec![RecordedInput {
            frame: 0,
            state: InputState::default(),
            owner: owner.into(),
            source: actor.into(),
        }],
        marks: Vec::new(),
        interventions: Vec::new(),
        interventions_dropped: 0,
        inputs_dropped: 0,
        invalid: None,
        stopped_at_frame: None,
    };
    recording
}
