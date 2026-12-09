//! One host-configuration resolver for every launch form (phase 4.2).
//!
//! The launch scripts only forward arguments; this module decides where the data root,
//! `host.json`, bundled worker and desktop preferences are, for packaged and direct
//! invocations on Windows and Linux. Durable configuration is written once, atomically,
//! and never rewritten on a normal start. A fixture or `--asset-dir` given for one launch
//! is layered in memory and never persisted.
//!
//! Precedence:
//! - Windows data root: `--data-dir`, `lotus.json` beside the package, `%APPDATA%\LOTUS\lotus.json`,
//!   `<package>/data`; a relative `data_dir` resolves against the file that names it.
//! - Linux data root: `--data-dir`, `LOTUS_DATA_DIR`, `$HOME/.local/lotus`.
//! - An explicit `host.json` is authoritative. Its relative paths resolve against its own
//!   directory. A bundled worker path recorded by an earlier extract is re-resolved to this
//!   launch's package; a custom worker is kept and a missing one is reported, never replaced.

use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use crate::supervisor::{AssetDir, HostConfig};

/// Worker backend selected by `--backend`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// The CITnLO worker (experimental Azahar branch).
    CitnLo,
    /// The AZAHAR worker (integration branch).
    Azahar,
}

impl Backend {
    /// Parse a backend name case-insensitively.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "citnlo" => Some(Self::CitnLo),
            "azahar" => Some(Self::Azahar),
            _ => None,
        }
    }

    /// Directory name below the data root.
    #[must_use]
    pub fn directory(self) -> &'static str {
        match self {
            Self::CitnLo => "citnlo",
            Self::Azahar => "azahar",
        }
    }
}

/// Where the process and the user's environment point the resolver. Separated from
/// [`std::env`] so the precedence table is testable without mutating the test process.
#[derive(Debug, Clone)]
pub struct Locations {
    /// `std::env::current_exe()`, the anchor for the bundled layout.
    pub executable: PathBuf,
    /// `%APPDATA%` on Windows; unused on Linux.
    pub appdata: Option<PathBuf>,
    /// `$HOME` on Linux; unused on Windows.
    pub home: Option<PathBuf>,
    /// `LOTUS_DATA_DIR`, Linux only.
    pub env_data_dir: Option<PathBuf>,
}

impl Locations {
    /// Read paths from the current process environment.
    #[must_use]
    pub fn from_process() -> Self {
        Self {
            executable: std::env::current_exe().unwrap_or_default(),
            appdata: std::env::var_os("APPDATA").map(PathBuf::from),
            home: std::env::var_os("HOME").map(PathBuf::from),
            env_data_dir: std::env::var_os("LOTUS_DATA_DIR").map(PathBuf::from),
        }
    }
}

/// Arguments that select configuration for this launch.
#[derive(Debug, Clone, Default)]
pub struct Launch {
    /// `host.json` passed on the command line; authoritative when present.
    pub config: Option<PathBuf>,
    /// `--data-dir`.
    pub data_dir: Option<PathBuf>,
    /// `--backend`; the resolver default when unset.
    pub backend: Option<Backend>,
    /// First `.3dsx` positional argument; applied to this launch only.
    pub fixture: Option<PathBuf>,
    /// `--asset-dir handle=path`; applied to this launch only.
    pub asset_dirs: Vec<AssetDir>,
}

/// A resolved host: the configuration to build a supervisor from, and what it came from.
#[derive(Debug)]
pub struct Resolved {
    /// Host configuration to build a supervisor from.
    pub config: HostConfig,
    /// `host.json` that was read or created; `None` in unconfigured headless mode.
    pub config_path: Option<PathBuf>,
    /// Backend the launch selected.
    pub backend: Backend,
    /// Worker executable to run.
    pub worker: PathBuf,
    /// Data root holding cards, settings and artifacts.
    pub storage_root: PathBuf,
    /// Default desktop preferences file for this data root.
    pub desktop_preferences: PathBuf,
    /// Launch-only adjustments worth reporting, e.g. a re-resolved bundled worker.
    pub notes: Vec<String>,
}

/// Resolve a launch, failing when no worker can be found.
pub fn resolve(launch: Launch, locations: &Locations) -> io::Result<Resolved> {
    match resolve_optional(launch, locations)? {
        Some(resolved) => Ok(resolved),
        None => Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "no worker: expected {}; pass a host.json, or install the packaged LOTUS with its runtimes/ directory",
                locations
                    .executable
                    .parent()
                    .unwrap_or(Path::new("."))
                    .join("runtimes")
                    .display()
            ),
        )),
    }
}

