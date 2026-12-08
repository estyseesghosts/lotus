//! Investigations and evidence: GDB, debugger commands, registers, memory,
//! regression history and recorded tests.

use std::io;

use super::gdb_status;
use super::investigation_operation;
use super::json;
use super::record_test_operation;
use super::tool_result;
use super::unconfigured_host;
use super::Actor;
use super::CallToolResult;
use super::ContentBlock;
use super::DebugArgs;
use super::GdbArgs;
use super::GdbOperation;
use super::InvestigationArgs;
use super::InvestigationOperation;
use super::LotusServer;
use super::MemoryArgs;
use super::RecordTestArgs;
use super::RegistersArgs;
use super::RegressionHistoryArgs;
use super::RegressionHistoryOperation;
use super::RestoreInvestigationBreakpointArgs;

pub(super) async fn lotus_gdb(server: &LotusServer, args: GdbArgs) -> CallToolResult {
    tool_result(
        async {
            let host = server.require_host()?;
            let gdb = server
                .gdb
                .as_ref()
                .ok_or_else(|| io::Error::other("GDB service is unavailable"))?;
            let target = lotus_gdb::Target::resolve(host, &args.session)?;
            match args.operation {
                GdbOperation::Start => Ok(gdb_status(gdb.start(target, args.port).await?)),
                GdbOperation::Status => Ok(gdb_status(gdb.status(&target)?)),
                GdbOperation::Stop => {
                    gdb.stop(&target).await?;
                    Ok(serde_json::json!({"stopped": true}))
                }
            }
        }
        .await,
    )
}

pub(super) async fn lotus_debug(server: &LotusServer, args: DebugArgs) -> CallToolResult {
    let result = async {
        server
            .require_host()?
            .debug(&args.session, &args.command, Actor::Mcp)
            .await
    }
    .await;
    tool_result(result)
}

pub(super) async fn lotus_registers(server: &LotusServer, args: RegistersArgs) -> CallToolResult {
    let result = async {
        let host = server.require_host()?;
        host.session_registry()
            .registers(&args.session, args.core)
            .await
    }
    .await;
    tool_result(result)
}

pub(super) async fn lotus_read_memory(server: &LotusServer, args: MemoryArgs) -> CallToolResult {
    let result = async {
        let host = server.require_host()?;
        host.session_registry()
            .memory(&args.session, args.address, args.length)
            .await
    }
    .await;
    tool_result(result)
}

pub(super) async fn lotus_investigation(
    server: &LotusServer,
    args: InvestigationArgs,
) -> CallToolResult {
    let Some(host) = server.host.clone() else {
        return tool_result(Err(unconfigured_host()));
    };
    let attached = server.attached_investigation.clone();
    let bundle = matches!(args.operation, InvestigationOperation::Bundle { .. });
    let replay_path = match &args.operation {
        InvestigationOperation::Export {
            replay_scenario: Some(handle),
            ..
        } => server.scenarios.get(handle).cloned(),
        _ => None,
    };
    let result = tokio::task::spawn_blocking(move || {
        investigation_operation(&host, &attached, args.operation, replay_path)
    })
    .await
    .map_err(io::Error::other)
    .and_then(|result| result);
    if bundle {
        if let Ok(value) = &result {
            let mut content = vec![ContentBlock::text(value.to_string())];
            for image in value["images"].as_array().into_iter().flatten() {
                if let Some(data) = image["data"].as_str() {
                    content.push(ContentBlock::image(data, "image/png"));
                }
            }
            return CallToolResult::success(content);
        }
    }
    tool_result(result)
}

pub(super) async fn lotus_regression_history(
    server: &LotusServer,
    args: RegressionHistoryArgs,
) -> CallToolResult {
    use lotus_runner::history;
    let result = server
        .require_host()
        .map(|host| host.config().storage_root.join(history::HISTORY_DIRECTORY));
    let root = match result {
        Ok(root) => root,
        Err(error) => return tool_result(Err(error)),
    };
    tool_result(
        tokio::task::spawn_blocking(move || match args.operation {
            RegressionHistoryOperation::List => json(&history::list(&root)?),
            RegressionHistoryOperation::Detail { id } => json(&history::detail(&root, &id)?),
            RegressionHistoryOperation::Compare {
                baseline,
                candidate,
            } => json(&history::compare(&root, &baseline, &candidate)?),
        })
        .await
        .map_err(io::Error::other)
        .and_then(|result| result),
    )
}

pub(super) async fn lotus_record_test(
    server: &LotusServer,
    args: RecordTestArgs,
) -> CallToolResult {
    let result = async {
        let host = server.require_host()?;
        record_test_operation(host, &args.session, args.operation, Actor::Mcp).await
    }
    .await;
    tool_result(result)
}

pub(super) async fn lotus_investigation_restore_breakpoint(
    server: &LotusServer,
    args: RestoreInvestigationBreakpointArgs,
) -> CallToolResult {
    let Some(host) = server.host.as_ref() else {
        return tool_result(Err(unconfigured_host()));
    };
    tool_result(
        lotus_session::supervisor::restore_investigation_breakpoint(
            host,
            args.id,
            args.expected_revision,
            args.index,
            &args.target,
            Actor::Mcp,
        )
        .await,
    )
}

/// Export one investigation as a scenario bundle.
pub(super) fn export_recording(
    host: &lotus_session::supervisor::Supervisor,
    id: &str,
    expected_revision: u64,
    screenshots: &[String],
    trace_slices: &[crate::tool_arguments::EvidenceTraceSlice],
    replay_scenario: &Option<String>,
    include_notes: bool,
    replay_path: Option<&std::path::Path>,
) -> std::io::Result<serde_json::Value> {
    if host.allows_control() && replay_scenario.is_some() && replay_path.is_none() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "unknown scenario handle",
        ));
    }
    crate::evidence::export(
        host,
        id,
        expected_revision,
        crate::evidence::Selections {
            screenshots,
            trace_slices,
            include_notes,
            replay_scenario: replay_path,
        },
    )
}
