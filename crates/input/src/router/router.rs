//! Source-aware routing of desktop input to sessions (lotus#61).
//!
//! The router keeps what each *source* holds (the keyboard, the pointer, each controller
//! connection) and which session that source targets, and composes one complete guest state
//! per session from every source targeting it. It returns only the sessions whose composed
//! state changed, so a caller submits each state once. Nothing here knows about workers,
//! mailboxes or GPUI; the desktop feeds it and submits its output to the supervisor.
//!
//! - The keyboard and the pointer follow the session the UI targets (the selected or focused
//!   viewport). Controllers follow explicit assignment only ([`Router::assign`]), so changing
//!   the selection, focus or layout never moves or releases a controller.
//! - Composition: digital buttons are ORed over sources. Touch comes from the pointer only.
//!   Each stick takes the source with the largest deflection, ties to the earlier source in
//!   [`Source`] order, so two sources never race last-write-wins.
//! - A source that moves to another session first leaves the old one (which is recomposed
//!   without it) and brings nothing held: a controller's buttons and sticks held at assignment
//!   stay suppressed until released or centred, so an old held state never reaches the new
//!   session.
//! - Disconnecting a controller removes only its contribution.
//! - Each session has its own [`Mapping`] (lotus#63), so one controller can mean different
//!   things in two sessions. Changing a session's mapping suppresses whatever its sources
//!   hold, as assignment does: the old action is released at once and the new one needs a
//!   fresh press, so a remap never leaves a key stuck.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, LazyLock};

use serde::Serialize;

use super::bits;
use crate::layout::Mapping;
use crate::{Axis, Button, DeviceId, DeviceInfo, Event, EventKind, InputSnapshot};

/// Layout of a session without one of its own: the builtin preset.
static DEFAULT_MAPPING: LazyLock<Arc<Mapping>> = LazyLock::new(|| Arc::new(Mapping::default()));

/// Controllers assigned at once (lotus#62 v1). One controller per session and one session
/// per controller always hold; this caps how many pairs exist.
pub const MAX_ASSIGNED: usize = 2;

/// Why [`Router::assign`] refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssignError {
    /// The device is not connected.
    UnknownDevice(DeviceId),
    /// The session already has this controller; pass `replace` to move it off.
    SessionOccupied(DeviceId),
    /// Both assignment slots are taken.
    CapReached,
}

impl std::fmt::Display for AssignError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownDevice(id) => write!(f, "controller {id} is not connected"),
            Self::SessionOccupied(id) => write!(
                f,
                "this session already has controller {id}; unassign or replace it"
            ),
            Self::CapReached => write!(
                f,
                "{MAX_ASSIGNED} controllers are already assigned; unassign one first"
            ),
        }
    }
}

impl std::error::Error for AssignError {}

/// One connected controller, for the UI and `frontend_metrics`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PadStatus {
    /// Connection ID.
    pub id: DeviceId,
    /// Backend name.
    pub name: String,
    /// Model UUID shared by identical devices.
    pub model_uuid: String,
    /// Assigned session, if any.
    pub session: Option<String>,
}

/// A disconnected controller's live assignment, kept until it reconnects, the session ends
/// or the session is given another controller.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Remembered {
    /// Backend name.
    pub name: String,
    /// Model UUID.
    pub model_uuid: String,
    /// Session it is kept for.
    pub session: String,
}

/// An input source on the desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// The keyboard.
    Keyboard,
    /// The pointer / touch.
    Pointer,
    /// A controller, by connection ID.
    Pad(DeviceId),
}

/// Whether a controller assignment may take the session from its current controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssignMode {
    /// Refuse when the session already has a controller.
    KeepExisting,
    /// Take the session from its controller.
    ReplaceExisting,
}

/// One touch contact in native bottom-screen pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct TouchPoint {
    /// X in bottom-screen pixels.
    pub x: u16,
    /// Y in bottom-screen pixels.
    pub y: u16,
}

/// Controller identification state for a UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identification {
    /// Whether identifying is armed.
    pub armed: bool,
    /// Last controller identified.
    pub device: Option<DeviceId>,
    /// Identifications completed.
    pub completed: u64,
}

/// Complete guest input for one session: buttons in Azahar `Settings::NativeButton` bit
/// order, touch in native bottom-screen pixels, sticks `[x, y]` in -1..=1, x right, y up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct GuestState {
    /// Pressed 3DS buttons.
    pub buttons: u32,
    /// Touch contact, when pressed.
    pub touch: Option<TouchPoint>,
    /// Circle pad `[x, y]`.
    pub circle_pad: [f32; 2],
    /// C stick `[x, y]`.
    pub c_stick: [f32; 2],
}

/// Positional controller buttons of the builtin input preset (`layout::Preset::builtin`).
///
/// Face buttons and the rest follow Azahar's own default for XInput-style pads,
/// `input_common/sdl/sdl_impl.cpp` `xinput_to_3ds_mapping`: 3DS A from the east button, B from
/// south, X from north, Y from west, Start/Select from Start/Back, Home from Guide. That table
/// leaves ZL/ZR unbound; here they take the analog triggers, which sit where the New 3DS
/// triggers do. The left stick drives the Circle Pad and the right stick the C-stick.
#[must_use]
pub fn default_button(button: Button) -> Option<u32> {
    Some(match button {
        Button::East => bits::A,
        Button::South => bits::B,
        Button::North => bits::X,
        Button::West => bits::Y,
        Button::DpadUp => bits::UP,
        Button::DpadDown => bits::DOWN,
        Button::DpadLeft => bits::LEFT,
        Button::DpadRight => bits::RIGHT,
        Button::LeftShoulder => bits::L,
        Button::RightShoulder => bits::R,
        Button::LeftTrigger => bits::ZL,
        Button::RightTrigger => bits::ZR,
        Button::Start => bits::START,
        Button::Select => bits::SELECT,
        Button::Mode => bits::HOME,
        Button::LeftThumb | Button::RightThumb => return None,
    })
}

