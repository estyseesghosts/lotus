//! lotus#95 acceptance: a live recording on a native worker, exported, passes the scenario
//! runner with the assertions taken live. Opt-in: needs `LOTUS_NATIVE_WORKER` and
//! `LOTUS_INPUT_FIXTURE` (the owned `fixtures/input` 3DSX, built by
//! `tools/build-debug-fixture.py input`, with its ELF next to it) and `llvm-nm` on PATH.
//!
//! The fixture folds every HID pad and touch entry into `checksum` (fixtures/input/fixture.c),
//! so a replay that applies any input on another HID update fails the mark's memory
//! assertion, not only the screen hashes.
#![expect(clippy::unwrap_used, reason = "acceptance tests assert by panicking")]
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use lotus_protocol::debug::SettingValue;
use lotus_runner::recording::{export, write, ExportOptions};
use lotus_session::native_session::{InputState, ScreenRegion};
use lotus_session::supervisor::{HostConfig, SessionKind, Supervisor};
use lotus_session::telemetry::Actor;
use lotus_session::test_recording::{MarkRead, MarkRegion};

/// Remove a test directory, tolerating one another cleanup already removed.
fn remove_dir_if_present(path: impl AsRef<Path>) {
    match std::fs::remove_dir_all(path.as_ref()) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => panic!("remove {}: {error}", path.as_ref().display()),
    }
}

const WATCHED: [&str; 5] = ["stage", "failure", "updates", "transitions", "checksum"];

fn symbol(elf: &Path, name: &str) -> u32 {
    let output = Command::new("llvm-nm").arg(elf).output().expect("llvm-nm");
    let text = String::from_utf8(output.stdout).unwrap();
    let line = text
        .lines()
        .find(|line| line.ends_with(&format!(" {name}")))
        .unwrap_or_else(|| panic!("{name} not in {}", elf.display()));
    u32::from_str_radix(&line[..8], 16).unwrap()
}

/// Fixed-seed sequence so a failure reproduces with the same live input shape.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self, bound: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % bound
    }
}

/// Live recording fixture (G3): one native session on the input fixture,
/// recording not yet started.
struct RecordingFixture {
    base: PathBuf,
    fixture: PathBuf,
    elf: PathBuf,
    worker: PathBuf,
    host: Supervisor,
    id: String,
}

struct LiveRecording {
    recording: lotus_session::test_recording::TestRecording,
    watched: Vec<u32>,
}

struct ReplayOutcome {
    passed: bool,
    frames: u64,
    elapsed_ms: u128,
    assertions: usize,
    regions: usize,
}

fn open_recording_host() -> RecordingFixture {
    let worker = PathBuf::from(std::env::var_os("LOTUS_NATIVE_WORKER").expect("native executable"));
    let fixture = PathBuf::from(std::env::var_os("LOTUS_INPUT_FIXTURE").expect("homebrew fixture"));
    let elf = fixture.with_extension("elf");
    let base = std::env::temp_dir().join(format!("lotus-record-95-{}", std::process::id()));
    remove_dir_if_present(&base);
    std::fs::create_dir_all(&base).expect("base dir");

    let mut config = HostConfig::new(&worker, base.join("host"));
    config.allow_control = true;
    config.prefer_vulkan = false;
    config.assets.insert("input".into(), fixture.clone());
    // The runner's determinism profile (runner `prepare`, docs/09).
    config
        .profile
        .insert("graphics_api".into(), SettingValue::Integer(0));
    config.profile.insert(
        "deterministic_async_operations".into(),
        SettingValue::Boolean(true),
    );
    config
        .profile
        .insert("async_fs_operations".into(), SettingValue::Boolean(false));
    RecordingFixture {
        host: Supervisor::new(config).expect("host"),
        base,
        fixture,
        elf,
        worker,
        id: String::new(),
    }
}

async fn create_recording_session(fx: &mut RecordingFixture) {
    fx.id = fx
        .host
        .create(
            SessionKind::Secondary { parent: None },
            Some("input"),
            Actor::Host,
        )
        .await
        .expect("create session")
        .id;
}

