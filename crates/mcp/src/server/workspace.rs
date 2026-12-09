//! Workspace and session control: create, load, run, pause, settings,
//! input, cards and status.

use std::io;

use lotus_session::native_session::ScreenRegion;
use lotus_session::test_recording::{MarkRead, MarkRegion};

use super::json;
use super::tool_result;
use super::Actor;
use super::AdvanceArgs;
use super::CallToolResult;
use super::ControlArgs;
use super::ControlOperation;
use super::CreateArgs;
use super::InputArgs;
use super::InputPresetArgs;
use super::InputPresetOperation;
use super::InputState;
use super::KindArg;
use super::LoadArgs;
use super::LotusServer;
use super::SessionArgs;
use super::SessionKind;
use super::SettingsArgs;
use super::SettingsChangeArgs;
use super::SettingsOperation;
use super::SettingsSchemaArgs;
use super::Supervisor;
use super::WorkspaceArgs;
use super::GUEST_REFRESH_HZ;

pub(super) async fn lotus_status(server: &LotusServer) -> String {
    let host = server.host.as_deref();
    serde_json::json!({
            "protocol_version": lotus_protocol::protocol_id(),
            "frontend": server.frontend.name(),
            "frontend_pid": std::process::id(),
            "control": host.is_some_and(|host| host.config().allows_control()),
            "sessions": host.map(|host| host.session_registry().summaries()).unwrap_or_default(),
            "cards": host.and_then(|host| host.cards().ok()).unwrap_or_default(),
            "mounted_cards": host.map(|host| host.session_registry().mounted_cards()).unwrap_or_default(),
            "assets": host.map(|host| host.asset_service().assets()).unwrap_or_default(),
            "unavailable_asset_directories": host.map(|host| host.asset_service().unavailable_asset_directories()).unwrap_or_default(),
            "max_sessions": host.map(|host| host.config().max_sessions()).unwrap_or(0),
            "guest_refresh_hz": GUEST_REFRESH_HZ,
            "frontend_metrics": host.map(Supervisor::frontend_metrics).unwrap_or_default(),
            "artifacts": host.map(|host| host.asset_service().artifact_usage(host.session_registry())),
            "policy": host.map(Supervisor::policy_status),
            "workspace": host.map(|host| host.workspace_authority().workspace()),
        })
        .to_string()
}

pub(super) async fn lotus_list_sessions(server: &LotusServer) -> CallToolResult {
    tool_result(
        server
            .require_host()
            .and_then(|host| json(&host.session_registry().summaries())),
    )
}

pub(super) async fn lotus_list_cards(server: &LotusServer) -> CallToolResult {
    tool_result(server.require_host().and_then(|host| {
        Ok(serde_json::json!({
            "cards": host.cards()?,
            "mounted": host.session_registry().mounted_cards(),
        }))
    }))
}

pub(super) async fn lotus_settings_schema(
    _server: &LotusServer,
    args: SettingsSchemaArgs,
) -> CallToolResult {
    tool_result(Ok(
        lotus_settings::Registry::builtin().schema(args.scope.map(Into::into))
    ))
}

pub(super) async fn lotus_settings(server: &LotusServer, args: SettingsArgs) -> CallToolResult {
    let result = async {
        let host = server.require_host()?;
        host.settings_service()
            .settings(&args.target.into(), host.session_registry())
            .await
    }
    .await;
    tool_result(result)
}

pub(super) async fn lotus_settings_change(
    server: &LotusServer,
    args: SettingsChangeArgs,
) -> CallToolResult {
    let result = async {
        let host = server.require_host()?;
        let target = args.target.into();
        let key = || {
            args.key
                .as_deref()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "key is required"))
        };
        let changes = match args.operation {
            SettingsOperation::Set => {
                let value = args.value.clone().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "value is required for set")
                })?;
                host.settings_service()
                    .set_setting(
                        &target,
                        key()?,
                        Some(value),
                        Actor::Mcp,
                        host.session_registry(),
                    )
                    .await?
            }
            SettingsOperation::Unset => {
                host.settings_service()
                    .set_setting(&target, key()?, None, Actor::Mcp, host.session_registry())
                    .await?
            }
            SettingsOperation::Reset => {
                host.settings_service()
                    .reset_settings(&target, Actor::Mcp, host.session_registry())
                    .await?
            }
        };
        let mut report = host
            .settings_service()
            .settings(&target, host.session_registry())
            .await?;
        report["changes"] = serde_json::to_value(changes).map_err(io::Error::other)?;
        Ok(report)
    }
    .await;
    tool_result(result)
}

pub(super) async fn lotus_input_presets(
    server: &LotusServer,
    args: InputPresetArgs,
) -> CallToolResult {
    use lotus_session::settings_store::PresetChange;
    let result = (|| {
        let host = server.require_host()?;
        let need = |value: Option<String>, what: &str| {
            value.ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, format!("{what} is required"))
            })
        };
        let change = match args.operation {
            InputPresetOperation::List => {
                let (saved, problems) = host.settings_service().input_presets();
                return Ok(serde_json::json!({
                    "builtin": lotus_input::layout::builtins()
                        .iter()
                        .map(|p| p.name.clone())
                        .collect::<Vec<_>>(),
                    "saved": saved.iter().map(|p| p.name.clone()).collect::<Vec<_>>(),
                    "problems": problems,
                }));
            }
            InputPresetOperation::Export => {
                let json = host
                    .settings_service()
                    .export_input_preset(&need(args.name, "name")?)?;
                return serde_json::from_str(&json).map_err(io::Error::other);
            }
            InputPresetOperation::Import => PresetChange::Import {
                json: need(args.json, "json")?,
            },
            InputPresetOperation::Duplicate => PresetChange::Duplicate {
                from: need(args.name, "name")?,
                to: need(args.to, "to")?,
            },
            InputPresetOperation::Rename => PresetChange::Rename {
                from: need(args.name, "name")?,
                to: need(args.to, "to")?,
            },
            InputPresetOperation::Delete => PresetChange::Delete {
                name: need(args.name, "name")?,
            },
        };
        let (name, warnings) = host.settings_service().change_input_preset(change)?;
        Ok(serde_json::json!({
            "name": name,
            "warnings": warnings.iter().map(ToString::to_string).collect::<Vec<_>>(),
        }))
    })();
    tool_result(result)
}

