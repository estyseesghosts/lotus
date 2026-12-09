//! The `xtask` argument grammar. One enum variant per subcommand; the parser is
//! hand written because the workspace takes no CLI parsing dependency.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};

/// A parsed command line: an optional checkout root and one subcommand.
pub(crate) struct Invocation {
    pub(crate) root: Option<PathBuf>,
    pub(crate) command: Command,
}

/// Every `cargo xtask` subcommand.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Help,
    Check {
        remote: bool,
        json: bool,
    },
    Test,
    WinCheck,
    Commits {
        range: String,
        keep_going: bool,
    },
    Ratchet {
        update: bool,
        init: bool,
    },
    Structure {
        report: bool,
        report_kind: Option<String>,
        rule: Option<String>,
        json: bool,
    },
    Accept {
        platform: String,
        native: bool,
        display: Option<String>,
    },
    Coverage {
        record: bool,
    },
    Mutants,
    Ci,
    Setup,
}

/// Parse the arguments that follow `cargo xtask`.
pub(crate) fn parse(args: impl Iterator<Item = OsString>) -> Result<Invocation> {
    let mut args = args
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .into_iter()
        .peekable();
    let mut root = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--root" => {
                let value = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--root needs a path"))?;
                root = Some(PathBuf::from(value));
            }
            "--help" | "-h" | "help" => {
                return Ok(Invocation {
                    root,
                    command: Command::Help,
                });
            }
            _ if arg.starts_with('-') => bail!("unknown global option {arg}"),
            _ => {
                let command = parse_command(&arg, &mut args)?;
                if let Some(extra) = args.next() {
                    bail!("unexpected argument {extra} after {arg}");
                }
                return Ok(Invocation { root, command });
            }
        }
    }
    bail!("missing command; run `cargo xtask --help`")
}

/// Whether `rest` contains `flag`.
fn has(rest: &[String], flag: &str) -> bool {
    rest.iter().any(|arg| arg == flag)
}

/// The value following `flag` in `rest`, if the flag is present.
fn value(rest: &[String], flag: &str) -> Result<Option<String>> {
    let mut iter = rest.iter();
    for arg in &mut iter {
        if arg == flag {
            return iter
                .next()
                .cloned()
                .map(Some)
                .ok_or_else(|| anyhow::anyhow!("{flag} needs a value"));
        }
    }
    Ok(None)
}

/// Reject any argument outside `allowed`.
fn only(name: &str, rest: &[String], allowed: &[&str]) -> Result<()> {
    for arg in rest {
        if !allowed.contains(&arg.as_str()) {
            bail!("unexpected argument {arg} for `{name}`");
        }
    }
    Ok(())
}

/// `--report` kinds that are non-failing reports rather than measurements.
const REPORT_KINDS: [&str; 4] = [
    "qualified-types",
    "imported-functions",
    "bool-params",
    "shared-state",
];

/// Parse `structure [--report [KIND]] [--rule ID] [--json]`.
fn parse_structure(rest: &[String]) -> Result<Command> {
    let rule = value(rest, "--rule")?;
    let mut report = false;
    let mut report_kind = None;
    let mut json = false;
    let mut skip = false;
    for (index, arg) in rest.iter().enumerate() {
        if skip {
            skip = false;
            continue;
        }
        match arg.as_str() {
            "--report" => {
                report = true;
                if let Some(next) = rest.get(index + 1) {
                    if REPORT_KINDS.contains(&next.as_str()) {
                        report_kind = Some(next.clone());
                    }
                }
            }
            "--json" => json = true,
            "--rule" => skip = true,
            other if rule.as_deref() == Some(other) => {}
            other if report_kind.as_deref() == Some(other) => {}
            other => bail!("unexpected argument {other} for `structure`"),
        }
    }
    Ok(Command::Structure {
        report,
        report_kind,
        rule,
        json,
    })
}

/// Parse `accept <platform> [--native] [--display x11|wayland]`.
fn parse_accept(rest: &[String]) -> Result<Command> {
    let platform = rest
        .iter()
        .find(|arg| !arg.starts_with("--"))
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("accept needs a platform (linux or windows)"))?;
    let display = value(rest, "--display")?;
    for arg in rest {
        if arg != &platform
            && arg != "--native"
            && arg != "--display"
            && display.as_deref() != Some(arg)
        {
            bail!("unexpected argument {arg} for `accept`");
        }
    }
    if let Some(display) = &display {
        if display != "x11" && display != "wayland" {
            bail!("--display takes x11 or wayland");
        }
    }
    Ok(Command::Accept {
        platform,
        native: has(rest, "--native"),
        display,
    })
}

