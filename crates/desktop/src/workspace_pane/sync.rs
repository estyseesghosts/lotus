//! Console staging: prepare view ids, build per-console presentation
//! data and push it into the mounted console entities each render.

use gpui::{App, Context, SharedString};
use lotus_session::supervisor::SessionSummary;
use lotus_session::workspace::{Axis, Layout};
use lotus_session::SessionState;

use super::workspace_pane::{WorkspacePane, Zoom};
use crate::gauges;
use crate::lotus_window::{state_colour, state_name};
use crate::session_tree;
use crate::theme;

/// Allocate stable view ids before the source rows are built. A row drag is
/// only meaningful if the workspace can name the view it carries.
pub(crate) fn prepare_console_views(pane: &mut WorkspacePane, _cx: &App) {
    let sessions: Vec<String> = pane
        .input
        .sessions
        .iter()
        .filter(|summary| summary.telemetry.state.is_active())
        .map(|summary| summary.info.id.clone())
        .collect();
    pane.bridge
        .ids_mut()
        .views(sessions.iter().map(String::as_str));
}

/// Presentation input for one console. Cheap to build: handles are shared,
/// labels and gauge values are the only owned data.
fn console_data(pane: &WorkspacePane, session: &str, cx: &App) -> super::console::ConsoleData {
    let summary = pane
        .input
        .sessions
        .iter()
        .find(|row| row.info.id == session);
    let state = match summary.map(|row| &row.telemetry.state) {
        Some(SessionState::Running) => super::console::ConsoleState::Running,
        Some(SessionState::Paused) => super::console::ConsoleState::Paused,
        Some(SessionState::Crashed) => super::console::ConsoleState::Crashed,
        Some(SessionState::Stopped | SessionState::Created | SessionState::Idle) | None => {
            super::console::ConsoleState::Ended
        }
    };
    let (first_viewport, in_split, split_axis) = match &pane.bridge.acknowledged().layout {
        Layout::Split { first, axis, .. } => (first == session, true, *axis),
        Layout::Single { .. } => (true, false, Axis::Horizontal),
        Layout::Empty => (false, false, Axis::Horizontal),
    };
    let mut flags = super::console::ConsoleFlags::default();
    if pane.bridge.acknowledged().focused_session() == Some(session) {
        flags.insert(super::console::ConsoleFlags::FOCUSED);
    }
    if first_viewport {
        flags.insert(super::console::ConsoleFlags::FIRST_VIEWPORT);
    }
    if in_split {
        flags.insert(super::console::ConsoleFlags::IN_SPLIT);
    }
    if pane.input.inspecting_tile.as_deref() == Some(session) && pane.input.inspector_open {
        flags.insert(super::console::ConsoleFlags::INSPECTING);
    }
    let view = pane.bridge.ids().existing(session);
    let tile = pane.console_set.tiles.get(session);
    let measured_axis = pane.bridge.measured_axis();
    super::console::ConsoleData {
        session: session.to_string(),
        title: SharedString::from(summary.map_or_else(
            || session.to_string(),
            |row| {
                format!(
                    "{} {}",
                    session_name(pane, &row.info.id),
                    session_tree::short_id(&row.info.id)
                )
            },
        )),
        images: tile.map_or_else(Vec::new, |tile| tile.images.clone()),
        screens: pane
            .bridge
            .acknowledged()
            .layout
            .screens_of(session)
            .unwrap_or_default(),
        zoom: match pane.zoom {
            Zoom::Fit => super::console::ConsoleZoom::Fit,
            Zoom::Native => super::console::ConsoleZoom::Native,
            Zoom::Double => super::console::ConsoleZoom::Double,
        },
        state,
        flags,
        split_axis,
        layout_revision: pane.bridge.acknowledged().revision,
        epoch: tile.map_or(0, |tile| tile.epoch),
        preview: tile.and_then(|tile| tile.preview),
        drag: view.and_then(|_| super::gestures::console_drag(pane, session, true, cx)),
        empty: empty_state(summary),
        measured_axis,
        gauges: tile_gauges(pane, session, theme::palette(cx)),
    }
}

