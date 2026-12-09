//! Evidence bundles: selected screenshots, trace slices and notes with the
//! investigation metadata, written under the storage root.

use crate::tool_arguments::EvidenceTraceSlice;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use lotus_session::artifacts::Artifact;
use lotus_session::investigation::ArtifactState;
use lotus_session::investigation::InvestigationDetails;
use lotus_session::investigation::ReferenceState;
use lotus_session::investigation::SessionReference;
use lotus_session::supervisor::investigation;
use lotus_session::supervisor::investigation_target_identity;
use lotus_session::supervisor::Supervisor;
use serde_json::json;
use serde_json::Value;
use sha2::Digest;
use sha2::Sha256;
use std::collections::BTreeSet;
use std::fs;
use std::fs::File;
use std::io;
use std::io::Read;
use std::io::Write;
use std::path::Path;

const MAX_BUNDLE_BYTES: u64 = 4 << 20;
const MAX_ARCHIVE_BYTES: u64 = 32 << 20;
const MAX_BUNDLES: usize = 64;

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

/// What an evidence export includes.
#[derive(Default)]
pub struct Selections<'a> {
    /// Saved screenshot URIs to include.
    pub screenshots: &'a [String],
    /// CiTrace ranges to include.
    pub trace_slices: &'a [EvidenceTraceSlice],
    /// Whether client notes are included.
    pub include_notes: bool,
    /// Approved scenario to include, when any.
    pub replay_scenario: Option<&'a Path>,
}

/// Write an evidence bundle from the investigation at `expected_revision`.
#[expect(
    clippy::needless_pass_by_value,
    reason = "the selections are the request for one export"
)]
pub fn export(
    host: &Supervisor,
    id: &str,
    expected_revision: u64,
    selections: Selections<'_>,
) -> io::Result<Value> {
    let Selections {
        screenshots,
        trace_slices,
        include_notes,
        replay_scenario,
    } = selections;
    require_control(host)?;
    check_selections(screenshots, trace_slices)?;
    let view = investigation(host, id)?;
    if view.record.revision != expected_revision {
        return Err(invalid(
            "investigation revision mismatch; reload before exporting",
        ));
    }
    let replay = replay_scenario.map(portable_replay).transpose()?;
    let details = view.record.details;
    let catalog = host.asset_service().artifacts();
    let (images, observations) = collect_screenshots(host, &details, &catalog, screenshots)?;
    let traces = collect_traces(&details, view.trace_states);
    let slices = collect_trace_slices(host, &details, &catalog, trace_slices)?;
    let sessions = collect_sessions(host, &details, view.session_states);
    let notes = include_notes.then(|| notes(&details));
    let manifest = json!({
        "version": 1, "investigation_id": id, "revision": expected_revision, "notes": notes,
        "declared_build_hashes": details.build_hashes, "declared_content_hashes": details.content_hashes,
        "sessions": sessions, "traces": traces, "trace_slices": slices,
        "screenshot_observations": observations, "images": images,
        "replay": replay,
        "unknown": [
                    "PICA draw history (capture a CiTrace to investigate draws)",
                    "Whether the application reproduces the issue unless verified by a replay run"],
    });
    let bytes = serde_json::to_vec(&manifest)?;
    let bundle = hash(&bytes);
    publish(host, &bundle, &bytes)?;
    Ok(json!({"bundle": bundle, "uri": format!("lotus://evidence/{bundle}"), "bytes": bytes.len()}))
}

fn require_control(host: &Supervisor) -> io::Result<()> {
    if host.config().allows_control() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "host control required",
        ))
    }
}

/// Refuse repeated selections and out-of-budget trace slices before any read.
fn check_selections(screenshots: &[String], trace_slices: &[EvidenceTraceSlice]) -> io::Result<()> {
    if screenshots.len() > 2
        || screenshots.iter().collect::<BTreeSet<_>>().len() != screenshots.len()
    {
        return Err(invalid("select up to two distinct saved screenshots"));
    }
    if trace_slices.len() > 2
        || trace_slices
            .iter()
            .map(|slice| &slice.uri)
            .collect::<BTreeSet<_>>()
            .len()
            != trace_slices.len()
        || trace_slices
            .iter()
            .any(|slice| !(1..=128).contains(&slice.limit))
    {
        return Err(invalid(
            "select up to two distinct saved traces with limits of 1–128 events",
        ));
    }
    Ok(())
}

