//! Gauge values: what a session's emulator is doing right now. Rendering of
//! cards/pills was deleted in C3; callers draw these values directly.
//!
//! All rates are guest output per *host* second as measured by the supervisor
//! ([`lotus_session::telemetry`]); none is a guest-tick or hardware-cycle claim.
use gpui::Rgba;
use lotus_session::supervisor::SessionSummary;
use lotus_session::telemetry::{Actor, Telemetry, GUEST_REFRESH_HZ};

use crate::theme;

/// Values used by the session tree, workspace and debugger controls.
pub(crate) fn same_session_controls(a: &SessionSummary, b: &SessionSummary) -> bool {
    let (x, y) = (&a.telemetry, &b.telemetry);
    a.info == b.info
        && x.epoch == y.epoch
        && x.state == y.state
        && x.playing == y.playing
        && x.last_error == y.last_error
        && x.failure == y.failure
        && x.stop_reason == y.stop_reason
        && x.policy_note == y.policy_note
        && x.backend_name == y.backend_name
        && x.desktop_debug_lease_blocked == y.desktop_debug_lease_blocked
        && x.worker_features == y.worker_features
        && match (&x.gpu_capture, &y.gpu_capture) {
            (Some(x), Some(y)) => std::sync::Arc::ptr_eq(x, y),
            (None, None) => true,
            _ => false,
        }
}

pub(crate) fn same_primary_gauges(x: &Telemetry, y: &Telemetry) -> bool {
    x.frames == y.frames && x.fps == y.fps && x.speed == y.speed
}

pub(crate) fn same_detail_gauges(x: &Telemetry, y: &Telemetry) -> bool {
    x.audio_rate == y.audio_rate
        && x.audio_dropped == y.audio_dropped
        && x.renderer == y.renderer
        && x.renderer_fallback == y.renderer_fallback
        && x.pid == y.pid
        && (x.pid.is_none() || uptime_bucket(x.uptime_ms) == uptime_bucket(y.uptime_ms))
        && x.memory_bytes == y.memory_bytes
        && x.last_actor == y.last_actor
        && x.last_operation == y.last_operation
        && x.input_owner == y.input_owner
}

/// The desktop shares a row snapshot until one of its consumers could display a change.
/// Supervisor and MCP telemetry retain their full resolution.
pub(crate) fn same_session_rows(a: &[SessionSummary], b: &[SessionSummary]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| {
            same_session_controls(a, b)
                && same_primary_gauges(&a.telemetry, &b.telemetry)
                && same_detail_gauges(&a.telemetry, &b.telemetry)
        })
}

/// One gauge: label, headline figure and a detail line.
#[derive(Clone)]
pub(crate) struct Gauge {
    pub label: &'static str,
    pub value: String,
    pub colour: Rgba,
    pub detail: String,
}

/// The seven gauges, most important first.
pub(crate) fn gauges(theme: theme::Palette, telemetry: &Telemetry) -> [Gauge; 7] {
    let [fps, speed, frame, audio] = performance_gauges(theme, telemetry);
    let [renderer, worker, control] = status_gauges(theme, telemetry);
    [fps, speed, frame, audio, renderer, worker, control]
}

/// Throughput gauges: frame rate, relative speed, frame counter and audio.
fn performance_gauges(theme: theme::Palette, telemetry: &Telemetry) -> [Gauge; 4] {
    let speed_colour = if telemetry.fps == 0.0 {
        theme.text
    } else if telemetry.speed >= 0.97 {
        theme.success
    } else if telemetry.speed >= 0.75 {
        theme.warning
    } else {
        theme.error
    };
    [
        Gauge {
            label: "FPS",
            value: format_rate(telemetry.fps),
            colour: theme.text,
            detail: "guest frames / host second".into(),
        },
        Gauge {
            label: "SPEED",
            value: format_speed(telemetry),
            colour: speed_colour,
            detail: format!("of {GUEST_REFRESH_HZ:.2} Hz"),
        },
        Gauge {
            label: "FRAME",
            value: telemetry.frames.to_string(),
            colour: theme.text,
            detail: format!("epoch {}", telemetry.epoch),
        },
        Gauge {
            label: "AUDIO",
            value: format_audio(telemetry.audio_rate),
            colour: theme.text,
            detail: format!("{} dropped · muted", telemetry.audio_dropped),
        },
    ]
}

