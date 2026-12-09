//! The Supervisor facade: owns the session registry and worker
//! lifetimes; settings, assets, recording, profiles and debug dispatch
//! live in their owner leaves and are reached through accessors.

use crate::poison::lock;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use lotus_protocol::envelope::SessionUuid;

use crate::artifacts::ArtifactStore;
use crate::card_store::CardStore;
use crate::native_session::{self as native_api, NativeSession};
use crate::telemetry::Telemetry;

use super::check_debug_target;
use super::debug_router::execution::check_lease;
use super::host_config::HostConfig;
use super::session_handle::SessionHandle;
use super::session_handle::SessionHandleInput;
use super::settings_change::seeded_resolution;
#[cfg(windows)]
use super::BuildTool;
use super::InputState;
use super::OptionTarget;
use super::PresentationFocus;
use super::ProfileComparison;
use super::RecordingService;
#[cfg(windows)]
use super::RegressionFixture;
use super::RootOwnership;
use super::ScratchEnd;
use super::SettingsService;
use super::SourceRoot;
use super::WorkspaceAuthority;
use super::CLOSE_DEADLINE;
use super::QUIESCE_FRAMES;
use super::RELEASE_DEADLINE;
use super::{Actor, AssetService};
use super::{SessionInfo, SessionKind};
use super::{SessionRegistry, SessionState};

/// No shell execution, arbitrary caller paths or remote listener.
pub struct Supervisor {
    pub(super) config: HostConfig,
    pub(super) cards: CardStore,
    pub(super) session_registry: SessionRegistry,
    pub(super) asset_service: AssetService,
    pub(super) builds: Arc<crate::build::Builds>,
    /// Loop cadence and latency reported by a windowed frontend; null when headless.
    pub(super) frontend_metrics: Mutex<serde_json::Value>,
    /// Serializes shader seed publication between concurrent clean stops.
    pub(super) shader_publish: tokio::sync::Mutex<()>,
    /// Holders of the expensive-tool budgets and the snapshot slots.
    pub(super) budgets: Arc<crate::policy::Budgets>,
    pub(super) presentation_focus: PresentationFocus,
    pub(super) settings_service: SettingsService,
    /// Persistent notes and scoped references owned by this storage root.
    pub(super) investigations: crate::investigation::InvestigationStore,
    pub(super) workspace_authority: WorkspaceAuthority,
    pub(super) root_ownership: RootOwnership,
}

pub(super) fn observe(handle: &SessionHandle, native: &NativeSession, status: &serde_json::Value) {
    if !native.state().is_active() {
        handle.release_tool_budgets();
    }
    let mut telemetry = handle.telemetry();
    telemetry.playing = handle.is_playing();
    telemetry.observe(status, native.state(), native.epoch(), Instant::now());
    telemetry.pid = native.pid();
    telemetry.memory_bytes = native.working_set();
}

pub(crate) async fn pause_if_running(native: &mut NativeSession) -> io::Result<()> {
    if native.state() == SessionState::Running {
        native.pause().await?;
    }
    Ok(())
}

pub(crate) fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

pub(crate) fn actor_client(actor: Actor) -> &'static str {
    match actor {
        Actor::Host => "host",
        Actor::Desktop => "desktop",
        Actor::Mcp => "mcp",
    }
}

/// A spawned worker before it is registered.
struct Started {
    native: NativeSession,
    loaded: Option<serde_json::Value>,
    shader_state: &'static str,
}

/// Stop a worker that failed to start, logging a stop failure.
async fn stop_failed(native: &mut NativeSession) {
    if let Err(error) = native.stop().await {
        tracing::debug!(%error, "could not stop a worker after a failed start");
    }
}

