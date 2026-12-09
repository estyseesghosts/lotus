//! Per-session gauges computed from worker status replies.
//!
//! Every rate is guest frames or samples per **host** second, measured by the
//! supervisor between status replies. Speed compares that rate with Azahar's
//! `SCREEN_REFRESH_RATE` (`core/core_timing.h:42`). These are host-observed
//! throughput figures, never guest tick or hardware cycle measurements.
use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lotus_protocol::debug::GpuCapture;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::SessionState;

/// `BASE_CLOCK_RATE_ARM11 / 4481136` from Azahar `core/core_timing.h`.
pub const GUEST_REFRESH_HZ: f64 = 268_111_856.0 / 4_481_136.0;
/// Rate samples kept for sparklines.
pub const HISTORY: usize = 120;
/// Minimum host interval for one rate sample.
const WINDOW: Duration = Duration::from_millis(500);

/// Who last issued a mutating command to a session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Actor {
    /// The supervisor or a host-side service.
    #[default]
    Host,
    /// The desktop window.
    Desktop,
    /// An MCP client.
    Mcp,
}

/// Acknowledged GPU capture settings from a native `gpu_configure` reply.
/// Current activity is reported separately by `gpu_draws`.
#[derive(Debug, Clone, Deserialize)]
pub struct AcceptedGpuCapture {
    /// Worker epoch the settings were acknowledged in.
    pub epoch: u64,
    /// Whether capture is on.
    pub enabled: bool,
    /// What to capture.
    pub capture: GpuCapture,
    /// Event IDs that stop the capture.
    pub stop_events: Vec<u32>,
    /// First and last draw to keep, when limited.
    pub draw_range: Option<[u64; 2]>,
    /// Cap on captured draws.
    pub max_draws: u32,
    /// Whether draw resources are copied, not only headers.
    pub resources: bool,
}

/// Latest gauges for one session; cheap to clone for UI and MCP readers.
#[derive(Debug, Clone, Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "counters of independent events"
)]
pub struct Telemetry {
    /// Current lifecycle state.
    pub state: SessionState,
    /// Whether the supervisor keeps re-issuing bounded runs.
    pub playing: bool,
    /// Another command held the session at the last poll.
    pub busy: bool,
    /// Guest frames completed.
    pub frames: u64,
    /// Content epoch; changes on load or reset.
    pub epoch: u64,
    /// Guest frames per host second.
    pub fps: f64,
    /// `fps / GUEST_REFRESH_HZ`, 1.0 is full speed.
    pub speed: f64,
    /// Recent frames-per-second samples for a sparkline.
    pub fps_history: VecDeque<f32>,
    /// Stereo samples per host second submitted by the guest DSP.
    pub audio_rate: f64,
    /// Stereo samples the guest DSP could not submit.
    pub audio_dropped: u64,
    /// Who owns live input: a client name, or empty.
    pub input_owner: String,
    /// Guest button bits held at the last poll.
    pub buttons: u32,
    /// Whether the pointer is touching the bottom screen.
    pub touch_down: bool,
    /// Last error shown to the person; empty while healthy.
    pub last_error: String,
    /// Why the worker connection failed: `cause` (crate::failure::Cause), path-free
    /// `summary`, `renderer` (known renderer failure). Null while healthy.
    pub failure: Option<Value>,
    /// Last decoded stop from a worker status reply.
    #[serde(skip)]
    pub stop_reason: Option<&'static str>,
    /// Worker backend, for example `CITnLO`.
    pub backend_name: String,
    /// Negotiated worker features, shared cheaply with in-process frontends.
    #[serde(skip)]
    pub worker_features: Arc<BTreeSet<String>>,
    /// Acknowledged capture settings, shared with the UI.
    #[serde(skip)]
    pub gpu_capture: Option<Arc<AcceptedGpuCapture>>,
    /// A connection other than the desktop owns the debugger mutation lease.
    #[serde(skip)]
    pub desktop_debug_lease_blocked: bool,
    /// Effective renderer: `software`, `opengl`, `vulkan`, or empty before the profile is read.
    pub renderer: String,
    /// Why a session that preferred Vulkan runs on software; empty otherwise.
    pub renderer_fallback: String,
    /// Worker process ID while it runs.
    pub pid: Option<u32>,
    /// Worker private working set, when the host reports it.
    pub memory_bytes: Option<u64>,
    /// Host milliseconds since the worker started.
    pub uptime_ms: u64,
    /// Host time from creation start to a running worker with content loaded.
    pub startup_ms: f64,
    /// `seeded`, `cold` (no seed yet), `kept` (root already had caches) or `off`.
    pub shader_seed: String,
    /// Who issued the last mutating command.
    pub last_actor: Actor,
    /// What that command was.
    pub last_operation: String,
    /// This session's own supervision task ([`crate::supervisor`]).
    pub supervision: SupervisionMetrics,
    /// This session's live-input mailbox.
    pub input: InputMetrics,
    /// This session's live preview.
    pub preview: PreviewMetrics,
    /// Last policy decision about this session: a refusal or a wait for a budget, with the
    /// reason (`crate::policy`). Empty when nothing was limited.
    pub policy_note: String,
    /// Worker `status.transport`: reply/notification writer queue and loss counters (lotus#26).
    pub transport: Option<Value>,
    /// CITnLO `status.events`: subscribed and kept event categories, latest sequence, losses.
    pub events: Option<Value>,
    /// Worker GPU budget sample and live allocation counters. Null without a Vulkan renderer.
    pub gpu_memory: Option<Value>,
    #[serde(skip)]
    gpu_memory_expires_at: Option<Instant>,
    #[serde(skip)]
    started: Instant,
    #[serde(skip)]
    window: Option<RateWindow>,
}

