//! The Supervisor facade: owns the session registry and worker
//! lifetimes; settings, assets, recording, profiles and debug dispatch
//! live in their owner leaves and are reached through accessors.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use lotus_protocol::envelope::SessionUuid;
use sha2::{Digest, Sha256};

use crate::artifacts::ArtifactStore;
use crate::card_store::CardStore;
use crate::native_session::NativeSession;
use crate::telemetry::Telemetry;

use super::actor_client;
use super::asset_index::immediate_child;
use super::asset_index::scan_assets;
use super::asset_index::AssetIndex;
use super::canonical;
use super::check_debug_target;
use super::check_lease;
use super::host_config::HostConfig;
use super::labeled;
use super::lock;
use super::observe;
use super::pause_if_running;
use super::session_handle::SessionHandle;
use super::session_handle::SessionSettings;
use super::unix_ms;
use super::validate_profile;
use super::Actor;
use super::Artifact;
use super::DebugCancellation;
use super::Frame;
use super::InputState;
use super::NewArtifact;
use super::OptionTarget;
use super::Reservation;
use super::ScratchEnd;
use super::SessionInfo;
use super::SessionKind;
use super::SessionRegistry;
use super::SessionState;
use super::SourceRoot;
use super::CLOSE_DEADLINE;
use super::MAX_SESSIONS_LIMIT;
use super::MOUNT_WAIT;
use super::QUIESCE_FRAMES;
use super::RELEASE_DEADLINE;

/// No shell execution, arbitrary caller paths or remote listener.
pub struct Supervisor {
    pub(super) config: HostConfig,
    pub(super) cards: CardStore,
    pub(super) session_registry: SessionRegistry,
    pub(super) artifacts: Mutex<ArtifactStore>,
    /// Content approved interactively by the desktop user, durable per storage root.
    pub(super) catalog: crate::asset_catalog::AssetCatalog,
    /// Cached enumerated catalog and directory errors, refreshed off the frontend loop.
    pub(super) asset_index: AssetIndex,
    pub(super) builds: Arc<crate::build::Builds>,
    pub(super) focus_request: Mutex<Option<String>>,
    /// Session holding exclusive audio focus, by the latest request.
    pub(super) audio_focus: Mutex<Option<String>>,
    /// Set by [`Supervisor::close`]; refuses new sessions.
    pub(super) closing: AtomicBool,
    /// Loop cadence and latency reported by a windowed frontend; null when headless.
    pub(super) frontend_metrics: Mutex<serde_json::Value>,
    /// Serializes shader seed publication between concurrent clean stops.
    pub(super) shader_publish: tokio::sync::Mutex<()>,
    /// Holders of the expensive-tool budgets and the snapshot slots.
    pub(super) budgets: Arc<crate::policy::Budgets>,
    /// Session whose worker runs at raised priority (`policy.focus_priority`).
    pub(super) focused: Mutex<Option<String>>,
    /// Saved global and card settings (lotus#51).
    pub(super) settings: crate::settings_store::SettingsStore,
    /// Keep saves and subsequent live updates in the same order within this host.
    pub(super) settings_edits: tokio::sync::Mutex<()>,
    /// Bumped by every settings or input-preset change, so a frontend knows when to
    /// re-resolve input layouts (lotus#63).
    pub(super) settings_revision: AtomicU64,
    /// Persistent notes and scoped references owned by this storage root.
    pub(super) investigations: crate::investigation::InvestigationStore,
    /// Window layout (lotus#67). Lock order: `registry`, then `workspace`.
    pub(super) workspace: Mutex<crate::workspace::Workspace>,
    pub(super) workspace_resolved: Mutex<Option<crate::workspace::Resolved>>,
    /// Set by a windowed frontend; headless hosts refuse workspace changes.
    pub(super) workspace_available: AtomicBool,
    /// Host-lifetime ownership of the canonical storage root. Held until this host, and with
    /// it every session, is gone; stores and worker roots are only touched after it is taken.
    /// [`Supervisor::close`] drops it, so a restarted host may open the same root while the
    /// closing frontend still holds this value.
    pub(super) ownership: Mutex<Option<crate::root_lock::HostLock>>,
    /// The lock path, kept for [`Supervisor::ownership_path`] after the guard is released.
    pub(super) ownership_path: PathBuf,
}

/// Borrowed local approvals for one render (see `Supervisor::local_approvals`).
pub struct LocalApprovals<'a> {
    document: MutexGuard<'a, crate::asset_catalog::Document>,
}

