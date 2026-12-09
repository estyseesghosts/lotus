//! lotus#61: keyboard, pointer and controllers routed to two sessions at once, against the
//! real supervisor, `lotus-mock-native` workers (which log every accepted `input` to
//! `inputs.jsonl`) and the scripted controller backend. Found like
//! `responsive_controller.rs`: next to the profile directory or at `LOTUS_MOCK_NATIVE`.
#![expect(
    clippy::too_many_lines,
    reason = "acceptance scenarios stay under S03's 120-line test limit"
)]
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lotus_desktop::input_routing::InputRouting;
use lotus_input::router::bits;
use lotus_input::router::AssignMode;
use lotus_input::synthetic::{Script, Synthetic};
use lotus_input::{Axis, Button, ControllerService, DeviceId, DeviceInfo, InputSnapshot};
use lotus_protocol::envelope::SessionUuid;
use lotus_session::native_session::InputState;
use lotus_session::supervisor::{HostConfig, SessionKind, SettingsTarget, Supervisor};
use lotus_session::telemetry::Actor;

mod common;
use common::mock_worker;

/// Buttons and circle pad of every input the worker accepted.
fn inputs(root: &Path) -> Vec<(u64, serde_json::Value)> {
    std::fs::read_to_string(root.join("inputs.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| {
            let value: serde_json::Value = serde_json::from_str(line).expect("json");
            (
                value["buttons"].as_u64().expect("buttons"),
                value["circle_pad"].clone(),
            )
        })
        .collect()
}

fn buttons(root: &Path) -> Vec<u64> {
    inputs(root).into_iter().map(|(b, _)| b).collect()
}

/// Stops the router and closes the host when a test panics. Without it a failed
/// assertion leaves the router thread and mock workers running, the workers keep the
/// test's output pipes open, and CI shows a hang instead of the assertion.
struct PanicTeardown<F: FnMut()>(F);

impl<F: FnMut()> Drop for PanicTeardown<F> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            (self.0)();
        }
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "deadline waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn pad(script: &Script, handle: usize) {
    script.connect(
        handle,
        DeviceInfo {
            name: "Identical Pad".into(),
            model_uuid: "same-model".into(),
            vendor_id: Some(0x045e),
            product_id: Some(0x028e),
            mapped: true,
        },
        InputSnapshot::default(),
    );
}

/// Live routing fixture (G3): real supervisor + mock workers + scripted
/// controller backend, router thread running with panic teardown.
struct RoutingFixture {
    base: PathBuf,
    store: PathBuf,
    host: Arc<Supervisor>,
    runtime: Arc<tokio::runtime::Runtime>,
    routing: Arc<InputRouting>,
    script: Script,
    service: Arc<ControllerService>,
    shutdown: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    ids: Vec<String>,
    one: DeviceId,
    two: DeviceId,
    _teardown: PanicTeardown<Box<dyn FnMut()>>,
}

impl RoutingFixture {
    fn root(&self, id: &str) -> PathBuf {
        self.store.join("scratch").join(id)
    }
}

struct RoutingHost {
    base: PathBuf,
    store: PathBuf,
    host: Arc<Supervisor>,
    runtime: Arc<tokio::runtime::Runtime>,
    ids: Vec<String>,
}

fn routing_host(count: usize) -> RoutingHost {
    let base = std::env::temp_dir().join(format!("lotus-routing-{}", SessionUuid::generate()));
    std::fs::create_dir_all(&base).expect("base");
    let content = base.join("demo.3dsx");
    std::fs::write(&content, b"3DSX").expect("content");
    let mut config = HostConfig::new(mock_worker(), base.join("store"));
    config.allow_control = true;
    config.assets = BTreeMap::from([("demo".into(), content)]);
    let runtime = Arc::new(tokio::runtime::Runtime::new().expect("runtime"));
    let host = Arc::new(Supervisor::new(config).expect("host"));
    let ids: Vec<String> = (0..count)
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
    let store = base.join("store").canonicalize().expect("store");
    RoutingHost {
        base,
        store,
        host,
        runtime,
        ids,
    }
}

struct StartedRouting {
    routing: Arc<InputRouting>,
    script: Script,
    service: Arc<ControllerService>,
    shutdown: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<()>,
    teardown: PanicTeardown<Box<dyn FnMut()>>,
}

fn start_routing(host: &Arc<Supervisor>, runtime: &Arc<tokio::runtime::Runtime>) -> StartedRouting {
    let routing = InputRouting::new(host.clone());
    let (backend, script) = Synthetic::new();
    let (service, events) = ControllerService::start(move || Ok(backend)).expect("service");
    let service = Arc::new(service);
    let shutdown = Arc::new(AtomicBool::new(false));
    let thread = {
        let (routing, service, shutdown) = (routing.clone(), service.clone(), shutdown.clone());
        std::thread::spawn(move || routing.run(&service, &events, &shutdown))
    };
    let teardown = {
        let shutdown = shutdown.clone();
        let host = host.clone();
        let runtime = runtime.clone();
        PanicTeardown(Box::new(move || {
            shutdown.store(true, std::sync::atomic::Ordering::Release);
            runtime.block_on(host.close());
        }) as Box<dyn FnMut()>)
    };
    StartedRouting {
        routing,
        script,
        service,
        shutdown,
        thread,
        teardown,
    }
}

fn close_routing(mut fx: RoutingFixture) {
    fx.shutdown
        .store(true, std::sync::atomic::Ordering::Release);
    if let Some(thread) = fx.thread.take() {
        thread.join().expect("router thread");
    }
    fx.runtime.block_on(fx.host.close());
    common::remove_dir_if_present(&fx.base);
}

