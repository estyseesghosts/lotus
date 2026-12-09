//! DWARF variables of a stopped frame (lotus#78).
//!
//! Frames are unwound with `.debug_frame` (DWARF 5, 6.4). A caller frame looks up scopes
//! and location lists at its return address minus one, the call instruction, as gdb's
//! `get_frame_address_in_block` does. Each concrete frame splits into one frame per
//! inlined subroutine active at that address, innermost first, as gdb counts frames.
//! Locations are DWARF expressions evaluated with `gimli::Evaluation` against the
//! frame's registers, frame base and CFA, and values are rendered from their DWARF
//! types within node, byte and depth budgets. Nothing is guessed: a value the DWARF
//! cannot recover carries an explicit state and reason instead.
//!
//! Visibility: leaf-local items are private, items shared between leaves are
//! `pub(super)` (visible only inside this module tree), and three items are
//! `pub(crate)` because `crate::symbols` uses them: `Debug` and `Debug::parse`
//! (`symbols.rs` stores the parsed units and constructs them), re-exported
//! below.

mod dwarf;
mod expression;
mod location;
mod materialize;
mod node;
mod scope_scan;
mod variable_inspector;

pub use variable_inspector::{Inspect, Memory, Query, Registers, VariableInspector, MAX_DEPTH};

pub(crate) use dwarf::Debug;
