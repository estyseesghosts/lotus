//! One scenario run: the frame loop, its captures and the final report fields.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

use lotus_protocol::debug::DebugCommand;
use lotus_session::native_session::{InputState, NativeSession};

use crate::assertions::{self, AssertionResult, EventFilter, EventLedger, Observations, Outcome};
use crate::execution::{
    apply_input, arm_coverage, capture_screens, configure_events, drain, event_filters,
    finish_movie, prepare, read_values, region_hashes, Checkpoint, RunReport,
};
use crate::{InputEvent, Scenario};

/// Everything a run needs that is resolved before the worker starts.
pub(super) struct RunInputs<'a> {
    pub(super) scenario: &'a Scenario,
    pub(super) scenario_directory: &'a Path,
    pub(super) output: &'a Path,
    pub(super) content: PathBuf,
    pub(super) content_hash: String,
    pub(super) executable_hash: String,
    pub(super) playing: bool,
    pub(super) started: Instant,
}

/// Load, run and stop one scenario, returning its report.
pub(super) async fn run_session(
    session: &mut NativeSession,
    inputs: RunInputs<'_>,
) -> io::Result<RunReport> {
    let RunInputs {
        scenario,
        scenario_directory,
        output,
        content,
        content_hash,
        executable_hash,
        playing,
        started,
    } = inputs;
    prepare(session, scenario, scenario_directory).await?;
    let mut state = RunState::start(session, scenario).await?;
    session.load(&content).await?;
    if state.trace {
        // SVC and IPC events are only built while tracing (`debug.h` category note).
        session
            .debug(&DebugCommand::Trace { enabled: true })
            .await?;
    }
    let coverage = arm_coverage(session, scenario).await?;
    if !playing {
        session.input(InputState::default(), "scenario").await?;
    }
    state.frames(session, scenario, output).await?;
    let results = state.results(session, scenario, &coverage).await?;
    let movie = match &scenario.movie {
        Some(movie) => Some(finish_movie(session, movie, output).await?),
        None => None,
    };
    let status = session.status().await?;
    let first_failure = results
        .iter()
        .find(|result| result.outcome != Outcome::Pass)
        .map(|result| result.index);
    Ok(RunReport {
        name: scenario.name.clone(),
        backend: status["backend_name"].as_str().unwrap_or("unknown").into(),
        content_sha256: content_hash,
        worker_executable_sha256: executable_hash,
        source: status["source"].as_str().unwrap_or("unknown").into(),
        frames: state.frame,
        checkpoints: state.checkpoints,
        final_status: status,
        host_elapsed_ms: started.elapsed().as_millis(),
        evidence: "verified emulator; no hardware claim".into(),
        movie,
        schema_version: scenario.version,
        passed: first_failure.is_none(),
        first_failure,
        assertions: results,
        event_window: state.seen.events,
    })
}

/// Mutable state of one scenario run, frame by frame.
struct RunState {
    ledger: Option<EventLedger>,
    trace: bool,
    pending: Vec<(usize, EventFilter)>,
    seen: Observations,
    checkpoints: Vec<Checkpoint>,
    schedule: BTreeMap<u64, Vec<InputEvent>>,
    stops: Vec<u64>,
    input: InputState,
    frame: u64,
}

impl RunState {
    /// Configure event history and collect everything the loop needs.
    async fn start(session: &mut NativeSession, scenario: &Scenario) -> io::Result<Self> {
        let filters = event_filters(scenario);
        let mut ledger = None;
        let mut trace = false;
        if !filters.is_empty() {
            trace = configure_events(session, &filters).await?;
            ledger = Some(EventLedger::new(filters.clone()));
        }
        let pending = scenario
            .captures
            .iter()
            .enumerate()
            .filter_map(|(index, capture)| {
                let when = capture.when.as_ref()?;
                Some((
                    index,
                    EventFilter {
                        kind: when.event.clone()?,
                        text: when.text_contains.clone(),
                    },
                ))
            })
            .collect();
        Ok(Self {
            ledger,
            trace,
            pending,
            seen: Observations::default(),
            checkpoints: Vec::new(),
            schedule: input_schedule(scenario),
            stops: stop_frames(scenario),
            input: InputState::default(),
            frame: 0,
        })
    }

    /// Run to the stop frame, capturing and recording observations.
    async fn frames(
        &mut self,
        session: &mut NativeSession,
        scenario: &Scenario,
        output: &Path,
    ) -> io::Result<()> {
        loop {
            if let Some(events) = self.schedule.get(&self.frame) {
                for event in events {
                    apply_input(&mut self.input, event);
                }
                session.input(self.input, "scenario").await?;
            }
            if self.frame > 0 {
                self.observe_frame(session, scenario, output).await?;
            }
            if self.frame == scenario.stop.max_frames {
                break;
            }
            self.advance(session, scenario).await?;
        }
        self.seen.frames = self.frame;
        Ok(())
    }