/// Two running sessions and two identical connected-but-unassigned pads.
fn open_two_session_routing() -> RoutingFixture {
    let parts = routing_host(2);
    let started = start_routing(&parts.host, &parts.runtime);
    // Two identical pads stay two connections; neither routes anywhere until assigned.
    pad(&started.script, 0);
    pad(&started.script, 1);
    until("two pads", || {
        started.routing.status()["assignments"]
            .as_object()
            .map(|m| m.len())
            == Some(2)
    });
    let pads: Vec<DeviceId> = started
        .routing
        .controllers()
        .pads
        .iter()
        .map(|p| p.id)
        .collect();
    RoutingFixture {
        base: parts.base,
        store: parts.store,
        host: parts.host,
        runtime: parts.runtime,
        routing: started.routing,
        script: started.script,
        service: started.service,
        shutdown: started.shutdown,
        thread: Some(started.thread),
        ids: parts.ids,
        one: pads[0],
        two: pads[1],
        _teardown: started.teardown,
    }
}

#[test]
fn unassigned_pads_route_nowhere_until_assigned() {
    let fx = open_two_session_routing();
    fx.script.button(0, Button::East, true);
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        buttons(&fx.root(&fx.ids[0])).is_empty() && buttons(&fx.root(&fx.ids[1])).is_empty(),
        "unassigned pad input reached a worker"
    );
    fx.script.button(0, Button::East, false);
    close_routing(fx);
}

#[test]
fn keyboard_and_pad_share_session_a_while_pad_2_holds_b() {
    let fx = open_two_session_routing();
    let (one, two) = (fx.one, fx.two);
    let (a, b) = (fx.ids[0].clone(), fx.ids[1].clone());
    fx.routing
        .assign(one, Some(&a), AssignMode::KeepExisting)
        .expect("assign");
    fx.routing
        .assign(two, Some(&b), AssignMode::KeepExisting)
        .expect("assign");
    // Pad 2 holds B's A button while the keyboard plays session A.
    fx.script.button(1, Button::East, true);
    until("pad 2 on B", || {
        buttons(&fx.root(&b)) == [u64::from(bits::A)]
    });
    fx.routing.keyboard(Some(&a), bits::L);
    fx.script.button(0, Button::South, true);
    until("keyboard and pad 1 on A", || {
        buttons(&fx.root(&a)).last() == Some(&u64::from(bits::L | bits::B))
    });
    // Keyboard focus loss releases L only; pad 1's B stays held.
    fx.routing.keyboard(None, 0);
    until("keyboard released", || {
        buttons(&fx.root(&a)).last() == Some(&u64::from(bits::B))
    });
    // A stick on pad 1 reaches A's circle pad; B never saw any of A's traffic.
    fx.script.axis(0, Axis::LeftX, -1.0);
    until("stick on A", || {
        inputs(&fx.root(&a)).last().map(|(_, c)| c.clone()) == Some(serde_json::json!([-1.0, 0.0]))
    });
    assert_eq!(
        buttons(&fx.root(&b)),
        [u64::from(bits::A)],
        "B saw only its own pad input"
    );
    close_routing(fx);
}

#[test]
fn unplugging_pad_releases_only_its_session() {
    let fx = open_two_session_routing();
    let (one, two) = (fx.one, fx.two);
    let (a, b) = (fx.ids[0].clone(), fx.ids[1].clone());
    fx.routing
        .assign(one, Some(&a), AssignMode::KeepExisting)
        .expect("assign");
    fx.routing
        .assign(two, Some(&b), AssignMode::KeepExisting)
        .expect("assign");
    fx.script.button(1, Button::East, true);
    until("pad 2 on B", || {
        buttons(&fx.root(&b)) == [u64::from(bits::A)]
    });
    fx.script.button(0, Button::South, true);
    until("pad 1 held on A", || {
        buttons(&fx.root(&a)).last() == Some(&u64::from(bits::B))
    });
    // Unplugging pad 2 releases B only; a held keyboard key on A survives it.
    fx.routing.keyboard(Some(&a), bits::R);
    fx.script.disconnect(1);
    until("pad 2 released", || {
        buttons(&fx.root(&b)).last() == Some(&0)
    });
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        buttons(&fx.root(&a)).last(),
        Some(&u64::from(bits::R | bits::B)),
        "A keeps its keyboard and pad holds after pad 2 unplugs"
    );
    fx.routing.keyboard(None, 0);
    close_routing(fx);
}

#[test]
fn reassigning_held_pad_neutralizes_old_session_only() {
    let fx = open_two_session_routing();
    let (one, two) = (fx.one, fx.two);
    let (a, b) = (fx.ids[0].clone(), fx.ids[1].clone());
    fx.routing
        .assign(one, Some(&a), AssignMode::KeepExisting)
        .expect("assign");
    fx.routing
        .assign(two, Some(&b), AssignMode::KeepExisting)
        .expect("assign");
    fx.script.button(1, Button::East, true);
    until("pad 2 on B", || {
        buttons(&fx.root(&b)) == [u64::from(bits::A)]
    });
    fx.script.button(0, Button::South, true);
    fx.script.axis(0, Axis::LeftX, -1.0);
    until("pad 1 held on A", || {
        buttons(&fx.root(&a)).last() == Some(&u64::from(bits::B))
    });
    // Pad 2 unplugged earlier in the journey, freeing B for the reassign.
    fx.script.disconnect(1);
    until("pad 2 released", || {
        buttons(&fx.root(&b)).last() == Some(&0)
    });
    // Reassigning pad 1 to B while it holds B and the stick: A is neutralized, B gets
    // nothing from the old hold.
    let before = buttons(&fx.root(&b)).len();
    fx.routing
        .assign(one, Some(&b), AssignMode::KeepExisting)
        .expect("assign");
    until("A neutral", || {
        inputs(&fx.root(&a)).last() == Some(&(0, serde_json::json!([0.0, 0.0])))
    });
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        buttons(&fx.root(&b)).len(),
        before,
        "held state leaked to B"
    );
    fx.script.button(0, Button::North, true);
    until("fresh press on B", || {
        buttons(&fx.root(&b)).last() == Some(&u64::from(bits::X))
    });
    close_routing(fx);
}