/// The sampling window for event rates.
#[derive(Debug, Clone, Copy)]
struct RateWindow {
    started: Instant,
    frames: u64,
    samples: u64,
}

impl Telemetry {
    /// Fresh telemetry for a just-spawned worker.
    pub(crate) fn for_session(
        native: &crate::native_session::NativeSession,
        loaded: Option<&Value>,
        launch: Instant,
        actor: Actor,
        shader_state: &'static str,
    ) -> Self {
        let mut telemetry = Self::new();
        if let Some(status) = loaded {
            telemetry.observe(status, native.state(), native.epoch(), Instant::now());
        }
        telemetry.state = native.state();
        telemetry.epoch = native.epoch();
        telemetry.backend_name = crate::native_session::backend_name(native).to_owned();
        telemetry.pid = native.pid();
        telemetry.worker_features = Arc::new(native.features().clone());
        telemetry.startup_ms = launch.elapsed().as_secs_f64() * 1e3;
        telemetry.shader_seed = shader_state.to_string();
        telemetry.record(actor, "create");
        telemetry
    }

    /// Empty telemetry in the idle state.
    #[must_use]
    #[expect(
        clippy::new_without_default,
        reason = "new() is the only constructor; a Default impl would just forward to it"
    )]
    pub fn new() -> Self {
        Self {
            state: SessionState::Idle,
            playing: false,
            busy: false,
            frames: 0,
            epoch: 0,
            fps: 0.0,
            speed: 0.0,
            fps_history: VecDeque::with_capacity(HISTORY),
            audio_rate: 0.0,
            audio_dropped: 0,
            input_owner: String::new(),
            buttons: 0,
            touch_down: false,
            last_error: String::new(),
            failure: None,
            stop_reason: None,
            backend_name: String::new(),
            worker_features: Arc::default(),
            gpu_capture: None,
            desktop_debug_lease_blocked: false,
            renderer: String::new(),
            renderer_fallback: String::new(),
            pid: None,
            memory_bytes: None,
            uptime_ms: 0,
            startup_ms: 0.0,
            shader_seed: String::new(),
            last_actor: Actor::Host,
            last_operation: String::new(),
            supervision: SupervisionMetrics::default(),
            input: InputMetrics::default(),
            preview: PreviewMetrics::default(),
            policy_note: String::new(),
            transport: None,
            events: None,
            gpu_memory: None,
            gpu_memory_expires_at: None,
            started: Instant::now(),
            window: None,
        }
    }

    /// Loaded Vulkan sessions require a budget sample, including when their reply omits it.
    pub(crate) fn gpu_memory_for_admission(&self, now: Instant) -> Option<(Option<&Value>, bool)> {
        let loaded_vulkan = self.renderer == "vulkan"
            && matches!(self.state, SessionState::Paused | SessionState::Running);
        let gpu = self.gpu_memory.as_ref();
        (self.state.is_active() && (loaded_vulkan || gpu.is_some())).then_some((
            gpu,
            self.gpu_memory_expires_at
                .is_some_and(|expires| now < expires),
        ))
    }

    /// Fold one status reply taken at `now`.
    pub fn observe(&mut self, status: &Value, state: SessionState, epoch: u64, now: Instant) {
        let frames = status["frames"].as_u64().unwrap_or(0);
        let samples = status["audio_samples"].as_u64().unwrap_or(0);
        self.state = state;
        self.busy = false;
        self.epoch = epoch;
        self.stop_reason = stop_reason(status);
        self.audio_dropped = status["audio_dropped"].as_u64().unwrap_or(0);
        self.transport = status.get("transport").cloned();
        self.events = status.get("events").cloned();
        self.observe_gpu_memory(status, now);
        self.observe_input(status);
        self.observe_renderer(status);
        self.uptime_ms = u64::try_from(now.duration_since(self.started).as_millis()).unwrap_or(0);
        self.frames = frames;
        self.observe_window(frames, samples, now);
        if state != SessionState::Running && !self.playing {
            self.fps = 0.0;
            self.speed = 0.0;
            self.audio_rate = 0.0;
        }
    }

    /// GPU memory stays usable until the worker sample's TTL runs out; repeated
    /// replies for one sample cannot extend it.
    fn observe_gpu_memory(&mut self, status: &Value, now: Instant) {
        let gpu_memory = status.get("gpu_memory").filter(|v| v.is_object());
        let mut expires_at = gpu_memory.and_then(|gpu| {
            const HOST_TTL_MS: u64 = 1_000;
            let (age, ttl) = match gpu.get("sample_state") {
                // Legacy workers query synchronously for each status reply.
                None => (0, HOST_TTL_MS),
                Some(state) if state == "fresh" => (
                    gpu["sample_age_ms"].as_u64()?,
                    gpu["sample_ttl_ms"].as_u64()?.min(HOST_TTL_MS),
                ),
                _ => return None,
            };
            (age < ttl).then(|| now + Duration::from_millis(ttl - age))
        });
        if let (Some(previous), Some(current)) = (&self.gpu_memory, gpu_memory) {
            let sequence = current["sample_sequence"].as_u64();
            if sequence.is_some() && sequence == previous["sample_sequence"].as_u64() {
                // Repeated replies for one worker sample cannot extend its deadline.
                expires_at = expires_at
                    .zip(self.gpu_memory_expires_at)
                    .map(|(a, b)| a.min(b));
            }
        }
        self.gpu_memory_expires_at = expires_at;
        self.gpu_memory = gpu_memory.cloned();
    }

    fn observe_input(&mut self, status: &Value) {
        self.input_owner = status["input_owner"].as_str().unwrap_or("").to_string();
        self.buttons = status["buttons"]
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .unwrap_or(0);
        self.touch_down = status["touch_down"].as_bool().unwrap_or(false);
        self.last_error = status["last_error"].as_str().unwrap_or("").to_string();
    }

    fn observe_renderer(&mut self, status: &Value) {
        if let Some(name) = status["backend_name"].as_str() {
            self.backend_name = name.to_string();
        }
        // Settings::GraphicsAPI (common/settings.h): Software 0, OpenGL 1, Vulkan 2.
        self.renderer = match status["renderer"].as_i64() {
            Some(0) => "software",
            Some(1) => "opengl",
            Some(2) => "vulkan",
            _ => "",
        }
        .to_string();
        self.renderer_fallback = status["renderer_fallback"]
            .as_str()
            .unwrap_or("")
            .to_string();
    }

    /// Recompute FPS, speed and audio rate once per window; a frame counter that
    /// went backwards means the worker loaded or reset and the window restarts.
    fn observe_window(&mut self, frames: u64, samples: u64, now: Instant) {
        match self.window.as_mut() {
            Some(RateWindow {
                frames: start_frames,
                samples: start_samples,
                ..
            }) if frames < *start_frames || samples < *start_samples => {
                self.window = Some(RateWindow {
                    started: now,
                    frames,
                    samples,
                });
            }
            Some(RateWindow {
                started,
                frames: start_frames,
                samples: start_samples,
            }) if now.duration_since(*started) >= WINDOW => {
                let seconds = now.duration_since(*started).as_secs_f64();
                self.fps = (frames - *start_frames) as f64 / seconds;
                self.speed = self.fps / GUEST_REFRESH_HZ;
                self.audio_rate = (samples - *start_samples) as f64 / seconds;
                if self.fps_history.len() == HISTORY {
                    self.fps_history.pop_front();
                }
                self.fps_history.push_back(self.fps as f32);
                self.window = Some(RateWindow {
                    started: now,
                    frames,
                    samples,
                });
            }
            Some(_) => {}
            None => {
                self.window = Some(RateWindow {
                    started: now,
                    frames,
                    samples,
                })
            }
        }
    }

    /// Record a mutating command for "who is driving this session" displays.
    pub fn record(&mut self, actor: Actor, operation: &str) {
        self.last_actor = actor;
        self.last_operation = operation.to_string();
    }
}

