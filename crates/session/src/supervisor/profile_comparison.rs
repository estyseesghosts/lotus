//! Fresh-root profile comparisons. A divergence is an observation, never a bug verdict.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use lotus_protocol::debug::MatrixProfile;
use sha2::{Digest, Sha256};

use crate::artifacts::NewArtifact;

use super::asset_service::AssetService;
use super::debug_router::execution::check_lease;
use super::pause_if_running;
use super::session_handle::SessionHandle;
use super::Artifact;
use super::HostConfig;
use super::SessionInfo;
use super::SessionRegistry;

/// The narrow host services a matrix run drives: session lookup, worker
/// selection, artifact publishing, and session creation/stopping.
pub(super) struct MatrixDeps<'a> {
    pub(super) sessions: &'a SessionRegistry,
    pub(super) config: &'a HostConfig,
    pub(super) builds: &'a crate::build::Builds,
    pub(super) assets: &'a AssetService,
}

/// One matrix run's parameters.
pub(super) struct MatrixRequest<'a> {
    pub(super) id: &'a str,
    pub(super) profiles: &'a [MatrixProfile],
    pub(super) frames: u16,
    pub(super) checkpoints: &'a [u16],
    pub(super) repeats: u8,
    pub(super) client: &'a str,
}

/// Stateless profile-comparison operations over a host's sessions.
pub struct ProfileComparison;

/// Every named backend must exist before any target starts.
fn check_backends(deps: &MatrixDeps<'_>, profiles: &[MatrixProfile]) -> io::Result<()> {
    for profile in profiles {
        if profile
            .backend
            .as_ref()
            .is_some_and(|name| !deps.config.workers.contains_key(name))
        {
            return Err(io::Error::other(
                "matrix backend is not a configured worker handle",
            ));
        }
    }
    Ok(())
}

/// Pairwise comparison of the first run of every profile.
fn compare_rows(rows: &[serde_json::Value]) -> Vec<serde_json::Value> {
    let mut comparisons = Vec::new();
    for left in 0..rows.len() {
        for right in left + 1..rows.len() {
            let a = rows[left]["runs"][0]["checkpoints"]
                .as_array()
                .expect("each owned snapshot row has a checkpoint array");
            let b = rows[right]["runs"][0]["checkpoints"]
                .as_array()
                .expect("each owned snapshot row has a checkpoint array");
            let earliest = a
                .iter()
                .zip(b)
                .find(|(a, b)| a["screens"] != b["screens"] || a["registers"] != b["registers"]);
            let stable = rows[left]["repeatable_at_checkpoints"] == true
                && rows[right]["repeatable_at_checkpoints"] == true;
            comparisons.push(serde_json::json!({"left":rows[left]["name"],"right":rows[right]["name"],
            "earliest_sampled_divergence":earliest.map(|(a,_)|a["frame"].clone()),
            "repeatability_confirmed":stable,"verdict":"observation; requires an independent reference to identify a bug"}));
        }
    }
    comparisons
}

/// Fixed context of a matrix profile's repeats.
struct MatrixRun<'a, 'b, Create, Stop> {
    deps: &'a MatrixDeps<'b>,
    create: &'a Create,
    stop: &'a Stop,
    checkpoints: &'a [u16],
    frames: u16,
    deadline: Instant,
}

