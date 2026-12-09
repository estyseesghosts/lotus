//! Fork debug command: checkpoint the guest and spawn sibling
//! sessions from it, rolling back created siblings on failure.

use std::collections::BTreeMap;
use std::fs;
use std::io;

use lotus_protocol::debug::DebugCommand;

use super::super::pause_if_running;
use super::super::session_handle::SessionHandle;
use super::super::HostConfig;
use super::super::SessionRegistry;
use super::debug_route::DebugLifecycle;
use super::debug_route::SecondaryRequest;
use super::execution::check_lease;

/// The owner services a fork reads through, plus the lifecycle it asks the
/// facade for.
pub(crate) struct ForkDeps<'a> {
    pub(crate) sessions: &'a SessionRegistry,
    pub(crate) config: &'a HostConfig,
    pub(crate) lifecycle: &'a dyn DebugLifecycle,
}

pub(crate) async fn run(
    deps: ForkDeps<'_>,
    handle: &SessionHandle,
    native: &mut crate::native_session::NativeSession,
    command: &DebugCommand,
    client: &str,
    id: &str,
) -> io::Result<serde_json::Value> {
    if let DebugCommand::Fork { count, overrides } = command {
        check_lease(handle, client)?;
        let asset = handle
            .info()
            .asset
            .ok_or_else(|| io::Error::other("fork requires approved loaded content"))?;
        if deps.sessions.sessions().len() + usize::from(*count) > deps.config.max_sessions() {
            return Err(io::Error::other("fork exceeds host session limit"));
        }
        handle.set_playing(false);
        pause_if_running(native).await?;
        let checkpoint = "lotus-fork";
        native
            .debug(&DebugCommand::SaveState {
                name: checkpoint.into(),
            })
            .await?;
        // The savestate is taken with no FS operation pending (debug.h refuses otherwise);
        // flush so the copied card matches it.
        native.flush_storage().await?;
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(handle.root.join("native-manifest.json"))?)
                .map_err(io::Error::other)?;
        let profile: BTreeMap<String, lotus_protocol::debug::SettingValue> =
            serde_json::from_value(manifest["settings"].clone()).map_err(io::Error::other)?;
        let mut created = Vec::new();
        let result=async {
            for _ in 0..*count {
                let sibling=deps.lifecycle.create_secondary(SecondaryRequest{
                    asset: Some(asset.clone()),
                    seed_root: Some(handle.root.clone()),
                    seed_profile: Some(profile.clone()),
                    ..SecondaryRequest::default()
                }).await?;
                created.push(sibling.clone());
                let sibling_handle=deps.sessions.handle(&sibling.id)?;
                let mut target=sibling_handle.native.lock().await;
                target.debug(&DebugCommand::LoadState { name:checkpoint.into() }).await?;
                for (name,value) in overrides {
                    target.debug(&DebugCommand::SettingsSet { name:name.clone(),value:value.clone() }).await?;
                }
            }
            Ok::<_,io::Error>(serde_json::json!({"forks":created,"source_session":id,"checkpoint":checkpoint,
                "profile_hash":crate::native_session::profile_hash(native),"paused":true,"safe_point":true,"rasterizer_cache_flush":true}))
        }.await;
        if result.is_err() {
            for sibling in created {
                drop(deps.lifecycle.stop(sibling.id).await);
            }
        }
        return result;
    }
    Err(io::Error::other("unrouted fork command"))
}
