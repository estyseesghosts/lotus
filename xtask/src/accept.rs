//! Acceptance, coverage and mutation-testing commands.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};

use crate::cargo_steps;
use crate::structure::Config;

/// `cargo xtask accept <platform>`.
pub(crate) fn run(
    root: &Path,
    platform: &str,
    native: bool,
    display: Option<&str>,
) -> Result<bool> {
    if platform != "linux" {
        eprintln!("accept {platform}: Windows acceptance is phase K; only linux runs before it");
        return Ok(false);
    }
    let paths = Paths::new(root);
    if !build(&paths)? {
        return Ok(false);
    }
    let kind = display.unwrap_or("x11");
    let Some(session) = DisplaySession::start(kind)? else {
        eprintln!("accept linux: {kind} is requested but its compositor is not installed");
        return Ok(false);
    };
    std::fs::create_dir_all(&paths.output)?;
    let mut entries = Vec::new();
    let mut all_passed = true;
    let harness_list = harnesses(native);
    for harness in &harness_list {
        let Some(command) = (harness.command)(&paths) else {
            entries.push(Entry::skipped(
                harness.name,
                "required fixture environment is not set",
                &session,
            ));
            all_passed = false;
            continue;
        };
        let entry = run_harness(&paths, harness.name, &command, &session, native)?;
        all_passed &= entry.status == "pass";
        entries.push(entry);
    }
    if native {
        let native_entry = run_ignored_tests(&paths, &session)?;
        all_passed &= native_entry.status == "pass";
        entries.push(native_entry);
    }
    let summary = serde_json::json!({ "display": session.display, "compositor": session.compositor, "harnesses": entries });
    std::fs::write(
        paths.output.join("summary.json"),
        serde_json::to_string_pretty(&summary)?,
    )?;
    Ok(all_passed)
}

struct Paths {
    root: PathBuf,
    desktop: PathBuf,
    worker: PathBuf,
    mcp: PathBuf,
    output: PathBuf,
}

impl Paths {
    fn new(root: &Path) -> Self {
        let debug = root.join("target/debug");
        Self {
            root: root.to_path_buf(),
            desktop: debug.join("lotus-desktop"),
            worker: debug.join("lotus-mock-native"),
            mcp: debug.join("lotus-mcp"),
            output: root.join("target/xtask-accept").join(timestamp()),
        }
    }
}

fn timestamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    now.to_string()
}