impl LocalApprovals<'_> {
    /// Approved files, by handle.
    #[must_use]
    pub fn files(&self) -> &BTreeMap<String, PathBuf> {
        &self.document.assets
    }

    /// Approved directories, by handle.
    #[must_use]
    pub fn directories(&self) -> &BTreeMap<String, PathBuf> {
        &self.document.directories
    }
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
        if !(1..=MAX_SESSIONS_LIMIT).contains(&config.max_sessions) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("max_sessions must be in 1..={MAX_SESSIONS_LIMIT}"),
            ));
        }
        validate_profile(&config.profile)?;
        config.worker = canonical("worker", &config.worker)?;
        for (name, worker) in &mut config.workers {
            *worker = canonical(&format!("workers[\"{name}\"]"), worker)?;
        }
        for (handle, path) in &mut config.assets {
            *path = canonical(&format!("assets[\"{handle}\"]"), path)?;
        }
        for (handle, path) in &mut config.asset_directories {
            if handle.is_empty() || handle.contains(['/', '\\']) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "asset directory handles cannot be empty or contain separators",
                ));
            }
            // A directory may be configured before it exists (a build output folder). It
            // lists nothing until created and is canonicalized again on every use.
            *path = std::path::absolute(&*path).map_err(|error| {
                labeled(&format!("asset_directories[\"{handle}\"]"), path, error)
            })?;
        }
        fs::create_dir_all(&config.storage_root)
            .map_err(|error| labeled("storage_root", &config.storage_root, error))?;
        config.storage_root = canonical("storage_root", &config.storage_root)?;
        // Ownership precedes every store: ArtifactStore::open removes files on the assumption
        // that no other catalog can name them, which is only true once the root is ours.
        let ownership = match ownership {
            Some(ownership) => ownership,
            None => crate::root_lock::HostLock::acquire(&config.storage_root)?,
        };
        let ownership_path = ownership.path().to_path_buf();
        for (name, profile) in &mut config.build_profiles {
            *profile = crate::build::validate(name, profile)?;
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
        let asset_index = AssetIndex::new(scan_assets(&config, &catalog, &builds));
        Ok(Self {
            settings,
            investigations: crate::investigation::InvestigationStore::new(&config.storage_root),
            config,
            cards,
            session_registry: SessionRegistry::default(),
            artifacts: Mutex::new(artifacts),
            asset_index,
            catalog,
            builds,
            focus_request: Mutex::default(),
            audio_focus: Mutex::default(),
            closing: AtomicBool::new(false),
            frontend_metrics: Mutex::default(),
            shader_publish: tokio::sync::Mutex::default(),
            budgets: Arc::new(crate::policy::Budgets::new(policy)),
            focused: Mutex::default(),
            workspace: Mutex::default(),
            workspace_resolved: Mutex::default(),
            workspace_available: AtomicBool::new(false),
            settings_edits: tokio::sync::Mutex::new(()),
            settings_revision: AtomicU64::new(0),
            ownership: Mutex::new(Some(ownership)),
            ownership_path,
        })
    }

    /// Path of the root-ownership lock this host held or holds.
    #[must_use]
    pub fn ownership_path(&self) -> &Path {
        &self.ownership_path
    }

    #[must_use]
    pub fn max_sessions(&self) -> usize {
        self.config.max_sessions
    }

    #[must_use]
    pub fn allows_control(&self) -> bool {
        self.config.allow_control
    }

    pub fn require_control(&self) -> io::Result<()> {
        if self.config.allow_control {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "host has not enabled control for this client",
            ))
        }
    }

    pub fn investigations(&self) -> io::Result<Vec<crate::investigation::Investigation>> {
        self.investigations.list()
    }

    pub fn investigation(&self, id: &str) -> io::Result<crate::investigation::InvestigationView> {
        let record = self.investigations.get(id)?;
        Ok(crate::investigation::InvestigationView::new(self, record))
    }

    pub fn create_investigation(
        &self,
        details: crate::investigation::InvestigationDetails,
    ) -> io::Result<crate::investigation::Investigation> {
        self.require_control()?;
        self.investigations.create(details)
    }

    pub fn update_investigation(
        &self,
        id: &str,
        expected_revision: u64,
        details: crate::investigation::InvestigationDetails,
    ) -> io::Result<crate::investigation::Investigation> {
        self.require_control()?;
        self.investigations.update(id, expected_revision, details)
    }

    /// Restore one definition after checking the saved revision, live target,
    /// debugger lease and verified executable. The guest must already be paused.
    pub async fn restore_investigation_breakpoint(
        self: &Arc<Self>,
        id: String,
        expected_revision: u64,
        index: usize,
        target: &crate::investigation::SessionReference,
        actor: Actor,
    ) -> io::Result<serde_json::Value> {
        self.require_control()?;
        let host = self.clone();
        let record = tokio::task::spawn_blocking(move || host.investigations.get(&id))
            .await
            .map_err(io::Error::other)??;
        record.check_revision(expected_revision)?;
        let breakpoint = record.details.breakpoints.get(index).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "unknown investigation breakpoint index",
            )
        })?;
        let handle = self.session_registry.handle(&target.session)?;
        let mut native = handle.native.lock().await;
        check_debug_target(
            Some((target.created_unix_ms, target.epoch)),
            handle.info().created_unix_ms,
            native.epoch(),
        )?;
        if self.is_closing() || handle.is_closed() {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "debug session is stopping",
            ));
        }
        check_lease(&handle, actor_client(actor))?;
        if native.state() != SessionState::Paused || handle.is_playing() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "pause the guest before restoring an investigation breakpoint",
            ));
        }
        let mut restored = crate::source_debug::restore(
            &handle.symbols,
            &handle.source_breakpoints,
            &mut native,
            breakpoint,
        )
        .await?;
        restored["investigation"] = record.id.into();
        restored["investigation_revision"] = record.revision.into();
        handle.record(actor, "restore_investigation_breakpoint");
        Ok(restored)
    }

    /// Check a debugger target against the latest published worker state without
    /// waiting for its IPC lock. Scoped dispatch also checks the live epoch.
    pub fn debug_target_current(&self, id: &str, expected: (u64, u64)) -> bool {
        !self.is_closing()
            && self.session_registry.handle(id).is_ok_and(|handle| {
                !handle.is_closed() && handle.info().created_unix_ms == expected.0 && {
                    let telemetry = handle.telemetry();
                    telemetry.state.is_active() && telemetry.epoch == expected.1
                }
            })
    }

    /// Read the live or failed worker's identity without issuing a guest command.
    /// A busy worker or changed epoch leaves the identity unavailable.
    pub fn investigation_target_identity(
        &self,
        target: &crate::investigation::SessionReference,
    ) -> Option<serde_json::Value> {
        let handle = self.session_registry.handle(&target.session).ok()?;
        let native = handle.native.try_lock().ok()?;
        if handle.info().created_unix_ms != target.created_unix_ms || native.epoch() != target.epoch
        {
            return None;
        }
        let metadata = native.metadata();
        let settings = native.settings_values();
        let source = metadata["identity"]["source"].as_str().filter(|source| {
            source.len() == 40 && source.bytes().all(|byte| byte.is_ascii_hexdigit())
        });
        Some(serde_json::json!({
            "worker_sha256": metadata["identity"]["worker_sha256"],
            "worker_source": source,
            "profile_sha256": (!native.profile_hash().is_empty()).then(|| native.profile_hash()),
            "content_sha256": native.content_identity()["sha256"],
            "options": {
                "is_new_3ds": settings.get("is_new_3ds").and_then(serde_json::Value::as_bool),
                "use_cpu_jit": settings.get("use_cpu_jit").and_then(serde_json::Value::as_bool),
                "graphics_api": settings.get("graphics_api").and_then(serde_json::Value::as_u64),
            },
        }))
    }

    /// The session registry: live handles, pending creations, card mounts.
    #[must_use]
    pub fn session_registry(&self) -> &SessionRegistry {
        &self.session_registry
    }

    /// The host configuration this supervisor runs with (paths canonicalized).
    #[must_use]
    pub fn config(&self) -> &HostConfig {
        &self.config
    }

    /// Build an explicitly approved regression profile with tighter resource limits.
    #[cfg(windows)]
    pub async fn build_regression_fixture(&self, name: &str) -> io::Result<RegressionFixture> {
        self.require_control()?;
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

    pub fn cards(&self) -> io::Result<Vec<String>> {
        self.cards.list()
    }

    /// Approved content handles: configured, directory-listed, locally approved, in the
    /// application content directory, and build results. Reads the cached snapshot.
    #[must_use]
    pub fn assets(&self) -> Vec<String> {
        lock(&self.asset_index.snapshot).handles.clone()
    }

    /// Configured and user-approved asset directories that cannot be listed now.
    #[must_use]
    pub fn unavailable_asset_directories(&self) -> BTreeMap<String, String> {
        lock(&self.asset_index.snapshot).unavailable.clone()
    }

    /// The application-owned content directory (`<storage_root>/content`).
    #[must_use]
    pub fn content_directory(&self) -> &Path {
        self.catalog.content()
    }

    /// Local approvals for Settings: files and directories, by handle.
    /// Borrows the catalog under its lock for the guard's lifetime, so a
    /// render reads both maps without cloning (E5).
    #[must_use]
    pub fn local_approvals(&self) -> LocalApprovals<'_> {
        LocalApprovals {
            document: self.catalog.approvals(),
        }
    }

    /// Request a rescan from the refresh worker. Coalesces with a scan in flight.
    pub fn refresh_assets(&self) {
        self.asset_index.request();
    }

    /// Scan now on the calling thread and publish the result. Blocks for
    /// the scan's duration: for tests and hosts without a refresh worker
    /// only. Approvals use `asset_index.request()` instead (E5).
    pub fn rescan_assets_now(&self) {
        let snapshot = scan_assets(&self.config, &self.catalog, &self.builds);
        let generation = self.asset_index.dirty.load(Ordering::Acquire);
        self.asset_index.publish(snapshot, generation);
    }

    /// Start the bounded refresh worker. No-op if one is already running.
    pub fn start_asset_refresh(self: &Arc<Self>) {
        self.asset_index.start(Arc::downgrade(self));
    }

    /// Approve a file chosen by the local desktop user. Never reachable from MCP. The
    /// approval is durable before it becomes usable.
    pub fn approve_local_asset(&self, path: &Path) -> io::Result<String> {
        let handle = self.catalog.approve_file(path)?;
        // The listing catches up on the refresh worker; resolve_asset
        // already rechecks the catalog, so the file loads at once (E5).
        self.asset_index.request();
        Ok(handle)
    }

    /// Approve a directory whose direct `.3dsx` children become `<handle>/<file>`.
    pub fn approve_asset_directory(&self, path: &Path) -> io::Result<String> {
        let handle = self.catalog.approve_directory(path)?;
        self.asset_index.request();
        Ok(handle)
    }

    /// Revoke a local approval. Configuration handles are not revocable here.
    pub fn revoke_asset(&self, handle: &str) -> io::Result<bool> {
        let revoked = self.catalog.revoke(handle)?;
        if revoked {
            self.asset_index.request();
        }
        Ok(revoked)
    }

    /// Full local failure report of a session's worker, including log tails. For the local
    /// desktop user only; never exposed through MCP. Waits for the session lock.
    pub async fn failure_report(&self, id: &str) -> io::Result<Option<String>> {
        let handle = self.session_registry.handle(id)?;
        let native = handle.native.lock().await;
        native
            .failure()
            .map(|report| serde_json::to_string_pretty(report).map_err(io::Error::other))
            .transpose()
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
        self.require_control()?;
        let content = asset.map(|handle| self.resolve_asset(handle)).transpose()?;
        let id = SessionUuid::generate().to_string();
        self.host_memory().admit()?;
        let reservation = self.reserve(&id, &kind)?;
        let root = match &kind {
            SessionKind::Primary { card } => self.cards.primary_root(card)?,
            SessionKind::Secondary { parent: None } => self.cards.create_scratch(&id, None)?,
            SessionKind::Secondary { parent: Some(card) } => {
                let _slot = self.budgets.snapshot("card copy").await?;
                self.clone_card(&id, card).await?
            }
        };
        // Global, then the card's overrides (a primary's own card, a secondary's parent),
        // then the host profile. A secondary keeps this snapshot for its lifetime (lotus#51).
        let resolved = match seed {
            Some(_) => None,
            None => {
                let card = match &kind {
                    SessionKind::Primary { card } => Some(card.as_str()),
                    SessionKind::Secondary { parent } => parent.as_deref(),
                };
                match self.settings.resolve(card) {
                    Ok(resolution) => Some(resolution),
                    Err(error) => {
                        if matches!(kind, SessionKind::Secondary { .. }) {
                            let _ = self.cards.discard_scratch(&root, ScratchEnd::Abnormal);
                        }
                        return Err(error);
                    }
                }
            }
        };
        let resolved_profile = resolved
            .as_ref()
            .map(crate::settings_store::Resolution::profile);
        let launch = Instant::now();
        let executable = worker.unwrap_or(&self.config.worker);
        let mut shader_state = "off";
        let started = async {
            if let Some((source, _)) = seed {
                crate::card_store::copy_checkpoint_root(source, &root)?;
            }
            if self.config.shader_seed {
                shader_state = self.seed_shaders(executable, &root).await?;
            }
            let mut native = NativeSession::spawn(executable, &root).await?;
            let profile = match (seed, &resolved_profile) {
                (Some((_, profile)), _) => profile,
                (None, Some(profile)) => profile,
                (None, None) => &self.config.profile,
            };
            let gpu_refusal = self.gpu_memory().refusal();
            // An explicit Vulkan profile is refused under GPU pressure; Vulkan only preferred
            // starts on software before load, the restartable boundary prefer_vulkan already
            // falls back at (lotus#46).
            let explicit_vulkan = matches!(
                profile.get("graphics_api"),
                Some(lotus_protocol::debug::SettingValue::Integer(2))
            );
            if let (true, Some(refusal)) = (explicit_vulkan, &gpu_refusal) {
                let _ = native.stop().await;
                return Err(io::Error::new(io::ErrorKind::OutOfMemory, refusal.clone()));
            }
            if let Err(error) = native.apply_profile(profile).await {
                let _ = native.stop().await;
                return Err(error);
            }
            if seed.is_none()
                && self.config.prefer_vulkan
                && native.has_settings()
                && !profile.contains_key("graphics_api")
            {
                let chosen = match &gpu_refusal {
                    Some(refusal) => native.start_on_software(refusal.clone()).await,
                    None => native.prefer_vulkan().await,
                };
                if let Err(error) = chosen {
                    let _ = native.stop().await;
                    return Err(error);
                }
            }
            let loaded = if let Some(content) = &content {
                match self.load_with_gpu_admission(&mut native, content).await {
                    Ok(status) => Some(status),
                    Err(error) => {
                        let _ = native.stop().await;
                        return Err(error);
                    }
                }
            } else {
                None
            };
            Ok((native, loaded))
        }
        .await;
        let (native, loaded) = match started {
            Ok(result) => result,
            Err(error) => {
                if matches!(kind, SessionKind::Secondary { .. }) {
                    let _ = self.cards.discard_scratch(&root, ScratchEnd::Abnormal);
                }
                return Err(error);
            }
        };
        let info = SessionInfo {
            id: id.clone(),
            kind,
            asset: asset.map(str::to_string),
            created_unix_ms: unix_ms(),
        };
        let mut telemetry = Telemetry::new();
        if let Some(status) = &loaded {
            telemetry.observe(status, native.state(), native.epoch(), Instant::now());
        }
        telemetry.state = native.state();
        telemetry.epoch = native.epoch();
        telemetry.backend_name = native.backend_name().to_owned();
        telemetry.pid = native.pid();
        telemetry.worker_features = Arc::new(native.features().clone());
        telemetry.startup_ms = launch.elapsed().as_secs_f64() * 1e3;
        telemetry.shader_seed = shader_state.to_string();
        telemetry.record(actor, "create");
        let kill = native.kill_switch();
        let analog_input = native
            .features()
            .contains(lotus_protocol::capabilities::feature::ANALOG_INPUT);
        let handle = Arc::new(SessionHandle {
            info: Mutex::new(info.clone()),
            budgets: self.budgets.clone(),
            root,
            native: tokio::sync::Mutex::new(native),
            telemetry: Mutex::new(telemetry),
            playing: AtomicBool::new(false),
            lease: Mutex::new(None),
            symbols: Mutex::default(),
            symbol_generation: AtomicU64::new(0),
            source_breakpoints: Mutex::default(),
            previewed: Mutex::new(None),
            closed: AtomicBool::new(false),
            wake: tokio::sync::Notify::new(),
            input_wake: tokio::sync::Notify::new(),
            mailbox: Mutex::default(),
            tasks: Mutex::default(),
            kill,
            analog_input,
            settings: Mutex::new(SessionSettings {
                snapshot: resolved,
                runtime: BTreeMap::new(),
            }),
            recording: Mutex::default(),
        });
        handle.start();
        reservation.commit(handle);
        self.settings_revision.fetch_add(1, Ordering::AcqRel);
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
        self.require_control()?;
        let content = self.resolve_asset(asset)?;
        let handle = self.session_registry.handle(id)?;
        let mut native = handle.native.lock().await;
        check_lease(&handle, actor_client(actor))?;
        check_debug_target(expected, handle.info().created_unix_ms, native.epoch())?;
        handle.set_playing(false);
        pause_if_running(&mut native).await?;
        handle.cancel_input(true);
        let status = self.load_with_gpu_admission(&mut native, &content).await?;
        observe(&handle, &native, &status);
        self.rebind_source_breakpoints(&handle, &mut native).await;
        self.budgets.clear_recordings(id);
        lock(&handle.info).asset = Some(asset.to_string());
        self.settings_revision.fetch_add(1, Ordering::AcqRel);
        handle.record(actor, "load");
        Ok((handle.info(), native.epoch()))
    }

    pub(super) async fn load_with_gpu_admission(
        &self,
        native: &mut NativeSession,
        content: &Path,
    ) -> io::Result<serde_json::Value> {
        if native.needs_vulkan_admission_for_load() {
            if let Some(refusal) = self.gpu_memory().refusal() {
                native.apply_vulkan_refusal(refusal).await?;
            }
        }
        native.load(content).await
    }

    pub(super) fn known_card(&self, card: &str) -> io::Result<()> {
        crate::card_store::validate_name(card)?;
        if self.cards.list()?.iter().any(|known| known == card) {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("unknown card '{card}'"),
        ))
    }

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
        self.require_control()?;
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

    pub async fn pause(&self, id: &str, actor: Actor) -> io::Result<serde_json::Value> {
        self.require_control()?;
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
        self.require_control()?;
        let handle = self.session_registry.handle(id)?;
        let mut native = handle.native.lock().await;
        check_lease(&handle, actor_client(actor))?;
        handle.set_playing(false);
        pause_if_running(&mut native).await?;
        handle.record(actor, &format!("run_until {frames}"));
        native.advance(frames).await
    }

    pub async fn reset(&self, id: &str, actor: Actor) -> io::Result<serde_json::Value> {
        self.require_control()?;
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
        self.settings_revision.fetch_add(1, Ordering::AcqRel);
        Ok(result)
    }

    pub async fn input(
        &self,
        id: &str,
        state: InputState,
        owner: &str,
        actor: Actor,
    ) -> io::Result<serde_json::Value> {
        self.require_control()?;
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
        self.require_control()?;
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
        let mut mailbox = lock(&handle.mailbox);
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
        self.require_control()?;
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
                forced = lock(&handle.kill).terminate();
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
        let worker_sha = native.metadata()["identity"]["worker_sha256"]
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
        let tasks = std::mem::take(&mut *lock(&handle.tasks));
        for task in tasks {
            let _ = tokio::time::timeout(Duration::from_secs(1), task).await;
        }
        self.unregister(id);
        if matches!(lock(&handle.info).kind, SessionKind::Secondary { .. }) {
            self.cards.discard_scratch(&handle.root, end)?;
        }
        result
    }

    pub(super) fn unregister(&self, id: &str) {
        let mut registry = lock(&self.session_registry.registry);
        registry.sessions.remove(id);
        registry.mounted.retain(|_, owner| owner != id);
        self.settings_revision.fetch_add(1, Ordering::AcqRel);
        drop(registry);
        self.budgets.release(id);
        let mut focused = lock(&self.focused);
        if focused.as_deref() == Some(id) {
            *focused = None;
        }
        drop(focused);
        lock(&self.workspace).remove(id);
    }

    /// Host memory as admission sees it: the largest worker working set as the estimate.
    #[must_use]
    pub fn host_memory(&self) -> crate::policy::Memory {
        let largest = self
            .session_registry()
            .summaries()
            .iter()
            .filter_map(|summary| summary.telemetry.memory_bytes)
            .max();
        crate::policy::Memory::measure(self.config.policy.memory_reserve_mib, largest)
    }

    /// Device-local GPU memory over running Vulkan sessions (lotus#46).
    #[must_use]
    pub fn gpu_memory(&self) -> crate::policy::GpuMemory {
        let summaries = self.session_registry.summaries();
        let policy = &self.config.policy;
        let now = Instant::now();
        crate::policy::GpuMemory::measure(
            policy.gpu_admission,
            policy.gpu_reserve_mib,
            summaries
                .iter()
                .filter_map(|summary| summary.telemetry.gpu_memory_for_admission(now)),
        )
    }

    /// Workload policy, budget holders, snapshot queue and memory for `lotus_status`.
    #[must_use]
    pub fn policy_status(&self) -> serde_json::Value {
        self.budgets.status(&self.host_memory(), &self.gpu_memory())
    }

    /// The session a person is looking at (desktop selection, `lotus_focus_session`). With
    /// `policy.focus_priority` its worker runs in the above-normal priority class and the
    /// previously focused worker returns to normal. Nothing changes otherwise.
    pub fn set_focus(&self, id: &str) {
        if !self.config.policy.focus_priority {
            return;
        }
        let previous = lock(&self.focused).replace(id.to_string());
        if previous.as_deref() == Some(id) {
            return;
        }
        for (session, raised) in previous
            .iter()
            .map(|p| (p.as_str(), false))
            .chain([(id, true)])
        {
            let Some(pid) = self
                .session_registry()
                .summary(session)
                .ok()
                .and_then(|s| s.telemetry.pid)
            else {
                continue;
            };
            // The supervisor holds the child's process handle, so this PID is not reused.
            if let Err(error) = crate::policy::set_priority(pid, raised) {
                tracing::warn!("worker {pid} priority not changed: {error}");
            }
        }
    }

    /// Failure injection and emergency termination, limited to this session's job.
    pub async fn abort(&self, id: &str, actor: Actor) -> io::Result<()> {
        self.require_control()?;
        let handle = self.session_registry.handle(id)?;
        handle.set_playing(false);
        handle.record(actor, "abort");
        handle.native.lock().await.abort().await;
        Ok(())
    }

    /// Query the worker at a safe point and refresh gauges.
    pub async fn status(&self, id: &str) -> io::Result<serde_json::Value> {
        let handle = self.session_registry.handle(id)?;
        let mut native = handle.native.lock().await;
        let status = native.status().await?;
        observe(&handle, &native, &status);
        Ok(status)
    }

    pub(crate) fn publish(
        &self,
        session: &str,
        batch: Vec<NewArtifact>,
    ) -> io::Result<Vec<Artifact>> {
        if batch
            .iter()
            .any(|item| item.bytes.len() as u64 > crate::artifacts::MAX_ARTIFACT_BYTES)
        {
            return Err(io::Error::other("artifact byte quota reached"));
        }
        let live = self.session_registry.sessions();
        let total = batch.iter().map(|item| item.bytes.len() as u64).sum();
        let (reservation, directory, retry) = {
            let mut store = lock(&self.artifacts);
            let reservation = store.reserve(session, batch.len(), total, &live, Instant::now())?;
            let retry = store.take_undeleted();
            (reservation, store.directory().to_path_buf(), retry)
        };
        // Evictions are committed; a file that cannot be deleted now is retried next publish.
        let undeleted: Vec<PathBuf> = retry
            .into_iter()
            .chain(reservation.evicted.iter().cloned())
            .filter(|path| {
                fs::remove_file(path).is_err_and(|error| error.kind() != io::ErrorKind::NotFound)
            })
            .collect();
        if !undeleted.is_empty() {
            lock(&self.artifacts).defer_delete(undeleted);
        }
        match crate::artifacts::write_batch(&directory, session, batch) {
            Ok(written) => Ok(lock(&self.artifacts).commit(&reservation, written, Instant::now())),
            Err(error) => {
                lock(&self.artifacts).abandon(&reservation);
                Err(error)
            }
        }
    }

    /// Host presentation policy; never pauses the guest or changes deterministic capture.
    pub async fn focus_audio(&self, id: &str, enabled: bool) -> io::Result<serde_json::Value> {
        use lotus_protocol::debug::DebugCommand;
        self.require_control()?;
        let handle = self.session_registry.handle(id)?;
        // The latest request owns focus at once (#45). Exchanges on one worker are FIFO on
        // its session lock, so a later hand-off away from `id` is applied after this one.
        // The previous holder is muted concurrently: a stalled worker delays only its own
        // mute, and may keep audio until it answers.
        let previous = {
            let mut focus = lock(&self.audio_focus);
            if enabled {
                focus.replace(id.to_string()).filter(|old| old != id)
            } else {
                if focus.as_deref() == Some(id) {
                    *focus = None;
                }
                None
            }
        };
        let mute = async {
            let Some(old) =
                previous.and_then(|previous| self.session_registry.handle(&previous).ok())
            else {
                return Ok(serde_json::Value::Null);
            };
            let mut native = old.native.lock().await;
            native
                .debug(&DebugCommand::AudioFocus { enabled: false })
                .await
        };
        let apply = async {
            handle
                .native
                .lock()
                .await
                .debug(&DebugCommand::AudioFocus { enabled })
                .await
        };
        let (muted, result) = tokio::join!(mute, apply);
        if result.is_err() && enabled {
            let mut focus = lock(&self.audio_focus);
            if focus.as_deref() == Some(id) {
                *focus = None;
            }
        }
        let result = result?;
        muted?;
        Ok(result)
    }

    pub async fn registers(&self, id: &str, core: u32) -> io::Result<serde_json::Value> {
        let handle = self.session_registry.handle(id)?;
        let mut native = handle.native.lock().await;
        native.registers(core).await
    }

    pub async fn memory(
        &self,
        id: &str,
        address: u32,
        length: u16,
    ) -> io::Result<serde_json::Value> {
        let handle = self.session_registry.handle(id)?;
        let mut native = handle.native.lock().await;
        native.memory(address, length).await
    }

    /// Make the next [`Self::preview`] capture even if the paused session is unchanged
    /// (a frontend that dropped its images, e.g. after switching sessions).
    pub fn forget_preview(&self, id: &str) {
        if let Ok(handle) = self.session_registry.handle(id) {
            *lock(&handle.previewed) = None;
        }
    }

    /// Latest screens for display, or `None` when the session is busy, blank, or paused
    /// with nothing new since the last preview.
    pub async fn preview(&self, id: &str) -> Option<Vec<Frame>> {
        let handle = self.session_registry.handle(id).ok()?;
        let mut native = handle.native.try_lock().ok()?;
        let (frames, epoch) = {
            let telemetry = handle.telemetry();
            (telemetry.frames, native.epoch())
        };
        if !matches!(native.state(), SessionState::Running | SessionState::Paused) || frames == 0 {
            return None;
        }
        // Between bounded runs, keep polling for completed readbacks without a GPU wait.
        // A manual stop needs one exact frame until its frame or epoch changes.
        let key = (epoch, frames);
        let playing = handle.is_playing();
        let paused = !playing && native.state() == SessionState::Paused;
        if paused && *lock(&handle.previewed) == Some(key) {
            return None;
        }
        let preview = native.preview_with_policy(playing).await;
        handle.telemetry().preview = native.preview_metrics().clone();
        let (captured, shown) = preview.ok()?;
        // A tile can be shown again at the same paused frame after forget_preview.
        // The worker's ring may reuse the exact slot even though the tile has no image.
        let deliver = native.preview_metrics().fresh
            || (paused && shown == Some(frames) && !captured.is_empty());
        *lock(&handle.previewed) = (paused && deliver).then_some(key);
        deliver.then_some(captured)
    }

    pub async fn capture(&self, id: &str) -> io::Result<Vec<Artifact>> {
        self.capture_scaled(id, 1).await
    }
    pub async fn capture_scaled(&self, id: &str, scale: u32) -> io::Result<Vec<Artifact>> {
        let frames = self.capture_frames(id, scale).await?;
        let batch = frames
            .into_iter()
            .map(|frame| NewArtifact {
                bytes: frame.bgra,
                screen: frame.lease.screen,
                width: frame.lease.width,
                height: frame.lease.height,
                mime_type: "application/octet-stream".into(),
                extension: "bgra",
            })
            .collect();
        self.publish(id, batch)
    }

    /// Capture owned, exact pixels using the same size and lease checks as artifact capture.
    pub async fn capture_frames(&self, id: &str, scale: u32) -> io::Result<Vec<Frame>> {
        let handle = self.session_registry.handle(id)?;
        let frames = handle.native.lock().await.capture_scaled(scale).await?;
        Ok(frames)
    }

    #[must_use]
    pub fn artifacts(&self) -> Vec<Artifact> {
        lock(&self.artifacts).list()
    }

    /// Resolve only catalogued immutable captures, never interpret a URI as a path. An
    /// evicted or released URI fails with `NotFound` and says so.
    pub fn read_artifact(&self, uri: &str) -> io::Result<Vec<u8>> {
        let (artifact, path) = lock(&self.artifacts).open_artifact(uri)?;
        let file = fs::File::open(path).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                io::Error::new(io::ErrorKind::NotFound, "artifact expired while being read")
            } else {
                error
            }
        })?;
        let mut data = Vec::new();
        file.take(artifact.bytes as u64 + 1)
            .read_to_end(&mut data)?;
        if data.len() != artifact.bytes || format!("{:x}", Sha256::digest(&data)) != artifact.sha256
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "artifact identity mismatch",
            ));
        }
        Ok(data)
    }

    /// Read bounded desktop captures with cancellation points between disk reads.
    pub fn read_debug_artifact(
        &self,
        session: &str,
        uri: &str,
        limit: usize,
        cancellation: &DebugCancellation,
    ) -> io::Result<Vec<u8>> {
        cancellation.check()?;
        let (artifact, path) = lock(&self.artifacts).open_artifact(uri)?;
        if artifact.session != session {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "capture artifact belongs to another session",
            ));
        }
        if artifact.bytes > limit {
            return Err(io::Error::other("desktop artifact exceeds size limit"));
        }
        let mut file = fs::File::open(path)?;
        let mut data = Vec::with_capacity(artifact.bytes);
        let mut hash = Sha256::new();
        let mut buffer = [0; 64 * 1024];
        loop {
            cancellation.check()?;
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            if read > artifact.bytes - data.len() {
                return Err(io::Error::other("artifact identity mismatch"));
            }
            hash.update(&buffer[..read]);
            data.extend_from_slice(&buffer[..read]);
        }
        if data.len() != artifact.bytes || format!("{:x}", hash.finalize()) != artifact.sha256 {
            return Err(io::Error::other("artifact identity mismatch"));
        }
        Ok(data)
    }

    /// Delete artifacts now. All URIs must be catalogued, or nothing is released.
    pub fn release_artifacts(&self, uris: &[String]) -> io::Result<usize> {
        self.require_control()?;
        let files = lock(&self.artifacts).release(uris)?;
        for path in &files {
            let _ = fs::remove_file(path);
        }
        Ok(files.len())
    }

    /// Publish files a debug command wrote below the session root (`gpu/`, `audio/`,
    /// `movies/`, `content/`) as host artifacts, replacing `result.artifacts`.
    pub(super) fn import_debug_artifacts(
        &self,
        id: &str,
        root: &Path,
        result: &mut serde_json::Value,
    ) -> io::Result<()> {
        let Some(files) = result["artifacts"].as_array() else {
            return Ok(());
        };
        if files.len() > crate::artifacts::MAX_BATCH {
            return Err(io::Error::other("artifact batch exceeds budget"));
        }
        let root = root.canonicalize()?;
        let mut batch = Vec::new();
        for file in files {
            let relative = Path::new(
                file["path"]
                    .as_str()
                    .ok_or_else(|| io::Error::other("invalid artifact path"))?,
            );
            if relative
                .components()
                .any(|part| !matches!(part, std::path::Component::Normal(_)))
                || !relative.components().next().is_some_and(|part| {
                    ["gpu", "audio", "movies", "content"]
                        .iter()
                        .any(|allowed| part.as_os_str() == std::ffi::OsStr::new(allowed))
                })
            {
                return Err(io::Error::other("artifact path outside capture folders"));
            }
            let path = root.join(relative).canonicalize()?;
            if !path.starts_with(&root) {
                return Err(io::Error::other("artifact escaped session root"));
            }
            if fs::metadata(&path)?.len() > crate::artifacts::MAX_ARTIFACT_BYTES {
                return Err(io::Error::other("artifact byte quota reached"));
            }
            batch.push(NewArtifact {
                bytes: fs::read(&path)?,
                screen: file["format"].as_str().unwrap_or("capture").to_string(),
                width: file["width"].as_u64().unwrap_or(0) as u32,
                height: file["height"].as_u64().unwrap_or(0) as u32,
                mime_type: match file["format"].as_str() {
                    Some("json") => "application/json",
                    Some("wav") => "audio/wav",
                    Some("citrace") => "application/x-citrace",
                    _ => "application/octet-stream",
                }
                .into(),
                extension: "",
            });
        }
        let published = self.publish(id, batch)?;
        result["artifacts"] = serde_json::to_value(published).map_err(io::Error::other)?;
        Ok(())
    }

    /// Keep an artifact until released (or unpin it). Limited to the session's floor.
    pub fn pin_artifact(&self, uri: &str, pinned: bool) -> io::Result<Artifact> {
        self.require_control()?;
        lock(&self.artifacts).pin(uri, pinned)
    }

    /// Catalogue usage against the quota, per session.
    #[must_use]
    pub fn artifact_usage(&self) -> crate::artifacts::Usage {
        let live = self.session_registry.sessions();
        lock(&self.artifacts).usage(&live)
    }

    /// Ask a windowed frontend to show `id`. Headless hosts ignore it.
    pub fn request_focus(&self, id: &str) -> io::Result<()> {
        self.session_registry.handle(id)?;
        self.set_focus(id);
        *lock(&self.focus_request) = Some(id.to_string());
        Ok(())
    }

    /// Called once by a windowed frontend; workspace changes are refused until then.
    pub fn enable_workspace(&self, defaults: crate::workspace::SplitDefaults) {
        lock(&self.workspace).set_defaults(defaults);
        self.workspace_available.store(true, Ordering::Release);
    }

    /// Window layout for `lotus_status` and `lotus_workspace get`.
    #[must_use]
    pub fn workspace(&self) -> crate::workspace::Status {
        let workspace = lock(&self.workspace);
        let snapshot = workspace.snapshot();
        let resolved = lock(&self.workspace_resolved)
            .filter(|resolved| resolved.revision == snapshot.revision);
        crate::workspace::Status {
            available: self.workspace_available.load(Ordering::Acquire),
            resolved: resolved
                .filter(|_| matches!(snapshot.layout, crate::workspace::Layout::Split { .. })),
            snapshot,
            defaults: workspace.defaults(),
        }
    }

    /// The window reports how it resolved `Auto` for the current revision (lotus#69).
    /// Display only: never changes the workspace revision, a worker or renderer settings.
    pub fn report_workspace_resolved(&self, resolved: crate::workspace::Resolved) {
        *lock(&self.workspace_resolved) = Some(resolved);
    }

    /// Commits one workspace operation atomically or refuses it. MCP needs control
    /// permission. Never touches a worker, the inspector target or audio focus.
    pub fn update_workspace(
        &self,
        operation: &crate::workspace::Operation,
        expected_revision: Option<u64>,
        actor: Actor,
    ) -> io::Result<crate::workspace::Snapshot> {
        if !self.workspace_available.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "no LOTUS window: workspace layout exists only in lotus-desktop",
            ));
        }
        if actor == Actor::Mcp {
            self.require_control()?;
        }
        let registry = lock(&self.session_registry.registry);
        let result = lock(&self.workspace).apply(operation, expected_revision, |id| {
            registry.sessions.contains_key(id)
        });
        drop(registry);
        result.map_err(|error| {
            let (kind, category) = match error {
                crate::workspace::WorkspaceError::Stale { .. } => (
                    io::ErrorKind::ResourceBusy,
                    crate::error::FailureCategory::StaleRevision,
                ),
                crate::workspace::WorkspaceError::UnknownSession(_) => (
                    io::ErrorKind::NotFound,
                    crate::error::FailureCategory::MissingSession,
                ),
                _ => return io::Error::new(io::ErrorKind::InvalidInput, error.to_string()),
            };
            crate::error::categorized(kind, category, error.to_string())
        })
    }

    #[must_use]
    pub fn take_focus_request(&self) -> Option<String> {
        lock(&self.focus_request).take()
    }

    /// Stop every session concurrently and refuse new ones; used when a frontend closes.
    ///
    /// Each stop has its own deadline and forced termination ([`Self::stop`]), so the whole
    /// close is bounded by one worker's deadline, not by the session count. Returns each
    /// session's outcome; a stop still unfinished at the host deadline is abandoned and
    /// reported (its worker was already terminated).
    pub async fn close(self: &Arc<Self>) -> Vec<(String, io::Result<()>)> {
        self.closing.store(true, Ordering::Release);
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

    /// Whether this host currently holds the storage-root lock.
    #[must_use]
    pub fn owns_root(&self) -> bool {
        lock(&self.ownership).is_some()
    }

    /// Take the storage-root lock out of this host and return it; the caller
    /// drops it to release the root. Call after `close` and after any
    /// cleanup that relies on owning the root (for example clearing
    /// `host-state.json`): releasing earlier would let a successor claim
    /// the root and publish its own state under the same path.
    pub fn release_root(&self) -> Option<crate::root_lock::HostLock> {
        lock(&self.ownership).take()
    }

    /// Replace the frontend's self-reported loop metrics (desktop only).
    pub fn set_frontend_metrics(&self, metrics: serde_json::Value) {
        *lock(&self.frontend_metrics) = metrics;
    }

    #[must_use]
    pub fn frontend_metrics(&self) -> serde_json::Value {
        lock(&self.frontend_metrics).clone()
    }

    /// Whether [`Self::close`] has started.
    #[must_use]
    pub fn is_closing(&self) -> bool {
        self.closing.load(Ordering::Acquire)
    }

    pub(super) fn reserve(&self, id: &str, kind: &SessionKind) -> io::Result<Reservation<'_>> {
        self.session_registry
            .reserve(id, kind, self.config.max_sessions, &self.closing)
    }

    pub(super) fn busy_error(card: &str) -> io::Error {
        io::Error::new(
            io::ErrorKind::ResourceBusy,
            format!("card '{card}' is still being mounted by its primary; retry"),
        )
    }

    /// Wait for the mounting primary of `card` to commit (then copy through it) or
    /// fail (then copy the card itself), bounded by the worker's 30 s spawn
    /// exchange deadline.
    pub(super) async fn await_primary(&self, card: &str) -> io::Result<Option<String>> {
        let waiting = Instant::now();
        loop {
            let outcome = {
                let mut registry = lock(&self.session_registry.registry);
                match registry.mounted.get(card).cloned() {
                    None => {
                        *registry.cloning.entry(card.to_string()).or_default() += 1;
                        Some(None)
                    }
                    Some(p) if registry.sessions.contains_key(&p) => Some(Some(p)),
                    Some(_) => None,
                }
            };
            if let Some(primary) = outcome {
                return Ok(primary);
            }
            if waiting.elapsed() > MOUNT_WAIT {
                return Err(Self::busy_error(card));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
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
        let primary = self.await_primary(card).await?;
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
            let mut registry = lock(&self.session_registry.registry);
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
            .map_err(|_| Self::busy_error(card))?;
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
            let sha = crate::native_session::worker_hash(&executable)?;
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

    /// Canonical file behind an approved handle, for identity comparisons and
    /// display names. Not a capability: loading still goes through approval.
    #[must_use]
    pub fn asset_path(&self, handle: &str) -> Option<PathBuf> {
        let path = self.resolve_asset(handle).ok()?;
        Some(path.canonicalize().unwrap_or(path))
    }

    pub(super) fn resolve_asset(&self, handle: &str) -> io::Result<PathBuf> {
        // Authorization is rechecked here on every use, never taken from the cached
        // listing: a revocation applies even if an older scan is still finishing.
        if let Some(path) = self.builds.resolve(handle) {
            return Ok(path);
        }
        if let Some(path) = self.config.assets.get(handle) {
            return Ok(path.clone());
        }
        if let Some(path) = self.catalog.assets().get(handle) {
            return Ok(path.clone());
        }
        if let Some((directory, name)) = handle.rsplit_once('/') {
            if let Some(root) = self.config.asset_directories.get(directory) {
                if let Some(path) = immediate_child(root, name)? {
                    return Ok(path);
                }
            }
            if let Some(root) = self.catalog.directories().get(directory) {
                if let Some(path) = immediate_child(root, name)? {
                    return Ok(path);
                }
            }
            if directory == "content" {
                if let Some(path) = immediate_child(self.catalog.content(), name)? {
                    return Ok(path);
                }
            }
        }
        // The handle stays unknown; the category says whether an approved directory is
        // merely absent right now or the caller never had access to this name.
        let unavailable = handle.rsplit_once('/').is_some_and(|(directory, _)| {
            self.unavailable_asset_directories().contains_key(directory)
        });
        Err(crate::error::categorized(
            io::ErrorKind::PermissionDenied,
            if unavailable {
                crate::error::FailureCategory::AssetUnavailable
            } else {
                crate::error::FailureCategory::AssetDenied
            },
            "unknown asset handle",
        ))
    }
}

/// Path-free failure summary for telemetry (lotus#47).
pub(crate) fn failure_value(report: &crate::failure::FailureReport) -> serde_json::Value {
    serde_json::json!({
        "cause": report.cause,
        "summary": report.summary(),
        "renderer": report.cause.is_renderer(),
        "exit_code": report.exit_code,
        "gpu": report.gpu,
    })
}
