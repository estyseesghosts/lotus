//! Local host policy shared by the headless MCP server and the desktop.
//!
//! One `Supervisor` owns every session of a LOTUS process. Each session has its
//! own async lock and its own supervision and input tasks ([`supervision`]), so a
//! slow or stalled worker never delays commands, status, input or continuation
//! of another. The registry lock is never held across an await. Desktop and MCP
//! call the same methods; there is one control model.
//!
//! Sessions are *primary* (mount a persistent card) or *secondary* (private
//! scratch copy, discarded on end); see [`crate::card_store`].
//!
//! Lock order at this owner: registry -> one session handle -> that session's
//! native state; the artifact store is independent. The registry lock is
//! released before awaiting a worker, and no lock is held across IPC.
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::artifacts::NewArtifact;
pub use crate::artifacts::{Artifact, ArtifactQuota};
pub use crate::build::{BuildProfile, BuildTool};
#[cfg(test)]
use asset_index::AssetIndex;
#[cfg(test)]
use asset_index::AssetSnapshot;
#[cfg(test)]
use asset_index::SCAN_TEST_LOCK;
use asset_service::failure_value;
pub use asset_service::AssetService;
pub use asset_service::LocalApprovals;
use debug_scope::debug_cancelled;
pub use debug_scope::debug_requires_control;
pub use debug_scope::DebugCancellation;
use debug_scope::DebugPhase;
pub use debug_scope::DebugPrecondition;
use debug_scope::DebugScope;
pub use host_config::HostConfig;
pub use host_config::DEFAULT_MAX_SESSIONS;
pub use host_config::MAX_SESSIONS_LIMIT;
#[cfg(test)]
use lotus_protocol::envelope::SessionUuid;
pub use presentation_focus::PresentationFocus;
pub use profile_comparison::ProfileComparison;
pub use recording::RecordingAccess;
pub use recording::RecordingDeps;
pub use recording::RecordingService;
use registry::Reservation;
pub use registry::SessionRegistry;
#[cfg(windows)]
pub use regression_fixture::regression_workspace_bytes;
#[cfg(windows)]
pub use regression_fixture::RegressionFixture;
pub use root_ownership::RootOwnership;
use session_handle::SessionHandle;
pub use session_info::SessionInfo;
pub use session_kind::SessionKind;
pub use session_summary::SessionSummary;
pub use settings_change::SettingChange;
pub use settings_change::SettingStatus;
pub use settings_change::SettingsTarget;
pub use settings_service::SettingsService;
pub use supervisor::Supervisor;
pub use workspace_authority::WorkspaceAuthority;

use crate::card_store::ScratchEnd;
use crate::native_session::{Frame, InputState, NativeSession};
pub use crate::source_debug::SourceRoot;
use crate::telemetry::Actor;
use crate::SessionState;
mod asset_index;
mod asset_service;
mod debug_dispatch;
mod debug_scope;
mod host_config;
mod presentation_focus;
mod profile_comparison;
mod recording;
mod registry;
mod regression_fixture;
mod root_ownership;
mod session_handle;
mod session_info;
mod session_kind;
mod session_summary;
mod settings_change;
mod settings_service;
mod supervision;
mod supervisor;
mod workspace_authority;

/// Per-worker stop deadline, including the wait for a session held by a stalled exchange.
const CLOSE_DEADLINE: Duration = Duration::from_secs(3);
/// Longest wait of a card copy for its primary's creation to commit or fail.
const MOUNT_WAIT: Duration = Duration::from_secs(30);
/// Frames a running primary may advance while waiting for its guest FS work to settle.
const QUIESCE_FRAMES: u32 = 30;
/// After terminating a worker's job, how long its in-flight exchange may take to fail.
const RELEASE_DEADLINE: Duration = Duration::from_secs(2);