#[test]
fn stalled_worker_a_does_not_block_b_input() {
    let fx = open_two_session_routing();
    let one = fx.one;
    let (a, b) = (fx.ids[0].clone(), fx.ids[1].clone());
    fx.routing
        .assign(one, Some(&b), AssignMode::KeepExisting)
        .expect("assign");
    fx.script.button(0, Button::North, true);
    until("fresh press on B", || {
        buttons(&fx.root(&b)).last() == Some(&u64::from(bits::X))
    });
    // A stalled worker A does not hold up B's input.
    std::fs::write(fx.root(&a).join("mock-stall-ms"), "3000").expect("stall");
    std::thread::sleep(Duration::from_millis(300));
    fx.routing.keyboard(Some(&a), bits::Y);
    let started = Instant::now();
    fx.script.button(0, Button::North, false);
    until("B during A's stall", || {
        buttons(&fx.root(&b)).last() == Some(&0)
    });
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "B input waited on A's stall: {:?}",
        started.elapsed()
    );
    fx.routing.keyboard(None, 0);
    until("A after its stall", || {
        buttons(&fx.root(&a)).last() == Some(&0)
    });
    close_routing(fx);
}

#[test]
fn scenario_ownership_refuses_live_input_until_reset() {
    let fx = open_two_session_routing();
    let one = fx.one;
    let b = fx.ids[1].clone();
    fx.routing
        .assign(one, Some(&b), AssignMode::KeepExisting)
        .expect("assign");
    // Scenario ownership (#48): live input to a scenario-owned worker is refused by the
    // worker and never replayed once control returns.
    fx.host
        .submit_input(&b, InputState::default(), "scenario", Actor::Mcp)
        .expect("scenario");
    // A live state queued before the scenario state is delivered would replace it as the
    // newer owner (#48), so wait until the worker holds the scenario state.
    until("scenario owns B", || {
        std::fs::read_to_string(fx.root(&b).join("inputs.jsonl"))
            .unwrap_or_default()
            .lines()
            .last()
            .and_then(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .is_some_and(|value| value["owner"] == "scenario")
    });
    fx.script.button(0, Button::West, true);
    fx.script.button(0, Button::West, false);
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        !buttons(&fx.root(&b)).contains(&u64::from(bits::Y)),
        "live input under scenario"
    );
    fx.runtime.block_on(async {
        fx.host.pause(&b, Actor::Host).await.expect("pause");
        fx.host.reset(&b, Actor::Host).await.expect("reset");
        fx.host.run(&b, Actor::Host).await.expect("run");
    });
    let after_reset = buttons(&fx.root(&b)).len();
    fx.script.button(0, Button::DpadUp, true);
    until("live after reset", || {
        buttons(&fx.root(&b))[after_reset..] == [u64::from(bits::UP)]
    });
    close_routing(fx);
}

#[test]
fn stopping_session_unassigns_its_pad() {
    let fx = open_two_session_routing();
    let one = fx.one;
    let b = fx.ids[1].clone();
    fx.routing
        .assign(one, Some(&b), AssignMode::KeepExisting)
        .expect("assign");
    // Stopping B unassigns pad 1; its input goes nowhere afterwards.
    fx.runtime
        .block_on(fx.host.stop(&b, Actor::Host))
        .expect("stop");
    until("pad 1 unassigned", || {
        fx.routing.status()["assignments"][one.0.to_string()].is_null()
    });
    close_routing(fx);
}
/// lotus#62 pairing fixture (G3): three running sessions and three
/// connected pads (pro, pad, pad), none assigned yet.
fn pad_model(script: &Script, handle: usize, uuid: &str) {
    script.connect(
        handle,
        DeviceInfo {
            name: format!("Pad {uuid}"),
            model_uuid: uuid.into(),
            vendor_id: None,
            product_id: None,
            mapped: true,
        },
        InputSnapshot::default(),
    );
}

fn open_pairing_fixture() -> (RoutingFixture, Vec<DeviceId>) {
    let parts = routing_host(3);
    let started = start_routing(&parts.host, &parts.runtime);
    pad_model(&started.script, 0, "pro");
    pad_model(&started.script, 1, "pad");
    pad_model(&started.script, 2, "pad");
    until("three pads", || {
        started.routing.controllers().pads.len() == 3
    });
    let pads: Vec<DeviceId> = started
        .routing
        .controllers()
        .pads
        .iter()
        .map(|p| p.id)
        .collect();
    (
        RoutingFixture {
            base: parts.base,
            store: parts.store,
            host: parts.host,
            runtime: parts.runtime,
            routing: started.routing,
            script: started.script,
            service: started.service,
            shutdown: started.shutdown,
            thread: Some(started.thread),
            ids: parts.ids,
            one: pads[0],
            two: pads[1],
            _teardown: started.teardown,
        },
        pads,
    )
}

fn assign_pair(fx: &RoutingFixture, pads: &[DeviceId]) {
    fx.routing
        .assign(pads[0], Some(&fx.ids[0]), AssignMode::KeepExisting)
        .expect("pad 1 to A");
    fx.routing
        .assign(pads[1], Some(&fx.ids[1]), AssignMode::KeepExisting)
        .expect("pad 2 to B");
}