/// Resolve a launch. `Ok(None)` is the intentionally unconfigured MCP tooling mode: no
/// explicit configuration and no packaged worker, so the server answers status only.
#[expect(
    clippy::needless_pass_by_value,
    reason = "the launch is a one-shot input consumed by the public resolver"
)]
pub fn resolve_optional(launch: Launch, locations: &Locations) -> io::Result<Option<Resolved>> {
    let backend = launch.backend.unwrap_or(Backend::CitnLo);
    let package = package_root(&locations.executable);
    let data_root = data_root(&launch, &package, locations)?;
    let desktop_preferences = default_preferences(&data_root);
    let bundled = bundled_worker(&package, backend);

    let (config, config_path) = match &launch.config {
        Some(path) => {
            let path = absolute(path)?;
            (read_config(&path, &package, backend)?, Some(path))
        }
        None => {
            let directory = data_root.join(backend.directory());
            let path = directory.join("host.json");
            if path.exists() {
                (read_config(&path, &package, backend)?, Some(path))
            } else {
                let Some(worker) = bundled.as_ref().filter(|worker| worker.exists()) else {
                    return Ok(None);
                };
                // Durable configuration contains no fixture and no launch overrides.
                let storage_root = directory.join("sessions");
                write_initial(&path, worker, &storage_root)?;
                (read_config(&path, &package, backend)?, Some(path))
            }
        }
    };

    let worker = resolve_worker(&config, &package, backend)?;
    let mut notes = Vec::new();
    if config.worker != canonical_compare(&worker) {
        notes.push(format!("worker: using bundled {}", worker.display()));
    }
    let mut config = config;
    config.worker = worker.clone();
    apply_launch_overrides(&mut config, &launch)?;
    let storage_root = config.storage_root.clone();
    Ok(Some(Resolved {
        config,
        config_path,
        backend,
        worker,
        storage_root,
        desktop_preferences,
        notes,
    }))
}

/// Directory of the extracted package or AppImage.
#[must_use]
pub fn package_root(executable: &Path) -> PathBuf {
    let parent = executable.parent().unwrap_or(Path::new("."));
    // AppImage: <AppDir>/usr/bin/lotus-desktop. Unpacked Windows: <dir>/bin/lotus-desktop.exe.
    if parent.file_name().is_some_and(|name| name == "bin") {
        let root = parent.parent().unwrap_or(parent);
        if root.file_name().is_some_and(|name| name == "usr") {
            return root
                .parent()
                .map_or_else(|| root.to_path_buf(), Path::to_path_buf);
        }
        return root.to_path_buf();
    }
    parent.to_path_buf()
}

/// The packaged worker for `backend`, when this installation ships one.
#[must_use]
pub fn bundled_worker(package: &Path, backend: Backend) -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "ctr-worker.exe"
    } else {
        "ctr-worker"
    };
    let candidate = package
        .join("runtimes")
        .join(backend.directory())
        .join(name);
    candidate.is_file().then_some(candidate)
}

fn data_root(launch: &Launch, package: &Path, locations: &Locations) -> io::Result<PathBuf> {
    let _package = package;
    if let Some(directory) = &launch.data_dir {
        return absolute(directory);
    }
    data_root_impl(package, locations)
}

#[cfg(windows)]
fn data_root_impl(package: &Path, locations: &Locations) -> io::Result<PathBuf> {
    let portable = package.join("lotus.json");
    if let Some(directory) = data_dir_in(&portable)? {
        return Ok(directory);
    }
    if let Some(appdata) = &locations.appdata {
        let user = appdata.join("LOTUS").join("lotus.json");
        if let Some(directory) = data_dir_in(&user)? {
            return Ok(directory);
        }
    }
    Ok(package.join("data"))
}

#[cfg(not(windows))]
fn data_root_impl(_package: &Path, locations: &Locations) -> io::Result<PathBuf> {
    if let Some(directory) = &locations.env_data_dir {
        return absolute(directory);
    }
    let home = locations.home.as_ref().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "HOME is not set; pass --data-dir or set LOTUS_DATA_DIR",
        )
    })?;
    Ok(home.join(".local/lotus"))
}

fn default_preferences(data_root: &Path) -> PathBuf {
    std::env::var_os("LOTUS_DESKTOP_PREFERENCES")
        .map(PathBuf::from)
        .unwrap_or_else(|| data_root.join("desktop.json"))
}

