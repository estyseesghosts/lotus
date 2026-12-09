//! 3DS button bits (`common/settings.h` `NativeButton::Values`).

/// The A button bit.
pub const A: u32 = 1 << 0;
/// The B button bit.
pub const B: u32 = 1 << 1;
/// The X button bit.
pub const X: u32 = 1 << 2;
/// The Y button bit.
pub const Y: u32 = 1 << 3;
/// D-pad up.
pub const UP: u32 = 1 << 4;
/// D-pad down.
pub const DOWN: u32 = 1 << 5;
/// D-pad left.
pub const LEFT: u32 = 1 << 6;
/// D-pad right.
pub const RIGHT: u32 = 1 << 7;
/// The L shoulder bit.
pub const L: u32 = 1 << 8;
/// The R shoulder bit.
pub const R: u32 = 1 << 9;
/// The START button bit.
pub const START: u32 = 1 << 10;
/// The SELECT button bit.
pub const SELECT: u32 = 1 << 11;
/// The ZL trigger bit.
pub const ZL: u32 = 1 << 14;
/// The ZR trigger bit.
pub const ZR: u32 = 1 << 15;
/// The HOME button bit.
pub const HOME: u32 = 1 << 16;
