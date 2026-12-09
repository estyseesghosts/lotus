//! Logical buttons by position, independent of the backend.

use serde::{Deserialize, Serialize};

/// Logical buttons by position, independent of the backend (gilrs' `Button` naming, which
/// follows the SDL game controller layout).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    /// Bottom face button.
    South,
    /// Right face button.
    East,
    /// Top face button.
    North,
    /// Left face button.
    West,
    /// Left bumper.
    LeftShoulder,
    /// Right bumper.
    RightShoulder,
    /// Left trigger.
    LeftTrigger,
    /// Right trigger.
    RightTrigger,
    /// Select / minus.
    Select,
    /// Start / plus.
    Start,
    /// Guide / home.
    Mode,
    /// Left stick click.
    LeftThumb,
    /// Right stick click.
    RightThumb,
    /// D-pad up.
    DpadUp,
    /// D-pad down.
    DpadDown,
    /// D-pad left.
    DpadLeft,
    /// D-pad right.
    DpadRight,
}

impl Button {
    /// Every button, in index order.
    pub const ALL: [Button; 17] = [
        Button::South,
        Button::East,
        Button::North,
        Button::West,
        Button::LeftShoulder,
        Button::RightShoulder,
        Button::LeftTrigger,
        Button::RightTrigger,
        Button::Select,
        Button::Start,
        Button::Mode,
        Button::LeftThumb,
        Button::RightThumb,
        Button::DpadUp,
        Button::DpadDown,
        Button::DpadLeft,
        Button::DpadRight,
    ];

    /// Position in [`Button::ALL`].
    #[must_use]
    pub fn index(self) -> usize {
        self as usize
    }
}