/// lotus#62: two pads paired with two sessions, a third that cannot bypass the policy,
/// reconnect, and session teardown.
#[test]
fn identify_names_the_pressed_connection() {
    let (fx, pads) = open_pairing_fixture();
    // Identify: the next press names its connection.
    fx.routing.identify();
    fx.script.button(2, Button::South, true);
    fx.script.button(2, Button::South, false);
    until("identified", || {
        fx.routing.controllers().identified == Some(pads[2])
    });
    close_routing(fx);
}

#[test]
fn third_pad_cannot_bypass_pairing_policy() {
    let (fx, pads) = open_pairing_fixture();
    assign_pair(&fx, &pads);
    // The third pad is listed but cannot take an occupied session or exceed two pairs.
    assert!(
        fx.routing
            .assign(pads[2], Some(&fx.ids[0]), AssignMode::KeepExisting)
            .unwrap_err()
            .contains("already has"),
        "occupied session refused"
    );
    assert!(
        fx.routing
            .assign(pads[2], Some(&fx.ids[2]), AssignMode::KeepExisting)
            .unwrap_err()
            .contains("already assigned"),
        "third pair refused"
    );
    assert!(
        fx.routing
            .assign(pads[2], Some("gone"), AssignMode::KeepExisting)
            .unwrap_err()
            .contains("not running"),
        "stopped session refused"
    );
    close_routing(fx);
}

#[test]
fn held_pad_and_taps_reach_only_their_own_workers() {
    let (fx, pads) = open_pairing_fixture();
    assign_pair(&fx, &pads);
    // Holding pad 1 while operating pad 2 reaches only the intended workers.
    fx.script.button(0, Button::East, true);
    fx.script.axis(0, Axis::LeftY, 1.0);
    for _ in 0..3 {
        fx.script.button(1, Button::South, true);
        fx.script.button(1, Button::South, false);
    }
    until("B taps", || {
        buttons(&fx.root(&fx.ids[1]))
            .iter()
            .filter(|&&x| x == u64::from(bits::B))
            .count()
            == 3
    });
    until("A held", || {
        inputs(&fx.root(&fx.ids[0])).last()
            == Some(&(u64::from(bits::A), serde_json::json!([0.0, 1.0])))
    });
    assert!(
        buttons(&fx.root(&fx.ids[1]))
            .iter()
            .all(|&x| x & u64::from(bits::A) == 0),
        "B never saw A's held button"
    );
    assert!(
        buttons(&fx.root(&fx.ids[2])).is_empty(),
        "unpaired session C saw nothing"
    );
    close_routing(fx);
}

#[test]
fn disconnect_reconnect_waits_for_choice_and_unique_model_reattaches() {
    let (fx, pads) = open_pairing_fixture();
    assign_pair(&fx, &pads);
    fx.script.button(0, Button::East, true);
    // Unplugging pad 2 releases B only; it reconnects as a new connection and, being the
    // only "pad" model entry while pad 3 ("pad" too) is unassigned, waits for a choice.
    fx.script.button(1, Button::East, true);
    until("B pressed", || {
        buttons(&fx.root(&fx.ids[1])).last() == Some(&u64::from(bits::A))
    });
    fx.script.disconnect(1);
    until("B released", || {
        buttons(&fx.root(&fx.ids[1])).last() == Some(&0)
    });
    assert_eq!(
        inputs(&fx.root(&fx.ids[0])).last().map(|(x, _)| *x),
        Some(u64::from(bits::A)),
        "A keeps its held button through B's unplug"
    );
    pad_model(&fx.script, 1, "pad");
    until("pad 2 back", || fx.routing.controllers().pads.len() == 3);
    std::thread::sleep(Duration::from_millis(100));
    let listed = fx.routing.controllers();
    assert!(
        listed.pads.iter().filter(|p| p.session.is_some()).count() == 1,
        "{listed:?}"
    );
    assert_eq!(listed.remembered.len(), 1, "one remembered assignment");

    // The unique "pro" pad reconnects to A on its own.
    fx.script.button(0, Button::East, false);
    fx.script.disconnect(0);
    until("A released", || {
        buttons(&fx.root(&fx.ids[0])).last() == Some(&0)
    });
    pad_model(&fx.script, 0, "pro");
    let a = fx.ids[0].clone();
    until("pro back on A", || {
        fx.routing
            .controllers()
            .pads
            .iter()
            .any(|p| p.model_uuid == "pro" && p.session.as_deref() == Some(a.as_str()))
    });
    close_routing(fx);
}

#[test]
fn stopping_sessions_unassigns_and_forgets_pads() {
    let (fx, pads) = open_pairing_fixture();
    fx.routing
        .assign(pads[0], Some(&fx.ids[0]), AssignMode::KeepExisting)
        .expect("pad 1 to A");
    // The pro pad drops and uniquely reattaches to A, as in the reconnect scenario.
    fx.script.button(0, Button::East, true);
    fx.script.disconnect(0);
    until("A released", || {
        buttons(&fx.root(&fx.ids[0])).last() == Some(&0)
    });
    pad_model(&fx.script, 0, "pro");
    let a = fx.ids[0].clone();
    until("pro back on A", || {
        fx.routing
            .controllers()
            .pads
            .iter()
            .any(|p| p.model_uuid == "pro" && p.session.as_deref() == Some(a.as_str()))
    });
    // Stopping A unassigns its pad; B's remembered entry lasts until B ends.
    fx.runtime
        .block_on(fx.host.stop(&fx.ids[0].clone(), Actor::Host))
        .expect("stop a");
    until("A forgotten", || {
        fx.routing
            .controllers()
            .pads
            .iter()
            .all(|p| p.session.is_none())
    });
    fx.runtime
        .block_on(fx.host.stop(&fx.ids[1].clone(), Actor::Host))
        .expect("stop b");
    until("B forgotten", || {
        fx.routing.controllers().remembered.is_empty()
    });
    close_routing(fx);
}
/// Latency p95 of one controller from `InputRouting::device_metrics`.
fn routing_p95(routing: &InputRouting, device: DeviceId) -> f64 {
    routing
        .device_metrics()
        .into_iter()
        .find(|m| m.device == device)
        .map_or(f64::NAN, |m| m.latency_p95_ms)
}

