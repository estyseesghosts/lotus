//! `ctr-cli`: headless access to the Lotus tooling.
//!
//! The CLI shares the same typed operations as the desktop application and
//! the MCP server. It never opens a window and never requires a GUI session.
#![expect(clippy::print_stdout, reason = "the CLI's output is its interface")]

#[cfg(windows)]
mod investigation;
mod pins;
mod run;
mod settings_cmd;
mod suite;

use anyhow::Result;

/// Usage text.
const USAGE: &str = "\
ctr-cli: Lotus command line interface

Usage:
  ctr-cli debug <host-config> <asset-or-dash> [--gdb <port>]    Typed JSON-line debugger on stdin; replies on stdout
  ctr-cli investigation <host-config> [operation-json] (Windows shared desktop)
                                Read or edit investigations. Without JSON, accept operations on stdin.
  ctr-cli record-test <host-config> <session> [operation-json] (Windows shared desktop)
                                Record a desktop session as a scenario test: {\"op\":\"start\"},
                                mark, stop, status, discard, export. Without JSON, read stdin.
  ctr-cli version              Print the Lotus version and worker protocol version
  ctr-cli mock <worker-executable> Query a mock worker over private pipes
  ctr-cli pins                 Print the pinned Azahar and GPUI revisions
  ctr-cli settings schema [global|primary|secondary]
                                Print the settings registry, optionally only one scope's keys
  ctr-cli settings show|set|unset|reset <host-config> global|card:<name> [key] [json]
                                Read or change saved global defaults or card overrides;
                                changes need allow_control in the host configuration
  ctr-cli scenario validate <path>
                                Validate a scenario file against the execution limits
  ctr-cli scenario run <path> <worker> <artifact-root> [repeat-count]
                                Execute bounded native runs (default: 3)
  ctr-cli scenario assess <path> <worker> <artifact-root> [repeat-count]
                                Retain a repeat assessment and all attempts (default: 3)
  ctr-cli suite run <manifest> <worker> <artifact-root> <source-revision>
  ctr-cli suite show <artifact-root> <suite-id>
  ctr-cli suite list <artifact-root>
  ctr-cli suite detail <artifact-root> <suite-id>
  ctr-cli suite compare <artifact-root> <baseline-id> <candidate-id>
  ctr-cli suite export <artifact-root> <baseline-id> <candidate-id> <new-output-directory>
  ctr-cli suite bisect <host-config> <plan.json> (Windows)
";

fn main() -> Result<()> {
    run::run()
}
