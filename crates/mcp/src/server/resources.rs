//! Resource operations: captures, screenshots, artifact retention and
//! artifact resources.

use base64::Engine;

use std::io;

use super::json;
use super::tool_result;
use super::Artifact;
use super::CallToolResult;
use super::CaptureImageArgs;
use super::ContentBlock;
use super::ErrorData;
use super::ListResourcesResult;
use super::LotusServer;
use super::PinArtifactArgs;
use super::ReadResourceRequestParams;
use super::ReadResourceResponse;
use super::ReadResourceResult;
use super::ReleaseArtifactsArgs;
use super::Resource;
use super::ResourceContents;
use super::SessionArgs;

pub(super) async fn lotus_capture(server: &LotusServer, args: SessionArgs) -> CallToolResult {
    let result = async {
        let host = server.require_host()?;
        host.session_registry()
            .capture(host.asset_service(), &args.session)
            .await
    }
    .await;
    match result {
        Ok(artifacts) => CallToolResult::success(
            artifacts
                .iter()
                .map(|artifact| ContentBlock::resource_link(resource(artifact)))
                .collect(),
        ),
        Err(error) => tool_result(Err(error)),
    }
}

pub(super) async fn lotus_capture_image(
    server: &LotusServer,
    args: CaptureImageArgs,
) -> CallToolResult {
    let result = async {
        let host = server.require_host()?;
        // Bound the number of owned scaled frame pairs queued for encoding.
        let slot = server
            .screenshot_slots
            .clone()
            .acquire_owned()
            .await
            .map_err(io::Error::other)?;
        let frames = host
            .session_registry()
            .capture_frames(&args.session, args.scale.unwrap_or(1))
            .await?;
        // The worker can make progress while its owned screen copies are encoded.
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            crate::screenshot::inline_images(frames)
        })
        .await
        .map_err(io::Error::other)?
    }
    .await;
    match result {
        Ok(content) => CallToolResult::success(content),
        Err(error) => tool_result(Err(error)),
    }
}

pub(super) async fn lotus_release_artifacts(
    server: &LotusServer,
    args: ReleaseArtifactsArgs,
) -> CallToolResult {
    tool_result(server.require_host().and_then(|host| {
        let released = host.asset_service().release_artifacts(&args.uris)?;
        Ok(serde_json::json!({"released": released, "usage": host.asset_service().artifact_usage(host.session_registry())}))
    }))
}

pub(super) async fn lotus_pin_artifact(
    server: &LotusServer,
    args: PinArtifactArgs,
) -> CallToolResult {
    tool_result(
        server
            .require_host()
            .and_then(|host| json(&host.asset_service().pin_artifact(&args.uri, args.pinned)?)),
    )
}

pub(super) async fn list_resources(server: &LotusServer) -> Result<ListResourcesResult, ErrorData> {
    let resources = server
        .host
        .as_deref()
        .map(|host| host.asset_service().artifacts())
        .unwrap_or_default()
        .iter()
        .map(resource)
        .collect();
    Ok(ListResourcesResult::with_all_items(resources))
}

pub(super) async fn read_resource(
    server: &LotusServer,
    request: ReadResourceRequestParams,
) -> Result<ReadResourceResponse, ErrorData> {
    let bytes = server
        .resource_bytes(&request.uri)
        .await
        .map_err(|error| ErrorData::invalid_params(error.to_string(), None))?;
    let mime = server
        .require_host()
        .map_err(|error| ErrorData::invalid_params(error.to_string(), None))?
        .asset_service()
        .artifacts()
        .into_iter()
        .find(|a| a.uri == request.uri)
        .map(|a| a.mime_type)
        .unwrap_or_else(|| "application/octet-stream".into());
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    Ok(ReadResourceResult::new(vec![
        ResourceContents::blob(encoded, request.uri).with_mime_type(mime)
    ])
    .into())
}

fn resource(artifact: &Artifact) -> Resource {
    Resource::new(&artifact.uri, &artifact.screen)
        .with_mime_type(&artifact.mime_type)
        .with_size(artifact.bytes as u64)
        .with_description(format!(
            "{} {}x{}, SHA-256 {}",
            artifact.mime_type, artifact.width, artifact.height, artifact.sha256
        ))
}