/// Router busy time and events received, summed over all controllers.
fn routing_load(routing: &InputRouting) -> (f64, u64) {
    routing
        .device_metrics()
        .iter()
        .fold((0.0, 0), |(busy, n), m| (busy + m.busy_ms, n + m.received))
}

/// Per-phase router cost: busy share of wall time (percent) and µs per event.
fn phase_cost(before: (f64, u64), after: (f64, u64), wall: Duration) -> (f64, f64) {
    let (busy, events) = (after.0 - before.0, after.1 - before.1);
    (
        busy / (wall.as_secs_f64() * 1e3) * 100.0,
        busy * 1e3 / events.max(1) as f64,
    )
}

/// lotus#66 soak state (G3): phase timings and costs measured across
/// the single shared journey.
struct SoakState {
    seconds: u64,
    phase: Duration,
    n: u64,
    baseline: f64,
    two_pads: (f64, f64),
    cost_one: (f64, f64),
    cost_two: (f64, f64),
}

impl SoakState {
    fn new(seconds: u64) -> Self {
        Self {
            seconds,
            phase: Duration::from_secs(seconds / 3),
            n: 0,
            baseline: 0.0,
            two_pads: (0.0, 0.0),
            cost_one: (0.0, 0.0),
            cost_two: (0.0, 0.0),
        }
    }

    fn run_baseline(&mut self, fx: &RoutingFixture) {
        let load = routing_load(&fx.routing);
        soak_run(&fx.script, &[0], self.phase, &mut self.n);
        self.baseline = routing_p95(&fx.routing, fx.one);
        self.cost_one = phase_cost(load, routing_load(&fx.routing), self.phase);
    }

    fn run_two_pads(&mut self, fx: &RoutingFixture) {
        let load_one = routing_load(&fx.routing);
        soak_run(&fx.script, &[0, 1], self.phase, &mut self.n);
        self.two_pads = (
            routing_p95(&fx.routing, fx.one),
            routing_p95(&fx.routing, fx.two),
        );
        self.cost_two = phase_cost(load_one, routing_load(&fx.routing), self.phase);
    }

    fn run_stall(&mut self, fx: &RoutingFixture) {
        let (a, b) = (&fx.ids[0], &fx.ids[1]);
        // The mock removes the marker as it starts delaying A's input reply.
        // Observe that handoff before counting B's progress during the stall.
        let stall = fx.root(a).join("mock-stall-ms");
        std::fs::write(&stall, "2000 input").expect("stall");
        soak_step(&fx.script, 0, self.n);
        self.n += 1;
        until("A entered the input stall", || !stall.exists());
        let b_before = inputs(&fx.root(b)).len();
        soak_run(
            &fx.script,
            &[0, 1],
            Duration::from_millis(1500),
            &mut self.n,
        );
        let b_during = inputs(&fx.root(b)).len();
        assert!(
            b_during > b_before + 100,
            "B advanced {b_before} -> {b_during} during A's stall"
        );
        soak_run(
            &fx.script,
            &[0, 1],
            self.phase.saturating_sub(Duration::from_millis(1600)),
            &mut self.n,
        );
    }

    fn release_all(&self, fx: &RoutingFixture) {
        // Release everything; both workers must end neutral.
        for handle in [0, 1] {
            for button in [Button::South, Button::East, Button::North, Button::West] {
                fx.script.button(handle, button, false);
            }
            fx.script.axis(handle, Axis::LeftX, 0.0);
            fx.script.axis(handle, Axis::LeftY, 0.0);
        }
        fx.routing.keyboard(None, 0);
        let neutral = (0, serde_json::json!([0.0, 0.0]));
        until("A neutral", || {
            inputs(&fx.root(&fx.ids[0])).last() == Some(&neutral)
        });
        until("B neutral", || {
            inputs(&fx.root(&fx.ids[1])).last() == Some(&neutral)
        });
    }

    fn assert_no_crossover(&self, fx: &RoutingFixture) {
        // No crossover: A only ever saw pad 1 and the keyboard, B only pad 2.
        let a_bits = u64::from(bits::A | bits::B | bits::L);
        let b_bits = u64::from(bits::X | bits::Y);
        let x = |c: &serde_json::Value| c[0].as_f64().unwrap_or(0.0);
        let (seen_a, seen_b) = (inputs(&fx.root(&fx.ids[0])), inputs(&fx.root(&fx.ids[1])));
        for (buttons, stick) in &seen_a {
            assert_eq!(buttons & !a_bits, 0, "B's buttons on A: {buttons:#x}");
            assert!(x(stick) <= 0.0, "B's stick on A: {stick}");
        }
        for (buttons, stick) in &seen_b {
            assert_eq!(buttons & !b_bits, 0, "A's buttons on B: {buttons:#x}");
            assert!(x(stick) >= 0.0, "A's stick on B: {stick}");
        }
    }

