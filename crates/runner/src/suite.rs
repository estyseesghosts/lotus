//! Versioned regression suites built on retained scenario assessments.
use crate::assessment;
use crate::assessment::Assessment;
use crate::assessment::Status;
use crate::execution;
use crate::Scenario;
use lotus_protocol::envelope::SessionUuid;
use serde::Deserialize;
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs;
use std::fs::File;
use std::io;
use std::io::Read;
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;

const MAX_INPUT_BYTES: u64 = 128 << 10;
const MAX_REPORT_BYTES: u64 = 512 << 10;
const MAX_SUITE_SECONDS: u64 = 1800;
pub(crate) const MAX_RECIPE_BYTES: u64 = 2 << 20;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u32,
    repeats: u8,
    scenarios: Vec<PathBuf>,
}

/// One scenario prepared from a suite manifest.
pub(crate) struct PreparedCase {
    pub(crate) path: PathBuf,
    pub(crate) scenario: Scenario,
}

/// A suite entry and the outcome of preparing it.
pub(crate) struct SuiteCase {
    pub(crate) path: PathBuf,
    pub(crate) prepared: io::Result<PreparedCase>,
}

pub(crate) struct PreparedSuite {
    pub(crate) repeats: u8,
    pub(crate) cases: Vec<SuiteCase>,
    /// Wall-clock budget; only the Windows-only bisect search reads it.
    #[cfg_attr(
        not(windows),
        expect(
            dead_code,
            reason = "only the Windows-only bisect search reads the budget"
        )
    )]
    pub(crate) seconds: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Case {
    pub scenario: PathBuf,
    pub status: Status,
    pub assessment: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Report {
    pub version: u32,
    pub id: String,
    /// Source revision declared by the caller. Worker/content identity is measured per attempt.
    pub declared_revision: String,
    pub worker_sha256: String,
    pub status: Status,
    pub cases: Vec<Case>,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

pub(crate) fn bounded_file(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(invalid(format!("suite metadata exceeds {limit} bytes")));
    }
    Ok(bytes)
}

pub(crate) fn identifier(value: &str, lengths: &[usize]) -> bool {
    lengths.contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub async fn run(
    manifest_path: &Path,
    worker: &Path,
    output: &Path,
    revision: &str,
) -> io::Result<Report> {
    run_prepared(&prepare(manifest_path)?, worker, output, revision, None).await
}

pub(crate) fn prepare(manifest_path: &Path) -> io::Result<PreparedSuite> {
    let manifest: Manifest = serde_yaml::from_slice(&bounded_file(manifest_path, MAX_INPUT_BYTES)?)
        .map_err(io::Error::other)?;
    if manifest.version != 1
        || !(2..=10).contains(&manifest.repeats)
        || !(1..=16).contains(&manifest.scenarios.len())
    {
        return Err(invalid(
            "suite version 1 requires 1..=16 scenarios and 2..=10 repeats",
        ));
    }
    let directory = manifest_path
        .canonicalize()?
        .parent()
        .expect("manifest directory")
        .to_path_buf();
    let mut paths = BTreeSet::new();
    let mut seconds = 0u64;
    let mut prepared = Vec::with_capacity(manifest.scenarios.len());
    for relative in manifest.scenarios {
        if relative.as_os_str().is_empty()
            || relative
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
            || !paths.insert(relative.clone())
        {
            return Err(invalid(
                "suite scenario paths must be unique and relative to the manifest directory",
            ));
        }
        let load = || {
            let path = directory.join(&relative).canonicalize()?;
            if !path.starts_with(&directory) {
                return Err(invalid(
                    "scenario path resolves outside the suite directory",
                ));
            }
            let scenario: Scenario = serde_yaml::from_slice(&bounded_file(&path, MAX_INPUT_BYTES)?)
                .map_err(io::Error::other)?;
            execution::validate_execution(&scenario)?;
            Ok(PreparedCase { path, scenario })
        };
        let scenario = load();
        if let Ok(case) = &scenario {
            seconds += case.scenario.stop.wall_timeout_seconds * u64::from(manifest.repeats);
        }
        prepared.push(SuiteCase {
            path: relative,
            prepared: scenario,
        });
    }
    if seconds > MAX_SUITE_SECONDS {
        return Err(invalid(
            "sum of scenario deadlines exceeds the suite's 1800-second budget",
        ));
    }
    Ok(PreparedSuite {
        repeats: manifest.repeats,
        cases: prepared,
        seconds,
    })
}

pub(crate) async fn run_prepared(
    suite: &PreparedSuite,
    worker: &Path,
    output: &Path,
    revision: &str,
    fixture: Option<(&Path, &str)>,
) -> io::Result<Report> {
    if !identifier(revision, &[40, 64]) {
        return Err(invalid(
            "suite revision must be a full lowercase Git object ID",
        ));
    }
    let worker = worker.canonicalize()?;
    let worker_sha256 = execution::file_hash(&worker)?;
    let id = SessionUuid::generate().to_string();
    fs::create_dir_all(output)?;
    let root = output.join(&id);
    fs::create_dir(&root)?;
    let mut cases = Vec::with_capacity(suite.cases.len());
    for case in &suite.cases {
        cases.push(
            run_case(
                &case.path,
                &case.prepared,
                &worker,
                &root,
                suite.repeats,
                fixture,
                &worker_sha256,
            )
            .await,
        );
    }
    let status = suite_status(&cases, &worker, &worker_sha256);
    let report = Report {
        version: 1,
        id,
        declared_revision: revision.into(),
        worker_sha256,
        status,
        cases,
    };
    write_suite(&root, &report)?;
    Ok(report)
}

/// Assess one scenario and describe its case; a worker change invalidates the status.
async fn run_case(
    relative: &Path,
    scenario: &Result<PreparedCase, io::Error>,
    worker: &Path,
    root: &Path,
    repeats: u8,
    fixture: Option<(&Path, &str)>,
    worker_sha256: &str,
) -> Case {
    let assessed = match scenario {
        Ok(case) => {
            assess_and_save(&case.scenario, &case.path, worker, root, repeats, fixture).await
        }
        Err(error) => Err(io::Error::new(error.kind(), error.to_string())),
    };
    match assessed {
        Ok(result) => {
            let worker_changed = result
                .attempts
                .iter()
                .filter_map(|attempt| attempt.worker_sha256.as_deref())
                .any(|observed| observed != worker_sha256);
            Case {
                scenario: relative.to_path_buf(),
                status: if worker_changed {
                    Status::Incomplete
                } else {
                    result.status
                },
                assessment: Some(format!("{}/assessment.json", result.id)),
                error: worker_changed.then(|| "worker identity changed during the suite".into()),
            }
        }
        Err(error) => Case {
            scenario: relative.to_path_buf(),
            status: Status::Incomplete,
            assessment: None,
            error: Some(error.to_string().chars().take(512).collect()),
        },
    }
}

/// Assess one scenario, keeping its recipe next to the assessment when it fits.
async fn assess_and_save(
    scenario: &Scenario,
    path: &Path,
    worker: &Path,
    root: &Path,
    repeats: u8,
    fixture: Option<(&Path, &str)>,
) -> io::Result<Assessment> {
    let assessed = assessment::assess_fixture(
        scenario,
        path.parent().expect("scenario directory"),
        worker,
        root,
        repeats,
        fixture,
    )
    .await;
    if let Ok(result) = &assessed {
        let recipe = serde_json::to_vec(scenario)?;
        if recipe.len() as u64 <= MAX_RECIPE_BYTES {
            fs::write(root.join(&result.id).join("scenario.json"), recipe)?;
        }
    }
    assessed
}

/// The worst case status, or incomplete when the worker changed under the suite.
fn suite_status(cases: &[Case], worker: &Path, worker_sha256: &str) -> Status {
    if execution::file_hash(worker).ok().as_deref() != Some(worker_sha256) {
        return Status::Incomplete;
    }
    [Status::Incomplete, Status::Flaky, Status::Fail]
        .into_iter()
        .find(|status| cases.iter().any(|case| case.status == *status))
        .unwrap_or(Status::Pass)
}

/// Write the suite report atomically under its run directory.
fn write_suite(root: &Path, report: &Report) -> io::Result<()> {
    let pending = root.join("suite.tmp");
    let file = File::create(&pending)?;
    serde_json::to_writer_pretty(&file, report)?;
    file.sync_all()?;
    drop(file);
    fs::rename(pending, root.join("suite.json"))
}

pub fn show(output: &Path, id: &str) -> io::Result<Report> {
    if !identifier(id, &[32]) {
        return Err(invalid("expected a lowercase 32-digit suite ID"));
    }
    let output = output.canonicalize()?;
    let directory = output.join(id).canonicalize()?;
    let path = directory.join("suite.json").canonicalize()?;
    if directory.parent() != Some(output.as_path()) || path.parent() != Some(directory.as_path()) {
        return Err(invalid(
            "suite report resolves outside its history directory",
        ));
    }
    let report: Report = serde_json::from_slice(&bounded_file(&path, MAX_REPORT_BYTES)?)?;
    if report.version != 1
        || report.id != id
        || !identifier(&report.declared_revision, &[40, 64])
        || !identifier(&report.worker_sha256, &[64])
        || !(1..=16).contains(&report.cases.len())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "suite report identity mismatch",
        ));
    }
    Ok(report)
}