fn build(paths: &Paths) -> Result<bool> {
    let desktop = cargo_steps::run(
        &paths.root,
        "cargo",
        &[
            "build",
            "--locked",
            "--bin",
            "lotus-desktop",
            "--bin",
            "lotus-mcp",
        ],
    )?;
    let worker = cargo_steps::run(
        &paths.root,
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
    Ok(desktop && worker)
}

struct Harness {
    name: &'static str,
    command: fn(&Paths) -> Option<Vec<String>>,
}

fn harness(name: &'static str, command: fn(&Paths) -> Option<Vec<String>>) -> Harness {
    Harness { name, command }
}

/// The harness gets the desktop, worker and output directory as arguments.
macro_rules! desktop_harness {
    ($dir:literal) => {
        |paths: &Paths| {
            Some(vec![
                paths.desktop.display().to_string(),
                paths.worker.display().to_string(),
                paths.output.join($dir).display().to_string(),
            ])
        }
    };
}

fn harnesses(native: bool) -> Vec<Harness> {
    let no_args: fn(&Paths) -> Option<Vec<String>> = |_| Some(Vec::new());
    let mut list = vec![
        harness("test_build_config.py", no_args),
        harness("test_package_linux.py", no_args),
        harness("test_apprun.py", no_args),
        harness("test_headless_smoke.py", |paths| {
            Some(vec![paths.root.join("target/debug").display().to_string()])
        }),
        harness(
            "test_shared_desktop_linux.py",
            desktop_harness!("shared-desktop"),
        ),
        harness(
            "test_shared_desktop_gestures.py",
            desktop_harness!("gestures"),
        ),
        harness(
            "test_installed_launch.py",
            desktop_harness!("installed-launch"),
        ),
        harness("test_packaged_appdir.py", |paths| {
            Some(vec![
                paths.desktop.display().to_string(),
                paths.mcp.display().to_string(),
                paths.worker.display().to_string(),
                paths.output.join("packaged-appdir").display().to_string(),
            ])
        }),
        harness("test_host_ownership.py", desktop_harness!("host-ownership")),
    ];
    if native {
        list.push(harness("test_windowed_mcp.py", native_windowed));
        list.push(harness("test_control_backpressure.py", native_backpressure));
        list.push(harness("test_mcp_native.py", native_mcp));
    }
    list
}
fn native_windowed(paths: &Paths) -> Option<Vec<String>> {
    let config = std::env::var_os("LOTUS_TEST_CONFIG")?;
    let asset = std::env::var_os("LOTUS_FIXTURE")?;
    Some(vec![
        paths.desktop.display().to_string(),
        PathBuf::from(config).display().to_string(),
        PathBuf::from(asset).display().to_string(),
        "--screenshots".to_string(),
        paths.output.join("windowed").display().to_string(),
    ])
}

fn native_backpressure(paths: &Paths) -> Option<Vec<String>> {
    let guest = std::env::var_os("LOTUS_FIXTURE_GUEST")?;
    let native_worker = std::env::var_os("LOTUS_NATIVE_WORKER")?;
    let mut workers = vec![PathBuf::from(&native_worker).display().to_string()];
    if let Some(azahar_worker) = std::env::var_os("LOTUS_AZAHAR_WORKER") {
        workers.push(PathBuf::from(azahar_worker).display().to_string());
    }
    let mut args = vec![
        paths.output.join("backpressure").display().to_string(),
        PathBuf::from(guest).display().to_string(),
    ];
    args.extend(workers);
    Some(args)
}

/// Variables the J1/J2 native tests read. `accept --native` forwards any
/// that the caller set and reports the run skipped when none is set, so
/// a missing fixture can never be recorded as a pass.
const NATIVE_ENV_VARS: &[&str] = &[
    "LOTUS_NATIVE_WORKER",
    "LOTUS_AZAHAR_WORKER",
    "LOTUS_DEBUG_FIXTURE",
    "LOTUS_DEBUG_FIXTURE_GCC",
    "LOTUS_DEBUG_FIXTURE_SHIFTED",
    "LOTUS_SOURCE_FIXTURE",
    "LOTUS_SOURCE_FIXTURE_GCC",
    "LOTUS_SOURCE_FIXTURE_SHIFTED",
    "LOTUS_VARIABLES_FIXTURE",
    "LOTUS_VARIABLES_FIXTURE_GCC",
    "LOTUS_INPUT_FIXTURE",
    "LOTUS_FIXTURE",
];

/// Environment for a child process: display plus, for `--native`, the
/// caller-supplied native worker and fixture variables.
fn child_env(session: &DisplaySession, native: bool) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    if session.display.starts_with("x11") {
        env.insert("DISPLAY".to_string(), session.env_value());
    } else {
        env.insert("WAYLAND_DISPLAY".to_string(), session.env_value());
        if let Some(runtime) = &session.runtime {
            env.insert("XDG_RUNTIME_DIR".to_string(), runtime.display().to_string());
        }
    }
    if native {
        for name in NATIVE_ENV_VARS {
            if let Some(value) = std::env::var_os(name) {
                env.insert(name.to_string(), value.to_string_lossy().into_owned());
            }
        }
        if let Some(config) = std::env::var_os("LOTUS_TEST_CONFIG") {
            env.insert(
                "LOTUS_TEST_CONFIG".to_string(),
                config.to_string_lossy().into_owned(),
            );
        }
    }
    env
}

/// Run the ignored native Rust tests for `--native`, excluding the live
/// Discord test, which changes the signed-in user's real status.
fn run_ignored_tests(paths: &Paths, session: &DisplaySession) -> Result<Entry> {
    if NATIVE_ENV_VARS
        .iter()
        .all(|name| std::env::var_os(name).is_none())
    {
        return Ok(Entry::skipped(
            "ignored-native-tests",
            "no LOTUS_NATIVE_WORKER/LOTUS_*_FIXTURE variable is set",
            session,
        ));
    }
    let args = [
        "test",
        "--locked",
        "--workspace",
        "--",
        "--ignored",
        "--skip",
        "real_discord_accepts_every_state",
    ];
    let command = format!("cargo {}", args.join(" "));
    crate::report::say(&format!("$ {command}"));
    let log_path = paths.output.join("ignored-native-tests.log");
    let log = std::fs::File::create(&log_path)?;
    let error_log = log.try_clone()?;
    let start = Instant::now();
    let mut process_command = Command::new("cargo");
    process_command
        .args(args)
        .current_dir(&paths.root)
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(error_log));
    for (name, value) in child_env(session, true) {
        process_command.env(name, value);
    }
    let mut process = process_command
        .spawn()
        .context("cannot start ignored native tests")?;
    let status = process.wait()?;
    Ok(Entry {
        harness: "ignored-native-tests".to_string(),
        command,
        exit_code: status.code(),
        duration_secs: start.elapsed().as_secs(),
        display: session.display.clone(),
        compositor: session.compositor.clone(),
        status: if status.success() { "pass" } else { "failed" }.to_string(),
        detail: None,
    })
}

