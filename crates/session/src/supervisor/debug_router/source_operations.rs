//! Source debug commands: breakpoints, stepping, excerpts, and
//! variable inspection.

use std::collections::BTreeMap;
use std::io;

use lotus_protocol::debug::DebugCommand;

use super::super::pause_if_running;
use super::super::session_handle::SessionHandle;
use super::super::Actor;
use super::super::DebugCancellation;
use super::super::SourceRoot;
use super::execution::check_lease;

pub(crate) async fn run(
    source_roots: &BTreeMap<String, SourceRoot>,
    handle: &SessionHandle,
    native: &mut crate::native_session::NativeSession,
    command: &DebugCommand,
    client: &str,
    scope: &super::super::DebugScope<'_>,
) -> io::Result<serde_json::Value> {
    let check = || scope.cancellation.map_or(Ok(()), DebugCancellation::check);
    match command {
        DebugCommand::SourceBreakpointSet { file, line } => {
            return breakpoint_set(handle, native, client, file, *line).await;
        }
        DebugCommand::SourceBreakpointRemove { id } => {
            return breakpoint_remove(handle, native, client, *id).await;
        }
        DebugCommand::SourceBreakpoints => {
            return crate::source_debug::list(&handle.source_breakpoints, native).await;
        }
        DebugCommand::SourceStep {
            core,
            mode,
            max_instructions,
        } => {
            return source_step(
                handle,
                native,
                client,
                *core,
                *mode,
                *max_instructions,
                &check,
            )
            .await;
        }
        DebugCommand::InspectVariable {
            core,
            frame,
            name,
            depth,
        } => {
            let query = name.clone().map_or(
                lotus_debugger::variables::Query::Frame,
                lotus_debugger::variables::Query::Name,
            );
            return inspect_query(handle, native, *core, *frame, *depth, query).await;
        }
        DebugCommand::InspectExpression {
            core,
            frame,
            expression,
            depth,
        } => {
            return inspect_query(
                handle,
                native,
                *core,
                *frame,
                *depth,
                lotus_debugger::variables::Query::Expression(expression.clone()),
            )
            .await;
        }
        DebugCommand::SourceExcerpt {
            file,
            line,
            context,
        } => {
            return crate::source_debug::excerpt(
                &handle.symbols,
                native,
                source_roots,
                file,
                *line,
                *context,
            )
            .await;
        }
        _ => {}
    }
    Err(io::Error::other("unrouted source command"))
}

async fn inspect_query(
    handle: &SessionHandle,
    native: &mut crate::native_session::NativeSession,
    core: u32,
    frame: u32,
    depth: u32,
    query: lotus_debugger::variables::Query,
) -> io::Result<serde_json::Value> {
    crate::variables::inspect(&handle.symbols, native, core, frame, depth, query).await
}

async fn breakpoint_set(
    handle: &SessionHandle,
    native: &mut crate::native_session::NativeSession,
    client: &str,
    file: &str,
    line: u32,
) -> io::Result<serde_json::Value> {
    check_lease(handle, client)?;
    handle.set_playing(false);
    pause_if_running(native).await?;
    return crate::source_debug::set(
        &handle.symbols,
        &handle.source_breakpoints,
        native,
        file,
        line,
    )
    .await;
}

async fn breakpoint_remove(
    handle: &SessionHandle,
    native: &mut crate::native_session::NativeSession,
    client: &str,
    id: u64,
) -> io::Result<serde_json::Value> {
    check_lease(handle, client)?;
    handle.set_playing(false);
    pause_if_running(native).await?;
    return crate::source_debug::remove(&handle.source_breakpoints, native, id).await;
}

async fn source_step(
    handle: &SessionHandle,
    native: &mut crate::native_session::NativeSession,
    client: &str,
    core: u32,
    mode: lotus_protocol::debug::SourceStepMode,
    max_instructions: u32,
    check: &(dyn Fn() -> io::Result<()> + Sync),
) -> io::Result<serde_json::Value> {
    check_lease(handle, client)?;
    handle.set_playing(false);
    pause_if_running(native).await?;
    handle.record(Actor::Host, client);
    return crate::source_debug::step(
        &handle.symbols,
        native,
        core,
        mode,
        max_instructions,
        &check,
    )
    .await;
}