/// Encoded screenshots and one observation per selection that could not be included.
fn collect_screenshots(
    host: &Supervisor,
    details: &InvestigationDetails,
    catalog: &[Artifact],
    screenshots: &[String],
) -> io::Result<(Vec<Value>, Vec<Value>)> {
    let mut images = Vec::new();
    let mut observations = Vec::new();
    for uri in screenshots {
        let reference = details
            .artifacts
            .iter()
            .find(|reference| &reference.uri == uri)
            .ok_or_else(|| invalid("select screenshots from the saved artifact references"))?;
        let Some(artifact) = catalog.iter().find(|artifact| &artifact.uri == uri) else {
            observations.push(json!({"uri": uri, "confidence": "unknown", "status": "missing"}));
            continue;
        };
        if !matches!(artifact.screen.as_str(), "top" | "bottom")
            || artifact.mime_type != "application/octet-stream"
            || artifact.bytes > MAX_BUNDLE_BYTES as usize
        {
            return Err(invalid("only native screen captures can be included"));
        }
        if artifact.sha256 != reference.sha256 {
            observations
                .push(json!({"uri": uri, "confidence": "unknown", "status": "hash_mismatch"}));
            continue;
        }
        let mut native = match host.asset_service().read_artifact(uri) {
            Ok(bytes) => bytes,
            Err(error) => {
                let status = match error.kind() {
                    io::ErrorKind::NotFound => "missing",
                    io::ErrorKind::InvalidData => "hash_mismatch",
                    _ => return Err(error),
                };
                observations.push(json!({"uri": uri, "confidence": "unknown", "status": status}));
                continue;
            }
        };
        let png = crate::screenshot::encode_png(&mut native, artifact.width, artifact.height)?;
        images.push(json!({
            "uri": uri, "confidence": "measured", "screen": artifact.screen,
            "width": artifact.width, "height": artifact.height, "mime_type": "image/png",
            "native_sha256": reference.sha256, "png_sha256": hash(&png),
            "data": STANDARD.encode(png),
        }));
    }
    Ok((images, observations))
}

/// One row per saved trace reference with its live availability.
fn collect_traces(details: &InvestigationDetails, states: Vec<ArtifactState>) -> Vec<Value> {
    details
        .traces
        .iter()
        .zip(states)
        .map(|(trace, state)| {
            json!({"uri": trace.uri, "sha256": trace.sha256, "status": state, "capture_included": false})
        })
        .collect()
}

/// Decoded CiTrace slices, or an observation saying why one is not included.
fn collect_trace_slices(
    host: &Supervisor,
    details: &InvestigationDetails,
    catalog: &[Artifact],
    trace_slices: &[EvidenceTraceSlice],
) -> io::Result<Vec<Value>> {
    let mut slices = Vec::new();
    for slice in trace_slices {
        let reference = details
            .traces
            .iter()
            .find(|reference| reference.uri == slice.uri)
            .ok_or_else(|| invalid("select trace slices from the saved trace references"))?;
        let observation = |status| {
            json!({
                "uri": slice.uri, "sha256": reference.sha256, "offset": slice.offset,
                "confidence": "unknown", "status": status,
            })
        };
        let Some(artifact) = catalog.iter().find(|artifact| artifact.uri == slice.uri) else {
            slices.push(observation("missing"));
            continue;
        };
        if artifact.mime_type != "application/x-citrace" || artifact.screen != "citrace" {
            return Err(invalid(
                "only native CiTrace streams can supply trace slices",
            ));
        }
        if artifact.sha256 != reference.sha256 {
            slices.push(observation("hash_mismatch"));
            continue;
        }
        let bytes = match host.asset_service().read_artifact(&slice.uri) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                slices.push(observation("missing"));
                continue;
            }
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                slices.push(observation("hash_mismatch"));
                continue;
            }
            Err(error) => return Err(error),
        };
        slices.push(
            parse_citrace_slice(&bytes, slice, &reference.sha256)?
                .unwrap_or_else(|| observation("invalid_trace")),
        );
    }
    Ok(slices)
}