    fn assert_metrics(&self, fx: &RoutingFixture) {
        let metrics = fx.routing.device_metrics();
        let input_a = fx
            .host
            .session_registry()
            .summary(&fx.ids[0])
            .expect("summary A")
            .telemetry
            .input;
        let input_b = fx
            .host
            .session_registry()
            .summary(&fx.ids[1])
            .expect("summary B")
            .telemetry
            .input;
        eprintln!(
            "soak {}s, {} steps, worker inputs A {} B {}: routing p95 baseline {:.3} ms, two pads {:.3}/{:.3} ms",
            self.seconds,
            self.n,
            inputs(&fx.root(&fx.ids[0])).len(),
            inputs(&fx.root(&fx.ids[1])).len(),
            self.baseline,
            self.two_pads.0,
            self.two_pads.1
        );
        eprintln!(
            "  router busy: one pad {:.2}% ({:.1} us/event), two pads {:.2}% ({:.1} us/event)",
            self.cost_one.0, self.cost_one.1, self.cost_two.0, self.cost_two.1
        );
        for m in &metrics {
            eprintln!("  {m:?}");
        }
        eprintln!("  A input {input_a:?}\n  B input {input_b:?}");
        eprintln!("  service {:?}", fx.service.diagnostics());
        for m in &metrics {
            assert_eq!((m.refused, m.unrouted), (0, 0), "{m:?}");
            assert!(
                m.submitted > 0 && m.latency_p95_ms < 25.0,
                "device metrics within bounds: {m:?}"
            );
        }
        assert!(
            self.two_pads.0 <= self.baseline * 3.0 + 2.0,
            "second pad raised pad 1's p95 from {} to {}",
            self.baseline,
            self.two_pads.0
        );
        // A second pad doubles the events; each one must not get much dearer to route.
        assert!(
            self.cost_two.1 <= self.cost_one.1 * 3.0 + 20.0,
            "per-event routing cost rose from {:.1} to {:.1} us",
            self.cost_one.1,
            self.cost_two.1
        );
        assert_eq!(fx.service.diagnostics().dropped, 0, "device events dropped");
        // The delayed reply must reach A's delivery telemetry, while B stays responsive.
        // Either mailbox can drop edges on a busy host (#48), so totals across the whole
        // run don't identify a stall leaking from one worker to another.
        assert!(
            input_a.latency_max_ms >= 2_000.0,
            "A's stalled reply took only {:.1} ms",
            input_a.latency_max_ms
        );
        assert!(
            input_b.latency_max_ms < 250.0,
            "B waited {:.1} ms during A's stall",
            input_b.latency_max_ms
        );
        assert_eq!(
            (input_a.denied, input_b.denied),
            (0, 0),
            "no ownership refusals on either worker"
        );
    }
}

fn soak_step(script: &Script, handle: usize, n: u64) {
    // Pad 1 owns B/A (South/East) and a left-pointing stick on A; pad 2 owns X/Y
    // (North/West) and a right-pointing stick on B. Each step toggles a button and moves
    // the stick through a diagonal with drift, so most events change the composed state.
    let (buttons, sign) = if handle == 0 {
        ([Button::South, Button::East], -1.0)
    } else {
        ([Button::North, Button::West], 1.0)
    };
    script.button(handle, buttons[(n % 2) as usize], (n / 2).is_multiple_of(2));
    let drift = (n % 17) as f32 / 40.0;
    script.axis(handle, Axis::LeftX, sign * (0.5 + drift));
    script.axis(
        handle,
        Axis::LeftY,
        if n.is_multiple_of(3) { 0.6 } else { -0.6 },
    );
}