/// `data_dir` from a `lotus.json`, resolved against the directory holding that file.
#[cfg_attr(
    all(not(windows), not(test)),
    expect(dead_code, reason = "the Windows resolver is the only non-test caller")
)]
fn data_dir_in(file: &Path) -> io::Result<Option<PathBuf>> {
    let text = match fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(io::Error::new(
                error.kind(),
                format!("{}: {error}", file.display()),
            ))
        }
    };
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{}: not valid JSON ({error})", file.display()),
        )
    })?;
    let Some(value) = value.get("data_dir") else {
        return Ok(None);
    };
    let Some(text) = value.as_str().filter(|text| !text.is_empty()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{}: data_dir must be a non-empty path string",
                file.display()
            ),
        ));
    };
    let base = file.parent().unwrap_or(Path::new("."));
    Ok(Some(expand_env(text, base)))
}

#[cfg(windows)]
fn expand_env(text: &str, base: &Path) -> PathBuf {
    // %VAR% expansion, then resolve against the naming file.
    let mut expanded = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        let (before, tail) = rest.split_at(start);
        expanded.push_str(before);
        let Some(name_end) = tail[1..].find('%').map(|index| index + 1) else {
            expanded.push_str(tail);
            rest = "";
            break;
        };
        let name = &tail[1..name_end];
        match std::env::var(name) {
            Ok(value) => expanded.push_str(&value),
            Err(_) => expanded.push_str(&tail[..=name_end]),
        }
        rest = &tail[name_end + 1..];
    }
    expanded.push_str(rest);
    resolve_relative(base, Path::new(&expanded))
}

#[cfg(not(windows))]
fn expand_env(text: &str, base: &Path) -> PathBuf {
    resolve_relative(base, Path::new(text))
}

fn read_config(path: &Path, package: &Path, backend: Backend) -> io::Result<HostConfig> {
    let text = fs::read_to_string(path).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("cannot read host configuration {}: {error}", path.display()),
        )
    })?;
    let mut config: HostConfig = serde_json::from_str(&text).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid host configuration {}: {error}", path.display()),
        )
    })?;
    let base = path.parent().unwrap_or(Path::new("."));
    resolve_config_paths(&mut config, base);
    // A bundled worker recorded by a previous extract is not a user choice.
    if let Some(bundled) = bundled_worker(package, backend) {
        if is_bundled_worker(&config.worker) && !config.worker.exists() {
            config.worker = bundled;
        }
    }
    Ok(config)
}

fn resolve_worker(config: &HostConfig, package: &Path, backend: Backend) -> io::Result<PathBuf> {
    let worker = &config.worker;
    if worker.exists() {
        return Ok(worker.clone());
    }
    if is_bundled_worker(worker) {
        if let Some(bundled) = bundled_worker(package, backend) {
            return Ok(bundled);
        }
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "worker: {}: the packaged worker is missing; reinstall LOTUS or set \"worker\" to a ctr-worker for the {} backend",
                worker.display(),
                format!("{backend:?}").to_ascii_lowercase()
            ),
        ));
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!(
            "worker: {}: no such file; fix the path in host.json or remove it to use the packaged worker",
            worker.display()
        ),
    ))
}

/// Whether `path` lives in a `runtimes/<backend>/ctr-worker[.exe]` package layout.
#[must_use]
pub fn is_bundled_worker(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if !(name == "ctr-worker" || name == "ctr-worker.exe") {
        return false;
    }
    let mut components = path
        .components()
        .rev()
        .skip(1)
        .filter_map(|component| match component {
            Component::Normal(part) => part.to_str(),
            _ => None,
        });
    matches!(components.next(), Some(backend) if backend == "citnlo" || backend == "azahar")
        && components.next() == Some("runtimes")
}

fn resolve_config_paths(config: &mut HostConfig, base: &Path) {
    config.worker = resolve_relative(base, &config.worker);
    config.storage_root = resolve_relative(base, &config.storage_root);
    for path in config.assets.values_mut() {
        *path = resolve_relative(base, path);
    }
    for path in config.scenarios.values_mut() {
        *path = resolve_relative(base, path);
    }
    for path in config.asset_directories.values_mut() {
        *path = resolve_relative(base, path);
    }
    for path in config.workers.values_mut() {
        *path = resolve_relative(base, path);
    }
    for root in config.source_roots.values_mut() {
        root.path = resolve_relative(base, &root.path);
    }
    for profile in config.build_profiles.values_mut() {
        profile.root = resolve_relative(base, &profile.root);
        // `output`, `elf`, `map` and `sources` are relative to `root` by
        // construction: `build_profile::validate` rejects an absolute or escaping path, so
        // resolving them here would make every explicit build profile fail startup.
        match &mut profile.tool {
            crate::build_profile::BuildTool::Make { program, .. }
            | crate::build_profile::BuildTool::CmakePreset { program, .. } => {
                *program = resolve_relative(&profile.root, program);
            }
        }
    }
}