/// One row per saved session reference with its live state and observation.
fn collect_sessions(
    host: &Supervisor,
    details: &InvestigationDetails,
    states: Vec<ReferenceState>,
) -> Vec<Value> {
    details
        .sessions
        .iter()
        .zip(states)
        .map(|(reference, state)| {
            json!({"reference": reference, "status": state, "observation": observe_session(host, reference)})
        })
        .collect()
}

/// The client-supplied notes, marked unverified.
fn notes(details: &InvestigationDetails) -> Value {
    json!({
        "confidence": "unverified", "title": details.title, "purpose": details.purpose,
        "hypotheses": details.hypotheses, "next_steps": details.next_steps,
        "sources": details.sources, "breakpoints": details.breakpoints,
    })
}

fn portable_replay(path: &Path) -> io::Result<Value> {
    const MAX_SCENARIO_BYTES: u64 = 128 << 10;
    let mut document = String::new();
    File::open(path)?
        .take(MAX_SCENARIO_BYTES + 1)
        .read_to_string(&mut document)
        .map_err(|_| invalid("cannot read the approved scenario as UTF-8"))?;
    if document.len() as u64 > MAX_SCENARIO_BYTES {
        return Err(invalid("approved replay scenario exceeds 128 KiB"));
    }
    let mut scenario = lotus_runner::Scenario::from_yaml(&document)
        .map_err(|_| invalid("cannot parse the approved replay scenario"))?;
    lotus_runner::execution::validate_execution(&scenario)
        .map_err(|_| invalid("approved scenario failed runner validation"))?;
    if scenario
        .movie
        .as_ref()
        .is_some_and(|movie| movie.mode == "play")
    {
        return Err(invalid(
            "movie playback requires a separate recording and cannot be bundled",
        ));
    }
    if !scenario
        .content
        .sha256
        .as_ref()
        .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        return Err(invalid("replay scenario requires a pinned content SHA-256"));
    }
    if scenario.profile.worker_sha256.is_none() {
        return Err(invalid(
            "replay scenario requires a pinned worker executable SHA-256",
        ));
    }
    scenario.content.path_handle = "replay-content.3dsx".into();
    Ok(json!({
        "confidence": "unverified",
        "scenario_filename": "replay.json",
        "scenario": scenario,
        "argv": ["ctr-cli", "scenario", "run", "replay.json", "<worker.exe>", "<new-output-directory>", "1"],
    }))
}

fn parse_citrace_slice(
    bytes: &[u8],
    slice: &EvidenceTraceSlice,
    sha256: &str,
) -> io::Result<Option<Value>> {
    // Packed little-endian CiTrace v1, src/core/tracer/citrace.h on the worker pin.
    const HEADER_BYTES: u32 = 100;
    const EVENT_BYTES: usize = 20;
    let word = |data: &[u8], i| {
        let bytes = data[i..]
            .first_chunk::<4>()
            .expect("a CiTrace word holds 4 bytes");
        u32::from_le_bytes(*bytes)
    };
    if bytes.len() < HEADER_BYTES as usize
        || &bytes[..8] != b"CiTr\x01\0\0\0"
        || word(bytes, 8) != HEADER_BYTES
    {
        return Ok(None);
    }
    let start = word(bytes, 92);
    let count = word(bytes, 96);
    if start < HEADER_BYTES
        || count > 262_144
        || u64::from(start) + u64::from(count) * EVENT_BYTES as u64 != bytes.len() as u64
    {
        return Ok(None);
    }
    if slice.offset >= count {
        return Err(invalid("trace slice offset is outside the recorded stream"));
    }
    let limit = slice.limit.min(count - slice.offset) as usize;
    let first = start as usize + slice.offset as usize * EVENT_BYTES;
    let mut events = Vec::with_capacity(limit);
    for event in bytes[first..first + limit * EVENT_BYTES]
        .as_chunks::<EVENT_BYTES>()
        .0
    {
        events.push(match word(event, 0) {
            0xe1 => json!({"kind": "frame_marker"}),
            0xe2 => json!({"kind": "memory_load", "bytes": word(event, 8),
                          "physical_address": word(event, 12)}),
            0xe3 => json!({"kind": "register_write", "physical_address": word(event, 4),
                          "value": word(event, 8)}),
            _ => return Ok(None),
        });
    }
    Ok(Some(json!({
        "uri": slice.uri, "sha256": sha256, "format": "citrace_v1",
        "confidence": "measured", "status": "included", "offset": slice.offset,
        "total_events": count, "events": events,
    })))
}

