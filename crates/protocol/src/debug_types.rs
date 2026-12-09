//! Auxiliary types shared by the debug command schema and its validation.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Worker event categories (CITnLO `debug.h` `DebugTools::CATEGORIES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EventCategory {
    /// `stopped`: debug stops, including the per-run `frame` stop.
    Stopped,
    /// `guest_log` (svcOutputDebugString), `hio_stdout`, `logpoint`.
    Log,
    /// Emulator log entries that pass the log filter.
    NativeLog,
    /// `svc_enter`/`svc_exit` while `trace` or an SVC predicate is active.
    Svc,
    /// `ipc` while `trace` is enabled.
    Ipc,
    /// `pica` while `gpu_configure` captures `events` or more.
    Pica,
}

/// How much a GPU capture records per draw (CITnLO `debug_gpu.h`, lotus#24).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GpuCapture {
    /// PicaCore command-list, draw and fast-path counters; no debug context.
    Counters,
    /// Per-command PICA events and draw metadata.
    Events,
    /// Events plus register/shader snapshots of selected draws.
    Draws,
    /// Every draw snapshotted with its resources.
    Full,
}

/// How a source step treats calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SourceStepMode {
    /// Stop at the next statement, entering calls that have line information.
    Into,
    /// Stop at the next statement in this frame or a caller; calls run to their return.
    Over,
    /// Run to the caller, then report its location.
    Out,
}

/// What a breakpoint watches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BreakpointKind {
    /// Instruction fetch.
    Execute,
    /// Memory read.
    Read,
    /// Memory write.
    Write,
    /// Read or write.
    Access,
}

/// Extra condition for a breakpoint.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Condition {
    /// Register value reached.
    RegisterEquals {
        /// Register number.
        register: u32,
        /// Value to match.
        value: u32,
        /// Bits that must match.
        mask: u32,
    },
    /// Memory value reached.
    MemoryEquals {
        /// Guest address.
        address: u32,
        /// Value width in bytes.
        width: u32,
        /// Value to match.
        value: u64,
    },
}
/// How a narrowed scan compares values.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScanMode {
    /// Equal to the value.
    Exact,
    /// Different from the previous scan.
    Changed,
    /// Same as the previous scan.
    Unchanged,
    /// Between the lower and upper bound.
    Range,
}

/// Kind of an approved asset.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    /// DSP firmware.
    DspFirmware,
    /// OTP image.
    Otp,
    /// SecureInfo image.
    SecureInfo,
    /// Local friend code seed.
    LocalFriendCodeSeed,
    /// Movable.sed.
    Movable,
    /// Microphone WAV.
    MicWav,
    /// Camera BMP.
    CameraBmp,
    /// NFC tag data.
    Nfc,
    /// CIA package.
    Cia,
    /// Game ROM.
    Rom,
}

/// Guest storage area.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StorageArea {
    /// NAND.
    Nand,
    /// SD card.
    Sdmc,
}

/// What `run_until` waits for.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Predicate {
    /// Program counter reached.
    Pc {
        /// CPU core.
        core: u32,
        /// Guest address.
        address: u32,
    },
    /// Memory value reached.
    Memory {
        /// CPU core.
        core: u32,
        /// Guest address.
        address: u32,
        /// Value width in bytes.
        width: u32,
        /// Value to match.
        value: u64,
    },
    /// SVC entered or left.
    Svc {
        /// SVC number.
        id: u32,
        /// True on entry, false on return.
        enter: bool,
    },
    /// Log line matched.
    Log {
        /// Regular expression.
        regex: String,
    },
    /// Frame reached.
    Frame {
        /// Frame number.
        frame: u64,
    },
    /// Draw submitted.
    Draw {
        /// Draw ID.
        draw: u64,
    },
}

/// One profile column of a matrix run.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MatrixProfile {
    /// Profile name.
    pub name: String,
    /// A configured worker handle; never an executable path.
    pub backend: Option<String>,
    /// Settings this profile runs with.
    pub settings: std::collections::BTreeMap<String, SettingValue>,
}

/// Native input units: analog [-1,1], acceleration g, gyro degrees/second.
/// Motion axes are +left, +out of touchscreen, +up (core/frontend/input.h).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PeripheralInput {
    /// Pressed buttons.
    pub buttons: u32,
    /// Touch x.
    pub x: u16,
    /// Touch y.
    pub y: u16,
    /// Whether the touchscreen is pressed.
    pub touch: bool,
    /// Circle pad `[x, y]`.
    pub circle_pad: [f32; 2],
    /// C stick `[x, y]`.
    pub c_stick: [f32; 2],
    /// Accelerometer `[x, y, z]` in g.
    pub acceleration: [f32; 3],
    /// Gyroscope `[x, y, z]` in degrees/second.
    pub gyroscope: [f32; 3],
    /// 3D slider, 0-1.
    pub slider_3d: f32,
    /// Volume, 0-1.
    pub volume: f32,
}

/// A worker setting value; its JSON shape is the tag.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum SettingValue {
    /// A boolean setting.
    Boolean(bool),
    /// A signed integer setting.
    Integer(i64),
    /// A floating-point setting.
    Number(f64),
    /// A string setting.
    Text(String),
    /// A list of setting values.
    Array(Vec<SettingValue>),
    /// A string-keyed map of setting values.
    Object(std::collections::BTreeMap<String, SettingValue>),
}

pub(crate) fn settings_page_size() -> u32 {
    32
}

pub(crate) fn inspect_depth() -> u32 {
    2
}

pub(crate) fn state_hash_chunk_kib() -> u32 {
    1024
}

pub(crate) fn default_true() -> bool {
    true
}