/// Check `HostConfig.profile` against the settings registry (lotus#50): every key must be an
/// Azahar worker setting that is not excluded, settable globally, with a valid value. The
/// configured workers' branch is not known before they start, so a CITnLO-only key passes
/// here and the AZAHAR worker refuses it at `settings_set`.
pub fn validate_profile(
    profile: &BTreeMap<String, lotus_protocol::debug::SettingValue>,
) -> io::Result<()> {
    use lotus_settings::{Branch, Owner, Registry, Scope};
    let invalid = |message: String| {
        io::Error::new(io::ErrorKind::InvalidInput, format!("profile: {message}"))
    };
    for (key, value) in profile {
        let value = serde_json::to_value(value).map_err(io::Error::other)?;
        let registry = Registry::builtin();
        let checked = registry
            .validate(key, &value, Scope::Global, Some(Branch::Integration))
            .or_else(|_| registry.validate(key, &value, Scope::Global, Some(Branch::Experimental)))
            .map_err(|error| invalid(error.to_string()))?;
        if checked.owner != Owner::Azahar {
            return Err(invalid(format!(
                "{key} is a Lotus setting, not a worker setting"
            )));
        }
    }
    Ok(())
}

/// Parse a `--asset-dir handle=path` command-line override.
pub fn parse_asset_dir(argument: &str) -> Result<(String, PathBuf), String> {
    match argument.split_once('=') {
        Some((handle, path)) if !handle.is_empty() && !path.is_empty() => {
            Ok((handle.to_string(), PathBuf::from(path)))
        }
        _ => Err(format!("--asset-dir expects handle=path, got {argument:?}")),
    }
}

/// `path.canonicalize()` with an error naming the host configuration key and path.
fn canonical(key: &str, path: &Path) -> io::Result<PathBuf> {
    path.canonicalize()
        .map_err(|error| labeled(key, path, error))
}

fn labeled(key: &str, path: &Path, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{key}: {}: {error}", path.display()))
}

type OptionTarget = Option<(u64, u64)>;

fn check_debug_target(expected: OptionTarget, created: u64, epoch: u64) -> io::Result<()> {
    if expected.is_some_and(|target| target != (created, epoch)) {
        return Err(crate::error::categorized(
            io::ErrorKind::Other,
            crate::error::FailureCategory::StaleEpoch,
            "operation expired because the session or guest changed",
        ));
    }
    Ok(())
}

fn observe(handle: &SessionHandle, native: &NativeSession, status: &serde_json::Value) {
    if !native.state().is_active() {
        handle.release_tool_budgets();
    }
    let mut telemetry = handle.telemetry();
    telemetry.playing = handle.is_playing();
    telemetry.observe(status, native.state(), native.epoch(), Instant::now());
    telemetry.pid = native.pid();
    telemetry.memory_bytes = native.working_set();
}

/// Operation name of a debug command, as in its JSON `operation` tag.
fn command_name(command: &lotus_protocol::debug::DebugCommand) -> &'static str {
    use lotus_protocol::debug::DebugCommand;
    match command {
        DebugCommand::SaveState { .. } => "save_state",
        DebugCommand::LoadState { .. } => "load_state",
        DebugCommand::Fork { .. } => "fork",
        DebugCommand::Matrix { .. } => "matrix",
        _ => "debug command",
    }
}

fn memory_reply_matches(value: &serde_json::Value, expected: &[u8]) -> bool {
    value["bytes"].as_array().is_some_and(|bytes| {
        bytes.len() == expected.len()
            && bytes
                .iter()
                .zip(expected)
                .all(|(actual, expected)| actual.as_u64() == Some(u64::from(*expected)))
    })
}

async fn pause_if_running(native: &mut NativeSession) -> io::Result<()> {
    if native.state() == SessionState::Running {
        native.pause().await?;
    }
    Ok(())
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Registry state stays consistent across a panicking holder: every critical
/// section is a single map update, so recover the guard instead of cascading.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn actor_client(actor: Actor) -> &'static str {
    match actor {
        Actor::Host => "host",
        Actor::Desktop => "desktop",
        Actor::Mcp => "mcp",
    }
}

fn release_debug_lease(handle: &SessionHandle, owner: &str, client: &str) -> io::Result<()> {
    let mut lease = lock(&handle.lease);
    if owner != client || lease.as_deref() != Some(client) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "debug lease is not owned by this client",
        ));
    }
    *lease = None;
    handle.telemetry().desktop_debug_lease_blocked = false;
    Ok(())
}