fn native_mcp(paths: &Paths) -> Option<Vec<String>> {
    let config = std::env::var_os("LOTUS_TEST_CONFIG")?;
    let asset = std::env::var_os("LOTUS_FIXTURE")?;
    Some(vec![
        paths.mcp.display().to_string(),
        PathBuf::from(config).display().to_string(),
        PathBuf::from(asset).display().to_string(),
    ])
}

#[derive(serde::Serialize)]
struct Entry {
    harness: String,
    command: String,
    exit_code: Option<i32>,
    duration_secs: u64,
    display: String,
    compositor: Option<String>,
    status: String,
    detail: Option<String>,
}

impl Entry {
    fn skipped(harness: &str, reason: &str, session: &DisplaySession) -> Self {
        Self {
            harness: harness.to_string(),
            command: String::new(),
            exit_code: None,
            duration_secs: 0,
            display: session.display.clone(),
            compositor: session.compositor.clone(),
            status: "skipped".to_string(),
            detail: Some(reason.to_string()),
        }
    }
}

fn run_harness(
    paths: &Paths,
    name: &str,
    args: &[String],
    session: &DisplaySession,
    native: bool,
) -> Result<Entry> {
    let command = format!("python3 tests/{name} {}", args.join(" "));
    crate::report::say(&format!("$ {command}"));
    let log_path = paths
        .output
        .join(format!("{}.log", name.trim_end_matches(".py")));
    let log = std::fs::File::create(&log_path)?;
    let error_log = log.try_clone()?;
    let start = Instant::now();
    let mut process_command = Command::new("python3");
    process_command
        .arg(paths.root.join("tests").join(name))
        .args(args)
        .current_dir(&paths.root)
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(error_log));
    for (name, value) in child_env(session, native) {
        process_command.env(name, value);
    }
    let mut process = process_command
        .spawn()
        .with_context(|| format!("cannot start {name}"))?;
    let status = process.wait()?;
    let duration = start.elapsed().as_secs();
    let text = std::fs::read_to_string(&log_path)
        .unwrap_or_default()
        .to_lowercase();
    let outcome = if !status.success() {
        "failed"
    } else if text.contains("skipped") {
        "skipped"
    } else {
        "pass"
    };
    Ok(Entry {
        harness: name.to_string(),
        command,
        exit_code: status.code(),
        duration_secs: duration,
        display: session.display.clone(),
        compositor: session.compositor.clone(),
        status: outcome.to_string(),
        detail: None,
    })
}

/// A running display server and window manager (or headless compositor).
struct DisplaySession {
    display: String,
    compositor: Option<String>,
    runtime: Option<PathBuf>,
    children: Vec<Child>,
}

impl DisplaySession {
    fn start(kind: &str) -> Result<Option<Self>> {
        match kind {
            "x11" => Self::start_x11(),
            "wayland" => Self::start_wayland(),
            _ => Ok(None),
        }
    }

