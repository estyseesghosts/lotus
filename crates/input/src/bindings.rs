//! Binding rows shared by the layout and the router.

use crate::axis::Axis;
use crate::layout::{Binding, Direction, Layer, Press};

/// Bindings of one action and the layer they apply on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionBindings {
    /// The action's bindings.
    pub bindings: Vec<Binding>,
    /// Layer they apply on.
    pub layer: Layer,
}

/// One axis binding that acts digitally past the threshold.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AxisPress {
    pub(crate) axis: Axis,
    pub(crate) direction: Direction,
    pub(crate) press: Press,
}
