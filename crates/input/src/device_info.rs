//! Backend-reported description of one physical controller.

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DeviceInfo {
    pub name: String,
    /// Backend model UUID; shared by identical devices, never used as identity.
    pub model_uuid: String,
    pub vendor_id: Option<u16>,
    pub product_id: Option<u16>,
    /// Whether the backend has a mapping that makes the logical layout meaningful.
    pub mapped: bool,
}