/// The worker's stop reason, limited to the ones the UI names.
fn stop_reason(status: &Value) -> Option<&'static str> {
    match status["stop"]["reason"].as_str() {
        Some("frame") => Some("frame"),
        Some("manual") => Some("manual"),
        Some("breakpoint") => Some("breakpoint"),
        Some("watchpoint") => Some("watchpoint"),
        Some("exception") => Some("exception"),
        _ => None,
    }
}

/// Host-side counters of one session's supervision loop. Times are host milliseconds.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SupervisionMetrics {
    /// Status exchanges completed by the loop.
    pub polls: u64,
    /// Polls skipped because a command held the session.
    pub busy_polls: u64,
    /// Polls that started more than one period after they were due.
    pub late_polls: u64,
    /// How long after its due time the latest poll started.
    pub lateness_ms: f64,
    /// Worst poll lateness seen.
    pub lateness_max_ms: f64,
    /// Duration of the latest status exchange.
    pub status_ms: f64,
    /// Longest status exchange seen.
    pub status_max_ms: f64,
    /// Status exchanges that failed.
    pub status_failures: u64,
    /// Bounded runs re-issued after a `frame` stop or host deadline.
    pub continuations: u64,
}

impl SupervisionMetrics {
    /// Fold one completed poll that was due at `due` and started at `started`.
    pub fn poll(&mut self, due: Instant, started: Instant, status: Duration, period: Duration) {
        let late = started.saturating_duration_since(due);
        self.polls += 1;
        self.lateness_ms = late.as_secs_f64() * 1e3;
        self.lateness_max_ms = self.lateness_max_ms.max(self.lateness_ms);
        if late > period {
            self.late_polls += 1;
        }
        self.status_ms = status.as_secs_f64() * 1e3;
        self.status_max_ms = self.status_max_ms.max(self.status_ms);
    }
}