/// Copy the seed, spawn the worker and load content, stopping it on any failure.
async fn start_native(
    host: &Supervisor,
    executable: &Path,
    root: &Path,
    seed: Option<(
        &Path,
        &BTreeMap<String, lotus_protocol::debug::SettingValue>,
    )>,
    resolved_profile: Option<&BTreeMap<String, lotus_protocol::debug::SettingValue>>,
    content: Option<&Path>,
) -> io::Result<Started> {
    let mut shader_state = "off";
    if let Some((source, _)) = seed {
        crate::card_store::copy_checkpoint_root(source, root)?;
    }
    if host.config.shader_seed {
        shader_state = host.seed_shaders(executable, root).await?;
    }
    let mut native = NativeSession::spawn(executable, root).await?;
    let profile = match (seed, resolved_profile) {
        (Some((_, profile)), _) => profile,
        (None, Some(profile)) => profile,
        (None, None) => &host.config.profile,
    };
    let gpu_refusal = host
        .session_registry
        .gpu_memory(&host.config.policy)
        .refusal();
    // An explicit Vulkan profile is refused under GPU pressure; Vulkan only preferred
    // starts on software before load, the restartable boundary prefer_vulkan already
    // falls back at (lotus#46).
    let explicit_vulkan = matches!(
        profile.get("graphics_api"),
        Some(lotus_protocol::debug::SettingValue::Integer(2))
    );
    if let (true, Some(refusal)) = (explicit_vulkan, &gpu_refusal) {
        stop_failed(&mut native).await;
        return Err(io::Error::new(io::ErrorKind::OutOfMemory, refusal.clone()));
    }
    if let Err(error) = native_api::apply_profile(&mut native, profile).await {
        stop_failed(&mut native).await;
        return Err(error);
    }
    if seed.is_none()
        && host.config.prefer_vulkan
        && native_api::has_settings(&native)
        && !profile.contains_key("graphics_api")
    {
        let chosen = match &gpu_refusal {
            Some(refusal) => native_api::start_on_software(&mut native, refusal.clone()).await,
            None => native_api::prefer_vulkan(&mut native).await,
        };
        if let Err(error) = chosen {
            stop_failed(&mut native).await;
            return Err(error);
        }
    }
    let loaded = match content {
        Some(content) => match host.load_with_gpu_admission(&mut native, content).await {
            Ok(status) => Some(status),
            Err(error) => {
                stop_failed(&mut native).await;
                return Err(error);
            }
        },
        None => None,
    };
    Ok(Started {
        native,
        loaded,
        shader_state,
    })
}

impl Supervisor {
    /// Open the host and claim its storage root.
    pub fn new(config: HostConfig) -> io::Result<Self> {
        Self::open(config, None)
    }

    /// Open the host with ownership already taken by the caller (a launcher that claimed the
    /// root before spawning this process). The guard is held for the same lifetime.
    pub fn new_owned(
        config: HostConfig,
        ownership: crate::root_lock::HostLock,
    ) -> io::Result<Self> {
        Self::open(config, Some(ownership))
    }

    pub(super) fn open(
        mut config: HostConfig,
        ownership: Option<crate::root_lock::HostLock>,
    ) -> io::Result<Self> {
        config.prepare()?;
        // Ownership precedes every store: ArtifactStore::open removes files on the assumption
        // that no other catalog can name them, which is only true once the root is ours.
        let ownership = match ownership {
            Some(ownership) => ownership,
            None => crate::root_lock::HostLock::acquire(&config.storage_root)?,
        };
        for (name, profile) in &mut config.build_profiles {
            *profile = crate::build_profile::validate(name, profile)?;
            if let Some(sources) = &profile.sources {
                config.source_roots.insert(
                    format!("build:{name}"),
                    SourceRoot {
                        path: profile.root.join(sources),
                        from: None,
                    },
                );
            }
        }
        let builds = Arc::new(crate::build::Builds::new(
            config.build_profiles.clone(),
            config
                .storage_root
                .join("builds")
                .join(SessionUuid::generate().to_string()),
        ));
        let cards = CardStore::open(&config.storage_root)?;
        let catalog = crate::asset_catalog::AssetCatalog::open(&config.storage_root)?;
        let artifacts = ArtifactStore::open(
            config.storage_root.join("artifacts"),
            config.artifacts.clone(),
            config.max_sessions,
        )?;
        let policy = config.policy.clone();
        let settings =
            crate::settings_store::SettingsStore::new(&config.storage_root, &config.profile)?;
        Ok(Self {
            asset_service: AssetService::open(&config, catalog, artifacts, builds.clone()),
            settings_service: SettingsService::new(settings, &config, cards.clone()),
            investigations: crate::investigation::InvestigationStore::new(&config.storage_root),
            config,
            cards,
            session_registry: SessionRegistry::default(),
            builds,
            presentation_focus: PresentationFocus::default(),
            frontend_metrics: Mutex::default(),
            shader_publish: tokio::sync::Mutex::default(),
            budgets: Arc::new(crate::policy::Budgets::new(policy)),
            workspace_authority: WorkspaceAuthority::default(),
            root_ownership: RootOwnership::new(ownership),
        })
    }