/// State gauges: renderer, worker process and the last control action.
fn status_gauges(theme: theme::Palette, telemetry: &Telemetry) -> [Gauge; 3] {
    [
        Gauge {
            label: "RENDERER",
            value: if telemetry.renderer.is_empty() {
                "—".to_string()
            } else {
                telemetry.renderer.clone()
            },
            colour: if telemetry.renderer_fallback.is_empty() {
                theme.text
            } else {
                theme.warning
            },
            detail: if telemetry.renderer_fallback.is_empty() {
                telemetry.backend_name.clone()
            } else {
                format!("fallback: {}", telemetry.renderer_fallback)
            },
        },
        Gauge {
            label: "WORKER",
            value: telemetry
                .memory_bytes
                .map(format_bytes)
                .unwrap_or_else(|| "—".into()),
            colour: theme.text,
            detail: telemetry
                .pid
                .map(|pid| format!("pid {pid} · up {}", format_uptime(telemetry.uptime_ms)))
                .unwrap_or_else(|| "not running".into()),
        },
        Gauge {
            label: "CONTROL",
            value: actor_name(telemetry.last_actor).into(),
            colour: theme.text,
            detail: format!(
                "{} · input {}",
                if telemetry.last_operation.is_empty() {
                    "—"
                } else {
                    &telemetry.last_operation
                },
                if telemetry.input_owner.is_empty() {
                    "—"
                } else {
                    &telemetry.input_owner
                }
            ),
        },
    ]
}

#[must_use]
pub(crate) fn format_rate(fps: f64) -> String {
    format!("{fps:.1}")
}

#[must_use]
pub(crate) fn format_speed(telemetry: &Telemetry) -> String {
    if telemetry.fps == 0.0 {
        "—".into()
    } else {
        format!("{:.0}%", telemetry.speed * 100.0)
    }
}

#[must_use]
pub(crate) fn format_audio(samples_per_second: f64) -> String {
    if samples_per_second == 0.0 {
        "—".into()
    } else {
        format!("{:.1} kHz", samples_per_second / 1000.0)
    }
}

#[must_use]
pub(crate) fn format_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    let mib = bytes as f64 / MIB;
    if mib >= 1024.0 {
        format!("{:.2} GB", mib / 1024.0)
    } else {
        format!("{mib:.0} MB")
    }
}

fn uptime_bucket(milliseconds: u64) -> u64 {
    let seconds = milliseconds / 1000;
    if seconds < 3600 {
        seconds
    } else {
        seconds / 60 * 60
    }
}

#[must_use]
pub(crate) fn format_uptime(milliseconds: u64) -> String {
    let seconds = uptime_bucket(milliseconds);
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m {:02}s", seconds / 60, seconds % 60),
        _ => format!("{}h {:02}m", seconds / 3600, seconds / 60 % 60),
    }
}

#[must_use]
pub(crate) fn actor_name(actor: Actor) -> &'static str {
    match actor {
        Actor::Host => "host",
        Actor::Desktop => "you",
        Actor::Mcp => "agent",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn figures_are_compact_and_explicit_when_idle() {
        let mut telemetry = Telemetry::new();
        assert_eq!(format_speed(&telemetry), "—");
        telemetry.fps = GUEST_REFRESH_HZ;
        telemetry.speed = 1.0;
        assert_eq!(format_speed(&telemetry), "100%");
        assert_eq!(format_rate(59.831), "59.8");
        assert_eq!(format_audio(0.0), "—");
        assert_eq!(format_audio(32_728.0), "32.7 kHz");
        assert_eq!(format_bytes(300 * 1024 * 1024), "300 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024 / 2), "1.50 GB");
        assert_eq!(format_uptime(59_999), "59s");
        assert_eq!(format_uptime(61_000), "1m 01s");
        assert_eq!(format_uptime(3_660_000), "1h 01m");
        assert_eq!(actor_name(Actor::Mcp), "agent");
    }
}