/// What one controller connection physically holds, whether or not it is assigned.
#[derive(Debug, Clone, Default)]
struct Pad {
    info: Option<DeviceInfo>,
    held: BTreeSet<Button>,
    axes: BTreeMap<Axis, f32>,
    session: Option<String>,
    /// Held when assigned or remapped; ignored until released.
    suppressed: BTreeSet<Button>,
    /// Axes off centre when assigned or remapped; ignored until they read 0.
    axes_suppressed: BTreeSet<Axis>,
}

impl Pad {
    /// Drops suppression of anything released or centred since assignment or remap.
    fn settle(&mut self) {
        let (held, axes) = (&self.held, &self.axes);
        self.suppressed.retain(|button| held.contains(button));
        // gilrs' default deadzone filter reports a centred axis as exactly 0.
        self.axes_suppressed
            .retain(|axis| axes.get(axis).is_some_and(|v| *v != 0.0));
    }

    /// Suppress everything held or off centre now.
    fn suppress(&mut self) {
        self.suppressed = self.held.clone();
        self.axes_suppressed = self
            .axes
            .iter()
            .filter(|(_, v)| **v != 0.0)
            .map(|(a, _)| *a)
            .collect();
    }

    fn contribution(&self, mapping: &Mapping) -> GuestState {
        let (buttons, [circle_pad, c_stick]) = mapping.controller(
            |button| self.held.contains(&button) && !self.suppressed.contains(&button),
            |axis| {
                if self.axes_suppressed.contains(&axis) {
                    0.0
                } else {
                    self.axes.get(&axis).copied().unwrap_or(0.0)
                }
            },
        );
        GuestState {
            buttons,
            touch: None,
            circle_pad,
            c_stick,
        }
    }
}

/// Counters for `frontend_metrics.controllers.router`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct RouterMetrics {
    /// Composed states returned for submission.
    pub published: u64,
    /// Controller events from a connection the router does not know (dropped connect).
    pub unknown_device: u64,
    /// Full resynchronizations from the device service's snapshot.
    pub resyncs: u64,
}

/// See the module documentation.
#[derive(Debug, Default)]
pub struct Router {
    keyboard: Option<(String, u32)>,
    /// Keyboard keys held (GPUI names), mapped through the keyboard session's layout.
    keys: BTreeSet<String>,
    /// Keys held when the keyboard's session or that session's mapping changed; ignored
    /// until released.
    keys_suppressed: BTreeSet<String>,
    mappings: BTreeMap<String, Arc<Mapping>>,
    pointer: Option<(String, Option<(u16, u16)>)>,
    pads: BTreeMap<DeviceId, Pad>,
    published: BTreeMap<String, GuestState>,
    metrics: RouterMetrics,
    /// Assignments of controllers that disconnected, for the reconnect policy.
    remembered: Vec<Remembered>,
    /// Armed by [`Router::identify`]; the next controller to press a button is reported.
    identifying: bool,
    identified: Option<DeviceId>,
    identifications: u64,
}

fn magnitude(stick: [f32; 2]) -> f32 {
    stick[0].hypot(stick[1])
}

impl Router {
    /// Counters of this router's work.
    #[must_use]
    pub fn metrics(&self) -> RouterMetrics {
        self.metrics
    }

    /// Session a connected controller is assigned to, if any.
    #[must_use]
    pub fn assigned(&self, device: DeviceId) -> Option<&str> {
        self.pads.get(&device)?.session.as_deref()
    }

    /// Controller connection -> assigned session.
    #[must_use]
    pub fn assignments(&self) -> BTreeMap<DeviceId, Option<String>> {
        self.pads
            .iter()
            .map(|(id, pad)| (*id, pad.session.clone()))
            .collect()
    }

    /// Connected controllers in ID order.
    #[must_use]
    pub fn pads(&self) -> Vec<PadStatus> {
        self.pads
            .iter()
            .map(|(id, pad)| PadStatus {
                id: *id,
                name: pad
                    .info
                    .as_ref()
                    .map(|i| i.name.clone())
                    .unwrap_or_default(),
                model_uuid: pad
                    .info
                    .as_ref()
                    .map(|i| i.model_uuid.clone())
                    .unwrap_or_default(),
                session: pad.session.clone(),
            })
            .collect()
    }

    /// Assignments waiting for their controller to reconnect, or for a choice when the
    /// reconnect was ambiguous.
    #[must_use]
    pub fn remembered(&self) -> &[Remembered] {
        &self.remembered
    }

    /// Report the next controller that presses a button. The press is routed as usual.
    pub fn identify(&mut self) {
        self.identifying = true;
    }

    /// Whether identification is armed, the last controller identified, and how many
    /// identifications completed (so a UI can tell a repeat of the same controller).
    #[must_use]
    pub fn identification(&self) -> Identification {
        Identification {
            armed: self.identifying,
            device: self.identified,
            completed: self.identifications,
        }
    }