/// The compact gauge strip of one session, in its own console only.
fn tile_gauges(pane: &WorkspacePane, session: &str, theme: theme::Palette) -> Vec<gauges::Gauge> {
    let summary = pane
        .input
        .sessions
        .iter()
        .find(|row| row.info.id == session);
    let mut items = Vec::new();
    match summary {
        None => items.push(gauges::Gauge {
            label: "STATE",
            value: "ended".into(),
            colour: theme.text_muted,
            detail: "the session is no longer registered".into(),
        }),
        Some(summary) => {
            items.push(gauges::Gauge {
                label: "STATE",
                value: state_name(summary).into(),
                colour: state_colour(theme, summary),
                detail: session_tree::session_label(&summary.info).to_string(),
            });
            let [fps, speed, frame, rest @ ..] = gauges::gauges(theme, &summary.telemetry);
            let more = rest
                .iter()
                .map(|gauge| format!("{}: {} · {}", gauge.label, gauge.value, gauge.detail))
                .collect::<Vec<_>>()
                .join("\n");
            items.extend([
                fps,
                speed,
                gauges::Gauge {
                    detail: format!("{}\n{more}", frame.detail),
                    ..frame
                },
            ]);
        }
    }
    let paired = pairing(&pane.input.controllers, session);
    if paired.is_empty() {
        items.push(gauges::Gauge {
            label: "PAD",
            value: "none".into(),
            colour: theme.text_muted,
            detail: "No controller is assigned to this session".into(),
        });
    }
    let target = session_name(pane, session);
    for pad in paired {
        items.push(gauges::Gauge {
            label: "PAD",
            value: pad.name.clone(),
            colour: if pad.connected {
                theme.success
            } else {
                theme.warning
            },
            detail: match &pad.device {
                Some(device) => format!("{} · {device} → {target}", pad.name),
                None => format!(
                    "{} → {target}: disconnected; the assignment returns when it reconnects",
                    pad.name
                ),
            },
        });
    }
    items
}

/// Push current frames, focus, gauges and screen arrangements into console
/// entities, and stage input for views the provider has not created yet.
/// The provider must not borrow this window during render, so everything it
/// needs is prepared here.
pub(crate) fn sync_consoles(pane: &mut WorkspacePane, cx: &mut Context<'_, WorkspacePane>) {
    let visible: Vec<String> = pane
        .bridge
        .acknowledged()
        .layout
        .visible()
        .into_iter()
        .map(str::to_string)
        .collect();
    let staged: Vec<_> = visible
        .iter()
        .filter_map(|session| {
            let view = pane.bridge.ids().existing(session)?;
            Some((view, console_data(pane, session, cx)))
        })
        .collect();
    let mut views = pane.console_set.views.borrow_mut();
    for (view, data) in &staged {
        views.stage(*view, data.clone());
    }
    drop(views);
    let entities: Vec<_> = staged
        .iter()
        .filter_map(|(view, data)| {
            Some((pane.console_set.views.borrow().get(*view)?, data.clone()))
        })
        .collect();
    for (view, data) in entities {
        view.update(cx, |view, cx| {
            // The parent still owns the canonical handles; dropping the
            // console's old clone is not an atlas release.
            drop(view.present(data, cx));
        });
    }
    let keep: Vec<_> = visible
        .iter()
        .filter_map(|session| pane.bridge.ids().existing(session))
        .collect();
    pane.console_set.views.borrow_mut().retain(|view| {
        let retained = keep.contains(&view);
        if !retained {
            pane.console_set.visibility.remove(&view);
        }
        retained
    });
}

pub(crate) fn session_name(pane: &WorkspacePane, id: &str) -> String {
    pane.input
        .sessions
        .iter()
        .find(|s| s.info.id == id)
        .map_or_else(|| id.to_string(), |s| session_tree::session_label(&s.info))
}

pub(crate) struct Paired {
    pub(crate) name: String,
    /// `None` when disconnected: the router remembers the assignment (lotus#62).
    pub(crate) device: Option<String>,
    pub(crate) connected: bool,
}

/// Controllers assigned to `session`, from the router's assignment state only: never
/// inferred from pad order, tile order or keyboard focus.
pub(crate) fn pairing(
    controllers: &crate::input_routing::Controllers,
    session: &str,
) -> Vec<Paired> {
    let connected = controllers
        .pads
        .iter()
        .filter(|pad| pad.session.as_deref() == Some(session))
        .map(|pad| Paired {
            name: pad.name.clone(),
            device: Some(pad.id.to_string()),
            connected: true,
        });
    let remembered = controllers
        .remembered
        .iter()
        .filter(|pad| pad.session == session)
        .map(|pad| Paired {
            name: pad.name.clone(),
            device: None,
            connected: false,
        });
    connected.chain(remembered).collect()
}

/// The explanatory state for a console with no drawable guest.
fn empty_state(summary: Option<&SessionSummary>) -> super::console::ConsoleEmpty {
    match summary {
        Some(row) if row.telemetry.state == SessionState::Crashed => {
            let known = row
                .telemetry
                .failure
                .as_ref()
                .is_some_and(|failure| failure["renderer"] == true);
            super::console::ConsoleEmpty::Crashed {
                message: row.telemetry.last_error.clone(),
                known,
            }
        }
        Some(row) if row.info.asset.is_none() => super::console::ConsoleEmpty::NoContent,
        _ => super::console::ConsoleEmpty::None,
    }
}