fn close_recording(fx: &RecordingFixture) {
    remove_dir_if_present(&fx.base);
}

fn half_region(screen: &str, y: u32, width: u32) -> MarkRegion {
    MarkRegion {
        screen: screen.into(),
        region: ScreenRegion {
            x: 0,
            y,
            width,
            height: 120,
        },
    }
}

async fn begin_live_recording(fx: &RecordingFixture) -> Vec<MarkRead> {
    let started = fx
        .host
        .recording_service()
        .record_test_start(
            &lotus_session::supervisor::RecordingDeps::new(&fx.host),
            &fx.id,
            Actor::Desktop,
        )
        .await
        .expect("start recording");
    assert_eq!(
        started.renderer, "software",
        "recording uses the software renderer"
    );
    assert!(started.determinism, "recording is deterministic");
    fx.host.run(&fx.id, Actor::Host).await.expect("run session");
    WATCHED
        .iter()
        .map(|name| MarkRead {
            address: symbol(&fx.elf, name),
            width: 4,
        })
        .collect()
}

async fn drive_live_input(fx: &RecordingFixture, reads: &[MarkRead]) -> LiveRecording {
    let service = fx.host.recording_service();
    let access = lotus_session::supervisor::RecordingAccess {
        sessions: fx.host.session_registry(),
        allow_control: fx.host.config().allows_control(),
    };
    let mut rng = Lcg(95);
    // About 10 s of live input: buttons, touch and releases at irregular wall times.
    for step in 0..60 {
        tokio::time::sleep(Duration::from_millis(60 + rng.next(220))).await;
        let state = InputState {
            buttons: [0, 1, 2, 16, 1 | 16, 1 << 10][rng.next(6) as usize],
            touch: rng.next(10) < 3,
            x: rng.next(320) as u16,
            y: rng.next(240) as u16,
            ..InputState::default()
        };
        fx.host
            .input(&fx.id, state, "live", Actor::Mcp)
            .await
            .expect("live input");
        if step == 30 {
            service
                .record_test_mark(
                    &access,
                    &fx.id,
                    "midway",
                    reads,
                    &[half_region("bottom", 120, 320)],
                    Actor::Mcp,
                )
                .await
                .expect("midway mark");
        }
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let end = service
        .record_test_mark(
            &access,
            &fx.id,
            "end",
            reads,
            &[half_region("top", 0, 400)],
            Actor::Mcp,
        )
        .await
        .expect("end mark");
    let recording = service
        .record_test_stop(&access, &fx.id, Actor::Mcp)
        .await
        .expect("stop recording");
    let changes = fx
        .host
        .session_registry()
        .memory(&fx.id, symbol(&fx.elf, "changes"), 64 * 12)
        .await
        .expect("changes memory");
    let changes: Vec<u8> = serde_json::from_value(changes["bytes"].clone()).expect("changes bytes");
    let words: Vec<u32> = changes
        .chunks(4)
        .map(|word| u32::from_le_bytes(word.try_into().expect("word chunk")))
        .collect();
    eprintln!("live changes {:?}", words.chunks(3).collect::<Vec<_>>());
    fx.host
        .stop(&fx.id, Actor::Host)
        .await
        .expect("stop session");
    let watched = WATCHED
        .iter()
        .map(|name| {
            end.memory[WATCHED
                .iter()
                .position(|watched| watched == name)
                .expect("watched symbol")]
            .value
        })
        .collect();
    LiveRecording { recording, watched }
}

fn watched_value(live: &LiveRecording, name: &str) -> u32 {
    live.watched[WATCHED
        .iter()
        .position(|watched| *watched == name)
        .expect("watched symbol")]
}

fn export_and_write(
    fx: &RecordingFixture,
    recording: &lotus_session::test_recording::TestRecording,
) -> PathBuf {
    let exported = export(
        recording,
        &ExportOptions {
            name: "input-95".into(),
            // The end mark is checked by its region and memory only.
            omit_screen_hashes: vec![1],
            ..ExportOptions::default()
        },
    )
    .expect("export recording");
    assert_eq!(
        exported.manifest["conditions"],
        serde_json::json!([]),
        "export has no conditions: {}",
        exported.manifest
    );
    let directory = fx.base.join("recorded-tests").join("input-95");
    write(&exported, &directory).expect("write export");
    std::fs::copy(&fx.fixture, directory.join(&recording.content_name)).expect("copy fixture");
    directory
}

async fn replay_exported(fx: &RecordingFixture, directory: &Path) -> ReplayOutcome {
    let scenario =
        lotus_runner::Scenario::load(directory.join("scenario.yaml")).expect("load scenario");
    let report =
        lotus_runner::execution::run(&scenario, directory, &fx.worker, &fx.base.join("run"))
            .await
            .unwrap_or_else(|error| panic!("replay failed: {error}"));
    let regions = report
        .assertions
        .iter()
        .filter(|result| result.provenance.contains("region"))
        .count();
    ReplayOutcome {
        passed: report.passed,
        frames: report.frames,
        elapsed_ms: report.host_elapsed_ms,
        assertions: report.assertions.len(),
        regions,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_INPUT_FIXTURE with an adjacent ELF"]
async fn recording_starts_on_software_renderer_with_determinism() {
    let mut fx = open_recording_host();
    create_recording_session(&mut fx).await;
    let reads = begin_live_recording(&fx).await;
    assert_eq!(
        reads.len(),
        WATCHED.len(),
        "every watched symbol resolved in the ELF"
    );
    close_recording(&fx);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_INPUT_FIXTURE with an adjacent ELF"]
async fn live_input_reaches_guest_and_is_recorded() {
    let mut fx = open_recording_host();
    create_recording_session(&mut fx).await;
    let reads = begin_live_recording(&fx).await;
    let live = drive_live_input(&fx, &reads).await;
    assert_eq!(
        watched_value(&live, "stage"),
        2,
        "fixture mapped HID memory"
    );
    assert_eq!(
        watched_value(&live, "failure"),
        0,
        "fixture reported no failure"
    );
    assert!(
        watched_value(&live, "transitions") > 10,
        "the guest saw the live input"
    );
    assert!(
        live.recording.inputs.len() > 50,
        "recorded inputs: {}",
        live.recording.inputs.len()
    );
    assert!(
        live.recording.interventions.is_empty(),
        "no interventions recorded"
    );
    eprintln!(
        "recorded {} inputs, marks at {:?}, stop {:?}, end checksum {:#x} after {} updates",
        live.recording.inputs.len(),
        live.recording
            .marks
            .iter()
            .map(|mark| mark.frame)
            .collect::<Vec<_>>(),
        live.recording.stopped_at_frame,
        watched_value(&live, "checksum"),
        watched_value(&live, "updates"),
    );
    close_recording(&fx);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires LOTUS_NATIVE_WORKER and LOTUS_INPUT_FIXTURE with an adjacent ELF"]
async fn recorded_session_exports_and_replays_passing() {
    let mut fx = open_recording_host();
    create_recording_session(&mut fx).await;
    let reads = begin_live_recording(&fx).await;
    let live = drive_live_input(&fx, &reads).await;
    let directory = export_and_write(&fx, &live.recording);
    let outcome = replay_exported(&fx, &directory).await;
    assert!(outcome.passed, "replay passed");
    // Midway: two screen hashes, one region, five memory values. End: one region, five
    // memory values. Then frame_count.
    assert_eq!(
        outcome.assertions,
        (3 + WATCHED.len()) + (1 + WATCHED.len()) + 1,
        "replay assertion count"
    );
    assert_eq!(outcome.regions, 2, "two region assertions replayed");
    eprintln!(
        "replayed {} frames in {} ms, {} assertions passed",
        outcome.frames, outcome.elapsed_ms, outcome.assertions
    );
    close_recording(&fx);
}