    /// The session registry: live handles, pending creations, card mounts.
    #[must_use]
    pub fn session_registry(&self) -> &SessionRegistry {
        &self.session_registry
    }
    /// Presentation focus: show requests, audio focus, priority focus.
    #[must_use]
    pub fn presentation_focus(&self) -> &PresentationFocus {
        &self.presentation_focus
    }
    /// Root ownership: the storage-root lock and its path.
    #[must_use]
    pub fn root_ownership(&self) -> &RootOwnership {
        &self.root_ownership
    }
    /// The window layout authority (lotus#67).
    #[must_use]
    pub fn workspace_authority(&self) -> &WorkspaceAuthority {
        &self.workspace_authority
    }
    /// Approved-content catalog, cached listing, and handle resolution.
    #[must_use]
    pub fn asset_service(&self) -> &AssetService {
        &self.asset_service
    }
    /// Fresh-root profile comparisons over this host's sessions.
    #[must_use]
    pub fn profile_comparison(&self) -> ProfileComparison {
        ProfileComparison
    }
    /// Live test-recording operations over this host's sessions.
    #[must_use]
    pub fn recording_service(&self) -> RecordingService {
        RecordingService
    }
    /// Saved settings, input layouts and presets for this host.
    #[must_use]
    pub fn settings_service(&self) -> &SettingsService {
        &self.settings_service
    }

    /// The host configuration this supervisor runs with (paths canonicalized).
    #[must_use]
    pub fn config(&self) -> &HostConfig {
        &self.config
    }