/// Live preview of one session (lotus#25): host-side counts plus the worker's own counters.
#[derive(Debug, Clone, Default, Serialize)]
pub struct PreviewMetrics {
    /// Preview requests made.
    pub requests: u64,
    /// Requests that returned pixels not shown before.
    pub new_frames: u64,
    /// Requests answered with the previous slot, or with nothing yet in a new epoch.
    pub reused: u64,
    /// Guest frames between the current frame and the one shown, at the last request.
    pub age_frames: u64,
    /// Worst frame age seen.
    pub age_max_frames: u64,
    /// Explicit captures (always synchronous and exact).
    pub captures: u64,
    /// The last request showed a new frame.
    pub fresh: bool,
    /// Worker-side counters (readbacks, skipped submissions, GPU waits, copied bytes).
    pub worker: Option<crate::preview_ring::WorkerPreviewStats>,
}

impl PreviewMetrics {
    /// Fold one preview reply into the counters.
    pub fn observe(&mut self, reply: &crate::preview_ring::PreviewReply) {
        self.requests += 1;
        self.fresh = reply.new_frame && !reply.frames.is_empty();
        if self.fresh {
            self.new_frames += 1;
        } else {
            self.reused += 1;
        }
        if !reply.frames.is_empty() {
            self.age_frames = reply.current_frame.saturating_sub(reply.frame);
            self.age_max_frames = self.age_max_frames.max(self.age_frames);
        }
        if reply.stats.is_some() {
            self.worker.clone_from(&reply.stats);
        }
    }
}

/// Delivery counters of one session's live-input mailbox. Latency is host time from
/// submission to the worker's reply, including the wait for the session.
#[derive(Debug, Clone, Default, Serialize)]
pub struct InputMetrics {
    /// States submitted to the mailbox.
    pub submitted: u64,
    /// States delivered to the worker.
    pub delivered: u64,
    /// States replaced by a newer one before delivery.
    pub coalesced: u64,
    /// States kept queued because replacing them would lose a press.
    pub edges_kept: u64,
    /// Presses lost because the mailbox was full.
    pub edges_dropped: u64,
    /// Pending states discarded by stop, load, reset, direct input or an owner change.
    pub cancelled: u64,
    /// Submitted states whose owner differs from the previous queued, in-flight or
    /// delivered state's owner.
    pub owner_handoffs: u64,
    /// Deliveries that failed.
    pub failed: u64,
    /// Failed deliveries refused for ownership (a `scenario` owner on the worker or another
    /// client's debug lease); included in `failed` (lotus#66).
    pub denied: u64,
    /// States queued now.
    pub pending: usize,
    /// Queue age of the latest delivered state when its exchange started.
    pub queue_age_ms: f64,
    /// 95th percentile exchange latency over the recent window.
    pub latency_p95_ms: f64,
    /// Worst exchange latency seen.
    pub latency_max_ms: f64,
    #[serde(skip)]
    latencies: VecDeque<f32>,
}

