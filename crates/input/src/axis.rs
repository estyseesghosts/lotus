//! Axes in -1.0..=1.0; sticks are positive right and up (gilrs convention).

use serde::{Deserialize, Serialize};

/// Axes in -1.0..=1.0; sticks are positive right and up (gilrs convention).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    LeftX,
    LeftY,
    RightX,
    RightY,
    LeftZ,
    RightZ,
}

impl Axis {
    pub const ALL: [Axis; 6] = [
        Axis::LeftX,
        Axis::LeftY,
        Axis::RightX,
        Axis::RightY,
        Axis::LeftZ,
        Axis::RightZ,
    ];
}
