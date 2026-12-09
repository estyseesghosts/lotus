//! `suite` subcommands: run, show, list, detail, compare, export, bisect.

use anyhow::bail;
use anyhow::Result;

pub(super) fn suite(args: &[String]) -> Result<()> {
    use lotus_runner::assessment::Status;
    use lotus_runner::history;
    use lotus_runner::suite;
    let report = match args {
        #[cfg(windows)]
        [command, config, plan] if command == "bisect" => {
            use lotus_session::supervisor::HostConfig;
            use lotus_session::supervisor::Supervisor;
            use std::path::Path;
            use std::sync::Arc;
            let config: HostConfig = serde_json::from_slice(&std::fs::read(config)?)?;
            let host = Arc::new(Supervisor::new(config)?);
            let report = tokio::runtime::Runtime::new()?.block_on(async {
                let result = lotus_runner::bisect::run(&host, Path::new(plan)).await;
                host.close().await;
                result
            })?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            if let Some(reason) = report.reason {
                bail!("bisect {} unresolved: {reason}", report.id);
            }
            return Ok(());
        }
        [command, manifest, worker, output, revision] if command == "run" => {
            let report = tokio::runtime::Runtime::new()?.block_on(suite::run(
                std::path::Path::new(manifest),
                std::path::Path::new(worker),
                std::path::Path::new(output),
                revision,
            ))?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            if report.status != Status::Pass {
                bail!("suite {} finished with {:?}", report.id, report.status);
            }
            return Ok(());
        }
        [command, output, id] if command == "show" => {
            suite::show(std::path::Path::new(output), id)?
        }
        [command, output] if command == "list" => {
            println!(
                "{}",
                serde_json::to_string_pretty(&history::list(std::path::Path::new(output))?)?
            );
            return Ok(());
        }
        [command, output, id] if command == "detail" => {
            println!(
                "{}",
                serde_json::to_string_pretty(&history::detail(std::path::Path::new(output), id)?)?
            );
            return Ok(());
        }
        [command, output, baseline, candidate] if command == "compare" => {
            println!(
                "{}",
                serde_json::to_string_pretty(&history::compare(
                    std::path::Path::new(output),
                    baseline,
                    candidate
                )?)?
            );
            return Ok(());
        }
        [command, history, baseline, candidate, output] if command == "export" => {
            lotus_runner::repro::export(
                std::path::Path::new(history),
                baseline,
                candidate,
                std::path::Path::new(output),
            )?;
            return Ok(());
        }
        _ => {
            bail!("usage: ctr-cli suite <run|show|list|detail|compare|export|bisect>; see ctr-cli --help")
        }
    };
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