fn apply_launch_overrides(config: &mut HostConfig, launch: &Launch) -> io::Result<()> {
    if let Some(fixture) = &launch.fixture {
        let fixture = absolute(fixture)?;
        if !fixture.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("no such file: {}", fixture.display()),
            ));
        }
        config.assets.insert("homebrew".into(), fixture);
    }
    for dir in &launch.asset_dirs {
        config.asset_directories.insert(
            dir.handle.clone(),
            std::path::absolute(&dir.path).map_err(|error| {
                io::Error::new(error.kind(), format!("{}: {error}", dir.path.display()))
            })?,
        );
    }
    Ok(())
}

/// Create `host.json` once. A concurrent creator wins without either file being truncated.
fn write_initial(path: &Path, worker: &Path, storage_root: &Path) -> io::Result<()> {
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory).map_err(|error| {
            io::Error::new(error.kind(), format!("{}: {error}", directory.display()))
        })?;
    }
    let text = serde_json::json!({
        "worker": worker,
        "storage_root": storage_root,
        "assets": {},
        "allow_control": true,
    });
    let bytes = serde_json::to_vec_pretty(&text).map_err(io::Error::other)?;
    let temporary = path.with_file_name(format!(
        ".host.json.{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos())
    ));
    let mut file = fs::File::options()
        .create_new(true)
        .write(true)
        .open(&temporary)
        .map_err(|error| {
            io::Error::new(error.kind(), format!("{}: {error}", temporary.display()))
        })?;
    let written = file
        .write_all(&bytes)
        .and_then(|()| file.sync_all())
        .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", temporary.display())));
    drop(file);
    if let Err(error) = written {
        if let Err(cleanup) = crate::cleanup::remove_file_if_present(&temporary) {
            tracing::debug!(%cleanup, "could not remove a host configuration temporary file");
        }
        return Err(error);
    }
    // `hard_link` fails when the target exists, so a concurrent first start keeps its file.
    let linked = fs::hard_link(&temporary, path);
    if let Err(error) = crate::cleanup::remove_file_if_present(&temporary) {
        tracing::debug!(%error, "could not remove a host configuration temporary file");
    }
    match linked {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(io::Error::new(
            error.kind(),
            format!("{}: {error}", path.display()),
        )),
    }
}

fn resolve_relative(base: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}

fn absolute(path: &Path) -> io::Result<PathBuf> {
    std::path::absolute(path)
        .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))
}

