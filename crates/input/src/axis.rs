//! Axes in -1.0..=1.0; sticks are positive right and up (gilrs convention).

use serde::{Deserialize, Serialize};

/// Axes in -1.0..=1.0; sticks are positive right and up (gilrs convention).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    /// Left stick x.
    LeftX,
    /// Left stick y.
    LeftY,
    /// Right stick x.
    RightX,
    /// Right stick y.
    RightY,
    /// Left trigger.
    LeftZ,
    /// Right trigger.
    RightZ,
}

impl Axis {
    /// Every axis.
    pub const ALL: [Axis; 6] = [
        Axis::LeftX,
        Axis::LeftY,
        Axis::RightX,
        Axis::RightY,
        Axis::LeftZ,
        Axis::RightZ,
    ];
}