    /// Build an explicitly approved regression profile with tighter resource limits.
    #[cfg(windows)]
    pub async fn build_regression_fixture(&self, name: &str) -> io::Result<RegressionFixture> {
        self.config.require_control()?;
        let profile = self.config.build_profiles.get(name).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "no approved regression build profile",
            )
        })?;
        let parallel = match &profile.tool {
            BuildTool::Make { jobs, .. } => matches!(jobs, Some(1 | 2)),
            BuildTool::CmakePreset { .. } => matches!(
                profile
                    .env
                    .get("CMAKE_BUILD_PARALLEL_LEVEL")
                    .map(String::as_str),
                Some("1" | "2")
            ),
        };
        if !parallel
            || profile.timeout_secs > 90
            || profile.elf.is_some()
            || profile.map.is_some()
            || !profile
                .output
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("3dsx"))
        {
            return Err(io::Error::new(io::ErrorKind::InvalidInput,
                "regression profiles require one or two build jobs, a timeout of at most 90 seconds and a 3DSX output",
            ));
        }
        let budget = crate::build::RegressionBuildBudget {
            cpu_seconds: 45,
            worktree_bytes: 64 << 20,
            output_bytes: 8 << 20,
        };
        crate::build::check_build_tree(&profile.root, budget.worktree_bytes)?;
        if profile.root.join(&profile.output).try_exists()? {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists,
                "regression build output already exists; select a worktree with a fresh output path",
            ));
        }
        let record = self.builds.build_regression(name, budget).await?;
        let path = self
            .builds
            .resolve(&record.output.asset)
            .ok_or_else(|| io::Error::other("regression fixture expired"))?;
        Ok(RegressionFixture {
            path,
            sha256: record.output.sha256,
        })
    }

    /// Card IDs found under the storage root.
    pub fn cards(&self) -> io::Result<Vec<String>> {
        self.cards.list()
    }

    /// Start the bounded refresh worker. No-op if one is already running.
    /// The worker upgrades a `Weak<Supervisor>` to scan, so the start
    /// stays on the facade; the scan itself is the asset service's.
    pub fn start_asset_refresh(self: &Arc<Self>) {
        self.asset_service.asset_index.start(Arc::downgrade(self));
    }

    /// Spawn a worker for `kind`, optionally loading approved content paused.
    pub async fn create(
        &self,
        kind: SessionKind,
        asset: Option<&str>,
        actor: Actor,
    ) -> io::Result<SessionInfo> {
        self.create_seeded(kind, asset, actor, None, None).await
    }

    pub(super) async fn create_seeded(
        &self,
        kind: SessionKind,
        asset: Option<&str>,
        actor: Actor,
        seed: Option<(
            &Path,
            &BTreeMap<String, lotus_protocol::debug::SettingValue>,
        )>,
        worker: Option<&Path>,
    ) -> io::Result<SessionInfo> {
        self.config.require_control()?;
        let content = asset
            .map(|handle| self.asset_service.resolve_asset(handle))
            .transpose()?;
        let id = SessionUuid::generate().to_string();
        self.session_registry
            .host_memory(self.config.policy.memory_reserve_mib)
            .admit()?;
        let reservation = self
            .session_registry
            .reserve(&id, &kind, self.config.max_sessions)?;
        let root = match &kind {
            SessionKind::Primary { card } => self.cards.primary_root(card)?,
            SessionKind::Secondary { parent: None } => self.cards.create_scratch(&id, None)?,
            SessionKind::Secondary { parent: Some(card) } => {
                let _slot = self.budgets.snapshot("card copy").await?;
                self.clone_card(&id, card).await?
            }
        };
        let resolved = seeded_resolution(self, &kind, seed.is_some(), &root)?;
        let resolved_profile = resolved
            .as_ref()
            .map(crate::settings_store::Resolution::profile);
        let launch = Instant::now();
        let executable = worker.unwrap_or(&self.config.worker);
        let started = match start_native(
            self,
            executable,
            &root,
            seed,
            resolved_profile.as_ref(),
            content.as_deref(),
        )
        .await
        {
            Ok(started) => started,
            Err(error) => {
                if matches!(kind, SessionKind::Secondary { .. }) {
                    if let Err(discard) = self.cards.discard_scratch(&root, ScratchEnd::Abnormal) {
                        tracing::debug!(%discard, "could not discard the scratch root of a failed session");
                    }
                }
                return Err(error);
            }
        };
        let Started {
            native,
            loaded,
            shader_state,
        } = started;
        let info = SessionInfo {
            id: id.clone(),
            kind,
            asset: asset.map(str::to_string),
            created_unix_ms: unix_ms(),
        };
        let telemetry =
            Telemetry::for_session(&native, loaded.as_ref(), launch, actor, shader_state);
        let kill = native.kill_switch();
        let analog_input = native
            .features()
            .contains(lotus_protocol::capabilities::feature::ANALOG_INPUT);
        let handle = Arc::new(SessionHandle::new(SessionHandleInput {
            info: info.clone(),
            budgets: self.budgets.clone(),
            root,
            native,
            telemetry,
            kill,
            analog_input,
            resolved,
        }));
        handle.start();
        reservation.commit(handle);
        self.settings_service.bump_revision();
        Ok(info)
    }

    /// Load approved content, replacing what was loaded. Leaves the session paused.
    pub async fn load(&self, id: &str, asset: &str, actor: Actor) -> io::Result<SessionInfo> {
        Ok(self.load_inner(id, None, asset, actor).await?.0)
    }

    /// Load only into the captured session identity and guest epoch. A replaced
    /// session or epoch returns a recoverable error before anything is paused,
    /// canceled or replaced, matching `debug_at`.
    pub async fn load_at(
        &self,
        id: &str,
        created_unix_ms: u64,
        epoch: u64,
        asset: &str,
        actor: Actor,
    ) -> io::Result<(SessionInfo, u64)> {
        self.load_inner(id, Some((created_unix_ms, epoch)), asset, actor)
            .await
    }

    pub(super) async fn load_inner(
        &self,
        id: &str,
        expected: OptionTarget,
        asset: &str,
        actor: Actor,
    ) -> io::Result<(SessionInfo, u64)> {
        self.config.require_control()?;
        let content = self.asset_service.resolve_asset(asset)?;
        let handle = self.session_registry.handle(id)?;
        let mut native = handle.native.lock().await;
        check_lease(&handle, actor_client(actor))?;
        check_debug_target(expected, handle.info().created_unix_ms, native.epoch())?;
        handle.set_playing(false);
        pause_if_running(&mut native).await?;
        handle.cancel_input(true);
        let status = self.load_with_gpu_admission(&mut native, &content).await?;
        observe(&handle, &native, &status);
        super::debug_dispatch::rebind_source_breakpoints(&self.asset_service, &handle, &mut native)
            .await;
        self.budgets.clear_recordings(id);
        lock(&handle.info, "SessionHandle.info").asset = Some(asset.to_string());
        self.settings_service.bump_revision();
        handle.record(actor, "load");
        Ok((handle.info(), native.epoch()))
    }

    pub(super) async fn load_with_gpu_admission(
        &self,
        native: &mut NativeSession,
        content: &Path,
    ) -> io::Result<serde_json::Value> {
        if native_api::needs_vulkan_admission_for_load(native) {
            if let Some(refusal) = self
                .session_registry
                .gpu_memory(&self.config.policy)
                .refusal()
            {
                native_api::apply_vulkan_refusal(&mut *native, refusal).await?;
            }
        }
        native.load(content).await
    }

    /// Start or resume a session.
    pub async fn run(&self, id: &str, actor: Actor) -> io::Result<()> {
        self.run_inner(id, None, actor).await
    }

    /// Run only if the session still holds the content epoch this request loaded.
    /// A concurrent reset or load returns a recoverable error without starting it.
    pub async fn run_at(
        &self,
        id: &str,
        created_unix_ms: u64,
        epoch: u64,
        actor: Actor,
    ) -> io::Result<()> {
        self.run_inner(id, Some((created_unix_ms, epoch)), actor)
            .await
    }

    pub(super) async fn run_inner(
        &self,
        id: &str,
        expected: OptionTarget,
        actor: Actor,
    ) -> io::Result<()> {
        self.config.require_control()?;
        let handle = self.session_registry.handle(id)?;
        if handle.info().asset.is_none() {
            return Err(io::Error::other("load content before running"));
        }
        let mut native = handle.native.lock().await;
        check_lease(&handle, actor_client(actor))?;
        check_debug_target(expected, handle.info().created_unix_ms, native.epoch())?;
        if native.state() == SessionState::Paused {
            native.run().await?;
        }
        handle.set_playing(true);
        handle.record(actor, "run");
        Ok(())
    }

    /// Pause a session and return its status.
    pub async fn pause(&self, id: &str, actor: Actor) -> io::Result<serde_json::Value> {
        self.config.require_control()?;
        let handle = self.session_registry.handle(id)?;
        let mut native = handle.native.lock().await;
        check_lease(&handle, actor_client(actor))?;
        handle.set_playing(false);
        handle.record(actor, "pause");
        native.pause().await
    }

    /// Advance exactly `frames` (1-600) and stay paused.
    pub async fn advance(
        &self,
        id: &str,
        frames: u16,
        actor: Actor,
    ) -> io::Result<serde_json::Value> {
        self.config.require_control()?;
        let handle = self.session_registry.handle(id)?;
        let mut native = handle.native.lock().await;
        check_lease(&handle, actor_client(actor))?;
        handle.set_playing(false);
        pause_if_running(&mut native).await?;
        handle.record(actor, &format!("run_until {frames}"));
        native.advance(frames).await
    }

    /// Reset a session and return its status.
    pub async fn reset(&self, id: &str, actor: Actor) -> io::Result<serde_json::Value> {
        self.config.require_control()?;
        let handle = self.session_registry.handle(id)?;
        let mut native = handle.native.lock().await;
        check_lease(&handle, actor_client(actor))?;
        handle.set_playing(false);
        pause_if_running(&mut native).await?;
        handle.record(actor, "reset");
        handle.cancel_input(true);
        let result = native.reset().await?;
        observe(&handle, &native, &result);
        self.budgets.clear_recordings(id);
        self.settings_service.bump_revision();
        Ok(result)
    }

    /// Deliver one input state to a session under `owner`.
    pub async fn input(
        &self,
        id: &str,
        state: InputState,
        owner: &str,
        actor: Actor,
    ) -> io::Result<serde_json::Value> {
        self.config.require_control()?;
        let handle = self.session_registry.handle(id)?;
        let mut native = handle.native.lock().await;
        check_lease(&handle, actor_client(actor))?;
        if actor != Actor::Desktop {
            handle.record(actor, "input");
        }
        // A direct state supersedes anything still queued for this session.
        handle.cancel_input(true);
        let reply = native.input(state, owner).await?;
        super::recording::note_input(&handle, &native, state, owner, actor, &reply);
        Ok(reply)
    }

    /// Queue a complete live input state and return at once. The session's own input task
    /// delivers the newest state after the previous exchange, keeping short press/release
    /// transitions ([`supervision::Mailbox`]). Errors surface in telemetry, not here.
    pub fn submit_input(
        &self,
        id: &str,
        state: InputState,
        owner: &str,
        actor: Actor,
    ) -> io::Result<()> {
        self.config.require_control()?;
        state.validate()?;
        let handle = self.session_registry.handle(id)?;
        if handle.is_closed() {
            return Err(io::Error::other("session is stopping"));
        }
        // Refused here, not in the delivery task, so the caller learns it (lotus#60).
        if state.analog() && !handle.analog_input {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "this worker does not list analog_input; stick input would be ignored",
            ));
        }
        let mut mailbox = lock(&handle.mailbox, "SessionHandle.mailbox");
        let mut telemetry = handle.telemetry();
        mailbox.submit(
            super::supervision::Queued {
                state,
                owner: owner.to_string(),
                actor,
                submitted: Instant::now(),
            },
            &mut telemetry.input,
        );
        telemetry.input.pending = mailbox.len();
        drop(mailbox);
        handle.input_wake.notify_one();
        Ok(())
    }

    /// End a session. Secondary guest data is deleted; primary data persists.
    ///
    /// Bounded by [`CLOSE_DEADLINE`]: if a stalled exchange or a slow command still holds the
    /// session then, its worker's job is terminated through the kill switch, which fails the
    /// exchange and releases the session. The result is then `TimedOut`.
    pub async fn stop(&self, id: &str, actor: Actor) -> io::Result<()> {
        self.config.require_control()?;
        self.stop_session(id, actor).await
    }

    pub(super) async fn stop_session(&self, id: &str, actor: Actor) -> io::Result<()> {
        let handle = self.session_registry.handle(id)?;
        if !handle.close() {
            return Err(io::Error::other("session is already stopping"));
        }
        self.stop_claimed(id, actor, handle).await
    }

    pub(super) async fn stop_claimed(
        &self,
        id: &str,
        actor: Actor,
        handle: Arc<SessionHandle>,
    ) -> io::Result<()> {
        handle.set_playing(false);
        handle.record(actor, "stop");
        let started = Instant::now();
        let terminated =
            || io::Error::new(io::ErrorKind::TimedOut, "worker stop deadline; terminated");
        let mut forced = false;
        let mut native = match tokio::time::timeout(CLOSE_DEADLINE, handle.native.lock()).await {
            Ok(native) => native,
            Err(_) => {
                forced = lock(&handle.kill, "SessionHandle.kill").terminate();
                match tokio::time::timeout(RELEASE_DEADLINE, handle.native.lock()).await {
                    Ok(native) => native,
                    Err(_) => {
                        // A host-side operation (not an exchange) still holds the session.
                        // Its worker is gone; the handle and root lock go when it returns.
                        self.unregister(id);
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "session held by a host operation; worker terminated, cleanup deferred",
                        ));
                    }
                }
            }
        };
        let remaining = CLOSE_DEADLINE
            .saturating_sub(started.elapsed())
            .max(Duration::from_millis(250));
        let result = if native.state().is_active() {
            match tokio::time::timeout(remaining, native.stop()).await {
                Ok(result) => result,
                Err(_) => {
                    native.abort().await;
                    Err(terminated())
                }
            }
        } else if forced {
            Err(terminated())
        } else {
            Ok(())
        };
        let end = if result.is_ok() && native.state() == SessionState::Stopped {
            ScratchEnd::Clean
        } else {
            ScratchEnd::Abnormal
        };
        let worker_sha = native_api::metadata(&native)["identity"]["worker_sha256"]
            .as_str()
            .unwrap_or("")
            .to_string();
        drop(native);
        // Only a clean exit has written complete caches (SaveDriverPipelineDiskCache runs at
        // renderer shutdown); a crashed worker never publishes.
        if self.config.shader_seed && end == ScratchEnd::Clean && !worker_sha.is_empty() {
            let seeds = self.config.storage_root.join("shader-seed");
            let root = handle.root.clone();
            let _guard = self.shader_publish.lock().await;
            let published = tokio::task::spawn_blocking(move || {
                crate::shader_seed::publish(&seeds, &worker_sha, &root)
            })
            .await;
            if let Ok(Err(error)) | Err(error) = published.map_err(io::Error::other) {
                tracing::warn!("shader seed not published: {error}");
            }
        }
        // Both tasks observe `closed` at their next wake-up and never wait on another session.
        handle.drain_tasks().await;
        self.unregister(id);
        if matches!(
            lock(&handle.info, "SessionHandle.info").kind,
            SessionKind::Secondary { .. }
        ) {
            self.cards.discard_scratch(&handle.root, end)?;
        }
        result
    }

    pub(super) fn unregister(&self, id: &str) {
        let mut registry = lock(&self.session_registry.registry, "SessionRegistry.registry");
        registry.sessions.remove(id);
        registry.mounted.retain(|_, owner| owner != id);
        self.settings_service.bump_revision();
        drop(registry);
        self.budgets.release(id);
        self.presentation_focus.clear_focused(id);
        lock(
            &self.workspace_authority.workspace,
            "WorkspaceAuthority.workspace",
        )
        .remove(id);
    }

    /// Workload policy, budget holders, snapshot queue and memory for `lotus_status`.
    #[must_use]
    pub fn policy_status(&self) -> serde_json::Value {
        self.budgets.status(
            &self
                .session_registry
                .host_memory(self.config.policy.memory_reserve_mib),
            &self.session_registry.gpu_memory(&self.config.policy),
        )
    }

    /// Failure injection and emergency termination, limited to this session's job.
    pub async fn abort(&self, id: &str, actor: Actor) -> io::Result<()> {
        self.config.require_control()?;
        let handle = self.session_registry.handle(id)?;
        handle.set_playing(false);
        handle.record(actor, "abort");
        handle.native.lock().await.abort().await;
        Ok(())
    }

    /// Catalogue usage against the quota, per session.
    /// Stop every session concurrently and refuse new ones; used when a frontend closes.
    ///
    /// Each stop has its own deadline and forced termination ([`Self::stop`]), so the whole
    /// close is bounded by one worker's deadline, not by the session count. Returns each
    /// session's outcome; a stop still unfinished at the host deadline is abandoned and
    /// reported (its worker was already terminated).
    pub async fn close(self: &Arc<Self>) -> Vec<(String, io::Result<()>)> {
        self.session_registry.begin_closing();
        self.builds.cancel_all();
        let mut stops = tokio::task::JoinSet::new();
        let mut waiting: std::collections::BTreeSet<String> =
            self.session_registry.sessions().into_iter().collect();
        for id in &waiting {
            let host = self.clone();
            let id = id.clone();
            stops.spawn(async move {
                let result = host.stop_session(&id, Actor::Host).await;
                (id, result)
            });
        }
        let deadline = tokio::time::Instant::now()
            + CLOSE_DEADLINE
            + RELEASE_DEADLINE
            + Duration::from_secs(1);
        let mut outcomes = Vec::new();
        loop {
            match tokio::time::timeout_at(deadline, stops.join_next()).await {
                Ok(Some(Ok((id, result)))) => {
                    waiting.remove(&id);
                    outcomes.push((id, result));
                }
                Ok(Some(Err(error))) => {
                    outcomes.push((String::new(), Err(io::Error::other(error))));
                }
                Ok(None) => break,
                Err(_) => {
                    stops.abort_all();
                    break;
                }
            }
        }
        for id in waiting {
            outcomes.push((
                id,
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "host shutdown deadline reached before this stop finished",
                )),
            ));
        }
        self.builds.close().await;
        // The root lock is deliberately still held: `close` does not decide
        // when it is released. The owner of the host-state file releases it
        // last (desktop shutdown clears state first, then drops the lock
        // returned by `release_root`).
        outcomes
    }

    /// Replace the frontend's self-reported loop metrics (desktop only).
    pub fn set_frontend_metrics(&self, metrics: serde_json::Value) {
        *lock(&self.frontend_metrics, "Supervisor.frontend_metrics") = metrics;
    }

    /// Frontend counters collected since start, as JSON.
    #[must_use]
    pub fn frontend_metrics(&self) -> serde_json::Value {
        lock(&self.frontend_metrics, "Supervisor.frontend_metrics").clone()
    }

    /// Copy `card` into a new scratch root at one guest timeline point (#28).
    ///
    /// With a live primary on this host, its session is held for the whole copy: a running
    /// guest is paused, then `flush_storage` writes stdio buffers out. While a guest FS
    /// operation is still pending on a host thread, a guest that was running advances one
    /// frame and retries (up to [`QUIESCE_FRAMES`]); a guest the user paused is never advanced
    /// and the copy is refused instead. The primary resumes afterwards if it was playing.
    /// Without a primary the card is copied while primaries are refused; a card held by
    /// another LOTUS process is refused, since its writes cannot be coordinated.
    pub(super) async fn clone_card(&self, id: &str, card: &str) -> io::Result<PathBuf> {
        crate::card_store::validate_name(card)?;
        let primary = self.session_registry.await_primary(card).await?;
        let Some(primary) = primary else {
            let result = if self.cards.card_in_use(card)? {
                Err(io::Error::new(
                    io::ErrorKind::ResourceBusy,
                    format!("card '{card}' is mounted by another LOTUS process; its guest writes cannot be paused from here"),
                ))
            } else {
                let cards = self.cards.clone();
                let (id, card) = (id.to_string(), card.to_string());
                tokio::task::spawn_blocking(move || cards.create_scratch(&id, Some(&card)))
                    .await
                    .map_err(io::Error::other)?
            };
            let mut registry = lock(&self.session_registry.registry, "SessionRegistry.registry");
            if let Some(count) = registry.cloning.get_mut(card) {
                *count -= 1;
                if *count == 0 {
                    registry.cloning.remove(card);
                }
            }
            return result;
        };
        let handle = self
            .session_registry
            .handle(&primary)
            .map_err(|_| SessionRegistry::busy_error(card))?;
        let mut native = handle.native.lock().await;
        let resume = handle.is_playing();
        let result = async {
            pause_if_running(&mut native).await?;
            let mut frames = 0;
            loop {
                match native.flush_storage().await {
                    Ok(()) => break,
                    Err(error)
                        if error.kind() == io::ErrorKind::ResourceBusy
                            && resume
                            && frames < QUIESCE_FRAMES =>
                    {
                        native.advance(1).await?;
                        frames += 1;
                    }
                    Err(error) if error.kind() == io::ErrorKind::ResourceBusy => {
                        return Err(io::Error::new(
                            io::ErrorKind::ResourceBusy,
                            format!("card '{card}': {error}; the primary is paused mid-operation, run it briefly and retry"),
                        ))
                    }
                    Err(error) => return Err(error),
                }
            }
            let cards = self.cards.clone();
            let (id, card) = (id.to_string(), card.to_string());
            tokio::task::spawn_blocking(move || cards.create_scratch(&id, Some(&card)))
                .await
                .map_err(io::Error::other)?
        }
        .await;
        if resume && native.state() == SessionState::Paused {
            if let Err(error) = native.run().await {
                handle.set_playing(false);
                handle.telemetry().last_error = error.to_string();
            }
        }
        result
    }

    /// Copy the shader seed of `executable` into a root that has no `shaders/` yet.
    pub(super) async fn seed_shaders(
        &self,
        executable: &Path,
        root: &Path,
    ) -> io::Result<&'static str> {
        let seeds = self.config.storage_root.join("shader-seed");
        let (executable, root) = (executable.to_path_buf(), root.to_path_buf());
        tokio::task::spawn_blocking(move || {
            let sha = native_api::worker_hash(&executable)?;
            match crate::shader_seed::seed(&seeds, &sha, &root) {
                Ok(state) => Ok(state),
                Err(error) => {
                    tracing::warn!(
                        "shader seed unavailable, starting with an empty cache: {error}"
                    );
                    Ok("cold")
                }
            }
        })
        .await
        .map_err(io::Error::other)?
    }
}