fn soak_run(script: &Script, pads: &[usize], length: Duration, n: &mut u64) {
    let started = Instant::now();
    while started.elapsed() < length {
        for &handle in pads {
            soak_step(script, handle, *n);
        }
        *n += 1;
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn open_soak_fixture() -> (RoutingFixture, SoakState) {
    let seconds: u64 = std::env::var("LOTUS_INPUT_SOAK_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(6)
        .max(6);
    let parts = routing_host(2);
    let started = start_routing(&parts.host, &parts.runtime);
    // Identical models, so only the connection tells them apart.
    pad(&started.script, 0);
    pad(&started.script, 1);
    until("two pads", || started.routing.controllers().pads.len() == 2);
    let pads: Vec<DeviceId> = started
        .routing
        .controllers()
        .pads
        .iter()
        .map(|p| p.id)
        .collect();
    let fx = RoutingFixture {
        base: parts.base,
        store: parts.store,
        host: parts.host,
        runtime: parts.runtime,
        routing: started.routing,
        script: started.script,
        service: started.service,
        shutdown: started.shutdown,
        thread: Some(started.thread),
        ids: parts.ids,
        one: pads[0],
        two: pads[1],
        _teardown: started.teardown,
    };
    let a = fx.ids[0].clone();
    let b = fx.ids[1].clone();
    fx.routing
        .assign(fx.one, Some(&a), AssignMode::KeepExisting)
        .expect("assign");
    fx.routing
        .assign(fx.two, Some(&b), AssignMode::KeepExisting)
        .expect("assign");
    fx.routing.keyboard(Some(&a), bits::L);
    (fx, SoakState::new(seconds))
}

/// lotus#66: two pads driving two sessions with rapid independent buttons, diagonals and
/// stick drift, with a keyboard overlapping on A. Phases: pad 1 alone (baseline), both pads,
/// both pads while worker A stalls. Checks: no crossover in either worker's accepted input,
/// B keeps receiving during A's stall, nothing stuck after release, no refusals, no dropped
/// device events, and routing latency thresholds. `LOTUS_INPUT_SOAK_SECS` sets the length
/// (default and minimum 6; the acceptance run uses 60). One journey test (G3): splitting
/// the phases into separate tests would re-run the whole soak per phase.
#[test]
fn two_pads_soak_without_crossover_or_stuck_input() {
    let (fx, mut state) = open_soak_fixture();
    state.run_baseline(&fx);
    state.run_two_pads(&fx);
    state.run_stall(&fx);
    state.release_all(&fx);
    state.assert_no_crossover(&fx);
    state.assert_metrics(&fx);
    close_routing(fx);
}
/// lotus#63: a secondary's runtime layout override changes what its controller and keyboard
/// mean in the worker, without touching a sibling, and a remap while held never sticks.
#[test]
fn runtime_layout_override_reaches_routing() {
    let base = std::env::temp_dir().join(format!("lotus-layout-{}", SessionUuid::generate()));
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
    let (a, b) = (ids[0].as_str(), ids[1].as_str());
    let store = base.join("store").canonicalize().expect("store");
    let root = |id: &str| store.join("scratch").join(id);

    let routing = InputRouting::new(host.clone());
    let (backend, script) = Synthetic::new();
    let (service, events) = ControllerService::start(move || Ok(backend)).expect("service");
    let service = Arc::new(service);
    let shutdown = Arc::new(AtomicBool::new(false));
    let thread = {
        let (routing, service, shutdown) = (routing.clone(), service.clone(), shutdown.clone());
        std::thread::spawn(move || routing.run(&service, &events, &shutdown))
    };
    let _teardown = PanicTeardown(|| {
        shutdown.store(true, std::sync::atomic::Ordering::Release);
        runtime.block_on(host.close());
    });
    pad(&script, 0);
    until("pad", || routing.controllers().pads.len() == 1);
    let one = routing.controllers().pads[0].id;
    routing
        .assign(one, Some(a), AssignMode::KeepExisting)
        .expect("assign");
    let last = |id: &str| buttons(&root(id)).last().copied();

    // Builtin layout: South is 3DS B.
    script.button(0, Button::South, true);
    until("B on A", || last(a) == Some(u64::from(bits::B)));

    // While South is held, A's layout makes South mean A: B is released at once and A
    // only comes with a fresh press.
    let set = |key: &str, value: serde_json::Value| {
        runtime
            .block_on(host.settings_service().set_setting(
                &SettingsTarget::Session { session: a.into() },
                key,
                Some(value),
                Actor::Host,
                host.session_registry(),
            ))
            .expect(key);
    };
    set(
        "lotus.input.bind.a",
        serde_json::json!([{"device": "button", "button": "south"}, {"device": "keyboard", "key": "p"}]),
    );
    set("lotus.input.bind.b", serde_json::json!([]));
    until("released by the remap", || last(a) == Some(0));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(last(a), Some(0), "still held: nothing new pressed");
    script.button(0, Button::South, false);
    script.button(0, Button::South, true);
    until("A on A", || last(a) == Some(u64::from(bits::A)));
    script.button(0, Button::South, false);
    until("A released", || last(a) == Some(0));

    // The keyboard follows the target's layout: P is A on A, nothing on B.
    let held = |keys: &[&str]| keys.iter().map(|k| k.to_string()).collect();
    routing.keyboard_keys(Some(a), held(&["p"]));
    until("P on A", || last(a) == Some(u64::from(bits::A)));
    routing.keyboard_keys(Some(a), held(&[]));
    until("P released", || last(a) == Some(0));
    let before = buttons(&root(b)).len();
    routing.keyboard_keys(Some(b), held(&["p"]));
    routing.keyboard_keys(Some(b), held(&["z"]));
    until("Z on B", || last(b) == Some(u64::from(bits::A)));
    assert!(
        buttons(&root(b))[before..]
            .iter()
            .all(|b| *b == 0 || *b == u64::from(bits::A)),
        "B never saw A's layout"
    );
    routing.keyboard_keys(None, held(&[]));
    let status = routing.status();
    assert_eq!(status["layouts"][a]["preset"], "default");
    assert!(status["layouts"][a]["unbound"]
        .as_array()
        .unwrap()
        .contains(&serde_json::json!("b")));

    shutdown.store(true, std::sync::atomic::Ordering::Release);
    thread.join().expect("router thread");
    runtime.block_on(host.close());
    common::remove_dir_if_present(&base);
}

/// lotus#111: a stopped session loses its pad within a bounded time even while another
/// pad streams events faster than the maintenance period, so the receiver never times out.
/// Stops the feeder and the router even if an assertion fails.
struct StreamStop {
    streaming: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
}

impl Drop for StreamStop {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering::Release;
        self.streaming.store(false, Release);
        self.shutdown.store(true, Release);
    }
}

#[test]
fn a_stopped_session_is_forgotten_under_a_steady_event_stream() {
    let base = std::env::temp_dir().join(format!("lotus-stream-{}", SessionUuid::generate()));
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
    let (a, b) = (ids[0].as_str(), ids[1].as_str());
    let store = base.join("store").canonicalize().expect("store");
    let root = |id: &str| store.join("scratch").join(id);

    let routing = InputRouting::new(host.clone());
    let (backend, script) = Synthetic::new();
    let script = Arc::new(script);
    let (service, events) = ControllerService::start(move || Ok(backend)).expect("service");
    let service = Arc::new(service);
    let shutdown = Arc::new(AtomicBool::new(false));
    let thread = {
        let (routing, service, shutdown) = (routing.clone(), service.clone(), shutdown.clone());
        std::thread::spawn(move || routing.run(&service, &events, &shutdown))
    };
    let _teardown = PanicTeardown(|| {
        shutdown.store(true, std::sync::atomic::Ordering::Release);
        runtime.block_on(host.close());
    });
    pad(&script, 0);
    pad(&script, 1);
    until("two pads", || routing.controllers().pads.len() == 2);
    let devices: Vec<DeviceId> = service.devices().iter().map(|d| d.id).collect();
    let (one, two) = (devices[0], devices[1]);
    routing
        .assign(one, Some(a), AssignMode::KeepExisting)
        .expect("pad 1 to A");
    routing
        .assign(two, Some(b), AssignMode::KeepExisting)
        .expect("pad 2 to B");

    // Pad 2 moves every 5 ms, well inside the 250 ms maintenance period.
    let streaming = Arc::new(AtomicBool::new(true));
    let feeder = {
        let (script, streaming) = (script.clone(), streaming.clone());
        std::thread::spawn(move || {
            let mut value = 1.0;
            while streaming.load(std::sync::atomic::Ordering::Acquire) {
                script.axis(1, Axis::LeftX, value);
                value = -value;
                std::thread::sleep(Duration::from_millis(5));
            }
        })
    };
    let stop = StreamStop {
        streaming: streaming.clone(),
        shutdown: shutdown.clone(),
    };
    let before = inputs(&root(b)).len();
    until("B receives the stream", || {
        inputs(&root(b)).len() > before + 10
    });
    runtime.block_on(host.stop(a, Actor::Host)).expect("stop a");
    let stopped = Instant::now();
    until("pad 1 unassigned", || {
        routing.status()["assignments"][one.0.to_string()].is_null()
    });
    let forgotten = stopped.elapsed();
    assert!(
        forgotten < Duration::from_secs(1),
        "pad 1 kept A for {forgotten:?}"
    );
    assert!(
        routing
            .controllers()
            .remembered
            .iter()
            .all(|entry| entry.session != a),
        "A still remembered"
    );
    let streamed = inputs(&root(b)).len();
    until("B still receives the stream", || {
        inputs(&root(b)).len() > streamed + 10
    });
    assert_eq!(
        routing.status()["assignments"][two.0.to_string()],
        serde_json::json!(b),
        "pad 2 moved"
    );

    drop(stop);
    feeder.join().expect("feeder");
    thread.join().expect("router thread");
    runtime.block_on(host.close());
    common::remove_dir_if_present(&base);
}

/// lotus#110: a reorder `tile` carries keyboard focus with its session, end to end: the
/// workspace's focused session is where the window sends keys, and the guest sees them.
#[test]
fn keyboard_follows_the_focused_session_through_a_reorder() {
    use lotus_session::workspace::{Operation, Viewport};
    let base = std::env::temp_dir().join(format!("lotus-reorder-{}", SessionUuid::generate()));
    std::fs::create_dir_all(&base).expect("base");
    let content = base.join("demo.3dsx");
    std::fs::write(&content, b"3DSX").expect("content");
    let mut config = HostConfig::new(mock_worker(), base.join("store"));
    config.allow_control = true;
    config.assets = BTreeMap::from([("demo".into(), content)]);
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let host = Arc::new(Supervisor::new(config).expect("host"));
    host.workspace_authority()
        .enable_workspace(Default::default());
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
    let (a, b) = (ids[0].as_str(), ids[1].as_str());
    let store = base.join("store").canonicalize().expect("store");
    let root = |id: &str| store.join("scratch").join(id);
    let routing = InputRouting::new(host.clone());
    let apply = |operation: Operation| {
        host.workspace_authority()
            .update_workspace(
                &operation,
                None,
                Actor::Mcp,
                host.session_registry(),
                host.config().allows_control(),
            )
            .expect("workspace")
    };
    let tile = |first: &str, second: &str| Operation::Tile {
        first: first.into(),
        second: second.into(),
        axis: None,
        ratio: None,
        screens: None,
    };
    apply(tile(a, b));
    apply(Operation::FocusViewport {
        viewport: Viewport::First,
    });
    let snapshot = apply(tile(b, a));
    assert_eq!(snapshot.focused_session(), Some(a));

    let (before_a, before_b) = (buttons(&root(a)).len(), buttons(&root(b)).len());
    routing.keyboard_keys(snapshot.focused_session(), ["z".to_string()].into());
    until("Z presses A on A", || {
        buttons(&root(a))[before_a..].contains(&u64::from(bits::A))
    });
    routing.keyboard_keys(snapshot.focused_session(), Default::default());
    until("Z released on A", || buttons(&root(a)).last() == Some(&0));
    assert!(
        !buttons(&root(b))[before_b..].contains(&u64::from(bits::A)),
        "the key reached B"
    );

    runtime.block_on(host.close());
    common::remove_dir_if_present(&base);
}

/// A key held while keyboard focus moves must be released to the worker that
/// accepted the press, and the new target stays neutral until a fresh press.
/// The trace shows both halves: A returns to zero, B never reports the key.
#[test]
fn moving_keyboard_focus_releases_the_key_to_the_worker_that_received_it() {
    let base = std::env::temp_dir().join(format!("lotus-route-move-{}", SessionUuid::generate()));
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
    let (a, b) = (ids[0].as_str(), ids[1].as_str());
    let store = base.join("store").canonicalize().expect("store");
    let root = |id: &str| store.join("scratch").join(id);
    let routing = InputRouting::new(host.clone());

    routing.keyboard_keys(Some(a), ["z".to_string()].into());
    until("Z presses A", || {
        buttons(&root(a)).last() == Some(&u64::from(bits::A))
    });
    // Focus moves while Z is still down. The press must not follow it, and A
    // must see the release.
    routing.keyboard_keys(Some(b), ["z".to_string()].into());
    until("A released", || buttons(&root(a)).last() == Some(&0));
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        !buttons(&root(b))
            .iter()
            .any(|state| state & u64::from(bits::A) != 0),
        "the held key followed the keyboard target into B"
    );
    routing.keyboard_keys(Some(b), Default::default());

    runtime.block_on(host.close());
    common::remove_dir_if_present(&base);
}