    /// Sessions the keyboard and the pointer target.
    pub fn targets(&self) -> impl Iterator<Item = String> + '_ {
        self.keyboard
            .iter()
            .map(|(session, _)| session.clone())
            .chain(self.pointer.iter().map(|(session, _)| session.clone()))
    }

    fn mapping(&self, session: &str) -> &Mapping {
        self.mappings.get(session).unwrap_or(&DEFAULT_MAPPING)
    }

    /// Give `session` its own layout (`None`: the builtin one) and return the sessions whose
    /// state changed. Inputs its sources hold now are suppressed until released or centred.
    pub fn set_mapping(
        &mut self,
        session: &str,
        mapping: Option<Arc<Mapping>>,
    ) -> Vec<(String, GuestState)> {
        let unchanged = **mapping.as_ref().unwrap_or(&DEFAULT_MAPPING) == *self.mapping(session);
        match mapping {
            Some(mapping) => self.mappings.insert(session.to_string(), mapping),
            None => self.mappings.remove(session),
        };
        if unchanged {
            return Vec::new();
        }
        for pad in self.pads.values_mut() {
            if pad.session.as_deref() == Some(session) {
                pad.suppress();
            }
        }
        if self.keyboard.as_ref().is_some_and(|(s, _)| s == session) {
            self.keys_suppressed = self.keys.clone();
        }
        self.publish(BTreeSet::from([session.to_string()]))
    }

    /// Composed state of `session` from every source targeting it.
    #[must_use]
    pub fn compose(&self, session: &str) -> GuestState {
        let mapping = self.mapping(session);
        let mut contributions: Vec<GuestState> = Vec::new();
        if let Some((_, buttons)) = self.keyboard.as_ref().filter(|(s, _)| s == session) {
            let (bits, [circle_pad, c_stick]) = mapping.keyboard(
                self.keys
                    .iter()
                    .filter(|key| !self.keys_suppressed.contains(*key)),
            );
            contributions.push(GuestState {
                buttons: *buttons | bits,
                touch: None,
                circle_pad,
                c_stick,
            });
        }
        let touch = self
            .pointer
            .as_ref()
            .filter(|(s, _)| s == session)
            .and_then(|(_, touch)| *touch);
        contributions.extend(
            self.pads
                .values()
                .filter(|pad| pad.session.as_deref() == Some(session))
                .map(|pad| pad.contribution(mapping)),
        );
        let pick = |stick: fn(&GuestState) -> [f32; 2]| {
            contributions
                .iter()
                .map(stick)
                // max_by keeps the last maximum; reverse so ties go to the earlier source.
                .rev()
                .max_by(|a, b| magnitude(*a).total_cmp(&magnitude(*b)))
                .unwrap_or_default()
        };
        GuestState {
            buttons: contributions.iter().fold(0, |bits, c| bits | c.buttons),
            touch: touch.map(|(x, y)| TouchPoint { x, y }),
            circle_pad: pick(|c| c.circle_pad),
            c_stick: pick(|c| c.c_stick),
        }
    }

    /// Recompose `sessions` and return those whose state changed.
    fn publish(&mut self, sessions: BTreeSet<String>) -> Vec<(String, GuestState)> {
        let mut changed = Vec::new();
        for session in sessions {
            let state = self.compose(&session);
            let previous = self.published.get(&session).copied().unwrap_or_default();
            if state != previous {
                self.published.insert(session.clone(), state);
                self.metrics.published += 1;
                changed.push((session, state));
            }
        }
        changed
    }

    /// The session keyboard input currently targets, if any.
    #[must_use]
    pub fn keyboard_target(&self) -> Option<&str> {
        self.keyboard.as_ref().map(|(session, _)| session.as_str())
    }

    /// Keyboard buttons held for `session` (`None`: no session takes keyboard input), as
    /// guest bits, bypassing the layout.
    pub fn keyboard(&mut self, session: Option<&str>, buttons: u32) -> Vec<(String, GuestState)> {
        self.keyboard_input(session, buttons, BTreeSet::new())
    }

    /// Keyboard keys held for `session` (GPUI key names), mapped through its layout. Keys
    /// held when the target changes stay ignored until released, as a controller's are.
    pub fn keyboard_keys(
        &mut self,
        session: Option<&str>,
        keys: BTreeSet<String>,
    ) -> Vec<(String, GuestState)> {
        self.keyboard_input(session, 0, keys)
    }

    fn keyboard_input(
        &mut self,
        session: Option<&str>,
        buttons: u32,
        keys: BTreeSet<String>,
    ) -> Vec<(String, GuestState)> {
        let mut touched: BTreeSet<String> = self.keyboard.iter().map(|(s, _)| s.clone()).collect();
        let moved = self.keyboard.as_ref().map(|(s, _)| s.as_str()) != session;
        self.keyboard = session.map(|session| (session.to_string(), buttons));
        if moved {
            self.keys_suppressed = self.keys.intersection(&keys).cloned().collect();
        } else {
            self.keys_suppressed.retain(|key| keys.contains(key));
        }
        self.keys = keys;
        touched.extend(session.map(str::to_string));
        self.publish(touched)
    }

    /// Pointer touch for `session` (`None` touch: not touching).
    pub fn pointer(
        &mut self,
        session: Option<&str>,
        touch: Option<(u16, u16)>,
    ) -> Vec<(String, GuestState)> {
        let mut touched: BTreeSet<String> = self.pointer.iter().map(|(s, _)| s.clone()).collect();
        self.pointer = session.map(|session| (session.to_string(), touch));
        touched.extend(session.map(str::to_string));
        self.publish(touched)
    }

    /// Assign a controller to `session`, or unassign it with `None`.
    ///
    /// Policy (lotus#62 v1): one controller per session, one session per controller, at most
    /// [`MAX_ASSIGNED`] pairs. A session that already has another controller is refused
    /// unless [`AssignMode::ReplaceExisting`], which unassigns that one first. Moving an assigned controller to
    /// another session is always allowed. Assigning clears what was remembered for that
    /// session, so a later reconnect does not take it back.
    pub fn assign(
        &mut self,
        device: DeviceId,
        session: Option<&str>,
        mode: AssignMode,
    ) -> Result<Vec<(String, GuestState)>, AssignError> {
        let Some(pad) = self.pads.get(&device) else {
            return Err(AssignError::UnknownDevice(device));
        };
        let Some(target) = session else {
            return Ok(self.route_pad(device, None));
        };
        if pad.session.as_deref() == Some(target) {
            return Ok(Vec::new());
        }
        let occupant = self
            .pads
            .iter()
            .find(|(id, pad)| **id != device && pad.session.as_deref() == Some(target))
            .map(|(id, _)| *id);
        if let Some(occupant) = occupant.filter(|_| mode == AssignMode::KeepExisting) {
            return Err(AssignError::SessionOccupied(occupant));
        }
        let others = self
            .pads
            .iter()
            .filter(|(id, pad)| **id != device && Some(**id) != occupant && pad.session.is_some())
            .count();
        if others >= MAX_ASSIGNED {
            return Err(AssignError::CapReached);
        }
        let mut changed = Vec::new();
        if let Some(occupant) = occupant {
            changed.extend(self.route_pad(occupant, None));
        }
        self.remembered.retain(|entry| entry.session != target);
        changed.extend(self.route_pad(device, Some(target)));
        Ok(changed)
    }

    /// Reconnect policy: a new connection takes back a remembered assignment only when that
    /// is unambiguous. Exactly one remembered assignment has its model, no other unassigned
    /// connected controller shares the model, and [`Router::assign`] allows it (the session
    /// has no controller, the cap holds). Otherwise it stays unassigned and the entry waits
    /// for a choice. Identical pads share a model UUID, so two of them never resolve alone.
    fn reconnect(&mut self, device: DeviceId) -> Vec<(String, GuestState)> {
        let Some(model) = self
            .pads
            .get(&device)
            .and_then(|pad| pad.info.as_ref())
            .map(|info| info.model_uuid.clone())
        else {
            return Vec::new();
        };
        let mut entries = self.remembered.iter().filter(|e| e.model_uuid == model);
        let (Some(entry), None) = (entries.next(), entries.next()) else {
            return Vec::new();
        };
        let session = entry.session.clone();
        let twins = self.pads.iter().any(|(id, pad)| {
            *id != device
                && pad.session.is_none()
                && pad.info.as_ref().is_some_and(|i| i.model_uuid == model)
        });
        if twins {
            return Vec::new();
        }
        self.assign(device, Some(&session), AssignMode::KeepExisting)
            .unwrap_or_default()
    }

    /// Remove a connection, remembering its assignment for [`Router::reconnect`].
    fn disconnect(&mut self, device: DeviceId) -> Option<String> {
        let pad = self.pads.remove(&device)?;
        let session = pad.session?;
        if let Some(info) = pad.info {
            self.remembered.push(Remembered {
                name: info.name,
                model_uuid: info.model_uuid,
                session: session.clone(),
            });
        }
        Some(session)
    }

    /// Route a controller connection to `session`, or to none, without policy. The previous
    /// session loses the controller's contribution; whatever the controller holds now is
    /// suppressed for the new one until released or centred.
    fn route_pad(&mut self, device: DeviceId, session: Option<&str>) -> Vec<(String, GuestState)> {
        let Some(pad) = self.pads.get_mut(&device) else {
            return Vec::new();
        };
        if pad.session.as_deref() == session {
            return Vec::new();
        }
        let mut touched: BTreeSet<String> = pad.session.iter().cloned().collect();
        pad.session = session.map(str::to_string);
        pad.suppress();
        touched.extend(session.map(str::to_string));
        self.publish(touched)
    }

    /// Apply one event from the device service.
    pub fn event(&mut self, event: &Event) -> Vec<(String, GuestState)> {
        let session = match &event.kind {
            EventKind::Connected { info, state } => {
                // A connection is new by construction (ids are never reused).
                self.pads.insert(
                    event.device,
                    Pad {
                        info: Some(info.clone()),
                        ..Pad::default()
                    },
                );
                let mut changed = self.resync(event.device, state);
                changed.extend(self.reconnect(event.device));
                return changed;
            }
            EventKind::Disconnected => self.disconnect(event.device),
            EventKind::Button { button, pressed } => {
                if !self.pads.contains_key(&event.device) {
                    self.metrics.unknown_device += 1;
                    return Vec::new();
                }
                if *pressed && self.identifying {
                    self.identifying = false;
                    self.identified = Some(event.device);
                    self.identifications += 1;
                }
                let Some(pad) = self.pads.get_mut(&event.device) else {
                    return Vec::new();
                };
                if *pressed {
                    pad.held.insert(*button);
                } else {
                    pad.held.remove(button);
                }
                pad.settle();
                pad.session.clone()
            }
            EventKind::Axis { axis, value } => {
                let Some(pad) = self.pads.get_mut(&event.device) else {
                    self.metrics.unknown_device += 1;
                    return Vec::new();
                };
                pad.axes.insert(*axis, value.clamp(-1.0, 1.0));
                pad.settle();
                pad.session.clone()
            }
        };
        self.publish(session.into_iter().collect())
    }

    /// Replace what a controller holds with the device service's snapshot, after events were
    /// dropped (`Diagnostics::dropped`) or at connect.
    pub fn resync(&mut self, device: DeviceId, state: &InputSnapshot) -> Vec<(String, GuestState)> {
        let Some(pad) = self.pads.get_mut(&device) else {
            return Vec::new();
        };
        pad.held = state.buttons.iter().copied().collect();
        pad.axes = state
            .axes
            .iter()
            .map(|(axis, value)| (*axis, value.clamp(-1.0, 1.0)))
            .collect();
        pad.settle();
        self.metrics.resyncs += 1;
        let session = pad.session.clone();
        self.publish(session.into_iter().collect())
    }

    /// Bring controllers in line with the device service's list: add connections whose
    /// `Connected` event was lost, drop those whose `Disconnected` was, and with
    /// `lost_events` replace every known controller's state with its snapshot.
    pub fn reconcile(
        &mut self,
        devices: &[crate::Device],
        lost_events: bool,
    ) -> Vec<(String, GuestState)> {
        let live: BTreeSet<DeviceId> = devices.iter().map(|device| device.id).collect();
        let mut changed = self.retain_devices(&live);
        for device in devices {
            let known = self.pads.contains_key(&device.id);
            if !known {
                self.pads.insert(
                    device.id,
                    Pad {
                        info: Some(device.info.clone()),
                        ..Pad::default()
                    },
                );
            }
            if !known || lost_events {
                changed.extend(self.resync(device.id, &device.state));
            }
            if !known {
                changed.extend(self.reconnect(device.id));
            }
        }
        changed
    }

    /// The last state published for `session` may not have reached it (the submission was
    /// refused); the next change publishes the full composed state rather than a diff
    /// against it.
    pub fn invalidate(&mut self, session: &str) {
        self.published.remove(session);
    }

    /// Forget connections the device service no longer lists (a dropped disconnect).
    pub fn retain_devices(&mut self, live: &BTreeSet<DeviceId>) -> Vec<(String, GuestState)> {
        let gone: Vec<DeviceId> = self
            .pads
            .keys()
            .filter(|id| !live.contains(id))
            .copied()
            .collect();
        let mut touched = BTreeSet::new();
        for id in gone {
            if let Some(session) = self.disconnect(id) {
                touched.insert(session);
            }
        }
        self.publish(touched)
    }

    /// Drop every source's link to a session that ended. Nothing is returned for it: there is
    /// no worker left to release.
    pub fn remove_session(&mut self, session: &str) {
        if self.keyboard.as_ref().is_some_and(|(s, _)| s == session) {
            self.keyboard = None;
        }
        if self.pointer.as_ref().is_some_and(|(s, _)| s == session) {
            self.pointer = None;
        }
        for pad in self.pads.values_mut() {
            if pad.session.as_deref() == Some(session) {
                pad.session = None;
            }
        }
        self.remembered.retain(|entry| entry.session != session);
        self.published.remove(session);
        self.mappings.remove(session);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{resolve, Action, Binding, Layer, Overrides, Profile};
    use std::time::SystemTime;

    fn event(device: u64, kind: EventKind) -> Event {
        Event {
            device: DeviceId(device),
            kind,
            time: SystemTime::UNIX_EPOCH,
        }
    }

    fn connect(router: &mut Router, device: u64) {
        router.event(&event(
            device,
            EventKind::Connected {
                info: crate::DeviceInfo {
                    name: "pad".into(),
                    model_uuid: "same-model".into(),
                    vendor_id: None,
                    product_id: None,
                    mapped: true,
                },
                state: InputSnapshot::default(),
            },
        ));
    }

    fn button(
        router: &mut Router,
        device: u64,
        button: Button,
        pressed: bool,
    ) -> Vec<(String, GuestState)> {
        router.event(&event(device, EventKind::Button { button, pressed }))
    }

    fn axis(router: &mut Router, device: u64, axis: Axis, value: f32) -> Vec<(String, GuestState)> {
        router.event(&event(device, EventKind::Axis { axis, value }))
    }

    fn two_pads() -> Router {
        let mut router = Router::default();
        connect(&mut router, 1);
        connect(&mut router, 2);
        router
            .assign(DeviceId(1), Some("a"), AssignMode::KeepExisting)
            .expect("assign");
        router
            .assign(DeviceId(2), Some("b"), AssignMode::KeepExisting)
            .expect("assign");
        router
    }

    #[test]
    fn keyboard_on_a_never_touches_a_controller_on_b() {
        let mut router = two_pads();
        assert_eq!(
            button(&mut router, 2, Button::East, true),
            vec![(
                "b".into(),
                GuestState {
                    buttons: bits::A,
                    ..GuestState::default()
                }
            )]
        );
        // Keyboard presses and releases on A, and moves focus: B is never republished.
        for out in [
            router.keyboard(Some("a"), bits::B),
            router.keyboard(Some("a"), 0),
            router.keyboard(None, 0),
        ] {
            assert!(out.iter().all(|(session, _)| session == "a"), "{out:?}");
        }
        assert_eq!(router.compose("b").buttons, bits::A);
    }

    #[test]
    fn sources_on_one_session_are_ored_and_released_separately() {
        let mut router = two_pads();
        router.keyboard(Some("a"), bits::L);
        button(&mut router, 1, Button::South, true);
        assert_eq!(router.compose("a").buttons, bits::L | bits::B);
        // Releasing keyboard focus keeps the held pad button.
        assert_eq!(
            router.keyboard(None, 0),
            vec![(
                "a".into(),
                GuestState {
                    buttons: bits::B,
                    ..GuestState::default()
                }
            )]
        );
        // Unplugging the pad keeps a held keyboard key and leaves B alone.
        router.keyboard(Some("a"), bits::R);
        button(&mut router, 2, Button::North, true);
        let out = router.event(&event(1, EventKind::Disconnected));
        assert_eq!(
            out,
            vec![(
                "a".into(),
                GuestState {
                    buttons: bits::R,
                    ..GuestState::default()
                }
            )]
        );
        assert_eq!(router.compose("b").buttons, bits::X);
    }

    #[test]
    fn largest_stick_wins_and_ties_go_to_the_earlier_source() {
        let mut router = Router::default();
        connect(&mut router, 1);
        connect(&mut router, 2);
        router.route_pad(DeviceId(1), Some("a"));
        // Two controllers on one session only by direct routing; the v1 policy forbids it.
        router.route_pad(DeviceId(2), Some("a"));
        axis(&mut router, 1, Axis::LeftX, 0.3);
        axis(&mut router, 2, Axis::LeftY, -0.8);
        assert_eq!(router.compose("a").circle_pad, [0.0, -0.8]);
        axis(&mut router, 2, Axis::LeftY, 0.3);
        assert_eq!(router.compose("a").circle_pad, [0.3, 0.0]);
        axis(&mut router, 1, Axis::RightY, 1.0);
        assert_eq!(router.compose("a").c_stick, [0.0, 1.0]);
    }

    #[test]
    fn pointer_owns_touch_and_follows_its_target() {
        let mut router = two_pads();
        router.pointer(Some("a"), Some((100, 50)));
        assert_eq!(
            router.compose("a").touch,
            Some(TouchPoint { x: 100, y: 50 })
        );
        // Retargeting releases A's touch and gives B none until it is touched.
        let out = router.pointer(Some("b"), None);
        assert_eq!(out, vec![("a".into(), GuestState::default())]);
        assert_eq!(router.compose("b").touch, None);
    }

    #[test]
    fn reassignment_neutralizes_the_old_session_and_suppresses_held_input() {
        let mut router = two_pads();
        button(&mut router, 1, Button::East, true);
        axis(&mut router, 1, Axis::LeftX, 1.0);
        let out = router
            .assign(DeviceId(1), Some("b"), AssignMode::ReplaceExisting)
            .expect("replace");
        // A is released; B gains nothing from what was held at the moment of assignment.
        assert_eq!(out, vec![("a".into(), GuestState::default())]);
        assert_eq!(router.compose("b"), GuestState::default());
        // A fresh press on B counts; the old one only after release.
        button(&mut router, 1, Button::South, true);
        assert_eq!(router.compose("b").buttons, bits::B);
        button(&mut router, 1, Button::East, false);
        button(&mut router, 1, Button::East, true);
        assert_eq!(router.compose("b").buttons, bits::A | bits::B);
        // The stick stays suppressed until centred.
        axis(&mut router, 1, Axis::LeftX, 0.5);
        assert_eq!(router.compose("b").circle_pad, [0.0, 0.0]);
        axis(&mut router, 1, Axis::LeftX, 0.0);
        axis(&mut router, 1, Axis::LeftX, -0.5);
        assert_eq!(router.compose("b").circle_pad, [-0.5, 0.0]);
    }

    #[test]
    fn identical_pads_stay_distinct_and_unassigned_pads_route_nowhere() {
        let mut router = Router::default();
        connect(&mut router, 1);
        connect(&mut router, 2);
        assert!(button(&mut router, 1, Button::East, true).is_empty());
        router
            .assign(DeviceId(2), Some("a"), AssignMode::KeepExisting)
            .expect("assign");
        // Pad 1 holds A but is unassigned; only pad 2 reaches the session.
        button(&mut router, 2, Button::South, true);
        assert_eq!(router.compose("a").buttons, bits::B);
        assert_eq!(router.assignments().len(), 2);
    }

    #[test]
    fn ended_sessions_and_lost_events_are_cleaned_up() {
        let mut router = two_pads();
        button(&mut router, 1, Button::East, true);
        router.keyboard(Some("a"), bits::L);
        router.remove_session("a");
        assert_eq!(router.assignments()[&DeviceId(1)], None);
        // Input for the ended session goes nowhere and is not replayed later.
        assert!(button(&mut router, 1, Button::South, true).is_empty());
        router
            .assign(DeviceId(1), Some("c"), AssignMode::KeepExisting)
            .expect("assign");
        assert_eq!(router.compose("c"), GuestState::default());
        // A dropped release is repaired from the service snapshot.
        button(&mut router, 2, Button::West, true);
        let out = router.resync(DeviceId(2), &InputSnapshot::default());
        assert_eq!(out, vec![("b".into(), GuestState::default())]);
        // A dropped disconnect is repaired from the device list.
        button(&mut router, 2, Button::West, true);
        let out = router.retain_devices(&BTreeSet::from([DeviceId(1)]));
        assert_eq!(out, vec![("b".into(), GuestState::default())]);
        // A lost connect is recovered from the list, unassigned, with its held state.
        let snapshot = InputSnapshot {
            buttons: vec![Button::East],
            ..InputSnapshot::default()
        };
        let device = crate::Device {
            id: DeviceId(7),
            info: crate::DeviceInfo {
                name: "pad".into(),
                model_uuid: "same-model".into(),
                vendor_id: None,
                product_id: None,
                mapped: true,
            },
            state: snapshot,
            events: 0,
        };
        assert!(router.reconcile(&[device], false).is_empty());
        assert_eq!(router.assignments()[&DeviceId(7)], None);
        assert!(!router.assignments().contains_key(&DeviceId(1)));
        // Events of an unknown connection are counted, not routed.
        assert!(button(&mut router, 9, Button::East, true).is_empty());
        assert_eq!(router.metrics().unknown_device, 1);
    }

    #[test]
    fn unchanged_states_are_not_republished() {
        let mut router = two_pads();
        assert_eq!(button(&mut router, 1, Button::East, true).len(), 1);
        // Thumb clicks have no 3DS button: no change, nothing to send.
        assert!(button(&mut router, 1, Button::LeftThumb, true).is_empty());
        assert!(router.keyboard(Some("a"), 0).is_empty());
    }

    fn connect_model(router: &mut Router, device: u64, model: &str) {
        router.event(&event(
            device,
            EventKind::Connected {
                info: crate::DeviceInfo {
                    name: format!("pad {model}"),
                    model_uuid: model.into(),
                    vendor_id: None,
                    product_id: None,
                    mapped: true,
                },
                state: InputSnapshot::default(),
            },
        ));
    }

    #[test]
    fn one_controller_per_session_and_at_most_two_pairs() {
        let mut router = two_pads();
        connect(&mut router, 3);
        // A third pad is listed but cannot take an occupied session without `replace`.
        assert_eq!(
            router.assign(DeviceId(3), Some("a"), AssignMode::KeepExisting),
            Err(AssignError::SessionOccupied(DeviceId(1)))
        );
        // Nor a third session past the cap.
        assert_eq!(
            router.assign(DeviceId(3), Some("c"), AssignMode::KeepExisting),
            Err(AssignError::CapReached)
        );
        assert_eq!(
            router.assign(DeviceId(9), Some("c"), AssignMode::KeepExisting),
            Err(AssignError::UnknownDevice(DeviceId(9)))
        );
        // Replacing frees pad 1 and keeps the cap.
        button(&mut router, 1, Button::East, true);
        let out = router
            .assign(DeviceId(3), Some("a"), AssignMode::ReplaceExisting)
            .expect("replace");
        assert_eq!(out, vec![("a".into(), GuestState::default())]);
        assert_eq!(router.assignments()[&DeviceId(1)], None);
        assert_eq!(router.assignments()[&DeviceId(3)].as_deref(), Some("a"));
        // An assigned pad may move to a free session; the cap counts pairs, not moves.
        router
            .assign(DeviceId(2), None, AssignMode::KeepExisting)
            .expect("unassign");
        router
            .assign(DeviceId(1), Some("c"), AssignMode::KeepExisting)
            .expect("assign c");
        router
            .assign(DeviceId(1), Some("b"), AssignMode::KeepExisting)
            .expect("move to b");
        assert_eq!(
            router.pads().iter().filter(|p| p.session.is_some()).count(),
            2
        );
    }

    #[test]
    fn identify_reports_the_next_controller_to_press() {
        let mut router = two_pads();
        button(&mut router, 1, Button::East, true);
        assert_eq!(
            router.identification(),
            Identification {
                armed: false,
                device: None,
                completed: 0
            }
        );
        router.identify();
        // Releases and sticks do not identify; the next press does, once.
        button(&mut router, 1, Button::East, false);
        axis(&mut router, 1, Axis::LeftX, 0.5);
        assert_eq!(
            router.identification(),
            Identification {
                armed: true,
                device: None,
                completed: 0
            }
        );
        button(&mut router, 2, Button::South, true);
        assert_eq!(
            router.identification(),
            Identification {
                armed: false,
                device: Some(DeviceId(2)),
                completed: 1
            }
        );
        // The press was routed as usual.
        assert_eq!(router.compose("b").buttons, bits::B);
        button(&mut router, 1, Button::South, true);
        assert_eq!(
            router.identification(),
            Identification {
                armed: false,
                device: Some(DeviceId(2)),
                completed: 1
            }
        );
    }

    #[test]
    fn a_reconnect_takes_back_its_session_only_when_unambiguous() {
        let mut router = Router::default();
        connect_model(&mut router, 1, "pro");
        connect_model(&mut router, 2, "pad");
        router
            .assign(DeviceId(1), Some("a"), AssignMode::KeepExisting)
            .expect("a");
        router
            .assign(DeviceId(2), Some("b"), AssignMode::KeepExisting)
            .expect("b");
        // A unique model reconnects (as a new connection ID) to its live session.
        router.event(&event(1, EventKind::Disconnected));
        assert_eq!(router.remembered().len(), 1);
        connect_model(&mut router, 11, "pro");
        assert_eq!(router.assignments()[&DeviceId(11)].as_deref(), Some("a"));
        assert!(router.remembered().is_empty());

        // Two identical pads were assigned; one reconnects while its twin is idle: ambiguous.
        let mut router = Router::default();
        connect_model(&mut router, 1, "same");
        connect_model(&mut router, 2, "same");
        router
            .assign(DeviceId(1), Some("a"), AssignMode::KeepExisting)
            .expect("a");
        router
            .assign(DeviceId(2), Some("b"), AssignMode::KeepExisting)
            .expect("b");
        router.event(&event(1, EventKind::Disconnected));
        router.event(&event(2, EventKind::Disconnected));
        connect_model(&mut router, 3, "same");
        assert_eq!(router.assignments()[&DeviceId(3)], None);
        assert_eq!(router.remembered().len(), 2);
        // Choosing explicitly clears that session's entry; the other still waits.
        router
            .assign(DeviceId(3), Some("b"), AssignMode::KeepExisting)
            .expect("choice");
        assert_eq!(router.remembered().len(), 1);
        // With one entry left, the next pad of the model resolves, unless an unassigned twin
        // is already connected.
        let mut twins = Router::default();
        connect_model(&mut twins, 6, "same");
        twins.remembered = router.remembered.clone();
        connect_model(&mut twins, 7, "same");
        assert_eq!(twins.assignments()[&DeviceId(7)], None);
        connect_model(&mut router, 4, "same");
        assert_eq!(router.assignments()[&DeviceId(4)].as_deref(), Some("a"));

        // A session that ended is forgotten; its controller returns unassigned.
        let mut router = Router::default();
        connect_model(&mut router, 1, "pro");
        router
            .assign(DeviceId(1), Some("a"), AssignMode::KeepExisting)
            .expect("a");
        router.event(&event(1, EventKind::Disconnected));
        router.remove_session("a");
        connect_model(&mut router, 2, "pro");
        assert_eq!(router.assignments()[&DeviceId(2)], None);

        // A session given another controller meanwhile is not taken back.
        let mut router = Router::default();
        connect_model(&mut router, 1, "pro");
        connect_model(&mut router, 2, "pad");
        router
            .assign(DeviceId(1), Some("a"), AssignMode::KeepExisting)
            .expect("a");
        router.event(&event(1, EventKind::Disconnected));
        router
            .assign(DeviceId(2), Some("a"), AssignMode::KeepExisting)
            .expect("other pad");
        connect_model(&mut router, 3, "pro");
        assert_eq!(router.assignments()[&DeviceId(3)], None);
    }

    fn layout(preset: &str, overrides: &[(Action, Vec<Binding>)]) -> Arc<Mapping> {
        let overrides: Overrides = overrides
            .iter()
            .map(|(a, l)| (*a, (l.clone(), Layer::Card)))
            .collect();
        Arc::new(Mapping::new(
            &resolve(&[], Some(preset), &overrides),
            Profile::default(),
        ))
    }

    #[test]
    fn one_controller_maps_differently_per_session_without_leaking() {
        let mut router = two_pads();
        router.set_mapping("b", Some(layout("xbox-labels", &[])));
        // Pad 1 on A (default): South is 3DS B.
        button(&mut router, 1, Button::South, true);
        assert_eq!(router.compose("a").buttons, bits::B);
        button(&mut router, 1, Button::South, false);
        // The same pad moved to B (xbox-labels): South is 3DS A; A keeps its own layout.
        router
            .assign(DeviceId(1), Some("b"), AssignMode::ReplaceExisting)
            .expect("move");
        button(&mut router, 1, Button::South, true);
        assert_eq!(router.compose("b").buttons, bits::A);
        assert_eq!(router.compose("a"), GuestState::default());
        button(&mut router, 1, Button::South, false);
        router
            .assign(DeviceId(1), Some("a"), AssignMode::ReplaceExisting)
            .expect("back");
        button(&mut router, 1, Button::South, true);
        assert_eq!(router.compose("a").buttons, bits::B, "A's layout untouched");
    }

    #[test]
    fn remapping_while_held_releases_then_needs_a_fresh_press() {
        let mut router = two_pads();
        button(&mut router, 1, Button::East, true);
        axis(&mut router, 1, Axis::LeftX, 0.7);
        router.keyboard_keys(Some("a"), BTreeSet::from(["z".to_string()]));
        assert_eq!(router.compose("a").buttons, bits::A);
        // East now means Y and Z means B; everything held is released, nothing new pressed.
        let changed = router.set_mapping(
            "a",
            Some(layout(
                "default",
                &[
                    (Action::A, vec![]),
                    (
                        Action::Y,
                        vec![Binding::Button {
                            button: Button::East,
                        }],
                    ),
                    (Action::B, vec![Binding::Keyboard { key: "z".into() }]),
                ],
            )),
        );
        assert_eq!(changed, vec![("a".into(), GuestState::default())]);
        // Still held: nothing. Released and pressed again: the new action.
        axis(&mut router, 1, Axis::LeftX, 0.8);
        assert_eq!(router.compose("a"), GuestState::default());
        button(&mut router, 1, Button::East, false);
        button(&mut router, 1, Button::East, true);
        router.keyboard_keys(Some("a"), BTreeSet::new());
        router.keyboard_keys(Some("a"), BTreeSet::from(["z".to_string()]));
        assert_eq!(router.compose("a").buttons, bits::Y | bits::B);
        axis(&mut router, 1, Axis::LeftX, 0.0);
        axis(&mut router, 1, Axis::LeftX, 0.4);
        assert_eq!(router.compose("a").circle_pad, [0.4, 0.0]);
        // Setting an equal mapping changes nothing and suppresses nothing.
        let same = router.mappings["a"].clone();
        assert!(router.set_mapping("a", Some(same)).is_empty());
        assert_eq!(router.compose("a").buttons, bits::Y | bits::B);
        // Back to the builtin layout via None.
        assert!(!router.set_mapping("a", None).is_empty());
        assert!(!router.mappings.contains_key("a"));
    }

    #[test]
    fn keyboard_keys_follow_the_target_and_its_layout() {
        let mut router = two_pads();
        router.set_mapping(
            "b",
            Some(layout(
                "default",
                &[(
                    Action::CirclePadUp,
                    vec![Binding::Keyboard { key: "i".into() }],
                )],
            )),
        );
        let held = |keys: &[&str]| keys.iter().map(|k| k.to_string()).collect::<BTreeSet<_>>();
        router.keyboard_keys(Some("a"), held(&["z", "i"]));
        assert_eq!(router.compose("a").buttons, bits::A);
        assert_eq!(router.compose("a").circle_pad, [0.0, 0.0], "i unbound on A");
        // Moving the keyboard to B with keys still held brings nothing along.
        router.keyboard_keys(Some("b"), held(&["z", "i"]));
        assert_eq!(router.compose("a"), GuestState::default());
        assert_eq!(router.compose("b"), GuestState::default());
        router.keyboard_keys(Some("b"), held(&[]));
        router.keyboard_keys(Some("b"), held(&["i"]));
        assert_eq!(router.compose("b").circle_pad, [0.0, 1.0]);
    }
}