impl<Create, CreateFut, Stop, StopFut> MatrixRun<'_, '_, Create, Stop>
where
    Create: Fn(Option<PathBuf>) -> CreateFut,
    CreateFut: std::future::Future<Output = io::Result<SessionInfo>> + Send,
    Stop: Fn(String) -> StopFut,
    StopFut: std::future::Future<Output = io::Result<()>> + Send,
{
    /// One repeat of one profile, with the target stopped afterwards.
    async fn repeat(
        &self,
        profile: &MatrixProfile,
        repeat: u8,
        asset: &str,
    ) -> io::Result<serde_json::Value> {
        if Instant::now() >= self.deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "matrix host deadline",
            ));
        }
        let worker = profile
            .backend
            .as_ref()
            .and_then(|name| self.deps.config.workers.get(name))
            .map(PathBuf::as_path);
        let info = (self.create)(worker.map(PathBuf::from)).await?;
        let run = self.one_run(&info, profile, repeat, asset).await;
        let stopped = (self.stop)(info.id.clone()).await;
        let value = run?;
        stopped?;
        Ok(value)
    }

    /// Run one session to `frames`, sampling every checkpoint.
    async fn one_run(
        &self,
        info: &SessionInfo,
        profile: &MatrixProfile,
        repeat: u8,
        asset: &str,
    ) -> io::Result<serde_json::Value> {
        let handle = self.deps.sessions.handle(&info.id)?;
        let mut native = handle.native.lock().await;
        crate::native_session::apply_profile(&mut native, &profile.settings).await?;
        native.load(&self.deps.assets.resolve_asset(asset)?).await?;
        let mut at = 0;
        let mut snapshots = Vec::new();
        for checkpoint in self.checkpoints {
            let status = native.advance(checkpoint - at).await?;
            at = *checkpoint;
            if status["frames"] != *checkpoint {
                return Err(io::Error::other(
                    "matrix stopped before its aligned checkpoint",
                ));
            }
            let screens = crate::native_session::capture(&mut native)
                .await?
                .into_iter()
                .map(|frame| {
                    serde_json::json!({
                        "screen":frame.lease.screen,"width":frame.lease.width,"height":frame.lease.height,
                        "sha256":format!("{:x}",Sha256::digest(&frame.bgra))})
                })
                .collect::<Vec<_>>();
            let registers = native.registers(0).await?;
            snapshots.push(serde_json::json!({"frame":checkpoint,"screens":screens,"registers":registers["registers"]}));
            if Instant::now() >= self.deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "matrix host deadline",
                ));
            }
        }
        if at < self.frames {
            native.advance(self.frames - at).await?;
        }
        let status = native.status().await?;
        Ok(
            serde_json::json!({"repeat":repeat,"profile_hash":crate::native_session::profile_hash(&native),
            "identity":status["identity"],"renderer":status["identity"]["renderer"],
            "checkpoints":snapshots,"final_status":status}),
        )
    }
}