fn parse_command(name: &str, args: &mut impl Iterator<Item = String>) -> Result<Command> {
    let rest: Vec<String> = args.collect();
    let has = |flag: &str| has(&rest, flag);
    let only = |allowed: &[&str]| only(name, &rest, allowed);
    match name {
        "check" => {
            only(&["--remote", "--json"])?;
            Ok(Command::Check {
                remote: has("--remote"),
                json: has("--json"),
            })
        }
        "test" => {
            only(&[])?;
            Ok(Command::Test)
        }
        "win-check" => {
            only(&[])?;
            Ok(Command::WinCheck)
        }
        "commits" => {
            let range = rest
                .iter()
                .find(|arg| !arg.starts_with("--"))
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("commits needs a git range"))?;
            for arg in &rest {
                if arg != &range && arg != "--keep-going" {
                    bail!("unexpected argument {arg} for `commits`");
                }
            }
            Ok(Command::Commits {
                range,
                keep_going: has("--keep-going"),
            })
        }
        "ratchet" => {
            only(&["--update", "--init"])?;
            if has("--update") && has("--init") {
                bail!("ratchet takes --update or --init, not both");
            }
            Ok(Command::Ratchet {
                update: has("--update"),
                init: has("--init"),
            })
        }
        "structure" => parse_structure(&rest),
        "accept" => parse_accept(&rest),
        "coverage" => {
            only(&["--record"])?;
            Ok(Command::Coverage {
                record: has("--record"),
            })
        }
        "mutants" => {
            only(&[])?;
            Ok(Command::Mutants)
        }
        "ci" => {
            only(&[])?;
            Ok(Command::Ci)
        }
        "setup" => {
            only(&[])?;
            Ok(Command::Setup)
        }
        _ => bail!("unknown command {name}; run `cargo xtask --help`"),
    }
}

/// Print the command surface.
pub(crate) fn usage() {
    crate::report::say(
        "\
Usage: cargo xtask <command>

Commands:
  check [--remote] [--json]        toolchain, fmt, clippy ratchet, structure,
                                  hygiene, deps and workspace unit tests
  test                            mock native worker, all targets and doc tests
  win-check                       Windows cross-check for both input backends
  commits <range> [--keep-going]   check and measure every commit in <range>
  ratchet --init|--update         write or lower xtask/baseline.toml
  structure --report [--rule ID]  print structural measurements
  accept <linux|windows> [--native] [--display x11|wayland]
                                  run the Python acceptance harnesses
  coverage [--record]             llvm-cov and the coverage ratchet
  mutants                         mutation testing for the policy modules
  ci                              check + test + win-check
  setup                           print the tool installation commands

Global: --root <path> operates on another checkout (used by `commits`).",
    );
}

/// Run one parsed command. Returns whether it passed.
pub(crate) fn dispatch(command: Command, root: &Path) -> Result<bool> {
    match command {
        Command::Help => {
            usage();
            Ok(true)
        }
        Command::Check { remote, json } => {
            crate::cargo_steps::check(root, &crate::cargo_steps::CheckOptions { remote, json })
        }
        Command::Test => crate::cargo_steps::test(root),
        Command::WinCheck => crate::cargo_steps::win_check(root),
        Command::Commits { range, keep_going } => crate::commits::run(root, &range, keep_going),
        Command::Ratchet { update, init } => {
            let mode = if init {
                crate::ratchet::Mode::Init
            } else if update {
                crate::ratchet::Mode::Update
            } else {
                crate::ratchet::Mode::Check
            };
            crate::ratchet::run(root, mode)
        }
        Command::Structure {
            report,
            report_kind,
            rule,
            json,
        } => crate::structure::run(
            root,
            &crate::structure::RunOptions {
                report,
                report_kind: report_kind.as_deref(),
                rule: rule.as_deref(),
                json,
            },
        ),
        Command::Accept {
            platform,
            native,
            display,
        } => crate::accept::run(root, &platform, native, display.as_deref()),
        Command::Coverage { record } => crate::accept::coverage(root, record),
        Command::Mutants => crate::accept::mutants(root),
        Command::Ci => {
            let check = crate::cargo_steps::check(
                root,
                &crate::cargo_steps::CheckOptions {
                    remote: false,
                    json: false,
                },
            )?;
            let test = crate::cargo_steps::test(root)?;
            let win = crate::cargo_steps::win_check(root)?;
            Ok(check && test && win)
        }
        Command::Setup => {
            crate::report::say("rustup toolchain install 1.98.1 --profile minimal -c rustfmt -c clippy -c llvm-tools");
            crate::report::say("rustup target add x86_64-pc-windows-gnu --toolchain 1.98.1");
            crate::report::say("cargo install cargo-llvm-cov cargo-mutants");
            Ok(true)
        }
    }
}