fn observe_session(host: &Supervisor, reference: &SessionReference) -> Value {
    let Ok(summary) = host.session_registry().summary(&reference.session) else {
        return json!({"confidence": "unknown"});
    };
    let telemetry = summary.telemetry;
    if summary.info.created_unix_ms != reference.created_unix_ms
        || telemetry.epoch != reference.epoch
    {
        return json!({"confidence": "unknown"});
    }
    // The telemetry summary and GPU object can carry text from worker logs.
    let failure = telemetry.failure.map(|failure| {
        json!({
            "cause": failure["cause"], "exit_code": failure["exit_code"],
            "renderer": failure["renderer"],
        })
    });
    let stop_reason = telemetry
        .stop_reason
        .filter(|_| telemetry.state == lotus_session::SessionState::Paused);
    json!({
        "confidence": "measured", "state": telemetry.state, "frames": telemetry.frames,
        "renderer": telemetry.renderer, "failure": failure, "stop_reason": stop_reason,
        "identity": investigation_target_identity(host, reference),
    })
}

fn archive(host: &Supervisor) -> std::path::PathBuf {
    host.config().storage_root.join("evidence")
}

fn limit(host: &Supervisor) -> u64 {
    MAX_ARCHIVE_BYTES.min(host.config().artifacts.max_bytes)
}

fn publish(host: &Supervisor, id: &str, bytes: &[u8]) -> io::Result<()> {
    let length = bytes.len() as u64;
    if length > MAX_BUNDLE_BYTES || length > limit(host) {
        return Err(invalid("evidence bundle exceeds its byte limit"));
    }
    let directory = archive(host);
    fs::create_dir_all(&directory)?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(directory.join("archive.lock"))?;
    lock.lock()?;
    let path = directory.join(format!("{id}.json"));
    if path.try_exists()? {
        return verify(&path, id).map(|_| ());
    }
    let mut count = 0;
    let mut used = 0u64;
    for entry in fs::read_dir(&directory)? {
        let entry = entry?;
        if entry.path().extension().is_some_and(|ext| ext == "json") {
            count += 1;
            used = used.saturating_add(entry.metadata()?.len());
        }
    }
    if count >= MAX_BUNDLES || used.saturating_add(length) > limit(host) {
        return Err(invalid("evidence archive quota exceeded"));
    }
    let temporary = directory.join("bundle.tmp");
    let mut file = File::create(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(temporary, path)
}

fn verify(path: &Path, id: &str) -> io::Result<Value> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_BUNDLE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BUNDLE_BYTES || hash(&bytes) != id {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "evidence bundle hash mismatch",
        ));
    }
    Ok(serde_json::from_slice(&bytes)?)
}

/// Read a bundle by ID, verifying its hash.
pub fn read(host: &Supervisor, id: &str) -> io::Result<Value> {
    let id = id.strip_prefix("lotus://evidence/").unwrap_or(id);
    if id.len() != 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(invalid("expected a lowercase SHA-256 evidence bundle ID"));
    }
    verify(&archive(host).join(format!("{id}.json")), id)
}

/// Read a bundle's metadata and Markdown summary.
pub fn summary(host: &Supervisor, id: &str) -> io::Result<Value> {
    let value = read(host, id)?;
    let mut report = value.clone();
    if let Some(images) = report["images"].as_array_mut() {
        for image in images {
            if let Some(metadata) = image.as_object_mut() {
                metadata.remove("data");
            }
        }
    }
    let markdown = format!(
        "# Lotus investigation evidence\n\nBundle `{id}`\n\n```json\n{}\n```\n",
        serde_json::to_string_pretty(&report)?.replace('`', "\\u0060"),
    );
    Ok(json!({"bundle": id, "manifest": report, "markdown": markdown}))
}
