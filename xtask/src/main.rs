//! Command-line entry point. Argument parsing and dispatch only; every command
//! lives in a leaf module.

mod accept;
mod cargo_steps;
mod cli;
mod commits;
mod deps;
mod hygiene;
mod ratchet;
mod report;
mod structure;
mod toolchain;

fn main() -> anyhow::Result<()> {
    let invocation = cli::parse(std::env::args_os().skip(1))?;
    let root = match invocation.root {
        Some(root) => root,
        None => std::env::current_dir()?,
    };
    let passed = cli::dispatch(invocation.command, &root)?;
    std::process::exit(if passed { 0 } else { 1 });
}