/// Deliveries kept for the p95.
const LATENCY_WINDOW: usize = 64;

impl InputMetrics {
    /// Fold one delivered exchange and its latency.
    pub fn delivered(&mut self, queue_age: Duration, latency: Duration) {
        self.delivered += 1;
        self.queue_age_ms = queue_age.as_secs_f64() * 1e3;
        let latency = latency.as_secs_f64() * 1e3;
        self.latency_max_ms = self.latency_max_ms.max(latency);
        if self.latencies.len() == LATENCY_WINDOW {
            self.latencies.pop_front();
        }
        self.latencies.push_back(latency as f32);
        let mut sorted: Vec<f32> = self.latencies.iter().copied().collect();
        sorted.sort_by(f32::total_cmp);
        // Nearest-rank p95.
        let rank = (sorted.len() * 95).div_ceil(100).max(1) - 1;
        self.latency_p95_ms = f64::from(sorted[rank]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(frames: u64, samples: u64) -> Value {
        serde_json::json!({"frames": frames, "audio_samples": samples, "input_owner": "live"})
    }

    #[test]
    fn gpu_sample_expires_without_a_new_worker_sequence() {
        let start = Instant::now();
        let mut telemetry = Telemetry::new();
        let mut status = serde_json::json!({"renderer": 2, "gpu_memory": {
            "sample_state": "fresh", "sample_age_ms": 750, "sample_ttl_ms": 1000,
            "sample_sequence": 1
        }});
        telemetry.observe(&status, SessionState::Paused, 1, start);
        let fresh = |telemetry: &Telemetry, ms| {
            telemetry
                .gpu_memory_for_admission(start + Duration::from_millis(ms))
                .unwrap()
                .1
        };
        assert!(fresh(&telemetry, 249));
        assert!(!fresh(&telemetry, 250));
        telemetry.observe(
            &status,
            SessionState::Paused,
            1,
            start + Duration::from_millis(310),
        );
        assert!(!fresh(&telemetry, 310));

        status["gpu_memory"]["sample_sequence"] = 2.into();
        telemetry.observe(
            &status,
            SessionState::Paused,
            1,
            start + Duration::from_millis(400),
        );
        assert!(fresh(&telemetry, 400));

        status["gpu_memory"] = Value::Null;
        telemetry.observe(
            &status,
            SessionState::Paused,
            1,
            start + Duration::from_millis(500),
        );
        assert_eq!(
            telemetry.gpu_memory_for_admission(start),
            Some((None, false))
        );
    }

    #[test]
    fn rates_use_host_windows_and_restart_after_reset() {
        let mut telemetry = Telemetry::new();
        let start = Instant::now();
        telemetry.observe(&status(0, 0), SessionState::Running, 2, start);
        assert_eq!(telemetry.fps, 0.0, "one sample cannot define a rate");
        telemetry.observe(
            &status(60, 32_768),
            SessionState::Running,
            2,
            start + Duration::from_secs(1),
        );
        assert!((telemetry.fps - 60.0).abs() < 1e-9);
        assert!((telemetry.speed - 60.0 / GUEST_REFRESH_HZ).abs() < 1e-9);
        assert!((telemetry.audio_rate - 32_768.0).abs() < 1e-9);
        assert_eq!(telemetry.fps_history.len(), 1);

        telemetry.observe(
            &status(0, 0),
            SessionState::Running,
            3,
            start + Duration::from_secs(2),
        );
        telemetry.observe(
            &status(30, 0),
            SessionState::Running,
            3,
            start + Duration::from_secs(3),
        );
        assert!((telemetry.fps - 30.0).abs() < 1e-9, "no negative rate");
    }

    #[test]
    fn guest_refresh_matches_azahar_constant() {
        assert!((GUEST_REFRESH_HZ - 59.8312).abs() < 1e-4);
    }

    #[test]
    fn paused_sessions_report_no_throughput() {
        let mut telemetry = Telemetry::new();
        let start = Instant::now();
        telemetry.observe(&status(0, 0), SessionState::Running, 1, start);
        telemetry.observe(
            &status(60, 0),
            SessionState::Paused,
            1,
            start + Duration::from_secs(1),
        );
        assert_eq!(telemetry.fps, 0.0);
    }
}