pub(super) async fn lotus_create_session(server: &LotusServer, args: CreateArgs) -> CallToolResult {
    let result = async {
        let host = server.require_host()?;
        let kind = match (args.kind, args.card) {
            (KindArg::Primary, Some(card)) => SessionKind::Primary { card },
            (KindArg::Primary, None) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "a primary session needs a card",
                ))
            }
            (KindArg::Secondary, parent) => SessionKind::Secondary { parent },
        };
        let info = host.create(kind, args.asset.as_deref(), Actor::Mcp).await?;
        Ok(serde_json::json!({"session": info.id, "info": info}))
    }
    .await;
    tool_result(result)
}

pub(super) async fn lotus_load(server: &LotusServer, args: LoadArgs) -> CallToolResult {
    let result = async {
        let host = server.require_host()?;
        json(&host.load(&args.session, &args.asset, Actor::Mcp).await?)
    }
    .await;
    tool_result(result)
}

pub(super) async fn lotus_run_until(server: &LotusServer, args: AdvanceArgs) -> CallToolResult {
    let result = async {
        let host = server.require_host()?;
        host.advance(&args.session, args.frames, Actor::Mcp).await
    }
    .await;
    tool_result(result)
}

pub(super) async fn lotus_control(server: &LotusServer, args: ControlArgs) -> CallToolResult {
    let result = async {
        let host = server.require_host()?;
        let id = &args.session;
        match args.operation {
            ControlOperation::Run => {
                host.run(id, Actor::Mcp).await?;
                Ok(serde_json::json!({"playing": true}))
            }
            ControlOperation::Pause => host.pause(id, Actor::Mcp).await,
            ControlOperation::Reset => host.reset(id, Actor::Mcp).await,
            ControlOperation::Stop => {
                host.stop(id, Actor::Mcp).await?;
                Ok(serde_json::json!({"state": "stopped"}))
            }
        }
    }
    .await;
    tool_result(result)
}

pub(super) async fn lotus_session_status(
    server: &LotusServer,
    args: SessionArgs,
) -> CallToolResult {
    let result = async {
        let host = server.require_host()?;
        let status = host.session_registry().status(&args.session).await?;
        let summary = host.session_registry().summary(&args.session)?;
        Ok(serde_json::json!({"status": status, "session": summary}))
    }
    .await;
    tool_result(result)
}

pub(super) async fn lotus_input(server: &LotusServer, args: InputArgs) -> CallToolResult {
    let result = async {
        let host = server.require_host()?;
        let state = InputState {
            buttons: args.buttons,
            x: args.x,
            y: args.y,
            touch: args.touch,
            circle_pad: args.circle_pad,
            c_stick: args.c_stick,
        };
        host.input(&args.session, state, &args.owner, Actor::Mcp)
            .await
    }
    .await;
    tool_result(result)
}

pub(super) async fn lotus_workspace(server: &LotusServer, args: WorkspaceArgs) -> CallToolResult {
    tool_result(server.require_host().and_then(|host| {
        let Some(change) = args.operation.change() else {
            return json(&host.workspace_authority().workspace());
        };
        // The snapshot this change committed, not a later read another client may have
        // changed meanwhile.
        let snapshot = host.workspace_authority().update_workspace(
            &change,
            args.expected_revision,
            Actor::Mcp,
            host.session_registry(),
            host.config().allows_control(),
        )?;
        Ok(serde_json::json!({"committed": true, "workspace": snapshot}))
    }))
}

pub(super) async fn lotus_focus_session(server: &LotusServer, args: SessionArgs) -> CallToolResult {
    tool_result(server.require_host().and_then(|host| {
        host.presentation_focus().request_focus(
            &args.session,
            host.session_registry(),
            host.config().policy.focus_priority,
        )?;
        Ok(serde_json::json!({"frontend": server.frontend.name()}))
    }))
}

/// Convert tool-argument mark reads to recording reads.
pub(super) fn mark_reads(memory: &[crate::tool_arguments::RecordTestRead]) -> Vec<MarkRead> {
    memory
        .iter()
        .map(|read| MarkRead {
            address: read.address,
            width: read.width,
        })
        .collect()
}

/// Convert tool-argument regions to recording regions.
pub(super) fn mark_regions(
    regions: Vec<crate::tool_arguments::RecordTestRegion>,
) -> Vec<MarkRegion> {
    regions
        .into_iter()
        .map(|region| MarkRegion {
            screen: region.screen,
            region: ScreenRegion {
                x: region.x,
                y: region.y,
                width: region.width,
                height: region.height,
            },
        })
        .collect()
}
