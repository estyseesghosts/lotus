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
//! - Each session has its own [`crate::layout::Mapping`] (lotus#63), so one controller can mean different
//!   things in two sessions. Changing a session's mapping suppresses whatever its sources
//!   hold, as assignment does: the old action is released at once and the new one needs a
//!   fresh press, so a remap never leaves a key stuck.

pub mod bits;

mod router;

pub use router::{
    default_button, AssignError, AssignMode, GuestState, Identification, PadStatus, Remembered,
    Router, RouterMetrics, Source, TouchPoint, MAX_ASSIGNED,
};