impl ProfileComparison {
    pub(super) fn browse_storage(
        &self,
        root: &Path,
        area: lotus_protocol::debug::StorageArea,
        path: &str,
        offset: u32,
        limit: u32,
    ) -> io::Result<serde_json::Value> {
        let base = root
            .join(match area {
                lotus_protocol::debug::StorageArea::Nand => "nand",
                lotus_protocol::debug::StorageArea::Sdmc => "sdmc",
            })
            .canonicalize()?;
        let relative = Path::new(path);
        if relative
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return Err(io::Error::other("storage path must stay below its area"));
        }
        let directory = base.join(relative).canonicalize()?;
        if !directory.starts_with(&base) {
            return Err(io::Error::other("storage path escaped session root"));
        }
        let mut entries = Vec::new();
        for entry in fs::read_dir(directory)? {
            if entries.len() == 10000 {
                return Err(io::Error::other(
                    "directory listing exceeds 10000-entry budget",
                ));
            }
            let entry = entry?;
            let kind = entry.file_type()?;
            entries.push(
                serde_json::json!({"name":entry.file_name().to_string_lossy(),
                "kind":if kind.is_symlink(){"link"}else if kind.is_dir(){"directory"}else{"file"},
                "bytes":if kind.is_file(){Some(entry.metadata()?.len())}else{None}}),
            );
        }
        entries.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
        let total = entries.len();
        Ok(serde_json::json!({"area":area,"path":path,"total":total,
            "entries":entries.into_iter().skip(offset as usize).take(limit as usize).collect::<Vec<_>>(),
            "next":if (offset as usize)+(limit as usize)<total{Some(offset+limit)}else{None}}))
    }
    pub(super) async fn matrix<Create, CreateFut, Stop, StopFut>(
        &self,
        deps: &MatrixDeps<'_>,
        create: &Create,
        stop: &Stop,
        request: &MatrixRequest<'_>,
    ) -> io::Result<serde_json::Value>
    where
        Create: Fn(Option<PathBuf>) -> CreateFut,
        CreateFut: std::future::Future<Output = io::Result<SessionInfo>> + Send,
        Stop: Fn(String) -> StopFut,
        StopFut: std::future::Future<Output = io::Result<()>> + Send,
    {
        let MatrixRequest {
            id,
            profiles,
            frames,
            checkpoints,
            repeats,
            client,
        } = *request;
        let parent = deps.sessions.handle(id)?;
        let asset = parent
            .info()
            .asset
            .ok_or_else(|| io::Error::other("matrix requires approved loaded content"))?;
        let mut native = parent.native.lock().await;
        check_lease(&parent, client)?;
        parent.set_playing(false);
        pause_if_running(&mut native).await?;
        drop(native);
        // Resolve every selector before starting any target.
        check_backends(deps, profiles)?;
        let run = MatrixRun {
            deps,
            create,
            stop,
            checkpoints,
            frames,
            deadline: Instant::now() + Duration::from_secs(180),
        };
        let mut rows = Vec::new();
        for profile in profiles {
            let mut runs = Vec::new();
            for repeat in 0..repeats {
                runs.push(run.repeat(profile, repeat, &asset).await?);
            }
            let deterministic = runs
                .windows(2)
                .all(|pair| pair[0]["checkpoints"] == pair[1]["checkpoints"]);
            rows.push(serde_json::json!({"name":profile.name,"repeatable_at_checkpoints":if repeats>1 {Some(deterministic)}else{None},"runs":runs}));
        }
        let comparisons = compare_rows(&rows);
        let build = deps.builds.content_record(&asset);
        let report = serde_json::json!({"build":build,"profiles":rows,"comparisons":comparisons,
            "alignment":"presented guest frames; CPU state and screen hashes compared separately from host time",
            "source_session":id,"asset":asset,"evidence":"verified emulator run"});
        let artifact = self.publish_json(deps.assets, deps.sessions, id, &report)?;
        Ok(serde_json::json!({"report":report,"artifacts":[artifact]}))
    }

    pub(super) fn publish_json(
        &self,
        assets: &AssetService,
        sessions: &SessionRegistry,
        session: &str,
        value: &serde_json::Value,
    ) -> io::Result<Artifact> {
        let bytes = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
        if bytes.len() > 8 << 20 {
            return Err(io::Error::other("report artifact exceeds 8 MiB"));
        }
        let mut published = assets.publish(
            sessions,
            session,
            vec![NewArtifact {
                bytes,
                screen: "report".into(),
                width: 0,
                height: 0,
                mime_type: "application/json".into(),
                extension: "json",
            }],
        )?;
        Ok(published.remove(0))
    }
}

/// Run one matrix comparison over `host`'s sessions.
pub(super) async fn matrix_route(
    host: &super::Supervisor,
    id: &str,
    profiles: &[MatrixProfile],
    frames: u16,
    checkpoints: &[u16],
    repeats: u8,
    client: &str,
) -> io::Result<serde_json::Value> {
    let deps = MatrixDeps {
        sessions: &host.session_registry,
        config: &host.config,
        builds: &host.builds,
        assets: &host.asset_service,
    };
    let request = MatrixRequest {
        id,
        profiles,
        frames,
        checkpoints,
        repeats,
        client,
    };
    host.profile_comparison()
        .matrix(
            &deps,
            &|worker: Option<PathBuf>| {
                async move {
                    host.create_seeded(
                        super::SessionKind::Secondary { parent: None },
                        None,
                        crate::telemetry::Actor::Host,
                        None,
                        worker.as_deref(),
                    )
                    .await
                }
            },
            &|session: String| async move { host.stop(&session, crate::telemetry::Actor::Host).await },
            &request,
        )
        .await
}

/// Browse one session's storage area and decorate the listing for return.
pub(super) fn browse_route(
    host: &super::Supervisor,
    handle: &SessionHandle,
    area: lotus_protocol::debug::StorageArea,
    path: &str,
    offset: u32,
    limit: u32,
    native: &mut crate::native_session::NativeSession,
) -> io::Result<serde_json::Value> {
    let mut result =
        host.profile_comparison()
            .browse_storage(&handle.root, area, path, offset, limit)?;
    crate::native_session::decorate(native, &mut result);
    Ok(result)
}
