//! The durable record of one finished local build and the files it stored.

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub(crate) struct BuiltFile {
    /// Approved asset handle of the stored copy.
    pub asset: String,
    pub file: String,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct BuildRecord {
    pub job: u64,
    pub profile: String,
    /// `3dsx` or `cia`.
    pub kind: String,
    pub output: BuiltFile,
    pub elf: Option<BuiltFile>,
    pub map: Option<BuiltFile>,
    pub build_id: Option<String>,
    /// `DW_AT_producer` strings: compiler version and recorded flags.
    pub producers: Vec<String>,
    pub program: String,
    pub args: Vec<String>,
    pub duration_ms: u64,
}

/// One captured build-output line.
pub(crate) struct BuildLogLine {
    pub(crate) sequence: u64,
    pub(crate) stream: &'static str,
    pub(crate) text: String,
}
