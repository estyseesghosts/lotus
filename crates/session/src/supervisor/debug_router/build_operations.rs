//! Build debug commands: run, inspect, cancel, compare and relaunch
//! builds. Builds run outside every session; only relaunch touches
//! the routed session.

use std::io;

use lotus_protocol::debug::DebugCommand;

use super::super::check_debug_target;
use super::super::debug_dispatch::bind_symbols;
use super::super::debug_dispatch::rebind_source_breakpoints;
use super::super::lock;
use super::super::pause_if_running;
use super::super::session_handle::SessionHandle;
use super::super::supervisor::observe;
use super::super::Actor;
use super::super::AssetService;
use super::super::DebugScope;
use super::super::HostConfig;
use super::super::SettingsService;
use super::debug_route::DebugLifecycle;
use super::execution::check_lease;
use crate::build::Builds;
use crate::policy::Budgets;

const INFO_POISONED: &str = "SessionHandle.info mutex poisoned: a thread panicked while holding it";

/// The owner services build commands read through.
pub(crate) struct BuildDeps<'a> {
    pub(crate) builds: &'a std::sync::Arc<Builds>,
    pub(crate) config: &'a HostConfig,
    pub(crate) assets: &'a AssetService,
    pub(crate) settings: &'a SettingsService,
    pub(crate) budgets: &'a Budgets,
    pub(crate) lifecycle: &'a dyn DebugLifecycle,
}

pub(crate) async fn run(
    deps: &BuildDeps<'_>,
    handle: &SessionHandle,
    id: &str,
    command: &DebugCommand,
    client: &str,
    scope: &DebugScope<'_>,
) -> io::Result<serde_json::Value> {
    match command {
        DebugCommand::Build { profile } => {
            deps.config.require_control()?;
            deps.builds.start(profile)
        }
        DebugCommand::BuildStatus { job, log_from } => {
            let mut status = deps.builds.status(*job, *log_from)?;
            status["active_asset"] = serde_json::json!(lock(&handle.info, INFO_POISONED).asset);
            Ok(status)
        }
        DebugCommand::BuildCancel { job } => {
            deps.config.require_control()?;
            deps.builds.cancel(*job)
        }
        DebugCommand::CompareBuilds { a, b } => {
            let (builds, a, b) = (std::sync::Arc::clone(deps.builds), *a, *b);
            tokio::task::spawn_blocking(move || builds.compare(a, b))
                .await
                .map_err(io::Error::other)?
        }
        DebugCommand::RelaunchBuild { job } => {
            relaunch_build(deps, id, handle, *job, client, scope).await
        }
        _ => Err(io::Error::other("unrouted build command")),
    }
}

/// Load a successful build's 3DSX into this session like `load`, which replaces the
/// content and keeps the session's storage, then bind the build's ELF. Source
/// breakpoints re-bind to the new ELF (lotus#77); a CIA must be installed before boot
/// (`install_cia`), which a running session cannot do, so CIA builds are refused.
async fn relaunch_build(
    deps: &BuildDeps<'_>,
    id: &str,
    handle: &SessionHandle,
    job: u64,
    client: &str,
    scope: &DebugScope<'_>,
) -> io::Result<serde_json::Value> {
    deps.config.require_control()?;
    let record = deps.builds.record(job)?;
    if record.kind != "3dsx" {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "build job {job} produced a .{} ({}); relaunch_build loads 3DSX content. \
                     Install a CIA with install_cia in a new session before it boots",
                record.kind, record.output.asset
            ),
        ));
    }
    let content = deps.assets.resolve_asset(&record.output.asset)?;
    let mut native = handle.native.lock().await;
    check_debug_target(scope.target, handle.info().created_unix_ms, native.epoch())?;
    check_lease(handle, client)?;
    scope.dispatch()?;
    handle.set_playing(false);
    pause_if_running(&mut native).await?;
    handle.cancel_input(true);
    let status = deps.lifecycle.load_content(&mut native, &content).await?;
    observe(handle, &native, &status);
    lock(&handle.symbols, "SessionHandle.symbols")
        .set_asset(record.elf.as_ref().map(|elf| elf.asset.clone()));
    let breakpoints = rebind_source_breakpoints(deps.assets, handle, &mut native).await;
    deps.budgets.clear_recordings(id);
    lock(&handle.info, INFO_POISONED).asset = Some(record.output.asset.clone());
    deps.settings.bump_revision();
    handle.record(Actor::Host, "relaunch_build");
    let epoch = native.epoch();
    let symbols = match (&record.elf, &breakpoints) {
        (None, _) => serde_json::Value::Null,
        (_, Some(rebound)) if rebound["image"].is_object() => {
            serde_json::json!({"image": rebound["image"]})
        }
        (_, Some(rebound)) => serde_json::json!({"bind_failed": rebound["rebind_failed"]}),
        (Some(elf), None) => {
            match bind_symbols(deps.assets, handle, &mut native, &elf.asset, &|| Ok(())).await {
                Ok(image) => serde_json::json!({"image": image}),
                Err(error) => serde_json::json!({"bind_failed": error.to_string()}),
            }
        }
    };
    Ok(serde_json::json!({
        "relaunched": job,
        "epoch": epoch,
        "build": record,
        "symbols": symbols,
        "source_breakpoints": breakpoints,
    }))
}
