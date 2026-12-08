//! Command dispatch: one arm per top-level command.

use anyhow::{bail, Context, Result};
use lotus_protocol::protocol_id;
use lotus_runner::Scenario;
use std::path::PathBuf;

#[cfg(windows)]
use super::investigation;
use super::pins::load_pins;
use super::settings_cmd;
use super::suite::suite;
use super::USAGE;

pub(super) fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = args.first().map(String::as_str).unwrap_or("help");

    match command {
        #[cfg(windows)]
        "investigation" => investigation::run(&args[1..])?,
        #[cfg(windows)]
        "record-test" => investigation::record_test(&args[1..])?,
        "debug-schema" => println!(
            "{}",
            serde_json::to_string_pretty(&lotus_protocol::debug_schema::schema())?
        ),
        "settings" if args.get(1).is_some_and(|a| a != "schema") => {
            use lotus_session::supervisor::{HostConfig, SettingsTarget, Supervisor};
            let operation = args[1].as_str();
            let config: HostConfig = serde_json::from_str(&std::fs::read_to_string(
                args.get(2).context(settings_cmd::SETTINGS_USAGE)?,
            )?)?;
            let target = match args
                .get(3)
                .map(String::as_str)
                .context(settings_cmd::SETTINGS_USAGE)?
            {
                "global" => SettingsTarget::Global,
                other => match other.strip_prefix("card:") {
                    Some(card) => SettingsTarget::Card { card: card.into() },
                    None => bail!("{}", settings_cmd::SETTINGS_USAGE),
                },
            };
            let key = args.get(4);
            tokio::runtime::Runtime::new()?.block_on(async {
                let host = Supervisor::new(config)?;
                let service = host.settings_service();
                let changes = settings_cmd::apply_settings_change(
                    service,
                    host.session_registry(),
                    operation,
                    &target,
                    key,
                    args.get(5),
                )
                .await?;
                let mut report = service.settings(&target, host.session_registry()).await?;
                if let Some(changes) = changes {
                    report["changes"] = serde_json::to_value(changes)?;
                }
                println!("{}", serde_json::to_string_pretty(&report)?);
                anyhow::Ok(())
            })?;
        }
        "settings" => {
            if args.get(1).map(String::as_str) != Some("schema") {
                bail!("usage: ctr-cli settings schema [global|primary|secondary]");
            }
            let scope = match args.get(2).map(String::as_str) {
                None => None,
                Some("global") => Some(lotus_settings::Scope::Global),
                Some("primary") => Some(lotus_settings::Scope::Primary),
                Some("secondary") => Some(lotus_settings::Scope::SecondaryRuntime),
                Some(other) => bail!("unknown scope {other:?}"),
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&lotus_settings::Registry::builtin().schema(scope))?
            );
        }
        "version" => {
            println!("lotus {}", env!("CARGO_PKG_VERSION"));
            println!("worker protocol {}", protocol_id());
        }
        "pins" => {
            let pins = load_pins()?;
            println!("{}", toml::to_string_pretty(&pins)?);
        }
        "mock" => {
            let executable = args
                .get(1)
                .context("usage: ctr-cli mock <worker-executable>")?;
            let root = std::env::temp_dir().join(format!(
                "lotus-cli-{}",
                lotus_protocol::envelope::SessionUuid::generate()
            ));
            let spec = lotus_session::WorkerSpec::new(executable, &root);
            let runtime = tokio::runtime::Runtime::new()?;
            runtime.block_on(async {
                let mut worker = lotus_session::controlled_worker::ControlledWorker::spawn(
                    &spec,
                    std::time::Duration::from_secs(3),
                )
                .await?;
                println!("{}", serde_json::to_string(&worker.status().await?)?);
                worker.stop().await
            })?;
        }
        "debug" => {
            use lotus_session::supervisor::{HostConfig, SessionKind, Supervisor};
            use lotus_session::telemetry::Actor;
            use std::io::BufRead;
            let config: HostConfig = serde_json::from_str(&std::fs::read_to_string(
                args.get(1).context("debug requires a host configuration")?,
            )?)?;
            let asset = args
                .get(2)
                .context("debug requires an asset handle or '-'")?;
            tokio::runtime::Runtime::new()?.block_on(async {
                let host = std::sync::Arc::new(Supervisor::new(config)?);
                let info = host
                    .create(
                        SessionKind::Secondary { parent: None },
                        if asset == "-" {
                            None
                        } else {
                            Some(asset.as_str())
                        },
                        Actor::Host,
                    )
                    .await?;
                println!("{}", serde_json::to_string(&info)?);
                let gdb = if args.get(3).is_some_and(|arg| arg == "--gdb") {
                    let port = args
                        .get(4)
                        .context("--gdb requires port (0 selects a free port)")?
                        .parse()?;
                    let server =
                        lotus_gdb::Server::start(host.clone(), info.id.clone(), port).await?;
                    eprintln!("GDB listening on {}", server.address);
                    Some(server)
                } else {
                    None
                };
                for line in std::io::stdin().lock().lines() {
                    let line = line?;
                    if line.trim() == "quit" {
                        break;
                    }
                    let reply =
                        match serde_json::from_str::<lotus_protocol::debug::DebugCommand>(&line) {
                            Ok(command) => host
                                .debug(&info.id, &command, Actor::Host)
                                .await
                                .unwrap_or_else(|e| serde_json::json!({"error": e.to_string()})),
                            Err(e) => serde_json::json!({"error": e.to_string()}),
                        };
                    println!("{reply}");
                }
                if let Some(gdb) = gdb {
                    if let Err(error) = gdb.stop().await {
                        eprintln!("GDB stop: {error}");
                    }
                }
                host.close().await;
                Ok::<(), anyhow::Error>(())
            })?;
        }
        "suite" => suite(&args[1..])?,
        "scenario" => {
            let sub = args.get(1).map(String::as_str).unwrap_or("help");
            match sub {
                "run" | "assess" => {
                    let path = PathBuf::from(args.get(2).with_context(|| {
                        format!("scenario {sub} requires path, worker and artifact root")
                    })?);
                    let worker = PathBuf::from(args.get(3).context("missing worker executable")?)
                        .canonicalize()?;
                    let output = PathBuf::from(args.get(4).context("missing artifact root")?);
                    let count = args
                        .get(5)
                        .map(|value| value.parse::<u8>())
                        .transpose()?
                        .unwrap_or(3);
                    let scenario = Scenario::load(&path)?;
                    let directory = path.parent().unwrap_or(std::path::Path::new("."));
                    let runtime = tokio::runtime::Runtime::new()?;
                    if sub == "assess" {
                        let assessment = runtime.block_on(lotus_runner::assessment::assess(
                            &scenario, directory, &worker, &output, count,
                        ))?;
                        println!("{}", serde_json::to_string_pretty(&assessment)?);
                        if assessment.status != lotus_runner::assessment::Status::Pass {
                            bail!(
                                "scenario assessment {:?}; see {}",
                                assessment.status,
                                output.join(assessment.id).join("assessment.json").display()
                            );
                        }
                        return Ok(());
                    }
                    let reports = runtime.block_on(lotus_runner::execution::repeat(
                        &scenario, directory, &worker, &output, count,
                    ))?;
                    println!("{}", serde_json::to_string_pretty(&reports)?);
                }
                "validate" => {
                    let path = args
                        .get(2)
                        .context("usage: ctr-cli scenario validate <path>")?;
                    let scenario = Scenario::load(path)
                        .with_context(|| format!("cannot load scenario {path}"))?;
                    // Same check as MCP lotus_validate_scenario: schema plus executor support.
                    lotus_runner::execution::validate_execution(&scenario)
                        .with_context(|| format!("scenario {path} is invalid"))?;
                    println!("scenario {} is valid", scenario.name);
                }
                _ => {
                    println!("{USAGE}");
                    bail!("unknown scenario subcommand: {sub}");
                }
            }
        }
        "help" | "--help" | "-h" => println!("{USAGE}"),
        other => {
            println!("{USAGE}");
            bail!("unknown command: {other}");
        }
    }

    Ok(())
}
