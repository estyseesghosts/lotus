//! lotus#95: desktop keyboard and touch input and agent marks combine in one recording,
//! against the real supervisor, desktop input routing and `lotus-mock-native` workers. A
//! keyboard focus change to another session neither reaches nor retargets the recording.
//! The recording operations are the ones the desktop Record Test window and MCP
//! `lotus_record_test` both call (`lotus_mcp::server::record_test_operation`).
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lotus_desktop::input_routing::InputRouting;
use lotus_input::router::bits;
use lotus_mcp::server::record_test_operation;
use lotus_mcp::tool_arguments::{RecordTestOperation, RecordTestRegion};
use lotus_protocol::envelope::SessionUuid;
use lotus_session::supervisor::{HostConfig, SessionKind, Supervisor};
use lotus_session::telemetry::Actor;
use lotus_session::test_recording::{InputSource, TestRecording};

mod common;
use common::mock_worker;

/// Buttons of every input the mock worker accepted.
fn buttons(root: &Path) -> Vec<u64> {
    std::fs::read_to_string(root.join("inputs.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| {
            let value: serde_json::Value = serde_json::from_str(line).expect("json");
            value["buttons"].as_u64().expect("buttons")
        })
        .collect()
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "deadline waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Live recording fixture (G3): two mock sessions on a real supervisor,
/// recording already started on A by the desktop and A playing again.
struct RecordFixture {
    base: std::path::PathBuf,
    host: Arc<Supervisor>,
    runtime: tokio::runtime::Runtime,
    store: std::path::PathBuf,
    routing: Arc<InputRouting>,
    a: String,
    b: String,
}

impl RecordFixture {
    fn operation(
        &self,
        session: &str,
        op: RecordTestOperation,
        actor: Actor,
    ) -> std::io::Result<serde_json::Value> {
        self.runtime
            .block_on(record_test_operation(&self.host, session, op, actor))
    }

    fn recording(&self, session: &str) -> Option<TestRecording> {
        self.host
            .recording_service()
            .record_test(self.host.session_registry(), session)
            .expect("record_test")
    }

    fn root(&self, id: &str) -> std::path::PathBuf {
        self.store.join("scratch").join(id)
    }

    fn summary(&self, id: &str) -> lotus_session::supervisor::SessionSummary {
        self.host
            .session_registry()
            .summaries()
            .into_iter()
            .find(|s| s.info.id == id)
            .expect("summary")
    }
}

fn open_record_fixture() -> RecordFixture {
    let base = std::env::temp_dir().join(format!("lotus-record-{}", SessionUuid::generate()));
    std::fs::create_dir_all(&base).expect("base");
    let content = base.join("demo.3dsx");
    std::fs::write(&content, b"3DSX").expect("content");
    let mut config = HostConfig::new(mock_worker(), base.join("store"));
    config.allow_control = true;
    config.assets = BTreeMap::from([("demo".into(), content)]);
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let host = Arc::new(Supervisor::new(config).expect("host"));
    let ids: Vec<String> = (0..2)
        .map(|_| {
            runtime.block_on(async {
                let info = host
                    .create(
                        SessionKind::Secondary { parent: None },
                        Some("demo"),
                        Actor::Host,
                    )
                    .await
                    .expect("create");
                host.run(&info.id, Actor::Host).await.expect("run");
                info.id
            })
        })
        .collect();
    let (a, b) = (ids[0].clone(), ids[1].clone());
    let store = base.join("store").canonicalize().expect("store");
    let routing = InputRouting::new(host.clone());
    let fx = RecordFixture {
        base,
        host,
        runtime,
        store,
        routing,
        a,
        b,
    };
    // The desktop starts the recording on A; the reload leaves A paused, so play it.
    fx.operation(&fx.a.clone(), RecordTestOperation::Start, Actor::Desktop)
        .expect("start");
    fx.runtime
        .block_on(fx.host.run(&fx.a.clone(), Actor::Desktop))
        .expect("run");
    fx
}

fn close_record_fixture(fx: &RecordFixture) {
    fx.runtime.block_on(fx.host.close());
    let _ = std::fs::remove_dir_all(&fx.base);
}

fn record_keyboard_a(fx: &RecordFixture) {
    fx.routing.keyboard(Some(&fx.a), bits::A);
    let a = fx.a.clone();
    until("keyboard A recorded", || {
        fx.recording(&a)
            .is_some_and(|r| r.inputs.iter().any(|i| i.state.buttons == bits::A))
    });
}

fn agent_mark(fx: &RecordFixture) -> serde_json::Value {
    fx.operation(
        &fx.a.clone(),
        RecordTestOperation::Mark {
            label: "agent".into(),
            memory: Vec::new(),
            regions: vec![RecordTestRegion {
                screen: "top".into(),
                x: 0,
                y: 0,
                width: 40,
                height: 20,
            }],
        },
        Actor::Mcp,
    )
    .expect("agent mark")
}

fn touch_a(fx: &RecordFixture) {
    fx.routing.pointer(Some(&fx.a), Some((100, 120)));
    let a = fx.a.clone();
    until("touch recorded", || {
        fx.recording(&a)
            .is_some_and(|r| r.inputs.iter().any(|i| i.state.touch))
    });
    fx.routing.pointer(Some(&fx.a), None);
}

#[test]
fn agent_mark_between_desktop_inputs_pauses_and_resumes() {
    let fx = open_record_fixture();
    record_keyboard_a(&fx);
    // An agent mark between desktop inputs: it pauses at a frame boundary and resumes.
    let agent = agent_mark(&fx);
    assert_eq!(
        agent["regions"].as_array().map(Vec::len),
        Some(1),
        "agent mark reports one region"
    );
    assert!(
        fx.summary(&fx.a).telemetry.playing,
        "the mark resumed playback"
    );
    close_record_fixture(&fx);
}

#[test]
fn desktop_touch_input_is_recorded_on_a() {
    let fx = open_record_fixture();
    record_keyboard_a(&fx);
    touch_a(&fx);
    let done = fx.recording(&fx.a).expect("recording");
    assert!(
        done.inputs.iter().any(|i| i.state.touch),
        "the touch pointer reached the recording"
    );
    close_record_fixture(&fx);
}

#[test]
fn keyboard_focus_move_does_not_leak_into_a_recording() {
    let fx = open_record_fixture();
    record_keyboard_a(&fx);
    // Keyboard focus moves to B. B's input is not A's, and A stays the recording target.
    let before = fx.recording(&fx.a).expect("recording").inputs.len();
    fx.routing.keyboard(Some(&fx.b), bits::X);
    let b_root = fx.root(&fx.b);
    until("X reached B", || {
        buttons(&b_root).last() == Some(&u64::from(bits::X))
    });
    fx.routing.keyboard(None, 0);
    assert!(
        fx.recording(&fx.b).is_none(),
        "focus change started a recording on B"
    );
    let after = fx.recording(&fx.a).expect("recording");
    assert!(
        after.inputs[before..]
            .iter()
            .all(|input| input.state.buttons & bits::X == 0),
        "B's key reached A's recording"
    );
    close_record_fixture(&fx);
}

#[test]
fn recording_stops_with_only_desktop_inputs_and_ordered_marks() {
    let fx = open_record_fixture();
    record_keyboard_a(&fx);
    agent_mark(&fx);
    touch_a(&fx);
    fx.operation(
        &fx.a.clone(),
        RecordTestOperation::Mark {
            label: "desktop".into(),
            memory: Vec::new(),
            regions: Vec::new(),
        },
        Actor::Desktop,
    )
    .expect("desktop mark");
    fx.operation(&fx.a.clone(), RecordTestOperation::Stop, Actor::Mcp)
        .expect("stop");
    let done = fx.recording(&fx.a).expect("recording");
    assert!(
        done.invalid.is_none(),
        "recording is valid: {:?}",
        done.invalid
    );
    assert!(
        done.inputs.iter().all(|i| i.source == InputSource::Desktop),
        "every recorded input came from the desktop"
    );
    assert_eq!(
        done.marks.iter().map(|m| m.source).collect::<Vec<_>>(),
        [InputSource::Mcp, InputSource::Desktop],
        "marks are the agent mark then the desktop mark"
    );
    assert!(
        done.marks[0].frame <= done.marks[1].frame,
        "marks are in frame order"
    );
    assert!(done.interventions.is_empty(), "no interventions recorded");
    let input = fx.summary(&fx.a).telemetry.input;
    assert_eq!((input.denied, input.failed), (0, 0), "ownership collision");
    // Every recorded input frame is at or before the stop frame.
    let stop = done.stopped_at_frame.expect("stopped");
    assert!(
        done.inputs.iter().all(|i| i.frame <= stop),
        "no input recorded after the stop frame"
    );
    close_record_fixture(&fx);
}