fn canonical_compare(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        base: PathBuf,
        locations: Locations,
    }

    fn fixture(name: &str) -> Fixture {
        let base = std::env::temp_dir().join(format!(
            "lotus-resolve-{name}-{}-{}",
            std::process::id(),
            lotus_protocol::envelope::SessionUuid::generate()
        ));
        let worker = base.join("package/runtimes/citnlo").join(if cfg!(windows) {
            "ctr-worker.exe"
        } else {
            "ctr-worker"
        });
        fs::create_dir_all(worker.parent().unwrap()).unwrap();
        fs::write(&worker, b"worker").unwrap();
        let executable = base.join("package/bin").join(if cfg!(windows) {
            "lotus-desktop.exe"
        } else {
            "lotus-desktop"
        });
        Fixture {
            locations: Locations {
                executable,
                appdata: Some(base.join("appdata")),
                home: Some(base.join("home")),
                env_data_dir: None,
            },
            base,
        }
    }

    #[test]
    fn first_run_creates_one_durable_file_and_later_starts_do_not_rewrite_it() {
        let fixture = fixture("first");
        let resolved = resolve(Launch::default(), &fixture.locations).expect("first run");
        let path = resolved.config_path.clone().expect("host.json");
        let bytes = fs::read(&path).unwrap();
        let resolved = resolve(Launch::default(), &fixture.locations).expect("second run");
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert!(resolved.config.allow_control);
        assert_eq!(
            resolved.config.storage_root,
            path.parent().unwrap().join("sessions")
        );
        crate::cleanup::remove_dir_if_present(&fixture.base).expect("remove the test directory");
    }

    #[cfg(not(windows))]
    #[test]
    fn linux_precedence_is_override_then_environment_then_home() {
        let mut fixture = fixture("precedence");
        let mut launch = Launch {
            data_dir: Some(fixture.base.join("override")),
            ..Launch::default()
        };
        let resolved = resolve(launch.clone(), &fixture.locations).expect("override");
        assert!(resolved
            .config_path
            .unwrap()
            .starts_with(fixture.base.join("override")));

        fixture.locations.env_data_dir = Some(fixture.base.join("environment"));
        launch.data_dir = None;
        let resolved = resolve(launch.clone(), &fixture.locations).expect("env");
        assert!(resolved
            .config_path
            .unwrap()
            .starts_with(fixture.base.join("environment")));

        fixture.locations.env_data_dir = None;
        launch.data_dir = None;
        let resolved = resolve(launch, &fixture.locations).expect("home");
        assert!(resolved
            .config_path
            .unwrap()
            .starts_with(fixture.base.join("home/.local/lotus")));
        crate::cleanup::remove_dir_if_present(&fixture.base).expect("remove the test directory");
    }

    #[cfg(windows)]
    #[test]
    fn windows_precedence_reads_portable_then_user_then_package() {
        let fixture = fixture("winprec");
        let package = package_root(&fixture.locations.executable);
        fs::write(package.join("lotus.json"), r#"{"data_dir":"portable"}"#).unwrap();
        let resolved = resolve(Launch::default(), &fixture.locations).expect("portable");
        assert!(resolved
            .config_path
            .unwrap()
            .starts_with(package.join("portable")));

        fs::remove_file(package.join("lotus.json")).unwrap();
        let user = fixture
            .locations
            .appdata
            .as_ref()
            .unwrap()
            .join("LOTUS/lotus.json");
        fs::create_dir_all(user.parent().unwrap()).unwrap();
        fs::write(&user, r#"{"data_dir":"C:/users/me/lotus"}"#).unwrap();
        let resolved = resolve(Launch::default(), &fixture.locations).expect("user");
        assert!(resolved
            .config_path
            .unwrap()
            .starts_with("C:/users/me/lotus"));

        fs::remove_file(&user).unwrap();
        let resolved = resolve(Launch::default(), &fixture.locations).expect("package");
        assert!(resolved
            .config_path
            .unwrap()
            .starts_with(package.join("data")));
        crate::cleanup::remove_dir_if_present(&fixture.base).expect("remove the test directory");
    }

    #[test]
    fn explicit_document_is_authoritative_and_malformed_is_reported_intact() {
        let fixture = fixture("explicit");
        let path = fixture.base.join("explicit/host.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"{\"worker\": ").unwrap();
        let request = Launch {
            config: Some(path.clone()),
            ..Launch::default()
        };
        let error = resolve(request, &fixture.locations).expect_err("malformed");
        assert!(
            error.to_string().contains(&path.display().to_string()),
            "{error}"
        );
        assert_eq!(fs::read(&path).unwrap(), b"{\"worker\": ");

        fs::write(
            &path,
            br#"{
                "worker": "custom/missing-worker",
                "storage_root": "storage dir",
                "allow_control": false,
                "workers": {"other": "workers/non ascii \u00e9.worker"},
                "build_profiles": {"app": {"root": "project", "tool": {"kind": "make", "program": "make"}, "output": "out/app.3dsx"}}
            }"#,
        )
        .unwrap();
        let request = Launch {
            config: Some(path.clone()),
            ..Launch::default()
        };
        let error = resolve(request, &fixture.locations).expect_err("missing custom worker");
        assert!(error.to_string().contains("missing-worker"), "{error}");

        let custom = fixture.base.join("explicit/custom/missing-worker");
        fs::create_dir_all(custom.parent().unwrap()).unwrap();
        fs::write(&custom, b"worker").unwrap();
        let project = path.parent().unwrap().join("project");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("make"), b"").unwrap();
        let request = Launch {
            config: Some(path.clone()),
            ..Launch::default()
        };
        let resolved = resolve(request, &fixture.locations).expect("explicit");
        assert!(!resolved.config.allow_control, "explicit deny survives");
        assert_eq!(
            resolved.config.storage_root,
            path.parent().unwrap().join("storage dir")
        );
        assert_eq!(
            resolved.config.workers["other"],
            path.parent().unwrap().join("workers/non ascii é.worker")
        );
        let profile = &resolved.config.build_profiles["app"];
        assert_eq!(profile.root, path.parent().unwrap().join("project"));
        assert_eq!(profile.output, PathBuf::from("out/app.3dsx"));
        crate::build_profile::validate("app", profile)
            .expect("resolved profile passes startup validation");
        crate::cleanup::remove_dir_if_present(&fixture.base).expect("remove the test directory");
    }

    #[test]
    fn moved_package_reresolves_bundled_worker_but_keeps_a_custom_one() {
        let fixture = fixture("moved");
        let old = fixture.base.join("old-package/runtimes/citnlo/ctr-worker");
        let path = fixture.base.join("data/host.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text = format!(
            r#"{{"worker": {}, "storage_root": "sessions", "allow_control": true}}"#,
            serde_json::to_string(&old).unwrap()
        );
        fs::write(&path, &text).unwrap();
        let request = Launch {
            config: Some(path.clone()),
            ..Launch::default()
        };
        let resolved = resolve(request.clone(), &fixture.locations).expect("moved");
        assert_eq!(
            resolved.worker,
            bundled_worker(
                &package_root(&fixture.locations.executable),
                Backend::CitnLo
            )
            .unwrap()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), text, "no rewrite");

        let custom = fixture.base.join("custom/tool");
        fs::create_dir_all(custom.parent().unwrap()).unwrap();
        fs::write(&custom, b"custom").unwrap();
        let text = format!(
            r#"{{"worker": {}, "storage_root": "sessions", "allow_control": true}}"#,
            serde_json::to_string(&custom).unwrap()
        );
        fs::write(&path, &text).unwrap();
        let resolved = resolve(request, &fixture.locations).expect("custom");
        assert_eq!(resolved.worker, custom);
        crate::cleanup::remove_dir_if_present(&fixture.base).expect("remove the test directory");
    }

    #[test]
    fn fixture_and_asset_dir_are_launch_only() {
        let fixture = fixture("fixture");
        let durable = fixture.base.join("durable");
        let rom = fixture.base.join("roms/space é.3dsx");
        fs::create_dir_all(rom.parent().unwrap()).unwrap();
        fs::write(&rom, b"3DSX").unwrap();
        let request = Launch {
            fixture: Some(rom.clone()),
            asset_dirs: vec![AssetDir {
                handle: "built".into(),
                path: durable.clone(),
            }],
            ..Launch::default()
        };
        let resolved = resolve(request, &fixture.locations).expect("fixture launch");
        let path = resolved.config_path.clone().unwrap();
        assert_eq!(resolved.config.assets["homebrew"], rom);
        assert_eq!(resolved.config.asset_directories["built"], durable);
        assert!(!fs::read_to_string(&path).unwrap().contains("3dsx"));
        crate::cleanup::remove_dir_if_present(&fixture.base).expect("remove the test directory");
    }

    #[test]
    fn concurrent_first_starts_share_one_intact_file() {
        let fixture = fixture("concurrent");
        let locations = fixture.locations.clone();
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let locations = locations.clone();
                std::thread::spawn(move || resolve(Launch::default(), &locations))
            })
            .collect();
        let paths: Vec<_> = threads
            .into_iter()
            .map(|thread| {
                thread
                    .join()
                    .unwrap()
                    .expect("resolved")
                    .config_path
                    .unwrap()
            })
            .collect();
        assert!(paths.windows(2).all(|pair| pair[0] == pair[1]));
        let text = fs::read_to_string(&paths[0]).unwrap();
        serde_json::from_str::<HostConfig>(&text).expect("intact document");
        assert_eq!(
            fs::read_dir(paths[0].parent().unwrap())
                .unwrap()
                .filter_map(Result::ok)
                .filter(|entry| entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".host.json."))
                .count(),
            0,
            "temporary files are gone"
        );
        crate::cleanup::remove_dir_if_present(&fixture.base).expect("remove the test directory");
    }

    #[test]
    fn unconfigured_headless_mode_stays_available_and_desktop_errors_name_the_worker() {
        let fixture = fixture("missing");
        fs::remove_dir_all(fixture.base.join("package/runtimes")).unwrap();
        assert!(resolve_optional(Launch::default(), &fixture.locations)
            .expect("headless")
            .is_none());
        let error = resolve(Launch::default(), &fixture.locations).expect_err("desktop");
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(error.to_string().contains("runtimes"), "{error}");
        crate::cleanup::remove_dir_if_present(&fixture.base).expect("remove the test directory");
    }

    fn cleanup(base: &Path) {
        let _removed = fs::remove_dir_all(base);
    }

    #[test]
    fn backend_parse_accepts_both_names_case_insensitively() {
        assert_eq!(Backend::parse("citnlo"), Some(Backend::CitnLo));
        assert_eq!(
            Backend::parse("CITNLO"),
            Some(Backend::CitnLo),
            "parse ignores case"
        );
        assert_eq!(Backend::parse("azahar"), Some(Backend::Azahar));
        assert_eq!(Backend::parse("Azahar"), Some(Backend::Azahar));
        assert_eq!(Backend::parse(""), None, "empty name is not a backend");
        assert_eq!(
            Backend::parse("citnlo2"),
            None,
            "a longer name is not a backend"
        );
        assert_eq!(Backend::CitnLo.directory(), "citnlo");
        assert_eq!(Backend::Azahar.directory(), "azahar");
    }

    #[test]
    fn bundled_worker_recognizes_only_the_package_layout() {
        assert!(
            is_bundled_worker(Path::new("/pkg/runtimes/azahar/ctr-worker")),
            "azahar packaged worker"
        );
        assert!(
            is_bundled_worker(Path::new("/pkg/runtimes/citnlo/ctr-worker")),
            "citnlo packaged worker"
        );
        assert!(
            is_bundled_worker(Path::new("/pkg/runtimes/azahar/ctr-worker.exe")),
            "windows executable name"
        );
        assert!(
            !is_bundled_worker(Path::new("/pkg/runtimes/azahar/other")),
            "wrong file name"
        );
        assert!(
            !is_bundled_worker(Path::new("/pkg/azahar/ctr-worker")),
            "missing runtimes level"
        );
        assert!(
            !is_bundled_worker(Path::new("/runtimes/other/ctr-worker")),
            "unknown backend directory"
        );
        assert!(
            !is_bundled_worker(Path::new("/pkg/runtimes/azahar/ctr-worker/sub")),
            "worker name below another name"
        );
        assert!(
            !is_bundled_worker(Path::new("ctr-worker")),
            "a bare name has no package layout"
        );
    }

    #[test]
    fn default_preferences_uses_env_override_or_data_root_default() {
        let root = Path::new("/data");
        let expected = std::env::var_os("LOTUS_DESKTOP_PREFERENCES")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("desktop.json"));
        assert_eq!(
            default_preferences(root),
            expected,
            "preferences path follows the env override or the data-root default"
        );
    }

    #[test]
    fn data_dir_in_reads_only_a_non_empty_string_path() {
        let fixture = fixture("datadir");
        let file = fixture.base.join("lotus.json");

        assert_eq!(
            data_dir_in(&file).expect("missing file"),
            None,
            "an absent lotus.json names no directory"
        );

        fs::create_dir_all(&file).unwrap();
        let error = data_dir_in(&file).expect_err("a directory is not a document");
        assert!(
            error.to_string().contains("lotus.json"),
            "read failure names the file: {error}"
        );
        fs::remove_dir(&file).unwrap();

        fs::write(&file, b"not json").unwrap();
        let error = data_dir_in(&file).expect_err("invalid JSON refused");
        assert!(
            error.to_string().contains("not valid JSON"),
            "parse failure is reported: {error}"
        );

        fs::write(&file, b"{}").unwrap();
        assert_eq!(
            data_dir_in(&file).expect("no data_dir key"),
            None,
            "a document without data_dir names no directory"
        );

        fs::write(&file, br#"{"data_dir": ""}"#).unwrap();
        let error = data_dir_in(&file).expect_err("empty data_dir refused");
        assert!(
            error.to_string().contains("non-empty"),
            "empty value is reported: {error}"
        );

        fs::write(&file, br#"{"data_dir": 42}"#).unwrap();
        let error = data_dir_in(&file).expect_err("non-string data_dir refused");
        assert!(
            error.to_string().contains("non-empty"),
            "non-string value is reported: {error}"
        );

        fs::write(&file, br#"{"data_dir": "sub/dir"}"#).unwrap();
        assert_eq!(
            data_dir_in(&file).expect("relative data_dir"),
            Some(fixture.base.join("sub/dir")),
            "a relative data_dir resolves against the naming file"
        );

        fs::write(&file, br#"{"data_dir": "/abs/dir"}"#).unwrap();
        assert_eq!(
            data_dir_in(&file).expect("absolute data_dir"),
            Some(PathBuf::from("/abs/dir")),
            "an absolute data_dir is kept"
        );
        cleanup(&fixture.base);
    }

    #[cfg(not(windows))]
    #[test]
    fn expand_env_resolves_relative_to_the_naming_file() {
        let base = Path::new("/cfg");
        assert_eq!(
            expand_env("sub/dir", base),
            PathBuf::from("/cfg/sub/dir"),
            "relative text joins the base"
        );
        assert_eq!(
            expand_env("/abs/dir", base),
            PathBuf::from("/abs/dir"),
            "absolute text is kept"
        );
    }

    #[test]
    fn canonical_compare_resolves_existing_paths_and_keeps_missing_ones() {
        let fixture = fixture("canon");
        let real = fixture.base.join("real");
        fs::create_dir_all(&real).unwrap();
        let dotted = fixture.base.join("real/../real");
        assert_eq!(
            canonical_compare(&dotted),
            real.canonicalize().unwrap(),
            "an existing path compares canonically"
        );
        let missing = fixture.base.join("missing/../x");
        assert_eq!(
            canonical_compare(&missing),
            missing,
            "a missing path compares as written"
        );
        cleanup(&fixture.base);
    }

    #[test]
    fn relocated_bundled_worker_path_is_reresolved_silently() {
        let fixture = fixture("notes");
        let old = fixture.base.join("old-package/runtimes/citnlo/ctr-worker");
        let path = fixture.base.join("data/host.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text = format!(
            r#"{{"worker": {}, "storage_root": "sessions", "allow_control": true}}"#,
            serde_json::to_string(&old).unwrap()
        );
        fs::write(&path, &text).unwrap();
        let request = Launch {
            config: Some(path.clone()),
            ..Launch::default()
        };
        let resolved = resolve(request, &fixture.locations).expect("moved");
        assert_eq!(
            resolved.worker,
            bundled_worker(
                &package_root(&fixture.locations.executable),
                Backend::CitnLo
            )
            .unwrap(),
            "read_config substitutes the current package worker"
        );
        assert!(
            resolved.notes.is_empty(),
            "the substitution happens before the notes comparison: {:?}",
            resolved.notes
        );
        cleanup(&fixture.base);
    }

    #[test]
    fn existing_recorded_bundled_worker_path_is_kept_without_a_note() {
        let fixture = fixture("kept");
        let recorded = fixture.base.join("old-package/runtimes/citnlo/ctr-worker");
        fs::create_dir_all(recorded.parent().unwrap()).unwrap();
        fs::write(&recorded, b"worker").unwrap();
        let path = fixture.base.join("data/host.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text = format!(
            r#"{{"worker": {}, "storage_root": "sessions", "allow_control": true}}"#,
            serde_json::to_string(&recorded).unwrap()
        );
        fs::write(&path, &text).unwrap();
        let request = Launch {
            config: Some(path),
            ..Launch::default()
        };
        let resolved = resolve(request, &fixture.locations).expect("kept");
        assert_eq!(
            resolved.worker, recorded,
            "an existing recorded worker path is not replaced"
        );
        assert!(
            resolved.notes.is_empty(),
            "keeping the recorded worker needs no note: {:?}",
            resolved.notes
        );
        cleanup(&fixture.base);
    }

    #[test]
    fn write_initial_keeps_the_first_file_on_a_concurrent_create() {
        let fixture = fixture("firstwrite");
        let path = fixture.base.join("data/host.json");
        let root = fixture.base.join("data");
        write_initial(&path, Path::new("worker-a"), &root).expect("first write");
        let bytes = fs::read(&path).unwrap();
        write_initial(&path, Path::new("worker-b"), &root)
            .expect("a losing concurrent write is still a success");
        assert_eq!(
            fs::read(&path).unwrap(),
            bytes,
            "the first file is kept intact"
        );
        cleanup(&fixture.base);
    }

    #[test]
    fn write_initial_reports_link_failures_other_than_already_exists() {
        let fixture = fixture("linkfail");
        let path = fixture.base.join("x".repeat(300));
        let worker = fixture.base.join("worker");
        let error = write_initial(&path, &worker, &fixture.base)
            .expect_err("an overlong target name is reported, not swallowed");
        assert!(
            error.to_string().contains(&path.display().to_string()),
            "error names the target: {error}"
        );
        cleanup(&fixture.base);
    }
}