    fn start_x11() -> Result<Option<Self>> {
        if !cargo_steps::tool_in_path("Xvfb") {
            return Ok(None);
        }
        let number = 99;
        let child = Command::new("Xvfb")
            .args([
                format!(":{number}"),
                "-screen".into(),
                "0".into(),
                "1920x1080x24".into(),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let socket = PathBuf::from(format!("/tmp/.X11-unix/X{number}"));
        if !wait_for(|| socket.exists(), Duration::from_secs(10)) {
            return Ok(None);
        }
        let mut children = vec![child];
        let mut compositor = None;
        for candidate in ["openbox", "xfwm4"] {
            if cargo_steps::tool_in_path(candidate) {
                let mut wm = Command::new(candidate);
                if candidate == "xfwm4" {
                    wm.arg("--compositor=off");
                }
                let wm = wm
                    .env("DISPLAY", format!(":{number}"))
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()?;
                children.push(wm);
                compositor = Some(candidate.to_string());
                break;
            }
        }
        Ok(Some(Self {
            display: format!("x11 :{number}"),
            compositor,
            runtime: None,
            children,
        }))
    }

    fn start_wayland() -> Result<Option<Self>> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("lotus-wayland"));
        std::fs::create_dir_all(&runtime)?;
        let socket = "wayland-lotus";
        let child = if cargo_steps::tool_in_path("weston") {
            Command::new("weston")
                .args(["--backend=headless", "--socket", socket])
                .env("XDG_RUNTIME_DIR", &runtime)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?
        } else if cargo_steps::tool_in_path("sway") {
            Command::new("sway")
                .args(["--unsupported-gpu"])
                .env("WLR_BACKENDS", "headless")
                .env("XDG_RUNTIME_DIR", &runtime)
                .env("SWAYSOCK", runtime.join("sway.sock"))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?
        } else {
            return Ok(None);
        };
        if !wait_for(|| runtime.join(socket).exists(), Duration::from_secs(10)) {
            return Ok(None);
        }
        Ok(Some(Self {
            display: format!("wayland {socket}"),
            compositor: Some(if cargo_steps::tool_in_path("weston") {
                "weston".into()
            } else {
                "sway".into()
            }),
            runtime: Some(runtime),
            children: vec![child],
        }))
    }

    fn env_value(&self) -> String {
        if self.display.starts_with("x11") {
            self.display.trim_start_matches("x11 ").to_string()
        } else {
            self.display.trim_start_matches("wayland ").to_string()
        }
    }
}

impl Drop for DisplaySession {
    fn drop(&mut self) {
        for child in &mut self.children {
            let _killed = child.kill();
            let _waited = child.wait();
        }
    }
}

fn wait_for(condition: impl Fn() -> bool, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// `cargo xtask coverage`.
pub(crate) fn coverage(root: &Path, record: bool) -> Result<bool> {
    if !cargo_tool(root, "llvm-cov")? {
        crate::report::say(
            "install: cargo install cargo-llvm-cov (and rustup component add llvm-tools)",
        );
        return Ok(false);
    }
    let status = cargo_steps::run(
        root,
        "cargo",
        &[
            "llvm-cov",
            "--locked",
            "--workspace",
            "--lcov",
            "--output-path",
            "target/lcov.info",
        ],
    )?;
    if !status {
        return Ok(false);
    }
    let text = std::fs::read_to_string(root.join("target/lcov.info"))?;
    let percentages = parse_lcov(&text);
    for (package, percentage) in &percentages {
        crate::report::say(&format!("{package}: {percentage:.2}%"));
    }
    if record {
        crate::ratchet::record_coverage(root, percentages)?;
        return Ok(true);
    }
    let baseline = crate::ratchet::load(root)?;
    let mut passed = true;
    for (package, percentage) in &percentages {
        match baseline.coverage.get(package) {
            Some(base) if *percentage + 0.5 < *base => {
                crate::report::say(&format!(
                    "{package}: {percentage:.2}% is below the {base:.2}% baseline"
                ));
                passed = false;
            }
            Some(_) => {}
            None => {
                crate::report::say(&format!(
                    "{package}: no baseline; run cargo xtask coverage --record"
                ));
                passed = false;
            }
        }
    }
    Ok(passed)
}

fn cargo_tool(root: &Path, name: &str) -> Result<bool> {
    let output = Command::new("cargo")
        .arg(name)
        .arg("--version")
        .current_dir(root)
        .output();
    Ok(output
        .map(|output| output.status.success())
        .unwrap_or(false))
}

fn parse_lcov(text: &str) -> BTreeMap<String, f64> {
    let mut totals: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        if let Some(path) = line.strip_prefix("SF:") {
            current = path
                .split('/')
                .collect::<Vec<_>>()
                .windows(2)
                .find(|pair| pair[0] == "crates")
                .map(|pair| pair[1].to_string());
        } else if let Some(data) = line.strip_prefix("DA:") {
            let Some(package) = &current else {
                continue;
            };
            let count = data
                .split(',')
                .nth(1)
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(0);
            let entry = totals.entry(package.clone()).or_insert((0, 0));
            entry.1 += 1;
            if count > 0 {
                entry.0 += 1;
            }
        }
    }
    totals
        .into_iter()
        .map(|(package, (covered, total))| {
            let percentage = if total == 0 {
                0.0
            } else {
                covered as f64 * 100.0 / total as f64
            };
            (package, percentage)
        })
        .collect()
}

