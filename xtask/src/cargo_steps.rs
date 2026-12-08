//! Cargo and git subprocess steps. Every command is printed before it runs.

use std::path::Path;
use std::process::{Command, Output, Stdio};

use anyhow::{bail, Context, Result};

use crate::report::Finding;

/// Run a program in `root`, inheriting stdout and stderr. Returns success.
pub(crate) fn run(root: &Path, program: &str, args: &[&str]) -> Result<bool> {
    crate::report::say(&format!("$ {program} {}", args.join(" ")));
    let status = Command::new(program)
        .args(args)
        .current_dir(root)
        .status()
        .with_context(|| format!("cannot run {program}"))?;
    Ok(status.success())
}

/// Run a program and capture its output.
pub(crate) fn capture(root: &Path, program: &str, args: &[&str]) -> Result<Output> {
    Command::new(program)
        .args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("cannot run {program}"))
}

/// Run git and return its standard output as text.
pub(crate) fn git(root: &Path, args: &[&str]) -> Result<String> {
    let output = capture(root, "git", args)?;
    if !output.status.success() {
        bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Run git and return the raw output, including a failure status.
pub(crate) fn git_output(root: &Path, args: &[&str]) -> Result<Output> {
    capture(root, "git", args)
}

/// X-FMT.
pub(crate) fn fmt_check(root: &Path) -> Result<Vec<Finding>> {
    crate::report::say("$ cargo fmt --all -- --check");
    let status = Command::new("cargo")
        .args(["fmt", "--all", "--", "--check"])
        .current_dir(root)
        .status()
        .context("cannot run cargo fmt")?;
    if status.success() {
        Ok(Vec::new())
    } else {
        Ok(vec![Finding::new(
            "X-FMT",
            ".",
            1,
            "fmt",
            1,
            "cargo fmt --all -- --check failed",
        )])
    }
}

/// Options for `cargo xtask check`.
pub(crate) struct CheckOptions {
    pub(crate) remote: bool,
    pub(crate) json: bool,
}

/// `cargo xtask check`: every rule, the clippy ratchet and workspace unit tests.
pub(crate) fn check(root: &Path, options: &CheckOptions) -> Result<bool> {
    let remote = options.remote;
    let json = options.json;
    let mut findings = crate::toolchain::check(root)?;
    findings.extend(fmt_check(root)?);
    let mut raw = crate::structure::findings(root)?;
    raw.extend(crate::hygiene::findings(root, remote)?);
    raw.extend(crate::deps::findings(root)?);
    findings.extend(crate::ratchet::gate(root, &raw)?);
    findings.extend(crate::ratchet::check_exceptions(root)?);
    findings.extend(crate::ratchet::check_clippy(root)?);
    findings.extend(raw.iter().filter(|finding| !finding.blocks()).cloned());
    crate::report::emit(&findings, json);
    let blocking = crate::report::gating(&findings);
    if !blocking.is_empty() {
        eprintln!("xtask: {} rule violation(s)", blocking.len());
        return Ok(false);
    }
    let tests = run(
        root,
        "cargo",
        &["test", "--locked", "--workspace", "--lib", "--bins"],
    )?;
    if !tests {
        return Ok(false);
    }
    if diff_touches_windows(root)? {
        crate::report::say("diff touches Windows cfg code; running win-check");
        return win_check(root);
    }
    Ok(true)
}

/// Whether the working-tree diff touches a file containing Windows cfg
/// markers. In a detached worktree used by `commits`, HEAD is the commit
/// being checked and the diff is empty, so this stays quiet there; the
/// pre-push `commits` range check is the gate for those commits.
fn diff_touches_windows(root: &Path) -> Result<bool> {
    let names = git(root, &["diff", "--name-only", "HEAD"])?;
    for path in names.lines().filter(|path| path.ends_with(".rs")) {
        let text = std::fs::read_to_string(root.join(path))
            .with_context(|| format!("cannot read {path}"))?;
        if text.contains("cfg(windows)") || text.contains("target_os = \"windows\"") {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `cargo xtask test`: the mock native worker, all targets and doc tests.
pub(crate) fn test(root: &Path) -> Result<bool> {
    let mock = run(
        root,
        "cargo",
        &[
            "build",
            "--locked",
            "-p",
            "lotus-session",
            "--bin",
            "lotus-mock-native",
        ],
    )?;
    if !mock {
        return Ok(false);
    }
    let targets = run(
        root,
        "cargo",
        &["test", "--locked", "--workspace", "--all-targets"],
    )?;
    if !targets {
        return Ok(false);
    }
    run(root, "cargo", &["test", "--locked", "--workspace", "--doc"])
}

/// X-WIN-CHECK: compile the Windows target for both input backends.
pub(crate) fn win_check(root: &Path) -> Result<bool> {
    if !tool_in_path("x86_64-w64-mingw32-windres") {
        eprintln!(
            "X-WIN-CHECK: x86_64-w64-mingw32-windres is not on PATH. \
             Install mingw64-binutils (or put the Fedora mingw64 RPM tree on PATH); \
             this is an environment error, not a code error."
        );
        return Ok(false);
    }
    let mut passed = true;
    // lotus-cli has no library target, so `--lib` would make cargo fail
    // before compiling its binary and tests.
    for package in ["lotus-session", "lotus-mcp", "lotus-input"] {
        passed &= run(
            root,
            "cargo",
            &[
                "check",
                "--locked",
                "-p",
                package,
                "--target",
                "x86_64-pc-windows-gnu",
                "--lib",
                "--bins",
                "--tests",
            ],
        )?;
    }
    passed &= run(
        root,
        "cargo",
        &[
            "check",
            "--locked",
            "-p",
            "lotus-cli",
            "--target",
            "x86_64-pc-windows-gnu",
            "--bins",
            "--tests",
        ],
    )?;
    passed &= run(
        root,
        "cargo",
        &[
            "check",
            "--locked",
            "-p",
            "lotus-desktop",
            "--target",
            "x86_64-pc-windows-gnu",
            "--lib",
            "--bins",
            "--tests",
            "--features",
            "wgi",
        ],
    )?;
    passed &= run(
        root,
        "cargo",
        &[
            "check",
            "--locked",
            "-p",
            "lotus-desktop",
            "--target",
            "x86_64-pc-windows-gnu",
            "--lib",
            "--bins",
            "--tests",
            "--no-default-features",
            "--features",
            "xinput",
        ],
    )?;
    Ok(passed)
}

/// Whether an executable is found on `PATH`.
pub(crate) fn tool_in_path(name: &str) -> bool {
    std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).any(|directory| directory.join(name).is_file()))
        .unwrap_or(false)
}
