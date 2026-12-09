//! Backend-reported description of one physical controller.

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
/// Backend-reported description of one physical controller.
pub struct DeviceInfo {
    /// Backend-reported device name.
    pub name: String,
    /// Backend model UUID; shared by identical devices, never used as identity.
    pub model_uuid: String,
    /// USB vendor ID, when known.
    pub vendor_id: Option<u16>,
    /// USB product ID, when known.
    pub product_id: Option<u16>,
    /// Whether the backend has a mapping that makes the logical layout meaningful.
    pub mapped: bool,
}
