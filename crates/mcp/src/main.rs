//! Headless LOTUS: the MCP server over stdio, no window.
//!
//! Local only: MCP uses stdio and opt-in GDB listens on loopback. When the
//! MCP client disconnects every session is stopped, so secondary data is
//! discarded and primary cards are unlocked.

use lotus_mcp::LotusServer;
use lotus_session::host_resolve::{self, Backend, Launch, Locations};
use lotus_session::supervisor::parse_asset_dir;
use rmcp::ServiceExt;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // `lotus-mcp [host.json] [--data-dir DIR] [--backend CITnLO|AZAHAR] [--asset-dir handle=path ...]`.
    let mut config_path = None;
    let mut data_dir = None;
    let mut backend = None;
    let mut asset_dirs = Vec::new();
    let mut arguments = std::env::args_os().skip(1);
    while let Some(argument) = arguments.next() {
        if argument == "--asset-dir" {
            let value = arguments.next().ok_or("--asset-dir expects handle=path")?;
            asset_dirs.push(parse_asset_dir(&value.to_string_lossy())?);
        } else if argument == "--data-dir" {
            data_dir = Some(std::path::PathBuf::from(
                arguments.next().ok_or("--data-dir expects DIR")?,
            ));
        } else if argument == "--backend" {
            let value = arguments
                .next()
                .ok_or("--backend expects CITnLO or AZAHAR")?;
            backend = Some(
                Backend::parse(&value.to_string_lossy())
                    .ok_or("--backend expects CITnLO or AZAHAR")?,
            );
        } else if config_path.is_none() {
            config_path = Some(std::path::PathBuf::from(argument));
        } else {
            return Err("usage: lotus-mcp [host.json] [--data-dir DIR] [--backend CITnLO|AZAHAR] [--asset-dir handle=path ...]".into());
        }
    }
    let explicitly_configured = config_path.is_some() || data_dir.is_some();
    let resolved = host_resolve::resolve_optional(
        Launch {
            config: config_path,
            data_dir: data_dir.clone(),
            backend,
            ..Launch::default()
        },
        &Locations::from_process(),
    )?;
    let server = match resolved {
        Some(mut resolved) => {
            resolved
                .config
                .asset_directories
                .extend(asset_dirs.into_iter().map(|dir| (dir.handle, dir.path)));
            let scenarios = resolved.config.scenarios.clone();
            LotusServer::configured(resolved.config, scenarios)?
        }
        None if !explicitly_configured && asset_dirs.is_empty() => LotusServer::new(),
        None if !asset_dirs.is_empty() => return Err("--asset-dir needs a host.json".into()),
        None => {
            return Err(format!(
                "no configured host at {}; pass a host.json or install the packaged worker",
                data_dir.map_or_else(
                    || "the default data directory".to_string(),
                    |dir| dir.display().to_string()
                )
            )
            .into())
        }
    };
    // Each session supervises itself (lotus_session::supervisor); there is no host pump.
    let host = server.host().cloned();
    let gdb = server.gdb().cloned();
    let service = server.serve(rmcp::transport::stdio()).await?;
    let result = service.waiting().await;
    if let Some(gdb) = gdb {
        gdb.close().await;
    }
    if let Some(host) = host {
        let outcomes = host.close().await;
        report_closed(&host, &outcomes);
    }
    result?;
    Ok(())
}

/// Report the close outcomes, then release the storage root last (E2):
/// sessions are stopped, so nothing still relies on owning the root.
fn report_closed(
    host: &lotus_session::supervisor::Supervisor,
    outcomes: &[(String, std::io::Result<()>)],
) {
    let failed: Vec<String> = outcomes
        .iter()
        .filter_map(|(id, result)| result.as_ref().err().map(|e| format!("{id}: {e}")))
        .collect();
    eprintln!(
        "LOTUS closed {} session(s), {} not cleanly; primary cards retained, secondary guest data discarded. Session handles expire with this server.",
        outcomes.len(),
        failed.len()
    );
    for line in failed {
        eprintln!("  {line}");
    }
    drop(host.root_ownership().release_root());
}