/// `cargo xtask mutants`.
pub(crate) fn mutants(root: &Path) -> Result<bool> {
    let config = Config::load(root)?;
    if config.mutation_targets.files.is_empty() {
        crate::report::say("no [mutation_targets] configured");
        return Ok(true);
    }
    if !cargo_tool(root, "mutants")? {
        crate::report::say("install: cargo install cargo-mutants");
        return Ok(false);
    }
    let allowed = load_mutation_allow(root)?;
    let mut unexplained = 0;
    for file in &config.mutation_targets.files {
        let status = cargo_steps::run(
            root,
            "cargo",
            &["mutants", "--in-place", "--no-shuffle", "-f", file],
        )?;
        let outcomes = root.join("mutants.out/outcomes.json");
        let text = std::fs::read_to_string(&outcomes).unwrap_or_default();
        let values: Vec<serde_json::Value> = serde_json::from_str(&text).unwrap_or_default();
        for value in values {
            let summary = value["summary"].as_str().unwrap_or("");
            if !summary.contains("Missed") {
                continue;
            }
            let mutant = &value["scenario"]["Mutant"];
            let mutant_file = mutant["file"].as_str().unwrap_or(file);
            let name = mutant["name"].as_str().unwrap_or("<unknown>");
            if mutant_allowed(&allowed, mutant_file, name) {
                continue;
            }
            crate::report::say(&format!(
                "MUTANT {mutant_file} {name}: survived with no explanation"
            ));
            unexplained += 1;
        }
        if !status && !outcomes.exists() {
            unexplained += 1;
        }
    }
    Ok(unexplained == 0)
}

/// One reviewed equivalent mutant: a substring of cargo-mutants' mutant
/// name and why every mutant it matches is equivalent.
#[derive(serde::Deserialize)]
struct Equivalent {
    mutant: String,
    #[expect(
        dead_code,
        reason = "the reason documents the review; matching uses the name"
    )]
    reason: String,
}

fn load_mutation_allow(root: &Path) -> Result<BTreeMap<String, Vec<Equivalent>>> {
    let path = root.join("xtask/mutants-allow.toml");
    if !path.is_file() {
        return Ok(BTreeMap::new());
    }
    #[derive(serde::Deserialize, Default)]
    struct Allow {
        #[serde(default)]
        equivalent: BTreeMap<String, Vec<Equivalent>>,
    }
    let allow: Allow = toml::from_str(&std::fs::read_to_string(path)?)?;
    Ok(allow.equivalent)
}

/// Whether a survived mutant is listed as equivalent for its file.
fn mutant_allowed(allowed: &BTreeMap<String, Vec<Equivalent>>, file: &str, name: &str) -> bool {
    allowed
        .get(file)
        .is_some_and(|list| list.iter().any(|entry| name.contains(&entry.mutant)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutation_allowlist_matches_per_mutant_name() {
        let mut allowed: BTreeMap<String, Vec<Equivalent>> = BTreeMap::new();
        allowed.insert(
            "a.rs".to_string(),
            vec![Equivalent {
                mutant: "replace < with <= in guard".to_string(),
                reason: "differs only at equality".to_string(),
            }],
        );
        assert!(
            mutant_allowed(&allowed, "a.rs", "a.rs:10:4: replace < with <= in guard"),
            "the named mutant is excused"
        );
        assert!(
            !mutant_allowed(&allowed, "a.rs", "a.rs:10:4: replace < with > in guard"),
            "another mutant in the same function is not excused"
        );
        assert!(
            !mutant_allowed(&allowed, "b.rs", "b.rs:10:4: replace < with <= in guard"),
            "the entry is scoped to its file"
        );
    }

    #[test]
    fn aggregates_lcov_per_crate() {
        let text = "SF:/repo/crates/session/src/lib.rs\nDA:1,1\nDA:2,0\nend_of_record\n\
                    SF:/repo/crates/desktop/src/lib.rs\nDA:1,5\nend_of_record\n";
        let parsed = parse_lcov(text);
        assert_eq!(
            parsed["session"], 50.0,
            "one of two session lines is covered"
        );
        assert_eq!(parsed["desktop"], 100.0, "the desktop line is covered");
    }
}