    /// Record events, values, captures and region hashes at the current frame.
    async fn observe_frame(
        &mut self,
        session: &mut NativeSession,
        scenario: &Scenario,
        output: &Path,
    ) -> io::Result<()> {
        if let Some(ledger) = self.ledger.as_mut() {
            drain(session, ledger, self.frame).await?;
            let mut fired = Vec::new();
            self.pending.retain(|(index, filter)| {
                let hit = ledger.count(filter).is_some_and(|count| count.count > 0);
                if hit {
                    fired.push((*index, filter.kind.clone()));
                }
                !hit
            });
            for (index, kind) in fired {
                capture_screens(
                    session,
                    output,
                    self.frame,
                    Some(format!("capture{index}-{kind}")),
                    &mut self.checkpoints,
                )
                .await?;
            }
        }
        read_values(session, scenario, self.frame, &mut self.seen).await?;
        if self.frame == scenario.stop.max_frames || self.stops.contains(&self.frame) {
            let before = self.checkpoints.len();
            let frames =
                capture_screens(session, output, self.frame, None, &mut self.checkpoints).await?;
            self.seen
                .hashes
                .extend(
                    self.checkpoints[before..]
                        .iter()
                        .map(|point| assertions::FrameHash {
                            frame: point.frame,
                            screen: point.screen.clone(),
                            sha256: point.sha256.clone(),
                        }),
                );
            region_hashes(scenario, self.frame, &frames, &mut self.seen)?;
        }
        Ok(())
    }

    /// Advance to the next input, stop or capture frame.
    async fn advance(
        &mut self,
        session: &mut NativeSession,
        scenario: &Scenario,
    ) -> io::Result<()> {
        let next_input = self
            .schedule
            .range((self.frame + 1)..)
            .next()
            .map(|(key, _)| *key)
            .unwrap_or(scenario.stop.max_frames);
        let next_stop = self
            .stops
            .iter()
            .copied()
            .filter(|next| *next > self.frame)
            .min()
            .unwrap_or(scenario.stop.max_frames);
        // An event-triggered capture is taken at the end of the frame its event is
        // recorded in, so the run advances one frame at a time while one is pending.
        let step = if self.pending.is_empty() { 60 } else { 1 };
        let next = (self.frame + step)
            .min(next_input)
            .min(next_stop)
            .min(scenario.stop.max_frames);
        let status = session.advance((next - self.frame) as u16).await?;
        if status["frames"].as_u64() != Some(next) {
            return Err(io::Error::other("worker missed exact frame checkpoint"));
        }
        self.frame = next;
        Ok(())
    }

    /// Breakpoint hits for coverage assertions, then the evaluated results.
    async fn results(
        &mut self,
        session: &mut NativeSession,
        scenario: &Scenario,
        coverage: &BTreeMap<usize, u64>,
    ) -> io::Result<Vec<AssertionResult>> {
        if !coverage.is_empty() {
            let reply = session.debug(&DebugCommand::Breakpoints).await?;
            let listed = reply["breakpoints"].as_array().cloned().unwrap_or_default();
            for (index, id) in coverage {
                if let Some(hits) = listed
                    .iter()
                    .find(|entry| entry["id"].as_u64() == Some(*id))
                    .and_then(|entry| entry["hits"].as_u64())
                {
                    self.seen.hits.insert(*index, hits);
                }
            }
        }
        self.seen.events = self.ledger.take();
        let mut results = assertions::evaluate(scenario, &self.seen);
        let lost = self
            .seen
            .events
            .as_ref()
            .is_some_and(|ledger| ledger.loss.is_some());
        results.extend(self.pending.iter().map(|(index, filter)| {
            assertions::unfired_trigger(scenario.assertions.len() + index, *index, filter, lost)
        }));
        Ok(results)
    }
}

/// Scheduled input events, with an automatic release one frame after each press.
fn input_schedule(scenario: &Scenario) -> BTreeMap<u64, Vec<InputEvent>> {
    let mut schedule: BTreeMap<u64, Vec<InputEvent>> = BTreeMap::new();
    for event in &scenario.input.schedule {
        schedule
            .entry(event.at_frame)
            .or_default()
            .push(event.clone());
        if event.action == "press" && event.at_frame < scenario.stop.max_frames {
            let mut release = event.clone();
            release.action = "up".into();
            release.at_frame += 1;
            schedule.entry(release.at_frame).or_default().push(release);
        }
    }
    schedule
}

/// Frames where the run must capture: frame-triggered captures and read assertions.
fn stop_frames(scenario: &Scenario) -> Vec<u64> {
    scenario
        .captures
        .iter()
        .filter_map(|capture| capture.when.as_ref().and_then(|when| when.frame))
        .chain(
            scenario
                .assertions
                .iter()
                .filter_map(|assertion| assertion.at_frame),
        )
        .collect()
}