fn check_lease(handle: &SessionHandle, client: &str) -> io::Result<()> {
    if lock(&handle.lease)
        .as_ref()
        .is_some_and(|owner| owner != client)
    {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "debug lease held by another client",
        ))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(name: &str, control: bool) -> (PathBuf, Supervisor) {
        let base =
            std::env::temp_dir().join(format!("lotus-host-{name}-{}", SessionUuid::generate()));
        std::fs::create_dir_all(base.join("content")).expect("content dir");
        std::fs::write(base.join("content/demo.3dsx"), b"3DSX").expect("content");
        std::fs::write(base.join("content/notes.txt"), b"x").expect("other");
        let mut config = HostConfig::new(std::env::current_exe().expect("exe"), base.join("store"));
        config
            .asset_directories
            .insert("builds".into(), base.join("content"));
        config.allow_control = control;
        (base, Supervisor::new(config).expect("host"))
    }

    #[test]
    fn asset_directories_list_only_direct_3dsx_handles() {
        let (base, host) = host("assets", true);
        assert_eq!(
            host.asset_service().assets(),
            vec!["builds/demo.3dsx".to_string()]
        );
        assert!(host
            .asset_service()
            .resolve_asset("builds/demo.3dsx")
            .is_ok());
        for bad in [
            "builds/notes.txt",
            "builds/../content/demo.3dsx",
            "builds/sub/demo.3dsx",
            "other/demo.3dsx",
            "C:/Windows/notepad.exe",
        ] {
            let error = host.asset_service().resolve_asset(bad).expect_err(bad);
            assert_eq!(error.to_string(), "unknown asset handle", "{bad}");
            assert_eq!(
                crate::error::category(&error),
                Some(crate::error::FailureCategory::AssetDenied),
                "{bad}"
            );
        }
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn missing_asset_directory_is_listed_once_created() {
        let base =
            std::env::temp_dir().join(format!("lotus-host-late-{}", SessionUuid::generate()));
        let late = base.join("late");
        let mut config = HostConfig::new(std::env::current_exe().expect("exe"), base.join("store"));
        config.asset_directories.insert("late".into(), late.clone());
        let host = Supervisor::new(config).expect("missing directory is not fatal");
        assert!(host.asset_service().assets().is_empty());
        let unavailable = host.asset_service().unavailable_asset_directories();
        assert!(unavailable["late"].contains("late"), "{unavailable:?}");
        let error = host
            .asset_service()
            .resolve_asset("late/demo.3dsx")
            .expect_err("missing directory");
        assert_eq!(
            crate::error::category(&error),
            Some(crate::error::FailureCategory::AssetUnavailable)
        );
        std::fs::create_dir_all(&late).expect("late dir");
        std::fs::write(late.join("demo.3dsx"), b"3DSX").expect("content");
        host.asset_service().rescan_assets_now(); // the refresh worker also does this periodically
        assert_eq!(
            host.asset_service().assets(),
            vec!["late/demo.3dsx".to_string()]
        );
        assert!(host.asset_service().resolve_asset("late/demo.3dsx").is_ok());
        assert!(host
            .asset_service()
            .unavailable_asset_directories()
            .is_empty());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn missing_worker_error_names_the_key_and_path() {
        let config = HostConfig::new("no-such-worker.exe", std::env::temp_dir());
        let error = Supervisor::new(config).err().expect("missing worker fails");
        let text = error.to_string();
        assert!(
            text.starts_with("worker: ") && text.contains("no-such-worker.exe"),
            "{text}"
        );
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn local_approval_is_stable_and_rejects_other_files() {
        let (base, host) = host("local", true);
        let path = base.join("content/demo.3dsx");
        let first = host
            .asset_service()
            .approve_local_asset(&path)
            .expect("approve");
        assert_eq!(first, "local/demo.3dsx");
        assert_eq!(
            host.asset_service()
                .approve_local_asset(&path)
                .expect("again"),
            first
        );
        assert!(host
            .asset_service()
            .approve_local_asset(&base.join("content/notes.txt"))
            .is_err());
        assert!(host.asset_service().resolve_asset(&first).is_ok());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn local_approvals_are_durable_across_hosts_and_revocable() {
        let (base, host) = host("durable", true);
        let store = base.join("store");
        let builds = base.join("builds");
        std::fs::create_dir_all(&builds).expect("builds");
        std::fs::write(builds.join("artifact.3dsx"), b"3DSX").expect("output");
        let file = host
            .asset_service()
            .approve_local_asset(&base.join("content/demo.3dsx"))
            .expect("file");
        let handle = host
            .asset_service()
            .approve_asset_directory(&builds)
            .expect("directory");
        assert_eq!(handle, "dir/builds");
        // No refresh worker runs in this fixture: rescan explicitly to
        // publish the listing (approvals themselves only request one).
        host.asset_service().rescan_assets_now();
        assert!(host
            .asset_service()
            .assets()
            .contains(&"dir/builds/artifact.3dsx".to_string()));
        assert!(host
            .asset_service()
            .resolve_asset("dir/builds/artifact.3dsx")
            .is_ok());
        assert!(host
            .asset_service()
            .local_approvals()
            .files()
            .contains_key(&file));
        drop(host);

        let config = HostConfig::new(std::env::current_exe().expect("exe"), &store);
        let host = Supervisor::new(config).expect("restart");
        assert!(host.asset_service().assets().contains(&file));
        assert!(host
            .asset_service()
            .assets()
            .contains(&"dir/builds/artifact.3dsx".to_string()));
        // Revocation excludes future resolves before the next scan sees it.
        assert!(host.asset_service().revoke_asset("dir/builds").unwrap());
        assert!(host
            .asset_service()
            .resolve_asset("dir/builds/artifact.3dsx")
            .is_err());
        host.asset_service().rescan_assets_now();
        assert!(!host
            .asset_service()
            .assets()
            .contains(&"dir/builds/artifact.3dsx".to_string()));
        assert!(host.asset_service().revoke_asset(&file).unwrap());
        assert!(host.asset_service().resolve_asset(&file).is_err());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn content_directory_and_failed_approval_are_reported() {
        let (base, host) = host("content", true);
        let content = host.asset_service().content_directory().to_path_buf();
        std::fs::write(content.join("dropped.3dsx"), b"3DSX").expect("content file");
        host.asset_service().rescan_assets_now();
        assert!(host
            .asset_service()
            .assets()
            .contains(&"content/dropped.3dsx".to_string()));
        assert!(host
            .asset_service()
            .resolve_asset("content/dropped.3dsx")
            .is_ok());
        // A file that cannot be recorded in the catalog is not made usable either.
        let catalog = base.join("store/assets.json");
        std::fs::create_dir_all(&catalog).expect("block the catalog");
        let error = host
            .asset_service()
            .approve_local_asset(&base.join("content/demo.3dsx"))
            .expect_err("durability failure");
        assert_ne!(error.kind(), io::ErrorKind::NotFound);
        assert!(!host
            .asset_service()
            .assets()
            .iter()
            .any(|handle| handle == "local/demo.3dsx"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn listing_is_cached_and_refresh_picks_up_directory_changes() {
        let (base, host) = host("cached", true);
        let directory = base.join("content");
        std::fs::write(directory.join("late.3dsx"), b"3DSX").expect("late output");
        // No filesystem scan happens on read: the earlier snapshot is served.
        assert_eq!(
            host.asset_service().assets(),
            vec!["builds/demo.3dsx".to_string()]
        );
        host.asset_service().refresh_assets();
        // The refresh worker is not running in this test; a rescan publishes directly.
        host.asset_service().rescan_assets_now();
        assert!(host
            .asset_service()
            .assets()
            .contains(&"builds/late.3dsx".to_string()));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn a_result_taken_before_a_new_request_is_not_published() {
        let index = AssetIndex::new(AssetSnapshot {
            handles: vec!["before".into()],
            ..AssetSnapshot::default()
        });
        let generation = index.dirty.load(Ordering::Acquire);
        index.request();
        let stale = AssetSnapshot {
            handles: vec!["stale".into()],
            ..AssetSnapshot::default()
        };
        assert!(!index.publish_if_current(stale, generation));
        assert_eq!(lock(&index.snapshot).handles, vec!["before".to_string()]);
        let fresh_generation = index.dirty.load(Ordering::Acquire);
        let fresh = AssetSnapshot {
            handles: vec!["fresh".into()],
            ..AssetSnapshot::default()
        };
        assert!(index.publish_if_current(fresh, fresh_generation));
        assert_eq!(lock(&index.snapshot).handles, vec!["fresh".to_string()]);
    }

    #[test]
    fn a_stalled_scan_does_not_block_reads_and_is_retried() {
        let _scan_guard = lock(&SCAN_TEST_LOCK);
        let (base, host) = host("stalled", true);
        let host = Arc::new(host);
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        host.asset_service()
            .asset_index
            .set_scan_hook(Box::new(move || {
                let _ = started_tx.send(());
                let _ = release_rx.recv_timeout(Duration::from_secs(5));
            }));
        host.start_asset_refresh();
        // Wake the worker explicitly: racing its 2s idle recv against the
        // 2s wait below was flaky.
        host.asset_service().refresh_assets();
        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("scan started");
        // Cached reads and refresh requests return while the scan is blocked.
        let started = Instant::now();
        assert!(host
            .asset_service()
            .assets()
            .contains(&"builds/demo.3dsx".to_string()));
        host.asset_service().refresh_assets();
        host.asset_service().refresh_assets();
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "a read waited on the stalled scan: {:?}",
            started.elapsed()
        );
        // The blocked result is stale by the time it finishes; a coalesced scan runs
        // again and publishes the file created meanwhile.
        std::fs::write(base.join("content/late.3dsx"), b"3DSX").expect("late output");
        release_tx.send(()).expect("release the scan");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !host
            .asset_service()
            .assets()
            .contains(&"builds/late.3dsx".to_string())
        {
            assert!(Instant::now() < deadline, "refresh never published");
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(host);
        let _ = std::fs::remove_dir_all(base);
    }

    /// E5: approval writes durably and returns without waiting for the
    /// refresh worker's scan; the just-approved handle resolves at once
    /// because authorization is rechecked against the catalog on use.
    #[test]
    fn approve_returns_before_stalled_scan_and_resolves_immediately() {
        let _scan_guard = lock(&SCAN_TEST_LOCK);
        let (base, host) = host("approve-stalled", true);
        let host = Arc::new(host);
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        host.asset_service()
            .asset_index
            .set_scan_hook(Box::new(move || {
                let _sent = started_tx.send(());
                match release_rx.recv_timeout(Duration::from_secs(5)) {
                    Ok(()) | Err(_) => {}
                }
            }));
        host.start_asset_refresh();
        host.asset_service().refresh_assets();
        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("scan started");
        let file = base.join("content/new-game.3dsx");
        std::fs::write(&file, b"3DSX").expect("asset file");
        let started = Instant::now();
        let handle = host
            .asset_service()
            .approve_local_asset(&file)
            .expect("approve");
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "approve waited on the stalled scan: {:?}",
            started.elapsed()
        );
        assert!(
            host.asset_service().resolve_asset(&handle).is_ok(),
            "just-approved resolves before the listing refreshes"
        );
        match release_tx.send(()) {
            Ok(()) | Err(_) => {}
        }
        drop(host);
        drop(std::fs::remove_dir_all(base));
    }

    /// E5: a revocation during an in-flight scan refuses immediately —
    /// resolve rechecks the catalog, never the cached listing.
    #[test]
    fn revoke_during_stalled_scan_refuses_immediately() {
        let _scan_guard = lock(&SCAN_TEST_LOCK);
        let (base, host) = host("revoke-stalled", true);
        let host = Arc::new(host);
        let file = base.join("content/doomed.3dsx");
        std::fs::write(&file, b"3DSX").expect("asset file");
        let handle = host
            .asset_service()
            .approve_local_asset(&file)
            .expect("approve");
        assert!(
            host.asset_service().resolve_asset(&handle).is_ok(),
            "approved resolves"
        );
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        host.asset_service()
            .asset_index
            .set_scan_hook(Box::new(move || {
                let _sent = started_tx.send(());
                match release_rx.recv_timeout(Duration::from_secs(5)) {
                    Ok(()) | Err(_) => {}
                }
            }));
        host.start_asset_refresh();
        host.asset_service().refresh_assets();
        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("scan started");
        let started = Instant::now();
        assert!(
            host.asset_service().revoke_asset(&handle).expect("revoke"),
            "was revoked"
        );
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "revoke waited on the stalled scan: {:?}",
            started.elapsed()
        );
        assert!(
            host.asset_service().resolve_asset(&handle).is_err(),
            "just-revoked refused even while a scan is in flight"
        );
        match release_tx.send(()) {
            Ok(()) | Err(_) => {}
        }
        drop(host);
        drop(std::fs::remove_dir_all(base));
    }

    #[test]
    fn a_second_host_refuses_a_held_root_without_touching_it() {
        let base = std::env::temp_dir().join(format!("lotus-host-own-{}", SessionUuid::generate()));
        let store = base.join("store");
        let config = HostConfig::new(std::env::current_exe().expect("exe"), &store);
        let first = Supervisor::new(config.clone()).expect("first host");
        assert!(first
            .root_ownership()
            .ownership_path()
            .ends_with("host.lock"));
        // ArtifactStore::open clears files of an expired catalog; a losing start must leave
        // a live host's capture where it is.
        let capture = store.join("artifacts").join("live.bin");
        std::fs::write(&capture, b"live capture").expect("capture");
        let refused = Supervisor::new(config.clone())
            .err()
            .expect("second host refused");
        assert_eq!(refused.kind(), io::ErrorKind::ResourceBusy);
        assert_eq!(
            crate::error::category(&refused),
            Some(crate::error::FailureCategory::BusyRoot)
        );
        assert!(
            refused.to_string().contains(&store.display().to_string()),
            "{refused}"
        );
        assert_eq!(
            std::fs::read(&capture).expect("capture survives"),
            b"live capture"
        );
        drop(first);
        let _reacquired = Supervisor::new(config).expect("released on drop");
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn close_keeps_the_root_until_release_root_drops_it() {
        let base =
            std::env::temp_dir().join(format!("lotus-host-close-{}", SessionUuid::generate()));
        let store = base.join("store");
        let config = HostConfig::new(std::env::current_exe().expect("exe"), &store);
        let host = Arc::new(Supervisor::new(config.clone()).expect("first host"));
        host.close().await;
        assert!(
            Supervisor::new(config.clone()).is_err(),
            "close alone must not release the root (E2)"
        );
        let lock = host
            .root_ownership()
            .release_root()
            .expect("root still held after close");
        drop(lock);
        let restarted = Supervisor::new(config).expect("release_root freed the root");
        drop(restarted);
        drop(host);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn workspace_refusals_keep_their_text_and_carry_a_category() {
        use crate::error::{category, FailureCategory};
        use crate::workspace::Operation;
        let (base, host) = host("workspace-errors", true);
        host.workspace_authority()
            .enable_workspace(Default::default());
        let stale = host
            .workspace_authority()
            .update_workspace(
                &Operation::Swap,
                Some(7),
                Actor::Mcp,
                host.session_registry(),
                true,
            )
            .expect_err("revision changed");
        assert_eq!(stale.kind(), io::ErrorKind::ResourceBusy);
        assert_eq!(
            stale.to_string(),
            "workspace changed: expected revision 7, current 0; read it again"
        );
        assert_eq!(category(&stale), Some(FailureCategory::StaleRevision));
        let missing = host
            .workspace_authority()
            .update_workspace(
                &Operation::Single {
                    session: "missing".into(),
                },
                None,
                Actor::Mcp,
                host.session_registry(),
                true,
            )
            .expect_err("unknown session");
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
        assert_eq!(missing.to_string(), "no session missing");
        assert_eq!(category(&missing), Some(FailureCategory::MissingSession));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn a_captured_epoch_that_changed_is_stale() {
        use crate::error::{category, FailureCategory};
        let error = check_debug_target(Some((1, 1)), 1, 2).expect_err("epoch changed");
        assert_eq!(error.kind(), io::ErrorKind::Other);
        assert_eq!(
            error.to_string(),
            "operation expired because the session or guest changed"
        );
        assert_eq!(category(&error), Some(FailureCategory::StaleEpoch));
        assert!(check_debug_target(Some((1, 2)), 1, 2).is_ok());
    }

    #[test]
    fn two_spellings_of_one_root_share_one_lock() {
        let base =
            std::env::temp_dir().join(format!("lotus-host-alias-{}", SessionUuid::generate()));
        let store = base.join("store");
        std::fs::create_dir_all(&store).expect("store");
        let config = HostConfig::new(std::env::current_exe().expect("exe"), &store);
        let first = Supervisor::new(config).expect("first host");
        let alias = store.join(".").join("..").join("store");
        let config = HostConfig::new(std::env::current_exe().expect("exe"), alias);
        let refused = Supervisor::new(config).err().expect("alias refused");
        assert_eq!(refused.kind(), io::ErrorKind::ResourceBusy, "{refused}");
        drop(first);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn reservations_enforce_limits_and_single_primary_mount() {
        let (base, host) = host("reserve", true);
        let primary = SessionKind::Primary { card: "dev".into() };
        let held = host.reserve("a", &primary).expect("first mount");
        assert_eq!(
            host.reserve("b", &primary).err().map(|error| error.kind()),
            Some(io::ErrorKind::ResourceBusy)
        );
        drop(held);
        let _again = host.reserve("c", &primary).expect("released on failure");
        let secondary = SessionKind::Secondary { parent: None };
        let _s1 = host.reserve("d", &secondary).expect("slot 2");
        let _s2 = host.reserve("e", &secondary).expect("slot 3");
        let _s3 = host.reserve("f", &secondary).expect("slot 4");
        assert_eq!(
            host.reserve("g", &secondary)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::QuotaExceeded)
        );
        assert!(host
            .reserve(
                "h",
                &SessionKind::Secondary {
                    parent: Some("../x".into())
                }
            )
            .is_err());
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn control_permission_gates_every_mutation() {
        let (base, host) = host("readonly", false);
        let kind = SessionKind::Secondary { parent: None };
        assert!(host.create(kind, None, Actor::Mcp).await.is_err());
        assert!(host.run("x", Actor::Mcp).await.is_err());
        assert!(host.stop("x", Actor::Mcp).await.is_err());
        assert!(host.status("x").await.is_err());
        assert!(host
            .asset_service()
            .read_artifact("lotus://artifact/../x")
            .is_err());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn concurrent_publishers_stay_within_the_artifact_quota() {
        let (base, first) = host("artifacts", true);
        drop(first);
        let mut config = HostConfig::new(std::env::current_exe().expect("exe"), base.join("store"));
        config.allow_control = true;
        config.artifacts = ArtifactQuota {
            max_count: 16,
            max_bytes: 1 << 20,
            lease_seconds: 0,
        };
        let host = Arc::new(Supervisor::new(config).expect("host"));
        let threads: Vec<_> = (0..4)
            .map(|worker| {
                let host = host.clone();
                std::thread::spawn(move || {
                    for round in 0..200u32 {
                        let batch = (0..2)
                            .map(|screen| NewArtifact {
                                bytes: format!("{worker}-{round}-{screen}").into_bytes(),
                                screen: "top".into(),
                                width: 0,
                                height: 0,
                                mime_type: "application/octet-stream".into(),
                                extension: "bgra",
                            })
                            .collect();
                        host.asset_service()
                            .publish(host.session_registry(), &format!("s{worker}"), batch)
                            .expect("publish");
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().expect("publisher");
        }
        let listed = host.asset_service().artifacts();
        assert!(listed.len() <= 16);
        for artifact in &listed {
            let bytes = host
                .asset_service()
                .read_artifact(&artifact.uri)
                .expect("catalogued file readable");
            assert_eq!(bytes.len(), artifact.bytes);
        }
        let files = std::fs::read_dir(base.join("store/artifacts"))
            .expect("dir")
            .count();
        assert_eq!(files, listed.len(), "no orphaned or temporary files");
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn invalid_session_limits_are_rejected() {
        let mut config =
            HostConfig::new(std::env::current_exe().expect("exe"), std::env::temp_dir());
        config.max_sessions = MAX_SESSIONS_LIMIT + 1;
        assert!(Supervisor::new(config).is_err());
    }
}
